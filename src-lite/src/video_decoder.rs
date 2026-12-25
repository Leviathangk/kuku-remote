//! Software H.264 + lossless RGBA video frame decoder & shared framebuffer for `kuku-remote-lite`.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use kuku_remote::DecodedRemoteFrame;
#[cfg(feature = "h264-decode")]
use kuku_remote::h264_vt::{
    Yuv420PlaneView, parse_dual_yuv444_packet, reconstruct_yuv444_from_dual_nv12,
};
#[cfg(feature = "h264-decode")]
use openh264::{OpenH264API, nal_units};
#[cfg(feature = "h264-decode")]
use openh264::decoder::{DecodeOptions, Decoder, DecoderConfig, Flush};
#[cfg(feature = "h264-decode")]
use openh264::formats::YUVSource;

/// Latest decoded RGBA8 frame ready for `cpui::Frame::pixels_scaled` blitting.
#[derive(Clone)]
pub struct SharedVideoFrame {
    pub width: u32,
    pub height: u32,
    pub codec_label: &'static str,
    pub last_frame_yuv444: bool,
    pub rgba: Arc<Vec<u8>>,
}

/// Pre-scaled RGBA8 frame produced off the UI thread by `kuku-lite-vdec`.
#[derive(Clone)]
pub struct ScaledVideoFrame {
    pub src_revision: u64,
    pub dst_w: u32,
    pub dst_h: u32,
    pub rgba: Arc<Vec<u8>>,
}

/// Thread-safe triple-free latest-frame buffer shared between the decode worker and UI `paint()`.
pub struct RemoteVideoBuffer {
    latest: Mutex<Option<SharedVideoFrame>>,
    latest_scaled: Mutex<Option<ScaledVideoFrame>>,
    desired_dst_px: AtomicU64,
    last_error: Mutex<Option<String>>,
    revision: AtomicU64,
    fps: AtomicU32,
    sharp_coverage_tenths: AtomicU32,
    tile_decode_us: AtomicU32,
    hybrid_active: AtomicBool,
    fps_window_start: Mutex<Instant>,
    fps_window_frames: AtomicU32,
}

impl RemoteVideoBuffer {
    pub fn new() -> Self {
        Self {
            latest: Mutex::new(None),
            latest_scaled: Mutex::new(None),
            desired_dst_px: AtomicU64::new(0),
            last_error: Mutex::new(None),
            revision: AtomicU64::new(0),
            fps: AtomicU32::new(0),
            sharp_coverage_tenths: AtomicU32::new(0),
            tile_decode_us: AtomicU32::new(0),
            hybrid_active: AtomicBool::new(false),
            fps_window_start: Mutex::new(Instant::now()),
            fps_window_frames: AtomicU32::new(0),
        }
    }

    /// Updates the packed `(dst_w_px, dst_h_px)` target viewport requested by `App::paint`.
    pub fn set_desired_dst_size(&self, dst_w: u32, dst_h: u32) {
        let packed = (u64::from(dst_w) << 32) | u64::from(dst_h);
        self.desired_dst_px.store(packed, Ordering::Release);
    }

    /// Returns the packed `(dst_w_px, dst_h_px)` target viewport (`(0, 0)` when unset).
    pub fn desired_dst_size(&self) -> (u32, u32) {
        let packed = self.desired_dst_px.load(Ordering::Acquire);
        ((packed >> 32) as u32, packed as u32)
    }

    /// Returns the next revision number that `publish_with_scaled` will assign.
    pub fn next_revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire).wrapping_add(1)
    }

    pub fn set_hybrid_active(&self, active: bool) {
        self.hybrid_active.store(active, Ordering::Release);
    }

    pub fn is_hybrid_active(&self) -> bool {
        self.hybrid_active.load(Ordering::Acquire)
    }

    pub fn set_hybrid_telemetry(&self, sharp_coverage_pct: f32, tile_decode_us: u32) {
        let tenths = (sharp_coverage_pct.clamp(0.0, 100.0) * 10.0).round() as u32;
        self.sharp_coverage_tenths.store(tenths, Ordering::Relaxed);
        self.tile_decode_us.store(tile_decode_us, Ordering::Relaxed);
    }

    pub fn sharp_coverage_pct(&self) -> f32 {
        self.sharp_coverage_tenths.load(Ordering::Relaxed) as f32 / 10.0
    }

    pub fn tile_decode_us(&self) -> u32 {
        self.tile_decode_us.load(Ordering::Relaxed)
    }

    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    pub fn fps(&self) -> u32 {
        self.fps.load(Ordering::Relaxed)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub fn set_error(&self, err: impl Into<String>) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = Some(err.into());
        }
    }

    pub fn clear_error(&self) {
        if let Ok(mut g) = self.last_error.lock() {
            *g = None;
        }
    }

    pub fn publish_with_scaled(&self, frame: SharedVideoFrame, scaled: Option<ScaledVideoFrame>) {
        if let Ok(mut g) = self.latest.lock() {
            *g = Some(frame);
        }
        if let Ok(mut gs) = self.latest_scaled.lock() {
            *gs = scaled;
        }
        self.clear_error();
        self.revision.fetch_add(1, Ordering::Release);

        let count = self.fps_window_frames.fetch_add(1, Ordering::Relaxed) + 1;
        if let Ok(mut started) = self.fps_window_start.try_lock() {
            let elapsed = started.elapsed();
            if elapsed.as_millis() >= 1_000 {
                let measured = ((f64::from(count) / elapsed.as_secs_f64()).round() as u32).max(1);
                self.fps.store(measured, Ordering::Relaxed);
                self.fps_window_frames.store(0, Ordering::Relaxed);
                *started = Instant::now();
            }
        }
    }

    pub fn latest(&self) -> Option<SharedVideoFrame> {
        self.latest.lock().ok().and_then(|g| g.clone())
    }

    /// Returns a pre-scaled frame produced by the decode worker if it matches `(src_revision, dst_w, dst_h)`.
    pub fn latest_scaled_for(&self, src_revision: u64, dst_w: u32, dst_h: u32) -> Option<Arc<Vec<u8>>> {
        let gs = self.latest_scaled.lock().ok()?;
        let item = gs.as_ref()?;
        if item.src_revision == src_revision && item.dst_w == dst_w && item.dst_h == dst_h {
            Some(Arc::clone(&item.rgba))
        } else {
            None
        }
    }
}

#[cfg(feature = "h264-decode")]
#[derive(Default)]
struct I420Scratch {
    width: usize,
    height: usize,
    y_stride: usize,
    u_stride: usize,
    v_stride: usize,
    y: Vec<u8>,
    u: Vec<u8>,
    v: Vec<u8>,
}

#[cfg(feature = "h264-decode")]
impl I420Scratch {
    fn clear(&mut self) {
        self.width = 0;
        self.height = 0;
    }

    fn capture_from(&mut self, yuv: &impl YUVSource) {
        let (w, h) = yuv.dimensions();
        let (ys, us, vs) = yuv.strides();
        self.width = w;
        self.height = h;
        self.y_stride = ys;
        self.u_stride = us;
        self.v_stride = vs;
        self.y.clear();
        self.y.extend_from_slice(yuv.y());
        self.u.clear();
        self.u.extend_from_slice(yuv.u());
        self.v.clear();
        self.v.extend_from_slice(yuv.v());
    }

    fn as_view(&self) -> Yuv420PlaneView<'_> {
        Yuv420PlaneView::from_i420(
            &self.y,
            self.y_stride,
            &self.u,
            self.u_stride,
            &self.v,
            self.v_stride,
        )
    }
}

#[cfg_attr(not(feature = "h264-decode"), allow(dead_code))]
fn take_pooled_rgba_vec_from(
    frame_pool: &mut [Option<Arc<Vec<u8>>>; 3],
    needed: usize,
) -> Vec<u8> {
    for slot in frame_pool {
        if let Some(arc) = slot
            && Arc::strong_count(arc) == 1
            && let Some(owned) = slot.take()
            && let Ok(mut buf) = Arc::try_unwrap(owned)
        {
            buf.resize(needed, 0);
            return buf;
        }
    }
    vec![0u8; needed]
}

#[cfg_attr(not(feature = "h264-decode"), allow(dead_code))]
fn store_pooled_rgba_arc_into(
    frame_pool: &mut [Option<Arc<Vec<u8>>>; 3],
    cursor: &mut usize,
    arc: Arc<Vec<u8>>,
) {
    for slot in frame_pool.iter_mut() {
        if slot.is_none() {
            *slot = Some(arc);
            return;
        }
    }
    let idx = *cursor % frame_pool.len();
    *cursor = idx.wrapping_add(1) % frame_pool.len();
    frame_pool[idx] = Some(arc);
}

#[cfg(feature = "h264-decode")]
fn ensure_openh264_decoder(slot: &mut Option<Decoder>) -> Result<&mut Decoder, String> {
    if slot.is_none() {
        let cfg = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
        *slot = Some(
            Decoder::with_api_config(OpenH264API::from_source(), cfg)
                .map_err(|e| format!("openh264 init failed: {e}"))?,
        );
    }
    Ok(slot.as_mut().expect("openh264 decoder initialized"))
}

#[cfg(any(feature = "h264-decode", test))]
#[inline]
fn write_i420_bt709_pixel(y: u8, cr_r: i32, cg_uv: i32, cb_b: i32, dst_px: &mut [u8; 4]) {
    let y_term = 76_309 * (i32::from(y) - 16) + 32_768;
    dst_px[0] = ((y_term + cr_r) >> 16).clamp(0, 255) as u8;
    dst_px[1] = ((y_term + cg_uv) >> 16).clamp(0, 255) as u8;
    dst_px[2] = ((y_term + cb_b) >> 16).clamp(0, 255) as u8;
    dst_px[3] = 255;
}

