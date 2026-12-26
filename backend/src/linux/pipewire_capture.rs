//! Long-lived Wayland `xdg-desktop-portal` + `dlopen("libpipewire-0.3.so.0")` capture engine.
//!
//! Lifecycle guarantees:
//! - Portal session (`RemoteDesktop + ScreenCast` or `ScreenCast`-only) stays open for the
//!   duration of desktop hosting rather than tearing down on 3s viewer idle.
//! - On viewer idle (> 3s), calls `pw_stream_set_active(stream, false)` (0% CPU, zero repeat
//!   consent popups, zero `restore_token` consumption); reconnect resumes via `set_active(true)`.
//! - Supports `SPA_DATA_MemPtr`, page-aligned `SPA_DATA_MemFd`, and `SPA_DATA_DmaBuf` (via
//!   `egl_detile::detile_dmabuf_to_rgba`), plus `SPA_META_Cursor` metadata compositing.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::ffi::{CString, c_char, c_int, c_void};
#[cfg(target_os = "linux")]
use std::ptr;
#[cfg(any(target_os = "linux", test))]
use std::sync::{Mutex, OnceLock};
#[cfg(any(target_os = "linux", test))]
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicI32;
#[cfg(target_os = "linux")]
use std::sync::{Arc, Condvar};
#[cfg(any(target_os = "linux", test))]
use std::time::{Duration, Instant};

use crate::desktop_host::DesktopMonitorInfo;
#[cfg(target_os = "linux")]
use crate::desktop_host::{
    DesktopInputState, MonitorRgbaSource, composite_monitors_into_rgba_canvas,
    compute_all_monitors_canvas_dims, compute_virtual_desktop_bounds,
};
#[cfg(target_os = "linux")]
use kuku_proto::KrpInputPacket;

#[cfg(target_os = "linux")]
use super::drm_uapi::{
    DRM_FORMAT_ABGR8888, DRM_FORMAT_ARGB8888, DRM_FORMAT_MOD_INVALID, DRM_FORMAT_XBGR8888,
    DRM_FORMAT_XRGB8888,
};
#[cfg(target_os = "linux")]
use super::egl_detile::{
    CursorOverlayDesc, DmaBufDesc, blend_rgba_cursor_scaled, detile_dmabuf_to_rgba,
    is_egl_detile_available, last_egl_vendor, query_supported_dmabuf_modifiers,
};
#[cfg(any(target_os = "linux", test))]
use super::pipewire_dl::NegotiatedVideoFormat;
#[cfg(target_os = "linux")]
use super::pipewire_dl::{
    PW_DIRECTION_INPUT, PW_STREAM_FLAG_AUTOCONNECT, PW_STREAM_FLAG_MAP_BUFFERS,
    PW_STREAM_STATE_ERROR, PW_STREAM_STATE_PAUSED, PW_STREAM_STATE_UNCONNECTED, PipeWireLib,
    PwBuffer, PwStreamEvents, SPA_DATA_DMABUF, SPA_DATA_MEMFD, SPA_DATA_MEMPTR, SPA_META_CURSOR,
    SPA_META_HEADER, SPA_PARAM_FORMAT, SPA_VIDEO_FORMAT_ABGR, SPA_VIDEO_FORMAT_ARGB,
    SPA_VIDEO_FORMAT_BGRA, SPA_VIDEO_FORMAT_BGRX, SPA_VIDEO_FORMAT_RGBA, SPA_VIDEO_FORMAT_RGBX,
    SPA_VIDEO_FORMAT_XBGR, SPA_VIDEO_FORMAT_XRGB, SpaHook, SpaMetaBitmap, SpaMetaCursor, SpaPod,
    build_enum_video_format_dmabuf_pod_single, build_enum_video_format_pod,
    build_param_buffers_pod, build_param_meta_pod, build_param_meta_range_pod,
    parse_negotiated_video_format_ptr,
};
use super::portal_dbus::PortalStreamInfo;
#[cfg(target_os = "linux")]
use super::portal_dbus::{
    PORTAL_CURSOR_EMBEDDED, PORTAL_CURSOR_METADATA, PortalNegotiatedSession, PortalSessionKind,
    open_portal_session_blocking,
};
#[cfg(target_os = "linux")]
use super::portal_input::PortalInputDispatcher;

/// Converts negotiated Portal `streams` into deterministic `DesktopMonitorInfo` list.
pub fn portal_streams_to_monitors(streams: &[PortalStreamInfo]) -> Vec<DesktopMonitorInfo> {
    streams
        .iter()
        .enumerate()
        .map(|(idx, s)| {
            let suffix = if idx == 0 { " (Primary)" } else { "" };
            let tag = s
                .mapping_id
                .as_deref()
                .filter(|m| !m.is_empty())
                .unwrap_or("Wayland");
            DesktopMonitorInfo {
                id: format!("display-{idx}"),
                name: format!("Display {} · {tag} [Portal]{suffix}", idx + 1),
                width: s.logical_w.max(1),
                height: s.logical_h.max(1),
                pixel_width: 0,
                pixel_height: 0,
                origin_x: s.logical_x,
                origin_y: s.logical_y,
                refresh_rate: 60,
                is_primary: idx == 0,
                is_virtual: false,
                native_id: u64::from(s.node_id),
            }
        })
        .collect()
}

#[cfg(target_os = "linux")]
#[derive(Clone, Default)]
struct CachedCursorBitmap {
    cursor_id: u32,
    x: i32,
    y: i32,
    hot_x: i32,
    hot_y: i32,
    width: u32,
    height: u32,
    rgba: Vec<u8>,
    bitmap_hash: u64,
    cached_key: Option<(u32, i32, i32, u32, u32, u64)>,
    cached_shape: Option<kuku_proto::CursorShapeSync>,
    visible: bool,
    has_meta: bool,
}

#[cfg(target_os = "linux")]
#[inline]
fn fnv1a_64_bytes(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(any(target_os = "linux", test))]
const PW_STREAM_STATE_PAUSED_VAL: i32 = 2;
#[cfg(any(target_os = "linux", test))]
const PW_STREAM_STATE_STREAMING_VAL: i32 = 3;
#[cfg(any(target_os = "linux", test))]
const PW_UNFIXATED_SHM_FALLBACK_MS: u64 = 800;
#[cfg(any(target_os = "linux", test))]
const PW_STREAM_STALL_RECREATE_MS: u64 = 2_000;
#[cfg(any(target_os = "linux", test))]
const PW_RESUME_FRAME_TIMEOUT_MS: u64 = 3_000;

#[cfg(any(target_os = "linux", test))]
fn reset_stream_format_on_param_null(
    negotiated: &Mutex<Option<NegotiatedVideoFormat>>,
    unfixated_since: &Mutex<Option<Instant>>,
    shm_fallback_sent: &AtomicBool,
    dmabuf_fail_streak: &AtomicU32,
    renegotiating_since: &Mutex<Option<Instant>>,
    idle_paused: bool,
    now: Instant,
) {
    if let Ok(mut g) = negotiated.lock() {
        *g = None;
    }
    if let Ok(mut u) = unfixated_since.lock() {
        *u = None;
    }
    shm_fallback_sent.store(false, Ordering::Release);
    dmabuf_fail_streak.store(0, Ordering::Release);
    if let Ok(mut r) = renegotiating_since.lock() {
        *r = if idle_paused { None } else { Some(now) };
    }
}

#[cfg(any(target_os = "linux", test))]
fn handle_unfixated_modifier_format(
    negotiated: &Mutex<Option<NegotiatedVideoFormat>>,
    unfixated_since: &Mutex<Option<Instant>>,
    shm_fallback_sent: &AtomicBool,
    renegotiating_since: &Mutex<Option<Instant>>,
    idle_paused: bool,
    now: Instant,
) {
    let had_negotiated = negotiated
        .lock()
        .ok()
        .map(|mut g| g.take().is_some())
        .unwrap_or(false);
    if idle_paused {
        if let Ok(mut u) = unfixated_since.lock() {
            *u = None;
        }
        if let Ok(mut r) = renegotiating_since.lock() {
            *r = None;
        }
        if had_negotiated {
            shm_fallback_sent.store(false, Ordering::Release);
        }
        return;
    }
    let newly_unfixated = unfixated_since
        .lock()
        .ok()
        .map(|mut u| {
            let was_none = u.is_none();
            u.get_or_insert(now);
            was_none
        })
        .unwrap_or(false);
    if had_negotiated || newly_unfixated {
        shm_fallback_sent.store(false, Ordering::Release);
    }
    if let Ok(mut r) = renegotiating_since.lock() {
        r.get_or_insert(now);
    }
}

#[cfg(any(target_os = "linux", test))]
fn reset_stream_timers_on_resume(
    negotiated: &Mutex<Option<NegotiatedVideoFormat>>,
    unexpected_pause_since: &Mutex<Option<Instant>>,
    unfixated_since: &Mutex<Option<Instant>>,
    renegotiating_since: &Mutex<Option<Instant>>,
    resumed_awaiting_frame_since: &Mutex<Option<Instant>>,
    has_cached_frame: bool,
    now: Instant,
) {
    let was_unexpectedly_paused = unexpected_pause_since
        .lock()
        .ok()
        .is_some_and(|g| g.is_some());
    if let Ok(mut p) = unexpected_pause_since.lock() {
        *p = None;
    }
    if let Ok(mut u) = unfixated_since.lock() {
        *u = None;
    }
    let has_negotiated = negotiated.lock().ok().is_some_and(|g| g.is_some());
    if let Ok(mut r) = renegotiating_since.lock() {
        *r = if has_negotiated { None } else { Some(now) };
    }
    // `set_active_streams(&[])` keeps PipeWire `STREAMING` so static GNOME/Mutter desktops emit
    // zero new damage buffers on reconnect; only arm the 3s resume-frame stall timer when we
    // lack a negotiated format, lack a cached frame, or recovered from an unexpected pause.
    if let Ok(mut ra) = resumed_awaiting_frame_since.lock() {
        *ra = if !has_negotiated || !has_cached_frame || was_unexpectedly_paused {
            Some(now)
        } else {
            None
        };
    }
}

// Keep width/height coherent while publishing a live format from the PipeWire
// callback. The first concrete format is the reference for the session's
// Portal-reported logical size, not itself a logical size.
#[cfg(any(target_os = "linux", test))]
#[derive(Default)]
struct NegotiatedDimensions {
    initial: AtomicU64,
    current: AtomicU64,
}

#[cfg(any(target_os = "linux", test))]
impl NegotiatedDimensions {
    fn record(&self, width: u32, height: u32) -> bool {
        if width == 0 || height == 0 {
            return false;
        }
        let packed = (u64::from(width) << 32) | u64::from(height);
        let _ = self.initial.compare_exchange(0, packed, Ordering::AcqRel, Ordering::Acquire);
        self.current.swap(packed, Ordering::AcqRel) != packed
    }

    fn update_logical_size(&self, stream: &mut PortalStreamInfo) {
        let current = self.current.load(Ordering::Acquire);
        if current == 0 {
            return;
        }
        let unpack = |packed: u64| ((packed >> 32) as u32, packed as u32);
        let (width, height) = unpack(current);
        if !stream.size_reported {
            (stream.logical_w, stream.logical_h) = (width, height);
            return;
        }
        let initial = self.initial.load(Ordering::Acquire);
        if current == initial || initial == 0 {
            return;
        }
        // Estimate the changed logical dimensions at the initial scale. Do
        // not invent a new scale or position from a PipeWire frame size.
        let (initial_w, initial_h) = unpack(initial);
        let scale = |logical: u32, physical: u32, initial: u32| {
            let rounded = (u64::from(logical) * u64::from(physical) + u64::from(initial) / 2)
                / u64::from(initial);
            rounded.clamp(1, u64::from(u32::MAX)) as u32
        };
        stream.logical_w = scale(stream.logical_w, width, initial_w);
        stream.logical_h = scale(stream.logical_h, height, initial_h);
    }
}

#[cfg(any(target_os = "linux", test))]
fn apply_concrete_negotiated_format(
    negotiated: &Mutex<Option<NegotiatedVideoFormat>>,
    unfixated_since: &Mutex<Option<Instant>>,
    renegotiating_since: &Mutex<Option<Instant>>,
    dimensions: &NegotiatedDimensions,
    fmt: NegotiatedVideoFormat,
) -> bool {
    if let Ok(mut u) = unfixated_since.lock() {
        *u = None;
    }
    if let Ok(mut r) = renegotiating_since.lock() {
        *r = None;
    }
    let dims_changed = dimensions.record(fmt.width, fmt.height);
    if let Ok(mut g) = negotiated.lock() {
        *g = Some(fmt);
    }
    dims_changed
}

#[cfg(any(target_os = "linux", test))]
fn update_unexpected_pause_on_state_change(
    idle_paused: &AtomicBool,
    unexpected_pause_since: &Mutex<Option<Instant>>,
    old_state: i32,
    new_state: i32,
    now: Instant,
) {
    if new_state == PW_STREAM_STATE_STREAMING_VAL || idle_paused.load(Ordering::Acquire) {
        if let Ok(mut p) = unexpected_pause_since.lock() {
            *p = None;
        }
    } else if old_state == PW_STREAM_STATE_STREAMING_VAL && new_state == PW_STREAM_STATE_PAUSED_VAL
        && let Ok(mut p) = unexpected_pause_since.lock()
    {
        p.get_or_insert(now);
    }
}