#[cfg(all(target_arch = "aarch64", any(feature = "h264-decode", test)))]
#[allow(clippy::too_many_arguments)]
unsafe fn write_i420_bt709_2rows_neon(
    y0_row: &[u8],
    y1_row: &[u8],
    u_row: &[u8],
    v_row: &[u8],
    d0_row: &mut [u8],
    d1_row: &mut [u8],
) -> usize {
    use std::arch::aarch64::*;
    let pairs = (y0_row.len().min(y1_row.len()) / 8).min(u_row.len().min(v_row.len()) / 4);
    if pairs == 0 {
        return 0;
    }
    unsafe {
        let bias_y = vdupq_n_s32(16);
        let bias_uv = vdupq_n_s32(128);
        let k_y = vdupq_n_s32(76_309);
        let k_y_round = vdupq_n_s32(32_768);
        let k_cr_r = vdupq_n_s32(117_489);
        let k_cb_g = vdupq_n_s32(-13_975);
        let k_cr_g = vdupq_n_s32(-34_925);
        let k_cb_b = vdupq_n_s32(138_438);
        let zero = vdupq_n_s32(0);
        let max_255 = vdupq_n_s32(255);
        let alpha = vdup_n_u8(255);

        let convert_half = |y_s32: int32x4_t,
                            cr_r: int32x4_t,
                            cg_uv: int32x4_t,
                            cb_b: int32x4_t|
         -> (uint16x4_t, uint16x4_t, uint16x4_t) {
            let y_term = vaddq_s32(vmulq_s32(vsubq_s32(y_s32, bias_y), k_y), k_y_round);
            let r = vminq_s32(vmaxq_s32(vshrq_n_s32::<16>(vaddq_s32(y_term, cr_r)), zero), max_255);
            let g = vminq_s32(vmaxq_s32(vshrq_n_s32::<16>(vaddq_s32(y_term, cg_uv)), zero), max_255);
            let b = vminq_s32(vmaxq_s32(vshrq_n_s32::<16>(vaddq_s32(y_term, cb_b)), zero), max_255);
            (vqmovun_s32(r), vqmovun_s32(g), vqmovun_s32(b))
        };

        for p in 0..pairs {
            let x = p * 8;
            let uvx = p * 4;
            let u4 = u32::from_le_bytes([u_row[uvx], u_row[uvx + 1], u_row[uvx + 2], u_row[uvx + 3]]);
            let v4 = u32::from_le_bytes([v_row[uvx], v_row[uvx + 1], v_row[uvx + 2], v_row[uvx + 3]]);
            let u8v = vreinterpret_u8_u32(vdup_n_u32(u4));
            let v8v = vreinterpret_u8_u32(vdup_n_u32(v4));
            let d = vsubq_s32(vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(vmovl_u8(u8v)))), bias_uv);
            let e = vsubq_s32(vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(vmovl_u8(v8v)))), bias_uv);

            let cr_r = vmulq_s32(e, k_cr_r);
            let cg_uv = vaddq_s32(vmulq_s32(d, k_cb_g), vmulq_s32(e, k_cr_g));
            let cb_b = vmulq_s32(d, k_cb_b);

            let cr_r_lo = vzip1q_s32(cr_r, cr_r);
            let cr_r_hi = vzip2q_s32(cr_r, cr_r);
            let cg_lo = vzip1q_s32(cg_uv, cg_uv);
            let cg_hi = vzip2q_s32(cg_uv, cg_uv);
            let cb_lo = vzip1q_s32(cb_b, cb_b);
            let cb_hi = vzip2q_s32(cb_b, cb_b);

            // Row 0
            let y0_u8 = vld1_u8(y0_row.as_ptr().add(x));
            let y0_u16 = vmovl_u8(y0_u8);
            let y0_lo = vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(y0_u16)));
            let y0_hi = vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(y0_u16)));
            let (r0l, g0l, b0l) = convert_half(y0_lo, cr_r_lo, cg_lo, cb_lo);
            let (r0h, g0h, b0h) = convert_half(y0_hi, cr_r_hi, cg_hi, cb_hi);
            let out0 = uint8x8x4_t(
                vmovn_u16(vcombine_u16(r0l, r0h)),
                vmovn_u16(vcombine_u16(g0l, g0h)),
                vmovn_u16(vcombine_u16(b0l, b0h)),
                alpha,
            );
            vst4_u8(d0_row.as_mut_ptr().add(x * 4), out0);

            // Row 1
            let y1_u8 = vld1_u8(y1_row.as_ptr().add(x));
            let y1_u16 = vmovl_u8(y1_u8);
            let y1_lo = vreinterpretq_s32_u32(vmovl_u16(vget_low_u16(y1_u16)));
            let y1_hi = vreinterpretq_s32_u32(vmovl_u16(vget_high_u16(y1_u16)));
            let (r1l, g1l, b1l) = convert_half(y1_lo, cr_r_lo, cg_lo, cb_lo);
            let (r1h, g1h, b1h) = convert_half(y1_hi, cr_r_hi, cg_hi, cb_hi);
            let out1 = uint8x8x4_t(
                vmovn_u16(vcombine_u16(r1l, r1h)),
                vmovn_u16(vcombine_u16(g1l, g1h)),
                vmovn_u16(vcombine_u16(b1l, b1h)),
                alpha,
            );
            vst4_u8(d1_row.as_mut_ptr().add(x * 4), out1);
        }
    }
    pairs * 8
}

#[cfg(all(target_arch = "x86_64", any(feature = "h264-decode", test)))]
#[target_feature(enable = "sse4.1")]
#[allow(clippy::too_many_arguments)]
unsafe fn write_i420_bt709_2rows_sse41(
    y0_row: &[u8],
    y1_row: &[u8],
    u_row: &[u8],
    v_row: &[u8],
    d0_row: &mut [u8],
    d1_row: &mut [u8],
) -> usize {
    use std::arch::x86_64::*;
    let pairs = (y0_row.len().min(y1_row.len()) / 4).min(u_row.len().min(v_row.len()) / 2);
    if pairs == 0 {
        return 0;
    }
    unsafe {
        let bias_y = _mm_set1_epi32(16);
        let bias_uv = _mm_set1_epi32(128);
        let k_y = _mm_set1_epi32(76_309);
        let k_y_round = _mm_set1_epi32(32_768);
        let k_cr_r = _mm_set1_epi32(117_489);
        let k_cb_g = _mm_set1_epi32(-13_975);
        let k_cr_g = _mm_set1_epi32(-34_925);
        let k_cb_b = _mm_set1_epi32(138_438);
        let zero = _mm_setzero_si128();
        let max_255 = _mm_set1_epi32(255);
        let alpha_mask = _mm_set1_epi32(0xFF00_0000u32 as i32);

        let pack_row = |y_vec: __m128i,
                        cr_r: __m128i,
                        cg_uv: __m128i,
                        cb_b: __m128i,
                        dst: *mut u8| {
            let y_term = _mm_add_epi32(_mm_mullo_epi32(_mm_sub_epi32(y_vec, bias_y), k_y), k_y_round);
            let r = _mm_min_epi32(_mm_max_epi32(_mm_srai_epi32::<16>(_mm_add_epi32(y_term, cr_r)), zero), max_255);
            let g = _mm_min_epi32(_mm_max_epi32(_mm_srai_epi32::<16>(_mm_add_epi32(y_term, cg_uv)), zero), max_255);
            let b = _mm_min_epi32(_mm_max_epi32(_mm_srai_epi32::<16>(_mm_add_epi32(y_term, cb_b)), zero), max_255);
            let rgba = _mm_or_si128(
                _mm_or_si128(r, _mm_slli_epi32::<8>(g)),
                _mm_or_si128(_mm_slli_epi32::<16>(b), alpha_mask),
            );
            _mm_storeu_si128(dst.cast::<__m128i>(), rgba);
        };

        for p in 0..pairs {
            let x = p * 4;
            let uvx = p * 2;
            let d = _mm_sub_epi32(
                _mm_setr_epi32(
                    i32::from(u_row[uvx]),
                    i32::from(u_row[uvx]),
                    i32::from(u_row[uvx + 1]),
                    i32::from(u_row[uvx + 1]),
                ),
                bias_uv,
            );
            let e = _mm_sub_epi32(
                _mm_setr_epi32(
                    i32::from(v_row[uvx]),
                    i32::from(v_row[uvx]),
                    i32::from(v_row[uvx + 1]),
                    i32::from(v_row[uvx + 1]),
                ),
                bias_uv,
            );
            let cr_r = _mm_mullo_epi32(e, k_cr_r);
            let cg_uv = _mm_add_epi32(_mm_mullo_epi32(d, k_cb_g), _mm_mullo_epi32(e, k_cr_g));
            let cb_b = _mm_mullo_epi32(d, k_cb_b);

            let y0 = _mm_setr_epi32(
                i32::from(y0_row[x]),
                i32::from(y0_row[x + 1]),
                i32::from(y0_row[x + 2]),
                i32::from(y0_row[x + 3]),
            );
            let y1 = _mm_setr_epi32(
                i32::from(y1_row[x]),
                i32::from(y1_row[x + 1]),
                i32::from(y1_row[x + 2]),
                i32::from(y1_row[x + 3]),
            );
            pack_row(y0, cr_r, cg_uv, cb_b, d0_row.as_mut_ptr().add(x * 4));
            pack_row(y1, cr_r, cg_uv, cb_b, d1_row.as_mut_ptr().add(x * 4));
        }
    }
    pairs * 4
}