#[cfg(any(target_os = "linux", test))]
fn is_stream_stalled_without_fresh_frame(
    now: Instant,
    unexpected_pause_since: Option<Instant>,
    renegotiating_since: Option<Instant>,
    resumed_awaiting_frame_since: Option<Instant>,
    last_video_frame_at: Option<Instant>,
    stall_threshold: Duration,
    resume_stall_threshold: Duration,
) -> bool {
    let stalled_from = |since: Option<Instant>, threshold: Duration| -> bool {
        let Some(ts) = since else {
            return false;
        };
        let no_fresh_frame = last_video_frame_at.is_none_or(|f_ts| f_ts < ts);
        no_fresh_frame && now.saturating_duration_since(ts) >= threshold
    };
    stalled_from(unexpected_pause_since, stall_threshold)
        || stalled_from(renegotiating_since, stall_threshold)
        || stalled_from(resumed_awaiting_frame_since, resume_stall_threshold)
}

#[cfg(any(target_os = "linux", test))]
fn should_trigger_shm_fallback(
    stream_broken: bool,
    has_negotiated: bool,
    unfixated_since: Option<Instant>,
    shm_fallback_sent: bool,
    now: Instant,
    threshold: Duration,
) -> bool {
    !stream_broken
        && !has_negotiated
        && !shm_fallback_sent
        && unfixated_since.is_some_and(|t| now.saturating_duration_since(t) >= threshold)
}

#[cfg(target_os = "linux")]
struct StreamFrameSlot {
    src_width: u32,
    src_height: u32,
    width: u32,
    height: u32,
    seq: u32,
    captured_at: Instant,
    rgba: Arc<Vec<u8>>,
    cursor: Option<CachedCursorBitmap>,
}

/// Result of querying the active PipeWire ScreenCast portal stream for a new desktop frame.
#[cfg(target_os = "linux")]
pub enum PortalCaptureOutcome {
    NewFrame {
        width: u32,
        height: u32,
        rgba: Arc<Vec<u8>>,
    },
    Unchanged,
}

#[cfg(target_os = "linux")]
struct CachedMemFdMap {
    ptr: *mut c_void,
    map_len: usize,
    delta: usize,
    fd: i32,
    raw_off: usize,
    maxsize: usize,
}

#[cfg(target_os = "linux")]
unsafe impl Send for CachedMemFdMap {}

#[cfg(target_os = "linux")]
impl Drop for CachedMemFdMap {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.ptr != libc::MAP_FAILED && self.map_len > 0 {
            unsafe {
                let _ = libc::munmap(self.ptr, self.map_len);
            }
        }
    }
}

#[cfg(target_os = "linux")]
struct StreamCallbackCtx {
    lib: &'static PipeWireLib,
    node_id: u32,
    pw_loop: *mut c_void,
    stream: *mut c_void,
    negotiated: Mutex<Option<NegotiatedVideoFormat>>,
    unfixated_since: Mutex<Option<Instant>>,
    renegotiating_since: Mutex<Option<Instant>>,
    shm_fallback_sent: AtomicBool,
    idle_paused: AtomicBool,
    pw_state: AtomicI32,
    unexpected_pause_since: Mutex<Option<Instant>>,
    resumed_awaiting_frame_since: Mutex<Option<Instant>>,
    dimensions: NegotiatedDimensions,
    cursor_cache: Mutex<CachedCursorBitmap>,
    latest_frame: Mutex<Option<StreamFrameSlot>>,
    frame_cond: Condvar,
    seq: AtomicU32,
    last_consumed_seq: AtomicU32,
    max_short_edge: AtomicU32,
    dmabuf_fail_streak: AtomicU32,
    first_frame_logged: AtomicBool,
    stream_broken: AtomicBool,
    scratch: Mutex<Vec<u8>>,
    memfd_cache: Mutex<HashMap<usize, CachedMemFdMap>>,
}

#[cfg(target_os = "linux")]
unsafe impl Send for StreamCallbackCtx {}
#[cfg(target_os = "linux")]
unsafe impl Sync for StreamCallbackCtx {}

#[cfg(target_os = "linux")]
fn env_force_pw_shm() -> bool {
    std::env::var("KUKU_PW_FORCE_SHM").ok().is_some_and(|v| {
        let t = v.trim();
        t == "1" || t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("yes")
    })
}

#[cfg(target_os = "linux")]
fn spa_data_type_label(data_type: u32) -> &'static str {
    match data_type {
        SPA_DATA_DMABUF => "DMABUF",
        SPA_DATA_MEMFD => "MemFd",
        SPA_DATA_MEMPTR => "MemPtr",
        _ => "unknown",
    }
}

#[cfg(target_os = "linux")]
fn format_drm_fourcc(fourcc: u32) -> String {
    let bytes = fourcc.to_le_bytes();
    let chars: String = bytes
        .iter()
        .map(|&b| {
            if b.is_ascii_graphic() {
                b as char
            } else {
                '?'
            }
        })
        .collect();
    format!("{chars}(0x{fourcc:08x})")
}

#[cfg(target_os = "linux")]
fn spa_format_to_drm_fourcc(spa_fmt: u32) -> u32 {
    match spa_fmt {
        SPA_VIDEO_FORMAT_BGRX => DRM_FORMAT_XRGB8888,
        SPA_VIDEO_FORMAT_BGRA => DRM_FORMAT_ARGB8888,
        SPA_VIDEO_FORMAT_RGBX => DRM_FORMAT_XBGR8888,
        SPA_VIDEO_FORMAT_RGBA => super::drm_uapi::DRM_FORMAT_ABGR8888,
        _ => DRM_FORMAT_XRGB8888,
    }
}

#[cfg(target_os = "linux")]
fn copy_raw_pixels_to_rgba(
    spa_fmt: u32,
    src: &[u8],
    src_stride: usize,
    width: u32,
    height: u32,
    keep_alpha: bool,
    dst: &mut Vec<u8>,
) -> bool {
    let w = width as usize;
    let h = height as usize;
    if w == 0 || h == 0 || src_stride < w * 4 {
        return false;
    }
    let needed_src = src_stride.saturating_mul(h);
    if src.len() < needed_src {
        return false;
    }
    let dst_stride = w * 4;
    dst.resize(dst_stride * h, 0);

    match spa_fmt {
        SPA_VIDEO_FORMAT_BGRX | SPA_VIDEO_FORMAT_BGRA => {
            if keep_alpha && spa_fmt == SPA_VIDEO_FORMAT_BGRA {
                for y in 0..h {
                    let srow = &src[y * src_stride..y * src_stride + dst_stride];
                    let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
                    for (sp, dp) in srow
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(drow.as_chunks_mut::<4>().0.iter_mut())
                    {
                        dp[0] = sp[2];
                        dp[1] = sp[1];
                        dp[2] = sp[0];
                        dp[3] = sp[3];
                    }
                }
            } else {
                for y in 0..h {
                    let srow = &src[y * src_stride..y * src_stride + dst_stride];
                    let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
                    crate::desktop_host::bgra_to_rgba_u32(srow, drow);
                }
            }
            true
        }
        SPA_VIDEO_FORMAT_RGBX | SPA_VIDEO_FORMAT_RGBA => {
            if keep_alpha && spa_fmt == SPA_VIDEO_FORMAT_RGBA {
                if src_stride == dst_stride {
                    dst[..dst_stride * h].copy_from_slice(&src[..dst_stride * h]);
                } else {
                    for y in 0..h {
                        let srow = &src[y * src_stride..y * src_stride + dst_stride];
                        let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
                        drow.copy_from_slice(srow);
                    }
                }
            } else {
                for y in 0..h {
                    let srow = &src[y * src_stride..y * src_stride + dst_stride];
                    let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
                    for (sp, dp) in srow
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(drow.as_chunks_mut::<4>().0.iter_mut())
                    {
                        let word = u32::from_ne_bytes(*sp) | u32::from_ne_bytes([0, 0, 0, 0xFF]);
                        *dp = word.to_ne_bytes();
                    }
                }
            }
            true
        }
        SPA_VIDEO_FORMAT_XRGB | SPA_VIDEO_FORMAT_ARGB => {
            for y in 0..h {
                let srow = &src[y * src_stride..y * src_stride + dst_stride];
                let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
                for i in 0..w {
                    let o = i * 4;
                    drow[o] = srow[o + 1];
                    drow[o + 1] = srow[o + 2];
                    drow[o + 2] = srow[o + 3];
                    drow[o + 3] = if keep_alpha && spa_fmt == SPA_VIDEO_FORMAT_ARGB {
                        srow[o]
                    } else {
                        255
                    };
                }
            }
            true
        }
        SPA_VIDEO_FORMAT_XBGR | SPA_VIDEO_FORMAT_ABGR => {
            for y in 0..h {
                let srow = &src[y * src_stride..y * src_stride + dst_stride];
                let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
                for i in 0..w {
                    let o = i * 4;
                    drow[o] = srow[o + 3];
                    drow[o + 1] = srow[o + 2];
                    drow[o + 2] = srow[o + 1];
                    drow[o + 3] = if keep_alpha && spa_fmt == SPA_VIDEO_FORMAT_ABGR {
                        srow[o]
                    } else {
                        255
                    };
                }
            }
            true
        }
        _ => false,
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn on_pw_state_changed(
    data: *mut c_void,
    old: i32,
    state: i32,
    error: *const c_char,
) {
    if data.is_null() {
        return;
    }
    let ctx = unsafe { &*(data.cast::<StreamCallbackCtx>()) };
    ctx.pw_state.store(state, Ordering::Release);
    update_unexpected_pause_on_state_change(
        &ctx.idle_paused,
        &ctx.unexpected_pause_since,
        old,
        state,
        Instant::now(),
    );
    if state == PW_STREAM_STATE_ERROR || (old >= PW_STREAM_STATE_PAUSED && state == PW_STREAM_STATE_UNCONNECTED) {
        ctx.stream_broken.store(true, Ordering::Release);
        let msg = if error.is_null() {
            if state == PW_STREAM_STATE_UNCONNECTED {
                "disconnected"
            } else {
                "unknown"
            }
        } else {
            unsafe { std::ffi::CStr::from_ptr(error) }
                .to_str()
                .unwrap_or("invalid-utf8")
        };
        tracing::warn!(node_id = ctx.node_id, old, state, error = msg, "PipeWire stream terminated/error");
        ctx.frame_cond.notify_all();
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn on_pw_param_changed(
    data: *mut c_void,
    id: u32,
    param: *const SpaPod,
) {
    if data.is_null() || id != SPA_PARAM_FORMAT {
        return;
    }
    let ctx = unsafe { &*(data.cast::<StreamCallbackCtx>()) };
    let is_idle_paused = ctx.idle_paused.load(Ordering::Acquire);
    if param.is_null() {
        reset_stream_format_on_param_null(
            &ctx.negotiated,
            &ctx.unfixated_since,
            &ctx.shm_fallback_sent,
            &ctx.dmabuf_fail_streak,
            &ctx.renegotiating_since,
            is_idle_paused,
            Instant::now(),
        );
        tracing::info!(
            node_id = ctx.node_id,
            idle_paused = is_idle_paused,
            "PipeWire SPA_PARAM_FORMAT cleared; awaiting stream renegotiation"
        );
        ctx.frame_cond.notify_all();
        return;
    }
    let Some(fmt) = (unsafe { parse_negotiated_video_format_ptr(param) }) else {
        return;
    };

    // Consumer must NOT push `SPA_PARAM_EnumFormat` from `param_changed`: let the PipeWire
    // producer (Mutter/KWin/xdpw) fixate `SPA_FORMAT_VIDEO_MODIFIER` or fall back to SHM.
    if fmt.modifier.is_some() && !fmt.modifier_fixated {
        handle_unfixated_modifier_format(
            &ctx.negotiated,
            &ctx.unfixated_since,
            &ctx.shm_fallback_sent,
            &ctx.renegotiating_since,
            is_idle_paused,
            Instant::now(),
        );
        tracing::info!(
            node_id = ctx.node_id,
            spa_format = fmt.spa_format,
            width = fmt.width,
            height = fmt.height,
            candidates = ?fmt.candidate_modifiers,
            "PipeWire format has unfixated modifier; waiting for producer fixation"
        );
        return;
    }

    let allow_dmabuf = fmt.modifier.is_some();
    tracing::info!(
        node_id = ctx.node_id,
        spa_format = fmt.spa_format,
        width = fmt.width,
        height = fmt.height,
        modifier = ?fmt.modifier,
        allow_dmabuf,
        "PipeWire negotiated video format"
    );

    let dims_changed = apply_concrete_negotiated_format(
        &ctx.negotiated,
        &ctx.unfixated_since,
        &ctx.renegotiating_since,
        &ctx.dimensions,
        fmt,
    );
    if dims_changed {
        crate::desktop_host::platform::invalidate_monitor_cache();
    }

    let bufs_pod = build_param_buffers_pod(allow_dmabuf);
    let hdr_pod = build_param_meta_pod(SPA_META_HEADER, 32);
    let cur_pod = build_param_meta_range_pod(SPA_META_CURSOR, 65_584, 28, 4_194_352);
    let mut params = [
        bufs_pod.as_pod_ptr(),
        hdr_pod.as_pod_ptr(),
        cur_pod.as_pod_ptr(),
    ];
    unsafe {
        let _ = (ctx.lib.pw_stream_update_params)(ctx.stream, params.as_mut_ptr(), 3);
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn on_pw_process(data: *mut c_void) {
    if data.is_null() {
        return;
    }
    let ctx = unsafe { &*(data.cast::<StreamCallbackCtx>()) };

    let mut latest_buf: *mut PwBuffer = ptr::null_mut();
    loop {
        let b = unsafe { (ctx.lib.pw_stream_dequeue_buffer)(ctx.stream) };
        if b.is_null() {
            break;
        }
        if !latest_buf.is_null() {
            unsafe {
                let _ = (ctx.lib.pw_stream_queue_buffer)(ctx.stream, latest_buf);
            }
        }
        latest_buf = b;
    }
    if latest_buf.is_null() {
        return;
    }
    // Keep the PipeWire stream alive while idle-paused so WirePlumber's 5s suspend timeout and
    // Mutter/KWin `SPA_PARAM_FORMAT=NULL` / `UNCONNECTED` teardown never trigger; recycle incoming
    // damage buffers immediately with zero EGL/mmap/copy work.
    if ctx.idle_paused.load(Ordering::Acquire) {
        unsafe {
            let _ = (ctx.lib.pw_stream_queue_buffer)(ctx.stream, latest_buf);
        }
        return;
    }

    let spa_buf = unsafe { (*latest_buf).buffer };
    if spa_buf.is_null() {
        unsafe {
            let _ = (ctx.lib.pw_stream_queue_buffer)(ctx.stream, latest_buf);
        }
        return;
    }

    let n_metas = unsafe { (*spa_buf).n_metas } as usize;
    let metas_ptr = unsafe { (*spa_buf).metas };
    let mut cursor_snapshot: Option<CachedCursorBitmap> = None;

    if !metas_ptr.is_null() && n_metas > 0 {
        let metas = unsafe { std::slice::from_raw_parts(metas_ptr, n_metas.min(16)) };
        for m in metas {
            if m.type_id == SPA_META_CURSOR
                && !m.data.is_null()
                && (m.size as usize) >= std::mem::size_of::<SpaMetaCursor>()
            {
                let cur = unsafe { *(m.data.cast::<SpaMetaCursor>()) };
                if let Ok(mut cg) = ctx.cursor_cache.lock() {
                    cg.has_meta = true;
                    if cur.id == 0 {
                        cg.cursor_id = 0;
                        cg.visible = false;
                        cg.width = 0;
                        cg.height = 0;
                        cg.rgba.clear();
                        cg.bitmap_hash = 0;
                        cg.cached_key = None;
                        cg.cached_shape = Some(kuku_proto::CursorShapeSync {
                            shape: kuku_proto::CursorShapeKind::Hidden,
                            visible: false,
                            hot_x: 0,
                            hot_y: 0,
                        });
                    } else {
                        cg.cursor_id = cur.id;
                        cg.visible = true;
                        cg.x = cur.position.x;
                        cg.y = cur.position.y;
                        cg.hot_x = cur.hotspot.x;
                        cg.hot_y = cur.hotspot.y;
                        if cur.bitmap_offset != 0
                            && cur.bitmap_offset as usize >= std::mem::size_of::<SpaMetaCursor>()
                            && (cur.bitmap_offset as usize) + std::mem::size_of::<SpaMetaBitmap>()
                                <= m.size as usize
                        {
                            let bmp_ptr = unsafe {
                                m.data.cast::<u8>().add(cur.bitmap_offset as usize)
                            };
                            let bmp = unsafe { *(bmp_ptr.cast::<SpaMetaBitmap>()) };
                            let bw = bmp.size.width;
                            let bh = bmp.size.height;
                            if bw == 0 || bh == 0 {
                                cg.width = 0;
                                cg.height = 0;
                                cg.rgba.clear();
                                cg.bitmap_hash = 0;
                                cg.cached_key = None;
                                cg.cached_shape = None;
                            } else if bw <= 512 && bh <= 512 && bmp.stride > 0 {
                                let px_off =
                                    (cur.bitmap_offset as usize).saturating_add(bmp.offset as usize);
                                let total_needed =
                                    px_off.saturating_add((bmp.stride as usize) * (bh as usize));
                                if total_needed <= m.size as usize {
                                    let px_bytes = unsafe {
                                        std::slice::from_raw_parts(
                                            m.data.cast::<u8>().add(px_off),
                                            (bmp.stride as usize) * (bh as usize),
                                        )
                                    };
                                    let mut bmp_rgba = Vec::new();
                                    if copy_raw_pixels_to_rgba(
                                        bmp.format,
                                        px_bytes,
                                        bmp.stride as usize,
                                        bw,
                                        bh,
                                        true,
                                        &mut bmp_rgba,
                                    ) {
                                        cg.bitmap_hash = fnv1a_64_bytes(&bmp_rgba);
                                        cg.width = bw;
                                        cg.height = bh;
                                        cg.rgba = bmp_rgba;
                                    }
                                }
                            }
                        }
                        if cg.visible && cg.width > 0 && cg.height > 0 {
                            let cache_key = (
                                cg.cursor_id,
                                cg.hot_x,
                                cg.hot_y,
                                cg.width,
                                cg.height,
                                cg.bitmap_hash,
                            );
                            if cg.cached_key != Some(cache_key) {
                                let sync = classify_portal_cursor_rgba(
                                    true,
                                    cg.width,
                                    cg.height,
                                    cg.hot_x,
                                    cg.hot_y,
                                    &cg.rgba,
                                );
                                cg.cached_key = Some(cache_key);
                                cg.cached_shape = Some(sync);
                            }
                            cursor_snapshot = Some(cg.clone());
                        }
                    }
                }
            }
        }
    }

    let fmt_opt = ctx.negotiated.lock().ok().and_then(|g| g.clone());
    let n_datas = unsafe { (*spa_buf).n_datas } as usize;
    let datas_ptr = unsafe { (*spa_buf).datas };
    let mut converted_dims: Option<(u32, u32)> = None;

    if let Some(fmt) = fmt_opt
        && !datas_ptr.is_null()
        && n_datas > 0
    {
        let datas = unsafe { std::slice::from_raw_parts(datas_ptr, n_datas.min(4)) };
        let d0 = &datas[0];
        let chunk_corrupted = !d0.chunk.is_null() && (unsafe { (*d0.chunk).flags } & 1) != 0;
        let chunk_empty = !d0.chunk.is_null() && unsafe { (*d0.chunk).size } == 0;
        let chunk_stride = if d0.chunk.is_null() {
            (fmt.width as usize) * 4
        } else {
            let cs = unsafe { (*d0.chunk).stride };
            if cs > 0 {
                cs as usize
            } else {
                (fmt.width as usize) * 4
            }
        };
        let chunk_offset = if d0.chunk.is_null() {
            0usize
        } else {
            unsafe { (*d0.chunk).offset as usize }
        };

        if !chunk_corrupted && !chunk_empty && let Ok(mut scratch) = ctx.scratch.lock() {
            if d0.type_id == SPA_DATA_MEMPTR && !d0.data.is_null() && d0.maxsize > 0 {
                let slice =
                    unsafe { std::slice::from_raw_parts(d0.data.cast::<u8>(), d0.maxsize as usize) };
                if chunk_offset < slice.len()
                    && copy_raw_pixels_to_rgba(
                        fmt.spa_format,
                        &slice[chunk_offset..],
                        chunk_stride,
                        fmt.width,
                        fmt.height,
                        false,
                        &mut scratch,
                    )
                {
                    converted_dims = Some((fmt.width, fmt.height));
                }
            } else if d0.type_id == SPA_DATA_MEMFD && d0.fd >= 0 && d0.maxsize > 0 {
                if !d0.data.is_null() {
                    let slice = unsafe {
                        std::slice::from_raw_parts(d0.data.cast::<u8>(), d0.maxsize as usize)
                    };
                    if chunk_offset < slice.len()
                        && copy_raw_pixels_to_rgba(
                            fmt.spa_format,
                            &slice[chunk_offset..],
                            chunk_stride,
                            fmt.width,
                            fmt.height,
                            false,
                            &mut scratch,
                        )
                    {
                        converted_dims = Some((fmt.width, fmt.height));
                    }
                } else {
                    let buf_key = latest_buf as usize;
                    let raw_off = d0.mapoffset as usize;
                    let maxsize = d0.maxsize as usize;
                    let fd = d0.fd as c_int;
                    let mut cache = ctx.memfd_cache.lock().ok();
                    let cache_hit = cache.as_ref().and_then(|m| m.get(&buf_key)).is_some_and(
                        |entry| {
                            entry.fd == fd
                                && entry.raw_off == raw_off
                                && entry.maxsize == maxsize
                        },
                    );
                    if !cache_hit && let Some(ref mut m) = cache {
                        let page_size =
                            unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(4096) as usize;
                        let aligned_off = raw_off & !(page_size - 1);
                        let delta = raw_off - aligned_off;
                        let map_len = delta.saturating_add(maxsize);
                        let ptr = unsafe {
                            libc::mmap(
                                ptr::null_mut(),
                                map_len,
                                libc::PROT_READ,
                                libc::MAP_SHARED,
                                fd,
                                aligned_off as libc::off_t,
                            )
                        };
                        if ptr != libc::MAP_FAILED {
                            m.insert(
                                buf_key,
                                CachedMemFdMap {
                                    ptr,
                                    map_len,
                                    delta,
                                    fd,
                                    raw_off,
                                    maxsize,
                                },
                            );
                        } else {
                            m.remove(&buf_key);
                        }
                    }
                    if let Some(entry) = cache.as_ref().and_then(|m| m.get(&buf_key)) {
                        let mapped = unsafe {
                            std::slice::from_raw_parts(entry.ptr.cast::<u8>(), entry.map_len)
                        };
                        let start = entry.delta.saturating_add(chunk_offset);
                        if start < mapped.len()
                            && copy_raw_pixels_to_rgba(
                                fmt.spa_format,
                                &mapped[start..],
                                chunk_stride,
                                fmt.width,
                                fmt.height,
                                false,
                                &mut scratch,
                            )
                        {
                            converted_dims = Some((fmt.width, fmt.height));
                        }
                    }
                }
            } else if d0.type_id == SPA_DATA_DMABUF && d0.fd >= 0 {
                let mut fds = [-1i32; 4];
                let mut offsets = [0u32; 4];
                let mut pitches = [0u32; 4];
                let mut modifiers = [0u64; 4];
                let mut num_planes = 0usize;
                let mod_val = fmt.modifier.unwrap_or(0);
                for (i, di) in datas.iter().enumerate() {
                    if di.type_id != SPA_DATA_DMABUF || di.fd < 0 {
                        break;
                    }
                    let c_off = if di.chunk.is_null() {
                        0u32
                    } else {
                        unsafe { (*di.chunk).offset }
                    };
                    let c_stride = if !di.chunk.is_null() && unsafe { (*di.chunk).stride > 0 } {
                        unsafe { (*di.chunk).stride as u32 }
                    } else {
                        chunk_stride as u32
                    };
                    fds[i] = di.fd as i32;
                    offsets[i] = di.mapoffset.saturating_add(c_off);
                    pitches[i] = c_stride;
                    modifiers[i] = mod_val;
                    num_planes += 1;
                }
                if num_planes > 0 {
                    let desc = DmaBufDesc {
                        width: fmt.width,
                        height: fmt.height,
                        fourcc: spa_format_to_drm_fourcc(fmt.spa_format),
                        num_planes,
                        fds,
                        offsets,
                        pitches,
                        modifiers,
                        has_modifiers: fmt.modifier.is_some()
                            && mod_val != DRM_FORMAT_MOD_INVALID,
                        crop: None,
                    };
                    let max_short = ctx.max_short_edge.load(Ordering::Relaxed);
                    if let Some((dw, dh)) =
                        detile_dmabuf_to_rgba(None, &desc, max_short, false, &mut scratch)
                    {
                        converted_dims = Some((dw, dh));
                    } else {
                        let streak = ctx.dmabuf_fail_streak.fetch_add(1, Ordering::AcqRel) + 1;
                        let egl_poisoned = !is_egl_detile_available();
                        if streak == 1 || streak == 3 {
                            tracing::warn!(
                                node_id = ctx.node_id,
                                streak,
                                egl_poisoned,
                                width = fmt.width,
                                height = fmt.height,
                                fourcc = desc.fourcc,
                                modifier = ?fmt.modifier,
                                "PipeWire DMA-BUF detile failed"
                            );
                        }
                        if (streak == 3 || (egl_poisoned && streak == 1))
                            && !ctx.shm_fallback_sent.swap(true, Ordering::AcqRel)
                        {
                            let shm_pod = build_enum_video_format_pod(60);
                            let mut params = [shm_pod.as_pod_ptr()];
                            let rc = unsafe {
                                (ctx.lib.pw_stream_update_params)(
                                    ctx.stream,
                                    params.as_mut_ptr(),
                                    1,
                                )
                            };
                            tracing::warn!(
                                node_id = ctx.node_id,
                                egl_poisoned,
                                rc,
                                "Triggered PipeWire DMA-BUF -> SHM fallback renegotiation"
                            );
                        }
                    }
                }
            }

            if let Some((fw, fh)) = converted_dims {
                ctx.dmabuf_fail_streak.store(0, Ordering::Release);
                if let Ok(mut r) = ctx.renegotiating_since.lock() {
                    *r = None;
                }
                if let Ok(mut p) = ctx.unexpected_pause_since.lock() {
                    *p = None;
                }
                if let Ok(mut ra) = ctx.resumed_awaiting_frame_since.lock() {
                    *ra = None;
                }
                if !ctx.first_frame_logged.swap(true, Ordering::AcqRel) {
                    let fourcc = spa_format_to_drm_fourcc(fmt.spa_format);
                    let egl_vendor = last_egl_vendor().unwrap_or_else(|| "none".to_owned());
                    tracing::info!(
                        node_id = ctx.node_id,
                        src_width = fmt.width,
                        src_height = fmt.height,
                        width = fw,
                        height = fh,
                        data_type = spa_data_type_label(d0.type_id),
                        data_type_id = d0.type_id,
                        fourcc = %format_drm_fourcc(fourcc),
                        spa_format = fmt.spa_format,
                        modifier = ?fmt.modifier,
                        egl_vendor = %egl_vendor,
                        "Received first PipeWire ScreenCast frame"
                    );
                }
                let seq = ctx.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1).max(1);
                let mut pooled_swap = crate::desktop_host::take_pooled_rgba_vec(0);
                std::mem::swap(&mut pooled_swap, &mut *scratch);
                let out_arc = Arc::new(pooled_swap);
                let evicted = if let Ok(mut fg) = ctx.latest_frame.lock() {
                    let prev = fg.take();
                    *fg = Some(StreamFrameSlot {
                        src_width: fmt.width,
                        src_height: fmt.height,
                        width: fw,
                        height: fh,
                        seq,
                        captured_at: Instant::now(),
                        rgba: out_arc,
                        cursor: cursor_snapshot,
                    });
                    ctx.frame_cond.notify_all();
                    prev
                } else {
                    None
                };
                if let Some(old) = evicted {
                    crate::desktop_host::recycle_rgba_arc(old.rgba);
                }
                crate::desktop_host::notify_capture_worker();
            }
        } else if !chunk_corrupted
            && chunk_empty
            && let Some(cs) = cursor_snapshot
            && let Ok(mut fg) = ctx.latest_frame.lock()
            && let Some(ref mut prev) = *fg
        {
            prev.cursor = Some(cs);
            prev.seq = ctx.seq.fetch_add(1, Ordering::AcqRel).wrapping_add(1).max(1);
            ctx.frame_cond.notify_all();
            drop(fg);
            crate::desktop_host::notify_capture_worker();
        }
    }

    unsafe {
        let _ = (ctx.lib.pw_stream_queue_buffer)(ctx.stream, latest_buf);
    }
}

#[cfg(target_os = "linux")]
unsafe extern "C" fn on_pw_remove_buffer(data: *mut c_void, buf: *mut PwBuffer) {
    if data.is_null() || buf.is_null() {
        return;
    }
    let ctx = unsafe { &*(data.cast::<StreamCallbackCtx>()) };
    if let Ok(mut cache) = ctx.memfd_cache.lock() {
        cache.remove(&(buf as usize));
    }
}

#[cfg(target_os = "linux")]
static PW_STREAM_EVENTS: PwStreamEvents = PwStreamEvents {
    version: 2,
    destroy: None,
    state_changed: Some(on_pw_state_changed),
    control_info: None,
    io_changed: None,
    param_changed: Some(on_pw_param_changed),
    add_buffer: None,
    remove_buffer: Some(on_pw_remove_buffer),
    process: Some(on_pw_process),
    drained: None,
    command: None,
    trigger_done: None,
};

#[cfg(target_os = "linux")]
struct PwStreamSlot {
    stream: *mut c_void,
    hook: Box<SpaHook>,
    ctx: Arc<StreamCallbackCtx>,
    active: bool,
}

#[cfg(target_os = "linux")]
unsafe impl Send for PwStreamSlot {}

#[cfg(target_os = "linux")]
struct ActivePortalContext {
    lib: &'static PipeWireLib,
    portal: PortalNegotiatedSession,
    pw_loop: *mut c_void,
    pw_context: *mut c_void,
    pw_core: *mut c_void,
    streams: HashMap<u32, PwStreamSlot>,
    input_dispatcher: Option<Arc<PortalInputDispatcher>>,
}

#[cfg(target_os = "linux")]
unsafe impl Send for ActivePortalContext {}

#[cfg(target_os = "linux")]
impl Drop for ActivePortalContext {
    fn drop(&mut self) {
        PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
        unsafe {
            if !self.pw_loop.is_null() {
                (self.lib.pw_thread_loop_lock)(self.pw_loop);
                for (_, slot) in self.streams.drain() {
                    if let Ok(mut cg) = slot.ctx.cursor_cache.lock() {
                        *cg = CachedCursorBitmap::default();
                    }
                    if let Ok(mut mc) = slot.ctx.memfd_cache.lock() {
                        mc.clear();
                    }
                    slot.ctx.stream_broken.store(true, Ordering::Release);
                    slot.ctx.frame_cond.notify_all();
                    let _ = (self.lib.pw_stream_disconnect)(slot.stream);
                    (self.lib.pw_stream_destroy)(slot.stream);
                    drop(slot.hook);
                    drop(slot.ctx);
                }
                if !self.pw_core.is_null() {
                    let _ = (self.lib.pw_core_disconnect)(self.pw_core);
                }
                (self.lib.pw_thread_loop_unlock)(self.pw_loop);
                (self.lib.pw_thread_loop_stop)(self.pw_loop);
                if !self.pw_context.is_null() {
                    (self.lib.pw_context_destroy)(self.pw_context);
                }
                (self.lib.pw_thread_loop_destroy)(self.pw_loop);
            }
        }
        self.portal.close_session_sync();
    }
}

#[cfg(target_os = "linux")]
impl ActivePortalContext {
    fn open(interactive: bool) -> Result<Self, String> {
        let lib = PipeWireLib::load().ok_or_else(|| "libpipewire-0.3.so.0 not found".to_owned())?;
        let mut portal = open_portal_session_blocking(interactive)?;

        let loop_name = c"kuku-pw-cap";
        let pw_loop = unsafe { (lib.pw_thread_loop_new)(loop_name.as_ptr(), ptr::null()) };
        if pw_loop.is_null() {
            portal.close_session_sync();
            return Err("pw_thread_loop_new returned null".to_owned());
        }

        let main_loop = unsafe { (lib.pw_thread_loop_get_loop)(pw_loop) };
        let pw_context = unsafe { (lib.pw_context_new)(main_loop, ptr::null_mut(), 0) };
        if pw_context.is_null() {
            unsafe { (lib.pw_thread_loop_destroy)(pw_loop) };
            portal.close_session_sync();
            return Err("pw_context_new returned null".to_owned());
        }

        // Duplicate/transfer PipeWire fd ownership to pw_context_connect_fd
        let raw_pw_fd = unsafe { libc::dup(std::os::fd::AsRawFd::as_raw_fd(&portal.pipewire_fd)) };
        if raw_pw_fd < 0 {
            unsafe {
                (lib.pw_context_destroy)(pw_context);
                (lib.pw_thread_loop_destroy)(pw_loop);
            }
            portal.close_session_sync();
            return Err("dup(pipewire_fd) failed".to_owned());
        }

        if unsafe { (lib.pw_thread_loop_start)(pw_loop) } < 0 {
            unsafe {
                let _ = libc::close(raw_pw_fd);
                (lib.pw_context_destroy)(pw_context);
                (lib.pw_thread_loop_destroy)(pw_loop);
            }
            portal.close_session_sync();
            return Err("pw_thread_loop_start failed".to_owned());
        }

        unsafe { (lib.pw_thread_loop_lock)(pw_loop) };
        let pw_core = unsafe { (lib.pw_context_connect_fd)(pw_context, raw_pw_fd, ptr::null_mut(), 0) };
        if pw_core.is_null() {
            // `pw_context_connect_fd` takes ownership of `raw_pw_fd` even when it fails.
            unsafe {
                (lib.pw_thread_loop_unlock)(pw_loop);
                (lib.pw_thread_loop_stop)(pw_loop);
                (lib.pw_context_destroy)(pw_context);
                (lib.pw_thread_loop_destroy)(pw_loop);
            }
            portal.close_session_sync();
            return Err("pw_context_connect_fd failed".to_owned());
        }

        let egl_dmabuf_ok = is_egl_detile_available();
        let mut streams = HashMap::new();
        for s in &portal.streams {
            let props = unsafe {
                (lib.pw_properties_new)(
                    c"media.type".as_ptr(),
                    c"Video".as_ptr(),
                    c"media.category".as_ptr(),
                    c"Capture".as_ptr(),
                    c"media.role".as_ptr(),
                    c"Screen".as_ptr(),
                    ptr::null::<c_char>(),
                )
            };
            let sname = CString::new(format!("kuku-screen-{}", s.node_id))
                .unwrap_or_else(|_| CString::new("kuku-screen").unwrap());
            let stream = unsafe { (lib.pw_stream_new)(pw_core, sname.as_ptr(), props) };
            if stream.is_null() {
                continue;
            }
            let mut hook = Box::new(SpaHook::default());
            let ctx = Arc::new(StreamCallbackCtx {
                lib,
                node_id: s.node_id,
                pw_loop,
                stream,
                negotiated: Mutex::new(None),
                unfixated_since: Mutex::new(None),
                renegotiating_since: Mutex::new(None),
                shm_fallback_sent: AtomicBool::new(false),
                idle_paused: AtomicBool::new(false),
                pw_state: AtomicI32::new(0),
                unexpected_pause_since: Mutex::new(None),
                resumed_awaiting_frame_since: Mutex::new(None),
                dimensions: NegotiatedDimensions::default(),
                cursor_cache: Mutex::new(CachedCursorBitmap::default()),
                latest_frame: Mutex::new(None),
                frame_cond: Condvar::new(),
                seq: AtomicU32::new(0),
                last_consumed_seq: AtomicU32::new(0),
                max_short_edge: AtomicU32::new(0),
                dmabuf_fail_streak: AtomicU32::new(0),
                first_frame_logged: AtomicBool::new(false),
                stream_broken: AtomicBool::new(false),
                scratch: Mutex::new(Vec::new()),
                memfd_cache: Mutex::new(HashMap::new()),
            });
            let ctx_ptr: *mut c_void = Arc::as_ptr(&ctx).cast_mut().cast::<c_void>();
            unsafe {
                (lib.pw_stream_add_listener)(stream, &raw mut *hook, &PW_STREAM_EVENTS, ctx_ptr);
            }
            // Offer per-FourCC DMA-BUF modifier EnumFormat pods FIRST (matching PipeWire ScreenCast
            // best practices so KWin/Mutter select zero-copy GPU DMA-BUF) and SHM pod LAST as fallback.
            let shm_pod = build_enum_video_format_pod(60);
            let force_shm = env_force_pw_shm();
            let mut dmabuf_pods = Vec::new();
            if egl_dmabuf_ok && !force_shm {
                for (spa_fmt, fourcc) in [
                    (SPA_VIDEO_FORMAT_BGRX, DRM_FORMAT_XRGB8888),
                    (SPA_VIDEO_FORMAT_BGRA, DRM_FORMAT_ARGB8888),
                    (SPA_VIDEO_FORMAT_RGBX, DRM_FORMAT_XBGR8888),
                    (SPA_VIDEO_FORMAT_RGBA, DRM_FORMAT_ABGR8888),
                ] {
                    let mods = query_supported_dmabuf_modifiers(None, fourcc);
                    dmabuf_pods.push(build_enum_video_format_dmabuf_pod_single(60, spa_fmt, &mods));
                }
            }
            let dmabuf_pod_count = dmabuf_pods.len();
            let mut params: Vec<*const SpaPod> = Vec::with_capacity(dmabuf_pod_count + 1);
            for pod in &dmabuf_pods {
                params.push(pod.as_pod_ptr());
            }
            params.push(shm_pod.as_pod_ptr());
            let conn_rc = unsafe {
                (lib.pw_stream_connect)(
                    stream,
                    PW_DIRECTION_INPUT,
                    s.node_id,
                    PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS,
                    params.as_mut_ptr(),
                    params.len() as u32,
                )
            };
            if conn_rc < 0 {
                tracing::warn!(node_id = s.node_id, conn_rc, "pw_stream_connect failed");
                unsafe { (lib.pw_stream_destroy)(stream) };
                drop(hook);
                drop(ctx);
                continue;
            }
            tracing::info!(
                node_id = s.node_id,
                egl_dmabuf_ok,
                force_shm,
                dmabuf_first = egl_dmabuf_ok && !force_shm,
                dmabuf_pod_count,
                logical_w = s.logical_w,
                logical_h = s.logical_h,
                "Connected PipeWire ScreenCast stream"
            );
            streams.insert(
                s.node_id,
                PwStreamSlot {
                    stream,
                    hook,
                    ctx,
                    active: true,
                },
            );
        }
        unsafe { (lib.pw_thread_loop_unlock)(pw_loop) };

        if streams.is_empty() {
            let mut dummy = Self {
                lib,
                portal,
                pw_loop,
                pw_context,
                pw_core,
                streams,
                input_dispatcher: None,
            };
            let _ = &mut dummy;
            return Err("no PipeWire streams could be connected".to_owned());
        }

        let input_dispatcher = if portal.kind == PortalSessionKind::CombinedRemoteDesktop
            && portal.granted_devices != 0
        {
            Some(Arc::new(PortalInputDispatcher::new(
                portal.conn.clone(),
                portal.session_handle.clone(),
                portal.streams.clone(),
                portal.eis_fd.take(),
                portal.eis_connected,
            )))
        } else {
            None
        };

        let node_ids: Vec<u32> = streams.keys().copied().collect();
        tracing::info!(?node_ids, kind = ?portal.kind, "ActivePortalContext opened");

        Ok(Self {
            lib,
            portal,
            pw_loop,
            pw_context,
            pw_core,
            streams,
            input_dispatcher,
        })
    }

    fn set_active_streams(&mut self, active_nodes: &[u32]) {
        if self
            .streams
            .iter()
            .all(|(&nid, slot)| slot.active == active_nodes.contains(&nid))
        {
            return;
        }
        let now = Instant::now();
        let needs_pw_resume = self.lib.pw_stream_set_active.is_some()
            && self.streams.iter().any(|(&nid, slot)| {
                !slot.active
                    && active_nodes.contains(&nid)
                    && slot.ctx.pw_state.load(Ordering::Acquire) != PW_STREAM_STATE_STREAMING_VAL
            });
        if needs_pw_resume {
            unsafe { (self.lib.pw_thread_loop_lock)(self.pw_loop) };
        }
        for (&nid, slot) in &mut self.streams {
            let want = active_nodes.contains(&nid);
            if slot.active != want {
                if !want {
                    // Mark idle-paused WITHOUT calling `pw_stream_set_active(stream, false)`:
                    // on GNOME 46 Mutter + PipeWire 1.0 + WirePlumber, deactivating a ScreenCast
                    // stream triggers WirePlumber's 5s suspend timeout (`SPA_PARAM_FORMAT=NULL`
                    // or `PAUSED -> UNCONNECTED`), breaking subsequent reconnects. `on_pw_process`
                    // recycles any buffer immediately when `idle_paused` is set.
                    slot.ctx.idle_paused.store(true, Ordering::Release);
                    if let Ok(mut p) = slot.ctx.unexpected_pause_since.lock() {
                        *p = None;
                    }
                    if let Ok(mut u) = slot.ctx.unfixated_since.lock() {
                        *u = None;
                    }
                    if let Ok(mut r) = slot.ctx.renegotiating_since.lock() {
                        *r = None;
                    }
                    if let Ok(mut ra) = slot.ctx.resumed_awaiting_frame_since.lock() {
                        *ra = None;
                    }
                    slot.active = false;
                } else {
                    let has_cached_frame = slot
                        .ctx
                        .latest_frame
                        .lock()
                        .ok()
                        .is_some_and(|g| g.is_some());
                    reset_stream_timers_on_resume(
                        &slot.ctx.negotiated,
                        &slot.ctx.unexpected_pause_since,
                        &slot.ctx.unfixated_since,
                        &slot.ctx.renegotiating_since,
                        &slot.ctx.resumed_awaiting_frame_since,
                        has_cached_frame,
                        now,
                    );
                    slot.ctx.idle_paused.store(false, Ordering::Release);
                    if slot.ctx.pw_state.load(Ordering::Acquire) != PW_STREAM_STATE_STREAMING_VAL
                        && let Some(set_active) = self.lib.pw_stream_set_active
                    {
                        let _ = unsafe { set_active(slot.stream, true) };
                    }
                    slot.active = true;
                }
            }
        }
        if needs_pw_resume {
            unsafe { (self.lib.pw_thread_loop_unlock)(self.pw_loop) };
        }
    }

    fn current_streams(&self) -> Vec<PortalStreamInfo> {
        let mut streams = self.portal.streams.clone();
        for stream in &mut streams {
            if let Some(slot) = self.streams.get(&stream.node_id) {
                slot.ctx.dimensions.update_logical_size(stream);
            }
        }
        streams
    }

    fn current_monitors(&self) -> Vec<DesktopMonitorInfo> {
        portal_streams_to_monitors(&self.current_streams())
    }

    fn is_healthy(&self) -> bool {
        self.portal.session_alive.load(Ordering::Acquire)
            && !self.streams.is_empty()
            && !self
                .streams
                .values()
                .any(|s| s.ctx.stream_broken.load(Ordering::Acquire))
    }
}

#[cfg(target_os = "linux")]
static PORTAL_MANAGER: OnceLock<Mutex<Option<ActivePortalContext>>> = OnceLock::new();

#[cfg(target_os = "linux")]
static PORTAL_SESSION_HEALTHY: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
fn portal_mgr() -> &'static Mutex<Option<ActivePortalContext>> {
    PORTAL_MANAGER.get_or_init(|| Mutex::new(None))
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn classify_portal_cursor_rgba(
    visible: bool,
    width: u32,
    height: u32,
    hot_x: i32,
    hot_y: i32,
    rgba: &[u8],
) -> kuku_proto::CursorShapeSync {
    use kuku_proto::{CursorShapeKind, CursorShapeSync};
    if !visible {
        return CursorShapeSync {
            shape: CursorShapeKind::Hidden,
            visible: false,
            hot_x: 0,
            hot_y: 0,
        };
    }
    let pixel_count = (width as usize).saturating_mul(height as usize);
    if width == 0
        || height == 0
        || width > 256
        || height > 256
        || pixel_count == 0
        || rgba.len() < pixel_count.saturating_mul(4)
    {
        return CursorShapeSync {
            shape: CursorShapeKind::Default,
            visible: true,
            hot_x: 0,
            hot_y: 0,
        };
    }
    let vis: Vec<bool> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .take(pixel_count)
        .map(|px| px[3] >= 64)
        .collect();
    let shape = crate::desktop_host::classify_custom_cursor_mask(
        width as i32,
        height as i32,
        hot_x,
        hot_y,
        &vis,
    );
    CursorShapeSync {
        shape,
        visible: shape != CursorShapeKind::Hidden,
        hot_x: hot_x.clamp(0, u16::MAX as i32) as u16,
        hot_y: hot_y.clamp(0, u16::MAX as i32) as u16,
    }
}

/// Returns the live cursor shape extracted from the active Wayland `xdg-desktop-portal`
/// PipeWire `SPA_META_Cursor` metadata (`#100`), preventing Wayland hosts from falling through
/// to stale XWayland `XFixesGetCursorImage` cursors (such as a stuck `ew-resize` border cursor).
#[cfg(target_os = "linux")]
pub fn latest_portal_cursor_shape() -> Option<kuku_proto::CursorShapeSync> {
    use kuku_proto::{CursorShapeKind, CursorShapeSync};
    let guard = portal_mgr().try_lock().ok()?;
    let ctx = guard.as_ref()?;
    if !ctx.is_healthy() {
        return None;
    }
    if ctx.portal.cursor_mode_used == PORTAL_CURSOR_EMBEDDED {
        return Some(CursorShapeSync {
            shape: CursorShapeKind::EmbeddedInVideo,
            visible: true,
            hot_x: 0,
            hot_y: 0,
        });
    }
    let mut fallback_hidden: Option<CursorShapeSync> = None;
    for stream in ctx.streams.values() {
        if let Ok(cg) = stream.ctx.cursor_cache.try_lock()
            && cg.has_meta
        {
            let sync = cg.cached_shape.unwrap_or_else(|| {
                classify_portal_cursor_rgba(
                    cg.visible,
                    cg.width,
                    cg.height,
                    cg.hot_x,
                    cg.hot_y,
                    &cg.rgba,
                )
            });
            if cg.visible && cg.width > 0 && cg.height > 0 {
                return Some(sync);
            }
            if fallback_hidden.is_none() {
                fallback_hidden = Some(sync);
            }
        }
    }
    Some(fallback_hidden.unwrap_or(CursorShapeSync {
        shape: CursorShapeKind::Default,
        visible: true,
        hot_x: 0,
        hot_y: 0,
    }))
}

/// Returns `true` when the active Wayland portal stream negotiated embedded-in-video cursor mode.
#[cfg(target_os = "linux")]
pub fn portal_cursor_mode_is_embedded() -> bool {
    let Ok(guard) = portal_mgr().try_lock() else {
        return false;
    };
    guard
        .as_ref()
        .is_some_and(|ctx| ctx.is_healthy() && ctx.portal.cursor_mode_used == PORTAL_CURSOR_EMBEDDED)
}

#[cfg(target_os = "linux")]
pub fn is_portal_session_active() -> bool {
    PORTAL_SESSION_HEALTHY.load(Ordering::Acquire)
}

#[cfg(target_os = "linux")]
pub fn active_portal_input_backend_label() -> Option<&'static str> {
    let g = portal_mgr().try_lock().ok()?;
    let ctx = g.as_ref()?;
    if !ctx.is_healthy() {
        return None;
    }
    ctx.input_dispatcher
        .as_ref()
        .map(|d| d.backend_label())
}

#[cfg(any(target_os = "linux", test))]
static LAST_WAYLAND_PORTAL_ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[cfg(any(target_os = "linux", test))]
pub fn set_last_wayland_portal_error(err: Option<String>) {
    let cell = LAST_WAYLAND_PORTAL_ERROR.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = err
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
    }
}

#[cfg(any(target_os = "linux", test))]
pub fn last_wayland_portal_error() -> Option<String> {
    LAST_WAYLAND_PORTAL_ERROR
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.clone())
}

#[cfg(target_os = "linux")]
static PORTAL_OPEN_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[cfg(target_os = "linux")]
static PORTAL_SILENT_FAIL_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "linux")]
static PORTAL_SILENT_RESTORE_FAILED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
static PORTAL_IDLE_CLOSE_UNSAFE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
static PORTAL_CLOSED_ON_IDLE_ONCE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
const PORTAL_SILENT_RETRY_BACKOFF_MS: u64 = 5_000;