/// Converts I420 planar frames (`Y`, `U`, `V`) into `RGBA8` using the exact Q16 BT.709
/// Studio-Range matrix matching `h264_vt::rgba_to_nv12`, `reconstruct_yuv444_from_dual_nv12`,
/// and `h264Decoder.ts` (avoiding OpenH264's hardcoded BT.601 `write_rgba8`).
#[cfg(any(feature = "h264-decode", test))]
#[allow(clippy::too_many_arguments)]
fn write_i420_bt709_studio_planes_to_rgba8(
    width: usize,
    height: usize,
    y_plane: &[u8],
    y_stride: usize,
    u_plane: &[u8],
    u_stride: usize,
    v_plane: &[u8],
    v_stride: usize,
    out_rgba: &mut [u8],
) {
    let row_rgba = width * 4;
    let even_h = height & !1usize;
    let even_w = width & !1usize;
    #[cfg(target_arch = "x86_64")]
    let use_sse41 = std::is_x86_feature_detected!("sse4.1");

    let mut py = 0usize;
    while py < even_h {
        let uv_y = py >> 1;
        let u_row = &u_plane[uv_y * u_stride..];
        let v_row = &v_plane[uv_y * v_stride..];
        let y0_row = &y_plane[py * y_stride..py * y_stride + width];
        let y1_row = &y_plane[(py + 1) * y_stride..(py + 1) * y_stride + width];
        let (d0_all, d1_all) = out_rgba[py * row_rgba..(py + 2) * row_rgba].split_at_mut(row_rgba);

        let x_start: usize = {
            #[cfg(target_arch = "aarch64")]
            {
                unsafe {
                    write_i420_bt709_2rows_neon(y0_row, y1_row, u_row, v_row, d0_all, d1_all)
                }
            }
            #[cfg(target_arch = "x86_64")]
            {
                if use_sse41 {
                    unsafe {
                        write_i420_bt709_2rows_sse41(y0_row, y1_row, u_row, v_row, d0_all, d1_all)
                    }
                } else {
                    0
                }
            }
            #[cfg(not(any(target_arch = "aarch64", target_arch = "x86_64")))]
            {
                0
            }
        };

        let d0_px = d0_all.as_chunks_mut::<4>().0;
        let d1_px = d1_all.as_chunks_mut::<4>().0;
        let mut px = x_start;
        while px < even_w {
            let uv_x = px >> 1;
            let d = i32::from(u_row[uv_x]) - 128;
            let e = i32::from(v_row[uv_x]) - 128;
            let cr_r = 117_489 * e;
            let cg_uv = -13_975 * d - 34_925 * e;
            let cb_b = 138_438 * d;
            write_i420_bt709_pixel(y0_row[px], cr_r, cg_uv, cb_b, &mut d0_px[px]);
            write_i420_bt709_pixel(y0_row[px + 1], cr_r, cg_uv, cb_b, &mut d0_px[px + 1]);
            write_i420_bt709_pixel(y1_row[px], cr_r, cg_uv, cb_b, &mut d1_px[px]);
            write_i420_bt709_pixel(y1_row[px + 1], cr_r, cg_uv, cb_b, &mut d1_px[px + 1]);
            px += 2;
        }
        if width > even_w {
            let uv_x = even_w >> 1;
            let d = i32::from(u_row[uv_x]) - 128;
            let e = i32::from(v_row[uv_x]) - 128;
            let cr_r = 117_489 * e;
            let cg_uv = -13_975 * d - 34_925 * e;
            let cb_b = 138_438 * d;
            write_i420_bt709_pixel(y0_row[even_w], cr_r, cg_uv, cb_b, &mut d0_px[even_w]);
            write_i420_bt709_pixel(y1_row[even_w], cr_r, cg_uv, cb_b, &mut d1_px[even_w]);
        }
        py += 2;
    }
    if height > even_h {
        let y_row = &y_plane[even_h * y_stride..even_h * y_stride + width];
        let uv_y = even_h >> 1;
        let u_row = &u_plane[uv_y * u_stride..];
        let v_row = &v_plane[uv_y * v_stride..];
        let dst_px = out_rgba[even_h * row_rgba..(even_h + 1) * row_rgba]
            .as_chunks_mut::<4>()
            .0;
        for (px, dst_p) in dst_px.iter_mut().enumerate() {
            let uv_x = px >> 1;
            let d = i32::from(u_row[uv_x]) - 128;
            let e = i32::from(v_row[uv_x]) - 128;
            let cr_r = 117_489 * e;
            let cg_uv = -13_975 * d - 34_925 * e;
            let cb_b = 138_438 * d;
            write_i420_bt709_pixel(y_row[px], cr_r, cg_uv, cb_b, dst_p);
        }
    }
}

#[cfg(feature = "h264-decode")]
fn write_i420_bt709_studio_rgba8(yuv: &impl YUVSource, out_rgba: &mut [u8]) {
    let (w, h) = yuv.dimensions();
    let (ys, us, vs) = yuv.strides();
    write_i420_bt709_studio_planes_to_rgba8(
        w,
        h,
        yuv.y(),
        ys,
        yuv.u(),
        us,
        yuv.v(),
        vs,
        out_rgba,
    );
}

/// Stateful software decoder supporting H.264 Annex-B (`openh264`), dual-stream YUV 4:4:4 H.264,
/// raw/zlib RGBA frames, and experimental KuKu-GFX v1 `kuku-gfx` patch batches (`docs/34` §6.3).
pub struct SoftwareVideoDecoder {
    #[cfg(feature = "h264-decode")]
    h264: Option<Decoder>,
    #[cfg(feature = "h264-decode")]
    aux_h264: Option<Decoder>,
    #[cfg(feature = "h264-decode")]
    aux_scratch: I420Scratch,
    tile_decoder: Option<Box<kuku_gfx::TileDecoder>>,
    tile_watermarks: kuku_remote::gfx_hybrid::HybridTileWatermarkTracker,
    tile_canvas_rgba: Vec<u8>,
    pending_seed_rgba: Option<Arc<Vec<u8>>>,
    frame_pool: [Option<Arc<Vec<u8>>>; 3],
    frame_pool_cursor: usize,
    tile_canvas_w: u32,
    tile_canvas_h: u32,
    last_tile_decode_us: u32,
}

impl SoftwareVideoDecoder {
    pub fn new() -> Self {
        Self {
            #[cfg(feature = "h264-decode")]
            h264: None,
            #[cfg(feature = "h264-decode")]
            aux_h264: None,
            #[cfg(feature = "h264-decode")]
            aux_scratch: I420Scratch::default(),
            tile_decoder: None,
            tile_watermarks: kuku_remote::gfx_hybrid::HybridTileWatermarkTracker::new(),
            tile_canvas_rgba: Vec::new(),
            pending_seed_rgba: None,
            frame_pool: [None, None, None],
            frame_pool_cursor: 0,
            tile_canvas_w: 0,
            tile_canvas_h: 0,
            last_tile_decode_us: 0,
        }
    }

    pub fn sharp_coverage_pct(&self) -> f32 {
        self.tile_watermarks.sharp_coverage_pct()
    }

    pub fn last_tile_decode_us(&self) -> u32 {
        self.last_tile_decode_us
    }

    /// Resets stateful H.264 decoder instances on stream epoch change.
    pub fn reset(&mut self) {
        #[cfg(feature = "h264-decode")]
        {
            self.h264 = None;
            self.aux_h264 = None;
            self.aux_scratch.clear();
        }
        self.tile_decoder = None;
        self.tile_watermarks.reset();
        self.tile_canvas_rgba.clear();
        self.tile_canvas_rgba.shrink_to_fit();
        self.pending_seed_rgba = None;
        self.frame_pool = [None, None, None];
        self.frame_pool_cursor = 0;
        self.tile_canvas_w = 0;
        self.tile_canvas_h = 0;
    }

    /// Records a KuKu-GFX v1 video frame's atomic dirty-tile mask watermark (`docs/34` §4.1).
    pub fn note_hybrid_video_mask(
        &mut self,
        width: u16,
        height: u16,
        seq: u32,
        is_keyframe: bool,
        grid_cols: Option<u8>,
        dirty_bitmap: Option<&[u8]>,
    ) {
        self.tile_watermarks
            .on_video_frame(width, height, seq, is_keyframe, grid_cols, dirty_bitmap);
    }

    /// Lazily seeds the persistent CPU canvas via `O(1)` `Arc::clone` so keyframes and unmasked
    /// motion frames incur zero `memcpy` and zero heap allocation until a patch or masked P-frame
    /// actually needs to mutate the canvas.
    pub fn seed_tile_canvas(&mut self, frame: &SharedVideoFrame, seq: u32) {
        let expected = (frame.width as usize)
            .saturating_mul(frame.height as usize)
            .saturating_mul(4);
        if frame.rgba.len() >= expected
            && frame.width <= u16::MAX as u32
            && frame.height <= u16::MAX as u32
        {
            self.tile_canvas_w = frame.width;
            self.tile_canvas_h = frame.height;
            self.pending_seed_rgba = Some(Arc::clone(&frame.rgba));
            self.tile_watermarks
                .on_video_frame(frame.width as u16, frame.height as u16, seq, true, None, None);
        }
    }

    fn ensure_working_canvas_materialized(&mut self) -> bool {
        let expected = (self.tile_canvas_w as usize)
            .saturating_mul(self.tile_canvas_h as usize)
            .saturating_mul(4);
        if expected == 0 {
            return false;
        }
        if let Some(seed) = self.pending_seed_rgba.take() {
            if seed.len() < expected {
                return false;
            }
            self.tile_canvas_rgba.clear();
            self.tile_canvas_rgba.extend_from_slice(&seed[..expected]);
        }
        self.tile_canvas_rgba.len() == expected
    }

    #[cfg_attr(not(feature = "h264-decode"), allow(dead_code))]
    fn store_pooled_rgba_arc(&mut self, arc: Arc<Vec<u8>>) {
        store_pooled_rgba_arc_into(&mut self.frame_pool, &mut self.frame_pool_cursor, arc);
    }

    fn snapshot_canvas_arc(&mut self) -> Arc<Vec<u8>> {
        for slot in &mut self.frame_pool {
            if let Some(arc) = slot
                && Arc::strong_count(arc) == 1
                && let Some(buf) = Arc::get_mut(arc)
            {
                buf.clear();
                buf.extend_from_slice(&self.tile_canvas_rgba);
                return Arc::clone(arc);
            }
        }
        let fresh = Arc::new(self.tile_canvas_rgba.clone());
        self.store_pooled_rgba_arc(Arc::clone(&fresh));
        fresh
    }