#[cfg(target_os = "linux")]
pub fn is_portal_silent_restore_failed() -> bool {
    PORTAL_SILENT_RESTORE_FAILED.load(Ordering::Acquire)
}

#[cfg(target_os = "linux")]
pub fn reset_portal_silent_restore_backoff() {
    PORTAL_SILENT_FAIL_UNTIL_MS.store(0, Ordering::Release);
    // Do NOT clear `PORTAL_SILENT_RESTORE_FAILED` unless a saved restore token still exists,
    // so hosts with no token continue reporting `screen_capture_granted = false`.
    let data_dir = kuku_remote::portable::resolve_remote_data_dir();
    let tok_key = super::portal_token_store::current_portal_token_key();
    if super::portal_token_store::has_saved_restore_token(&data_dir, &tok_key) {
        PORTAL_SILENT_RESTORE_FAILED.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
fn portal_now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

#[cfg(target_os = "linux")]
pub fn ensure_portal_session(interactive: bool) -> Result<(), String> {
    if let Ok(mut g) = portal_mgr().lock()
        && let Some(ref ctx) = *g
    {
        if ctx.is_healthy() {
            PORTAL_SESSION_HEALTHY.store(true, Ordering::Release);
            PORTAL_SILENT_FAIL_UNTIL_MS.store(0, Ordering::Release);
            PORTAL_SILENT_RESTORE_FAILED.store(false, Ordering::Release);
            set_last_wayland_portal_error(None);
            return Ok(());
        }
        PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
        *g = None;
    }

    if !interactive {
        let now_ms = portal_now_ms();
        let retry_after = PORTAL_SILENT_FAIL_UNTIL_MS.load(Ordering::Acquire);
        if retry_after > now_ms {
            return Err("portal_silent_restore_backoff".to_owned());
        }
    }

    // Serialize `open` calls via `PORTAL_OPEN_LOCK` WITHOUT holding `PORTAL_MANAGER`,
    // so status checks, list_monitors, shutdown, and non-capture threads never block for 60s.
    let _open_guard = PORTAL_OPEN_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .map_err(|_| "portal open lock poisoned".to_owned())?;

    if let Ok(g) = portal_mgr().lock()
        && let Some(ref ctx) = *g
        && ctx.is_healthy()
    {
        PORTAL_SESSION_HEALTHY.store(true, Ordering::Release);
        PORTAL_SILENT_FAIL_UNTIL_MS.store(0, Ordering::Release);
        PORTAL_SILENT_RESTORE_FAILED.store(false, Ordering::Release);
        set_last_wayland_portal_error(None);
        return Ok(());
    }

    let ctx = match ActivePortalContext::open(interactive) {
        Ok(c) => c,
        Err(err) => {
            if interactive {
                set_last_wayland_portal_error(Some(err.clone()));
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "host.perm",
                    &format!("wayland interactive portal session failed: {err}"),
                );
            } else {
                PORTAL_SILENT_FAIL_UNTIL_MS.store(
                    portal_now_ms().saturating_add(PORTAL_SILENT_RETRY_BACKOFF_MS),
                    Ordering::Release,
                );
                let data_dir = kuku_remote::portable::resolve_remote_data_dir();
                let tok_key = super::portal_token_store::current_portal_token_key();
                let token_still_saved = err != "portal_no_restore_token_for_silent_start"
                    && super::portal_token_store::has_saved_restore_token(&data_dir, &tok_key);
                // Only permanently mark permission failed once the restore token is actually
                // gone/cleared; a single transient failure uses the 5s backoff instead of
                // self-bricking `is_screen_capture_granted_fast()`.
                if !token_still_saved {
                    PORTAL_SILENT_RESTORE_FAILED.store(true, Ordering::Release);
                }
                if PORTAL_CLOSED_ON_IDLE_ONCE.load(Ordering::Acquire) {
                    PORTAL_IDLE_CLOSE_UNSAFE.store(true, Ordering::Release);
                }
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "host.perm",
                    &format!(
                        "wayland silent portal restore failed err={err} token_still_saved={token_still_saved}"
                    ),
                );
                if !token_still_saved {
                    crate::desktop_host::platform::invalidate_linux_capture_caches();
                }
            }
            return Err(err);
        }
    };
    let mut g = portal_mgr()
        .lock()
        .map_err(|_| "portal manager mutex poisoned".to_owned())?;
    *g = Some(ctx);
    PORTAL_SESSION_HEALTHY.store(true, Ordering::Release);
    PORTAL_SILENT_FAIL_UNTIL_MS.store(0, Ordering::Release);
    PORTAL_SILENT_RESTORE_FAILED.store(false, Ordering::Release);
    set_last_wayland_portal_error(None);
    drop(g);
    // The ready session's PipeWire nodes replace pre-Portal monitor identities.
    // Invalidate only after publishing the session and releasing its lock; a
    // concurrent list_portal_monitors() must be able to see the new nodes.
    crate::desktop_host::platform::invalidate_linux_capture_caches();
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn pause_portal_streams_idle_if(should_pause: impl FnOnce() -> bool) {
    if let Ok(mut g) = portal_mgr().lock()
        && let Some(ref mut ctx) = *g
        && should_pause()
    {
        ctx.set_active_streams(&[]);
    }
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub fn pause_portal_streams_idle() {
    pause_portal_streams_idle_if(|| true);
}

#[cfg(target_os = "linux")]
fn drop_portal_ctx_serialized(old_ctx: ActivePortalContext) {
    // Wait for any in-flight `open_portal_session_blocking()` to finish, and ensure our
    // synchronous `Session.Close` finishes before the next `open_portal_session_blocking()`.
    let _open_guard = PORTAL_OPEN_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock();
    drop(old_ctx);
}

#[cfg(target_os = "linux")]
pub fn shutdown_portal_session() {
    PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
    set_last_wayland_portal_error(None);
    let old_ctx = portal_mgr().lock().ok().and_then(|mut g| g.take());
    if let Some(ctx) = old_ctx {
        drop_portal_ctx_serialized(ctx);
    }
}

#[cfg(target_os = "linux")]
pub fn shutdown_portal_session_on_idle_if(should_shutdown: impl FnOnce() -> bool) {
    // Acquire PORTAL_OPEN_LOCK -> PORTAL_MANAGER -> should_shutdown (capture_ctrl()) so
    // the idle-epoch check and Session.Close teardown are atomic against concurrent opens.
    let _open_guard = PORTAL_OPEN_LOCK.get_or_init(|| Mutex::new(())).lock();
    let old_ctx = {
        let Ok(mut g) = portal_mgr().lock() else {
            return;
        };
        let Some(ref mut ctx) = *g else {
            PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
            return;
        };
        if !should_shutdown() {
            return;
        }
        let safe_to_close = ctx.portal.has_rotated_restore_token
            && !PORTAL_IDLE_CLOSE_UNSAFE.load(Ordering::Acquire);
        if !safe_to_close {
            tracing::warn!(
                has_rotated_token = ctx.portal.has_rotated_restore_token,
                idle_close_unsafe = PORTAL_IDLE_CLOSE_UNSAFE.load(Ordering::Acquire),
                "skipping Wayland portal idle close to preserve session; pausing PipeWire streams instead"
            );
            ctx.set_active_streams(&[]);
            return;
        }
        PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
        PORTAL_CLOSED_ON_IDLE_ONCE.store(true, Ordering::Release);
        g.take()
    };
    drop(old_ctx);
}

#[cfg(target_os = "linux")]
#[allow(dead_code)]
pub fn shutdown_portal_session_on_idle() {
    shutdown_portal_session_on_idle_if(|| true);
}

#[cfg(target_os = "linux")]
pub fn list_portal_monitors() -> Vec<DesktopMonitorInfo> {
    let Ok(g) = portal_mgr().try_lock() else {
        return Vec::new();
    };
    let Some(ref ctx) = *g else {
        return Vec::new();
    };
    if !ctx.is_healthy() {
        return Vec::new();
    }
    ctx.current_monitors()
}

#[cfg(target_os = "linux")]
fn blend_cursor_onto_rgba(
    src_width: u32,
    src_height: u32,
    width: u32,
    height: u32,
    cursor: Option<&CachedCursorBitmap>,
    out_rgba: &mut [u8],
) {
    let Some(cur) = cursor else {
        return;
    };
    if cur.width == 0 || cur.height == 0 {
        return;
    }
    let sx = f64::from(width) / f64::from(src_width.max(1));
    let sy = f64::from(height) / f64::from(src_height.max(1));
    let target_w = ((f64::from(cur.width) * sx).round() as u32).max(1);
    let target_h = ((f64::from(cur.height) * sy).round() as u32).max(1);
    let overlay = CursorOverlayDesc {
        x: (f64::from(cur.x - cur.hot_x) * sx).round() as i32,
        y: (f64::from(cur.y - cur.hot_y) * sy).round() as i32,
        width: cur.width,
        height: cur.height,
        rgba: cur.rgba.clone(),
    };
    blend_rgba_cursor_scaled(
        width,
        height,
        out_rgba,
        &overlay,
        true,
        target_w,
        target_h,
    );
}

#[cfg(target_os = "linux")]
fn lock_or_wait_stream_frame(
    sctx: &StreamCallbackCtx,
) -> Option<std::sync::MutexGuard<'_, Option<StreamFrameSlot>>> {
    let mut fg = sctx.latest_frame.lock().ok()?;
    if fg.is_none() && !sctx.stream_broken.load(Ordering::Acquire) {
        let (guard, _) = sctx
            .frame_cond
            .wait_timeout_while(fg, Duration::from_millis(250), |f| {
                f.is_none() && !sctx.stream_broken.load(Ordering::Acquire)
            })
            .ok()?;
        fg = guard;
    }

    let now = Instant::now();
    let last_frame_at = fg.as_ref().map(|f| f.captured_at);
    let unexp_pause = sctx.unexpected_pause_since.lock().ok().and_then(|g| *g);
    let reneg_since = sctx.renegotiating_since.lock().ok().and_then(|g| *g);
    let resumed_awaiting = sctx.resumed_awaiting_frame_since.lock().ok().and_then(|g| *g);
    if !sctx.stream_broken.load(Ordering::Acquire)
        && is_stream_stalled_without_fresh_frame(
            now,
            unexp_pause,
            reneg_since,
            resumed_awaiting,
            last_frame_at,
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        )
    {
        let unexpected_pause_ms =
            unexp_pause.map(|t| now.saturating_duration_since(t).as_millis() as u64);
        let renegotiating_ms =
            reneg_since.map(|t| now.saturating_duration_since(t).as_millis() as u64);
        let resumed_awaiting_ms =
            resumed_awaiting.map(|t| now.saturating_duration_since(t).as_millis() as u64);
        tracing::warn!(
            node_id = sctx.node_id,
            unexpected_pause_ms,
            renegotiating_ms,
            resumed_awaiting_ms,
            "PipeWire stream stalled without fresh frame; marking stream broken for non-interactive portal recovery"
        );
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.capture",
            &format!(
                "PipeWire stream stalled node_id={} unexpected_pause_ms={:?} renegotiating_ms={:?} resumed_awaiting_ms={:?}",
                sctx.node_id, unexpected_pause_ms, renegotiating_ms, resumed_awaiting_ms
            ),
        );
        sctx.stream_broken.store(true, Ordering::Release);
        sctx.frame_cond.notify_all();
        return None;
    }
    if sctx.stream_broken.load(Ordering::Acquire) {
        return None;
    }

    let has_negotiated = sctx.negotiated.lock().ok().is_some_and(|n| n.is_some());
    let unfixated_since = sctx.unfixated_since.lock().ok().and_then(|u| *u);
    if should_trigger_shm_fallback(
        sctx.stream_broken.load(Ordering::Acquire),
        has_negotiated,
        unfixated_since,
        sctx.shm_fallback_sent.load(Ordering::Acquire),
        now,
        Duration::from_millis(PW_UNFIXATED_SHM_FALLBACK_MS),
    ) && !sctx.shm_fallback_sent.swap(true, Ordering::AcqRel)
    {
        // Drop `latest_frame` before taking `pw_thread_loop_lock` to preserve strict lock order.
        drop(fg);
        tracing::warn!(
            node_id = sctx.node_id,
            "PipeWire DMA-BUF modifier negotiation remained unfixated after 800ms; forcing SHM EnumFormat fallback"
        );
        let shm_pod = build_enum_video_format_pod(60);
        let mut params = [shm_pod.as_pod_ptr()];
        unsafe {
            (sctx.lib.pw_thread_loop_lock)(sctx.pw_loop);
            let _ = (sctx.lib.pw_stream_update_params)(sctx.stream, params.as_mut_ptr(), 1);
            (sctx.lib.pw_thread_loop_unlock)(sctx.pw_loop);
        }
        fg = sctx.latest_frame.lock().ok()?;
        if sctx.stream_broken.load(Ordering::Acquire) {
            return None;
        }
    }
    Some(fg)
}

#[cfg(target_os = "linux")]
fn drop_broken_portal_session_and_invalidate() {
    PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
    let old_ctx = portal_mgr().lock().ok().and_then(|mut g| g.take());
    if let Some(ctx) = old_ctx {
        drop_portal_ctx_serialized(ctx);
    }
    crate::desktop_host::platform::invalidate_monitor_cache();
}

#[cfg(target_os = "linux")]
pub fn capture_portal_monitor_arc(
    monitor: &DesktopMonitorInfo,
    max_short_edge: u32,
    include_cursor: bool,
    force_refresh: bool,
) -> Option<PortalCaptureOutcome> {
    for attempt in 0..2 {
        let mut g = portal_mgr().lock().ok()?;
        let broken_ctx = if let Some(ref ctx) = *g
            && !ctx.is_healthy()
        {
            PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
            g.take()
        } else {
            None
        };
        if let Some(old_ctx) = broken_ctx {
            drop(g);
            drop_portal_ctx_serialized(old_ctx);
            g = portal_mgr().lock().ok()?;
        }
        if g.is_none() {
            drop(g);
            if !crate::desktop_host::platform::is_capture_active() {
                return None;
            }
            if ensure_portal_session(false).is_err() {
                return None;
            }
            g = portal_mgr().lock().ok()?;
        }
        let ctx = g.as_mut()?;
        if !ctx.is_healthy() {
            PORTAL_SESSION_HEALTHY.store(false, Ordering::Release);
            let old_ctx = g.take();
            drop(g);
            if let Some(c) = old_ctx {
                drop_portal_ctx_serialized(c);
            }
            return None;
        }

        if monitor.id == crate::desktop_host::ALL_MONITORS_TARGET_ID {
            let all_ids: Vec<u32> = ctx.portal.streams.iter().take(4).map(|s| s.node_id).collect();
            ctx.set_active_streams(&all_ids);
            let mons = ctx.current_monitors();
            let vbounds = compute_virtual_desktop_bounds(&mons)?;
            let (cw, ch) =
                compute_all_monitors_canvas_dims(vbounds.width, vbounds.height, max_short_edge);
            let cursor_is_metadata = ctx.portal.cursor_mode_used == PORTAL_CURSOR_METADATA;
            let stream_ctxs: Vec<(usize, Arc<StreamCallbackCtx>)> = ctx
                .portal
                .streams
                .iter()
                .take(4)
                .enumerate()
                .filter_map(|(idx, s)| {
                    ctx.streams.get(&s.node_id).map(|slot| {
                        slot.ctx.max_short_edge.store(0, Ordering::Relaxed);
                        (idx, Arc::clone(&slot.ctx))
                    })
                })
                .collect();
            drop(g);

            let mut any_broken = false;
            let mut per_frames: Vec<(usize, u32, u32, Vec<u8>)> = Vec::with_capacity(mons.len());
            for (idx, sctx) in stream_ctxs {
                let Some(fg) = lock_or_wait_stream_frame(&sctx) else {
                    if sctx.stream_broken.load(Ordering::Acquire) {
                        any_broken = true;
                        break;
                    }
                    return None;
                };
                if let Some(ref f) = *fg {
                    let mut rgba = (*f.rgba).clone();
                    let (sw, sh, fw, fh, cur) = (
                        f.src_width,
                        f.src_height,
                        f.width,
                        f.height,
                        if include_cursor && cursor_is_metadata {
                            f.cursor.clone()
                        } else {
                            None
                        },
                    );
                    sctx.last_consumed_seq.store(f.seq, Ordering::Release);
                    drop(fg);
                    if let Some(ref cur_bmp) = cur {
                        blend_cursor_onto_rgba(sw, sh, fw, fh, Some(cur_bmp), &mut rgba);
                    }
                    per_frames.push((idx, fw, fh, rgba));
                }
            }
            if any_broken {
                drop_broken_portal_session_and_invalidate();
                if attempt == 0 {
                    continue;
                }
                return None;
            }
            if per_frames.is_empty() {
                return None;
            }
            let mut sources = Vec::with_capacity(per_frames.len());
            for (idx, sw, sh, buf) in &per_frames {
                sources.push(MonitorRgbaSource {
                    monitor: &mons[*idx],
                    src_w: *sw,
                    src_h: *sh,
                    rgba: buf,
                });
            }
            let mut out_rgba = crate::desktop_host::take_pooled_rgba_vec(0);
            if composite_monitors_into_rgba_canvas(&vbounds, cw, ch, &sources, &mut out_rgba) {
                return Some(PortalCaptureOutcome::NewFrame {
                    width: cw,
                    height: ch,
                    rgba: Arc::new(out_rgba),
                });
            }
            return None;
        }

        let stream_info =
            super::portal_input::select_portal_stream_for_monitor(&ctx.portal.streams, monitor)?
                .clone();
        ctx.set_active_streams(&[stream_info.node_id]);

        let cursor_is_metadata = ctx.portal.cursor_mode_used == PORTAL_CURSOR_METADATA;
        let sctx = {
            let slot = ctx.streams.get(&stream_info.node_id)?;
            slot.ctx
                .max_short_edge
                .store(max_short_edge, Ordering::Relaxed);
            Arc::clone(&slot.ctx)
        };
        drop(g);

        let Some(fg) = lock_or_wait_stream_frame(&sctx) else {
            if sctx.stream_broken.load(Ordering::Acquire) {
                drop_broken_portal_session_and_invalidate();
                if attempt == 0 {
                    continue;
                }
            }
            return None;
        };
        let frame = fg.as_ref()?;
        if !force_refresh && sctx.last_consumed_seq.load(Ordering::Acquire) == frame.seq {
            return Some(PortalCaptureOutcome::Unchanged);
        }
        sctx.last_consumed_seq.store(frame.seq, Ordering::Release);

        let w = frame.width;
        let h = frame.height;
        let src_w = frame.src_width;
        let src_h = frame.src_height;
        let rgba_arc = Arc::clone(&frame.rgba);
        let cur = if include_cursor && cursor_is_metadata {
            frame.cursor.clone()
        } else {
            None
        };
        drop(fg);

        if let Some(ref cur_bmp) = cur
            && cur_bmp.width > 0
            && cur_bmp.height > 0
        {
            let mut blended = crate::desktop_host::take_pooled_rgba_vec(rgba_arc.len());
            blended.copy_from_slice(&rgba_arc);
            blend_cursor_onto_rgba(src_w, src_h, w, h, Some(cur_bmp), &mut blended);
            return Some(PortalCaptureOutcome::NewFrame {
                width: w,
                height: h,
                rgba: Arc::new(blended),
            });
        }

        return Some(PortalCaptureOutcome::NewFrame {
            width: w,
            height: h,
            rgba: rgba_arc,
        });
    }
    None
}