    /// Composites an incoming video frame onto the persistent KuKu-GFX canvas.
    ///
    /// - On keyframes, decoder resets, dimension changes, or classic unmasked frames, seeds the
    ///   canvas in full and returns `frame`.
    /// - On non-keyframes carrying `Some((grid_cols, dirty_bitmap))`, updates ONLY `bit == 1`
    ///   `64×64` dirty tiles so already-sharpened `bit == 0` lossless tiles remain intact (`docs/34` §6.3).
    pub fn composite_hybrid_video_frame(
        &mut self,
        frame: SharedVideoFrame,
        seq: u32,
        is_keyframe: bool,
        reset_decoder: bool,
        hybrid_active: bool,
        hybrid_mask: Option<(u8, &[u8])>,
    ) -> SharedVideoFrame {
        if !hybrid_active && hybrid_mask.is_none() {
            if !self.tile_canvas_rgba.is_empty()
                || self.pending_seed_rgba.is_some()
                || self.frame_pool.iter().any(Option::is_some)
                || self.tile_canvas_w != 0
                || self.tile_canvas_h != 0
                || self.tile_decoder.is_some()
            {
                self.tile_decoder = None;
                self.tile_watermarks.reset();
                self.tile_canvas_rgba.clear();
                self.tile_canvas_rgba.shrink_to_fit();
                self.pending_seed_rgba = None;
                self.frame_pool = [None, None, None];
                self.frame_pool_cursor = 0;
                self.tile_canvas_w = 0;
                self.tile_canvas_h = 0;
                self.last_tile_decode_us = 0;
            }
            return frame;
        }
        let same_dims = self.tile_canvas_w == frame.width && self.tile_canvas_h == frame.height;
        if reset_decoder || is_keyframe || !same_dims {
            self.seed_tile_canvas(&frame, seq);
            return frame;
        }
        let Some((grid_cols_u8, bitmap)) = hybrid_mask else {
            self.seed_tile_canvas(&frame, seq);
            return frame;
        };
        if frame.width > u16::MAX as u32 || frame.height > u16::MAX as u32 {
            return frame;
        }
        let w = frame.width as usize;
        let h = frame.height as usize;
        let stride = w * 4;
        if !self.ensure_working_canvas_materialized() || frame.rgba.len() < stride * h {
            self.seed_tile_canvas(&frame, seq);
            return frame;
        }
        let dim = kuku_gfx::DEFAULT_TILE_DIM;
        let grid_cols = w.div_ceil(dim);
        let grid_rows = h.div_ceil(dim);
        let mask_cols = (grid_cols_u8 as usize).max(1);
        let row_bytes = mask_cols.div_ceil(8);
        let lim_cols = grid_cols.min(mask_cols);
        let mut any_copied = false;
        for gy in 0..grid_rows {
            let y0 = gy * dim;
            let th = (h - y0).min(dim);
            for gx in 0..lim_cols {
                let byte_idx = gy * row_bytes + (gx >> 3);
                if byte_idx >= bitmap.len() || ((bitmap[byte_idx] >> (gx & 7)) & 1) == 0 {
                    continue;
                }
                if !self.tile_watermarks.should_apply_video_tile(gx, gy, seq) {
                    continue;
                }
                let x0 = gx * dim;
                let tw = (w - x0).min(dim);
                let copy_len = tw * 4;
                for y in 0..th {
                    let off = (y0 + y) * stride + x0 * 4;
                    self.tile_canvas_rgba[off..off + copy_len]
                        .copy_from_slice(&frame.rgba[off..off + copy_len]);
                }
                any_copied = true;
            }
        }
        self.note_hybrid_video_mask(
            frame.width as u16,
            frame.height as u16,
            seq,
            false,
            Some(grid_cols_u8),
            Some(bitmap),
        );
        if !any_copied {
            let rgba = self.snapshot_canvas_arc();
            return SharedVideoFrame {
                width: frame.width,
                height: frame.height,
                codec_label: frame.codec_label,
                last_frame_yuv444: frame.last_frame_yuv444,
                rgba,
            };
        }
        let rgba = self.snapshot_canvas_arc();
        SharedVideoFrame {
            width: frame.width,
            height: frame.height,
            codec_label: frame.codec_label,
            last_frame_yuv444: frame.last_frame_yuv444,
            rgba,
        }
    }

    /// Applies a `TilePatchBatch` in-place onto the persistent CPU RGBA canvas using
    /// `kuku_gfx::TileDecoder` and sequence-watermark stale rejection (`docs/34` §6.3).
    /// Auto-allocates the backing canvas when dimensions change so `PureTileLite` can bootstrap
    /// directly from Frame 0 without requiring an H.264 decoder.
    pub fn apply_tile_patch_batch(
        &mut self,
        batch: &kuku_proto::TilePatchBatch,
    ) -> Result<Option<SharedVideoFrame>, String> {
        let t0 = Instant::now();
        let bw = u32::from(batch.canvas_w);
        let bh = u32::from(batch.canvas_h);
        if bw == 0 || bh == 0 {
            return Ok(None);
        }
        if self.tile_canvas_w != bw || self.tile_canvas_h != bh {
            let total = (bw as usize)
                .checked_mul(bh as usize)
                .and_then(|px| px.checked_mul(4))
                .ok_or_else(|| "tile canvas dimensions overflow".to_owned())?;
            self.pending_seed_rgba = None;
            self.frame_pool = [None, None, None];
            self.frame_pool_cursor = 0;
            self.tile_canvas_w = bw;
            self.tile_canvas_h = bh;
            self.tile_canvas_rgba.clear();
            self.tile_canvas_rgba.resize(total, 0);
            for px in self.tile_canvas_rgba.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
            self.tile_watermarks.reset();
            self.tile_watermarks
                .on_video_frame(batch.canvas_w, batch.canvas_h, 0, true, None, None);
        } else if !self.ensure_working_canvas_materialized() {
            return Err("tile canvas seed unavailable".into());
        }
        let stride = (bw as usize) * 4;
        let mut applied_moves = 0usize;
        for mv in &batch.move_rects {
            let sx = mv.src_x as usize;
            let sy = mv.src_y as usize;
            let dx = mv.dst_x as usize;
            let dy = mv.dst_y as usize;
            let rw = mv.width as usize;
            let rh = mv.height as usize;
            if sx + rw > bw as usize
                || sy + rh > bh as usize
                || dx + rw > bw as usize
                || dy + rh > bh as usize
            {
                return Err("tile move_rect out of bounds".into());
            }
            if !self.tile_watermarks.should_apply_move_rect(
                batch.canvas_w,
                batch.canvas_h,
                mv.dst_x,
                mv.dst_y,
                mv.width,
                mv.height,
                batch.ref_frame_seq,
            ) {
                continue;
            }
            applied_moves += 1;
            let row_bytes = rw * 4;
            if dy < sy {
                for y in 0..rh {
                    let src_off = (sy + y) * stride + sx * 4;
                    let dst_off = (dy + y) * stride + dx * 4;
                    self.tile_canvas_rgba
                        .copy_within(src_off..src_off + row_bytes, dst_off);
                }
            } else if dy > sy {
                for y in (0..rh).rev() {
                    let src_off = (sy + y) * stride + sx * 4;
                    let dst_off = (dy + y) * stride + dx * 4;
                    self.tile_canvas_rgba
                        .copy_within(src_off..src_off + row_bytes, dst_off);
                }
            } else if dx != sx {
                for y in 0..rh {
                    let src_off = (sy + y) * stride + sx * 4;
                    let dst_off = (dy + y) * stride + dx * 4;
                    self.tile_canvas_rgba
                        .copy_within(src_off..src_off + row_bytes, dst_off);
                }
            }
        }

        let mut applied = 0usize;
        for item in &batch.patches {
            if !self.tile_watermarks.should_apply_tile(
                batch.canvas_w,
                batch.canvas_h,
                item.grid_x,
                item.grid_y,
                batch.ref_frame_seq,
            ) {
                continue;
            }
            let x0 = (item.grid_x as usize) * kuku_gfx::DEFAULT_TILE_DIM;
            let y0 = (item.grid_y as usize) * kuku_gfx::DEFAULT_TILE_DIM;
            if x0 >= bw as usize || y0 >= bh as usize {
                continue;
            }
            let offset = y0 * stride + x0 * 4;
            let mut target = kuku_gfx::TileMut {
                data: &mut self.tile_canvas_rgba[offset..],
                stride,
                format: kuku_gfx::PixelFormat::Rgba8,
            };
            let tile_decoder = self
                .tile_decoder
                .get_or_insert_with(|| Box::new(kuku_gfx::TileDecoder::new()));
            tile_decoder
                .decode(&item.payload, &mut target)
                .map_err(|e| format!("kuku-gfx decode failed: {e}"))?;
            applied += 1;
        }

        self.last_tile_decode_us = t0.elapsed().as_micros().min(u32::MAX as u128) as u32;
        if applied == 0 && applied_moves == 0 {
            return Ok(None);
        }
        let rgba = self.snapshot_canvas_arc();
        Ok(Some(SharedVideoFrame {
            width: self.tile_canvas_w,
            height: self.tile_canvas_h,
            codec_label: "Hybrid Tile v1",
            last_frame_yuv444: true,
            rgba,
        }))
    }

    /// Decodes an H.264 Annex-B access unit into a contiguous `SharedVideoFrame`.
    pub fn decode_h264_annex_b(
        &mut self,
        annex_b: &[u8],
        rotation_deg: u16,
    ) -> Result<Option<SharedVideoFrame>, String> {
        self.decode_h264_packet(annex_b, rotation_deg, false)
    }

    /// Decodes a `VideoFrameCodec::H264Yuv444Dual` wire payload (`[main_len: u32 LE][main][aux]`)
    /// using paired OpenH264 decoders, falling back gracefully to Main 4:2:0 if Aux has no IDR yet.
    pub fn decode_h264_yuv444_dual(
        &mut self,
        dual_pkt: &[u8],
        rotation_deg: u16,
    ) -> Result<Option<SharedVideoFrame>, String> {
        self.decode_h264_packet(dual_pkt, rotation_deg, true)
    }