#[cfg(target_os = "linux")]
pub fn try_dispatch_portal_input(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
    wheel_clicks: (i32, i32),
) -> bool {
    let (disp, streams) = {
        let Ok(g) = portal_mgr().lock() else {
            return false;
        };
        let Some(ref ctx) = *g else {
            return false;
        };
        if !ctx.is_healthy() {
            return false;
        }
        let Some(disp) = ctx.input_dispatcher.clone() else {
            return false;
        };
        let streams = if matches!(packet, KrpInputPacket::PointerMouse { relative: false, .. }) {
            ctx.current_streams()
        } else {
            Vec::new()
        };
        (disp, streams)
    };
    // Route against the same geometry as the composite, including immediately
    // after a format change if the caller still has the previous canvas bounds.
    let live_all = (monitor.id == crate::desktop_host::ALL_MONITORS_TARGET_ID && !streams.is_empty())
        .then(|| compute_virtual_desktop_bounds(&portal_streams_to_monitors(&streams)))
        .flatten();
    disp.dispatch_packet(live_all.as_ref().unwrap_or(monitor), &streams, state, packet, wheel_clicks)
}

#[cfg(target_os = "linux")]
pub fn try_portal_key_evdev(evdev_keycode: u16, pressed: bool) -> bool {
    let disp = {
        let Ok(g) = portal_mgr().lock() else {
            return false;
        };
        let Some(ref ctx) = *g else {
            return false;
        };
        if !ctx.is_healthy() {
            return false;
        }
        ctx.input_dispatcher.clone()
    };
    let Some(disp) = disp else {
        return false;
    };
    disp.inject_key_evdev(evdev_keycode, pressed)
}