    fn decode_h264_packet(
        &mut self,
        payload: &[u8],
        rotation_deg: u16,
        is_yuv444_dual: bool,
    ) -> Result<Option<SharedVideoFrame>, String> {
        #[cfg(feature = "h264-decode")]
        {
            if payload.is_empty() {
                return Ok(None);
            }
            let (main_bytes, aux_bytes_opt) = if is_yuv444_dual {
                let (m, a) = parse_dual_yuv444_packet(payload)
                    .ok_or_else(|| "invalid dual YUV 4:4:4 H.264 packet".to_owned())?;
                (m, Some(a))
            } else {
                (payload, None)
            };

            let opts = DecodeOptions::new().flush_after_decode(Flush::NoFlush);
            let mut aux_ready = false;
            if let Some(aux_bytes) = aux_bytes_opt
                && !aux_bytes.is_empty()
                && let Ok(aux_dec) = ensure_openh264_decoder(&mut self.aux_h264)
            {
                let mut aux_units = nal_units(aux_bytes).peekable();
                let aux_iter: Box<dyn Iterator<Item = &[u8]>> = if aux_units.peek().is_some() {
                    Box::new(aux_units)
                } else {
                    Box::new(std::iter::once(aux_bytes))
                };
                let mut aux_had_err = false;
                for nalu in aux_iter {
                    if nalu.is_empty() {
                        continue;
                    }
                    match aux_dec.decode_with_options(nalu, opts.clone()) {
                        Ok(Some(yuv)) => {
                            let (aw, ah) = yuv.dimensions();
                            if aw > 0 && ah > 0 {
                                self.aux_scratch.capture_from(&yuv);
                                aux_ready = true;
                            }
                        }
                        Ok(None) => {}
                        Err(_) => {
                            aux_had_err = true;
                        }
                    }
                }
                if !aux_ready && aux_had_err {
                    self.aux_h264 = None;
                    self.aux_scratch.clear();
                }
            }

            let dec = ensure_openh264_decoder(&mut self.h264)?;
            let frame_pool = &mut self.frame_pool;
            let frame_pool_cursor = &mut self.frame_pool_cursor;
            let aux_scratch = &self.aux_scratch;
            let mut units = nal_units(main_bytes).peekable();
            let iter: Box<dyn Iterator<Item = &[u8]>> = if units.peek().is_some() {
                Box::new(units)
            } else {
                Box::new(std::iter::once(main_bytes))
            };

            let mut latest: Option<SharedVideoFrame> = None;
            let mut last_err: Option<String> = None;
            for nalu in iter {
                if nalu.is_empty() {
                    continue;
                }
                match dec.decode_with_options(nalu, opts.clone()) {
                    Ok(Some(yuv)) => {
                        let (w, h) = yuv.dimensions();
                        if w == 0 || h == 0 {
                            continue;
                        }
                        let needed = w.saturating_mul(h).saturating_mul(4);
                        let mut raw_rgba = take_pooled_rgba_vec_from(frame_pool, needed);
                        let mut reconstructed_444 = false;
                        if aux_ready
                            && aux_scratch.width == w
                            && aux_scratch.height == h
                            && w >= 2
                            && h >= 2
                            && w.is_multiple_of(2)
                            && h.is_multiple_of(2)
                        {
                            let (mys, mus, mvs) = yuv.strides();
                            let main_view = Yuv420PlaneView::from_i420(
                                yuv.y(),
                                mys,
                                yuv.u(),
                                mus,
                                yuv.v(),
                                mvs,
                            );
                            let aux_view = aux_scratch.as_view();
                            if reconstruct_yuv444_from_dual_nv12(
                                w as u32,
                                h as u32,
                                main_view,
                                aux_view,
                                &mut raw_rgba,
                            )
                            .is_ok()
                            {
                                reconstructed_444 = true;
                            }
                        }
                        if !reconstructed_444 {
                            write_i420_bt709_studio_rgba8(&yuv, &mut raw_rgba);
                        }

                        let (out_w, out_h, rgba_arc) = if rotation_deg.is_multiple_of(360) {
                            let arc = Arc::new(raw_rgba);
                            store_pooled_rgba_arc_into(
                                frame_pool,
                                frame_pool_cursor,
                                Arc::clone(&arc),
                            );
                            (w as u32, h as u32, arc)
                        } else {
                            let (rw, rh, rotated) =
                                rotate_rgba(w as u32, h as u32, &raw_rgba, rotation_deg);
                            store_pooled_rgba_arc_into(
                                frame_pool,
                                frame_pool_cursor,
                                Arc::new(raw_rgba),
                            );
                            (rw, rh, Arc::new(rotated))
                        };

                        latest = Some(SharedVideoFrame {
                            width: out_w,
                            height: out_h,
                            codec_label: if reconstructed_444 {
                                "H.264 4:4:4 (OpenH264)"
                            } else {
                                "H.264 (OpenH264)"
                            },
                            last_frame_yuv444: reconstructed_444,
                            rgba: rgba_arc,
                        });
                    }
                    Ok(None) => {}
                    Err(e) => {
                        last_err = Some(format!("openh264 decode failed: {e}"));
                    }
                }
            }
            if latest.is_some() {
                Ok(latest)
            } else if let Some(err) = last_err {
                Err(err)
            } else {
                Ok(None)
            }
        }
        #[cfg(not(feature = "h264-decode"))]
        {
            let _ = (payload, rotation_deg, is_yuv444_dual);
            Err("H.264 software decoder feature is disabled".to_owned())
        }
    }

    /// Converts a host-decoded `RawRgba`/`Zlib` frame into `SharedVideoFrame` without copying
    /// when `rotation_deg == 0`.
    pub fn convert_raw_frame(&self, frame: DecodedRemoteFrame) -> Option<SharedVideoFrame> {
        if frame.width == 0 || frame.height == 0 {
            return None;
        }
        if frame.rotation_deg.is_multiple_of(360) {
            Some(SharedVideoFrame {
                width: frame.width,
                height: frame.height,
                codec_label: "Lossless RGBA",
                last_frame_yuv444: false,
                rgba: frame.rgba,
            })
        } else {
            let (rw, rh, rotated) =
                rotate_rgba(frame.width, frame.height, &frame.rgba, frame.rotation_deg);
            Some(SharedVideoFrame {
                width: rw,
                height: rh,
                codec_label: "Lossless RGBA",
                last_frame_yuv444: false,
                rgba: Arc::new(rotated),
            })
        }
    }
}

fn rotate_rgba(w: u32, h: u32, src: &[u8], deg: u16) -> (u32, u32, Vec<u8>) {
    let wu = w as usize;
    let hu = h as usize;
    let norm = deg % 360;
    if src.len() < wu * hu * 4 || norm == 0 {
        return (w, h, src.to_vec());
    }
    match norm {
        90 => {
            let mut out = vec![0u8; wu * hu * 4];
            for y in 0..hu {
                for x in 0..wu {
                    let s = (y * wu + x) * 4;
                    let dx = hu - 1 - y;
                    let dy = x;
                    let d = (dy * hu + dx) * 4;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (h, w, out)
        }
        180 => {
            let mut out = vec![0u8; wu * hu * 4];
            for y in 0..hu {
                for x in 0..wu {
                    let s = (y * wu + x) * 4;
                    let dx = wu - 1 - x;
                    let dy = hu - 1 - y;
                    let d = (dy * wu + dx) * 4;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (w, h, out)
        }
        270 => {
            let mut out = vec![0u8; wu * hu * 4];
            for y in 0..hu {
                for x in 0..wu {
                    let s = (y * wu + x) * 4;
                    let dx = y;
                    let dy = wu - 1 - x;
                    let d = (dy * hu + dx) * 4;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (h, w, out)
        }
        _ => (w, h, src.to_vec()),
    }
}

fn build_bilinear_x_table(
    sw: usize,
    dw: usize,
    x_table: &mut Vec<(usize, usize, u32, u32)>,
) {
    x_table.clear();
    x_table.reserve(dw);
    let max_x_256 = ((sw as i64) - 1) * 256;
    for dx in 0..dw {
        let gx = (((dx as i64 * 2 + 1) * (sw as i64) * 256) / (2 * dw as i64) - 128)
            .clamp(0, max_x_256);
        let x0 = (gx >> 8) as usize;
        let x1 = (x0 + 1).min(sw - 1);
        let wx = (gx & 0xFF) as u32;
        x_table.push((x0 * 4, x1 * 4, 256 - wx, wx));
    }
}

/// Fast 8-bit fixed-point bilinear RGBA8 resampler with alpha set to 255, reusing a caller-owned
/// `x_table` lookup buffer across frames.
pub fn resample_rgba_bilinear_with_table(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    x_table: &mut Vec<(usize, usize, u32, u32)>,
    out: &mut Vec<u8>,
) {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let needed_src = sw.saturating_mul(sh).saturating_mul(4);
    let needed_dst = dw.saturating_mul(dh).saturating_mul(4);
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 || src.len() < needed_src {
        out.clear();
        return;
    }
    if sw == dw && sh == dh {
        out.resize(needed_dst, 0);
        out.copy_from_slice(&src[..needed_dst]);
        return;
    }

    out.resize(needed_dst, 255);
    if x_table.len() != dw {
        build_bilinear_x_table(sw, dw, x_table);
    }

    let max_y_256 = ((sh as i64) - 1) * 256;
    let row_stride = sw * 4;
    for dy in 0..dh {
        let gy = (((dy as i64 * 2 + 1) * (sh as i64) * 256) / (2 * dh as i64) - 128)
            .clamp(0, max_y_256);
        let y0 = (gy >> 8) as usize;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = (gy & 0xFF) as u32;
        let wy0 = 256 - wy;

        let r0 = &src[y0 * row_stride..(y0 + 1) * row_stride];
        let r1 = &src[y1 * row_stride..(y1 + 1) * row_stride];
        let dst_row = &mut out[dy * dw * 4..(dy + 1) * dw * 4];

        for (dst_px, &(sx0, sx1, wx0, wx1)) in
            dst_row.as_chunks_mut::<4>().0.iter_mut().zip(x_table.iter())
        {
            let w00 = wx0 * wy0;
            let w10 = wx1 * wy0;
            let w01 = wx0 * wy;
            let w11 = wx1 * wy;

            let r = (u32::from(r0[sx0]) * w00
                + u32::from(r0[sx1]) * w10
                + u32::from(r1[sx0]) * w01
                + u32::from(r1[sx1]) * w11
                + 32_768)
                >> 16;
            let g = (u32::from(r0[sx0 + 1]) * w00
                + u32::from(r0[sx1 + 1]) * w10
                + u32::from(r1[sx0 + 1]) * w01
                + u32::from(r1[sx1 + 1]) * w11
                + 32_768)
                >> 16;
            let b = (u32::from(r0[sx0 + 2]) * w00
                + u32::from(r0[sx1 + 2]) * w10
                + u32::from(r1[sx0 + 2]) * w01
                + u32::from(r1[sx1 + 2]) * w11
                + 32_768)
                >> 16;

            dst_px[0] = r as u8;
            dst_px[1] = g as u8;
            dst_px[2] = b as u8;
            dst_px[3] = 255;
        }
    }
}

/// Fast 8-bit fixed-point bilinear RGBA8 resampler with alpha set to 255.
/// Eliminates nearest-neighbor text shimmering when remote desktop resolution differs from viewport pixels.
#[cfg(test)]
pub fn resample_rgba_bilinear(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    out: &mut Vec<u8>,
) {
    let mut x_table = Vec::new();
    resample_rgba_bilinear_with_table(src, src_w, src_h, dst_w, dst_h, &mut x_table, out);
}

/// Caches the most recent bilinear-scaled RGBA framebuffer keyed by `(session_uid, revision, src_dims, dst_dims)`
/// so UI hover/repaint ticks over a static screen reuse the already filtered buffer at 0 CPU cost
/// without bleeding stale scaled pixels across concurrent remote session tabs.
#[derive(Default)]
pub struct ScaledVideoCache {
    session_uid: u64,
    revision: u64,
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    x_table_src_w: u32,
    x_table_dst_w: u32,
    x_table: Vec<(usize, usize, u32, u32)>,
    rgba: Vec<u8>,
}

impl ScaledVideoCache {
    pub fn get_or_scale<'a>(
        &'a mut self,
        session_uid: u64,
        revision: u64,
        frame: &'a SharedVideoFrame,
        dst_w: u32,
        dst_h: u32,
    ) -> &'a [u8] {
        let expected_src = (frame.width as usize)
            .saturating_mul(frame.height as usize)
            .saturating_mul(4);
        if dst_w == 0
            || dst_h == 0
            || (dst_w == frame.width && dst_h == frame.height)
            || frame.rgba.len() < expected_src
        {
            return &frame.rgba;
        }
        let expected_dst = (dst_w as usize)
            .saturating_mul(dst_h as usize)
            .saturating_mul(4);
        if self.session_uid != session_uid
            || self.revision != revision
            || self.src_w != frame.width
            || self.src_h != frame.height
            || self.dst_w != dst_w
            || self.dst_h != dst_h
            || self.rgba.len() != expected_dst
        {
            if self.x_table_src_w != frame.width || self.x_table_dst_w != dst_w {
                build_bilinear_x_table(frame.width as usize, dst_w as usize, &mut self.x_table);
                self.x_table_src_w = frame.width;
                self.x_table_dst_w = dst_w;
            }
            resample_rgba_bilinear_with_table(
                &frame.rgba,
                frame.width,
                frame.height,
                dst_w,
                dst_h,
                &mut self.x_table,
                &mut self.rgba,
            );
            self.session_uid = session_uid;
            self.revision = revision;
            self.src_w = frame.width;
            self.src_h = frame.height;
            self.dst_w = dst_w;
            self.dst_h = dst_h;
        }
        &self.rgba
    }
}

/// Worker-side pooled bilinear scaler owned by `kuku-lite-vdec` so `App::paint` blits
/// pre-scaled frames in `< 0.5 ms` with zero per-frame allocation.
#[derive(Default)]
pub struct BackgroundFrameScaler {
    x_table_src_w: u32,
    x_table_dst_w: u32,
    x_table: Vec<(usize, usize, u32, u32)>,
    pool: [Option<Arc<Vec<u8>>>; 3],
    cursor: usize,
}

impl BackgroundFrameScaler {
    pub fn scale_frame(
        &mut self,
        src_revision: u64,
        frame: &SharedVideoFrame,
        dst_w: u32,
        dst_h: u32,
    ) -> Option<ScaledVideoFrame> {
        let expected_src = (frame.width as usize)
            .saturating_mul(frame.height as usize)
            .saturating_mul(4);
        if dst_w == 0
            || dst_h == 0
            || (dst_w == frame.width && dst_h == frame.height)
            || frame.rgba.len() < expected_src
        {
            return None;
        }
        let needed_dst = (dst_w as usize)
            .checked_mul(dst_h as usize)
            .and_then(|n| n.checked_mul(4))?;
        if self.x_table_src_w != frame.width || self.x_table_dst_w != dst_w {
            build_bilinear_x_table(frame.width as usize, dst_w as usize, &mut self.x_table);
            self.x_table_src_w = frame.width;
            self.x_table_dst_w = dst_w;
        }
        let mut buf = None;
        for slot in &mut self.pool {
            if let Some(arc) = slot
                && Arc::strong_count(arc) == 1
                && let Some(owned) = slot.take()
                && let Ok(vec) = Arc::try_unwrap(owned)
            {
                buf = Some(vec);
                break;
            }
        }
        let mut dst = buf.unwrap_or_else(|| Vec::with_capacity(needed_dst));
        resample_rgba_bilinear_with_table(
            &frame.rgba,
            frame.width,
            frame.height,
            dst_w,
            dst_h,
            &mut self.x_table,
            &mut dst,
        );
        let arc = Arc::new(dst);
        let mut stored = false;
        for slot in &mut self.pool {
            if slot.is_none() {
                *slot = Some(Arc::clone(&arc));
                stored = true;
                break;
            }
        }
        if !stored {
            let idx = self.cursor % self.pool.len();
            self.cursor = idx.wrapping_add(1) % self.pool.len();
            self.pool[idx] = Some(Arc::clone(&arc));
        }
        Some(ScaledVideoFrame {
            src_revision,
            dst_w,
            dst_h,
            rgba: arc,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bilinear_resampler_preserves_gradients_and_exact_dimensions() {
        // Horizontal smooth gradient 0..=240 on 16x16 downscaled to 10x10 and 8x8 upscaled to 12x12.
        let mut src16 = vec![0u8; 16 * 16 * 4];
        for y in 0..16usize {
            for x in 0..16usize {
                let idx = (y * 16 + x) * 4;
                src16[idx] = (x * 16) as u8;
                src16[idx + 1] = (y * 16) as u8;
                src16[idx + 2] = 128;
                src16[idx + 3] = 255;
            }
        }
        let mut down = Vec::new();
        resample_rgba_bilinear(&src16, 16, 16, 10, 10, &mut down);
        assert_eq!(down.len(), 10 * 10 * 4);
        assert!(down.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        // Row 0 red channel strictly increases smoothly across filtered columns
        for x in 1..10usize {
            assert!(
                down[x * 4] >= down[(x - 1) * 4],
                "expected monotonic gradient at x={x}"
            );
        }

        // Sharp 2-column vertical stripe upscaled 2x -> 4x produces bilinear intermediate values (~128).
        let mut src2 = vec![0u8; 8 * 8 * 4];
        for y in 0..8usize {
            for x in 0..8usize {
                let idx = (y * 8 + x) * 4;
                let v = if x < 4 { 0 } else { 255 };
                src2[idx] = v;
                src2[idx + 1] = v;
                src2[idx + 2] = v;
                src2[idx + 3] = 255;
            }
        }
        let mut up = Vec::new();
        resample_rgba_bilinear(&src2, 8, 8, 12, 12, &mut up);
        assert_eq!(up.len(), 12 * 12 * 4);
        assert!(up.as_chunks::<4>().0.iter().all(|px| px[3] == 255));
        assert!(
            up.as_chunks::<4>().0.iter().any(|px| px[0] > 0 && px[0] < 255),
            "expected bilinear mid-tone blending across sharp step"
        );
    }

    #[cfg(feature = "h264-decode")]
    #[test]
    fn openh264_decodes_multi_nalu_idr_and_changing_p_frames() {
        use openh264::encoder::Encoder;
        use openh264::formats::{RgbaSliceU8, YUVBuffer};

        let width = 128usize;
        let height = 96usize;
        let mut encoder = Encoder::new().expect("openh264 encoder init");

        let mut make_frame = |r: u8, g: u8, b: u8| -> Vec<u8> {
            let mut rgba = vec![0u8; width * height * 4];
            for px in rgba.as_chunks_mut::<4>().0 {
                px[0] = r;
                px[1] = g;
                px[2] = b;
                px[3] = 255;
            }
            let yuv = YUVBuffer::from_rgb_source(RgbaSliceU8::new(&rgba, (width, height)));
            encoder
                .encode(&yuv)
                .expect("openh264 encode")
                .to_vec()
        };

        // First access unit carries multiple NALUs (SPS + PPS + IDR) concatenated in Annex-B.
        let idr_au = make_frame(20, 40, 220);
        assert!(
            nal_units(&idr_au).count() >= 3,
            "expected multi-NALU IDR access unit (SPS+PPS+IDR)"
        );
        let p1_au = make_frame(220, 40, 20);
        let p2_au = make_frame(20, 200, 60);

        let mut dec = SoftwareVideoDecoder::new();
        let f0 = dec
            .decode_h264_annex_b(&idr_au, 0)
            .expect("decode IDR access unit")
            .expect("expected decoded frame from IDR");
        assert_eq!((f0.width, f0.height), (width as u32, height as u32));

        let f1 = dec
            .decode_h264_annex_b(&p1_au, 0)
            .expect("decode P1 access unit")
            .expect("expected decoded frame from P1");
        assert_eq!((f1.width, f1.height), (width as u32, height as u32));
        assert_ne!(f0.rgba, f1.rgba, "P1 must visibly update frame contents");

        let f2 = dec
            .decode_h264_annex_b(&p2_au, 0)
            .expect("decode P2 access unit")
            .expect("expected decoded frame from P2");
        assert_eq!((f2.width, f2.height), (width as u32, height as u32));
        assert!(!f2.last_frame_yuv444);
        assert_ne!(f1.rgba, f2.rgba, "P2 must visibly update frame contents");
    }

    #[cfg(feature = "h264-decode")]
    #[test]
    fn dual_yuv444_packet_parsing_reconstruction_and_aux_fallback() {
        use kuku_remote::h264_vt::rgba_to_dual_nv12;
        use openh264::encoder::{Encoder, EncoderConfig};
        use openh264::formats::YUVSlices;

        let width = 128usize;
        let height = 96usize;
        let mut rgba = vec![0u8; width * height * 4];
        // 1px-wide alternating bright red / bright cyan stripes: a strict 4:4:4 chroma test.
        for y in 0..height {
            for x in 0..width {
                let idx = (y * width + x) * 4;
                if x % 2 == 0 {
                    rgba[idx] = 240;
                    rgba[idx + 1] = 20;
                    rgba[idx + 2] = 20;
                } else {
                    rgba[idx] = 20;
                    rgba[idx + 1] = 240;
                    rgba[idx + 2] = 240;
                }
                rgba[idx + 3] = 255;
            }
        }

        let mut main_nv12 = Vec::new();
        let mut aux_nv12 = Vec::new();
        let (ew, eh) = rgba_to_dual_nv12(
            &rgba,
            width as u32,
            height as u32,
            0,
            &mut main_nv12,
            &mut aux_nv12,
        )
        .expect("rgba_to_dual_nv12");
        assert_eq!((ew, eh), (width as u32, height as u32));

        let nv12_to_i420 = |nv12: &[u8]| -> (Vec<u8>, Vec<u8>, Vec<u8>) {
            let y_len = width * height;
            let y = nv12[..y_len].to_vec();
            let uv = &nv12[y_len..];
            let mut u = Vec::with_capacity(y_len / 4);
            let mut v = Vec::with_capacity(y_len / 4);
            for pair in uv.as_chunks::<2>().0 {
                u.push(pair[0]);
                v.push(pair[1]);
            }
            (y, u, v)
        };

        let (my, mu, mv) = nv12_to_i420(&main_nv12);
        let (ay, au, av) = nv12_to_i420(&aux_nv12);

        let mut enc_main =
            Encoder::with_api_config(OpenH264API::from_source(), EncoderConfig::new())
                .expect("main encoder");
        let mut enc_aux =
            Encoder::with_api_config(OpenH264API::from_source(), EncoderConfig::new())
                .expect("aux encoder");

        let main_au = enc_main
            .encode(&YUVSlices::new(
                (&my, &mu, &mv),
                (width, height),
                (width, width / 2, width / 2),
            ))
            .expect("encode main")
            .to_vec();
        let aux_au = enc_aux
            .encode(&YUVSlices::new(
                (&ay, &au, &av),
                (width, height),
                (width, width / 2, width / 2),
            ))
            .expect("encode aux")
            .to_vec();

        // Pack wire payload `[main_len: u32 LE][main_annex_b][aux_annex_b]`
        let mut dual_pkt = Vec::with_capacity(4 + main_au.len() + aux_au.len());
        dual_pkt.extend_from_slice(&(main_au.len() as u32).to_le_bytes());
        dual_pkt.extend_from_slice(&main_au);
        dual_pkt.extend_from_slice(&aux_au);

        let (parsed_main, parsed_aux) =
            parse_dual_yuv444_packet(&dual_pkt).expect("parse dual packet");
        assert_eq!(parsed_main, main_au.as_slice());
        assert_eq!(parsed_aux, aux_au.as_slice());

        // 1) Fallback when Aux has not produced an IDR yet (non-IDR/unparseable aux slice).
        let mut fallback_pkt = Vec::with_capacity(4 + main_au.len() + 8);
        fallback_pkt.extend_from_slice(&(main_au.len() as u32).to_le_bytes());
        fallback_pkt.extend_from_slice(&main_au);
        fallback_pkt.extend_from_slice(&[0x00, 0x00, 0x00, 0x01, 0x01, 0x9A]);

        let mut dec = SoftwareVideoDecoder::new();
        let fallback_frame = dec
            .decode_h264_yuv444_dual(&fallback_pkt, 0)
            .expect("fallback decode succeeds without panic")
            .expect("expected main 4:2:0 fallback frame");
        assert!(!fallback_frame.last_frame_yuv444);
        assert_eq!(fallback_frame.codec_label, "H.264 (OpenH264)");
        assert_eq!(
            (fallback_frame.width, fallback_frame.height),
            (width as u32, height as u32)
        );

        // 2) Full dual-stream YUV 4:4:4 reconstruction on synchronized Main + Aux IDRs.
        dec.reset();
        let frame_444 = dec
            .decode_h264_yuv444_dual(&dual_pkt, 0)
            .expect("dual 4:4:4 decode")
            .expect("expected reconstructed 4:4:4 frame");
        assert!(frame_444.last_frame_yuv444);
        assert_eq!(frame_444.codec_label, "H.264 4:4:4 (OpenH264)");
        assert_eq!(
            (frame_444.width, frame_444.height),
            (width as u32, height as u32)
        );

        let px_even = (10 * width + 10) * 4;
        let px_odd = (10 * width + 11) * 4;
        assert!(
            frame_444.rgba[px_even] > 160 && frame_444.rgba[px_even + 2] < 95,
            "even column must retain red chroma: {:?}",
            &frame_444.rgba[px_even..px_even + 4]
        );
        assert!(
            frame_444.rgba[px_odd] < 95 && frame_444.rgba[px_odd + 2] > 160,
            "odd column must retain cyan chroma: {:?}",
            &frame_444.rgba[px_odd..px_odd + 4]
        );

        // 3) Malformed packet (truncated / zero aux) returns Err cleanly.
        assert!(dec.decode_h264_yuv444_dual(&[1, 0, 0, 0], 0).is_err());
    }

    #[test]
    fn tile_patch_batch_updates_canvas_and_ignores_stale_seq() {
        let mut dec = SoftwareVideoDecoder::new();
        let w = 128u32;
        let h = 64u32;
        let base = SharedVideoFrame {
            width: w,
            height: h,
            codec_label: "H.264",
            last_frame_yuv444: false,
            rgba: Arc::new(vec![20u8; (w * h * 4) as usize]),
        };
        dec.seed_tile_canvas(&base, 10);

        let mut enc = kuku_gfx::TileEncoder::new();
        let mut tile_px = vec![0u8; 64 * 64 * 4];
        for px in tile_px.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[200, 100, 50, 255]);
        }
        let mut payload = Vec::new();
        enc.encode(
            &kuku_gfx::TileView {
                data: &tile_px,
                width: 64,
                height: 64,
                stride: 64 * 4,
                format: kuku_gfx::PixelFormat::Rgba8,
            },
            &mut payload,
        )
        .unwrap();

        // Stale seq=9 must be ignored.
        let stale = kuku_proto::TilePatchBatch {
            source_id: 0,
            ref_frame_seq: 9,
            canvas_w: w as u16,
            canvas_h: h as u16,
            move_rects: Vec::new(),
            patches: vec![kuku_proto::TilePatchItem {
                grid_x: 1,
                grid_y: 0,
                payload: payload.clone(),
            }],
        };
        assert!(dec.apply_tile_patch_batch(&stale).unwrap().is_none());

        // Fresh seq=11 updates right half (grid_x=1) in-place.
        let fresh = kuku_proto::TilePatchBatch {
            ref_frame_seq: 11,
            ..stale
        };
        let patched = dec
            .apply_tile_patch_batch(&fresh)
            .unwrap()
            .expect("expected patched frame");
        assert_eq!(patched.codec_label, "Hybrid Tile v1");
        assert_eq!(&patched.rgba[0..4], &[20, 20, 20, 20]);
        let right_off = 64 * 4;
        assert_eq!(&patched.rgba[right_off..right_off + 4], &[200, 100, 50, 255]);
    }

    #[test]
    fn pure_tile_lite_bootstraps_without_h264_and_composite_preserves_clean_tiles() {
        let mut dec = SoftwareVideoDecoder::new();
        let w = 128u16;
        let h = 64u16;
        let mut enc = kuku_gfx::TileEncoder::new();
        let mut tile_px = vec![0u8; 64 * 64 * 4];
        for px in tile_px.as_chunks_mut::<4>().0 {
            px.copy_from_slice(&[10, 200, 30, 255]);
        }
        let mut payload = Vec::new();
        enc.encode(
            &kuku_gfx::TileView {
                data: &tile_px,
                width: 64,
                height: 64,
                stride: 64 * 4,
                format: kuku_gfx::PixelFormat::Rgba8,
            },
            &mut payload,
        )
        .unwrap();

        // PureTileLite Frame 0 without prior H.264 seed must auto-allocate & render.
        let batch = kuku_proto::TilePatchBatch {
            source_id: 0,
            ref_frame_seq: 1,
            canvas_w: w,
            canvas_h: h,
            move_rects: Vec::new(),
            patches: vec![kuku_proto::TilePatchItem {
                grid_x: 0,
                grid_y: 0,
                payload,
            }],
        };
        let f0 = dec
            .apply_tile_patch_batch(&batch)
            .unwrap()
            .expect("PureTileLite Frame 0 should bootstrap");
        assert_eq!(&f0.rgba[0..4], &[10, 200, 30, 255]);
        assert_eq!(&f0.rgba[64 * 4..64 * 4 + 4], &[0, 0, 0, 255]);

        // Composite a lossy frame marking only grid_x=1 dirty (bitmap = 0b0000_0010).
        let lossy = SharedVideoFrame {
            width: w as u32,
            height: h as u32,
            codec_label: "H.264",
            last_frame_yuv444: false,
            rgba: Arc::new(vec![240u8; (w as usize) * (h as usize) * 4]),
        };
        let comp = dec.composite_hybrid_video_frame(lossy, 2, false, false, true, Some((2, &[0b0000_0010])));
        // Left tile (bit=0) MUST stay lossless green; right tile (bit=1) takes lossy frame.
        assert_eq!(&comp.rgba[0..4], &[10, 200, 30, 255]);
        assert_eq!(&comp.rgba[64 * 4..64 * 4 + 4], &[240, 240, 240, 240]);
    }

    #[test]
    fn classic_video_off_does_zero_canvas_or_decoder_allocation() {
        let mut dec = SoftwareVideoDecoder::new();
        assert!(dec.tile_decoder.is_none());
        assert_eq!(dec.tile_canvas_rgba.capacity(), 0);
        let shared = Arc::new(vec![77u8; 128 * 64 * 4]);
        let ptr_before = shared.as_ptr();
        let frame = SharedVideoFrame {
            width: 128,
            height: 64,
            codec_label: "H.264",
            last_frame_yuv444: false,
            rgba: shared,
        };
        let out = dec.composite_hybrid_video_frame(frame, 1, false, false, false, None);
        assert_eq!(out.rgba.as_ptr(), ptr_before, "OFF mode must return original Arc with zero memcpy");
        assert!(dec.tile_decoder.is_none(), "OFF mode must not allocate TileDecoder");
        assert_eq!(dec.tile_canvas_rgba.capacity(), 0, "OFF mode must not allocate canvas buffer");
        assert_eq!(dec.tile_canvas_w, 0);
        assert_eq!(dec.tile_canvas_h, 0);

        // Turning ON with an unmasked keyframe only takes an O(1) lazy Arc seed (0 memcpy).
        let _ = dec.composite_hybrid_video_frame(out.clone(), 2, true, false, true, None);
        assert!(dec.pending_seed_rgba.is_some());
        assert_eq!(dec.tile_canvas_rgba.capacity(), 0);
        // Turning OFF after prior hybrid activity must release seed, pool, and scratch buffers.
        let out_off = dec.composite_hybrid_video_frame(out, 3, false, false, false, None);
        assert_eq!(out_off.rgba.as_ptr(), ptr_before);
        assert!(dec.tile_decoder.is_none());
        assert!(dec.pending_seed_rgba.is_none());
        assert!(dec.frame_pool.iter().all(Option::is_none));
        assert_eq!(dec.tile_canvas_rgba.capacity(), 0);
    }

    #[test]
    fn lazy_seed_skips_memcpy_on_unmasked_frames_recycles_arc_pool_and_scrolls_inplace() {
        let mut dec = SoftwareVideoDecoder::new();
        let w = 128u16;
        let h = 128u16;
        let stride = (w as usize) * 4;
        let mut seed_rgba = vec![0u8; stride * (h as usize)];
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = y * stride + x * 4;
                seed_rgba[off..off + 4].copy_from_slice(&[y as u8, x as u8, 120, 255]);
            }
        }
        let kf = SharedVideoFrame {
            width: w as u32,
            height: h as u32,
            codec_label: "H.264",
            last_frame_yuv444: false,
            rgba: Arc::new(seed_rgba.clone()),
        };
        let returned_kf = dec.composite_hybrid_video_frame(kf, 1, true, false, true, None);
        assert_eq!(dec.tile_canvas_rgba.capacity(), 0, "lazy seed must not memcpy on KF");
        assert!(dec.pending_seed_rgba.is_some());
        drop(returned_kf);

        // Overlapping down-scroll by 16px (dy > sy) materializes seed & shifts in-place.
        let down_batch = kuku_proto::TilePatchBatch {
            source_id: 0,
            ref_frame_seq: 2,
            canvas_w: w,
            canvas_h: h,
            move_rects: vec![kuku_proto::MoveRectOp {
                src_x: 0,
                src_y: 0,
                width: w,
                height: h - 16,
                dst_x: 0,
                dst_y: 16,
            }],
            patches: Vec::new(),
        };
        let f1 = dec.apply_tile_patch_batch(&down_batch).unwrap().unwrap();
        assert!(dec.pending_seed_rgba.is_none());
        let ptr1 = f1.rgba.as_ptr();
        for y in 16..h as usize {
            assert_eq!(f1.rgba[y * stride], (y - 16) as u8, "down-scroll row {y}");
        }
        drop(f1);

        // Overlapping up-scroll by 16px (dy < sy) restores rows & REUSES the pooled Arc allocation!
        let up_batch = kuku_proto::TilePatchBatch {
            source_id: 0,
            ref_frame_seq: 3,
            canvas_w: w,
            canvas_h: h,
            move_rects: vec![kuku_proto::MoveRectOp {
                src_x: 0,
                src_y: 16,
                width: w,
                height: h - 16,
                dst_x: 0,
                dst_y: 0,
            }],
            patches: Vec::new(),
        };
        let f2 = dec.apply_tile_patch_batch(&up_batch).unwrap().unwrap();
        assert_eq!(f2.rgba.as_ptr(), ptr1, "2-slot Arc pool must reuse dropped buffer");
        for y in 0..(h as usize - 16) {
            assert_eq!(f2.rgba[y * stride], y as u8, "up-scroll row {y}");
        }
    }

    #[test]
    fn dark_ui_colors_roundtrip_bt709_studio_within_1_lsb_of_lossless_tile() {
        let samples: [[u8; 3]; 4] = [
            [16, 16, 16],
            [24, 24, 24],
            [32, 32, 32],
            [15, 23, 43],
        ];
        for [r, g, b] in samples {
            let ri = i32::from(r);
            let gi = i32::from(g);
            let bi = i32::from(b);
            // Match h264_vt::rgba_to_nv12 BT.709 Studio-Range integer coefficients
            let y = (((47 * ri + 157 * gi + 16 * bi + 128) >> 8) + 16).clamp(16, 235) as u8;
            let u = (((-26 * ri - 87 * gi + 112 * bi + 128) >> 8) + 128).clamp(16, 240) as u8;
            let v = (((112 * ri - 102 * gi - 10 * bi + 128) >> 8) + 128).clamp(16, 240) as u8;

            let y_plane = [y; 4];
            let u_plane = [u; 1];
            let v_plane = [v; 1];
            let mut out = [0u8; 16];
            write_i420_bt709_studio_planes_to_rgba8(
                2, 2, &y_plane, 2, &u_plane, 1, &v_plane, 1, &mut out,
            );
            assert!(
                out[0].abs_diff(r) <= 1 && out[1].abs_diff(g) <= 1 && out[2].abs_diff(b) <= 1,
                "BT.709 dark color ({r},{g},{b}) decoded to ({},{},{})",
                out[0],
                out[1],
                out[2]
            );
            assert_eq!(out[3], 255);
        }
    }

    #[test]
    fn scaled_video_cache_invalidates_when_session_uid_changes() {
        let mut cache = ScaledVideoCache::default();
        let make_frame = |r: u8, g: u8, b: u8| {
            let mut rgba = vec![0u8; 4 * 4 * 4];
            for px in rgba.as_chunks_mut::<4>().0 {
                px.copy_from_slice(&[r, g, b, 255]);
            }
            SharedVideoFrame {
                width: 4,
                height: 4,
                codec_label: "Lossless RGBA",
                last_frame_yuv444: false,
                rgba: Arc::new(rgba),
            }
        };

        let frame_a = make_frame(220, 20, 30);
        let frame_b = make_frame(20, 40, 230);

        let scaled_a = cache.get_or_scale(1, 7, &frame_a, 2, 2);
        assert_eq!(scaled_a.len(), 2 * 2 * 4);
        assert_eq!(&scaled_a[0..4], &[220, 20, 30, 255]);

        // Same revision, src_w, src_h, dst_w, dst_h, but different session_uid -> must rescale.
        let scaled_b = cache.get_or_scale(2, 7, &frame_b, 2, 2);
        assert_eq!(scaled_b.len(), 2 * 2 * 4);
        assert_eq!(&scaled_b[0..4], &[20, 40, 230, 255]);
    }

    #[test]
    fn i420_bt709_simd_matches_reference_scalar_on_even_and_odd_dims() {
        let reference = |w: usize, h: usize, y: &[u8], u: &[u8], v: &[u8]| -> Vec<u8> {
            let uv_w = w.div_ceil(2);
            let mut out = vec![0u8; w * h * 4];
            for py in 0..h {
                for px in 0..w {
                    let c = i32::from(y[py * w + px]) - 16;
                    let d = i32::from(u[(py >> 1) * uv_w + (px >> 1)]) - 128;
                    let e = i32::from(v[(py >> 1) * uv_w + (px >> 1)]) - 128;
                    let y_term = 76_309 * c + 32_768;
                    let off = (py * w + px) * 4;
                    out[off] = ((y_term + 117_489 * e) >> 16).clamp(0, 255) as u8;
                    out[off + 1] = ((y_term - 13_975 * d - 34_925 * e) >> 16).clamp(0, 255) as u8;
                    out[off + 2] = ((y_term + 138_438 * d) >> 16).clamp(0, 255) as u8;
                    out[off + 3] = 255;
                }
            }
            out
        };

        for (w, h) in [(16usize, 8usize), (18, 6), (17, 7), (15, 5), (2, 2), (1, 1)] {
            let uv_w = w.div_ceil(2);
            let uv_h = h.div_ceil(2);
            let y: Vec<u8> = (0..(w * h)).map(|i| ((i * 37 + 13) % 256) as u8).collect();
            let u: Vec<u8> = (0..(uv_w * uv_h)).map(|i| ((i * 53 + 29) % 256) as u8).collect();
            let v: Vec<u8> = (0..(uv_w * uv_h)).map(|i| ((i * 71 + 97) % 256) as u8).collect();
            let expected = reference(w, h, &y, &u, &v);
            let mut actual = vec![0u8; w * h * 4];
            write_i420_bt709_studio_planes_to_rgba8(w, h, &y, w, &u, uv_w, &v, uv_w, &mut actual);
            assert_eq!(actual, expected, "mismatch for {w}x{h}");
        }
    }

    #[test]
    fn background_frame_scaler_reuses_pool_and_matches_cache() {
        let mut scaler = BackgroundFrameScaler::default();
        let src = SharedVideoFrame {
            width: 8,
            height: 8,
            codec_label: "H.264 (OpenH264)",
            last_frame_yuv444: false,
            rgba: Arc::new((0..(8 * 8 * 4)).map(|i| (i % 251) as u8).collect()),
        };
        let s1 = scaler.scale_frame(1, &src, 6, 4).expect("scaled 1");
        let ptr1 = s1.rgba.as_ptr();
        drop(s1);
        let s2 = scaler.scale_frame(2, &src, 6, 4).expect("scaled 2");
        assert_eq!(s2.rgba.as_ptr(), ptr1, "scaler pool must reuse freed buffer");

        let mut cache = ScaledVideoCache::default();
        let expected = cache.get_or_scale(1, 2, &src, 6, 4);
        assert_eq!(s2.rgba.as_slice(), expected);
    }
}