#[cfg(target_os = "linux")]
pub fn release_portal_modifiers_and_buttons(held_buttons: u8) -> bool {
    let disp = {
        let Ok(g) = portal_mgr().lock() else {
            return false;
        };
        let Some(ref ctx) = *g else {
            return false;
        };
        if !ctx.is_healthy() {
            return false;
        }
        ctx.input_dispatcher.clone()
    };
    let Some(disp) = disp else {
        return false;
    };
    disp.release_all_modifiers_and_buttons(held_buttons)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn portal_streams_map_to_monitors_with_node_id_as_native_id() {
        let streams = vec![PortalStreamInfo {
            node_id: 77,
            logical_x: 0,
            logical_y: 0,
            logical_w: 2560,
            logical_h: 1440,
            position_reported: true,
            size_reported: true,
            source_type: 1,
            mapping_id: Some("eDP-1".into()),
        }];
        let mons = portal_streams_to_monitors(&streams);
        assert_eq!(mons.len(), 1);
        assert_eq!(mons[0].native_id, 77);
        assert_eq!(mons[0].width, 2560);
        assert!(mons[0].name.contains("eDP-1"));
    }

    #[test]
    fn live_portal_resize_keeps_fractional_scale_and_original_position() {
        let original = super::super::portal_dbus::build_portal_stream_info(
            7, Some((-1706, 80)), Some((1706, 960)), None, Some("DP-1".into()),
        );
        let geometry = NegotiatedDimensions::default();
        assert!(geometry.record(2560, 1440));
        assert!(!geometry.record(2560, 1440));
        let mut current = original.clone();
        geometry.update_logical_size(&mut current);
        assert_eq!(current, original);

        assert!(!geometry.record(1920, 0));
        assert!(geometry.record(1920, 1080));
        geometry.update_logical_size(&mut current);
        assert_eq!((current.logical_w, current.logical_h), (1280, 720));
        assert_eq!((current.logical_x, current.logical_y), (-1706, 80));
        assert_eq!(current.mapping_id.as_deref(), Some("DP-1"));

        let mut restored = original.clone();
        assert!(geometry.record(2560, 1440));
        geometry.update_logical_size(&mut restored);
        assert_eq!(restored, original);
    }

    #[test]
    fn portal_without_reported_size_follows_each_concrete_format() {
        let original = super::super::portal_dbus::build_portal_stream_info(
            8, None, None, None, None,
        );
        let geometry = NegotiatedDimensions::default();
        let mut initial = original.clone();
        geometry.update_logical_size(&mut initial);
        assert_eq!(initial, original);
        assert!(geometry.record(1024, 600));
        geometry.update_logical_size(&mut initial);
        assert_eq!((initial.logical_w, initial.logical_h), (1024, 600));
        assert!(geometry.record(1920, 1080));
        let mut latest = original;
        geometry.update_logical_size(&mut latest);
        assert_eq!((latest.logical_w, latest.logical_h), (1920, 1080));
        assert!(!latest.size_reported);
    }

    #[test]
    fn resized_stream_drives_both_desktop_canvas_and_absolute_input() {
        use super::super::portal_dbus::build_portal_stream_info;
        use super::super::portal_input::route_point_to_current_portal_stream;
        let original = [
            build_portal_stream_info(77, Some((-100, 0)), Some((100, 100)), None, None),
            build_portal_stream_info(88, Some((0, 0)), Some((100, 100)), None, None),
        ];
        let geometry = NegotiatedDimensions::default();
        assert!(geometry.record(150, 150));
        assert!(geometry.record(300, 180));
        let mut current = original.clone();
        geometry.update_logical_size(&mut current[1]);
        let monitors = portal_streams_to_monitors(&current);
        let canvas = crate::desktop_host::compute_virtual_desktop_bounds(&monitors).unwrap();
        assert_eq!((canvas.origin_x, canvas.width, canvas.height), (-100, 300, 120));
        let (stream, x, y) = route_point_to_current_portal_stream(
            &current, &original, &canvas, 65_535, 65_535,
        ).unwrap();
        assert_eq!((stream.node_id, x, y), (88, 199.0, 119.0));

        // Legacy pre-Portal selection uses the old rectangle to identify the
        // connector, yet the last pixel must map to the live logical size.
        let mut preportal = portal_streams_to_monitors(&original).remove(1);
        preportal.native_id = 12345;
        preportal.name = "Display 2 · eDP-1 [niri]".into();
        let (stream, x, y) = route_point_to_current_portal_stream(
            &current, &original, &preportal, 65_535, 65_535,
        ).unwrap();
        assert_eq!((stream.node_id, x, y), (88, 199.0, 119.0));
    }

    #[test]
    fn param_null_and_unfixated_renegotiation_reset_state_and_allow_shm_fallback() {
        let now = Instant::now();
        let old_fmt = NegotiatedVideoFormat {
            spa_format: 8,
            width: 1024,
            height: 600,
            modifier: Some(0x00ff_0001),
            modifier_fixated: true,
            candidate_modifiers: vec![0x00ff_0001],
        };
        let negotiated = Mutex::new(Some(old_fmt));
        let unfixated_since = Mutex::new(None);
        let shm_fallback_sent = AtomicBool::new(true);
        let dmabuf_fail_streak = AtomicU32::new(2);
        let renegotiating_since = Mutex::new(None);
        let dimensions = NegotiatedDimensions::default();
        assert!(dimensions.record(1024, 600));

        // 1. PipeWire clears SPA_PARAM_FORMAT on mode switch (1024x600 -> 1920x1080)
        reset_stream_format_on_param_null(
            &negotiated,
            &unfixated_since,
            &shm_fallback_sent,
            &dmabuf_fail_streak,
            &renegotiating_since,
            false,
            now,
        );
        assert!(negotiated.lock().unwrap().is_none());
        assert!(unfixated_since.lock().unwrap().is_none());
        assert!(!shm_fallback_sent.load(Ordering::Acquire));
        assert_eq!(dmabuf_fail_streak.load(Ordering::Acquire), 0);
        assert_eq!(*renegotiating_since.lock().unwrap(), Some(now));

        // 2. Unfixated DMA-BUF format arrives; SHM fallback should trigger at >=800ms even if old frame exists
        handle_unfixated_modifier_format(
            &negotiated,
            &unfixated_since,
            &shm_fallback_sent,
            &renegotiating_since,
            false,
            now + Duration::from_millis(50),
        );
        assert!(negotiated.lock().unwrap().is_none());
        assert!(!should_trigger_shm_fallback(
            false,
            false,
            *unfixated_since.lock().unwrap(),
            shm_fallback_sent.load(Ordering::Acquire),
            now + Duration::from_millis(500),
            Duration::from_millis(PW_UNFIXATED_SHM_FALLBACK_MS),
        ));
        assert!(should_trigger_shm_fallback(
            false,
            false,
            *unfixated_since.lock().unwrap(),
            shm_fallback_sent.load(Ordering::Acquire),
            now + Duration::from_millis(900),
            Duration::from_millis(PW_UNFIXATED_SHM_FALLBACK_MS),
        ));

        // 3. Concrete 1920x1080 format arrives -> clears renegotiating/unfixated and signals dim change
        let new_fmt = NegotiatedVideoFormat {
            spa_format: 8,
            width: 1920,
            height: 1080,
            modifier: None,
            modifier_fixated: false,
            candidate_modifiers: Vec::new(),
        };
        let changed = apply_concrete_negotiated_format(
            &negotiated,
            &unfixated_since,
            &renegotiating_since,
            &dimensions,
            new_fmt.clone(),
        );
        assert!(changed);
        let mut portal = super::super::portal_dbus::build_portal_stream_info(
            10, None, Some((1024, 600)), None, None,
        );
        dimensions.update_logical_size(&mut portal);
        assert_eq!((portal.logical_w, portal.logical_h), (1920, 1080));
        assert!(unfixated_since.lock().unwrap().is_none());
        assert!(renegotiating_since.lock().unwrap().is_none());
        assert_eq!(negotiated.lock().unwrap().as_ref(), Some(&new_fmt));
    }

    #[test]
    fn unexpected_pause_and_renegotiation_stall_detection_respects_idle_and_fresh_frames() {
        let t0 = Instant::now();
        let idle_paused = AtomicBool::new(false);
        let unexpected_pause_since = Mutex::new(None);

        // Unexpected STREAMING -> PAUSED sets timestamp
        update_unexpected_pause_on_state_change(
            &idle_paused,
            &unexpected_pause_since,
            PW_STREAM_STATE_STREAMING_VAL,
            PW_STREAM_STATE_PAUSED_VAL,
            t0,
        );
        assert_eq!(*unexpected_pause_since.lock().unwrap(), Some(t0));

        // Before 2000ms: not stalled
        assert!(!is_stream_stalled_without_fresh_frame(
            t0 + Duration::from_millis(1999),
            *unexpected_pause_since.lock().unwrap(),
            None,
            None,
            Some(t0 - Duration::from_millis(100)),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // At >=2000ms with stale frame before pause: stalled
        assert!(is_stream_stalled_without_fresh_frame(
            t0 + Duration::from_millis(2000),
            *unexpected_pause_since.lock().unwrap(),
            None,
            None,
            Some(t0 - Duration::from_millis(100)),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // Fresh frame arriving after pause timestamp clears stall
        assert!(!is_stream_stalled_without_fresh_frame(
            t0 + Duration::from_millis(2500),
            *unexpected_pause_since.lock().unwrap(),
            None,
            None,
            Some(t0 + Duration::from_millis(500)),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // Resuming STREAMING clears unexpected_pause_since
        update_unexpected_pause_on_state_change(
            &idle_paused,
            &unexpected_pause_since,
            PW_STREAM_STATE_PAUSED_VAL,
            PW_STREAM_STATE_STREAMING_VAL,
            t0 + Duration::from_millis(300),
        );
        assert!(unexpected_pause_since.lock().unwrap().is_none());

        // Intentional idle pause does NOT trigger unexpected_pause_since
        idle_paused.store(true, Ordering::Release);
        update_unexpected_pause_on_state_change(
            &idle_paused,
            &unexpected_pause_since,
            PW_STREAM_STATE_STREAMING_VAL,
            PW_STREAM_STATE_PAUSED_VAL,
            t0 + Duration::from_millis(400),
        );
        assert!(unexpected_pause_since.lock().unwrap().is_none());
    }

    #[test]
    fn idle_paused_param_null_and_unfixated_do_not_arm_stall_timers_and_resume_starts_fresh() {
        let t0 = Instant::now();
        let negotiated = Mutex::new(Some(NegotiatedVideoFormat {
            spa_format: 8,
            width: 2560,
            height: 1440,
            modifier: None,
            modifier_fixated: false,
            candidate_modifiers: Vec::new(),
        }));
        let unexpected_pause_since = Mutex::new(Some(t0));
        let unfixated_since = Mutex::new(Some(t0));
        let shm_fallback_sent = AtomicBool::new(true);
        let dmabuf_fail_streak = AtomicU32::new(3);
        let renegotiating_since = Mutex::new(Some(t0));
        let resumed_awaiting_frame_since = Mutex::new(None);

        // Param NULL while idle-paused clears format without arming renegotiating_since
        reset_stream_format_on_param_null(
            &negotiated,
            &unfixated_since,
            &shm_fallback_sent,
            &dmabuf_fail_streak,
            &renegotiating_since,
            true,
            t0 + Duration::from_secs(5),
        );
        assert!(negotiated.lock().unwrap().is_none());
        assert!(unfixated_since.lock().unwrap().is_none());
        assert!(renegotiating_since.lock().unwrap().is_none());

        // Unfixated modifier while idle-paused also leaves timers unarmed
        handle_unfixated_modifier_format(
            &negotiated,
            &unfixated_since,
            &shm_fallback_sent,
            &renegotiating_since,
            true,
            t0 + Duration::from_secs(6),
        );
        assert!(unfixated_since.lock().unwrap().is_none());
        assert!(renegotiating_since.lock().unwrap().is_none());

        // Resuming at T=17s with no negotiated format starts a fresh 2s grace window at T=17s
        let t_resume = t0 + Duration::from_secs(17);
        reset_stream_timers_on_resume(
            &negotiated,
            &unexpected_pause_since,
            &unfixated_since,
            &renegotiating_since,
            &resumed_awaiting_frame_since,
            true,
            t_resume,
        );
        assert!(unexpected_pause_since.lock().unwrap().is_none());
        assert!(unfixated_since.lock().unwrap().is_none());
        assert_eq!(*renegotiating_since.lock().unwrap(), Some(t_resume));
        assert_eq!(*resumed_awaiting_frame_since.lock().unwrap(), Some(t_resume));
        assert!(!is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_millis(50),
            *unexpected_pause_since.lock().unwrap(),
            *renegotiating_since.lock().unwrap(),
            *resumed_awaiting_frame_since.lock().unwrap(),
            Some(t0),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // When a negotiated format is already present on resume, renegotiating_since clears to None;
        // without a cached frame, resumed_awaiting_frame_since stays armed so a silent compositor recovers.
        *negotiated.lock().unwrap() = Some(NegotiatedVideoFormat {
            spa_format: 8,
            width: 2560,
            height: 1440,
            modifier: None,
            modifier_fixated: false,
            candidate_modifiers: Vec::new(),
        });
        let t_resume2 = t_resume + Duration::from_millis(100);
        reset_stream_timers_on_resume(
            &negotiated,
            &unexpected_pause_since,
            &unfixated_since,
            &renegotiating_since,
            &resumed_awaiting_frame_since,
            false,
            t_resume2,
        );
        assert!(renegotiating_since.lock().unwrap().is_none());
        assert_eq!(*resumed_awaiting_frame_since.lock().unwrap(), Some(t_resume2));
    }

    #[test]
    fn resume_without_fresh_frame_triggers_stall_after_timeout_and_clears_on_frame() {
        let t0 = Instant::now();
        let negotiated = Mutex::new(Some(NegotiatedVideoFormat {
            spa_format: 8,
            width: 1920,
            height: 1080,
            modifier: None,
            modifier_fixated: false,
            candidate_modifiers: Vec::new(),
        }));
        let unexpected_pause_since = Mutex::new(None);
        let unfixated_since = Mutex::new(None);
        let renegotiating_since = Mutex::new(None);
        let resumed_awaiting_frame_since = Mutex::new(None);

        let t_resume = t0 + Duration::from_secs(10);
        reset_stream_timers_on_resume(
            &negotiated,
            &unexpected_pause_since,
            &unfixated_since,
            &renegotiating_since,
            &resumed_awaiting_frame_since,
            false,
            t_resume,
        );
        assert!(unexpected_pause_since.lock().unwrap().is_none());
        assert!(renegotiating_since.lock().unwrap().is_none());
        assert_eq!(*resumed_awaiting_frame_since.lock().unwrap(), Some(t_resume));

        // Before 3000ms: not stalled even though last frame was before resume
        assert!(!is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_millis(2999),
            None,
            None,
            *resumed_awaiting_frame_since.lock().unwrap(),
            Some(t0),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // At 3000ms with no frame since resume: triggers stall recovery
        assert!(is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_millis(3000),
            None,
            None,
            *resumed_awaiting_frame_since.lock().unwrap(),
            Some(t0),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // With no frames ever received: also triggers stall recovery at 3000ms
        assert!(is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_millis(3000),
            None,
            None,
            *resumed_awaiting_frame_since.lock().unwrap(),
            None,
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // Fresh frame arriving at or after resume prevents stall
        assert!(!is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_millis(5000),
            None,
            None,
            *resumed_awaiting_frame_since.lock().unwrap(),
            Some(t_resume + Duration::from_millis(120)),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // Clearing resumed_awaiting_frame_since on fresh frame keeps stall false afterward
        *resumed_awaiting_frame_since.lock().unwrap() = None;
        assert!(!is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_secs(60),
            None,
            None,
            *resumed_awaiting_frame_since.lock().unwrap(),
            Some(t_resume + Duration::from_millis(120)),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));
    }

    #[test]
    fn resume_healthy_negotiated_stream_with_cached_frame_survives_static_desktop() {
        let t0 = Instant::now();
        let negotiated = Mutex::new(Some(NegotiatedVideoFormat {
            spa_format: 8,
            width: 2560,
            height: 1440,
            modifier: None,
            modifier_fixated: false,
            candidate_modifiers: Vec::new(),
        }));
        let unexpected_pause_since = Mutex::new(None);
        let unfixated_since = Mutex::new(None);
        let renegotiating_since = Mutex::new(None);
        let resumed_awaiting_frame_since = Mutex::new(None);

        let t_resume = t0 + Duration::from_secs(5);
        reset_stream_timers_on_resume(
            &negotiated,
            &unexpected_pause_since,
            &unfixated_since,
            &renegotiating_since,
            &resumed_awaiting_frame_since,
            true,
            t_resume,
        );
        assert!(resumed_awaiting_frame_since.lock().unwrap().is_none());
        assert!(!is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_secs(60),
            *unexpected_pause_since.lock().unwrap(),
            *renegotiating_since.lock().unwrap(),
            *resumed_awaiting_frame_since.lock().unwrap(),
            Some(t0),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));

        // Recovering from an unexpected pause still arms the resume-frame timeout even with a cached frame.
        *unexpected_pause_since.lock().unwrap() = Some(t0 + Duration::from_secs(2));
        reset_stream_timers_on_resume(
            &negotiated,
            &unexpected_pause_since,
            &unfixated_since,
            &renegotiating_since,
            &resumed_awaiting_frame_since,
            true,
            t_resume,
        );
        assert_eq!(*resumed_awaiting_frame_since.lock().unwrap(), Some(t_resume));
        assert!(is_stream_stalled_without_fresh_frame(
            t_resume + Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
            *unexpected_pause_since.lock().unwrap(),
            *renegotiating_since.lock().unwrap(),
            *resumed_awaiting_frame_since.lock().unwrap(),
            Some(t0),
            Duration::from_millis(PW_STREAM_STALL_RECREATE_MS),
            Duration::from_millis(PW_RESUME_FRAME_TIMEOUT_MS),
        ));
    }

    #[test]
    fn classify_portal_cursor_rgba_handles_hidden_default_and_resize() {
        use kuku_proto::CursorShapeKind;

        // 1. Invisible cursor -> Hidden
        let hidden = classify_portal_cursor_rgba(false, 16, 16, 0, 0, &vec![255u8; 16 * 16 * 4]);
        assert_eq!(hidden.shape, CursorShapeKind::Hidden);
        assert!(!hidden.visible);

        // 2. Empty or oversized buffer -> Default
        assert_eq!(
            classify_portal_cursor_rgba(true, 0, 0, 0, 0, &[]).shape,
            CursorShapeKind::Default
        );
        assert_eq!(
            classify_portal_cursor_rgba(true, 16, 16, 0, 0, &[0u8; 12]).shape,
            CursorShapeKind::Default
        );
        assert_eq!(
            classify_portal_cursor_rgba(true, 300, 300, 0, 0, &[]).shape,
            CursorShapeKind::Default
        );

        // 3. Top-left arrow hotspot -> Default
        let mut arrow = vec![0u8; 24 * 24 * 4];
        for y in 0..16usize {
            for x in 0..=y.min(10) {
                arrow[(y * 24 + x) * 4 + 3] = 255;
            }
        }
        let arrow_sync = classify_portal_cursor_rgba(true, 24, 24, 1, 1, &arrow);
        assert_eq!(arrow_sync.shape, CursorShapeKind::Default);
        assert!(arrow_sync.visible);

        // 4. Centered horizontal double-arrow -> EwResize
        let mut ew = vec![0u8; 24 * 24 * 4];
        for x in 2..22usize {
            ew[(11 * 24 + x) * 4 + 3] = 255;
            ew[(12 * 24 + x) * 4 + 3] = 255;
        }
        for d in 1..=3usize {
            ew[((11 - d) * 24 + (2 + d)) * 4 + 3] = 255;
            ew[((12 + d) * 24 + (2 + d)) * 4 + 3] = 255;
            ew[((11 - d) * 24 + (21 - d)) * 4 + 3] = 255;
            ew[((12 + d) * 24 + (21 - d)) * 4 + 3] = 255;
        }
        let ew_sync = classify_portal_cursor_rgba(true, 24, 24, 12, 12, &ew);
        assert_eq!(ew_sync.shape, CursorShapeKind::EwResize);
        assert!(ew_sync.visible);
    }

    #[test]
    fn last_wayland_portal_error_stores_trims_and_clears() {
        set_last_wayland_portal_error(None);
        assert_eq!(last_wayland_portal_error(), None);

        set_last_wayland_portal_error(Some("  PORTAL_START_DECLINED:2  ".to_owned()));
        assert_eq!(
            last_wayland_portal_error().as_deref(),
            Some("PORTAL_START_DECLINED:2")
        );

        set_last_wayland_portal_error(Some("   ".to_owned()));
        assert_eq!(last_wayland_portal_error(), None);

        set_last_wayland_portal_error(Some("RemoteDesktop.Start returned zero streams".to_owned()));
        assert_eq!(
            last_wayland_portal_error().as_deref(),
            Some("RemoteDesktop.Start returned zero streams")
        );

        set_last_wayland_portal_error(None);
        assert_eq!(last_wayland_portal_error(), None);
    }
}
