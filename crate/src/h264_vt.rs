//! Low-latency H.264 Annex-B hardware/native video encoder for `kuku-remote` (`VideoFrameCodec::H264AnnexB`):
//! - **macOS**: Apple `VideoToolbox` (`kVTCompressionPropertyKey_RealTime = true`, zero B-frames,
//!   `DataRateLimits` 1.5x burst smoothing, Baseline AutoLevel).
//! - **Windows**: Microsoft `Media Foundation` (`CLSID_CMSH264EncoderMFT` / `MFT_CATEGORY_VIDEO_ENCODER`,
//!   `CODECAPI_AVLowLatencyMode = VARIANT_TRUE`, zero B-frames, Baseline Annex-B with cached SPS+PPS).
//! - **Other targets** (Android/Linux/iOS controllers): clean no-op stub (Android hosts use `MediaCodec`
//!   Surface encoding via `RemoteHostBackend::latest_h264_frame`).

/// Controls the real-time encoder compression-vs-speed tradeoff:
/// - `HighCompression` (default): spend encoder compute to minimize traffic across constrained,
///   WAN, relay, jittery Wi-Fi, Data Saver, and capped links.
/// - `AbundantNetwork`: relax encoder effort for lowest latency and GPU/CPU load ONLY on verified
///   low-RTT abundant networks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) enum VideoCompressionEffort {
    #[default]
    HighCompression,
    AbundantNetwork,
}

/// Computes proportional even dimensions `(dst_w, dst_h)` bounded by `max_short_edge_px` on the
/// short edge (`0` = keep native even dimensions within the `4096`-px H.264 hardware encoder/decoder
/// single-axis silicon limit):
/// - `short_cap <= 1088`: bounds long edge to `(short_cap * 16 / 9).min(1920)` so 1080p streams stay
///   strictly within H.264 Level 4.2 (`<= 8,192` macroblocks) across all WebCodecs decoders, while
///   preserving 16:10 WUXGA (`1920x1200`) `1:1` unscaled whenever `short_cap >= 1080`.
/// - `short_cap > 1088` (Level 5.0/5.1/5.2 `2K` / `4K`): bounds long edge to `(short_cap * 22 / 9).min(4096)`
///   so `3440x1440` (21:9 2K ultrawide) and `3200x1440` (20:9 2K phone) stay `1:1` unscaled at `1440`,
///   and preserves 16:10 2.5K (`2560x1600` WQXGA) `1:1` unscaled whenever `short_cap >= 1440`.
pub fn compute_scaled_even_dims(src_w: u32, src_h: u32, max_short_edge_px: u32) -> (u32, u32) {
    const H264_HW_MAX_AXIS: u32 = 4096;
    let w = src_w.clamp(16, 16_384);
    let h = src_h.clamp(16, 16_384);
    if max_short_edge_px == 0 {
        let long_edge = w.max(h);
        if long_edge <= H264_HW_MAX_AXIS {
            return ((w & !1).max(16), (h & !1).max(16));
        }
        let num = u128::from(H264_HW_MAX_AXIS);
        let den = u128::from(long_edge);
        let dw = ((((u128::from(w) * num + (den / 2)) / den) as u32) & !1)
            .clamp(16, H264_HW_MAX_AXIS);
        let dh = ((((u128::from(h) * num + (den / 2)) / den) as u32) & !1)
            .clamp(16, H264_HW_MAX_AXIS);
        return (dw, dh);
    }
    let short_cap = max_short_edge_px.clamp(160, H264_HW_MAX_AXIS);
    let long_cap = if short_cap <= 1088 {
        // Strict H.264 Level 4.2 ceiling (`120 * 68 = 8,160 <= 8,192` macroblocks)
        ((u64::from(short_cap) * 16).div_ceil(9)
            .max(u64::from(short_cap))
            .min(1920)) as u32
    } else {
        (((u64::from(short_cap) * 22) / 9)
            .max(u64::from(short_cap))
            .min(u64::from(H264_HW_MAX_AXIS))) as u32
    };
    let short_edge = w.min(h);
    let long_edge = w.max(h);
    if (short_edge <= short_cap && long_edge <= long_cap)
        || (short_cap >= 1080 && short_edge <= 1200 && long_edge <= 1920)
        || (short_cap >= 1440 && short_edge <= 1600 && long_edge <= 2560)
    {
        return ((w & !1).max(16), (h & !1).max(16));
    }
    // Scale proportionally by the tighter of `short_cap / short_edge` and `long_cap / long_edge`.
    let (num, den) = if u128::from(short_cap) * u128::from(long_edge)
        <= u128::from(long_cap) * u128::from(short_edge)
    {
        (u128::from(short_cap), u128::from(short_edge))
    } else {
        (u128::from(long_cap), u128::from(long_edge))
    };
    let max_even = (long_cap & !1).max(16);
    let dw = ((((u128::from(w) * num + (den / 2)) / den) as u32) & !1).clamp(16, max_even);
    let dh = ((((u128::from(h) * num + (den / 2)) / den) as u32) & !1).clamp(16, max_even);
    (dw, dh)
}

/// Clamps Windows hardware MFT `AVEncVideoMaxQP` against the BPP-derived `auto_qmax` floor so
/// high-bitrate streams (`LAN` / `Private Cloud` / `WAN P2P` / `2K Relay` / fixed HD presets)
/// enjoy crisp `MaxQP = 22..26` UI text clarity (instead of legacy `MaxQP = 46` blur), while
/// low-bitrate high-resolution streams (e.g. `4K @ 5 Mbps`) automatically relax `MaxQP` to `36..42`
/// so AMD AMF / Intel QSV / NVENC VBV buffers never overflow into lower-half frame mosaic (`v0.1.9.003`).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn effective_win_hw_qp_max(
    raw_qmax: u32,
    auto_qmax: u32,
    is_hw_mft: bool,
    qmin: u32,
) -> u32 {
    let safe_max = if is_hw_mft {
        raw_qmax.max(auto_qmax)
    } else {
        raw_qmax
    };
    safe_max.clamp(qmin.saturating_add(4), 48)
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WinMftStepRateProps {
    pub mean_bps: u32,
    pub max_bps: u32,
    pub vbv_bytes: u32,
    pub quality_pct: u32,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn compute_win_mft_static_refinement_rate_override(
    bitrate_bps: u32,
    is_hw_mft: bool,
    is_static_refinement: bool,
    normal_max_bps: u32,
    normal_vbv_bytes: u32,
    normal_quality_pct: u32,
) -> WinMftStepRateProps {
    if is_hw_mft && is_static_refinement {
        // Static refinement fires at ~7-8 Hz (115-145ms cadence, 2-3 passes before 0 KB/s idle)
        // while `MF_MT_FRAME_RATE` is 60 fps. Low `MeanBitRate` (800k-3M) starves each P-frame to
        // 2-5 KB and keeps `CODECAPI_AVEncCommonQuality` stuck at 38-45%, so briefly pulse
        // rate-control headroom for the residual-only refinement frame.
        let mean_bps = (bitrate_bps.saturating_mul(3))
            .clamp(4_500_000, 9_000_000)
            .max(bitrate_bps);
        let max_bps = (((u64::from(mean_bps) * 5) / 4).clamp(5_500_000, 12_000_000) as u32)
            .max(mean_bps)
            .max(normal_max_bps);
        let vbv_bytes = normal_vbv_bytes.max(384 * 1024);
        let quality_pct = normal_quality_pct.max(88);
        return WinMftStepRateProps {
            mean_bps,
            max_bps,
            vbv_bytes,
            quality_pct,
        };
    }
    WinMftStepRateProps {
        mean_bps: bitrate_bps,
        max_bps: normal_max_bps,
        vbv_bytes: normal_vbv_bytes,
        quality_pct: normal_quality_pct,
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) const WIN_MFT_OUTPUT_DATA_BUFFER_INCOMPLETE: u32 = 0x0100_0000;

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) const WIN_MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE: u32 = 0x0000_0300;

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_output_has_no_sample(dw_status: u32) -> bool {
    (dw_status & WIN_MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE) == WIN_MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_trailing_slice_coalesce_budget_us(
    pending_len: usize,
    has_staging: bool,
    has_keyframe: bool,
    saw_multi_slice_au: bool,
    width: u32,
    height: u32,
) -> Option<(u64, u64)> {
    if pending_len == 0 && !has_staging {
        return None;
    }
    if pending_len >= 2 && !has_staging {
        return None;
    }
    if has_staging {
        return Some((3_000, 12_000));
    }
    if saw_multi_slice_au {
        return Some(if has_keyframe {
            (3_000, 12_000)
        } else {
            (2_500, 6_000)
        });
    }
    let is_hi_res_kf =
        u64::from(width).saturating_mul(u64::from(height)) >= 1920 * 1000 && has_keyframe;
    is_hi_res_kf.then_some((2_500, 6_000))
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_is_intel_qsv(mft_name: &str, adapter_name: &str) -> bool {
    let mft = mft_name.to_ascii_lowercase();
    let ad = adapter_name.to_ascii_lowercase();
    mft.contains("intel")
        || mft.contains("quick sync")
        || mft.contains("qsv")
        || ad.contains("intel")
}

/// Decides whether a dynamic bitrate change should be pushed to `ICodecAPI` on Windows MFT.
/// Intel QSV drivers frequently emit unrequested clean-point IDRs (`MFXVideoENCODE_Reset()`)
/// whenever `MeanBitRate`/`MaxBitRate`/`VBV` change mid-stream, so QSV uses a stronger deadband
/// and hold interval while allowing urgent `>= 25%` drops after `500ms`.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_should_apply_dynamic_bitrate_change(
    is_intel_qsv: bool,
    is_hevc: bool,
    cur_bps: u32,
    next_bps: u32,
    elapsed_ms: u64,
) -> bool {
    if cur_bps == 0 {
        return true;
    }
    if is_intel_qsv {
        let emergency_drop = next_bps <= ((u64::from(cur_bps) * 3) / 4) as u32;
        if emergency_drop && elapsed_ms >= 500 {
            return true;
        }
        let qsv_min_delta = (cur_bps / 6).clamp(150_000, 1_500_000);
        return elapsed_ms >= 1_500 && next_bps.abs_diff(cur_bps) >= qsv_min_delta;
    }
    let min_delta = if is_hevc {
        (cur_bps / 12).clamp(120_000, 600_000)
    } else {
        (cur_bps / 16).clamp(80_000, 500_000)
    };
    next_bps.abs_diff(cur_bps) >= min_delta
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_is_vendor_mismatch_global_fallback(
    mft_name: &str,
    adapter_name: &str,
) -> bool {
    let mft = mft_name.to_ascii_lowercase();
    let ad = adapter_name.to_ascii_lowercase();
    let mft_nv = mft.contains("nvidia") || mft.contains("nvenc");
    let mft_amd = mft.contains("amd") || mft.contains("amf");
    let mft_intel = mft.contains("intel") || mft.contains("quick sync") || mft.contains("qsv");
    let ad_nv = ad.contains("nvidia");
    let ad_amd = ad.contains("amd") || ad.contains("radeon");
    let ad_intel = ad.contains("intel");
    (mft_nv && (ad_intel || ad_amd))
        || (mft_amd && (ad_intel || ad_nv))
        || (mft_intel && (ad_nv || ad_amd))
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_expected_vendor_id(mft_name: &str) -> Option<u32> {
    let mft = mft_name.to_ascii_lowercase();
    if mft.contains("nvidia") || mft.contains("nvenc") {
        Some(0x10DE)
    } else if mft.contains("intel") || mft.contains("quick sync") || mft.contains("qsv") {
        Some(0x8086)
    } else if mft.contains("amd") || mft.contains("amf") {
        Some(0x1002)
    } else {
        None
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_resolve_effective_adapter_luid(
    mft_name: &str,
    raw_luid: Option<u64>,
    loop_luid: Option<u64>,
    adapter_meta: &[(u64, bool, u32, String)],
) -> Option<u64> {
    let mft_vid = win_mft_expected_vendor_id(mft_name);
    let find_matching_vendor_adapter = || -> Option<u64> {
        let target_vid = mft_vid?;
        adapter_meta
            .iter()
            .find(|(_, has_disp, vid, _)| *vid == target_vid && *has_disp)
            .or_else(|| adapter_meta.iter().find(|(_, _, vid, _)| *vid == target_vid))
            .map(|(luid, _, _, _)| *luid)
    };
    let candidate = raw_luid.or(loop_luid);
    match candidate {
        Some(c_luid) => {
            if let Some((_, _, ad_vid, ad_name)) =
                adapter_meta.iter().find(|(al, _, _, _)| *al == c_luid)
            {
                let name_mismatch = win_mft_is_vendor_mismatch_global_fallback(mft_name, ad_name);
                let vid_mismatch = mft_vid.is_some() && *ad_vid != 0 && mft_vid != Some(*ad_vid);
                if name_mismatch || vid_mismatch {
                    return find_matching_vendor_adapter();
                }
            }
            Some(c_luid)
        }
        None => find_matching_vendor_adapter(),
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_mft_is_legacy_intel_non_mod16(
    adapter_name: &str,
    mft_name: &str,
    width: u32,
    height: u32,
) -> bool {
    if (width & 15) == 0 && (height & 15) == 0 {
        return false;
    }
    let ad = adapter_name.to_ascii_lowercase();
    let mft = mft_name.to_ascii_lowercase();
    if !(ad.contains("intel") || mft.contains("intel") || mft.contains("quick sync")) {
        return false;
    }
    const LEGACY_MODELS: &[&str] = &[
        "hd graphics 4000",
        "hd graphics 4200",
        "hd graphics 4400",
        "hd graphics 4600",
        "hd graphics 5000",
        "hd graphics 5100",
        "hd graphics 5200",
        "hd graphics 5300",
        "hd graphics 5500",
        "hd graphics 5600",
        "hd graphics 6000",
        "iris(tm) graphics 5100",
        "iris(tm) graphics 5200",
        "iris(tm) graphics 6100",
        "iris(tm) pro graphics 5200",
        "iris(tm) pro graphics 6200",
    ];
    LEGACY_MODELS.iter().any(|model| ad.contains(model))
}

pub(crate) const WIN_ASYNC_MFT_CODEC_SLOTS: usize = 8;

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[inline]
pub(crate) fn win_async_mft_codec_slot(codec: kuku_proto::VideoFrameCodec) -> usize {
    match codec {
        kuku_proto::VideoFrameCodec::H264AnnexB => 0,
        kuku_proto::VideoFrameCodec::HevcAnnexB => 1,
        kuku_proto::VideoFrameCodec::Vp9 => 2,
        kuku_proto::VideoFrameCodec::Av1 => 3,
        kuku_proto::VideoFrameCodec::H264Yuv444Dual => 4,
        _ => 5,
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) struct WinAsyncMftCodecCooldownState {
    cooldown_until_ms: [std::sync::atomic::AtomicU64; WIN_ASYNC_MFT_CODEC_SLOTS],
    strikes: [std::sync::atomic::AtomicU32; WIN_ASYNC_MFT_CODEC_SLOTS],
    demoted_non_h264_mask: std::sync::atomic::AtomicU32,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
impl WinAsyncMftCodecCooldownState {
    pub(crate) const fn new() -> Self {
        Self {
            cooldown_until_ms: [
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
                std::sync::atomic::AtomicU64::new(0),
            ],
            strikes: [
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
                std::sync::atomic::AtomicU32::new(0),
            ],
            demoted_non_h264_mask: std::sync::atomic::AtomicU32::new(0),
        }
    }

    pub(crate) fn is_in_cooldown(
        &self,
        codec: kuku_proto::VideoFrameCodec,
        now_ms: u64,
    ) -> bool {
        let slot = win_async_mft_codec_slot(codec);
        let until = self.cooldown_until_ms[slot].load(std::sync::atomic::Ordering::Relaxed);
        until > 0 && now_ms < until
    }

    pub(crate) fn record_stall(&self, codec: kuku_proto::VideoFrameCodec, now_ms: u64) -> u64 {
        let slot = win_async_mft_codec_slot(codec);
        let strikes = self.strikes[slot]
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .saturating_add(1);
        let cooldown_ms = win_async_mft_cooldown_ms_for_strikes(strikes);
        let until_ms = now_ms.saturating_add(cooldown_ms);
        self.cooldown_until_ms[slot].fetch_max(until_ms, std::sync::atomic::Ordering::AcqRel);
        cooldown_ms
    }

    pub(crate) fn reset_strikes_if_needed(&self, codec: kuku_proto::VideoFrameCodec) {
        let slot = win_async_mft_codec_slot(codec);
        if self.strikes[slot].load(std::sync::atomic::Ordering::Relaxed) > 0 {
            self.strikes[slot].store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }

    pub(crate) fn mark_runtime_demoted_non_h264(&self, codec: kuku_proto::VideoFrameCodec) {
        if codec == kuku_proto::VideoFrameCodec::H264AnnexB {
            return;
        }
        let slot = win_async_mft_codec_slot(codec);
        // Require repeated failures (`strikes >= 2`) so a single transient wake/D3/TDR blip
        // uses timed cooldown (`30s -> 300s -> 3600s`) instead of permanently demoting the codec.
        if self.strikes[slot].load(std::sync::atomic::Ordering::Relaxed) < 2 {
            return;
        }
        let bit = 1u32 << (slot as u32);
        self.demoted_non_h264_mask
            .fetch_or(bit, std::sync::atomic::Ordering::AcqRel);
    }

    pub(crate) fn is_runtime_demoted(&self, codec: kuku_proto::VideoFrameCodec) -> bool {
        if codec == kuku_proto::VideoFrameCodec::H264AnnexB {
            return false;
        }
        let bit = 1u32 << (win_async_mft_codec_slot(codec) as u32);
        (self
            .demoted_non_h264_mask
            .load(std::sync::atomic::Ordering::Acquire)
            & bit)
            != 0
    }
}

/// Returns `true` if a non-H.264 Windows hardware MFT codec failed at frame 0 (e.g. Intel UHD 770
/// `MEError` on AV1) and has been demoted for the lifetime of this process. Always `false` for
/// `H264AnnexB` and on non-Windows platforms.
pub(crate) fn is_runtime_demoted_hw_codec(codec: kuku_proto::VideoFrameCodec) -> bool {
    #[cfg(target_os = "windows")]
    {
        win_mf::is_runtime_demoted_hw_codec(codec)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = codec;
        false
    }
}

/// Scopes the `Auto` bitrate SW CPU MFT `qmin >= 15` floor onto the current thread so Windows MFT
/// creation negotiates realtime Main profile (`prof=77`) upfront when falling back to CPU,
/// eliminating Frame-0 back-to-back `prof=100 -> prof=77` double-init.
pub(crate) fn with_win_sw_auto_bps_floor<R>(enabled: bool, f: impl FnOnce() -> R) -> R {
    #[cfg(target_os = "windows")]
    {
        win_mf::with_win_sw_auto_bps_floor(enabled, f)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        f()
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn win_async_mft_cooldown_ms_for_strikes(strikes: u32) -> u64 {
    match strikes {
        1 => 30_000,
        2 => 300_000,
        _ => 3_600_000,
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn should_reset_win_async_mft_strikes(frame_index: i64, elapsed_secs: u64) -> bool {
    frame_index >= 600 && elapsed_secs >= 120
}

/// Records an external host-level hardware encoder stall (e.g., `shared encode worker` 0-output
/// timeout) so the next Windows MFT init immediately enters HW cooldown for the affected codec
/// instead of re-selecting the wedged driver from `mft_winner_cache`.
pub(crate) fn record_external_hw_encoder_stall_for_codec(
    codec: kuku_proto::VideoFrameCodec,
) -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        Some(win_mf::record_win_async_mft_stall_and_clear_winner_cache(
            codec,
        ))
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = codec;
        None
    }
}

/// Backward-compatible wrapper targeting `H264AnnexB`.
#[allow(dead_code)]
pub fn record_external_hw_encoder_stall() -> Option<u64> {
    record_external_hw_encoder_stall_for_codec(kuku_proto::VideoFrameCodec::H264AnnexB)
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn effective_win_hw_qp_max_for_step(
    raw_qmax: u32,
    auto_qmax: u32,
    is_hw_mft: bool,
    qmin: u32,
    bitrate_bps: u32,
    is_static_refinement: bool,
) -> u32 {
    if is_hw_mft && is_static_refinement {
        // Residual-only static P-frame refinement encodes zero new motion at slow cadence
        // (~7-8 Hz), so bypassing the full-motion `auto_qmax >= 34 -> 42` VBV guard lets
        // Windows HW MFT (QSV/NVENC/AMF) sharpen dark-mode UI text down to QP <= 24
        // without risking 4K moving-frame VBV overflow.
        return raw_qmax.clamp(qmin.saturating_add(4), 24.max(qmin.saturating_add(4)));
    }
    let safe_auto_qmax = if is_hw_mft {
        if bitrate_bps <= 25_000_000 {
            if auto_qmax >= 34 {
                auto_qmax.max(42)
            } else {
                auto_qmax.max(38)
            }
        } else {
            auto_qmax.max(34)
        }
    } else {
        auto_qmax
    };
    effective_win_hw_qp_max(raw_qmax, safe_auto_qmax, is_hw_mft, qmin)
}

/// Computes quality-coupled H.264 `(qp_min, qp_max, quality_pct)` bounds (`QP` in `0..=51`)
/// from coded dimensions and target bitrate (`ratio = bitrate_bps / base_bitrate(w, h)` in `[0.0, 2.5]`).
pub fn calc_h264_q_values(width: u32, height: u32, bitrate_bps: u32) -> (u32, u32, u32) {
    let pixels = u64::from(width.max(16)) * u64::from(height.max(16));
    let base_bps = ((pixels * 6_000_000) / (1920 * 1080)).clamp(800_000, 24_000_000) as f32;
    let ratio = (bitrate_bps as f32 / base_bps).clamp(0.0, 2.5);
    let t = (ratio / 2.2).clamp(0.0, 1.0);
    // Lerp `qp_min` (26 -> 10) and `qp_max` (42 -> 22) so high-BPP links reach near-lossless
    // `(10, 22, 96)` clarity while low-bitrate motion never degrades to QP 51 blocks.
    let qp_min = ((26.0 + (10.0 - 26.0) * t).round() as u32).clamp(10, 28);
    let qp_max = ((42.0 + (22.0 - 42.0) * t).round() as u32).clamp(qp_min + 6, 44);
    let quality_pct = ((35.0 + 61.0 * t).round() as u32).clamp(35, 96);
    (qp_min, qp_max, quality_pct)
}

#[inline]
fn bilinear_center_sample_coord(dst_idx: usize, src_len: usize, dst_len: usize) -> (usize, usize, u32) {
    if src_len <= 1 || dst_len == 0 {
        return (0, 0, 0);
    }
    let raw = (((2 * (dst_idx as u64) + 1) * (src_len as u64)) * 128) / (dst_len as u64);
    if raw <= 128 {
        return (0, 0, 0);
    }
    let pos = raw - 128;
    let max_idx = (src_len - 1) as u64;
    if (pos >> 8) >= max_idx {
        let last = src_len - 1;
        return (last, last, 0);
    }
    let s0 = (pos >> 8) as usize;
    let w = (pos & 0xff) as u32;
    let s1 = if w == 0 { s0 } else { s0 + 1 };
    (s0, s1, w)
}

#[inline]
fn blend_adjacent_rgba_groups<const SRC: usize, const DST: usize>(
    row0: &[[u8; 4]],
    row1: &[[u8; 4]],
    dst: &mut [[u8; 4]],
    wy: u32,
    weights: [u32; DST],
) {
    // For N+1 -> N, output i always interpolates input i and i+1 in its group.
    // Constant group sizes let the compiler unroll the loop without x-map lookups.
    for ((top, bottom), out) in row0
        .as_chunks::<SRC>()
        .0
        .iter()
        .zip(row1.as_chunks::<SRC>().0)
        .zip(dst.as_chunks_mut::<DST>().0)
    {
        for (i, x) in weights.iter().copied().enumerate() {
            for c in 0..3 {
                let a = u32::from(top[i][c]) * (256 - x) + u32::from(top[i + 1][c]) * x;
                let b = u32::from(bottom[i][c]) * (256 - x) + u32::from(bottom[i + 1][c]) * x;
                out[i][c] = ((a * (256 - wy) + b * wy + 32_768) >> 16) as u8;
            }
            out[i][3] = 255;
        }
    }
}

#[inline]
fn blend_rgba_bilinear_scanline(
    sx0: &[usize],
    sx1: &[usize],
    wx: &[u32],
    row0: &[u8],
    row1: &[u8],
    wy: u32,
    dst_row: &mut [u8],
) {
    if wy == 0 {
        for (((out_px, &s0_px), &s1_px), &w_x) in dst_row
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(sx0.iter())
            .zip(sx1.iter())
            .zip(wx.iter())
        {
            let s0 = s0_px * 4;
            let s1 = s1_px * 4;
            let inv_wx = 256 - w_x;
            out_px[0] = ((u32::from(row0[s0]) * inv_wx + u32::from(row0[s1]) * w_x + 128) >> 8) as u8;
            out_px[1] =
                ((u32::from(row0[s0 + 1]) * inv_wx + u32::from(row0[s1 + 1]) * w_x + 128) >> 8) as u8;
            out_px[2] =
                ((u32::from(row0[s0 + 2]) * inv_wx + u32::from(row0[s1 + 2]) * w_x + 128) >> 8) as u8;
            out_px[3] = 255;
        }
        return;
    }

    // Exact horizontal phases from bilinear_center_sample_coord. Vertical
    // weights remain independent, including when the output height is rounded.
    let top = row0.as_chunks::<4>().0;
    let bottom = row1.as_chunks::<4>().0;
    let dst = dst_row.as_chunks_mut::<4>().0;
    if top.len() * 2 == dst.len() * 3 {
        return blend_adjacent_rgba_groups::<3, 2>(top, bottom, dst, wy, [64, 192]);
    }
    if top.len() * 3 == dst.len() * 4 {
        return blend_adjacent_rgba_groups::<4, 3>(top, bottom, dst, wy, [42, 128, 213]);
    }

    let inv_wy = 256 - wy;
    for (((out_px, &s0_px), &s1_px), &w_x) in dst_row
        .as_chunks_mut::<4>()
        .0
        .iter_mut()
        .zip(sx0.iter())
        .zip(sx1.iter())
        .zip(wx.iter())
    {
        let s0 = s0_px * 4;
        let s1 = s1_px * 4;
        let inv_wx = 256 - w_x;

        let top_r = u32::from(row0[s0]) * inv_wx + u32::from(row0[s1]) * w_x;
        let bot_r = u32::from(row1[s0]) * inv_wx + u32::from(row1[s1]) * w_x;
        out_px[0] = ((top_r * inv_wy + bot_r * wy + 32_768) >> 16) as u8;

        let top_g = u32::from(row0[s0 + 1]) * inv_wx + u32::from(row0[s1 + 1]) * w_x;
        let bot_g = u32::from(row1[s0 + 1]) * inv_wx + u32::from(row1[s1 + 1]) * w_x;
        out_px[1] = ((top_g * inv_wy + bot_g * wy + 32_768) >> 16) as u8;

        let top_b = u32::from(row0[s0 + 2]) * inv_wx + u32::from(row0[s1 + 2]) * w_x;
        let bot_b = u32::from(row1[s0 + 2]) * inv_wx + u32::from(row1[s1 + 2]) * w_x;
        out_px[2] = ((top_b * inv_wy + bot_b * wy + 32_768) >> 16) as u8;

        out_px[3] = 255;
    }
}

/// Reusable L1-cached 2-row RGBA8 center-aligned bilinear / 2x2 area-box downscaler.
/// Guarantees each distinct source scanline is fetched/converted at most ONCE per frame while
/// preserving 1px ClearType & CJK UI strokes across `2x` (`4K -> 1080p`) and `1.5x` (`4K -> 2K`) scaling.
pub struct RgbaBilinearRowScaler {
    x_map_key: (u32, u32),
    sx0: Vec<usize>,
    sx1: Vec<usize>,
    wx: Vec<u32>,
    rgba_row_a: Vec<u8>,
    rgba_row_b: Vec<u8>,
}

impl Default for RgbaBilinearRowScaler {
    fn default() -> Self {
        Self::new()
    }
}

impl RgbaBilinearRowScaler {
    pub const fn new() -> Self {
        Self {
            x_map_key: (0, 0),
            sx0: Vec::new(),
            sx1: Vec::new(),
            wx: Vec::new(),
            rgba_row_a: Vec::new(),
            rgba_row_b: Vec::new(),
        }
    }

    pub fn scale_rows_into<F>(
        &mut self,
        src_dims: (u32, u32),
        dst_dims: (u32, u32),
        dst_rgba: &mut [u8],
        mut load_rgba_row: F,
    ) where
        F: FnMut(usize, &mut [u8]),
    {
        let (src_w, src_h) = src_dims;
        let (dst_w, dst_h) = dst_dims;
        if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
            return;
        }
        let Some(src_row_rgba_bytes) = (src_w as usize).checked_mul(4) else {
            return;
        };
        let Some(dst_row_rgba_bytes) = (dst_w as usize).checked_mul(4) else {
            return;
        };
        let Some(total_dst_bytes) = dst_row_rgba_bytes.checked_mul(dst_h as usize) else {
            return;
        };
        if dst_rgba.len() < total_dst_bytes {
            return;
        }

        let dst_w_usize = dst_w as usize;
        if self.x_map_key != (src_w, dst_w) || self.wx.len() != dst_w_usize {
            self.x_map_key = (src_w, dst_w);
            self.sx0.clear();
            self.sx1.clear();
            self.wx.clear();
            self.sx0.reserve(dst_w_usize);
            self.sx1.reserve(dst_w_usize);
            self.wx.reserve(dst_w_usize);
            for dx in 0..dst_w_usize {
                let (s0, s1, w) = bilinear_center_sample_coord(dx, src_w as usize, dst_w_usize);
                self.sx0.push(s0);
                self.sx1.push(s1);
                self.wx.push(w);
            }
        }
        if self.rgba_row_a.len() < src_row_rgba_bytes {
            self.rgba_row_a.resize(src_row_rgba_bytes, 0);
        }
        if self.rgba_row_b.len() < src_row_rgba_bytes {
            self.rgba_row_b.resize(src_row_rgba_bytes, 0);
        }

        let mut cached_idx_a: Option<usize> = None;
        let mut cached_idx_b: Option<usize> = None;
        let src_h_usize = src_h as usize;
        let dst_h_usize = dst_h as usize;

        for (dy, dst_row) in dst_rgba[..total_dst_bytes]
            .chunks_exact_mut(dst_row_rgba_bytes)
            .enumerate()
        {
            let (sy0, sy1, wy) = bilinear_center_sample_coord(dy, src_h_usize, dst_h_usize);
            if sy0 == sy1 {
                let use_a = if cached_idx_a == Some(sy0) {
                    true
                } else if cached_idx_b == Some(sy0) {
                    false
                } else {
                    let pick_a = match (cached_idx_a, cached_idx_b) {
                        (None, _) => true,
                        (_, None) => false,
                        (Some(ia), Some(ib)) => ia <= ib,
                    };
                    if pick_a {
                        load_rgba_row(sy0, &mut self.rgba_row_a[..src_row_rgba_bytes]);
                        cached_idx_a = Some(sy0);
                        true
                    } else {
                        load_rgba_row(sy0, &mut self.rgba_row_b[..src_row_rgba_bytes]);
                        cached_idx_b = Some(sy0);
                        false
                    }
                };
                let row = if use_a {
                    &self.rgba_row_a[..src_row_rgba_bytes]
                } else {
                    &self.rgba_row_b[..src_row_rgba_bytes]
                };
                blend_rgba_bilinear_scanline(&self.sx0, &self.sx1, &self.wx, row, row, 0, dst_row);
            } else {
                let slot0_is_a = if cached_idx_a == Some(sy0) {
                    true
                } else if cached_idx_b == Some(sy0) {
                    false
                } else if cached_idx_b == Some(sy1) {
                    load_rgba_row(sy0, &mut self.rgba_row_a[..src_row_rgba_bytes]);
                    cached_idx_a = Some(sy0);
                    true
                } else if cached_idx_a == Some(sy1) {
                    load_rgba_row(sy0, &mut self.rgba_row_b[..src_row_rgba_bytes]);
                    cached_idx_b = Some(sy0);
                    false
                } else {
                    load_rgba_row(sy0, &mut self.rgba_row_a[..src_row_rgba_bytes]);
                    cached_idx_a = Some(sy0);
                    true
                };

                let (row0, row1) = if slot0_is_a {
                    if cached_idx_b != Some(sy1) {
                        load_rgba_row(sy1, &mut self.rgba_row_b[..src_row_rgba_bytes]);
                        cached_idx_b = Some(sy1);
                    }
                    (
                        &self.rgba_row_a[..src_row_rgba_bytes],
                        &self.rgba_row_b[..src_row_rgba_bytes],
                    )
                } else {
                    if cached_idx_a != Some(sy1) {
                        load_rgba_row(sy1, &mut self.rgba_row_a[..src_row_rgba_bytes]);
                        cached_idx_a = Some(sy1);
                    }
                    (
                        &self.rgba_row_b[..src_row_rgba_bytes],
                        &self.rgba_row_a[..src_row_rgba_bytes],
                    )
                };
                blend_rgba_bilinear_scanline(
                    &self.sx0,
                    &self.sx1,
                    &self.wx,
                    &row0[..src_row_rgba_bytes],
                    &row1[..src_row_rgba_bytes],
                    wy,
                    dst_row,
                );
            }
        }
    }
}

/// Center-aligned bilinear RGBA8888 resizer preserving 1px UI strokes across scaling ratios.
pub fn rgba_bilinear_scaled(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Result<Vec<u8>, String> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    if sw < 2 || sh < 2 || dw < 2 || dh < 2 || sw > 32_768 || sh > 32_768 || dw > 32_768 || dh > 32_768 {
        return Err("invalid dimensions for rgba_bilinear_scaled".into());
    }
    let src_stride = sw
        .checked_mul(4)
        .ok_or_else(|| "source stride overflow".to_owned())?;
    let src_needed = src_stride
        .checked_mul(sh)
        .ok_or_else(|| "source buffer size overflow".to_owned())?;
    let dst_needed = dw
        .checked_mul(4)
        .and_then(|r| r.checked_mul(dh))
        .ok_or_else(|| "destination buffer size overflow".to_owned())?;
    if rgba.len() < src_needed {
        return Err("short RGBA buffer for rgba_bilinear_scaled".into());
    }
    let mut dst = vec![0u8; dst_needed];
    let mut scaler = RgbaBilinearRowScaler::new();
    scaler.scale_rows_into((src_w, src_h), (dst_w, dst_h), &mut dst, |sy, row| {
        let off = sy * src_stride;
        row.copy_from_slice(&rgba[off..off + src_stride]);
    });
    Ok(dst)
}

#[inline(always)]
fn rgb_to_bt709_video_range(r: i32, g: i32, b: i32) -> (u8, u8, u8) {
    let y = (((11_966 * r + 40_254 * g + 4_064 * b + 32_768) >> 16) + 16).clamp(16, 235) as u8;
    let u = (((-6_595 * r - 22_189 * g + 28_784 * b + 32_768) >> 16) + 128).clamp(16, 240) as u8;
    let v = (((28_784 * r - 26_145 * g - 2_639 * b + 32_768) >> 16) + 128).clamp(16, 240) as u8;
    (y, u, v)
}

#[inline(always)]
fn bt709_video_range_to_rgb(y: u8, u: u8, v: u8) -> (u8, u8, u8) {
    let c = i32::from(y) - 16;
    let d = i32::from(u) - 128;
    let e = i32::from(v) - 128;
    let y_term = 76_309 * c + 32_768;
    let r = ((y_term + 117_489 * e) >> 16).clamp(0, 255) as u8;
    let g = ((y_term - 13_975 * d - 34_925 * e) >> 16).clamp(0, 255) as u8;
    let b = ((y_term + 138_438 * d) >> 16).clamp(0, 255) as u8;
    (r, g, b)
}

/// Converts RGBA8888 (`src_w x src_h`) into paired BT.709 Video-Range NV12 surfaces `(main_nv12, aux_nv12)`
/// representing lossless-chroma YUV 4:4:4 without requiring Hardware 4:4:4 profiles:
/// - `main_nv12`: full `ew x eh` luma `Y(x, y)` + point-sampled `(2i, 2j)` `UV(2i, 2j)` (usable standalone).
/// - `aux_nv12`: `Y` plane stores odd-column `[U(2i+1, y) | V(2i+1, y)]`; `UV` plane stores `(2i, 2j+1)`.
pub fn rgba_to_dual_nv12(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    max_height: u32,
    main_nv12: &mut Vec<u8>,
    aux_nv12: &mut Vec<u8>,
) -> Result<(u32, u32), String> {
    let (ew, eh) = compute_scaled_even_dims(src_w, src_h, max_height);
    let y_size = (ew as usize)
        .checked_mul(eh as usize)
        .ok_or_else(|| "dual NV12 luma size overflow".to_owned())?;
    let total_nv12 = y_size
        .checked_add(y_size / 2)
        .ok_or_else(|| "dual NV12 total size overflow".to_owned())?;
    main_nv12.resize(total_nv12, 0);
    aux_nv12.resize(total_nv12, 0);
    rgba_to_dual_nv12_into_slices(
        rgba,
        src_w,
        src_h,
        ew,
        eh,
        &mut main_nv12[..total_nv12],
        &mut aux_nv12[..total_nv12],
    )?;
    Ok((ew, eh))
}

/// Direct-write variant of [`rgba_to_dual_nv12`] that converts RGBA8888 directly into caller-owned
/// preallocated `main_dst` / `aux_dst` slices (such as pinned CUDA host staging buffers).
pub(crate) fn rgba_to_dual_nv12_into_slices(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    ew: u32,
    eh: u32,
    main_dst: &mut [u8],
    aux_dst: &mut [u8],
) -> Result<(), String> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    if !(2..=32_768).contains(&sw) || !(2..=32_768).contains(&sh) {
        return Err("RGBA source dimensions out of supported 2..=32768 range".into());
    }
    let raw_stride = sw
        .checked_mul(4)
        .ok_or_else(|| "RGBA source stride overflow".to_owned())?;
    let raw_needed = raw_stride
        .checked_mul(sh)
        .ok_or_else(|| "RGBA source size overflow".to_owned())?;
    if rgba.len() < raw_needed {
        return Err("RGBA frame shorter than expected dimensions".into());
    }

    let ew_usize = ew as usize;
    let eh_usize = eh as usize;
    if ew_usize < 2 || eh_usize < 2 || (ew_usize & 1) != 0 || (eh_usize & 1) != 0 {
        return Err(format!("invalid even dual NV12 target dims {ew}x{eh}"));
    }
    let y_size = ew_usize
        .checked_mul(eh_usize)
        .ok_or_else(|| "dual NV12 luma size overflow".to_owned())?;
    let total_nv12 = y_size
        .checked_add(y_size / 2)
        .ok_or_else(|| "dual NV12 total size overflow".to_owned())?;
    if main_dst.len() < total_nv12 || aux_dst.len() < total_nv12 {
        return Err("dual NV12 destination slice shorter than expected dimensions".into());
    }

    let scaled_storage: Vec<u8>;
    let (src_rgba, src_stride): (&[u8], usize) =
        if src_w >= ew && src_h >= eh && (src_w & !1) == ew && (src_h & !1) == eh {
            (rgba, raw_stride)
        } else {
            scaled_storage = rgba_bilinear_scaled(rgba, src_w, src_h, ew, eh)?;
            (&scaled_storage, ew_usize * 4)
        };

    let (y_main, uv_main) = main_dst[..total_nv12].split_at_mut(y_size);
    let (y_aux, uv_aux) = aux_dst[..total_nv12].split_at_mut(y_size);
    let hw = ew_usize / 2;
    let hh = eh_usize / 2;

    for j in 0..hh {
        let y0 = 2 * j;
        let y1 = y0 + 1;
        let row0 = &src_rgba[y0 * src_stride..y0 * src_stride + ew_usize * 4];
        let row1 = &src_rgba[y1 * src_stride..y1 * src_stride + ew_usize * 4];

        let ym_pair = &mut y_main[y0 * ew_usize..(y1 + 1) * ew_usize];
        let (ym0, ym1) = ym_pair.split_at_mut(ew_usize);
        let uvm = &mut uv_main[j * ew_usize..(j + 1) * ew_usize];

        let ya_pair = &mut y_aux[y0 * ew_usize..(y1 + 1) * ew_usize];
        let (ya0, ya1) = ya_pair.split_at_mut(ew_usize);
        let uva = &mut uv_aux[j * ew_usize..(j + 1) * ew_usize];

        for i in 0..hw {
            let x0 = 2 * i;
            let x1 = x0 + 1;
            let o0 = x0 * 4;
            let o1 = x1 * 4;

            let (y00, u00, v00) = rgb_to_bt709_video_range(
                i32::from(row0[o0]),
                i32::from(row0[o0 + 1]),
                i32::from(row0[o0 + 2]),
            );
            let (y01, u01, v01) = rgb_to_bt709_video_range(
                i32::from(row0[o1]),
                i32::from(row0[o1 + 1]),
                i32::from(row0[o1 + 2]),
            );
            let (y10, u10, v10) = rgb_to_bt709_video_range(
                i32::from(row1[o0]),
                i32::from(row1[o0 + 1]),
                i32::from(row1[o0 + 2]),
            );
            let (y11, u11, v11) = rgb_to_bt709_video_range(
                i32::from(row1[o1]),
                i32::from(row1[o1 + 1]),
                i32::from(row1[o1 + 2]),
            );

            ym0[x0] = y00;
            ym0[x1] = y01;
            ym1[x0] = y10;
            ym1[x1] = y11;

            uvm[x0] = u00;
            uvm[x1] = v00;

            ya0[i] = u01;
            ya0[hw + i] = v01;
            ya1[i] = u11;
            ya1[hw + i] = v11;

            uva[x0] = u10;
            uva[x1] = v10;
        }
    }

    Ok(())
}

/// Zero-copy view over a decoded 4:2:0 frame (either packed/strided `NV12` with `uv_interleaved = true`
/// or planar `I420` such as OpenH264's `YUVSource` with `uv_interleaved = false`).
#[derive(Clone, Copy)]
pub struct Yuv420PlaneView<'a> {
    pub y: &'a [u8],
    pub y_stride: usize,
    pub u: &'a [u8],
    pub u_stride: usize,
    pub v: &'a [u8],
    pub v_stride: usize,
    pub uv_interleaved: bool,
}

impl<'a> Yuv420PlaneView<'a> {
    pub fn from_nv12(nv12: &'a [u8], width: u32, height: u32) -> Result<Self, String> {
        let ew = width as usize;
        let eh = height as usize;
        let y_size = ew
            .checked_mul(eh)
            .ok_or_else(|| "NV12 size overflow".to_owned())?;
        let total = y_size
            .checked_add(y_size / 2)
            .ok_or_else(|| "NV12 total overflow".to_owned())?;
        if nv12.len() < total {
            return Err("short NV12 buffer".into());
        }
        Ok(Self {
            y: &nv12[..y_size],
            y_stride: ew,
            u: &nv12[y_size..total],
            u_stride: ew,
            v: &[],
            v_stride: 0,
            uv_interleaved: true,
        })
    }

    pub fn from_i420(
        y: &'a [u8],
        y_stride: usize,
        u: &'a [u8],
        u_stride: usize,
        v: &'a [u8],
        v_stride: usize,
    ) -> Self {
        Self {
            y,
            y_stride,
            u,
            u_stride,
            v,
            v_stride,
            uv_interleaved: false,
        }
    }

    fn validate(&self, ew: usize, eh: usize) -> Result<(), String> {
        let hw = ew / 2;
        let hh = eh / 2;
        let y_need = (eh - 1)
            .checked_mul(self.y_stride)
            .and_then(|o| o.checked_add(ew))
            .ok_or_else(|| "Y plane stride overflow".to_owned())?;
        if self.y_stride < ew || self.y.len() < y_need {
            return Err("invalid Y plane stride or length".into());
        }
        if self.uv_interleaved {
            let uv_need = (hh - 1)
                .checked_mul(self.u_stride)
                .and_then(|o| o.checked_add(ew))
                .ok_or_else(|| "interleaved UV plane stride overflow".to_owned())?;
            if self.u_stride < ew || self.u.len() < uv_need {
                return Err("invalid interleaved UV plane stride or length".into());
            }
        } else {
            let u_need = (hh - 1)
                .checked_mul(self.u_stride)
                .and_then(|o| o.checked_add(hw))
                .ok_or_else(|| "U plane stride overflow".to_owned())?;
            let v_need = (hh - 1)
                .checked_mul(self.v_stride)
                .and_then(|o| o.checked_add(hw))
                .ok_or_else(|| "V plane stride overflow".to_owned())?;
            if self.u_stride < hw || self.u.len() < u_need || self.v_stride < hw || self.v.len() < v_need
            {
                return Err("invalid planar U/V stride or length".into());
            }
        }
        Ok(())
    }

    #[inline(always)]
    fn chroma_at(&self, i: usize, j: usize) -> (u8, u8) {
        if self.uv_interleaved {
            let off = j * self.u_stride + i * 2;
            (self.u[off], self.u[off + 1])
        } else {
            (self.u[j * self.u_stride + i], self.v[j * self.v_stride + i])
        }
    }
}

/// Reconstructs full-resolution BT.709 Video-Range RGBA8888 from a decoded Main + Aux 4:2:0 frame pair.
pub fn reconstruct_yuv444_from_dual_nv12(
    width: u32,
    height: u32,
    main: Yuv420PlaneView<'_>,
    aux: Yuv420PlaneView<'_>,
    out_rgba: &mut [u8],
) -> Result<(), String> {
    let ew = width as usize;
    let eh = height as usize;
    if ew < 2 || eh < 2 || (ew & 1) != 0 || (eh & 1) != 0 {
        return Err("invalid even dimensions for YUV 4:4:4 reconstruction".into());
    }
    let needed = ew
        .checked_mul(eh)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "RGBA output size overflow".to_owned())?;
    if out_rgba.len() < needed {
        return Err("short RGBA output buffer for YUV 4:4:4 reconstruction".into());
    }
    main.validate(ew, eh)?;
    aux.validate(ew, eh)?;

    let hw = ew / 2;
    let hh = eh / 2;
    let dst_stride = ew * 4;

    for j in 0..hh {
        let y0 = 2 * j;
        let y1 = y0 + 1;
        let ym0 = &main.y[y0 * main.y_stride..y0 * main.y_stride + ew];
        let ym1 = &main.y[y1 * main.y_stride..y1 * main.y_stride + ew];
        let ya0 = &aux.y[y0 * aux.y_stride..y0 * aux.y_stride + ew];
        let ya1 = &aux.y[y1 * aux.y_stride..y1 * aux.y_stride + ew];

        let (dst_row0, dst_rest) = out_rgba[y0 * dst_stride..(y1 + 1) * dst_stride].split_at_mut(dst_stride);
        let dst_row1 = &mut dst_rest[..dst_stride];

        for i in 0..hw {
            let x0 = 2 * i;
            let x1 = x0 + 1;
            let o0 = x0 * 4;
            let o1 = x1 * 4;

            let (um0, vm0) = main.chroma_at(i, j);
            let (ua0, va0) = aux.chroma_at(i, j);

            let (r00, g00, b00) = bt709_video_range_to_rgb(ym0[x0], um0, vm0);
            let (r01, g01, b01) = bt709_video_range_to_rgb(ym0[x1], ya0[i], ya0[hw + i]);
            let (r10, g10, b10) = bt709_video_range_to_rgb(ym1[x0], ua0, va0);
            let (r11, g11, b11) = bt709_video_range_to_rgb(ym1[x1], ya1[i], ya1[hw + i]);

            dst_row0[o0] = r00;
            dst_row0[o0 + 1] = g00;
            dst_row0[o0 + 2] = b00;
            dst_row0[o0 + 3] = 255;

            dst_row0[o1] = r01;
            dst_row0[o1 + 1] = g01;
            dst_row0[o1 + 2] = b01;
            dst_row0[o1 + 3] = 255;

            dst_row1[o0] = r10;
            dst_row1[o0 + 1] = g10;
            dst_row1[o0 + 2] = b10;
            dst_row1[o0 + 3] = 255;

            dst_row1[o1] = r11;
            dst_row1[o1 + 1] = g11;
            dst_row1[o1 + 2] = b11;
            dst_row1[o1 + 3] = 255;
        }
    }
    Ok(())
}

/// Parses a `VideoFrameCodec::H264Yuv444Dual` wire payload `[main_len: u32 LE][main_annex_b][aux_annex_b]`.
pub fn parse_dual_yuv444_packet(pkt: &[u8]) -> Option<(&[u8], &[u8])> {
    if pkt.len() < 6 {
        return None;
    }
    let main_len = u32::from_le_bytes([pkt[0], pkt[1], pkt[2], pkt[3]]) as usize;
    let end = 4usize.checked_add(main_len)?;
    if main_len == 0 || end >= pkt.len() {
        return None;
    }
    Some((&pkt[4..end], &pkt[end..]))
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
#[inline(always)]
fn convert_rgba_row_pair_to_nv12_scalar_tail(
    r0: &[u8],
    r1: &[u8],
    px_start: usize,
    ew: usize,
    y_row0: &mut [u8],
    y_row1: &mut [u8],
    uv_row: &mut [u8],
) {
    for px in (px_start..ew).step_by(2) {
        let b00 = px * 4;
        let b01 = b00 + 4;
        let r_00 = i32::from(r0[b00]);
        let g_00 = i32::from(r0[b00 + 1]);
        let b_00 = i32::from(r0[b00 + 2]);

        let r_01 = i32::from(r0[b01]);
        let g_01 = i32::from(r0[b01 + 1]);
        let b_01 = i32::from(r0[b01 + 2]);

        let r_10 = i32::from(r1[b00]);
        let g_10 = i32::from(r1[b00 + 1]);
        let b_10 = i32::from(r1[b00 + 2]);

        let r_11 = i32::from(r1[b01]);
        let g_11 = i32::from(r1[b01 + 1]);
        let b_11 = i32::from(r1[b01 + 2]);

        // BT.709 studio-swing luma & chroma (`Y` in 16..235, `U/V` in 16..240)
        y_row0[px] = (((47 * r_00 + 157 * g_00 + 16 * b_00 + 128) >> 8) + 16).clamp(16, 235) as u8;
        y_row0[px + 1] =
            (((47 * r_01 + 157 * g_01 + 16 * b_01 + 128) >> 8) + 16).clamp(16, 235) as u8;
        y_row1[px] = (((47 * r_10 + 157 * g_10 + 16 * b_10 + 128) >> 8) + 16).clamp(16, 235) as u8;
        y_row1[px + 1] =
            (((47 * r_11 + 157 * g_11 + 16 * b_11 + 128) >> 8) + 16).clamp(16, 235) as u8;

        let r_avg = (r_00 + r_01 + r_10 + r_11 + 2) >> 2;
        let g_avg = (g_00 + g_01 + g_10 + g_11 + 2) >> 2;
        let b_avg = (b_00 + b_01 + b_10 + b_11 + 2) >> 2;

        uv_row[px] =
            (((-26 * r_avg - 87 * g_avg + 112 * b_avg + 128) >> 8) + 128).clamp(16, 240) as u8;
        uv_row[px + 1] =
            (((112 * r_avg - 102 * g_avg - 10 * b_avg + 128) >> 8) + 128).clamp(16, 240) as u8;
    }
}

/// Bit-exact AVX2 BT.709 studio-swing `RGBA -> NV12` row-pair kernel (`16x2` pixels per step).
#[cfg(all(
    target_arch = "x86_64",
    any(
        target_os = "macos",
        target_os = "ios",
        target_os = "windows",
        target_os = "linux",
        test
    )
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
#[target_feature(enable = "avx2")]
unsafe fn convert_rgba_band_to_nv12_avx2(
    rgba: &[u8],
    src_stride: usize,
    ew: usize,
    dst_stride: usize,
    y_start_row: usize,
    y_band: &mut [u8],
    uv_band: &mut [u8],
) {
    use std::arch::x86_64::{
        __m128i, __m256i, _mm_packus_epi16, _mm_storeu_si128, _mm256_add_epi16,
        _mm256_castsi256_si128, _mm256_extracti128_si256, _mm256_hadd_epi16, _mm256_loadu_si256,
        _mm256_maddubs_epi16, _mm256_max_epi16, _mm256_min_epi16, _mm256_packus_epi16,
        _mm256_permute4x64_epi64, _mm256_set1_epi8, _mm256_set1_epi16, _mm256_set1_epi32,
        _mm256_setr_epi8, _mm256_shuffle_epi8, _mm256_srai_epi16, _mm256_srli_epi16,
    };

    // Split G weight `157 = 78 + 79` across `[R, G, G, B]` so signed `i8` `pmaddubsw` never overflows!
    let shuf_rggb = _mm256_setr_epi8(
        0, 1, 1, 2, 4, 5, 5, 6, 8, 9, 9, 10, 12, 13, 13, 14,
        0, 1, 1, 2, 4, 5, 5, 6, 8, 9, 9, 10, 12, 13, 13, 14,
    );
    let weights_y = _mm256_set1_epi32(i32::from_le_bytes([47, 78, 79, 16]));
    let bias_y = _mm256_set1_epi16(128 + (16 << 8));

    // Group adjacent horizontal pixels into `[R0, R1, G0, G1, B0, B1, 0, 0]` for exact 2x2 box average.
    let shuf_pair = _mm256_setr_epi8(
        0, 4, 1, 5, 2, 6, -1, -1, 8, 12, 9, 13, 10, 14, -1, -1,
        0, 4, 1, 5, 2, 6, -1, -1, 8, 12, 9, 13, 10, 14, -1, -1,
    );
    let ones_i8 = _mm256_set1_epi8(1);
    let two_i16 = _mm256_set1_epi16(2);
    let weights_u = _mm256_set1_epi32(i32::from_le_bytes([-26i8 as u8, -87i8 as u8, 112, 0]));
    let weights_v = _mm256_set1_epi32(i32::from_le_bytes([112, -102i8 as u8, -10i8 as u8, 0]));
    let c128 = _mm256_set1_epi16(128);
    let c16 = _mm256_set1_epi16(16);
    let c240 = _mm256_set1_epi16(240);
    let shuf_uv = _mm256_setr_epi8(
        0, 8, 2, 10, 4, 12, 6, 14, -1, -1, -1, -1, -1, -1, -1, -1,
        0, 8, 2, 10, 4, 12, 6, 14, -1, -1, -1, -1, -1, -1, -1, -1,
    );

    let band_rows = y_band.len() / dst_stride;
    for local_py in (0..band_rows).step_by(2) {
        let py = y_start_row + local_py;
        let r0 = &rgba[py * src_stride..py * src_stride + ew * 4];
        let r1 = &rgba[(py + 1) * src_stride..(py + 1) * src_stride + ew * 4];
        let (y_full0, y_full1) =
            y_band[local_py * dst_stride..(local_py + 2) * dst_stride].split_at_mut(dst_stride);
        let uv_full =
            &mut uv_band[(local_py / 2) * dst_stride..(local_py / 2 + 1) * dst_stride];
        let y_row0 = &mut y_full0[..ew];
        let y_row1 = &mut y_full1[..ew];
        let uv_row = &mut uv_full[..ew];

        let mut px = 0usize;
        while px + 16 <= ew {
            let b_off = px * 4;
            let (r0_0, r0_1, r1_0, r1_1) = unsafe {
                let p0 = r0.as_ptr().add(b_off);
                let p1 = r1.as_ptr().add(b_off);
                (
                    _mm256_loadu_si256(p0.cast::<__m256i>()),
                    _mm256_loadu_si256(p0.add(32).cast::<__m256i>()),
                    _mm256_loadu_si256(p1.cast::<__m256i>()),
                    _mm256_loadu_si256(p1.add(32).cast::<__m256i>()),
                )
            };

            let y0_m0 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r0_0, shuf_rggb), weights_y);
            let y0_m1 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r0_1, shuf_rggb), weights_y);
            let y0_u16 = _mm256_srli_epi16(
                _mm256_add_epi16(_mm256_hadd_epi16(y0_m0, y0_m1), bias_y),
                8,
            );
            let y0_ord = _mm256_permute4x64_epi64(y0_u16, 0xD8);
            let y0_u8 = _mm_packus_epi16(
                _mm256_castsi256_si128(y0_ord),
                _mm256_extracti128_si256(y0_ord, 1),
            );

            let y1_m0 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r1_0, shuf_rggb), weights_y);
            let y1_m1 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r1_1, shuf_rggb), weights_y);
            let y1_u16 = _mm256_srli_epi16(
                _mm256_add_epi16(_mm256_hadd_epi16(y1_m0, y1_m1), bias_y),
                8,
            );
            let y1_ord = _mm256_permute4x64_epi64(y1_u16, 0xD8);
            let y1_u8 = _mm_packus_epi16(
                _mm256_castsi256_si128(y1_ord),
                _mm256_extracti128_si256(y1_ord, 1),
            );

            let h0_0 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r0_0, shuf_pair), ones_i8);
            let h1_0 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r1_0, shuf_pair), ones_i8);
            let avg_03 =
                _mm256_srli_epi16(_mm256_add_epi16(_mm256_add_epi16(h0_0, h1_0), two_i16), 2);

            let h0_1 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r0_1, shuf_pair), ones_i8);
            let h1_1 = _mm256_maddubs_epi16(_mm256_shuffle_epi8(r1_1, shuf_pair), ones_i8);
            let avg_47 =
                _mm256_srli_epi16(_mm256_add_epi16(_mm256_add_epi16(h0_1, h1_1), two_i16), 2);

            let rgb_avg = _mm256_permute4x64_epi64(_mm256_packus_epi16(avg_03, avg_47), 0xD8);
            let u_pairs = _mm256_maddubs_epi16(rgb_avg, weights_u);
            let v_pairs = _mm256_maddubs_epi16(rgb_avg, weights_v);
            let uv_sum = _mm256_hadd_epi16(u_pairs, v_pairs);
            let uv_scaled =
                _mm256_add_epi16(_mm256_srai_epi16(_mm256_add_epi16(uv_sum, c128), 8), c128);
            let uv_clamped = _mm256_min_epi16(_mm256_max_epi16(uv_scaled, c16), c240);
            let uv_ord = _mm256_permute4x64_epi64(_mm256_shuffle_epi8(uv_clamped, shuf_uv), 0xD8);

            unsafe {
                _mm_storeu_si128(y_row0.as_mut_ptr().add(px).cast::<__m128i>(), y0_u8);
                _mm_storeu_si128(y_row1.as_mut_ptr().add(px).cast::<__m128i>(), y1_u8);
                _mm_storeu_si128(
                    uv_row.as_mut_ptr().add(px).cast::<__m128i>(),
                    _mm256_castsi256_si128(uv_ord),
                );
            }
            px += 16;
        }
        if px < ew {
            convert_rgba_row_pair_to_nv12_scalar_tail(r0, r1, px, ew, y_row0, y_row1, uv_row);
        }
        if dst_stride > ew {
            y_full0[ew..dst_stride].fill(0x10);
            y_full1[ew..dst_stride].fill(0x10);
            uv_full[ew..dst_stride].fill(0x80);
        }
    }
}

/// Bit-exact SSSE3 BT.709 studio-swing `RGBA -> NV12` row-pair fallback (`8x2` pixels per step).
#[cfg(all(
    target_arch = "x86_64",
    any(
        target_os = "macos",
        target_os = "ios",
        target_os = "windows",
        target_os = "linux",
        test
    )
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
#[target_feature(enable = "ssse3")]
unsafe fn convert_rgba_band_to_nv12_ssse3(
    rgba: &[u8],
    src_stride: usize,
    ew: usize,
    dst_stride: usize,
    y_start_row: usize,
    y_band: &mut [u8],
    uv_band: &mut [u8],
) {
    use std::arch::x86_64::{
        __m128i, _mm_add_epi16, _mm_hadd_epi16, _mm_loadu_si128, _mm_maddubs_epi16, _mm_max_epi16,
        _mm_min_epi16, _mm_packus_epi16, _mm_set1_epi8, _mm_set1_epi16, _mm_set1_epi32,
        _mm_setr_epi8, _mm_shuffle_epi8, _mm_srai_epi16, _mm_srli_epi16, _mm_storel_epi64,
    };

    let shuf_rggb = _mm_setr_epi8(0, 1, 1, 2, 4, 5, 5, 6, 8, 9, 9, 10, 12, 13, 13, 14);
    let weights_y = _mm_set1_epi32(i32::from_le_bytes([47, 78, 79, 16]));
    let bias_y = _mm_set1_epi16(128 + (16 << 8));
    let shuf_pair = _mm_setr_epi8(0, 4, 1, 5, 2, 6, -1, -1, 8, 12, 9, 13, 10, 14, -1, -1);
    let ones_i8 = _mm_set1_epi8(1);
    let two_i16 = _mm_set1_epi16(2);
    let weights_u = _mm_set1_epi32(i32::from_le_bytes([-26i8 as u8, -87i8 as u8, 112, 0]));
    let weights_v = _mm_set1_epi32(i32::from_le_bytes([112, -102i8 as u8, -10i8 as u8, 0]));
    let c128 = _mm_set1_epi16(128);
    let c16 = _mm_set1_epi16(16);
    let c240 = _mm_set1_epi16(240);
    let shuf_uv = _mm_setr_epi8(0, 8, 2, 10, 4, 12, 6, 14, -1, -1, -1, -1, -1, -1, -1, -1);

    let band_rows = y_band.len() / dst_stride;
    for local_py in (0..band_rows).step_by(2) {
        let py = y_start_row + local_py;
        let r0 = &rgba[py * src_stride..py * src_stride + ew * 4];
        let r1 = &rgba[(py + 1) * src_stride..(py + 1) * src_stride + ew * 4];
        let (y_full0, y_full1) =
            y_band[local_py * dst_stride..(local_py + 2) * dst_stride].split_at_mut(dst_stride);
        let uv_full =
            &mut uv_band[(local_py / 2) * dst_stride..(local_py / 2 + 1) * dst_stride];
        let y_row0 = &mut y_full0[..ew];
        let y_row1 = &mut y_full1[..ew];
        let uv_row = &mut uv_full[..ew];

        let mut px = 0usize;
        while px + 8 <= ew {
            let b_off = px * 4;
            let (r0_0, r0_1, r1_0, r1_1) = unsafe {
                let p0 = r0.as_ptr().add(b_off);
                let p1 = r1.as_ptr().add(b_off);
                (
                    _mm_loadu_si128(p0.cast::<__m128i>()),
                    _mm_loadu_si128(p0.add(16).cast::<__m128i>()),
                    _mm_loadu_si128(p1.cast::<__m128i>()),
                    _mm_loadu_si128(p1.add(16).cast::<__m128i>()),
                )
            };

            let y0_m0 = _mm_maddubs_epi16(_mm_shuffle_epi8(r0_0, shuf_rggb), weights_y);
            let y0_m1 = _mm_maddubs_epi16(_mm_shuffle_epi8(r0_1, shuf_rggb), weights_y);
            let y0_u16 = _mm_srli_epi16(_mm_add_epi16(_mm_hadd_epi16(y0_m0, y0_m1), bias_y), 8);
            let y0_u8 = _mm_packus_epi16(y0_u16, y0_u16);

            let y1_m0 = _mm_maddubs_epi16(_mm_shuffle_epi8(r1_0, shuf_rggb), weights_y);
            let y1_m1 = _mm_maddubs_epi16(_mm_shuffle_epi8(r1_1, shuf_rggb), weights_y);
            let y1_u16 = _mm_srli_epi16(_mm_add_epi16(_mm_hadd_epi16(y1_m0, y1_m1), bias_y), 8);
            let y1_u8 = _mm_packus_epi16(y1_u16, y1_u16);

            let h0_0 = _mm_maddubs_epi16(_mm_shuffle_epi8(r0_0, shuf_pair), ones_i8);
            let h1_0 = _mm_maddubs_epi16(_mm_shuffle_epi8(r1_0, shuf_pair), ones_i8);
            let avg_01 = _mm_srli_epi16(_mm_add_epi16(_mm_add_epi16(h0_0, h1_0), two_i16), 2);

            let h0_1 = _mm_maddubs_epi16(_mm_shuffle_epi8(r0_1, shuf_pair), ones_i8);
            let h1_1 = _mm_maddubs_epi16(_mm_shuffle_epi8(r1_1, shuf_pair), ones_i8);
            let avg_23 = _mm_srli_epi16(_mm_add_epi16(_mm_add_epi16(h0_1, h1_1), two_i16), 2);

            let rgb_avg = _mm_packus_epi16(avg_01, avg_23);
            let u_pairs = _mm_maddubs_epi16(rgb_avg, weights_u);
            let v_pairs = _mm_maddubs_epi16(rgb_avg, weights_v);
            let uv_sum = _mm_hadd_epi16(u_pairs, v_pairs);
            let uv_scaled = _mm_add_epi16(_mm_srai_epi16(_mm_add_epi16(uv_sum, c128), 8), c128);
            let uv_clamped = _mm_min_epi16(_mm_max_epi16(uv_scaled, c16), c240);
            let uv_u8 = _mm_shuffle_epi8(uv_clamped, shuf_uv);

            unsafe {
                _mm_storel_epi64(y_row0.as_mut_ptr().add(px).cast::<__m128i>(), y0_u8);
                _mm_storel_epi64(y_row1.as_mut_ptr().add(px).cast::<__m128i>(), y1_u8);
                _mm_storel_epi64(uv_row.as_mut_ptr().add(px).cast::<__m128i>(), uv_u8);
            }
            px += 8;
        }
        if px < ew {
            convert_rgba_row_pair_to_nv12_scalar_tail(r0, r1, px, ew, y_row0, y_row1, uv_row);
        }
        if dst_stride > ew {
            y_full0[ew..dst_stride].fill(0x10);
            y_full1[ew..dst_stride].fill(0x10);
            uv_full[ew..dst_stride].fill(0x80);
        }
    }
}

/// Bit-exact ARM64 NEON BT.709 studio-swing `RGBA -> NV12` row-pair kernel (`8x2` pixels per step).
#[cfg(all(
    target_arch = "aarch64",
    any(
        target_os = "macos",
        target_os = "ios",
        target_os = "windows",
        target_os = "linux",
        test
    )
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
fn convert_rgba_band_to_nv12_neon(
    rgba: &[u8],
    src_stride: usize,
    ew: usize,
    dst_stride: usize,
    y_start_row: usize,
    y_band: &mut [u8],
    uv_band: &mut [u8],
) {
    use std::arch::aarch64::*;
    let band_rows = y_band.len() / dst_stride;
    let neon_w = ew & !7usize;
    unsafe {
        let k_yr = vdup_n_u8(47);
        let k_yg = vdup_n_u8(157);
        let k_yb = vdup_n_u8(16);
        let y_round = vdupq_n_u16(128);
        let y_off = vdupq_n_u16(16);
        let y_min = vdupq_n_u16(16);
        let y_max = vdupq_n_u16(235);

        let k_ur = vdup_n_s16(-26);
        let k_ug = vdup_n_s16(-87);
        let k_ub = vdup_n_s16(112);
        let k_vr = vdup_n_s16(112);
        let k_vg = vdup_n_s16(-102);
        let k_vb = vdup_n_s16(-10);
        let uv_round = vdup_n_s16(128);
        let uv_off = vdup_n_s16(128);
        let uv_min = vdup_n_s16(16);
        let uv_max = vdup_n_s16(240);

        for local_py in (0..band_rows).step_by(2) {
            let py = y_start_row + local_py;
            let r0 = &rgba[py * src_stride..py * src_stride + ew * 4];
            let r1 = &rgba[(py + 1) * src_stride..(py + 1) * src_stride + ew * 4];
            let (y_full0, y_full1) =
                y_band[local_py * dst_stride..(local_py + 2) * dst_stride].split_at_mut(dst_stride);
            let uv_full =
                &mut uv_band[(local_py / 2) * dst_stride..(local_py / 2 + 1) * dst_stride];

            let mut px = 0usize;
            while px < neon_w {
                let p0 = vld4_u8(r0.as_ptr().add(px * 4));
                let p1 = vld4_u8(r1.as_ptr().add(px * 4));

                let y0_acc = vaddq_u16(
                    vaddq_u16(vmull_u8(p0.0, k_yr), vmull_u8(p0.1, k_yg)),
                    vaddq_u16(vmull_u8(p0.2, k_yb), y_round),
                );
                let y0 = vmovn_u16(vminq_u16(vmaxq_u16(vaddq_u16(vshrq_n_u16::<8>(y0_acc), y_off), y_min), y_max));
                vst1_u8(y_full0.as_mut_ptr().add(px), y0);

                let y1_acc = vaddq_u16(
                    vaddq_u16(vmull_u8(p1.0, k_yr), vmull_u8(p1.1, k_yg)),
                    vaddq_u16(vmull_u8(p1.2, k_yb), y_round),
                );
                let y1 = vmovn_u16(vminq_u16(vmaxq_u16(vaddq_u16(vshrq_n_u16::<8>(y1_acc), y_off), y_min), y_max));
                vst1_u8(y_full1.as_mut_ptr().add(px), y1);

                let r_avg = vreinterpret_s16_u16(vrshr_n_u16::<2>(vadd_u16(vpaddl_u8(p0.0), vpaddl_u8(p1.0))));
                let g_avg = vreinterpret_s16_u16(vrshr_n_u16::<2>(vadd_u16(vpaddl_u8(p0.1), vpaddl_u8(p1.1))));
                let b_avg = vreinterpret_s16_u16(vrshr_n_u16::<2>(vadd_u16(vpaddl_u8(p0.2), vpaddl_u8(p1.2))));

                let u_acc = vadd_s16(
                    vadd_s16(vmul_s16(r_avg, k_ur), vmul_s16(g_avg, k_ug)),
                    vadd_s16(vmul_s16(b_avg, k_ub), uv_round),
                );
                let v_acc = vadd_s16(
                    vadd_s16(vmul_s16(r_avg, k_vr), vmul_s16(g_avg, k_vg)),
                    vadd_s16(vmul_s16(b_avg, k_vb), uv_round),
                );
                let u_s16 = vmin_s16(vmax_s16(vadd_s16(vshr_n_s16::<8>(u_acc), uv_off), uv_min), uv_max);
                let v_s16 = vmin_s16(vmax_s16(vadd_s16(vshr_n_s16::<8>(v_acc), uv_off), uv_min), uv_max);
                let uv_pair = uint8x8x2_t(
                    vmovn_u16(vreinterpretq_u16_s16(vcombine_s16(u_s16, u_s16))),
                    vmovn_u16(vreinterpretq_u16_s16(vcombine_s16(v_s16, v_s16))),
                );
                // Only lower 4 UV pairs (8 bytes) are valid for the 8 luma pixels.
                let mut tmp = [0u8; 16];
                vst2_u8(tmp.as_mut_ptr(), uv_pair);
                std::ptr::copy_nonoverlapping(tmp.as_ptr(), uv_full.as_mut_ptr().add(px), 8);

                px += 8;
            }
            if neon_w < ew {
                convert_rgba_row_pair_to_nv12_scalar_tail(
                    r0,
                    r1,
                    neon_w,
                    ew,
                    &mut y_full0[..ew],
                    &mut y_full1[..ew],
                    &mut uv_full[..ew],
                );
            }
        }
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
fn convert_rgba_band_to_nv12(
    rgba: &[u8],
    src_stride: usize,
    ew: usize,
    dst_stride: usize,
    y_start_row: usize,
    y_band: &mut [u8],
    uv_band: &mut [u8],
) {
    #[cfg(target_arch = "aarch64")]
    {
        if ew >= 8 {
            convert_rgba_band_to_nv12_neon(
                rgba,
                src_stride,
                ew,
                dst_stride,
                y_start_row,
                y_band,
                uv_band,
            );
            return;
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        if ew >= 16 && std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: Runtime `avx2` support verified above; slice bounds match scalar path.
            unsafe {
                convert_rgba_band_to_nv12_avx2(
                    rgba,
                    src_stride,
                    ew,
                    dst_stride,
                    y_start_row,
                    y_band,
                    uv_band,
                );
            }
            return;
        }
        if ew >= 8 && std::arch::is_x86_feature_detected!("ssse3") {
            // SAFETY: Runtime `ssse3` support verified above; slice bounds match scalar path.
            unsafe {
                convert_rgba_band_to_nv12_ssse3(
                    rgba,
                    src_stride,
                    ew,
                    dst_stride,
                    y_start_row,
                    y_band,
                    uv_band,
                );
            }
            return;
        }
    }
    let band_rows = y_band.len() / dst_stride;
    for local_py in (0..band_rows).step_by(2) {
        let py = y_start_row + local_py;
        let r0 = &rgba[py * src_stride..py * src_stride + ew * 4];
        let r1 = &rgba[(py + 1) * src_stride..(py + 1) * src_stride + ew * 4];
        let (y_full0, y_full1) =
            y_band[local_py * dst_stride..(local_py + 2) * dst_stride].split_at_mut(dst_stride);
        let uv_full =
            &mut uv_band[(local_py / 2) * dst_stride..(local_py / 2 + 1) * dst_stride];
        convert_rgba_row_pair_to_nv12_scalar_tail(
            r0,
            r1,
            0,
            ew,
            &mut y_full0[..ew],
            &mut y_full1[..ew],
            &mut uv_full[..ew],
        );
        if dst_stride > ew {
            y_full0[ew..dst_stride].fill(0x10);
            y_full1[ew..dst_stride].fill(0x10);
            uv_full[ew..dst_stride].fill(0x80);
        }
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
#[derive(Clone, Copy)]
enum Nv12BandKind {
    Unscaled {
        src_stride: usize,
        ew: usize,
        dst_stride: usize,
        y_start_row: usize,
    },
    Scaled {
        params: ScaledNv12Params,
        dy_start: usize,
    },
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
struct Nv12BandTask {
    kind: Nv12BandKind,
    rgba_ptr: *const u8,
    rgba_len: usize,
    y_ptr: *mut u8,
    y_len: usize,
    uv_ptr: *mut u8,
    uv_len: usize,
    done: std::sync::mpsc::SyncSender<()>,
}

// SAFETY: Each band task operates on disjoint output `(y_ptr, uv_ptr)` slices and read-only
// `rgba_ptr`, and the submitting thread blocks on `done_rx` before returning so all slices outlive
// worker execution.
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
unsafe impl Send for Nv12BandTask {}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
struct Nv12WorkerPool {
    workers: [std::sync::mpsc::SyncSender<Nv12BandTask>; 3],
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
impl Nv12WorkerPool {
    fn global() -> &'static Self {
        static POOL: std::sync::OnceLock<Nv12WorkerPool> = std::sync::OnceLock::new();
        POOL.get_or_init(|| {
            let spawn_worker = |idx: usize| {
                let (tx, rx) = std::sync::mpsc::sync_channel::<Nv12BandTask>(1);
                let _ = std::thread::Builder::new()
                    .name(format!("kuku-nv12-{idx}"))
                    .spawn(move || {
                        while let Ok(task) = rx.recv() {
                            // SAFETY: Calling thread keeps `rgba`, `y`, and `uv` slices alive
                            // until `task.done.send(())` is observed, and bands are disjoint.
                            let rgba = unsafe {
                                std::slice::from_raw_parts(task.rgba_ptr, task.rgba_len)
                            };
                            let yb = unsafe {
                                std::slice::from_raw_parts_mut(task.y_ptr, task.y_len)
                            };
                            let uvb = unsafe {
                                std::slice::from_raw_parts_mut(task.uv_ptr, task.uv_len)
                            };
                            run_nv12_band_task(rgba, task.kind, yb, uvb);
                            let _ = task.done.send(());
                        }
                    });
                tx
            };
            Self {
                workers: [spawn_worker(0), spawn_worker(1), spawn_worker(2)],
            }
        })
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
fn run_nv12_band_task(rgba: &[u8], kind: Nv12BandKind, yb: &mut [u8], uvb: &mut [u8]) {
    match kind {
        Nv12BandKind::Unscaled {
            src_stride,
            ew,
            dst_stride,
            y_start_row,
        } => convert_rgba_band_to_nv12(rgba, src_stride, ew, dst_stride, y_start_row, yb, uvb),
        Nv12BandKind::Scaled { params, dy_start } => {
            convert_rgba_scaled_band_to_nv12(rgba, params, dy_start, yb, uvb);
        }
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
fn dispatch_nv12_bands(
    rgba: &[u8],
    w: usize,
    h: usize,
    y_plane: &mut [u8],
    uv_plane: &mut [u8],
    make_kind: impl Fn(usize) -> Nv12BandKind,
) {
    let first_kind = make_kind(0);
    let is_scaled = matches!(first_kind, Nv12BandKind::Scaled { .. });
    // Unscaled AVX2/SSSE3 converts `<= 1920x1088` in ~0.35ms in warm L2/L3 cache; fanning out to 3
    // `Nv12WorkerPool` threads via `sync_channel` costs 3 kernel event wakeups per frame (~180/sec
    // at 60fps). Reserve multi-thread fan-out for >1080p unscaled frames or scalar bilinear scaling.
    let should_fan_out = h >= 8
        && if is_scaled {
            w.saturating_mul(h) >= 1280 * 720
        } else {
            w.saturating_mul(h) > 1920 * 1088
        };
    if should_fan_out {
        let band_h = ((h / 4) & !1).max(2);
        let pool = Nv12WorkerPool::global();
        let (done_tx, done_rx) = std::sync::mpsc::sync_channel::<()>(3);
        let mut dispatched = 0usize;
        let mut rem_y = y_plane;
        let mut rem_uv = uv_plane;
        let mut row = 0usize;
        for worker in &pool.workers {
            let rows = band_h.min(h - row);
            if rows == 0 {
                break;
            }
            let (yb, next_y) = rem_y.split_at_mut(rows * w);
            let (uvb, next_uv) = rem_uv.split_at_mut((rows / 2) * w);
            rem_y = next_y;
            rem_uv = next_uv;
            let start_row = row;
            row += rows;
            let kind = if start_row == 0 {
                first_kind
            } else {
                make_kind(start_row)
            };
            let task = Nv12BandTask {
                kind,
                rgba_ptr: rgba.as_ptr(),
                rgba_len: rgba.len(),
                y_ptr: yb.as_mut_ptr(),
                y_len: yb.len(),
                uv_ptr: uvb.as_mut_ptr(),
                uv_len: uvb.len(),
                done: done_tx.clone(),
            };
            if worker.send(task).is_ok() {
                dispatched += 1;
            } else {
                run_nv12_band_task(rgba, kind, yb, uvb);
            }
        }
        if row < h {
            run_nv12_band_task(rgba, make_kind(row), rem_y, rem_uv);
        }
        for _ in 0..dispatched {
            let _ = done_rx.recv();
        }
    } else {
        run_nv12_band_task(rgba, first_kind, y_plane, uv_plane);
    }
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
pub(crate) fn rgba_to_nv12_into_slice(
    rgba: &[u8],
    src_w: u32,
    even_w: u32,
    even_h: u32,
    out_nv12: &mut [u8],
) -> Result<(), String> {
    let sw = src_w as usize;
    let ew = even_w as usize;
    let eh = even_h as usize;
    if ew < 2
        || eh < 2
        || sw < ew
        || sw > 32_768
        || eh > 32_768
        || (ew & 1) != 0
        || (eh & 1) != 0
    {
        return Err("invalid dimensions for NV12 conversion".into());
    }
    let src_stride = sw
        .checked_mul(4)
        .ok_or_else(|| "source stride overflow for NV12 conversion".to_owned())?;
    let needed = src_stride
        .checked_mul(eh)
        .ok_or_else(|| "RGBA buffer size overflow for NV12 conversion".to_owned())?;
    let y_size = ew
        .checked_mul(eh)
        .ok_or_else(|| "NV12 luma size overflow".to_owned())?;
    let total_nv12 = y_size
        .checked_add(y_size / 2)
        .ok_or_else(|| "NV12 total size overflow".to_owned())?;
    if rgba.len() < needed || out_nv12.len() < total_nv12 {
        return Err("invalid dimensions or short buffer for NV12 conversion".into());
    }
    let (y_plane, uv_plane) = out_nv12[..total_nv12].split_at_mut(y_size);
    dispatch_nv12_bands(rgba, ew, eh, y_plane, uv_plane, |y_start_row| {
        Nv12BandKind::Unscaled {
            src_stride,
            ew,
            dst_stride: ew,
            y_start_row,
        }
    });
    Ok(())
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
#[derive(Clone, Copy)]
struct ScaledNv12Params {
    src_stride: usize,
    sh: usize,
    dw: usize,
    dh: usize,
    x_taps_ptr: *const (usize, usize, i32),
    x_taps_len: usize,
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
#[inline(always)]
fn bilinear_sample_rgb(
    row_a: &[u8],
    row_b: &[u8],
    off0: usize,
    off1: usize,
    wx: i32,
    wy: i32,
) -> (i32, i32, i32) {
    let inv_wx = 256 - wx;
    let inv_wy = 256 - wy;

    let r0 = inv_wx * i32::from(row_a[off0]) + wx * i32::from(row_a[off1]);
    let g0 = inv_wx * i32::from(row_a[off0 + 1]) + wx * i32::from(row_a[off1 + 1]);
    let b0 = inv_wx * i32::from(row_a[off0 + 2]) + wx * i32::from(row_a[off1 + 2]);

    let r1 = inv_wx * i32::from(row_b[off0]) + wx * i32::from(row_b[off1]);
    let g1 = inv_wx * i32::from(row_b[off0 + 1]) + wx * i32::from(row_b[off1 + 1]);
    let b1 = inv_wx * i32::from(row_b[off0 + 2]) + wx * i32::from(row_b[off1 + 2]);

    let r = (inv_wy * r0 + wy * r1 + 32_768) >> 16;
    let g = (inv_wy * g0 + wy * g1 + 32_768) >> 16;
    let b = (inv_wy * b0 + wy * b1 + 32_768) >> 16;
    (r, g, b)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
fn convert_rgba_scaled_band_to_nv12(
    rgba: &[u8],
    params: ScaledNv12Params,
    dy_start: usize,
    y_band: &mut [u8],
    uv_band: &mut [u8],
) {
    let ScaledNv12Params {
        src_stride,
        sh,
        dw,
        dh,
        x_taps_ptr,
        x_taps_len,
    } = params;
    // SAFETY: `rgba_to_nv12_scaled_into_slice` keeps `x_taps` alive on stack until all worker
    // bands signal `done_rx`.
    let x_taps = unsafe { std::slice::from_raw_parts(x_taps_ptr, x_taps_len) };

    let sh_u64 = sh as u64;
    let dh_u64 = dh as u64;
    let map_y = |dy: usize| -> (usize, usize, i32) {
        let num = ((dy as u64) * 2 + 1) * sh_u64 * 128;
        let fy = (num / dh_u64).saturating_sub(128);
        let iy0 = ((fy >> 8) as usize).min(sh - 1);
        let iy1 = (iy0 + 1).min(sh - 1);
        let wy = if num < dh_u64 * 128 {
            0
        } else {
            (fy & 0xff) as i32
        };
        (iy0, iy1, wy)
    };

    let band_rows = y_band.len() / dw;
    let row_bytes = dw * 4;
    let mut pair_rgba = vec![0u8; row_bytes * 2];
    for local_dy in (0..band_rows).step_by(2) {
        let dy0 = dy_start + local_dy;
        let dy1 = dy0 + 1;
        let (sy0_a, sy0_b, wy0) = map_y(dy0);
        let (sy1_a, sy1_b, wy1) = map_y(dy1);

        let r0_a = &rgba[sy0_a * src_stride..sy0_a * src_stride + src_stride];
        let r0_b = &rgba[sy0_b * src_stride..sy0_b * src_stride + src_stride];
        let r1_a = &rgba[sy1_a * src_stride..sy1_a * src_stride + src_stride];
        let r1_b = &rgba[sy1_b * src_stride..sy1_b * src_stride + src_stride];

        let (dst_r0, dst_r1) = pair_rgba.split_at_mut(row_bytes);
        for (dx, &(sx_a, sx_b, wx)) in x_taps.iter().enumerate() {
            let (r0, g0, b0) = bilinear_sample_rgb(r0_a, r0_b, sx_a, sx_b, wx, wy0);
            let (r1, g1, b1) = bilinear_sample_rgb(r1_a, r1_b, sx_a, sx_b, wx, wy1);
            let off = dx * 4;
            dst_r0[off] = r0 as u8;
            dst_r0[off + 1] = g0 as u8;
            dst_r0[off + 2] = b0 as u8;
            dst_r0[off + 3] = 255;
            dst_r1[off] = r1 as u8;
            dst_r1[off + 1] = g1 as u8;
            dst_r1[off + 2] = b1 as u8;
            dst_r1[off + 3] = 255;
        }

        let y_pair = &mut y_band[local_dy * dw..(local_dy + 2) * dw];
        let uv_pair = &mut uv_band[(local_dy / 2) * dw..(local_dy / 2 + 1) * dw];
        convert_rgba_band_to_nv12(&pair_rgba, row_bytes, dw, dw, 0, y_pair, uv_pair);
    }
}

/// Fused single-pass RGBA8888 (`src_w x src_h`) -> BT.709 NV12 (`dst_w x dst_h`) converter directly
/// into a preallocated `IMFMediaBuffer` slice (`0` intermediate heap allocations).
#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux",
    test
))]
#[cfg_attr(
    not(any(target_os = "windows", target_os = "linux", test)),
    allow(dead_code)
)]
pub(crate) fn rgba_to_nv12_scaled_into_slice(
    rgba: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    out_nv12: &mut [u8],
) -> Result<(), String> {
    if src_w >= dst_w && src_h >= dst_h && (src_w & !1) == dst_w && (src_h & !1) == dst_h {
        return rgba_to_nv12_into_slice(rgba, src_w, dst_w, dst_h, out_nv12);
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    if sw < 2
        || sh < 2
        || dw < 2
        || dh < 2
        || sw > 32_768
        || sh > 32_768
        || dw > 32_768
        || dh > 32_768
        || (dw & 1) != 0
        || (dh & 1) != 0
    {
        return Err("invalid dimensions for scaled NV12 conversion".into());
    }
    let src_stride = sw
        .checked_mul(4)
        .ok_or_else(|| "source stride overflow for scaled NV12 conversion".to_owned())?;
    let needed = src_stride
        .checked_mul(sh)
        .ok_or_else(|| "RGBA buffer size overflow for scaled NV12 conversion".to_owned())?;
    let y_size = dw
        .checked_mul(dh)
        .ok_or_else(|| "scaled NV12 luma size overflow".to_owned())?;
    let total_nv12 = y_size
        .checked_add(y_size / 2)
        .ok_or_else(|| "scaled NV12 total size overflow".to_owned())?;
    if rgba.len() < needed || out_nv12.len() < total_nv12 {
        return Err("invalid dimensions or short buffer for scaled NV12 conversion".into());
    }

    let (y_plane, uv_plane) = out_nv12[..total_nv12].split_at_mut(y_size);
    // Precompute horizontal 16.8 fixed-point pixel-center bilinear tap offsets & weights once per frame
    let mut x_taps: Vec<(usize, usize, i32)> = Vec::with_capacity(dw);
    let sw_u64 = sw as u64;
    let dw_u64 = dw as u64;
    for dx in 0..dw {
        let num = ((dx as u64) * 2 + 1) * sw_u64 * 128;
        let fx = (num / dw_u64).saturating_sub(128);
        let ix0 = ((fx >> 8) as usize).min(sw - 1);
        let ix1 = (ix0 + 1).min(sw - 1);
        let wx = if num < dw_u64 * 128 {
            0
        } else {
            (fx & 0xff) as i32
        };
        x_taps.push((ix0 * 4, ix1 * 4, wx));
    }
    let params = ScaledNv12Params {
        src_stride,
        sh,
        dw,
        dh,
        x_taps_ptr: x_taps.as_ptr(),
        x_taps_len: x_taps.len(),
    };

    dispatch_nv12_bands(rgba, dw, dh, y_plane, uv_plane, |dy_start| {
        Nv12BandKind::Scaled { params, dy_start }
    });
    Ok(())
}

/// Converts RGBA8888 (`src_w x src_h`) into a 2D-pitched BT.709 studio-swing NV12 surface
/// (`dst_w x dst_h`, row pitch `dst_stride >= dst_w`) such as `IMF2DBuffer::Lock2D`.
///
/// - When `dst_stride == dst_w`, converts directly in-place via [`rgba_to_nv12_scaled_into_slice`]
///   with zero intermediate copies.
/// - When `dst_stride > dst_w` (e.g. `2048`-byte hardware pitch for `1920`-wide 1080p), scatters
///   each `Y` row `[0..dst_h)` and interleaved `UV` row `[dst_h..dst_h + dst_h/2)` at `row * dst_stride`
///   and fills horizontal right-edge padding `[dst_w..dst_stride)` with studio-black luma (`0x10`)
///   and neutral zero-saturation chroma (`0x80`) so hardware macroblock/tile reads never see `0x00`
///   (`U=0, V=0` neon green).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn rgba_to_nv12_scaled_strided_into_slice(
    rgba: &[u8],
    src_dims: (u32, u32),
    dst_dims: (u32, u32),
    dst_stride: usize,
    out_strided_nv12: &mut [u8],
    packed_scratch: &mut Vec<u8>,
) -> Result<(), String> {
    let (src_w, src_h) = src_dims;
    let (dst_w, dst_h) = dst_dims;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    if dw < 2 || dh < 2 || (dw & 1) != 0 || (dh & 1) != 0 || dst_stride < dw {
        return Err("invalid dimensions or stride for strided NV12 conversion".into());
    }
    if dst_stride == dw {
        return rgba_to_nv12_scaled_into_slice(rgba, src_w, src_h, dst_w, dst_h, out_strided_nv12);
    }
    let total_rows = dh
        .checked_add(dh / 2)
        .ok_or_else(|| "strided NV12 row count overflow".to_owned())?;
    let min_span = total_rows
        .saturating_sub(1)
        .checked_mul(dst_stride)
        .and_then(|off| off.checked_add(dw))
        .ok_or_else(|| "strided NV12 buffer span overflow".to_owned())?;
    if out_strided_nv12.len() < min_span {
        return Err("short destination buffer for strided NV12 conversion".into());
    }
    // Direct parallel strided path for unscaled frames using the reusable `Nv12WorkerPool`
    // (eliminates 12.4 MB `packed_scratch` write + 24.8 MB single-threaded scatter copy on 4K
    // padded D3D11/MFT surfaces with zero per-frame thread spawns!).
    if src_w >= dst_w && src_h >= dst_h && (src_w & !1) == dst_w && (src_h & !1) == dst_h {
        let sw = src_w as usize;
        let src_stride = sw
            .checked_mul(4)
            .ok_or_else(|| "source stride overflow for strided NV12 conversion".to_owned())?;
        let needed = src_stride
            .checked_mul(dh)
            .ok_or_else(|| "RGBA buffer size overflow for strided NV12 conversion".to_owned())?;
        let full_span = total_rows
            .checked_mul(dst_stride)
            .ok_or_else(|| "strided NV12 full span overflow".to_owned())?;
        if rgba.len() >= needed && out_strided_nv12.len() >= full_span {
            let y_bytes = dh * dst_stride;
            let (y_plane, uv_plane) = out_strided_nv12[..full_span].split_at_mut(y_bytes);
            dispatch_nv12_bands(rgba, dst_stride, dh, y_plane, uv_plane, |y_start_row| {
                Nv12BandKind::Unscaled {
                    src_stride,
                    ew: dw,
                    dst_stride,
                    y_start_row,
                }
            });
            return Ok(());
        }
    }
    let packed_y = dw
        .checked_mul(dh)
        .ok_or_else(|| "strided NV12 packed Y size overflow".to_owned())?;
    let packed_total = packed_y
        .checked_add(packed_y / 2)
        .ok_or_else(|| "strided NV12 packed size overflow".to_owned())?;
    if packed_scratch.len() < packed_total {
        packed_scratch.resize(packed_total, 0x80);
    }
    rgba_to_nv12_scaled_into_slice(
        rgba,
        src_w,
        src_h,
        dst_w,
        dst_h,
        &mut packed_scratch[..packed_total],
    )?;
    let (src_y, src_uv) = packed_scratch[..packed_total].split_at(packed_y);
    for row in 0..dh {
        let dst_off = row * dst_stride;
        let src_off = row * dw;
        out_strided_nv12[dst_off..dst_off + dw].copy_from_slice(&src_y[src_off..src_off + dw]);
        let pad_end = (dst_off + dst_stride).min(out_strided_nv12.len());
        if dst_off + dw < pad_end {
            out_strided_nv12[dst_off + dw..pad_end].fill(0x10);
        }
    }
    let uv_rows = dh / 2;
    for uv_row in 0..uv_rows {
        let dst_off = (dh + uv_row) * dst_stride;
        let src_off = uv_row * dw;
        out_strided_nv12[dst_off..dst_off + dw].copy_from_slice(&src_uv[src_off..src_off + dw]);
        let pad_end = (dst_off + dst_stride).min(out_strided_nv12.len());
        if dst_off + dw < pad_end {
            out_strided_nv12[dst_off + dw..pad_end].fill(0x80);
        }
    }
    Ok(())
}

/// Pre-initializes an NV12 input buffer of length `buf.len() >= even_w * even_h * 3 / 2` so the
/// luma region defaults to studio black (`Y = 16 = 0x10`) and the entire chroma + hardware alignment
/// tail (`[even_w * even_h .. buf.len())`) defaults to neutral achromatic gray (`U = V = 128 = 0x80`),
/// preventing any uninitialized `0x00` (`U = 0, V = 0` neon green) over-reads by hardware MFTs.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn prefill_nv12_buffer_neutral(buf: &mut [u8], y_plane_bytes: usize) {
    let split = y_plane_bytes.min(buf.len());
    buf[..split].fill(0x10);
    buf[split..].fill(0x80);
}

/// Fast integer BT.709 studio-swing RGBA8888 -> NV12 (`Y` plane + interleaved `UV` plane) converter
/// used by unit tests to validate the NV12 conversion path.
#[cfg(test)]
pub(crate) fn rgba_to_nv12(
    rgba: &[u8],
    src_w: u32,
    even_w: u32,
    even_h: u32,
    out_nv12: &mut Vec<u8>,
) -> Result<(), String> {
    let sw = src_w as usize;
    let ew = even_w as usize;
    let eh = even_h as usize;
    if ew < 2
        || eh < 2
        || sw < ew
        || sw > 32_768
        || eh > 32_768
        || (ew & 1) != 0
        || (eh & 1) != 0
    {
        return Err("invalid dimensions for NV12 conversion".into());
    }
    let needed = sw
        .checked_mul(4)
        .and_then(|st| st.checked_mul(eh))
        .ok_or_else(|| "RGBA buffer size overflow for NV12 conversion".to_owned())?;
    if rgba.len() < needed {
        return Err("short RGBA buffer for NV12 conversion".into());
    }
    let y_size = ew
        .checked_mul(eh)
        .ok_or_else(|| "NV12 luma size overflow".to_owned())?;
    let total_nv12 = y_size
        .checked_add(y_size / 2)
        .ok_or_else(|| "NV12 total size overflow".to_owned())?;
    out_nv12.resize(total_nv12, 0);
    rgba_to_nv12_into_slice(rgba, src_w, even_w, even_h, out_nv12)
}

#[cfg(any(target_os = "windows", test))]
fn parse_annex_b_nal_spans(raw: &[u8]) -> Vec<(usize, usize, u8)> {
    let mut nal_spans: Vec<(usize, usize, u8)> = Vec::new();
    let mut i = 0usize;
    let len = raw.len();
    let mut cur_start: Option<usize> = None;

    while i + 3 <= len {
        let sc_len = if i + 4 <= len && raw[i..i + 4] == [0, 0, 0, 1] {
            4
        } else if raw[i..i + 3] == [0, 0, 1] {
            3
        } else {
            0
        };
        if sc_len > 0 {
            if let Some(s) = cur_start
                && s < i
            {
                let nal_type = raw[s] & 0x1f;
                nal_spans.push((s, i, nal_type));
            }
            cur_start = Some(i + sc_len);
            i += sc_len;
        } else {
            i += 1;
        }
    }
    if let Some(s) = cur_start
        && s < len
    {
        let nal_type = raw[s] & 0x1f;
        nal_spans.push((s, len, nal_type));
    }
    nal_spans
}

#[cfg(any(target_os = "windows", test))]
fn trim_trailing_rbsp_zeroes(slice: &[u8]) -> &[u8] {
    let mut end = slice.len();
    while end > 1 && slice[end - 1] == 0 {
        end -= 1;
    }
    &slice[..end]
}

/// Extracts and caches `SPS` (`NAL 7`) and `PPS` (`NAL 8`) units from an out-of-band Annex-B
/// sequence header blob (such as Media Foundation `MF_MT_MPEG_SEQUENCE_HEADER`).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn extract_sps_pps_from_annex_b(
    raw: &[u8],
    cached_sps: &mut Vec<u8>,
    cached_pps: &mut Vec<u8>,
) {
    for (s, e, nt) in parse_annex_b_nal_spans(raw) {
        match nt {
            7 => {
                let trimmed = trim_trailing_rbsp_zeroes(&raw[s..e]);
                if !trimmed.is_empty() {
                    cached_sps.clear();
                    cached_sps.extend_from_slice(trimmed);
                }
            }
            8 => {
                let trimmed = trim_trailing_rbsp_zeroes(&raw[s..e]);
                if !trimmed.is_empty() {
                    cached_pps.clear();
                    cached_pps.extend_from_slice(trimmed);
                }
            }
            _ => {}
        }
    }
}

/// Normalizes an Annex-B H.264 byte buffer from Media Foundation:
/// - Caches any SPS (`NAL 7`) and PPS (`NAL 8`) units encountered,
/// - Detects whether the access unit is an IDR (`NAL 5`) or `MFSampleExtension_CleanPoint` keyframe,
/// - Prepends cached `SPS` + `PPS` (preserving leading `AUD` `NAL 9` per ITU-T H.264 §7.4.1.2.3)
///   whenever a hardware MFT (Intel QSV / AMD AMF / NVENC) omits in-band parameter sets on
///   mid-stream `CODECAPI_AVEncVideoForceKeyFrame` keyframes.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn normalize_mf_h264_annex_b_with_clean_point(
    raw: &[u8],
    cached_sps: &mut Vec<u8>,
    cached_pps: &mut Vec<u8>,
    force_clean_point: bool,
) -> Option<(Vec<u8>, bool)> {
    let nal_spans = parse_annex_b_nal_spans(raw);
    if nal_spans.is_empty() {
        return None;
    }

    let mut has_sps = false;
    let mut has_pps = false;
    let mut is_idr = false;
    let mut has_vcl = false;

    for &(s, e, nt) in &nal_spans {
        match nt {
            7 => {
                let trimmed = trim_trailing_rbsp_zeroes(&raw[s..e]);
                if !trimmed.is_empty() {
                    has_sps = true;
                    cached_sps.clear();
                    cached_sps.extend_from_slice(trimmed);
                }
            }
            8 => {
                let trimmed = trim_trailing_rbsp_zeroes(&raw[s..e]);
                if !trimmed.is_empty() {
                    has_pps = true;
                    cached_pps.clear();
                    cached_pps.extend_from_slice(trimmed);
                }
            }
            5 => {
                is_idr = true;
                has_vcl = true;
            }
            1 | 2 => {
                has_vcl = true;
            }
            _ => {}
        }
    }
    if !has_vcl {
        return None;
    }

    let is_keyframe = is_idr || force_clean_point;
    let mut out = Vec::with_capacity(raw.len() + cached_sps.len() + cached_pps.len() + 32);
    if is_keyframe {
        let mut span_idx = 0usize;
        // Keep Access Unit Delimiter (`NAL 9`) strictly first per ITU-T H.264 §7.4.1.2.3.
        if nal_spans.first().is_some_and(|&(_, _, nt)| nt == 9) {
            let (s, e, _) = nal_spans[0];
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&raw[s..e]);
            span_idx = 1;
        }
        // Emit `SPS` -> `PPS` (inline or cached) unconditionally before any SEI or VCL slice!
        if !cached_sps.is_empty() {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(cached_sps);
        } else if has_sps
            && let Some(&(s, e, _)) = nal_spans.iter().find(|&&(_, _, nt)| nt == 7)
        {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&raw[s..e]);
        }
        if !cached_pps.is_empty() {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(cached_pps);
        } else if has_pps
            && let Some(&(s, e, _)) = nal_spans.iter().find(|&&(_, _, nt)| nt == 8)
        {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&raw[s..e]);
        }
        for &(s, e, nt) in &nal_spans[span_idx..] {
            if nt == 7 || nt == 8 {
                continue;
            }
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&raw[s..e]);
        }
    } else {
        for &(s, e, _) in &nal_spans {
            out.extend_from_slice(&[0, 0, 0, 1]);
            out.extend_from_slice(&raw[s..e]);
        }
    }
    Some((out, is_keyframe))
}

/// Returns `true` when `raw` is a non-first H.264 slice continuation buffer of an in-progress
/// picture (`NAL 1` / `NAL 2` / `NAL 5` whose Exp-Golomb `first_mb_in_slice > 0`, i.e. leading bit
/// `(raw[s + 1] & 0x80) == 0` per ITU-T H.264 §7.3.3, with no `AUD`/`SPS`/`PPS` header NALs).
///
/// Under `CODECAPI_AVLowLatencyMode = VARIANT_TRUE`, some hardware MFTs (notably legacy AMD VCE
/// `AMDh264Enc`) emit sub-frame slices across multiple `ProcessOutput` buffers for one timestamp;
/// coalescing continuation slices onto the active Access Unit prevents `pending_outputs.clear()`
/// clobbering or partial-frame WebCodecs `EncodedVideoChunk` conceals (bottom green band + smear).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn h264_annex_b_is_continuation_slice(raw: &[u8]) -> bool {
    let spans = parse_annex_b_nal_spans(raw);
    if spans.is_empty() {
        return false;
    }
    let mut saw_vcl = false;
    for (s, e, nt) in spans {
        match nt {
            7..=9 => return false,
            1 | 2 | 5 => {
                if s + 1 >= e {
                    return false;
                }
                if !saw_vcl {
                    if (raw[s + 1] & 0x80) != 0 {
                        return false;
                    }
                    saw_vcl = true;
                }
            }
            _ => {}
        }
    }
    saw_vcl
}

/// Appends normalized `[0, 0, 0, 1]` Annex-B NAL units from a continuation slice sample onto an
/// existing Access Unit buffer without duplicating `SPS`/`PPS` or starting a separate chunk.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn append_h264_continuation_slices_annex_b(dst_au: &mut Vec<u8>, raw: &[u8]) -> bool {
    let spans = parse_annex_b_nal_spans(raw);
    if spans.is_empty() {
        if raw.is_empty() {
            return false;
        }
        // Mid-NAL byte continuation (`MFT_OUTPUT_STATUS_INCOMPLETE` split inside a slice NAL
        // across consecutive `ProcessOutput` buffers): append raw bytes directly without adding
        // a synthetic start code.
        dst_au.extend_from_slice(raw);
        return true;
    }
    let mut appended = false;
    for (s, e, nt) in spans {
        if matches!(nt, 7..=9) || s >= e {
            continue;
        }
        dst_au.extend_from_slice(&[0, 0, 0, 1]);
        dst_au.extend_from_slice(&raw[s..e]);
        appended = true;
    }
    appended
}

#[cfg(test)]
pub(crate) fn normalize_mf_h264_annex_b(
    raw: &[u8],
    cached_sps: &mut Vec<u8>,
    cached_pps: &mut Vec<u8>,
) -> Option<(Vec<u8>, bool)> {
    normalize_mf_h264_annex_b_with_clean_point(raw, cached_sps, cached_pps, false)
}

#[cfg(any(target_os = "windows", test))]
fn hevc_annex_b_scan(raw: &[u8]) -> (bool, bool, bool) {
    let mut has_vps = false;
    let mut has_sps = false;
    let mut has_idr = false;
    let mut i = 0usize;
    let len = raw.len();
    while i + 3 <= len {
        let sc_len = if i + 4 <= len && raw[i..i + 4] == [0, 0, 0, 1] {
            4
        } else if raw[i..i + 3] == [0, 0, 1] {
            3
        } else {
            0
        };
        if sc_len > 0 {
            let nal_pos = i + sc_len;
            if nal_pos + 1 < len {
                let nt = (raw[nal_pos] >> 1) & 0x3f;
                match nt {
                    32 => has_vps = true,
                    33 => has_sps = true,
                    19..=21 => has_idr = true,
                    _ => {}
                }
            }
            i = nal_pos;
        } else {
            i += 1;
        }
    }
    (has_vps, has_sps, has_idr)
}

#[cfg(any(target_os = "windows", test))]
fn extract_hevc_param_sets_annex_b(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0usize;
    let len = raw.len();
    let mut cur_start: Option<usize> = None;
    let mut push_nal = |nal: &[u8]| {
        if nal.len() >= 2 {
            let nt = (nal[0] >> 1) & 0x3f;
            if matches!(nt, 32..=34) {
                let trimmed = trim_trailing_rbsp_zeroes(nal);
                if !trimmed.is_empty() {
                    out.extend_from_slice(&[0, 0, 0, 1]);
                    out.extend_from_slice(trimmed);
                }
            }
        }
    };
    while i + 3 <= len {
        let sc_len = if i + 4 <= len && raw[i..i + 4] == [0, 0, 0, 1] {
            4
        } else if raw[i..i + 3] == [0, 0, 1] {
            3
        } else {
            0
        };
        if sc_len > 0 {
            if let Some(s) = cur_start
                && s < i
            {
                push_nal(&raw[s..i]);
            }
            cur_start = Some(i + sc_len);
            i += sc_len;
        } else {
            i += 1;
        }
    }
    if let Some(s) = cur_start
        && s < len
    {
        push_nal(&raw[s..len]);
    }
    out
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn normalize_mf_hevc_annex_b_with_clean_point(
    raw: &[u8],
    cached_seq_header: &mut Vec<u8>,
    clean_pt: bool,
) -> Option<(Vec<u8>, bool)> {
    if raw.is_empty() {
        return None;
    }
    let (has_vps, has_sps, has_idr) = hevc_annex_b_scan(raw);
    if has_vps && has_sps {
        let extracted = extract_hevc_param_sets_annex_b(raw);
        if !extracted.is_empty() {
            *cached_seq_header = extracted;
        }
    }
    let is_kf = clean_pt || has_idr || (has_vps && has_sps);
    if is_kf && (!has_vps || !has_sps) && !cached_seq_header.is_empty() {
        let mut out = Vec::with_capacity(cached_seq_header.len() + raw.len());
        out.extend_from_slice(cached_seq_header);
        out.extend_from_slice(raw);
        return Some((out, true));
    }
    Some((raw.to_vec(), is_kf))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn av1_has_seq_header_obu(raw: &[u8]) -> bool {
    let mut pos = 0usize;
    while pos < raw.len() {
        let header = raw[pos];
        let obu_type = (header >> 3) & 0x0f;
        let has_extension = (header & 0x04) != 0;
        let has_size_field = (header & 0x02) != 0;
        pos += 1;
        if has_extension {
            if pos >= raw.len() {
                break;
            }
            pos += 1;
        }
        if obu_type == 1 {
            return true;
        }
        if !has_size_field {
            break;
        }
        let mut size: u64 = 0;
        let mut shift = 0u32;
        let mut ok = false;
        while pos < raw.len() && shift < 56 {
            let b = raw[pos];
            pos += 1;
            size |= u64::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                ok = true;
                break;
            }
            shift += 7;
        }
        if !ok {
            break;
        }
        let Ok(step) = usize::try_from(size) else {
            break;
        };
        let Some(next) = pos.checked_add(step) else {
            break;
        };
        if next > raw.len() {
            break;
        }
        pos = next;
    }
    false
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn extract_av1_seq_header_obu(raw: &[u8]) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    while pos < raw.len() {
        let start = pos;
        let header = raw[pos];
        let obu_type = (header >> 3) & 0x0f;
        let has_extension = (header & 0x04) != 0;
        let has_size_field = (header & 0x02) != 0;
        pos += 1;
        if has_extension {
            if pos >= raw.len() {
                break;
            }
            pos += 1;
        }
        if !has_size_field {
            break;
        }
        let mut size: u64 = 0;
        let mut shift = 0u32;
        let mut ok = false;
        while pos < raw.len() && shift < 56 {
            let b = raw[pos];
            pos += 1;
            size |= u64::from(b & 0x7f) << shift;
            if (b & 0x80) == 0 {
                ok = true;
                break;
            }
            shift += 7;
        }
        if !ok {
            break;
        }
        let Ok(step) = usize::try_from(size) else {
            break;
        };
        let Some(next) = pos.checked_add(step) else {
            break;
        };
        if next > raw.len() {
            break;
        }
        if obu_type == 1 && step > 0 {
            return Some(raw[start..next].to_vec());
        }
        pos = next;
    }
    None
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn normalize_mf_av1_with_clean_point(
    raw: &[u8],
    cached_seq_header: &mut Vec<u8>,
    clean_pt: bool,
) -> Option<(Vec<u8>, bool)> {
    if raw.is_empty() {
        return None;
    }
    let has_seq = av1_has_seq_header_obu(raw);
    if has_seq
        && let Some(extracted) = extract_av1_seq_header_obu(raw)
        && !extracted.is_empty()
    {
        *cached_seq_header = extracted;
    }
    let is_kf = clean_pt || has_seq;
    if is_kf && !has_seq && !cached_seq_header.is_empty() {
        let mut out = Vec::with_capacity(cached_seq_header.len() + raw.len());
        out.extend_from_slice(cached_seq_header);
        out.extend_from_slice(raw);
        return Some((out, true));
    }
    Some((raw.to_vec(), is_kf))
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_known_microsoft_sw_encoder_name(mft_name: &str) -> bool {
    let lower = mft_name.trim().to_ascii_lowercase();
    lower.starts_with("microsoft h264")
        || lower.starts_with("microsoft h265")
        || lower.starts_with("microsoft hevc")
        || lower.contains("vp9videoextension")
        || lower.contains("av1videoextension")
        || lower.contains("h265videoextension")
        || lower.contains("hevcvideoextension")
        || lower.starts_with("wmvideo")
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn vp9_frame_is_keyframe(raw: &[u8]) -> bool {
    if raw.is_empty() {
        return false;
    }
    let b = raw[0];
    if (b >> 6) != 0b10 {
        return false;
    }
    let profile_low = (b >> 5) & 1;
    let profile_high = (b >> 4) & 1;
    let profile = (profile_high << 1) | profile_low;
    if profile == 3 {
        let show_existing = (b >> 2) & 1;
        show_existing == 0 && ((b >> 1) & 1) == 0
    } else {
        let show_existing = (b >> 3) & 1;
        show_existing == 0 && ((b >> 2) & 1) == 0
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
mod macos_vt {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::Mutex;

    type OSStatus = i32;
    type CFTypeRef = *const c_void;
    type CFAllocatorRef = *const c_void;
    type CFStringRef = *const c_void;
    type CFBooleanRef = *const c_void;
    type CFNumberRef = *const c_void;
    type CFDictionaryRef = *const c_void;
    type CFArrayRef = *const c_void;
    type CVPixelBufferRef = *mut c_void;
    type CVImageBufferRef = *mut c_void;
    type VTCompressionSessionRef = *mut c_void;
    type VTSessionRef = *mut c_void;
    type CMSampleBufferRef = *mut c_void;
    type CMFormatDescriptionRef = *const c_void;
    type CMBlockBufferRef = *mut c_void;

    const K_CM_VIDEO_CODEC_TYPE_H264: u32 = 0x6176_6331; // 'avc1'
    const K_CM_VIDEO_CODEC_TYPE_HEVC: u32 = 0x6876_6331; // 'hvc1'
    const K_CV_PIXEL_FORMAT_TYPE_32BGRA: u32 = 0x4247_5241; // 'BGRA'
    const K_CV_PIXEL_FORMAT_TYPE_420_YP_CB_CR8_BI_PLANAR_VIDEO_RANGE: u32 = 0x3432_3076; // '420v'
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;
    const K_CF_NUMBER_FLOAT32_TYPE: isize = 5;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CMTime {
        value: i64,
        timescale: i32,
        flags: u32,
        epoch: i64,
    }

    type VTCompressionOutputCallback = extern "C" fn(
        output_callback_ref_con: *mut c_void,
        source_frame_ref_con: *mut c_void,
        status: OSStatus,
        info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    );

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFBooleanTrue: CFBooleanRef;
        static kCFBooleanFalse: CFBooleanRef;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        static kCFTypeArrayCallBacks: c_void;

        fn CFRelease(cf: CFTypeRef);
        fn CFArrayCreate(
            allocator: CFAllocatorRef,
            values: *const *const c_void,
            num_values: isize,
            callbacks: *const c_void,
        ) -> CFArrayRef;
        fn CFNumberCreate(
            allocator: CFAllocatorRef,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> CFNumberRef;
        fn CFDictionaryCreate(
            allocator: CFAllocatorRef,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const c_void,
            value_callbacks: *const c_void,
        ) -> CFDictionaryRef;
        fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
        fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> *const c_void;
        fn CFDictionaryContainsKey(the_dict: CFDictionaryRef, key: *const c_void) -> u8;
        fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;
        fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;
    }

    #[cfg(target_os = "macos")]
    #[link(name = "IOSurface", kind = "framework")]
    unsafe extern "C" {
        fn IOSurfaceLookup(csid: u32) -> *mut c_void;
        fn IOSurfaceGetWidth(surface: *const c_void) -> usize;
        fn IOSurfaceGetHeight(surface: *const c_void) -> usize;
    }

    #[link(name = "CoreVideo", kind = "framework")]
    unsafe extern "C" {
        fn CVPixelBufferCreate(
            allocator: CFAllocatorRef,
            width: usize,
            height: usize,
            pixel_format_type: u32,
            pixel_buffer_attributes: CFDictionaryRef,
            pixel_buffer_out: *mut CVPixelBufferRef,
        ) -> OSStatus;
        #[cfg(target_os = "macos")]
        fn CVPixelBufferCreateWithIOSurface(
            allocator: CFAllocatorRef,
            surface: *mut c_void,
            pixel_buffer_attributes: CFDictionaryRef,
            pixel_buffer_out: *mut CVPixelBufferRef,
        ) -> OSStatus;
        fn CVPixelBufferRelease(texture: CVPixelBufferRef);
        fn CVPixelBufferLockBaseAddress(pixel_buffer: CVPixelBufferRef, lock_flags: u64)
        -> OSStatus;
        fn CVPixelBufferUnlockBaseAddress(
            pixel_buffer: CVPixelBufferRef,
            unlock_flags: u64,
        ) -> OSStatus;
        fn CVPixelBufferGetBaseAddress(pixel_buffer: CVPixelBufferRef) -> *mut u8;
        fn CVPixelBufferGetBytesPerRow(pixel_buffer: CVPixelBufferRef) -> usize;
        fn CVPixelBufferGetBaseAddressOfPlane(
            pixel_buffer: CVPixelBufferRef,
            plane_index: usize,
        ) -> *mut u8;
        fn CVPixelBufferGetBytesPerRowOfPlane(
            pixel_buffer: CVPixelBufferRef,
            plane_index: usize,
        ) -> usize;
    }

    #[link(name = "CoreMedia", kind = "framework")]
    unsafe extern "C" {
        static kCMTimeInvalid: CMTime;
        static kCMSampleAttachmentKey_NotSync: CFStringRef;
        static kCMFormatDescriptionColorPrimaries_ITU_R_709_2: CFStringRef;
        static kCMFormatDescriptionTransferFunction_sRGB: CFStringRef;
        static kCMFormatDescriptionTransferFunction_ITU_R_709_2: CFStringRef;
        static kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2: CFStringRef;

        fn CMSampleBufferGetFormatDescription(sbuf: CMSampleBufferRef) -> CMFormatDescriptionRef;
        fn CMSampleBufferGetSampleAttachmentsArray(
            sbuf: CMSampleBufferRef,
            create_if_necessary: u8,
        ) -> CFArrayRef;
        fn CMSampleBufferGetDataBuffer(sbuf: CMSampleBufferRef) -> CMBlockBufferRef;
        fn CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            video_desc: CMFormatDescriptionRef,
            parameter_set_index: usize,
            parameter_set_pointer_out: *mut *const u8,
            parameter_set_size_out: *mut usize,
            parameter_set_count_out: *mut usize,
            nal_unit_header_length_out: *mut i32,
        ) -> OSStatus;
        fn CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
            video_desc: CMFormatDescriptionRef,
            parameter_set_index: usize,
            parameter_set_pointer_out: *mut *const u8,
            parameter_set_size_out: *mut usize,
            parameter_set_count_out: *mut usize,
            nal_unit_header_length_out: *mut i32,
        ) -> OSStatus;
        fn CMBlockBufferGetDataPointer(
            the_buffer: CMBlockBufferRef,
            offset: usize,
            length_at_offset_out: *mut usize,
            total_length_out: *mut usize,
            data_pointer_out: *mut *mut u8,
        ) -> OSStatus;
        fn CMBlockBufferCopyDataBytes(
            the_source_buffer: CMBlockBufferRef,
            offset_to_data: usize,
            data_length: usize,
            destination: *mut u8,
        ) -> OSStatus;
    }

    #[link(name = "VideoToolbox", kind = "framework")]
    unsafe extern "C" {
        static kVTCompressionPropertyKey_RealTime: CFStringRef;
        static kVTCompressionPropertyKey_AllowFrameReordering: CFStringRef;
        static kVTCompressionPropertyKey_AllowOpenGOP: CFStringRef;
        static kVTCompressionPropertyKey_MaxFrameDelayCount: CFStringRef;
        static kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality: CFStringRef;
        static kVTCompressionPropertyKey_ProfileLevel: CFStringRef;
        static kVTCompressionPropertyKey_ColorPrimaries: CFStringRef;
        static kVTCompressionPropertyKey_TransferFunction: CFStringRef;
        static kVTCompressionPropertyKey_YCbCrMatrix: CFStringRef;
        static kVTCompressionPropertyKey_AverageBitRate: CFStringRef;
        static kVTCompressionPropertyKey_DataRateLimits: CFStringRef;
        static kVTCompressionPropertyKey_MaxKeyFrameInterval: CFStringRef;
        static kVTCompressionPropertyKey_ExpectedFrameRate: CFStringRef;
        static kVTProfileLevel_H264_High_AutoLevel: CFStringRef;
        static kVTProfileLevel_H264_Main_AutoLevel: CFStringRef;
        static kVTProfileLevel_H264_Baseline_AutoLevel: CFStringRef;
        static kVTEncodeFrameOptionKey_ForceKeyFrame: CFStringRef;

        fn VTCompressionSessionCreate(
            allocator: CFAllocatorRef,
            width: i32,
            height: i32,
            codec_type: u32,
            encoder_specification: CFDictionaryRef,
            source_image_buffer_attributes: CFDictionaryRef,
            compressed_data_allocator: CFAllocatorRef,
            output_callback: Option<VTCompressionOutputCallback>,
            output_callback_ref_con: *mut c_void,
            compression_session_out: *mut VTCompressionSessionRef,
        ) -> OSStatus;
        fn VTSessionSetProperty(
            session: VTSessionRef,
            property_key: CFStringRef,
            property_value: CFTypeRef,
        ) -> OSStatus;
        fn VTCompressionSessionPrepareToEncodeFrames(session: VTCompressionSessionRef) -> OSStatus;
        fn VTCompressionSessionEncodeFrame(
            session: VTCompressionSessionRef,
            image_buffer: CVImageBufferRef,
            presentation_time_stamp: CMTime,
            duration: CMTime,
            frame_properties: CFDictionaryRef,
            source_frame_refcon: *mut c_void,
            info_flags_out: *mut u32,
        ) -> OSStatus;
        fn VTCompressionSessionCompleteFrames(
            session: VTCompressionSessionRef,
            complete_until_presentation_time_stamp: CMTime,
        ) -> OSStatus;
        fn VTCompressionSessionInvalidate(session: VTCompressionSessionRef);
    }

    struct CallbackSlot {
        is_hevc: bool,
        #[allow(clippy::type_complexity)]
        output: Mutex<Option<Result<(Vec<u8>, bool), String>>>,
    }

    extern "C" fn vt_output_callback(
        output_callback_ref_con: *mut c_void,
        _source_frame_ref_con: *mut c_void,
        status: OSStatus,
        _info_flags: u32,
        sample_buffer: CMSampleBufferRef,
    ) {
        if output_callback_ref_con.is_null() {
            return;
        }
        let slot = unsafe { &*(output_callback_ref_con as *const CallbackSlot) };
        let res = if status != 0 {
            Err(format!("VideoToolbox encode callback status {status}"))
        } else if sample_buffer.is_null() {
            Err("VideoToolbox returned null CMSampleBuffer".into())
        } else {
            unsafe { extract_annex_b_from_sample_buffer(sample_buffer, slot.is_hevc) }
        };
        if let Ok(mut guard) = slot.output.lock() {
            *guard = Some(res);
        }
    }

    unsafe fn extract_annex_b_from_sample_buffer(
        sbuf: CMSampleBufferRef,
        is_hevc: bool,
    ) -> Result<(Vec<u8>, bool), String> {
        let mut is_keyframe = true;
        let attachments = unsafe { CMSampleBufferGetSampleAttachmentsArray(sbuf, 0) };
        if !attachments.is_null() && unsafe { CFArrayGetCount(attachments) } > 0 {
            let dict = unsafe { CFArrayGetValueAtIndex(attachments, 0) } as CFDictionaryRef;
            if !dict.is_null()
                && unsafe { CFDictionaryContainsKey(dict, kCMSampleAttachmentKey_NotSync) } != 0
            {
                let not_sync =
                    unsafe { CFDictionaryGetValue(dict, kCMSampleAttachmentKey_NotSync) }
                        as CFBooleanRef;
                if !not_sync.is_null() && unsafe { CFBooleanGetValue(not_sync) } != 0 {
                    is_keyframe = false;
                }
            }
        }

        let mut annex_b = Vec::with_capacity(8192);
        let mut nalu_len_bytes: usize = 4;

        let fmt_desc = unsafe { CMSampleBufferGetFormatDescription(sbuf) };
        if !fmt_desc.is_null() {
            let mut param_count: usize = 0;
            let mut nal_hdr_len: i32 = 4;
            let st = unsafe {
                if is_hevc {
                    CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                        fmt_desc,
                        0,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        &mut param_count,
                        &mut nal_hdr_len,
                    )
                } else {
                    CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                        fmt_desc,
                        0,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        &mut param_count,
                        &mut nal_hdr_len,
                    )
                }
            };
            if st == 0 && (1..=4).contains(&nal_hdr_len) {
                nalu_len_bytes = nal_hdr_len as usize;
            }
            if is_keyframe && st == 0 {
                for idx in 0..param_count {
                    let mut p_ptr: *const u8 = ptr::null();
                    let mut p_len: usize = 0;
                    let ps_st = unsafe {
                        if is_hevc {
                            CMVideoFormatDescriptionGetHEVCParameterSetAtIndex(
                                fmt_desc,
                                idx,
                                &mut p_ptr,
                                &mut p_len,
                                ptr::null_mut(),
                                ptr::null_mut(),
                            )
                        } else {
                            CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
                                fmt_desc,
                                idx,
                                &mut p_ptr,
                                &mut p_len,
                                ptr::null_mut(),
                                ptr::null_mut(),
                            )
                        }
                    };
                    if ps_st == 0 && !p_ptr.is_null() && p_len > 0 {
                        annex_b.extend_from_slice(&[0, 0, 0, 1]);
                        let slice = unsafe { std::slice::from_raw_parts(p_ptr, p_len) };
                        annex_b.extend_from_slice(slice);
                    }
                }
            }
        }

        let block_buf = unsafe { CMSampleBufferGetDataBuffer(sbuf) };
        if block_buf.is_null() {
            return Err("CMSampleBuffer has no data buffer".into());
        }

        let mut len_at_offset: usize = 0;
        let mut total_len: usize = 0;
        let mut data_ptr: *mut u8 = ptr::null_mut();
        let st = unsafe {
            CMBlockBufferGetDataPointer(
                block_buf,
                0,
                &mut len_at_offset,
                &mut total_len,
                &mut data_ptr,
            )
        };
        if st != 0 || total_len == 0 {
            return Err(format!("CMBlockBufferGetDataPointer failed: {st}"));
        }

        let owned_copy: Vec<u8>;
        let avcc_bytes: &[u8] = if len_at_offset >= total_len && !data_ptr.is_null() {
            unsafe { std::slice::from_raw_parts(data_ptr, total_len) }
        } else {
            let mut tmp = vec![0u8; total_len];
            let cp = unsafe { CMBlockBufferCopyDataBytes(block_buf, 0, total_len, tmp.as_mut_ptr()) };
            if cp != 0 {
                return Err(format!("CMBlockBufferCopyDataBytes failed: {cp}"));
            }
            owned_copy = tmp;
            &owned_copy
        };

        let mut offset = 0usize;
        while offset + nalu_len_bytes <= avcc_bytes.len() {
            let mut nalu_len = 0usize;
            for &b in &avcc_bytes[offset..offset + nalu_len_bytes] {
                nalu_len = (nalu_len << 8) | (b as usize);
            }
            offset += nalu_len_bytes;
            if nalu_len == 0 || offset + nalu_len > avcc_bytes.len() {
                break;
            }
            annex_b.extend_from_slice(&[0, 0, 0, 1]);
            annex_b.extend_from_slice(&avcc_bytes[offset..offset + nalu_len]);
            offset += nalu_len;
        }

        if annex_b.is_empty() {
            return Err("empty H.264 Annex-B output".into());
        }
        Ok((annex_b, is_keyframe))
    }

    fn lookup_vt_property_key(sym: &std::ffi::CStr) -> CFStringRef {
        unsafe {
            let addr = libc::dlsym(libc::RTLD_DEFAULT, sym.as_ptr());
            if addr.is_null() {
                ptr::null()
            } else {
                *(addr as *const CFStringRef)
            }
        }
    }

    fn vt_quality_prop_keys() -> (CFStringRef, CFStringRef, CFStringRef) {
        static KEYS: std::sync::OnceLock<(usize, usize, usize)> = std::sync::OnceLock::new();
        let &(q, min_qp, max_qp) = KEYS.get_or_init(|| {
            (
                lookup_vt_property_key(c"kVTCompressionPropertyKey_Quality") as usize,
                lookup_vt_property_key(c"kVTCompressionPropertyKey_MinAllowedFrameQP") as usize,
                lookup_vt_property_key(c"kVTCompressionPropertyKey_MaxAllowedFrameQP") as usize,
            )
        });
        (q as CFStringRef, min_qp as CFStringRef, max_qp as CFStringRef)
    }

    pub struct VideoToolboxH264Encoder {
        session: VTCompressionSessionRef,
        pixel_buf: CVPixelBufferRef,
        nv12_pixel_buf: CVPixelBufferRef,
        slot: Box<CallbackSlot>,
        is_hevc: bool,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        compression_effort: super::VideoCompressionEffort,
        qp_bounds: Option<(u8, u8)>,
        quality_applied: bool,
        strict_cap_active: bool,
        above_high_bps_since: Option<std::time::Instant>,
        frame_index: i64,
        next_pts_us: i64,
        last_encode_at: Option<std::time::Instant>,
    }

    // SAFETY: `VideoToolboxH264Encoder` owns its `VTCompressionSessionRef` and `CVPixelBufferRef`
    // exclusively and is only accessed behind `&mut self` (never concurrently from two threads).
    unsafe impl Send for VideoToolboxH264Encoder {}

    impl Drop for VideoToolboxH264Encoder {
        fn drop(&mut self) {
            unsafe {
                if !self.session.is_null() {
                    let _ = VTCompressionSessionCompleteFrames(self.session, kCMTimeInvalid);
                    VTCompressionSessionInvalidate(self.session);
                    CFRelease(self.session as CFTypeRef);
                    self.session = ptr::null_mut();
                }
                if !self.pixel_buf.is_null() {
                    CVPixelBufferRelease(self.pixel_buf);
                    self.pixel_buf = ptr::null_mut();
                }
                if !self.nv12_pixel_buf.is_null() {
                    CVPixelBufferRelease(self.nv12_pixel_buf);
                    self.nv12_pixel_buf = ptr::null_mut();
                }
            }
        }
    }

    #[cfg(target_os = "macos")]
    struct CfRefGuard(*const c_void);
    #[cfg(target_os = "macos")]
    impl Drop for CfRefGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    #[cfg(target_os = "macos")]
    struct CvPixelBufGuard(CVPixelBufferRef);
    #[cfg(target_os = "macos")]
    impl Drop for CvPixelBufGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CVPixelBufferRelease(self.0) };
            }
        }
    }

    impl VideoToolboxH264Encoder {
        pub const fn supports_hevc() -> bool {
            true
        }

        pub fn probe_supported_wire_codecs() -> Vec<kuku_proto::VideoFrameCodec> {
            vec![
                kuku_proto::VideoFrameCodec::HevcAnnexB,
                kuku_proto::VideoFrameCodec::H264AnnexB,
            ]
        }

        pub fn new_with_wire_codec_and_qp(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            Self::new_with_wire_codec_qp_and_effort(
                width,
                height,
                fps,
                bitrate_bps,
                target_codec,
                explicit_qp,
                super::VideoCompressionEffort::HighCompression,
            )
        }

        pub(crate) fn new_with_wire_codec_qp_and_effort(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u8, u8)>,
            effort: super::VideoCompressionEffort,
        ) -> Result<Self, String> {
            let prefer_hevc = matches!(target_codec, kuku_proto::VideoFrameCodec::HevcAnnexB);
            let mut enc = Self::new_with_codec_qp_and_tag(
                width,
                height,
                fps,
                bitrate_bps,
                prefer_hevc,
                explicit_qp,
                "single",
            )?;
            let _ = enc.set_compression_effort(effort);
            Ok(enc)
        }

        pub(crate) fn set_compression_effort(
            &mut self,
            effort: super::VideoCompressionEffort,
        ) -> bool {
            if self.compression_effort == effort {
                return true;
            }
            self.compression_effort = effort;
            unsafe {
                let prioritize_speed = match effort {
                    super::VideoCompressionEffort::AbundantNetwork => kCFBooleanTrue,
                    super::VideoCompressionEffort::HighCompression => kCFBooleanFalse,
                };
                let _ = VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
                    prioritize_speed,
                );
            }
            true
        }

        pub fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
            if self.is_hevc() {
                kuku_proto::VideoFrameCodec::HevcAnnexB
            } else {
                kuku_proto::VideoFrameCodec::H264AnnexB
            }
        }

        pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
            Self::new_with_codec(width, height, fps, bitrate_bps, false)
        }

        pub fn new_with_codec(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, prefer_hevc, None)
        }

        pub fn new_with_codec_and_qp(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
            explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            Self::new_with_codec_qp_and_tag(
                width,
                height,
                fps,
                bitrate_bps,
                prefer_hevc,
                explicit_qp,
                "single",
            )
        }

        pub(crate) fn new_with_codec_qp_and_tag(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
            explicit_qp: Option<(u8, u8)>,
            _stream_tag: &'static str,
        ) -> Result<Self, String> {
            let even_w = (width & !1).max(16);
            let even_h = (height & !1).max(16);
            let fps_clamped = fps.clamp(1, 144);
            let bps_clamped = bitrate_bps.clamp(100_000, 100_000_000);

            let mut slot = Box::new(CallbackSlot {
                is_hevc: prefer_hevc,
                output: Mutex::new(None),
            });
            let slot_ptr: *mut c_void = (&mut *slot as *mut CallbackSlot).cast();

            let mut session: VTCompressionSessionRef = ptr::null_mut();
            let mut active_hevc = prefer_hevc;
            let mut status = if prefer_hevc {
                unsafe {
                    VTCompressionSessionCreate(
                        ptr::null(),
                        even_w as i32,
                        even_h as i32,
                        K_CM_VIDEO_CODEC_TYPE_HEVC,
                        ptr::null(),
                        ptr::null(),
                        ptr::null(),
                        Some(vt_output_callback),
                        slot_ptr,
                        &mut session,
                    )
                }
            } else {
                -1
            };
            if status != 0 || session.is_null() {
                active_hevc = false;
                slot.is_hevc = false;
                session = ptr::null_mut();
                status = unsafe {
                    VTCompressionSessionCreate(
                        ptr::null(),
                        even_w as i32,
                        even_h as i32,
                        K_CM_VIDEO_CODEC_TYPE_H264,
                        ptr::null(),
                        ptr::null(),
                        ptr::null(),
                        Some(vt_output_callback),
                        slot_ptr,
                        &mut session,
                    )
                };
            }
            if status != 0 || session.is_null() {
                return Err(format!(
                    "VTCompressionSessionCreate({even_w}x{even_h}) failed: {status}"
                ));
            }

            let mut pixel_buf: CVPixelBufferRef = ptr::null_mut();
            let pb_status = unsafe {
                CVPixelBufferCreate(
                    ptr::null(),
                    even_w as usize,
                    even_h as usize,
                    K_CV_PIXEL_FORMAT_TYPE_32BGRA,
                    ptr::null(),
                    &mut pixel_buf,
                )
            };
            if pb_status != 0 || pixel_buf.is_null() {
                unsafe {
                    VTCompressionSessionInvalidate(session);
                    CFRelease(session as CFTypeRef);
                }
                return Err(format!("CVPixelBufferCreate failed: {pb_status}"));
            }

            let mut enc = Self {
                session,
                pixel_buf,
                nv12_pixel_buf: ptr::null_mut(),
                slot,
                is_hevc: active_hevc,
                width: even_w,
                height: even_h,
                fps: fps_clamped,
                bitrate_bps: bps_clamped,
                compression_effort: super::VideoCompressionEffort::HighCompression,
                qp_bounds: None,
                quality_applied: false,
                strict_cap_active: bps_clamped <= 25_000_000,
                above_high_bps_since: None,
                frame_index: 0,
                next_pts_us: 0,
                last_encode_at: None,
            };
            enc.configure_properties()?;
            if let Some((qmin, qmax)) = explicit_qp {
                enc.set_quality_bounds(qmin, qmax);
            }
            Ok(enc)
        }

        pub fn is_hevc(&self) -> bool {
            self.is_hevc
        }

        pub fn is_hardware_accelerated(&self) -> bool {
            true
        }

        fn configure_properties(&mut self) -> Result<(), String> {
            unsafe {
                let _ = VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_RealTime,
                    kCFBooleanTrue,
                );
                let _ = VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_AllowFrameReordering,
                    kCFBooleanFalse,
                );
                let _ = VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_AllowOpenGOP,
                    kCFBooleanFalse,
                );
                let _ = VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_PrioritizeEncodingSpeedOverQuality,
                    match self.compression_effort {
                        super::VideoCompressionEffort::AbundantNetwork => kCFBooleanTrue,
                        super::VideoCompressionEffort::HighCompression => kCFBooleanFalse,
                    },
                );
                // Tag explicit ITU-R BT.709 color space so Windows D3D11VA & Android MediaCodec
                // never misinterpret macOS Display P3 / unspecified YCbCr matrices on UI text!
                let _ = VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_ColorPrimaries,
                    kCMFormatDescriptionColorPrimaries_ITU_R_709_2,
                );
                if VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_TransferFunction,
                    kCMFormatDescriptionTransferFunction_sRGB,
                ) != 0
                {
                    let _ = VTSessionSetProperty(
                        self.session as VTSessionRef,
                        kVTCompressionPropertyKey_TransferFunction,
                        kCMFormatDescriptionTransferFunction_ITU_R_709_2,
                    );
                }
                let _ = VTSessionSetProperty(
                    self.session as VTSessionRef,
                    kVTCompressionPropertyKey_YCbCrMatrix,
                    kCMFormatDescriptionYCbCrMatrix_ITU_R_709_2,
                );
                self.set_cf_int32(kVTCompressionPropertyKey_MaxFrameDelayCount, 0);
                if !self.is_hevc {
                    // Use H.264 High AutoLevel (CABAC + 8x8 DCT transform for ~30% sharper UI text)
                    // with strict `AllowFrameReordering = false` & `MaxFrameDelayCount = 0`
                    // (0 B-frames, 0 reorder latency), falling back to Main -> ConstrainedBaseline -> Baseline.
                    if VTSessionSetProperty(
                        self.session as VTSessionRef,
                        kVTCompressionPropertyKey_ProfileLevel,
                        kVTProfileLevel_H264_High_AutoLevel,
                    ) != 0
                        && VTSessionSetProperty(
                            self.session as VTSessionRef,
                            kVTCompressionPropertyKey_ProfileLevel,
                            kVTProfileLevel_H264_Main_AutoLevel,
                        ) != 0
                    {
                        // VideoToolbox added `kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel` in
                        // iOS 15.0 / macOS 12; resolve dynamically via `dlsym` so iOS 14.x does not abort
                        // during `dyld` launch binding.
                        let constrained_sym = libc::dlsym(
                            libc::RTLD_DEFAULT,
                            c"kVTProfileLevel_H264_ConstrainedBaseline_AutoLevel".as_ptr(),
                        );
                        let constrained_level = if constrained_sym.is_null() {
                            ptr::null()
                        } else {
                            *(constrained_sym as *const CFStringRef)
                        };
                        let constrained_ok = !constrained_level.is_null()
                            && VTSessionSetProperty(
                                self.session as VTSessionRef,
                                kVTCompressionPropertyKey_ProfileLevel,
                                constrained_level,
                            ) == 0;
                        if !constrained_ok {
                            let _ = VTSessionSetProperty(
                                self.session as VTSessionRef,
                                kVTCompressionPropertyKey_ProfileLevel,
                                kVTProfileLevel_H264_Baseline_AutoLevel,
                            );
                        }
                    }
                }
                self.set_cf_int32(kVTCompressionPropertyKey_ExpectedFrameRate, self.fps as i32);
                // Ultra-long closed GOP (7,200 frames): eliminates periodic IDR bitrate spikes
                // because lost/late packets trigger an instant on-demand PLI keyframe in < 1 RTT!
                self.set_cf_int32(kVTCompressionPropertyKey_MaxKeyFrameInterval, 7_200);
                self.set_cf_int32(
                    kVTCompressionPropertyKey_AverageBitRate,
                    self.bitrate_bps as i32,
                );
                self.set_data_rate_limits(self.bitrate_bps);
                let prep = VTCompressionSessionPrepareToEncodeFrames(self.session);
                if prep != 0 {
                    return Err(format!("VTCompressionSessionPrepareToEncodeFrames failed: {prep}"));
                }
            }
            Ok(())
        }

        unsafe fn set_data_rate_limits(&self, bitrate_bps: u32) {
            // Tighten peak burst allowance to `1.08x / 0.5s` under strict user cap / `<= 25 Mbps`
            // (`fb_c7e4e6ef`) and `1.15x / 0.5s` default so keyframes/motion never blow past caps.
            let strict_cap = bitrate_bps <= 25_000_000
                || self.qp_bounds.is_some_and(|(_, qmax)| qmax >= 40);
            let ultra_narrow = bitrate_bps <= 3_500_000;
            let period_secs: f64 = if !strict_cap || ultra_narrow { 0.5 } else { 1.0 };
            let burst_mult: f64 = if ultra_narrow {
                1.08
            } else if strict_cap {
                1.18
            } else {
                1.15
            };
            let bytes_per_sec = (((f64::from(bitrate_bps) / 8.0) * burst_mult * period_secs)
                .round() as i32)
                .max(96 * 1024);
            let n_bytes = unsafe {
                CFNumberCreate(
                    ptr::null(),
                    K_CF_NUMBER_SINT32_TYPE,
                    (&bytes_per_sec as *const i32).cast(),
                )
            };
            let n_secs = unsafe {
                CFNumberCreate(
                    ptr::null(),
                    K_CF_NUMBER_FLOAT64_TYPE,
                    (&period_secs as *const f64).cast(),
                )
            };
            if !n_bytes.is_null() && !n_secs.is_null() {
                let vals = [n_bytes, n_secs];
                let arr = unsafe { CFArrayCreate(ptr::null(), vals.as_ptr(), 2, &kCFTypeArrayCallBacks) };
                if !arr.is_null() {
                    let _ = unsafe {
                        VTSessionSetProperty(
                            self.session as VTSessionRef,
                            kVTCompressionPropertyKey_DataRateLimits,
                            arr,
                        )
                    };
                    unsafe { CFRelease(arr) };
                }
            }
            if !n_bytes.is_null() {
                unsafe { CFRelease(n_bytes) };
            }
            if !n_secs.is_null() {
                unsafe { CFRelease(n_secs) };
            }
        }

        unsafe fn set_cf_int32(&self, key: CFStringRef, value: i32) {
            if key.is_null() {
                return;
            }
            let num = unsafe {
                CFNumberCreate(
                    ptr::null(),
                    K_CF_NUMBER_SINT32_TYPE,
                    (&value as *const i32).cast(),
                )
            };
            if !num.is_null() {
                let _ = unsafe { VTSessionSetProperty(self.session as VTSessionRef, key, num) };
                unsafe { CFRelease(num) };
            }
        }

        unsafe fn set_cf_float32(&self, key: CFStringRef, value: f32) {
            if key.is_null() {
                return;
            }
            let num = unsafe {
                CFNumberCreate(
                    ptr::null(),
                    K_CF_NUMBER_FLOAT32_TYPE,
                    (&value as *const f32).cast(),
                )
            };
            if !num.is_null() {
                let _ = unsafe { VTSessionSetProperty(self.session as VTSessionRef, key, num) };
                unsafe { CFRelease(num) };
            }
        }

        pub fn dimensions(&self) -> (u32, u32) {
            (self.width, self.height)
        }

        pub fn bitrate_bps(&self) -> u32 {
            self.bitrate_bps
        }

        /// Hysteresis deadband preventing VT session destroy/recreate churn near 25 Mbps:
        /// enter strict cap at `<= 23.5 Mbps` (or `qp_max >= 40`), exit only after `>= 30 Mbps`
        /// sustained for `>= 5 s`.
        fn update_strict_cap_hysteresis(&mut self, bitrate_bps: u32, force_strict_qp: bool) -> bool {
            if force_strict_qp || bitrate_bps <= 23_500_000 {
                self.strict_cap_active = true;
                self.above_high_bps_since = None;
            } else if bitrate_bps >= 30_000_000 {
                if self.strict_cap_active {
                    match self.above_high_bps_since {
                        Some(since) if since.elapsed() >= std::time::Duration::from_secs(5) => {
                            self.strict_cap_active = false;
                            self.above_high_bps_since = None;
                        }
                        Some(_) => {}
                        None => self.above_high_bps_since = Some(std::time::Instant::now()),
                    }
                }
            } else {
                self.above_high_bps_since = None;
            }
            self.strict_cap_active
        }

        pub fn set_bitrate(&mut self, bitrate_bps: u32) {
            let clamped = bitrate_bps.clamp(100_000, 100_000_000);
            let strict_cap = self.update_strict_cap_hysteresis(
                clamped,
                self.qp_bounds.is_some_and(|(_, q)| q >= 40),
            );
            let crossing_strict = self.quality_applied && strict_cap;
            if clamped.abs_diff(self.bitrate_bps) < 35_000 && !crossing_strict {
                return;
            }
            if crossing_strict {
                let next_qp = self
                    .qp_bounds
                    .map(|(qmin, qmax)| (qmin, qmax.max(44)));
                if let Ok(fresh) = Self::new_with_codec_and_qp(
                    self.width,
                    self.height,
                    self.fps,
                    clamped,
                    self.is_hevc,
                    next_qp,
                ) {
                    *self = fresh;
                    return;
                }
            }
            self.bitrate_bps = clamped;
            unsafe {
                self.set_cf_int32(kVTCompressionPropertyKey_AverageBitRate, clamped as i32);
                self.set_data_rate_limits(clamped);
            }
        }

        pub fn set_fps(&mut self, fps: u32) {
            let clamped = fps.clamp(1, 144);
            if clamped == self.fps {
                return;
            }
            self.fps = clamped;
            unsafe {
                self.set_cf_int32(kVTCompressionPropertyKey_ExpectedFrameRate, clamped as i32);
            }
        }

        pub fn set_quality_bounds(&mut self, qp_min: u8, qp_max: u8) {
            let prev_strict = self.strict_cap_active;
            let strict_cap = self.update_strict_cap_hysteresis(self.bitrate_bps, qp_max >= 40);
            let qmin = qp_min.clamp(10, 40);
            let eff_qp_max = if strict_cap { qp_max.max(44) } else { qp_max };
            let qmax = eff_qp_max.clamp(qmin.saturating_add(4), 48);
            if self.qp_bounds == Some((qmin, qmax)) && !(self.quality_applied && strict_cap) {
                return;
            }
            if self.quality_applied && strict_cap {
                // Apple Silicon VT keeps `kVTCompressionPropertyKey_Quality` sticky once written;
                // recreate the session without `Quality` when crossing into strict bitrate cap (`fb_c7e4e6ef`).
                if let Ok(fresh) = Self::new_with_codec_and_qp(
                    self.width,
                    self.height,
                    self.fps,
                    self.bitrate_bps,
                    self.is_hevc,
                    Some((qmin, qmax)),
                ) {
                    *self = fresh;
                }
                return;
            }
            let first_qp = self.qp_bounds.is_none();
            self.qp_bounds = Some((qmin, qmax));
            let t = ((44.0 - f32::from(qmax)) / 22.0).clamp(0.0, 1.0);
            let quality = (0.65 + 0.31 * t).clamp(0.65, 0.96);
            let (k_qual, k_min_qp, k_max_qp) = vt_quality_prop_keys();
            unsafe {
                // Omit `kVTCompressionPropertyKey_Quality` under strict cap / `<= 25 Mbps` so
                // Apple Silicon VT rate control honors `AverageBitRate` & `DataRateLimits` (`fb_c7e4e6ef`).
                if !strict_cap {
                    self.quality_applied = true;
                    self.set_cf_float32(k_qual, quality);
                }
                if !k_min_qp.is_null() {
                    self.set_cf_int32(k_min_qp, i32::from(qmin));
                }
                if !k_max_qp.is_null() {
                    self.set_cf_int32(k_max_qp, i32::from(qmax));
                }
                if !first_qp || prev_strict != strict_cap {
                    self.set_data_rate_limits(self.bitrate_bps);
                }
            }
        }

        pub fn set_quality_bounds_for_step(
            &mut self,
            qp_min: u8,
            qp_max: u8,
            is_static_refinement: bool,
        ) {
            let _ = is_static_refinement;
            self.set_quality_bounds(qp_min, qp_max);
        }

        pub(crate) fn is_warming_up(&self) -> bool {
            false
        }

        fn submit_image_buffer(
            &mut self,
            image_buf: CVImageBufferRef,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            if let Ok(mut guard) = self.slot.output.lock() {
                *guard = None;
            }

            let now_enc = std::time::Instant::now();
            let nominal_us = (1_000_000i64 / i64::from(self.fps.max(1))).max(4_166);
            let dt_us = match self.last_encode_at {
                Some(prev) => (now_enc.saturating_duration_since(prev).as_micros())
                    .clamp(4_166, 125_000) as i64,
                None => nominal_us,
            };
            self.last_encode_at = Some(now_enc);
            let pts_us = self.next_pts_us;
            self.next_pts_us = self.next_pts_us.saturating_add(dt_us);
            let pts = CMTime {
                value: pts_us,
                timescale: 1_000_000,
                flags: 1, // kCMTimeFlags_Valid
                epoch: 0,
            };
            self.frame_index = self.frame_index.saturating_add(1);

            let frame_props = if force_keyframe || self.frame_index == 1 {
                unsafe {
                    let keys = [kVTEncodeFrameOptionKey_ForceKeyFrame];
                    let vals = [kCFBooleanTrue];
                    CFDictionaryCreate(
                        ptr::null(),
                        keys.as_ptr(),
                        vals.as_ptr(),
                        1,
                        &kCFTypeDictionaryKeyCallBacks,
                        &kCFTypeDictionaryValueCallBacks,
                    )
                }
            } else {
                ptr::null()
            };

            let mut info_flags: u32 = 0;
            let enc_st = unsafe {
                VTCompressionSessionEncodeFrame(
                    self.session,
                    image_buf,
                    pts,
                    kCMTimeInvalid,
                    frame_props,
                    ptr::null_mut(),
                    &mut info_flags,
                )
            };
            if !frame_props.is_null() {
                unsafe { CFRelease(frame_props as CFTypeRef) };
            }
            if enc_st != 0 {
                return Err(format!("VTCompressionSessionEncodeFrame failed: {enc_st}"));
            }

            let flush_st = unsafe { VTCompressionSessionCompleteFrames(self.session, kCMTimeInvalid) };
            if flush_st != 0 {
                return Err(format!(
                    "VTCompressionSessionCompleteFrames failed: {flush_st}"
                ));
            }

            let encoded = self
                .slot
                .output
                .lock()
                .ok()
                .and_then(|mut g| g.take())
                .ok_or_else(|| "VideoToolbox produced no output frame".to_owned())??;

            Ok((encoded.0, encoded.1, self.width, self.height))
        }

        /// True zero-copy GPU `IOSurface` (`BGRA8Unorm`) -> Apple Silicon `VideoToolbox` Media Engine
        /// hardware H.264/HEVC encode (`0` CPU pixel reads, hardware-scaled to `max_short_edge_px`).
        pub fn encode_iosurface(
            &mut self,
            surface_id: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            self.encode_iosurface_scaled(surface_id, 0, force_keyframe)
        }

        pub fn encode_iosurface_scaled(
            &mut self,
            surface_id: u32,
            max_short_edge_px: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (surface_id, max_short_edge_px, force_keyframe);
                Err("IOSurface zero-copy encode is macOS-only".into())
            }
            #[cfg(target_os = "macos")]
            {
                if surface_id == 0 {
                    return Err("IOSurface ID is 0".into());
                }
                let surf = unsafe { IOSurfaceLookup(surface_id) };
                if surf.is_null() {
                    return Err(format!("IOSurfaceLookup({surface_id}) returned null"));
                }
                let _surf_guard = CfRefGuard(surf as *const c_void);

                let sw = unsafe { IOSurfaceGetWidth(surf) } as u32;
                let sh = unsafe { IOSurfaceGetHeight(surf) } as u32;
                if sw < 16 || sh < 16 || (sw & 1) != 0 || (sh & 1) != 0 {
                    return Err(format!("IOSurface {sw}x{sh} requires even >=16 dimensions"));
                }
                let (dst_w, dst_h) = super::compute_scaled_even_dims(sw, sh, max_short_edge_px);
                if dst_w != self.width || dst_h != self.height {
                    *self = Self::new_with_codec_and_qp(
                        dst_w,
                        dst_h,
                        self.fps,
                        self.bitrate_bps,
                        self.is_hevc,
                        self.qp_bounds,
                    )?;
                }

                let mut io_pb: CVPixelBufferRef = ptr::null_mut();
                let pb_st = unsafe {
                    CVPixelBufferCreateWithIOSurface(ptr::null(), surf, ptr::null(), &mut io_pb)
                };
                if pb_st != 0 || io_pb.is_null() {
                    return Err(format!("CVPixelBufferCreateWithIOSurface failed: {pb_st}"));
                }
                let _pb_guard = CvPixelBufGuard(io_pb);

                self.submit_image_buffer(io_pb as CVImageBufferRef, force_keyframe)
            }
        }

        /// Drains any additional already-encoded access units queued from a multi-output hardware MFT tick.
        pub fn take_pending_output(&mut self) -> Option<(Vec<u8>, bool, u32, u32)> {
            None
        }

        pub(crate) fn acquire_nv12_write_slot(&mut self, _w: u32, _h: u32) -> Option<&mut [u8]> {
            None
        }

        pub(crate) fn encode_acquired_nv12(
            &mut self,
            _w: u32,
            _h: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("acquired NV12 slot encode is only available on Linux backends".into())
        }

        /// Polls non-blocking pending hardware encoder outputs without submitting a new input frame.
        #[allow(clippy::type_complexity)]
        pub fn poll_pending_outputs(
            &mut self,
        ) -> Result<Option<(Vec<u8>, bool, u32, u32)>, String> {
            Ok(self.take_pending_output())
        }

        /// Hardware-encodes a packed BT.709 Video-Range NV12 buffer (`w * h * 3 / 2`) into Annex-B
        /// H.264/HEVC bytes without an intermediate RGBA conversion.
        pub fn encode_nv12(
            &mut self,
            nv12: &[u8],
            w: u32,
            h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let wu = w as usize;
            let hu = h as usize;
            if w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0 || w > 4096 || h > 4096 {
                return Err(format!("invalid even NV12 dimensions {w}x{h}"));
            }
            let y_size = wu
                .checked_mul(hu)
                .ok_or_else(|| "NV12 luma size overflow".to_owned())?;
            let total_nv12 = y_size
                .checked_add(y_size / 2)
                .ok_or_else(|| "NV12 total size overflow".to_owned())?;
            if nv12.len() < total_nv12 {
                return Err("NV12 frame shorter than expected dimensions".into());
            }
            if w != self.width || h != self.height {
                *self = Self::new_with_codec_and_qp(
                    w,
                    h,
                    self.fps,
                    self.bitrate_bps,
                    self.is_hevc,
                    self.qp_bounds,
                )?;
            }
            if self.nv12_pixel_buf.is_null() {
                let mut pb: CVPixelBufferRef = ptr::null_mut();
                let pb_st = unsafe {
                    CVPixelBufferCreate(
                        ptr::null(),
                        wu,
                        hu,
                        K_CV_PIXEL_FORMAT_TYPE_420_YP_CB_CR8_BI_PLANAR_VIDEO_RANGE,
                        ptr::null(),
                        &mut pb,
                    )
                };
                if pb_st != 0 || pb.is_null() {
                    return Err(format!("CVPixelBufferCreate('420v') failed: {pb_st}"));
                }
                self.nv12_pixel_buf = pb;
            }

            unsafe {
                let lock_st = CVPixelBufferLockBaseAddress(self.nv12_pixel_buf, 0);
                if lock_st != 0 {
                    return Err(format!("CVPixelBufferLockBaseAddress failed: {lock_st}"));
                }
                let y_dst = CVPixelBufferGetBaseAddressOfPlane(self.nv12_pixel_buf, 0);
                let y_stride = CVPixelBufferGetBytesPerRowOfPlane(self.nv12_pixel_buf, 0);
                let uv_dst = CVPixelBufferGetBaseAddressOfPlane(self.nv12_pixel_buf, 1);
                let uv_stride = CVPixelBufferGetBytesPerRowOfPlane(self.nv12_pixel_buf, 1);
                if y_dst.is_null() || uv_dst.is_null() || y_stride < wu || uv_stride < wu {
                    let _ = CVPixelBufferUnlockBaseAddress(self.nv12_pixel_buf, 0);
                    return Err("invalid VideoToolbox NV12 plane address or stride".into());
                }
                let y_src = &nv12[..y_size];
                if y_stride == wu {
                    ptr::copy_nonoverlapping(y_src.as_ptr(), y_dst, y_size);
                } else {
                    for row in 0..hu {
                        ptr::copy_nonoverlapping(
                            y_src[row * wu..].as_ptr(),
                            y_dst.add(row * y_stride),
                            wu,
                        );
                    }
                }
                let uv_rows = hu / 2;
                let uv_src = &nv12[y_size..total_nv12];
                if uv_stride == wu {
                    ptr::copy_nonoverlapping(uv_src.as_ptr(), uv_dst, uv_rows * wu);
                } else {
                    for row in 0..uv_rows {
                        ptr::copy_nonoverlapping(
                            uv_src[row * wu..].as_ptr(),
                            uv_dst.add(row * uv_stride),
                            wu,
                        );
                    }
                }
                let _ = CVPixelBufferUnlockBaseAddress(self.nv12_pixel_buf, 0);
            }

            self.submit_image_buffer(self.nv12_pixel_buf as CVImageBufferRef, force_keyframe)
        }

        /// Hardware-encodes an RGBA8888 frame into Annex-B H.264/HEVC bytes (`(annex_b, is_keyframe)`).
        /// Automatically recreates the compression session if dimensions change.
        pub fn encode_rgba(
            &mut self,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            self.encode_rgba_scaled(rgba, src_w, src_h, 0, force_keyframe)
        }

        pub fn encode_rgba_scaled(
            &mut self,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            max_short_edge_px: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let sw = src_w as usize;
            let sh = src_h as usize;
            if sw < 2 || sh < 2 || sw > 32_768 || sh > 32_768 {
                return Err("RGBA source dimensions out of supported 2..=32768 range".into());
            }
            let src_stride = sw
                .checked_mul(4)
                .ok_or_else(|| "RGBA source stride overflow".to_owned())?;
            let needed = src_stride
                .checked_mul(sh)
                .ok_or_else(|| "RGBA source buffer size overflow".to_owned())?;
            if rgba.len() < needed {
                return Err("RGBA frame shorter than expected dimensions".into());
            }

            let (dst_w, dst_h) = super::compute_scaled_even_dims(src_w, src_h, max_short_edge_px);
            if dst_w != self.width || dst_h != self.height {
                *self = Self::new_with_codec_and_qp(
                    dst_w,
                    dst_h,
                    self.fps,
                    self.bitrate_bps,
                    self.is_hevc,
                    self.qp_bounds,
                )?;
            }

            unsafe {
                let lock_st = CVPixelBufferLockBaseAddress(self.pixel_buf, 0);
                if lock_st != 0 {
                    return Err(format!("CVPixelBufferLockBaseAddress failed: {lock_st}"));
                }
                let dst_base = CVPixelBufferGetBaseAddress(self.pixel_buf);
                let dst_stride = CVPixelBufferGetBytesPerRow(self.pixel_buf);
                let copy_cols = dst_w as usize;
                if !dst_base.is_null() && dst_stride >= copy_cols * 4 {
                    if src_w >= dst_w
                        && src_h >= dst_h
                        && (src_w & !1) == dst_w
                        && (src_h & !1) == dst_h
                    {
                        for y in 0..(dst_h as usize) {
                            let src_row = &rgba[y * src_stride..y * src_stride + copy_cols * 4];
                            let dst_row = std::slice::from_raw_parts_mut(
                                dst_base.add(y * dst_stride),
                                copy_cols * 4,
                            );
                            for (&s, d) in src_row.as_chunks::<4>().0.iter().zip(dst_row.as_chunks_mut::<4>().0.iter_mut()) {
                                let px = u32::from_le_bytes(s);
                                let bgra = ((px & 0x0000_00FF) << 16)
                                    | (px & 0x0000_FF00)
                                    | ((px >> 16) & 0x0000_00FF)
                                    | 0xFF00_0000;
                                *d = bgra.to_le_bytes();
                            }
                        }
                    } else {
                        for dy in 0..(dst_h as usize) {
                            let sy = ((dy * sh) / (dst_h as usize)).min(sh - 1);
                            let src_row = &rgba[sy * src_stride..sy * src_stride + src_stride];
                            let dst_row = std::slice::from_raw_parts_mut(
                                dst_base.add(dy * dst_stride),
                                copy_cols * 4,
                            );
                            for dx in 0..copy_cols {
                                let sx = (((dx * sw) / copy_cols).min(sw - 1)) * 4;
                                let dp = dx * 4;
                                dst_row[dp] = src_row[sx + 2];
                                dst_row[dp + 1] = src_row[sx + 1];
                                dst_row[dp + 2] = src_row[sx];
                                dst_row[dp + 3] = 255;
                            }
                        }
                    }
                }
                let _ = CVPixelBufferUnlockBaseAddress(self.pixel_buf, 0);
            }

            self.submit_image_buffer(self.pixel_buf as CVImageBufferRef, force_keyframe)
        }
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn clamp_win_cpu_mft_dims(w: u32, h: u32, cap_720p: bool) -> (u32, u32) {
    clamp_win_cpu_mft_dims_for_mode(w, h, cap_720p, false)
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn clamp_win_cpu_mft_dims_for_mode(
    w: u32,
    h: u32,
    cap_720p: bool,
    allow_native_2k: bool,
) -> (u32, u32) {
    let mut dw = (w & !1).max(16);
    let mut dh = (h & !1).max(16);
    let (long_cap, short_cap) = if cap_720p {
        (1280u32, 720u32)
    } else if allow_native_2k {
        (3440u32, 1600u32)
    } else {
        (1920u32, 1080u32)
    };
    let (cap_w, cap_h) = if dw >= dh {
        (long_cap, short_cap)
    } else {
        (short_cap, long_cap)
    };
    if dw > cap_w || dh > cap_h {
        let scale_w = (cap_w as f64) / (dw as f64);
        let scale_h = (cap_h as f64) / (dh as f64);
        let scale = scale_w.min(scale_h);
        dw = (((dw as f64 * scale).round() as u32) & !1).clamp(16, cap_w);
        dh = (((dh as f64 * scale).round() as u32) & !1).clamp(16, cap_h);
    }
    (dw, dh)
}

/// Computes the minimum QP floor for Windows MFTs, relaxing the CPU fallback floor (`18` -> `12`/`14`)
/// when high-clarity (`qp_min <= 14`) or `Original` sharpness (`qp_min <= 10`) is requested.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[inline]
pub(crate) fn effective_win_cpu_qp_min(
    raw_qmin: u32,
    is_hw_mft: bool,
    explicit_qp: Option<(u32, u32)>,
) -> u32 {
    if is_hw_mft {
        raw_qmin.clamp(10, 36)
    } else if explicit_qp.is_some_and(|(eq_min, _)| eq_min <= 10) {
        raw_qmin.clamp(12, 36)
    } else if explicit_qp.is_some_and(|(eq_min, _)| eq_min <= 14) {
        raw_qmin.clamp(14, 36)
    } else {
        raw_qmin.clamp(10, 36).max(18)
    }
}

/// Returns `(nominal_init_fps, runtime_fps_cap, clamped_bitrate_bps)` for Windows MFTs.
/// Synchronous hardware MFTs (`is_sw_cpu_mft == false`) keep full hardware headroom (`144 FPS`, `100 Mbps`),
/// while true CPU MFT (`CLSID_CMS_H264_ENCODER_MFT`, `is_sw_cpu_mft == true`) raises ceilings to
/// `60 FPS` and `24 Mbps` (or `32 Mbps` in `Original` clarity mode).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn compute_win_mft_ceilings(
    is_sw_cpu_mft: bool,
    fps: u32,
    bitrate_bps: u32,
) -> (u32, u32, u32) {
    compute_win_mft_ceilings_for_mode(is_sw_cpu_mft, false, fps, bitrate_bps)
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn compute_win_mft_ceilings_for_mode(
    is_sw_cpu_mft: bool,
    original_quality: bool,
    fps: u32,
    bitrate_bps: u32,
) -> (u32, u32, u32) {
    let fps_clamped = fps.clamp(1, 144);
    if is_sw_cpu_mft {
        let max_bps = if original_quality {
            32_000_000
        } else {
            24_000_000
        };
        let min_nominal_fps = if original_quality { 10 } else { 15 };
        (
            fps.clamp(min_nominal_fps, 60),
            fps_clamped.min(60),
            bitrate_bps.clamp(100_000, max_bps),
        )
    } else {
        (
            fps_clamped.max(15),
            fps_clamped,
            bitrate_bps.clamp(100_000, 100_000_000),
        )
    }
}

/// Computes target `(encode_w, encode_h, sw_ready_for_hw_retry, need_reinit)` for Windows MFT
/// encoding frames so GPU-less / SW-only hosts consistently clamp dimensions and never trigger a
/// per-frame teardown/re-init storm or periodic HW-probe storm when no HW cooldown occurred.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn plan_win_mft_frame_encode(
    cur_width: u32,
    cur_height: u32,
    is_sw_cpu_mft: bool,
    cpu_720p_cap: bool,
    allow_native_2k: bool,
    pending_sw_original_reinit: bool,
    hw_cooldown_fallback: bool,
    prefer_hw_now: bool,
    frame_index: i64,
    scaled_even_w: u32,
    scaled_even_h: u32,
) -> (u32, u32, bool, bool) {
    let sw_ready_for_hw_retry = is_sw_cpu_mft
        && hw_cooldown_fallback
        && prefer_hw_now
        && frame_index > 0
        && frame_index % 300 == 0;
    let (even_w, even_h) = if is_sw_cpu_mft && !sw_ready_for_hw_retry {
        if cpu_720p_cap {
            clamp_win_cpu_mft_dims(scaled_even_w, scaled_even_h, true)
        } else {
            clamp_win_cpu_mft_dims_for_mode(scaled_even_w, scaled_even_h, false, allow_native_2k)
        }
    } else {
        (scaled_even_w, scaled_even_h)
    };
    let need_reinit = even_w != cur_width
        || even_h != cur_height
        || pending_sw_original_reinit
        || sw_ready_for_hw_retry;
    (even_w, even_h, sw_ready_for_hw_retry, need_reinit)
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[inline]
pub(crate) fn should_reinit_win_mft_for_fps(
    is_sw_cpu_mft: bool,
    configured_fps: u32,
    new_runtime_fps: u32,
    reinit_attempted_high_fps: bool,
) -> bool {
    !is_sw_cpu_mft
        && !reinit_attempted_high_fps
        && new_runtime_fps > 60
        && configured_fps <= 60
}

#[cfg(target_os = "windows")]
mod win_mf {
    use super::{should_reset_win_async_mft_strikes, win_mft_is_legacy_intel_non_mod16};
    use std::mem::ManuallyDrop;
    use std::ptr;

    use windows::core::{GUID, Interface, PWSTR};
    use windows::Win32::Foundation::{SIZE, VARIANT_FALSE, VARIANT_TRUE};
    use windows::Win32::Media::MediaFoundation::{
        CODECAPI_AVEncCommonBufferSize, CODECAPI_AVEncCommonLowLatency,
        CODECAPI_AVEncCommonMaxBitRate, CODECAPI_AVEncCommonMeanBitRate,
        CODECAPI_AVEncCommonQuality, CODECAPI_AVEncCommonQualityVsSpeed,
        CODECAPI_AVEncCommonRateControlMode, CODECAPI_AVEncCommonRealTime,
        CODECAPI_AVEncH264CABACEnable, CODECAPI_AVEncMPVDefaultBPictureCount,
        CODECAPI_AVEncMPVGOPOpen, CODECAPI_AVEncMPVGOPSize, CODECAPI_AVEncMPVSceneDetection,
        CODECAPI_AVEncNumWorkerThreads, CODECAPI_AVEncVideoForceKeyFrame,
        CODECAPI_AVEncVideoMaxKeyframeDistance, CODECAPI_AVEncVideoMaxNumRefFrame,
        CODECAPI_AVEncVideoMaxQP, CODECAPI_AVEncVideoMinQP, CODECAPI_AVLowLatencyMode,
        CODECAPI_AVScenarioInfo, ICodecAPI, IMF2DBuffer, IMFActivate, IMFMediaBuffer, IMFMediaType,
        IMFSample, IMFShutdown, IMFTransform, MFCreateAlignedMemoryBuffer, MFCreateMediaType,
        MFCreateMemoryBuffer, MFCreateSample, MFMediaType_Video, MFNominalRange_16_235, MFOffset,
        MFSampleExtension_CleanPoint, MFShutdown, MFStartup, MFTEnumEx, MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_SYNCMFT, MFT_FRIENDLY_NAME_Attribute,
        MFT_INPUT_STREAM_INFO, MFT_MESSAGE_COMMAND_FLUSH, MFT_MESSAGE_NOTIFY_BEGIN_STREAMING,
        MFT_MESSAGE_NOTIFY_END_OF_STREAM, MFT_MESSAGE_NOTIFY_END_STREAMING,
        MFT_MESSAGE_NOTIFY_START_OF_STREAM, MFT_OUTPUT_DATA_BUFFER,
        MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES,
        MFT_REGISTER_TYPE_INFO, MFT_TRANSFORM_CLSID_Attribute, MFVideoArea, MFVideoFormat_H264,
        MFVideoFormat_NV12, MFVideoInterlace_Progressive, MFVideoPrimaries_BT709,
        MFVideoTransFunc_709, MFVideoTransFunc_sRGB, MFVideoTransferMatrix_BT709,
        MF_E_TRANSFORM_NEED_MORE_INPUT,
        MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE, MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE,
        MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
        MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_MPEG_SEQUENCE_HEADER, MF_MT_MPEG2_PROFILE,
        MF_MT_PIXEL_ASPECT_RATIO, MF_MT_SUBTYPE, MF_MT_TRANSFER_FUNCTION,
        MF_MT_VIDEO_NOMINAL_RANGE, MF_MT_VIDEO_PRIMARIES, MF_MT_YUV_MATRIX, MF_VERSION,
        eAVEncCommonRateControlMode_CBR, eAVEncCommonRateControlMode_LowDelayVBR,
        eAVEncCommonRateControlMode_PeakConstrainedVBR, eAVEncH264VProfile_Base,
        eAVScenarioInfo_DisplayRemoting,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
        CoTaskMemFree, CoUninitialize,
    };
    use windows::Win32::System::Variant::{
        VARIANT, VARIANT_0, VARIANT_0_0, VARIANT_0_0_0, VT_BOOL, VT_UI4,
    };

    /// Built-in Windows 10/11 synchronous H.264 encoder MFT (`mfh264enc.dll`).
    const CLSID_CMS_H264_ENCODER_MFT: GUID =
        GUID::from_u128(0x6ca50344_051a_4ded_9779_a43305165e35);
    /// Standard Media Foundation compressed video subtype GUIDs.
    const MF_SUBTYPE_HEVC: GUID = GUID::from_u128(0x43564548_0000_0010_8000_00aa00389b71);
    const MF_SUBTYPE_AV1: GUID = GUID::from_u128(0x31305641_0000_0010_8000_00aa00389b71);
    const MF_SUBTYPE_VP90: GUID = GUID::from_u128(0x30395056_0000_0010_8000_00aa00389b71);
    /// `eAVEncH264VProfile_Main` (`77`) and `eAVEncH264VProfile_High` (`100`).
    const H264_PROFILE_MAIN: u32 = 77;
    const H264_PROFILE_HIGH: u32 = 100;

    fn mf_subtype_for_wire_codec(codec: kuku_proto::VideoFrameCodec) -> GUID {
        match codec {
            kuku_proto::VideoFrameCodec::HevcAnnexB => MF_SUBTYPE_HEVC,
            kuku_proto::VideoFrameCodec::Av1 => MF_SUBTYPE_AV1,
            kuku_proto::VideoFrameCodec::Vp9 => MF_SUBTYPE_VP90,
            _ => MFVideoFormat_H264,
        }
    }

    fn make_variant_bool(val: bool) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_BOOL,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 {
                        boolVal: if val { VARIANT_TRUE } else { VARIANT_FALSE },
                    },
                }),
            },
        }
    }

    fn make_variant_u32(val: u32) -> VARIANT {
        VARIANT {
            Anonymous: VARIANT_0 {
                Anonymous: ManuallyDrop::new(VARIANT_0_0 {
                    vt: VT_UI4,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: VARIANT_0_0_0 { ulVal: val },
                }),
            },
        }
    }

    static WIN_ASYNC_MFT_COOLDOWN: super::WinAsyncMftCodecCooldownState =
        super::WinAsyncMftCodecCooldownState::new();

    static WIN_ASYNC_MFT_EPOCH: std::sync::OnceLock<std::time::Instant> =
        std::sync::OnceLock::new();

    thread_local! {
        static WIN_SW_AUTO_BPS_FLOOR: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn with_win_sw_auto_bps_floor<R>(enabled: bool, f: impl FnOnce() -> R) -> R {
        struct Guard(bool);
        impl Drop for Guard {
            fn drop(&mut self) {
                WIN_SW_AUTO_BPS_FLOOR.with(|c| c.set(self.0));
            }
        }
        let prev = WIN_SW_AUTO_BPS_FLOOR.with(|c| {
            let old = c.get();
            c.set(enabled);
            old
        });
        let _guard = Guard(prev);
        f()
    }

    fn current_win_sw_auto_bps_floor() -> bool {
        WIN_SW_AUTO_BPS_FLOOR.with(|c| c.get())
    }

    fn win_async_mft_now_ms() -> u64 {
        let epoch = WIN_ASYNC_MFT_EPOCH.get_or_init(std::time::Instant::now);
        (epoch.elapsed().as_millis() as u64).saturating_add(1)
    }

    fn is_win_async_mft_in_cooldown(codec: kuku_proto::VideoFrameCodec) -> bool {
        WIN_ASYNC_MFT_COOLDOWN.is_in_cooldown(codec, win_async_mft_now_ms())
    }

    fn record_win_async_mft_stall(codec: kuku_proto::VideoFrameCodec) -> u64 {
        WIN_ASYNC_MFT_COOLDOWN.record_stall(codec, win_async_mft_now_ms())
    }

    pub(super) fn mark_runtime_demoted_hw_codec(codec: kuku_proto::VideoFrameCodec) {
        WIN_ASYNC_MFT_COOLDOWN.mark_runtime_demoted_non_h264(codec);
    }

    pub(super) fn is_runtime_demoted_hw_codec(codec: kuku_proto::VideoFrameCodec) -> bool {
        WIN_ASYNC_MFT_COOLDOWN.is_runtime_demoted(codec)
    }

    pub(super) fn record_win_async_mft_stall_and_clear_winner_cache(
        codec: kuku_proto::VideoFrameCodec,
    ) -> u64 {
        let cooldown_ms = record_win_async_mft_stall(codec);
        if let Ok(mut cache) = mft_winner_cache().write() {
            cache.remove(&(codec as u8));
        }
        cooldown_ms
    }

    fn reset_win_async_mft_strikes_if_needed(codec: kuku_proto::VideoFrameCodec) {
        WIN_ASYNC_MFT_COOLDOWN.reset_strikes_if_needed(codec);
    }

    fn record_mft_warn_once(reason: &str) {
        static LOGGED_REASONS: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashSet<String>>,
        > = std::sync::OnceLock::new();
        let lock = LOGGED_REASONS.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
        let should_log = if let Ok(mut set) = lock.lock() {
            if set.contains(reason) {
                false
            } else {
                if set.len() >= 64 {
                    set.clear();
                }
                set.insert(reason.to_owned());
                true
            }
        } else {
            true
        };
        if should_log {
            kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "video.encoder", reason);
        }
    }

    struct SendEventGen(windows::Win32::Media::MediaFoundation::IMFMediaEventGenerator);
    // SAFETY: `IMFMediaEventGenerator::GetEvent` is thread-safe across MTA threads initialized
    // with `CoInitializeEx(None, COINIT_MULTITHREADED)`.
    unsafe impl Send for SendEventGen {}

    const WIN_MFT_INPUT_RING_LEN: usize = 12;
    const MFT_OUTPUT_STATUS_INCOMPLETE_FLAG: u32 = super::WIN_MFT_OUTPUT_DATA_BUFFER_INCOMPLETE;

    #[derive(Clone, Debug, PartialEq, Eq)]
    struct CachedMftWinner {
        key: String,
        adapter_luid: Option<u64>,
    }

    fn mft_winner_cache() -> &'static std::sync::RwLock<std::collections::HashMap<u8, CachedMftWinner>>
    {
        static CACHE: std::sync::OnceLock<
            std::sync::RwLock<std::collections::HashMap<u8, CachedMftWinner>>,
        > = std::sync::OnceLock::new();
        CACHE.get_or_init(|| std::sync::RwLock::new(std::collections::HashMap::new()))
    }

    fn mft_candidate_cache_key(clsid: Option<GUID>, mft_name: &str) -> String {
        match clsid {
            Some(g) => format!("clsid:{g:?}"),
            None => format!("name:{mft_name}"),
        }
    }

    struct MftCandidateEntry {
        activate: IMFActivate,
        clsid: Option<GUID>,
        is_sw_cpu: bool,
        adapter_luid: Option<u64>,
        has_display_output: bool,
        vendor_id: u32,
        adapter_name: String,
        mft_name: String,
    }

    struct WinMfEncoder {
        transform: IMFTransform,
        activate: Option<IMFActivate>,
        codec_api: Option<ICodecAPI>,
        dxgi_manager: Option<windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager>,
        _d3d11_device: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>,
        async_event_rx: Option<std::sync::mpsc::Receiver<u32>>,
        async_event_stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
        async_event_join: Option<std::thread::JoinHandle<()>>,
        is_async_mft: bool,
        is_sw_cpu_mft: bool,
        is_intel_qsv: bool,
        hw_cooldown_fallback: bool,
        cpu_720p_cap: bool,
        initialized_original_sw: bool,
        auto_bps_sw_floor: bool,
        pending_sw_original_reinit: bool,
        configured_fps: u32,
        pending_high_fps_reinit: bool,
        reinit_attempted_high_fps: bool,
        is_shut_down: bool,
        provides_output_samples: bool,
        input_ring: Vec<(IMFSample, IMFMediaBuffer)>,
        ring_write_cursor: usize,
        input_alloc_bytes: u32,
        strided_nv12_scratch: Vec<u8>,
        reusable_out_sample: Option<IMFSample>,
        active_codec: kuku_proto::VideoFrameCodec,
        cached_sps: Vec<u8>,
        cached_pps: Vec<u8>,
        cached_seq_header: Vec<u8>,
        pending_outputs: std::collections::VecDeque<(Vec<u8>, bool)>,
        staging_incomplete_au: Option<(Vec<u8>, bool, Option<i64>)>,
        last_output_pts_100ns: Option<i64>,
        saw_multi_slice_au: bool,
        need_input_credits: u32,
        pending_have_output_credits: u32,
        pending_async_me_error: bool,
        async_empty_streak: u32,
        sync_empty_streak: u32,
        has_emitted_any_frame: bool,
        pending_force_idr: bool,
        awaiting_forced_kf_output: bool,
        forced_kf_latched: bool,
        applied_qp_bounds: (u32, u32),
        applied_mean_bps: u32,
        applied_max_bps: u32,
        applied_vbv_bytes: u32,
        applied_quality_pct: u32,
        static_refinement_active: bool,
        compression_effort: super::VideoCompressionEffort,
        last_rc_prop_update_at: Option<std::time::Instant>,
        explicit_qp_bounds: Option<(u32, u32)>,
        chosen_prof: u32,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        frame_index: i64,
        next_pts_100ns: i64,
        created_at: std::time::Instant,
        last_encode_at: Option<std::time::Instant>,
    }

    // SAFETY: Exclusively owned and accessed behind `&mut self` on `spawn_blocking` worker threads
    // (MTA COM initialized on every entry).
    unsafe impl Send for WinMfEncoder {}

    impl Drop for WinMfEncoder {
        fn drop(&mut self) {
            unsafe {
                self.shutdown_mft_resources();
            }
        }
    }

    #[derive(Clone, Copy)]
    enum MftInputSource<'a> {
        Rgba { rgba: &'a [u8], src_w: u32, src_h: u32 },
        Nv12 { nv12: &'a [u8], src_w: u32, src_h: u32 },
    }

    #[allow(dead_code)]
    impl WinMfEncoder {
        /// Deterministically flushes and shuts down the underlying hardware/sync MFT session
        /// (`IMFShutdown::Shutdown` + `IMFActivate::ShutdownObject`) BEFORE releasing or replacing
        /// `*self` so GPU VRAM surfaces and NVENC/AMF/QSV hardware encoder slots never leak across
        /// dynamic resolution switches or reconnects.
        unsafe fn shutdown_mft_resources(&mut self) {
            if self.is_shut_down {
                return;
            }
            self.is_shut_down = true;
            // 1. Signal `kuku-mft-ev` to stop and close its channel BEFORE touching COM objects,
            //    while keeping `input_ring`, `reusable_out_sample`, `dxgi_manager`, and
            //    `_d3d11_device` alive so AMD/Intel/NVIDIA async driver worker threads never hit
            //    a freed buffer or surface during FLUSH/EOS/Shutdown.
            if let Some(flag) = self.async_event_stop.take() {
                flag.store(true, std::sync::atomic::Ordering::Release);
            }
            self.async_event_rx = None;
            struct ShutdownComMtaGuard {
                active: bool,
            }
            impl Drop for ShutdownComMtaGuard {
                fn drop(&mut self) {
                    if self.active {
                        unsafe {
                            CoUninitialize();
                        }
                    }
                }
            }
            unsafe {
                let _com = ShutdownComMtaGuard {
                    active: CoInitializeEx(None, COINIT_MULTITHREADED).is_ok(),
                };
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                let _ = self.transform.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
                self.codec_api = None;
                if let Ok(shutdown) = self.transform.cast::<IMFShutdown>() {
                    let _ = shutdown.Shutdown();
                }
                // Wait up to 250ms for `kuku-mft-ev` to exit after `IMFShutdown::Shutdown()`
                // wakes `GetEvent` with `MF_E_SHUTDOWN` (bounded so a hung driver cannot deadlock).
                if let Some(handle) = self.async_event_join.take() {
                    let deadline =
                        std::time::Instant::now() + std::time::Duration::from_millis(250);
                    while !handle.is_finished() && std::time::Instant::now() < deadline {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    if handle.is_finished() {
                        let _ = handle.join();
                    }
                }
                if self.dxgi_manager.is_some() {
                    let _ = self.transform.ProcessMessage(
                        windows::Win32::Media::MediaFoundation::MFT_MESSAGE_SET_D3D_MANAGER,
                        0,
                    );
                }
                if let Some(act) = self.activate.take() {
                    let _ = act.ShutdownObject();
                }
                self.pending_outputs.clear();
                self.staging_incomplete_au = None;
                self.pending_have_output_credits = 0;
                self.pending_async_me_error = false;
                self.input_ring.clear();
                self.strided_nv12_scratch.clear();
                self.reusable_out_sample = None;
                self.dxgi_manager = None;
                self._d3d11_device = None;
            }
        }

        unsafe fn cache_sequence_header_from_media_type(
            mt: &IMFMediaType,
            codec: kuku_proto::VideoFrameCodec,
            cached_sps: &mut Vec<u8>,
            cached_pps: &mut Vec<u8>,
            cached_seq_header: &mut Vec<u8>,
        ) {
            let mut blob_ptr: *mut u8 = ptr::null_mut();
            let mut blob_len: u32 = 0;
            unsafe {
                if mt
                    .GetAllocatedBlob(&MF_MT_MPEG_SEQUENCE_HEADER, &mut blob_ptr, &mut blob_len)
                    .is_ok()
                {
                    if !blob_ptr.is_null() && blob_len > 0 {
                        let slice = std::slice::from_raw_parts(blob_ptr, blob_len as usize);
                        if codec == kuku_proto::VideoFrameCodec::H264AnnexB {
                            super::extract_sps_pps_from_annex_b(slice, cached_sps, cached_pps);
                        } else {
                            cached_seq_header.clear();
                            cached_seq_header.extend_from_slice(slice);
                        }
                    }
                    if !blob_ptr.is_null() {
                        CoTaskMemFree(Some(blob_ptr.cast_const().cast()));
                    }
                }
            }
        }
        /// Microsoft's built-in CPU H.264 MFT (`CLSID_CMS_H264_ENCODER_MFT` / `mfh264enc.dll`)
        /// supports up to `2048x2048` and Level 4.1/4.2 (`8,160 <= 8,192` macroblocks). Clamp CPU
        /// fallback dimensions to `1920x1080` (proportional) so `1920x1080` encodes 1:1 unscaled
        /// and 2K/4K screens on GPU-less Windows Servers encode at crisp `1920x1080`!
        fn clamp_cpu_mft_dims_for_mode(w: u32, h: u32, allow_native_2k: bool) -> (u32, u32) {
            super::clamp_win_cpu_mft_dims_for_mode(w, h, false, allow_native_2k)
        }

        fn clamp_cpu_mft_dims(w: u32, h: u32) -> (u32, u32) {
            super::clamp_win_cpu_mft_dims(w, h, false)
        }

        fn clamp_cpu_mft_720p_dims(w: u32, h: u32) -> (u32, u32) {
            super::clamp_win_cpu_mft_dims(w, h, true)
        }

        unsafe fn tag_bt709_studio_color(mt: &IMFMediaType, codec: kuku_proto::VideoFrameCodec) {
            unsafe {
                let _ = mt.SetUINT32(&MF_MT_YUV_MATRIX, MFVideoTransferMatrix_BT709.0 as u32);
                let _ = mt.SetUINT32(&MF_MT_VIDEO_PRIMARIES, MFVideoPrimaries_BT709.0 as u32);
                // VP9 MFT produces cyan/magenta taskbar chroma blocks with `MFVideoTransFunc_sRGB`
                // (`fb_2aa47f3a`); always tag `MFVideoTransFunc_709` for VP9.
                let transfer_fn = if codec == kuku_proto::VideoFrameCodec::Vp9 {
                    MFVideoTransFunc_709.0 as u32
                } else {
                    // Advertise IEC 61966-2-1 sRGB transfer for desktop captures so dark grays match
                    // lossless sRGB `kuku-tile` patches; `strip_optional_layout_attrs` falls back to 709.
                    MFVideoTransFunc_sRGB.0 as u32
                };
                let _ = mt.SetUINT32(&MF_MT_TRANSFER_FUNCTION, transfer_fn);
                let _ = mt.SetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE, MFNominalRange_16_235.0 as u32);
                let _ = mt.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1u64 << 32) | 1u64);
            }
        }

        unsafe fn tag_visible_display_aperture(mt: &IMFMediaType, w_px: u32, h_px: u32) {
            let area = MFVideoArea {
                OffsetX: MFOffset { fract: 0, value: 0 },
                OffsetY: MFOffset { fract: 0, value: 0 },
                Area: SIZE {
                    cx: w_px as i32,
                    cy: h_px as i32,
                },
            };
            unsafe {
                let area_bytes = std::slice::from_raw_parts(
                    (&raw const area).cast::<u8>(),
                    std::mem::size_of::<MFVideoArea>(),
                );
                let _ = mt.SetBlob(&MF_MT_GEOMETRIC_APERTURE, area_bytes);
                let _ = mt.SetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, area_bytes);
            }
        }

        unsafe fn strip_optional_layout_attrs(mt: &IMFMediaType) {
            unsafe {
                let _ = mt.DeleteItem(&MF_MT_GEOMETRIC_APERTURE);
                let _ = mt.DeleteItem(&MF_MT_MINIMUM_DISPLAY_APERTURE);
                let _ = mt.DeleteItem(&MF_MT_DEFAULT_STRIDE);
                // Legacy GPU MFT drivers may reject MFVideoTransFunc_sRGB; downgrade to 709 on retry.
                let _ = mt.SetUINT32(&MF_MT_TRANSFER_FUNCTION, MFVideoTransFunc_709.0 as u32);
            }
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn apply_rate_and_qp_props(
            api: &ICodecAPI,
            dims: (u32, u32),
            bps_clamped: u32,
            is_hw_mft: bool,
            auto_bps_sw_floor: bool,
            target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u32, u32)>,
            is_static_refinement: bool,
            prev_qp: &mut (u32, u32),
            prev_rate_props: (&mut u32, &mut u32, &mut u32, &mut u32),
        ) {
            unsafe {
                let (prev_mean_bps, prev_max_bps, prev_vbv_bytes, prev_quality_pct) =
                    prev_rate_props;
                let (w_px, h_px) = dims;
                let min_idr_bytes =
                    ((u64::from(w_px) * u64::from(h_px)) / 4).clamp(256 * 1024, 4_000_000) as u32;
                let normal_max_bps = if is_hw_mft {
                    if bps_clamped <= 3_500_000 {
                        // Ultra-narrowband relay peak clamp: prevent huge IDR/drag spikes from starving 256KB/s relays.
                        ((u64::from(bps_clamped) * 5) / 4).clamp(300_000, 4_375_000) as u32
                    } else if bps_clamped <= 25_000_000 {
                        // WAN / capped streams (`<= 25 Mbps`): keep peak bitrate tightly bounded at 1.15x
                        // so sudden motion bursts don't stall 10–25 Mbps pipes.
                        ((u64::from(bps_clamped) * 115) / 100).clamp(500_000, 28_750_000) as u32
                    } else {
                        ((u64::from(bps_clamped) * 3) / 2)
                            .max(u64::from(min_idr_bytes) * 4)
                            .clamp(500_000, 150_000_000) as u32
                    }
                } else {
                    ((u64::from(bps_clamped) * 5) / 4).clamp(250_000, 75_000_000) as u32
                };
                // CRITICAL: H.264 `CODECAPI_AVEncCommonBufferSize` is in BYTES (not bits!).
                // High-res hardware MFTs need >= `min_idr_bytes` HRD/CPB headroom so bottom slices
                // of 2K/3K+ IDRs never starve into macroblock mosaic, while capping <= 6.0 MB keeps
                // single access units strictly below the 8 MiB relay WebSocket frame ceiling.
                let normal_vbv_bytes = if is_hw_mft {
                    if bps_clamped <= 3_000_000 {
                        // Narrowband <= 3 Mbps relay VBV: tightly bound burst buffer against window-drag spikes.
                        (bps_clamped / 12).clamp(40 * 1024, 220 * 1024)
                    } else if bps_clamped <= 8_000_000 {
                        // Narrowband 3M–8M relay VBV: tighten burst buffer to keep Frame-0 IDR compact.
                        (bps_clamped / 8).clamp(96 * 1024, 1_200_000)
                    } else if bps_clamped <= 25_000_000 {
                        // WAN / capped streams (8M–25M): bound VBV to target bitrate window (max 1.0s
                        // at `bps_clamped`) without letting `min_idr_bytes` inflate CPB to 2.1 MB at 3.6K.
                        let hi = (bps_clamped / 4).max(262_144);
                        (bps_clamped / 8).clamp(262_144, hi)
                    } else {
                        (bps_clamped / 6)
                            .max(min_idr_bytes)
                            .clamp(256 * 1024, 6_000_000)
                    }
                } else if bps_clamped <= 3_000_000 {
                    (bps_clamped / 12).clamp(40 * 1024, 220 * 1024)
                } else if bps_clamped <= 25_000_000 {
                    (bps_clamped / 8).clamp(262_144, 1_048_576)
                } else {
                    let sw_vbv_cap = if auto_bps_sw_floor {
                        1_048_576
                    } else {
                        2_097_152
                    };
                    (bps_clamped / 16).clamp(128 * 1024, sw_vbv_cap)
                };

                let (auto_qmin, auto_qmax, mut normal_quality_pct) =
                    super::calc_h264_q_values(w_px, h_px, bps_clamped);
                let (raw_qmin, raw_qmax) = explicit_qp.unwrap_or((auto_qmin, auto_qmax));
                let qp_min = super::effective_win_cpu_qp_min(raw_qmin, is_hw_mft, explicit_qp);
                if is_hw_mft && raw_qmax <= 25 && bps_clamped > 25_000_000 {
                    normal_quality_pct = normal_quality_pct.max(92);
                } else if !is_hw_mft && raw_qmin <= 14 && bps_clamped > 25_000_000 {
                    normal_quality_pct = normal_quality_pct.max(if raw_qmin <= 10 { 88 } else { 82 });
                }
                let step_rate = super::compute_win_mft_static_refinement_rate_override(
                    bps_clamped,
                    is_hw_mft,
                    is_static_refinement,
                    normal_max_bps,
                    normal_vbv_bytes,
                    normal_quality_pct,
                );
                if *prev_mean_bps != step_rate.mean_bps {
                    let v_bps = make_variant_u32(step_rate.mean_bps);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonMeanBitRate, &v_bps);
                    *prev_mean_bps = step_rate.mean_bps;
                }
                if *prev_max_bps != step_rate.max_bps {
                    let v_max = make_variant_u32(step_rate.max_bps);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonMaxBitRate, &v_max);
                    *prev_max_bps = step_rate.max_bps;
                }
                if *prev_vbv_bytes == 0
                    || step_rate.vbv_bytes > *prev_vbv_bytes
                    || (!is_static_refinement
                        && (step_rate.vbv_bytes < *prev_vbv_bytes / 2
                            || (bps_clamped <= 3_000_000 && step_rate.vbv_bytes < *prev_vbv_bytes)))
                {
                    let v_vbv = make_variant_u32(step_rate.vbv_bytes);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonBufferSize, &v_vbv);
                    *prev_vbv_bytes = step_rate.vbv_bytes;
                }
                let qp_max = super::effective_win_hw_qp_max_for_step(
                    raw_qmax,
                    auto_qmax,
                    is_hw_mft,
                    qp_min,
                    bps_clamped,
                    is_static_refinement,
                );
                if *prev_quality_pct != step_rate.quality_pct {
                    let v_qual = make_variant_u32(step_rate.quality_pct);
                    let _ = api.SetValue(&CODECAPI_AVEncCommonQuality, &v_qual);
                    *prev_quality_pct = step_rate.quality_pct;
                }
                if !matches!(
                    target_codec,
                    kuku_proto::VideoFrameCodec::Vp9 | kuku_proto::VideoFrameCodec::Av1
                ) && *prev_qp != (qp_min, qp_max)
                {
                    let v_qmin = make_variant_u32(qp_min);
                    let v_qmax = make_variant_u32(qp_max);
                    let _ = api.SetValue(&CODECAPI_AVEncVideoMinQP, &v_qmin);
                    let _ = api.SetValue(&CODECAPI_AVEncVideoMaxQP, &v_qmax);
                    *prev_qp = (qp_min, qp_max);
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn apply_low_latency_props(
            api: &ICodecAPI,
            dims: (u32, u32),
            bps_clamped: u32,
            is_hw_mft: bool,
            chosen_prof: u32,
            target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u32, u32)>,
            compression_effort: super::VideoCompressionEffort,
            qp_state: &mut (u32, u32),
            rate_state: &mut (u32, u32, u32, u32),
        ) {
            unsafe {
                let (w_px, h_px) = dims;
                let v_remoting = make_variant_u32(eAVScenarioInfo_DisplayRemoting.0 as u32);
                let _ = api.SetValue(&CODECAPI_AVScenarioInfo, &v_remoting);

                let v_true = make_variant_bool(true);
                let v_false = make_variant_bool(false);
                let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &v_true);
                let _ = api.SetValue(&CODECAPI_AVEncCommonLowLatency, &v_true);
                let _ = api.SetValue(&CODECAPI_AVEncCommonRealTime, &v_true);

                // Strictly 0 B-frames, closed GOP, 0 scene-cut IDR spikes, max 2 ref frames.
                let v_zero = make_variant_u32(0);
                let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &v_zero);
                let _ = api.SetValue(&CODECAPI_AVEncMPVGOPOpen, &v_false);
                let _ = api.SetValue(&CODECAPI_AVEncMPVSceneDetection, &v_zero);
                let v_refs = make_variant_u32(2);
                let _ = api.SetValue(&CODECAPI_AVEncVideoMaxNumRefFrame, &v_refs);
                let is_original_sw = !is_hw_mft && explicit_qp.is_some_and(|(qmin, _)| qmin <= 10);
                let is_high_clarity_sw =
                    !is_hw_mft && (is_original_sw || explicit_qp.is_some_and(|(qmin, _)| qmin <= 14));
                if target_codec == kuku_proto::VideoFrameCodec::H264AnnexB
                    && chosen_prof >= H264_PROFILE_MAIN
                {
                    let _ = api.SetValue(&CODECAPI_AVEncH264CABACEnable, &v_true);
                }

                // QualityVsSpeed=15 on GPU MFTs (AMF/NVENC/QSV) keeps High-profile CABAC sharp
                // text while avoiding the slower offline TU heuristics (`35`) that push Intel Iris
                // Xe and Kepler NVENC past the 16.67ms 60Hz VBlank budget.
                let qvs = match compression_effort {
                    super::VideoCompressionEffort::AbundantNetwork => {
                        if is_hw_mft { 0 } else { 5 }
                    }
                    super::VideoCompressionEffort::HighCompression => {
                        if is_hw_mft {
                            20
                        } else if is_original_sw {
                            28
                        } else if is_high_clarity_sw {
                            24
                        } else {
                            18
                        }
                    }
                };
                let v_speed = make_variant_u32(qvs);
                let _ = api.SetValue(&CODECAPI_AVEncCommonQualityVsSpeed, &v_speed);
                let cpu_threads = if is_hw_mft {
                    4u32
                } else {
                    std::thread::available_parallelism()
                        .map(|n| (n.get() / 2).clamp(2, 8) as u32)
                        .unwrap_or(2)
                };
                let v_threads = make_variant_u32(cpu_threads);
                let _ = api.SetValue(&CODECAPI_AVEncNumWorkerThreads, &v_threads);

                // Bounded self-healing GOP on GPU hardware MFTs (~30-60s clean-point cadence so
                // any transient driver/DPB glitch self-heals instead of persisting for 9.7 hours),
                // while keeping long GOP on CPU fallback to avoid software IDR spikes.
                // Cap VP9 MFT GOPSize to 300 (~5s at 60fps) so transient chroma/ref glitches
                // self-heal rapidly (`fb_2aa47f3a`).
                let gop_candidates: &[u32] = if target_codec == kuku_proto::VideoFrameCodec::Vp9 {
                    &[300]
                } else if is_hw_mft {
                    &[7_200, 14_400]
                } else {
                    &[7_200, 65_535, 1_048_575]
                };
                let max_kdist = if target_codec == kuku_proto::VideoFrameCodec::Vp9 {
                    300u32
                } else if is_hw_mft {
                    7_200u32
                } else {
                    65_535u32
                };
                for &gop in gop_candidates {
                    let v_gop = make_variant_u32(gop);
                    if api.SetValue(&CODECAPI_AVEncMPVGOPSize, &v_gop).is_ok() {
                        break;
                    }
                }
                let v_kdist = make_variant_u32(max_kdist);
                let _ = api.SetValue(&CODECAPI_AVEncVideoMaxKeyframeDistance, &v_kdist);

                let rc_order = if is_hw_mft {
                    [
                        eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
                        eAVEncCommonRateControlMode_CBR.0 as u32,
                        eAVEncCommonRateControlMode_LowDelayVBR.0 as u32,
                    ]
                } else {
                    [
                        eAVEncCommonRateControlMode_LowDelayVBR.0 as u32,
                        eAVEncCommonRateControlMode_PeakConstrainedVBR.0 as u32,
                        eAVEncCommonRateControlMode_CBR.0 as u32,
                    ]
                };
                for rc_mode in rc_order {
                    let v_rc = make_variant_u32(rc_mode);
                    if api.SetValue(&CODECAPI_AVEncCommonRateControlMode, &v_rc).is_ok() {
                        break;
                    }
                }

                *qp_state = (0, 0);
                *rate_state = (0, 0, 0, 0);
                Self::apply_rate_and_qp_props(
                    api,
                    (w_px, h_px),
                    bps_clamped,
                    is_hw_mft,
                    current_win_sw_auto_bps_floor(),
                    target_codec,
                    explicit_qp,
                    false,
                    qp_state,
                    (
                        &mut rate_state.0,
                        &mut rate_state.1,
                        &mut rate_state.2,
                        &mut rate_state.3,
                    ),
                );
            }
        }

        pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
            Self::new_with_codec(width, height, fps, bitrate_bps, false)
        }

        pub fn new_with_codec(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, prefer_hevc, None)
        }

        pub fn new_with_codec_and_qp(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            _prefer_hevc: bool,
            explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            let prefer_hw = crate::net_profile::active_network_profile().win_prefer_hw_mft
                && !is_win_async_mft_in_cooldown(kuku_proto::VideoFrameCodec::H264AnnexB);
            let mapped_qp = explicit_qp.map(|(qmin, qmax)| (u32::from(qmin), u32::from(qmax)));
            Self::new_internal_with_codec(
                width,
                height,
                fps,
                bitrate_bps,
                prefer_hw,
                mapped_qp,
                kuku_proto::VideoFrameCodec::H264AnnexB,
                super::VideoCompressionEffort::HighCompression,
            )
        }

        pub fn new_with_wire_codec_and_qp(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            let normalized_target = match target_codec {
                kuku_proto::VideoFrameCodec::HevcAnnexB
                | kuku_proto::VideoFrameCodec::Av1
                | kuku_proto::VideoFrameCodec::Vp9 => target_codec,
                _ => kuku_proto::VideoFrameCodec::H264AnnexB,
            };
            let prefer_hw = crate::net_profile::active_network_profile().win_prefer_hw_mft
                && !is_win_async_mft_in_cooldown(normalized_target);
            let mapped_qp = explicit_qp.map(|(qmin, qmax)| (u32::from(qmin), u32::from(qmax)));
            Self::new_internal_with_codec(
                width,
                height,
                fps,
                bitrate_bps,
                prefer_hw,
                mapped_qp,
                normalized_target,
                super::VideoCompressionEffort::HighCompression,
            )
        }

        pub(crate) fn new_with_codec_qp_and_tag(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
            explicit_qp: Option<(u8, u8)>,
            _stream_tag: &'static str,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, prefer_hevc, explicit_qp)
        }

        #[allow(clippy::too_many_arguments)]
        fn new_internal_with_codec(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hw_mft: bool,
            explicit_qp_bounds: Option<(u32, u32)>,
            target_codec: kuku_proto::VideoFrameCodec,
            compression_effort: super::VideoCompressionEffort,
        ) -> Result<Self, String> {
            struct InitializedMftConfig {
                codec_api: Option<ICodecAPI>,
                provides_output_samples: bool,
                output_buf_size: u32,
                in_cb_size: u32,
                in_cb_align: u32,
                in_negotiated_stride: i32,
                chosen_prof: u32,
                accepted_fps: u32,
                qp_state: (u32, u32),
                rate_state: (u32, u32, u32, u32),
            }

            struct SelectedMftInstance {
                transform: IMFTransform,
                activate: Option<IMFActivate>,
                dxgi_manager:
                    Option<windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager>,
                d3d11_device: Option<windows::Win32::Graphics::Direct3D11::ID3D11Device>,
                is_async_mft: bool,
                is_sw_cpu_mft: bool,
                cpu_720p_cap: bool,
                even_w: u32,
                even_h: u32,
                adapter_name: String,
                mft_name: String,
                cfg: InitializedMftConfig,
            }

            let target_is_h264 = target_codec == kuku_proto::VideoFrameCodec::H264AnnexB;
            if !target_is_h264 && !prefer_hw_mft {
                return Self::new_internal_with_codec(
                    width,
                    height,
                    fps,
                    bitrate_bps,
                    false,
                    explicit_qp_bounds,
                    kuku_proto::VideoFrameCodec::H264AnnexB,
                    compression_effort,
                );
            }
            let target_subtype = mf_subtype_for_wire_codec(target_codec);

            let orig_even_w = (width & !1).max(16);
            let orig_even_h = (height & !1).max(16);
            let auto_bps_sw_floor = current_win_sw_auto_bps_floor();
            let sw_explicit_qp_bounds = if auto_bps_sw_floor {
                explicit_qp_bounds.map(|(qmin, qmax)| {
                    let floored = qmin.max(15);
                    (floored, qmax.max(floored.saturating_add(4)))
                })
            } else {
                explicit_qp_bounds
            };
            let allow_original_sw = sw_explicit_qp_bounds.is_some_and(|(qmin, _)| qmin <= 10);
            let (hw_nominal_mft_fps, hw_runtime_fps, hw_bps_clamped) =
                super::compute_win_mft_ceilings(false, fps, bitrate_bps);
            let (cpu_nominal_mft_fps, cpu_runtime_fps, cpu_bps_clamped) =
                super::compute_win_mft_ceilings_for_mode(true, allow_original_sw, fps, bitrate_bps);

            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                MFStartup(MF_VERSION, 0).map_err(|e| format!("MFStartup failed: {e}"))?;

                let init_mft = |mft: &IMFTransform,
                                is_async: bool,
                                is_sw_cpu: bool,
                                w_px: u32,
                                h_px: u32|
                 -> Result<InitializedMftConfig, String> {
                    let is_hw = !is_sw_cpu;
                    let explicit_qp_bounds = if is_sw_cpu {
                        sw_explicit_qp_bounds
                    } else {
                        explicit_qp_bounds
                    };
                    let nominal_mft_fps = if is_hw {
                        hw_nominal_mft_fps
                    } else {
                        cpu_nominal_mft_fps
                    };
                    let eff_bps = if is_hw {
                        hw_bps_clamped
                    } else {
                        cpu_bps_clamped
                    };
                    if let Ok(attrs) = mft.GetAttributes() {
                        if is_async {
                            let _ = attrs.SetUINT32(
                                &windows::Win32::Media::MediaFoundation::MF_TRANSFORM_ASYNC_UNLOCK,
                                1,
                            );
                        }
                        let _ = attrs.SetUINT32(
                            &windows::Win32::Media::MediaFoundation::MF_LOW_LATENCY,
                            1,
                        );
                    }
                    let codec_api: Option<ICodecAPI> = mft.cast().ok();
                    let mut qp_state = (0u32, 0u32);
                    let mut rate_state = (0u32, 0u32, 0u32, 0u32);
                    if let Some(ref api) = codec_api {
                        Self::apply_low_latency_props(
                            api,
                            (w_px, h_px),
                            eff_bps,
                            is_hw,
                            if target_is_h264 { H264_PROFILE_HIGH } else { 0 },
                            target_codec,
                            explicit_qp_bounds,
                            compression_effort,
                            &mut qp_state,
                            &mut rate_state,
                        );
                    }

                    let frame_size_packed = ((w_px as u64) << 32) | (h_px as u64);
                    let frame_rate_packed = (u64::from(nominal_mft_fps) << 32) | 1u64;

                    let out_type: IMFMediaType =
                        MFCreateMediaType().map_err(|e| format!("MFCreateMediaType out: {e}"))?;
                    out_type
                        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                        .map_err(|e| e.to_string())?;
                    out_type
                        .SetGUID(&MF_MT_SUBTYPE, &target_subtype)
                        .map_err(|e| e.to_string())?;
                    out_type
                        .SetUINT32(&MF_MT_AVG_BITRATE, eff_bps)
                        .map_err(|e| e.to_string())?;
                    out_type
                        .SetUINT64(&MF_MT_FRAME_SIZE, frame_size_packed)
                        .map_err(|e| e.to_string())?;
                    out_type
                        .SetUINT64(&MF_MT_FRAME_RATE, frame_rate_packed)
                        .map_err(|e| e.to_string())?;
                    out_type
                        .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                        .map_err(|e| e.to_string())?;
                    let _ = out_type.SetUINT32(
                        &windows::Win32::Media::MediaFoundation::MF_LOW_LATENCY,
                        1,
                    );
                    Self::tag_bt709_studio_color(&out_type, target_codec);
                    Self::tag_visible_display_aperture(&out_type, w_px, h_px);
                    // Cascade `MF_MT_FRAME_RATE` across deduplicated candidates: negotiate `60fps`
                    // when `nominal_mft_fps <= 60` so GPU MFT rate controllers allocate full `1/60th`
                    // per-frame bit budgets (preventing `MF_MT_AVG_BITRATE / 120` half-budget blur and
                    // `avc1.64002a <-> avc1.640034` Level jumps), and negotiate `nominal_mft_fps`
                    // (`90..144fps`) upfront whenever high-refresh streaming (`>60Hz`) is active.
                    let mut fps_candidates = [0u32; 4];
                    let mut fps_cand_len = 0usize;
                    let out_fps_order: [u32; 4] = if is_hw {
                        if nominal_mft_fps > 60 {
                            [nominal_mft_fps, 120u32, 60u32, 30u32]
                        } else {
                            [nominal_mft_fps.max(60), 60u32, 30u32, 30u32]
                        }
                    } else {
                        [nominal_mft_fps, 30u32, 15u32, 15u32]
                    };
                    for &cand_fps in &out_fps_order {
                        if !fps_candidates[..fps_cand_len].contains(&cand_fps) {
                            fps_candidates[fps_cand_len] = cand_fps;
                            fps_cand_len += 1;
                        }
                    }
                    // Prefer High (`100`) -> Main (`77`) -> Baseline (`66`) on H.264 GPU MFTs;
                    // for HEVC try Main (`1`) then omitted; for AV1/VP9 omit `MF_MT_MPEG2_PROFILE`.
                    let mut out_type_ok = false;
                    let mut chosen_prof = 0u32;
                    let mut accepted_fps = nominal_mft_fps;
                    match target_codec {
                        kuku_proto::VideoFrameCodec::H264AnnexB => {
                            let base_prof = eAVEncH264VProfile_Base.0 as u32;
                            chosen_prof = base_prof;
                            let is_high_clarity_sw =
                                !is_hw && explicit_qp_bounds.is_some_and(|(qmin, _)| qmin <= 14);
                            let prof_order: [u32; 3] = if is_hw || is_high_clarity_sw {
                                [H264_PROFILE_HIGH, H264_PROFILE_MAIN, base_prof]
                            } else {
                                [H264_PROFILE_MAIN, H264_PROFILE_HIGH, base_prof]
                            };
                            'out_attempt: for strip_aperture in [false, true] {
                                if strip_aperture {
                                    Self::strip_optional_layout_attrs(&out_type);
                                }
                                for &prof_idc in &prof_order {
                                    let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, prof_idc);
                                    for &try_fps in &fps_candidates[..fps_cand_len] {
                                        let try_rate_packed = (u64::from(try_fps) << 32) | 1u64;
                                        let _ = out_type.SetUINT64(&MF_MT_FRAME_RATE, try_rate_packed);
                                        if mft.SetOutputType(0, &out_type, 0).is_ok() {
                                            chosen_prof = prof_idc;
                                            accepted_fps = try_fps;
                                            out_type_ok = true;
                                            break 'out_attempt;
                                        }
                                    }
                                }
                            }
                        }
                        kuku_proto::VideoFrameCodec::HevcAnnexB => {
                            'out_attempt_hevc: for strip_aperture in [false, true] {
                                if strip_aperture {
                                    Self::strip_optional_layout_attrs(&out_type);
                                }
                                for prof_opt in [Some(1u32), None] {
                                    match prof_opt {
                                        Some(p) => {
                                            let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, p);
                                        }
                                        None => {
                                            let _ = out_type.DeleteItem(&MF_MT_MPEG2_PROFILE);
                                        }
                                    }
                                    for &try_fps in &fps_candidates[..fps_cand_len] {
                                        let try_rate_packed = (u64::from(try_fps) << 32) | 1u64;
                                        let _ = out_type.SetUINT64(&MF_MT_FRAME_RATE, try_rate_packed);
                                        if mft.SetOutputType(0, &out_type, 0).is_ok() {
                                            chosen_prof = prof_opt.unwrap_or(0);
                                            accepted_fps = try_fps;
                                            out_type_ok = true;
                                            break 'out_attempt_hevc;
                                        }
                                    }
                                }
                            }
                        }
                        _ => {
                            let _ = out_type.DeleteItem(&MF_MT_MPEG2_PROFILE);
                            'out_attempt_other: for strip_aperture in [false, true] {
                                if strip_aperture {
                                    Self::strip_optional_layout_attrs(&out_type);
                                }
                                for &try_fps in &fps_candidates[..fps_cand_len] {
                                    let try_rate_packed = (u64::from(try_fps) << 32) | 1u64;
                                    let _ = out_type.SetUINT64(&MF_MT_FRAME_RATE, try_rate_packed);
                                    if mft.SetOutputType(0, &out_type, 0).is_ok() {
                                        chosen_prof = 0;
                                        accepted_fps = try_fps;
                                        out_type_ok = true;
                                        break 'out_attempt_other;
                                    }
                                }
                            }
                        }
                    }
                    if !out_type_ok {
                        return Err(format!(
                            "MFT SetOutputType({target_codec:?} {w_px}x{h_px}) failed"
                        ));
                    }

                    let mut in_fps_candidates = [0u32; 4];
                    let mut in_fps_len = 0usize;
                    let in_fps_order: [u32; 4] = if is_hw {
                        [accepted_fps, nominal_mft_fps, 60u32, 30u32]
                    } else {
                        [accepted_fps, nominal_mft_fps, 30u32, 15u32]
                    };
                    for &cand_fps in &in_fps_order {
                        if !in_fps_candidates[..in_fps_len].contains(&cand_fps) {
                            in_fps_candidates[in_fps_len] = cand_fps;
                            in_fps_len += 1;
                        }
                    }
                    let accepted_rate_packed = (u64::from(accepted_fps) << 32) | 1u64;

                    let in_type: IMFMediaType =
                        MFCreateMediaType().map_err(|e| format!("MFCreateMediaType in: {e}"))?;
                    in_type
                        .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                        .map_err(|e| e.to_string())?;
                    in_type
                        .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                        .map_err(|e| e.to_string())?;
                    in_type
                        .SetUINT64(&MF_MT_FRAME_SIZE, frame_size_packed)
                        .map_err(|e| e.to_string())?;
                    in_type
                        .SetUINT64(&MF_MT_FRAME_RATE, accepted_rate_packed)
                        .map_err(|e| e.to_string())?;
                    in_type
                        .SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)
                        .map_err(|e| e.to_string())?;
                    let _ = in_type.SetUINT32(
                        &windows::Win32::Media::MediaFoundation::MF_LOW_LATENCY,
                        1,
                    );
                    Self::tag_bt709_studio_color(&in_type, target_codec);
                    Self::tag_visible_display_aperture(&in_type, w_px, h_px);
                    let _ = in_type.SetUINT32(&MF_MT_DEFAULT_STRIDE, w_px);
                    let mut last_in_err = None;
                    'in_attempt: for strip_optional in [false, true] {
                        if strip_optional {
                            Self::strip_optional_layout_attrs(&in_type);
                        }
                        for &try_in_fps in &in_fps_candidates[..in_fps_len] {
                            let _ = in_type.SetUINT64(
                                &MF_MT_FRAME_RATE,
                                (u64::from(try_in_fps) << 32) | 1u64,
                            );
                            match mft.SetInputType(0, &in_type, 0) {
                                Ok(()) => {
                                    last_in_err = None;
                                    break 'in_attempt;
                                }
                                Err(e) => {
                                    last_in_err = Some(e);
                                }
                            }
                        }
                    }
                    if let Some(e) = last_in_err {
                        return Err(format!("MFT SetInputType(NV12 {w_px}x{h_px}) failed: {e}"));
                    }

                    // Re-apply low-latency / 0-B-frame properties AFTER SetOutputType/SetInputType
                    // because NVENC / AMD AMF / Intel QSV MFTs reset session config on SetOutputType!
                    if let Some(ref api) = codec_api {
                        Self::apply_low_latency_props(
                            api,
                            (w_px, h_px),
                            eff_bps,
                            is_hw,
                            chosen_prof,
                            target_codec,
                            explicit_qp_bounds,
                            compression_effort,
                            &mut qp_state,
                            &mut rate_state,
                        );
                    }

                    let mut in_info = MFT_INPUT_STREAM_INFO::default();
                    let _ = mft.GetInputStreamInfo(0, &mut in_info);
                    let in_negotiated_stride = mft
                        .GetInputCurrentType(0)
                        .ok()
                        .and_then(|mt| mt.GetUINT32(&MF_MT_DEFAULT_STRIDE).ok())
                        .map(|u| u as i32)
                        .unwrap_or(w_px as i32);

                    let out_info = mft
                        .GetOutputStreamInfo(0)
                        .map_err(|e| format!("GetOutputStreamInfo failed: {e}"))?;
                    let provides_flags = (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32)
                        | (MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32);
                    let provides_output_samples = is_async || (out_info.dwFlags & provides_flags) != 0;
                    let out_buf_floor =
                        ((w_px as usize).saturating_mul(h_px as usize)).clamp(1024 * 1024, 8 * 1024 * 1024) as u32;
                    let output_buf_size = out_info.cbSize.max(out_buf_floor);

                    let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0);
                    let _ = mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0);
                    Ok(InitializedMftConfig {
                        codec_api,
                        provides_output_samples,
                        output_buf_size,
                        in_cb_size: in_info.cbSize,
                        in_cb_align: in_info.cbAlignment,
                        in_negotiated_stride,
                        chosen_prof,
                        accepted_fps,
                        qp_state,
                        rate_state,
                    })
                };

                let shutdown_candidate_inst = |mut inst: SelectedMftInstance| {
                    let _ = inst.transform.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
                    let _ = inst
                        .transform
                        .ProcessMessage(MFT_MESSAGE_NOTIFY_END_OF_STREAM, 0);
                    let _ = inst
                        .transform
                        .ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
                    if inst.dxgi_manager.take().is_some() {
                        let _ = inst.transform.ProcessMessage(
                            windows::Win32::Media::MediaFoundation::MFT_MESSAGE_SET_D3D_MANAGER,
                            0,
                        );
                    }
                    drop(inst.d3d11_device.take());
                    if let Ok(sh) = inst.transform.cast::<IMFShutdown>() {
                        let _ = sh.Shutdown();
                    }
                    if let Some(act) = inst.activate.take() {
                        let _ = act.ShutdownObject();
                    }
                };

                // Try hardware/sync MFT candidates in display-attached + modern-capability order
                // before falling back to `CLSID_CMS_H264_ENCODER_MFT` (`<=1080p`, with `720p` safety fallback).
                // If an older secondary hardware MFT (e.g. GCN 1.0 `Radeon 520` VCE 1.0 capped at Level 4.1
                // `1080p@30fps`) downgrades `accepted_fps` below the requested high FPS while another GPU MFT
                // (e.g. `Intel UHD Graphics 630` QuickSync) is available, keep probing for a full-FPS GPU MFT!
                let mut selected: Option<SelectedMftInstance> = None;
                let mut selected_winner: Option<CachedMftWinner> = None;
                let mut fallback_capped_hw: Option<SelectedMftInstance> = None;
                let mut fallback_winner: Option<CachedMftWinner> = None;
                let desired_hw_fps = hw_nominal_mft_fps.min(144);

                if prefer_hw_mft {
                    match Self::enumerate_mft_candidates(
                        target_codec,
                        &target_subtype,
                        !target_is_h264,
                    ) {
                        Ok(candidates) => {
                            let cand_count = candidates.len();
                            for (idx, cand) in candidates.into_iter().enumerate() {
                                let MftCandidateEntry {
                                    activate: act,
                                    clsid,
                                    is_sw_cpu,
                                    adapter_luid,
                                    has_display_output,
                                    vendor_id,
                                    adapter_name,
                                    mft_name,
                                } = cand;
                                if selected.is_some() || (is_sw_cpu && fallback_capped_hw.is_some()) {
                                    let _ = act.ShutdownObject();
                                    continue;
                                }
                                if !is_sw_cpu
                                    && win_mft_is_legacy_intel_non_mod16(
                                        &adapter_name,
                                        &mft_name,
                                        orig_even_w,
                                        orig_even_h,
                                    )
                                {
                                    record_mft_warn_once(&format!(
                                        "skipping legacy Intel HW MFT on non-mod-16 {orig_even_w}x{orig_even_h} (name=\"{mft_name}\" adapter=\"{adapter_name}\"); falling back cleanly to avoid hangs/mosaic"
                                    ));
                                    let _ = act.ShutdownObject();
                                    continue;
                                }
                                let mft = match act.ActivateObject::<IMFTransform>() {
                                    Ok(m) => m,
                                    Err(err) => {
                                        record_mft_warn_once(&format!(
                                            "windows MFT ActivateObject failed (name=\"{mft_name}\" adapter=\"{adapter_name}\" clsid={clsid:?} luid={adapter_luid:?}): {err}"
                                        ));
                                        let _ = act.ShutdownObject();
                                        continue;
                                    }
                                };
                                let is_async = mft
                                    .GetAttributes()
                                    .ok()
                                    .and_then(|a| {
                                        a.GetUINT32(
                                            &windows::Win32::Media::MediaFoundation::MF_TRANSFORM_ASYNC,
                                        )
                                        .ok()
                                    })
                                    .unwrap_or(0)
                                    != 0;
                                kuku_proto::record_diag_verbose(
                                    "video.encoder",
                                    &format!(
                                        "probing MFT candidate {idx}/{cand_count} name=\"{mft_name}\" adapter=\"{adapter_name}\" vendor=0x{vendor_id:04x} display_out={has_display_output} async={is_async} sw_cpu={is_sw_cpu}"
                                    ),
                                );
                                let (mut cw, mut ch) = if !is_sw_cpu {
                                    (orig_even_w, orig_even_h)
                                } else {
                                    Self::clamp_cpu_mft_dims_for_mode(
                                        orig_even_w,
                                        orig_even_h,
                                        allow_original_sw,
                                    )
                                };
                                let mut cand_cpu_720p_cap = false;
                                let mut bound_dxgi: Option<(
                                    windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager,
                                    windows::Win32::Graphics::Direct3D11::ID3D11Device,
                                )> = None;
                                let init_res = if is_async
                                    && !is_sw_cpu
                                    && !has_display_output
                                    && adapter_luid.is_some()
                                {
                                    // Headless secondary GPU (e.g. Intel UHD 630 while Tesla P4
                                    // drives VDD): proactively bind a matching-vendor D3D11
                                    // device manager before `init_mft` so the driver does not
                                    // implicitly attach to adapter 0. Unbind & retry cleanly if
                                    // the driver rejects `MFT_MESSAGE_SET_D3D_MANAGER`.
                                    if let Some((mgr, dev)) =
                                        Self::try_bind_mft_dxgi_manager_with_luid(
                                            &act,
                                            &mft,
                                            adapter_luid,
                                            &mft_name,
                                        )
                                    {
                                        bound_dxgi = Some((mgr, dev));
                                    }
                                    match init_mft(&mft, is_async, is_sw_cpu, cw, ch) {
                                        Ok(cfg) => Ok(cfg),
                                        Err(bound_err) => {
                                            if bound_dxgi.take().is_some() {
                                                let _ = mft.ProcessMessage(
                                                    windows::Win32::Media::MediaFoundation::MFT_MESSAGE_SET_D3D_MANAGER,
                                                    0,
                                                );
                                                init_mft(&mft, is_async, is_sw_cpu, cw, ch)
                                            } else {
                                                Err(bound_err)
                                            }
                                        }
                                    }
                                } else {
                                    match init_mft(&mft, is_async, is_sw_cpu, cw, ch) {
                                        Ok(cfg) => Ok(cfg),
                                        Err(first_err) if is_async => {
                                            // Dual-GPU Optimus / AMD Advantage / VDD laptops often require an
                                            // `IMFDXGIDeviceManager` bound to the MFT's target `IDXGIAdapter`
                                            // (`MFT_ENUM_ADAPTER_LUID`) before `SetOutputType` succeeds.
                                            if let Some((mgr, dev)) =
                                                Self::try_bind_mft_dxgi_manager_with_luid(
                                                    &act,
                                                    &mft,
                                                    adapter_luid,
                                                    &mft_name,
                                                )
                                            {
                                                bound_dxgi = Some((mgr, dev));
                                                init_mft(&mft, is_async, is_sw_cpu, cw, ch)
                                            } else {
                                                Err(first_err)
                                            }
                                        }
                                        Err(first_err) if is_sw_cpu && (cw > 1280 || ch > 720) => {
                                            let mut retry_res = Err(first_err);
                                            if allow_original_sw && (cw > 1920 || ch > 1080) {
                                                let (cw1080, ch1080) =
                                                    Self::clamp_cpu_mft_dims(orig_even_w, orig_even_h);
                                                if (cw1080, ch1080) != (cw, ch) {
                                                    match init_mft(&mft, false, true, cw1080, ch1080) {
                                                        Ok(cfg) => {
                                                            cw = cw1080;
                                                            ch = ch1080;
                                                            retry_res = Ok(cfg);
                                                        }
                                                        Err(e1080) => retry_res = Err(e1080),
                                                    }
                                                }
                                            }
                                            if retry_res.is_err() {
                                                let (cw720, ch720) = Self::clamp_cpu_mft_720p_dims(
                                                    orig_even_w,
                                                    orig_even_h,
                                                );
                                                if (cw720, ch720) != (cw, ch) {
                                                    match init_mft(&mft, false, true, cw720, ch720) {
                                                        Ok(cfg) => {
                                                            cw = cw720;
                                                            ch = ch720;
                                                            cand_cpu_720p_cap = true;
                                                            retry_res = Ok(cfg);
                                                        }
                                                        Err(e720) => retry_res = Err(e720),
                                                    }
                                                }
                                            }
                                            retry_res
                                        }
                                        Err(e) => Err(e),
                                    }
                                };
                                match init_res {
                                    Ok(cfg) => {
                                        let (dxgi_manager, d3d11_device) = match bound_dxgi {
                                            Some((m, d)) => (Some(m), Some(d)),
                                            None => (None, None),
                                        };
                                        let winner_meta = (!is_sw_cpu).then(|| CachedMftWinner {
                                            key: mft_candidate_cache_key(clsid, &mft_name),
                                            adapter_luid,
                                        });
                                        let inst = SelectedMftInstance {
                                            transform: mft,
                                            activate: Some(act),
                                            dxgi_manager,
                                            d3d11_device,
                                            is_async_mft: is_async,
                                            is_sw_cpu_mft: is_sw_cpu,
                                            cpu_720p_cap: cand_cpu_720p_cap,
                                            even_w: cw,
                                            even_h: ch,
                                            adapter_name,
                                            mft_name,
                                            cfg,
                                        };
                                        if !is_sw_cpu
                                            && desired_hw_fps > 30
                                            && inst.cfg.accepted_fps < desired_hw_fps
                                        {
                                            kuku_proto::record_diag_verbose(
                                                "video.encoder",
                                                &format!(
                                                    "stashing FPS-capped hardware MFT \"{}\" ({}) at {}fps < {}fps while probing remaining adapters",
                                                    inst.mft_name,
                                                    inst.adapter_name,
                                                    inst.cfg.accepted_fps,
                                                    desired_hw_fps
                                                ),
                                            );
                                            if fallback_capped_hw
                                                .as_ref()
                                                .is_none_or(|prev| {
                                                    inst.cfg.accepted_fps > prev.cfg.accepted_fps
                                                })
                                            {
                                                if let Some(old) = fallback_capped_hw.replace(inst) {
                                                    shutdown_candidate_inst(old);
                                                }
                                                fallback_winner = winner_meta;
                                            } else {
                                                shutdown_candidate_inst(inst);
                                            }
                                        } else {
                                            if let Some(old) = fallback_capped_hw.take() {
                                                shutdown_candidate_inst(old);
                                            }
                                            fallback_winner = None;
                                            selected = Some(inst);
                                            selected_winner = winner_meta;
                                        }
                                    }
                                    Err(err) => {
                                        record_mft_warn_once(&format!(
                                            "windows MFT candidate {idx}/{cand_count} (name=\"{mft_name}\" adapter=\"{adapter_name}\" async={is_async} sw_cpu={is_sw_cpu} {cw}x{ch}) init failed: {err}"
                                        ));
                                        if bound_dxgi.take().is_some() {
                                            let _ = mft.ProcessMessage(
                                                windows::Win32::Media::MediaFoundation::MFT_MESSAGE_SET_D3D_MANAGER,
                                                0,
                                            );
                                        }
                                        if let Ok(sh) = mft.cast::<IMFShutdown>() {
                                            let _ = sh.Shutdown();
                                        }
                                        let _ = act.ShutdownObject();
                                    }
                                }
                            }
                            if selected.is_none() {
                                selected = fallback_capped_hw.take();
                                selected_winner = fallback_winner.take();
                            }
                            if let Ok(mut cache) = mft_winner_cache().write() {
                                if let Some(winner) = selected_winner.take() {
                                    cache.insert(target_codec as u8, winner);
                                } else {
                                    cache.remove(&(target_codec as u8));
                                }
                            }
                            if selected.is_none() {
                                record_mft_warn_once(&format!(
                                    "windows MFT all {cand_count} hw/sync candidates failed for {orig_even_w}x{orig_even_h}; falling back to CPU MFT"
                                ));
                            }
                        }
                        Err(e) => {
                            record_mft_warn_once(&format!(
                                "windows MFT enumerate_mft_candidates({target_codec:?}) failed ({orig_even_w}x{orig_even_h}): {e}"
                            ));
                        }
                    }
                }

                if selected.is_none() && !target_is_h264 {
                    record_mft_warn_once(&format!(
                        "windows hardware MFT unavailable for {target_codec:?} ({orig_even_w}x{orig_even_h}); falling back to H.264"
                    ));
                    return Self::new_internal_with_codec(
                        width,
                        height,
                        fps,
                        bitrate_bps,
                        prefer_hw_mft,
                        explicit_qp_bounds,
                        kuku_proto::VideoFrameCodec::H264AnnexB,
                        compression_effort,
                    );
                }

                let SelectedMftInstance {
                    transform,
                    activate,
                    dxgi_manager,
                    d3d11_device,
                    is_async_mft,
                    is_sw_cpu_mft,
                    cpu_720p_cap,
                    even_w,
                    even_h,
                    adapter_name,
                    mft_name,
                    cfg:
                        InitializedMftConfig {
                            codec_api,
                            provides_output_samples,
                            output_buf_size,
                            in_cb_size,
                            in_cb_align,
                            in_negotiated_stride,
                            chosen_prof,
                            accepted_fps,
                            qp_state: applied_qp_bounds,
                            rate_state: (
                                applied_mean_bps,
                                applied_max_bps,
                                applied_vbv_bytes,
                                applied_quality_pct,
                            ),
                        },
                } = if let Some(ok_inst) = selected {
                    ok_inst
                } else {
                    let create_cpu_mft = || -> Result<IMFTransform, String> {
                        CoCreateInstance(&CLSID_CMS_H264_ENCODER_MFT, None, CLSCTX_INPROC_SERVER)
                            .map_err(|e| format!("CoCreateInstance fallback H264 MFT failed: {e}"))
                    };
                    let mut cpu_mft = create_cpu_mft()?;
                    let (mut cw, mut ch) = Self::clamp_cpu_mft_dims_for_mode(
                        orig_even_w,
                        orig_even_h,
                        allow_original_sw,
                    );
                    let mut fallback_cpu_720p_cap = false;
                    let cfg = match init_mft(&cpu_mft, false, true, cw, ch) {
                        Ok(cfg) => cfg,
                        Err(first_err) if cw > 1280 || ch > 720 => {
                            let mut retry_res = Err(first_err);
                            if allow_original_sw && (cw > 1920 || ch > 1080) {
                                let (cw1080, ch1080) =
                                    Self::clamp_cpu_mft_dims(orig_even_w, orig_even_h);
                                if (cw1080, ch1080) != (cw, ch) {
                                    if let Ok(sh) = cpu_mft.cast::<IMFShutdown>() {
                                        let _ = sh.Shutdown();
                                    }
                                    cpu_mft = create_cpu_mft()?;
                                    cw = cw1080;
                                    ch = ch1080;
                                    retry_res = init_mft(&cpu_mft, false, true, cw, ch);
                                }
                            }
                            if retry_res.is_err() {
                                let (cw720, ch720) =
                                    Self::clamp_cpu_mft_720p_dims(orig_even_w, orig_even_h);
                                if (cw720, ch720) != (cw, ch) {
                                    if let Ok(sh) = cpu_mft.cast::<IMFShutdown>() {
                                        let _ = sh.Shutdown();
                                    }
                                    cpu_mft = create_cpu_mft()?;
                                    cw = cw720;
                                    ch = ch720;
                                    fallback_cpu_720p_cap = true;
                                    retry_res = init_mft(&cpu_mft, false, true, cw, ch);
                                }
                            }
                            retry_res?
                        }
                        Err(e) => return Err(e),
                    };
                    SelectedMftInstance {
                        transform: cpu_mft,
                        activate: None,
                        dxgi_manager: None,
                        d3d11_device: None,
                        is_async_mft: false,
                        is_sw_cpu_mft: true,
                        cpu_720p_cap: fallback_cpu_720p_cap,
                        even_w: cw,
                        even_h: ch,
                        adapter_name: "CPU".into(),
                        mft_name: "Microsoft H264 Encoder MFT".into(),
                        cfg,
                    }
                };

                let eff_bps_clamped = if !is_sw_cpu_mft {
                    hw_bps_clamped
                } else {
                    cpu_bps_clamped
                };

                let (async_event_rx, async_event_stop, async_event_join) = if is_async_mft {
                    transform
                        .cast::<windows::Win32::Media::MediaFoundation::IMFMediaEventGenerator>()
                        .ok()
                        .and_then(|eg| {
                            let (ev_tx, ev_rx) = std::sync::mpsc::channel::<u32>();
                            let stop_flag =
                                std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                            let stop_for_thread = std::sync::Arc::clone(&stop_flag);
                            let send_eg = SendEventGen(eg);
                            std::thread::Builder::new()
                                .name("kuku-mft-ev".into())
                                .spawn(move || {
                                    struct EvComMtaGuard {
                                        active: bool,
                                    }
                                    impl Drop for EvComMtaGuard {
                                        fn drop(&mut self) {
                                            if self.active {
                                                unsafe {
                                                    CoUninitialize();
                                                }
                                            }
                                        }
                                    }
                                    let _com = EvComMtaGuard {
                                        active: CoInitializeEx(None, COINIT_MULTITHREADED).is_ok(),
                                    };
                                    let eg_holder = send_eg;
                                    let block_flags = windows::Win32::Media::MediaFoundation::MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0);
                                    while !stop_for_thread.load(std::sync::atomic::Ordering::Acquire) {
                                        let Ok(ev) = eg_holder.0.GetEvent(block_flags) else {
                                            break;
                                        };
                                        if stop_for_thread.load(std::sync::atomic::Ordering::Acquire) {
                                            break;
                                        }
                                        let et = ev.GetType().unwrap_or(0);
                                        let is_err = et
                                            == windows::Win32::Media::MediaFoundation::MEError.0
                                                as u32;
                                        if ev_tx.send(et).is_err() || is_err {
                                            break;
                                        }
                                    }
                                    drop(eg_holder);
                                })
                                .ok()
                                .map(|handle| (Some(ev_rx), Some(stop_flag), Some(handle)))
                        })
                        .unwrap_or((None, None, None))
                } else {
                    (None, None, None)
                };

                let nv12_bytes = ((even_w as usize) * (even_h as usize) * 3 / 2) as u32;
                let input_alloc_bytes = nv12_bytes.max(in_cb_size);
                let y_plane_bytes = (even_w as usize) * (even_h as usize);
                let align_mask = in_cb_align.max(64).next_power_of_two().saturating_sub(1);
                let mut used_2d_buffer = false;
                let mut initial_buf_pitch = in_negotiated_stride.max(even_w as i32);

                unsafe fn try_mf_create_2d_media_buffer(
                    width: u32,
                    height: u32,
                    fourcc: u32,
                    bottom_up: bool,
                ) -> windows::core::Result<IMFMediaBuffer> {
                    use windows::core::{HRESULT, Interface as _};
                    #[link(name = "kernel32")]
                    unsafe extern "system" {
                        fn GetModuleHandleW(lpModuleName: *const u16) -> *mut core::ffi::c_void;
                        fn LoadLibraryW(lpLibFileName: *const u16) -> *mut core::ffi::c_void;
                        fn GetProcAddress(
                            hModule: *mut core::ffi::c_void,
                            lpProcName: *const i8,
                        ) -> *const core::ffi::c_void;
                    }
                    type FnCreate2D = unsafe extern "system" fn(
                        u32,
                        u32,
                        u32,
                        i32,
                        *mut *mut core::ffi::c_void,
                    ) -> HRESULT;
                    let mfplat_w = windows::core::w!("mfplat.dll");
                    let mut hmod = unsafe { GetModuleHandleW(mfplat_w.as_ptr()) };
                    if hmod.is_null() {
                        hmod = unsafe { LoadLibraryW(mfplat_w.as_ptr()) };
                    }
                    if hmod.is_null() {
                        return Err(windows::core::Error::from_hresult(HRESULT(-2147467263_i32)));
                    }
                    let proc = unsafe { GetProcAddress(hmod, c"MFCreate2DMediaBuffer".as_ptr()) };
                    if proc.is_null() {
                        return Err(windows::core::Error::from_hresult(HRESULT(-2147467263_i32)));
                    }
                    let create_fn: FnCreate2D = unsafe { std::mem::transmute(proc) };
                    let mut raw_ptr: *mut core::ffi::c_void = ptr::null_mut();
                    let hr = unsafe {
                        create_fn(width, height, fourcc, i32::from(bottom_up), &mut raw_ptr)
                    };
                    hr.ok()?;
                    if raw_ptr.is_null() {
                        return Err(windows::core::Error::from_hresult(HRESULT(-2147467261_i32)));
                    }
                    Ok(unsafe { IMFMediaBuffer::from_raw(raw_ptr) })
                }

                let force_1d_aligned_input = super::win_mft_is_legacy_intel_non_mod16(
                    &adapter_name,
                    &mft_name,
                    even_w,
                    even_h,
                );
                if force_1d_aligned_input {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.encoder",
                        &format!(
                            "legacy Intel iGPU non-mod-16 ({even_w}x{even_h}) detected on \"{adapter_name}\"; using 1D aligned input buffer"
                        ),
                    );
                }

                let make_in_pair = |record_layout: &mut Option<(bool, i32)>| -> Result<(IMFSample, IMFMediaBuffer), String> {
                    let b = match if force_1d_aligned_input {
                        Err(windows::core::Error::from_hresult(windows::core::HRESULT(-2147467263_i32)))
                    } else {
                        try_mf_create_2d_media_buffer(
                            even_w,
                            even_h,
                            MFVideoFormat_NV12.data1,
                            false,
                        )
                    } {
                        Ok(buf2d_media) => {
                            let mut locked_pitch = even_w as i32;
                            if let Ok(b2d) = buf2d_media.cast::<IMF2DBuffer>() {
                                let mut scan0: *mut u8 = ptr::null_mut();
                                let mut lp: i32 = 0;
                                if b2d.Lock2D(&mut scan0, &mut lp).is_ok() {
                                    if !scan0.is_null() && lp >= even_w as i32 {
                                        locked_pitch = lp;
                                        let stride = lp as usize;
                                        let total_rows = (even_h as usize) + (even_h as usize) / 2;
                                        let span =
                                            total_rows.saturating_sub(1) * stride + (even_w as usize);
                                        let slice = std::slice::from_raw_parts_mut(scan0, span);
                                        super::prefill_nv12_buffer_neutral(
                                            slice,
                                            stride * (even_h as usize),
                                        );
                                    }
                                    let _ = b2d.Unlock2D();
                                }
                            }
                            if record_layout.is_none() {
                                *record_layout = Some((true, locked_pitch));
                            }
                            buf2d_media
                        }
                        Err(_) => {
                            let b1d = MFCreateAlignedMemoryBuffer(input_alloc_bytes, align_mask)
                                .or_else(|_| MFCreateMemoryBuffer(input_alloc_bytes))
                                .map_err(|e| format!("MFCreateMemoryBuffer pool: {e}"))?;
                            let mut p_raw: *mut u8 = ptr::null_mut();
                            let mut max_l: u32 = 0;
                            if b1d.Lock(&mut p_raw, Some(&mut max_l), None).is_ok() {
                                if !p_raw.is_null() && max_l > 0 {
                                    let slice =
                                        std::slice::from_raw_parts_mut(p_raw, max_l as usize);
                                    super::prefill_nv12_buffer_neutral(slice, y_plane_bytes);
                                }
                                let _ = b1d.Unlock();
                            }
                            if record_layout.is_none() {
                                *record_layout = Some((false, even_w as i32));
                            }
                            b1d
                        }
                    };
                    let s = MFCreateSample().map_err(|e| format!("MFCreateSample pool: {e}"))?;
                    s.AddBuffer(&b).map_err(|e| e.to_string())?;
                    Ok((s, b))
                };
                let mut layout_probe: Option<(bool, i32)> = None;
                let mut input_ring = Vec::with_capacity(WIN_MFT_INPUT_RING_LEN);
                for _ in 0..WIN_MFT_INPUT_RING_LEN {
                    input_ring.push(make_in_pair(&mut layout_probe)?);
                }
                if let Some((is_2d, pitch_px)) = layout_probe {
                    used_2d_buffer = is_2d;
                    initial_buf_pitch = pitch_px;
                }
                let reusable_out_sample = if provides_output_samples {
                    None
                } else {
                    let s = MFCreateSample().map_err(|e| e.to_string())?;
                    let b = MFCreateMemoryBuffer(output_buf_size).map_err(|e| e.to_string())?;
                    s.AddBuffer(&b).map_err(|e| e.to_string())?;
                    Some(s)
                };

                static LAST_LOGGED_WIN_ENC_SIG: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let enc_sig = (1u64 << 63)
                    | (u64::from(target_codec as u8) << 52)
                    | (u64::from(used_2d_buffer) << 50)
                    | (u64::from(is_async_mft) << 49)
                    | (u64::from(is_sw_cpu_mft) << 48)
                    | (u64::from(chosen_prof & 0xFFFF) << 32)
                    | (u64::from(even_h & 0xFFFF) << 16)
                    | u64::from(even_w & 0xFFFF);
                if LAST_LOGGED_WIN_ENC_SIG.swap(enc_sig, std::sync::atomic::Ordering::Relaxed)
                    != enc_sig
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.encoder",
                        &format!(
                            "windows MFT ready codec={target_codec:?} name=\"{mft_name}\" adapter=\"{adapter_name}\" hw_async={is_async_mft} sw_cpu={is_sw_cpu_mft} prof={chosen_prof} {even_w}x{even_h}@{accepted_fps}fps bps={eff_bps_clamped} in_buf={} pitch={initial_buf_pitch} cb_size={in_cb_size} align={in_cb_align}",
                            if used_2d_buffer { "2d" } else { "1d" }
                        ),
                    );
                }

                let mut cached_sps = Vec::new();
                let mut cached_pps = Vec::new();
                let mut cached_seq_header = Vec::new();
                if let Ok(cur_out) = transform.GetOutputCurrentType(0) {
                    Self::cache_sequence_header_from_media_type(
                        &cur_out,
                        target_codec,
                        &mut cached_sps,
                        &mut cached_pps,
                        &mut cached_seq_header,
                    );
                }

                let last_rc_prop_update_at =
                    codec_api.as_ref().map(|_| std::time::Instant::now());

                let final_explicit_qp_bounds = if is_sw_cpu_mft {
                    sw_explicit_qp_bounds
                } else {
                    explicit_qp_bounds
                };

                Ok(Self {
                    transform,
                    activate,
                    codec_api,
                    dxgi_manager,
                    _d3d11_device: d3d11_device,
                    async_event_rx,
                    async_event_stop,
                    async_event_join,
                    is_async_mft,
                    is_sw_cpu_mft,
                    is_intel_qsv: !is_sw_cpu_mft
                        && super::win_mft_is_intel_qsv(&mft_name, &adapter_name),
                    hw_cooldown_fallback: is_sw_cpu_mft
                        && !prefer_hw_mft
                        && crate::net_profile::active_network_profile().win_prefer_hw_mft,
                    cpu_720p_cap,
                    initialized_original_sw: is_sw_cpu_mft
                        && final_explicit_qp_bounds.is_some_and(|(qmin, _)| qmin <= 14),
                    auto_bps_sw_floor,
                    pending_sw_original_reinit: false,
                    configured_fps: accepted_fps,
                    pending_high_fps_reinit: false,
                    reinit_attempted_high_fps: !is_sw_cpu_mft && fps > 60 && accepted_fps <= 60,
                    is_shut_down: false,
                    provides_output_samples,
                    input_ring,
                    ring_write_cursor: 0,
                    input_alloc_bytes,
                    strided_nv12_scratch: Vec::new(),
                    reusable_out_sample,
                    active_codec: target_codec,
                    cached_sps,
                    cached_pps,
                    cached_seq_header,
                    pending_outputs: std::collections::VecDeque::with_capacity(8),
                    staging_incomplete_au: None,
                    last_output_pts_100ns: None,
                    saw_multi_slice_au: false,
                    need_input_credits: 0,
                    pending_have_output_credits: 0,
                    pending_async_me_error: false,
                    async_empty_streak: 0,
                    sync_empty_streak: 0,
                    has_emitted_any_frame: false,
                    pending_force_idr: true,
                    awaiting_forced_kf_output: true,
                    forced_kf_latched: false,
                    applied_qp_bounds,
                    applied_mean_bps,
                    applied_max_bps,
                    applied_vbv_bytes,
                    applied_quality_pct,
                    static_refinement_active: false,
                    compression_effort,
                    last_rc_prop_update_at,
                    explicit_qp_bounds: final_explicit_qp_bounds,
                    chosen_prof,
                    width: even_w,
                    height: even_h,
                    fps: if !is_sw_cpu_mft {
                        hw_runtime_fps
                    } else {
                        cpu_runtime_fps
                    },
                    bitrate_bps: eff_bps_clamped,
                    frame_index: 0,
                    next_pts_100ns: 0,
                    created_at: std::time::Instant::now(),
                    last_encode_at: None,
                })
            }
        }

        unsafe fn try_bind_mft_dxgi_manager_with_luid(
            act: &IMFActivate,
            mft: &IMFTransform,
            known_luid: Option<u64>,
            mft_name: &str,
        ) -> Option<(
            windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager,
            windows::Win32::Graphics::Direct3D11::ID3D11Device,
        )> {
            use windows::Win32::Foundation::HMODULE;
            use windows::Win32::Graphics::Direct3D::{
                D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN,
            };
            use windows::Win32::Graphics::Direct3D11::{
                D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                D3D11_CREATE_DEVICE_VIDEO_SUPPORT, D3D11_SDK_VERSION, ID3D11Device,
                ID3D11Multithread,
            };
            use windows::Win32::Graphics::Dxgi::{
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIAdapter, IDXGIFactory1,
            };
            use windows::Win32::Media::MediaFoundation::{
                MFCreateDXGIDeviceManager, MFT_ENUM_ADAPTER_LUID, MFT_MESSAGE_SET_D3D_MANAGER,
            };

            unsafe {
                let expected_vid = super::win_mft_expected_vendor_id(mft_name);
                let target_luid = if expected_vid.is_some() {
                    known_luid
                } else {
                    known_luid.or_else(|| act.GetUINT64(&MFT_ENUM_ADAPTER_LUID).ok())
                };
                let mut matched_adapter: Option<IDXGIAdapter> = None;
                let mut vendor_fallback_adapter: Option<(bool, IDXGIAdapter)> = None;
                if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
                    let mut idx = 0u32;
                    while let Ok(ad1) = factory.EnumAdapters1(idx) {
                        idx += 1;
                        let Ok(desc) = ad1.GetDesc1() else {
                            continue;
                        };
                        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                            continue;
                        }
                        let end_pos = desc
                            .Description
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(desc.Description.len());
                        let ad_name =
                            String::from_utf16_lossy(&desc.Description[..end_pos]).trim().to_owned();
                        let name_mismatch =
                            super::win_mft_is_vendor_mismatch_global_fallback(mft_name, &ad_name);
                        let vid_mismatch = expected_vid.is_some()
                            && desc.VendorId != 0
                            && expected_vid != Some(desc.VendorId);
                        if let Some(luid_u64) = target_luid {
                            let low = (luid_u64 & 0xFFFF_FFFF) as u32;
                            let high = (luid_u64 >> 32) as i32;
                            if desc.AdapterLuid.LowPart == low
                                && desc.AdapterLuid.HighPart == high
                                && !name_mismatch
                                && !vid_mismatch
                            {
                                matched_adapter = ad1.cast::<IDXGIAdapter>().ok();
                                break;
                            }
                        }
                        if expected_vid == Some(desc.VendorId) && !name_mismatch {
                            let has_disp = ad1.EnumOutputs(0).is_ok();
                            let should_replace = match &vendor_fallback_adapter {
                                None => true,
                                Some((prev_disp, _)) => has_disp && !*prev_disp,
                            };
                            if should_replace && let Ok(ad) = ad1.cast::<IDXGIAdapter>() {
                                vendor_fallback_adapter = Some((has_disp, ad));
                            }
                        }
                    }
                }
                if matched_adapter.is_none() && expected_vid.is_some() {
                    if let Some((_, ad)) = vendor_fallback_adapter {
                        matched_adapter = Some(ad);
                    } else {
                        // Never fall through to `D3D_DRIVER_TYPE_HARDWARE` (DXGI adapter 0) when
                        // the MFT requires a specific GPU vendor that was not matched.
                        return None;
                    }
                }
                let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
                let mut dev_opt: Option<ID3D11Device> = None;
                let driver_type = if matched_adapter.is_some() {
                    D3D_DRIVER_TYPE_UNKNOWN
                } else {
                    D3D_DRIVER_TYPE_HARDWARE
                };
                if D3D11CreateDevice(
                    matched_adapter.as_ref(),
                    driver_type,
                    HMODULE::default(),
                    flags,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev_opt),
                    None,
                    None,
                )
                .is_err()
                {
                    return None;
                }
                let dev = dev_opt?;
                if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
                    let _ = mt.SetMultithreadProtected(true);
                }
                let mut reset_token: u32 = 0;
                let mut mgr_opt: Option<
                    windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager,
                > = None;
                MFCreateDXGIDeviceManager(&mut reset_token, &mut mgr_opt).ok()?;
                let mgr = mgr_opt?;
                mgr.ResetDevice(&dev, reset_token).ok()?;
                let mgr_unk: windows::core::IUnknown = mgr.cast().ok()?;
                mft.ProcessMessage(MFT_MESSAGE_SET_D3D_MANAGER, mgr_unk.as_raw() as usize)
                    .ok()?;
                Some((mgr, dev))
            }
        }

        unsafe fn read_activate_friendly_name(act: &IMFActivate) -> String {
            let mut pwstr = PWSTR::null();
            let mut cch: u32 = 0;
            unsafe {
                if act
                    .GetAllocatedString(&MFT_FRIENDLY_NAME_Attribute, &mut pwstr, &mut cch)
                    .is_ok()
                    && !pwstr.is_null()
                {
                    let slice = std::slice::from_raw_parts(pwstr.0, cch as usize);
                    let s = String::from_utf16_lossy(slice).trim().to_owned();
                    CoTaskMemFree(Some(pwstr.0.cast_const().cast()));
                    if !s.is_empty() {
                        return s;
                    }
                }
            }
            "Unknown MFT".into()
        }

        /// ABI-frozen `MFT_ENUM_HARDWARE_URL_Attribute` GUID from Windows `mfapi.h`.
        const MFT_ENUM_HARDWARE_URL_ATTR: GUID =
            GUID::from_u128(0x2fb866ac_b078_4942_ab6c_003d05cda674);

        unsafe fn is_genuine_hw_mft_activate(
            act: &IMFActivate,
            adapter_luid: Option<u64>,
            clsid: Option<GUID>,
            mft_name: &str,
        ) -> bool {
            use windows::Win32::Media::MediaFoundation::MFT_ENUM_ADAPTER_LUID;
            if clsid == Some(CLSID_CMS_H264_ENCODER_MFT)
                || super::is_known_microsoft_sw_encoder_name(mft_name)
            {
                return false;
            }
            adapter_luid.is_some()
                || unsafe { act.GetUINT64(&MFT_ENUM_ADAPTER_LUID).is_ok() }
                || unsafe { act.GetStringLength(&Self::MFT_ENUM_HARDWARE_URL_ATTR).is_ok() }
        }

        unsafe fn has_hw_mft_for_subtype(subtype: &GUID) -> bool {
            use windows::Win32::Graphics::Dxgi::{
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
            };
            use windows::Win32::Media::MediaFoundation::{
                MFT_ENUM_FLAG, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
            };
            let mut has_hw_adapter = false;
            if let Ok(factory) = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() } {
                let mut ad_idx = 0u32;
                while let Ok(ad1) = unsafe { factory.EnumAdapters1(ad_idx) } {
                    ad_idx += 1;
                    if let Ok(desc) = unsafe { ad1.GetDesc1() }
                        && (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) == 0
                    {
                        has_hw_adapter = true;
                        break;
                    }
                }
            }
            if !has_hw_adapter {
                return false;
            }
            let out_reg = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: *subtype,
            };
            let flags = MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0);
            let mut activates_ptr: *mut Option<IMFActivate> = ptr::null_mut();
            let mut count: u32 = 0;
            let res = unsafe {
                MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    None,
                    Some(&out_reg as *const MFT_REGISTER_TYPE_INFO),
                    &mut activates_ptr,
                    &mut count,
                )
            };
            let mut found = false;
            if res.is_ok() && !activates_ptr.is_null() {
                unsafe {
                    if count > 0 {
                        let slice = std::slice::from_raw_parts_mut(activates_ptr, count as usize);
                        for item in slice.iter_mut() {
                            if let Some(act) = item.take() {
                                if !found {
                                    let clsid = act.GetGUID(&MFT_TRANSFORM_CLSID_Attribute).ok();
                                    let mft_name = Self::read_activate_friendly_name(&act);
                                    if Self::is_genuine_hw_mft_activate(&act, None, clsid, &mft_name)
                                        && let Ok(mft) = act.ActivateObject::<IMFTransform>()
                                    {
                                        found = true;
                                        if let Ok(sh) = mft.cast::<IMFShutdown>() {
                                            let _ = sh.Shutdown();
                                        }
                                    }
                                }
                                let _ = act.ShutdownObject();
                            }
                        }
                    }
                    CoTaskMemFree(Some(activates_ptr.cast_const().cast()));
                }
            }
            found
        }

        unsafe fn enumerate_mft_candidates(
            target_codec: kuku_proto::VideoFrameCodec,
            subtype: &GUID,
            hw_only: bool,
        ) -> Result<Vec<MftCandidateEntry>, String> {
            use windows::Win32::Graphics::Dxgi::{
                CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1,
            };
            use windows::Win32::Media::MediaFoundation::{
                IMFAttributes, MFCreateAttributes, MFT_ENUM_ADAPTER_LUID, MFT_ENUM_FLAG,
                MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE, MFT_ENUM_FLAG_SORTANDFILTER,
            };
            unsafe fn try_mft_enum2(
                category: windows::core::GUID,
                flags: MFT_ENUM_FLAG,
                output_type: *const MFT_REGISTER_TYPE_INFO,
                attributes: &IMFAttributes,
                activates_out: *mut *mut Option<IMFActivate>,
                count_out: *mut u32,
            ) -> bool {
                use windows::core::{GUID, HRESULT, Interface as _};
                #[link(name = "kernel32")]
                unsafe extern "system" {
                    fn GetModuleHandleW(lpModuleName: *const u16) -> *mut core::ffi::c_void;
                    fn GetProcAddress(
                        hModule: *mut core::ffi::c_void,
                        lpProcName: *const i8,
                    ) -> *const core::ffi::c_void;
                }
                type FnMftEnum2 = unsafe extern "system" fn(
                    GUID,
                    u32,
                    *const MFT_REGISTER_TYPE_INFO,
                    *const MFT_REGISTER_TYPE_INFO,
                    *mut core::ffi::c_void,
                    *mut *mut *mut core::ffi::c_void,
                    *mut u32,
                ) -> HRESULT;
                let hmod = unsafe { GetModuleHandleW(windows::core::w!("mfplat.dll").as_ptr()) };
                if hmod.is_null() {
                    return false;
                }
                let proc = unsafe { GetProcAddress(hmod, c"MFTEnum2".as_ptr()) };
                if proc.is_null() {
                    return false;
                }
                let enum2_fn: FnMftEnum2 = unsafe { std::mem::transmute(proc) };
                unsafe {
                    enum2_fn(
                        category,
                        flags.0 as u32,
                        ptr::null(),
                        output_type,
                        attributes.as_raw(),
                        activates_out.cast(),
                        count_out,
                    )
                    .is_ok()
                }
            }
            let out_reg = MFT_REGISTER_TYPE_INFO {
                guidMajorType: MFMediaType_Video,
                guidSubtype: *subtype,
            };
            unsafe {
                let flags = if hw_only {
                    MFT_ENUM_FLAG(MFT_ENUM_FLAG_HARDWARE.0 | MFT_ENUM_FLAG_SORTANDFILTER.0)
                } else {
                    MFT_ENUM_FLAG(
                        MFT_ENUM_FLAG_HARDWARE.0
                            | MFT_ENUM_FLAG_ASYNCMFT.0
                            | MFT_ENUM_FLAG_SYNCMFT.0
                            | MFT_ENUM_FLAG_SORTANDFILTER.0,
                    )
                };
                let mut adapter_meta: Vec<(u64, bool, u32, String)> = Vec::new();
                if let Ok(factory) = CreateDXGIFactory1::<IDXGIFactory1>() {
                    let mut ad_idx = 0u32;
                    while let Ok(ad1) = factory.EnumAdapters1(ad_idx) {
                        ad_idx += 1;
                        let Ok(desc) = ad1.GetDesc1() else {
                            continue;
                        };
                        if (desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                            continue;
                        }
                        let luid_u64 = ((desc.AdapterLuid.HighPart as u32 as u64) << 32)
                            | u64::from(desc.AdapterLuid.LowPart);
                        let has_display_output = ad1.EnumOutputs(0).is_ok();
                        let end_pos = desc
                            .Description
                            .iter()
                            .position(|&c| c == 0)
                            .unwrap_or(desc.Description.len());
                        let ad_name =
                            String::from_utf16_lossy(&desc.Description[..end_pos]).trim().to_owned();
                        adapter_meta.push((luid_u64, has_display_output, desc.VendorId, ad_name));
                    }
                }

                let mut candidates: Vec<MftCandidateEntry> = Vec::new();
                let mut seen: Vec<(Option<GUID>, Option<u64>)> = Vec::new();
                let mut collect_activates = |activates_ptr: *mut Option<IMFActivate>,
                                             count: u32,
                                             adapter_luid: Option<u64>| {
                    if activates_ptr.is_null() || count == 0 {
                        if !activates_ptr.is_null() {
                            CoTaskMemFree(Some(activates_ptr.cast_const().cast()));
                        }
                        return;
                    }
                    let slice = std::slice::from_raw_parts_mut(activates_ptr, count as usize);
                    for item in slice.iter_mut() {
                        if let Some(act) = item.take() {
                            let clsid = act.GetGUID(&MFT_TRANSFORM_CLSID_Attribute).ok();
                            let mft_name = Self::read_activate_friendly_name(&act);
                            let raw_luid = act.GetUINT64(&MFT_ENUM_ADAPTER_LUID).ok();
                            let eff_luid = super::win_mft_resolve_effective_adapter_luid(
                                &mft_name,
                                raw_luid,
                                adapter_luid,
                                &adapter_meta,
                            );
                            if seen.contains(&(clsid, eff_luid)) {
                                let _ = act.ShutdownObject();
                                continue;
                            }
                            seen.push((clsid, eff_luid));
                            let (has_display_output, vendor_id, adapter_name) = eff_luid
                                .and_then(|l| {
                                    adapter_meta
                                        .iter()
                                        .find(|(al, _, _, _)| *al == l)
                                        .map(|(_, disp, vid, name)| (*disp, *vid, name.clone()))
                                })
                                .unwrap_or_else(|| (false, 0, "Global".to_owned()));
                            let is_hw_mft = Self::is_genuine_hw_mft_activate(
                                &act,
                                eff_luid,
                                clsid,
                                &mft_name,
                            );
                            let is_sw_cpu = !is_hw_mft;
                            if hw_only && is_sw_cpu {
                                let _ = act.ShutdownObject();
                                continue;
                            }
                            candidates.push(MftCandidateEntry {
                                activate: act,
                                clsid,
                                is_sw_cpu,
                                adapter_luid: eff_luid,
                                has_display_output,
                                vendor_id,
                                adapter_name,
                                mft_name,
                            });
                        }
                    }
                    CoTaskMemFree(Some(activates_ptr.cast_const().cast()));
                };

                // 1. Adapter-scoped `MFTEnum2` pass across all hardware DXGI adapters so an
                //    `E_UNEXPECTED` (`0x8000FFFF`) `ActivateObject` failure on one GPU/VDD adapter
                //    never prevents Intel QSV / AMD AMF / secondary NVENC MFTs from activating.
                for &(luid_u64, _, _, _) in &adapter_meta {
                    let mut attrs_opt: Option<IMFAttributes> = None;
                    if MFCreateAttributes(&mut attrs_opt, 1).is_ok()
                        && let Some(attrs) = attrs_opt
                        && attrs.SetUINT64(&MFT_ENUM_ADAPTER_LUID, luid_u64).is_ok()
                    {
                        let mut ptr2: *mut Option<IMFActivate> = ptr::null_mut();
                        let mut cnt2: u32 = 0;
                        if try_mft_enum2(
                            MFT_CATEGORY_VIDEO_ENCODER,
                            flags,
                            &out_reg as *const MFT_REGISTER_TYPE_INFO,
                            &attrs,
                            &mut ptr2,
                            &mut cnt2,
                        ) {
                            collect_activates(ptr2, cnt2, Some(luid_u64));
                        }
                    }
                }

                // 2. Global `MFTEnumEx` pass for any remaining non-adapter-scoped hardware/sync MFTs.
                let mut activates_ptr: *mut Option<IMFActivate> = ptr::null_mut();
                let mut count: u32 = 0;
                let enum_ex_res = MFTEnumEx(
                    MFT_CATEGORY_VIDEO_ENCODER,
                    flags,
                    None,
                    Some(&out_reg as *const MFT_REGISTER_TYPE_INFO),
                    &mut activates_ptr,
                    &mut count,
                );
                if let Err(e) = enum_ex_res {
                    if candidates.is_empty() {
                        return Err(format!("MFTEnumEx failed: {}", e));
                    }
                } else {
                    collect_activates(activates_ptr, count, None);
                }

                // Prioritize (before calling `ActivateObject` lazily):
                // 0) Cached winning hardware MFT (`clsid`/`name` + `adapter_luid`) for this codec
                // 1) Hardware MFTs ahead of Software CPU fallback
                // 2) User-pinned adapter (`HostVideoEncoderPreference.adapter_key` / env override)
                // 3) Display-attached GPUs (`has_display_output == true`, e.g. `Intel UHD 630`
                //    driving `display-0`) ahead of headless secondary OEM cards (e.g. `Radeon 520`)
                // 4) Modern NVENC (`0x10DE`) / Intel QuickSync (`0x8086`) / AMD (`0x1002`)
                let cached_winner = mft_winner_cache()
                    .read()
                    .ok()
                    .and_then(|g| g.get(&(target_codec as u8)).cloned());
                let pref_luid = {
                    let pref = crate::win_enc::active_win_encoder_preference();
                    if pref.adapter_key.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                        let hw_ads = crate::win_enc::dxgi_adapters::enumerate_hardware_adapters();
                        crate::win_enc::resolve_preferred_adapter_luid(
                            &hw_ads,
                            pref.adapter_key.as_deref(),
                        )
                    } else {
                        None
                    }
                };
                candidates.sort_by_key(|c| {
                    let is_cached_winner = cached_winner.as_ref().is_some_and(|w| {
                        w.adapter_luid == c.adapter_luid
                            && w.key == mft_candidate_cache_key(c.clsid, &c.mft_name)
                    });
                    let cache_rank = u8::from(!is_cached_winner);
                    let pref_rank = match pref_luid {
                        Some(target) => u8::from(c.adapter_luid != Some(target)),
                        None => 0u8,
                    };
                    let display_rank = u8::from(!c.has_display_output);
                    let vendor_rank = match c.vendor_id {
                        0x10DE => 0u8,
                        0x8086 => 1u8,
                        0x1002 => 2u8,
                        _ => 3u8,
                    };
                    (cache_rank, c.is_sw_cpu, pref_rank, display_rank, vendor_rank)
                });
                if candidates.is_empty() {
                    Err("No matching MFT candidates enumerated".into())
                } else {
                    Ok(candidates)
                }
            }
        }

        pub fn dimensions(&self) -> (u32, u32) {
            (self.width, self.height)
        }

        pub fn bitrate_bps(&self) -> u32 {
            self.bitrate_bps
        }

        pub fn fps(&self) -> u32 {
            self.fps
        }

        pub fn explicit_qp_u8(&self) -> Option<(u8, u8)> {
            self.explicit_qp_bounds
                .map(|(lo, hi)| (lo.min(51) as u8, hi.min(51) as u8))
        }

        pub const fn supports_hevc() -> bool {
            false
        }

        pub fn probe_mft_supported_wire_codecs() -> Vec<kuku_proto::VideoFrameCodec> {
            static PROBE_CACHE: std::sync::OnceLock<Vec<kuku_proto::VideoFrameCodec>> =
                std::sync::OnceLock::new();
            let mut codecs = PROBE_CACHE
                .get_or_init(|| {
                    use kuku_proto::VideoFrameCodec;
                    // Run COM MTA + Media Foundation probing on a dedicated short-lived worker
                    // thread so the caller thread (notably the Tauri/tao Windows main UI thread)
                    // is never initialized as MTA before `OleInitialize(STA)`.
                    struct ProbeComMtaGuard {
                        active: bool,
                    }
                    impl Drop for ProbeComMtaGuard {
                        fn drop(&mut self) {
                            if self.active {
                                unsafe {
                                    CoUninitialize();
                                }
                            }
                        }
                    }
                    let mut out = std::thread::Builder::new()
                        .name("kuku-mf-codec-probe".into())
                        .spawn(|| {
                            let mut hw_codecs = Vec::with_capacity(3);
                            unsafe {
                                let _com = ProbeComMtaGuard {
                                    active: CoInitializeEx(None, COINIT_MULTITHREADED).is_ok(),
                                };
                                if MFStartup(MF_VERSION, 0).is_ok() {
                                    {
                                        for codec in [
                                            VideoFrameCodec::Av1,
                                            VideoFrameCodec::HevcAnnexB,
                                            VideoFrameCodec::Vp9,
                                        ] {
                                            let subtype = mf_subtype_for_wire_codec(codec);
                                            if Self::has_hw_mft_for_subtype(&subtype) {
                                                hw_codecs.push(codec);
                                            }
                                        }
                                    }
                                    let _ = MFShutdown();
                                }
                            }
                            hw_codecs
                        })
                        .ok()
                        .and_then(|handle| handle.join().ok())
                        .unwrap_or_default();
                    out.push(VideoFrameCodec::H264AnnexB);
                    out
                })
                .clone();
            codecs.retain(|&c| !is_runtime_demoted_hw_codec(c));
            codecs
        }

        pub fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
            self.active_codec
        }

        pub fn is_hevc(&self) -> bool {
            self.active_codec == kuku_proto::VideoFrameCodec::HevcAnnexB
        }

        pub fn is_hardware_accelerated(&self) -> bool {
            !self.is_sw_cpu_mft
        }

        pub fn set_bitrate(&mut self, bitrate_bps: u32) {
            let allow_original_sw =
                self.explicit_qp_bounds.is_some_and(|(qmin, _)| qmin <= 10);
            let (_, _, clamped) = super::compute_win_mft_ceilings_for_mode(
                self.is_sw_cpu_mft,
                allow_original_sw,
                self.fps,
                bitrate_bps,
            );
            let allow_rc_pulse = self.static_refinement_active && !self.is_intel_qsv;
            let elapsed_ms = self
                .last_rc_prop_update_at
                .map(|t| t.elapsed().as_millis() as u64)
                .unwrap_or(u64::MAX);
            if !allow_rc_pulse
                && !super::win_mft_should_apply_dynamic_bitrate_change(
                    self.is_intel_qsv,
                    self.is_hevc(),
                    self.bitrate_bps,
                    clamped,
                    elapsed_ms,
                )
            {
                return;
            }
            self.bitrate_bps = clamped;
            if let Some(ref api) = self.codec_api {
                let prev_props = (
                    self.applied_qp_bounds,
                    self.applied_mean_bps,
                    self.applied_max_bps,
                    self.applied_vbv_bytes,
                    self.applied_quality_pct,
                );
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    Self::apply_rate_and_qp_props(
                        api,
                        (self.width, self.height),
                        clamped,
                        !self.is_sw_cpu_mft,
                        self.auto_bps_sw_floor,
                        self.active_codec,
                        self.explicit_qp_bounds,
                        allow_rc_pulse,
                        &mut self.applied_qp_bounds,
                        (
                            &mut self.applied_mean_bps,
                            &mut self.applied_max_bps,
                            &mut self.applied_vbv_bytes,
                            &mut self.applied_quality_pct,
                        ),
                    );
                }
                let next_props = (
                    self.applied_qp_bounds,
                    self.applied_mean_bps,
                    self.applied_max_bps,
                    self.applied_vbv_bytes,
                    self.applied_quality_pct,
                );
                if next_props != prev_props {
                    self.last_rc_prop_update_at = Some(std::time::Instant::now());
                }
            }
        }

        pub fn set_fps(&mut self, fps: u32) {
            let allow_original_sw =
                self.explicit_qp_bounds.is_some_and(|(qmin, _)| qmin <= 10);
            let (_, runtime_fps, _) = super::compute_win_mft_ceilings_for_mode(
                self.is_sw_cpu_mft,
                allow_original_sw,
                fps,
                self.bitrate_bps,
            );
            if super::should_reinit_win_mft_for_fps(
                self.is_sw_cpu_mft,
                self.configured_fps,
                runtime_fps,
                self.reinit_attempted_high_fps,
            ) {
                self.pending_high_fps_reinit = true;
                self.reinit_attempted_high_fps = true;
            }
            self.fps = runtime_fps;
        }

        pub(crate) fn is_warming_up(&self) -> bool {
            !self.has_emitted_any_frame
        }

        pub fn set_quality_bounds(&mut self, qp_min: u8, qp_max: u8) {
            self.set_quality_bounds_for_step(qp_min, qp_max, false);
        }

        pub fn set_quality_bounds_for_step(
            &mut self,
            qp_min: u8,
            qp_max: u8,
            is_static_refinement: bool,
        ) {
            let raw_qmin = u32::from(qp_min).clamp(10, 36);
            let raw_qmax = u32::from(qp_max).clamp(raw_qmin + 4, 48);
            self.explicit_qp_bounds = Some((raw_qmin, raw_qmax));
            let qmin = super::effective_win_cpu_qp_min(
                raw_qmin,
                !self.is_sw_cpu_mft,
                self.explicit_qp_bounds,
            );
            let (_, auto_qmax, _) =
                super::calc_h264_q_values(self.width, self.height, self.bitrate_bps);
            let is_hw_mft = !self.is_sw_cpu_mft;
            let allow_rc_pulse = is_static_refinement && !self.is_intel_qsv;
            let qmax = super::effective_win_hw_qp_max_for_step(
                raw_qmax,
                auto_qmax,
                is_hw_mft,
                qmin,
                self.bitrate_bps,
                allow_rc_pulse,
            );
            if self.is_sw_cpu_mft {
                let want_original_sw = raw_qmin <= 14;
                if want_original_sw != self.initialized_original_sw {
                    self.pending_sw_original_reinit = true;
                }
            }
            let prev_allow_rc_pulse = self.static_refinement_active && !self.is_intel_qsv;
            let static_refinement_changed = prev_allow_rc_pulse != allow_rc_pulse;
            self.static_refinement_active = is_static_refinement;
            if !static_refinement_changed
                && self.applied_qp_bounds == (qmin, qmax)
                && self.applied_mean_bps != 0
            {
                return;
            }
            if let Some(ref api) = self.codec_api {
                let prev_props = (
                    self.applied_qp_bounds,
                    self.applied_mean_bps,
                    self.applied_max_bps,
                    self.applied_vbv_bytes,
                    self.applied_quality_pct,
                );
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    Self::apply_rate_and_qp_props(
                        api,
                        (self.width, self.height),
                        self.bitrate_bps,
                        is_hw_mft,
                        self.auto_bps_sw_floor,
                        self.active_codec,
                        self.explicit_qp_bounds,
                        allow_rc_pulse,
                        &mut self.applied_qp_bounds,
                        (
                            &mut self.applied_mean_bps,
                            &mut self.applied_max_bps,
                            &mut self.applied_vbv_bytes,
                            &mut self.applied_quality_pct,
                        ),
                    );
                }
                let next_props = (
                    self.applied_qp_bounds,
                    self.applied_mean_bps,
                    self.applied_max_bps,
                    self.applied_vbv_bytes,
                    self.applied_quality_pct,
                );
                if next_props != prev_props {
                    self.last_rc_prop_update_at = Some(std::time::Instant::now());
                }
            }
        }

        pub fn encode_iosurface(
            &mut self,
            _surface_id: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("IOSurface zero-copy encode is macOS-only".into())
        }

        pub fn encode_iosurface_scaled(
            &mut self,
            _surface_id: u32,
            _max_short_edge_px: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("IOSurface zero-copy encode is macOS-only".into())
        }

        fn push_encoded_unit(&mut self, annex_b: Vec<u8>, is_kf: bool) {
            if is_kf {
                self.pending_outputs.clear();
                self.awaiting_forced_kf_output = false;
            }
            self.pending_outputs.push_back((annex_b, is_kf));
        }

        fn next_input_ring_slot(&mut self) -> Option<usize> {
            let len = self.input_ring.len();
            if len == 0 {
                return None;
            }
            let slot = self.ring_write_cursor % len;
            self.ring_write_cursor = (self.ring_write_cursor + 1) % len;
            Some(slot)
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn write_input_source_into_mft_buffer(
            in_buf: &IMFMediaBuffer,
            input: MftInputSource<'_>,
            even_w: u32,
            even_h: u32,
            input_alloc_bytes: u32,
            strided_scratch: &mut Vec<u8>,
        ) -> Result<(), String> {
            unsafe {
                match input {
                    MftInputSource::Rgba { rgba, src_w, src_h } => {
                        Self::write_rgba_into_mft_input_buffer(
                            in_buf,
                            rgba,
                            src_w,
                            src_h,
                            even_w,
                            even_h,
                            input_alloc_bytes,
                            strided_scratch,
                        )
                    }
                    MftInputSource::Nv12 { nv12, src_w, src_h } => {
                        Self::write_nv12_into_mft_input_buffer(
                            in_buf,
                            nv12,
                            src_w,
                            src_h,
                            even_w,
                            even_h,
                            input_alloc_bytes,
                            strided_scratch,
                        )
                    }
                }
            }
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn write_nv12_into_mft_input_buffer(
            in_buf: &IMFMediaBuffer,
            nv12: &[u8],
            src_w: u32,
            src_h: u32,
            even_w: u32,
            even_h: u32,
            input_alloc_bytes: u32,
            strided_scratch: &mut Vec<u8>,
        ) -> Result<(), String> {
            let sw = src_w as usize;
            let sh = src_h as usize;
            let ew = even_w as usize;
            let eh = even_h as usize;
            let src_y_len = sw
                .checked_mul(sh)
                .ok_or_else(|| "source NV12 size overflow".to_owned())?;
            let src_total_len = src_y_len
                .checked_add(src_y_len / 2)
                .ok_or_else(|| "source NV12 total overflow".to_owned())?;
            if nv12.len() < src_total_len {
                return Err("NV12 input shorter than expected dimensions".into());
            }
            let nv12_len = ew * eh * 3 / 2;
            let packed_nv12: &[u8] = if src_w == even_w && src_h == even_h {
                &nv12[..nv12_len]
            } else {
                if strided_scratch.len() < nv12_len {
                    strided_scratch.resize(nv12_len, 0x80);
                }
                let y_bytes = ew * eh;
                let (dst_y, dst_uv) = strided_scratch[..nv12_len].split_at_mut(y_bytes);
                let (src_y, src_uv) = nv12[..src_total_len].split_at(src_y_len);
                for dy in 0..eh {
                    let sy = ((dy * sh) / eh).min(sh - 1);
                    let srow = &src_y[sy * sw..(sy + 1) * sw];
                    let drow = &mut dst_y[dy * ew..(dy + 1) * ew];
                    for (dx, dst_px) in drow.iter_mut().enumerate().take(ew) {
                        let sx = ((dx * sw) / ew).min(sw - 1);
                        *dst_px = srow[sx];
                    }
                }
                let src_uv_h = sh / 2;
                let dst_uv_h = eh / 2;
                let src_uv_w = sw / 2;
                let dst_uv_w = ew / 2;
                for dy in 0..dst_uv_h {
                    let sy = ((dy * src_uv_h) / dst_uv_h).min(src_uv_h - 1);
                    let srow = &src_uv[sy * sw..(sy + 1) * sw];
                    let drow = &mut dst_uv[dy * ew..(dy + 1) * ew];
                    for dx in 0..dst_uv_w {
                        let sx = (((dx * src_uv_w) / dst_uv_w).min(src_uv_w - 1)) * 2;
                        drow[dx * 2] = srow[sx];
                        drow[dx * 2 + 1] = srow[sx + 1];
                    }
                }
                &strided_scratch[..nv12_len]
            };

            unsafe {
                if let Ok(buf_2d) = in_buf.cast::<IMF2DBuffer>() {
                    let mut scan0: *mut u8 = ptr::null_mut();
                    let mut pitch: i32 = 0;
                    if buf_2d.Lock2D(&mut scan0, &mut pitch).is_ok() {
                        if !scan0.is_null() && pitch >= even_w as i32 {
                            let stride = pitch as usize;
                            let total_rows = eh + eh / 2;
                            let span_len = total_rows.saturating_sub(1) * stride + ew;
                            let dst_slice = std::slice::from_raw_parts_mut(scan0, span_len);
                            if stride == ew {
                                dst_slice[..nv12_len].copy_from_slice(packed_nv12);
                            } else {
                                let (src_y, src_uv) = packed_nv12.split_at(ew * eh);
                                for row in 0..eh {
                                    let dst_off = row * stride;
                                    let src_off = row * ew;
                                    dst_slice[dst_off..dst_off + ew]
                                        .copy_from_slice(&src_y[src_off..src_off + ew]);
                                    let pad_end = (dst_off + stride).min(dst_slice.len());
                                    if dst_off + ew < pad_end {
                                        dst_slice[dst_off + ew..pad_end].fill(0x10);
                                    }
                                }
                                for uv_row in 0..(eh / 2) {
                                    let dst_off = (eh + uv_row) * stride;
                                    let src_off = uv_row * ew;
                                    dst_slice[dst_off..dst_off + ew]
                                        .copy_from_slice(&src_uv[src_off..src_off + ew]);
                                    let pad_end = (dst_off + stride).min(dst_slice.len());
                                    if dst_off + ew < pad_end {
                                        dst_slice[dst_off + ew..pad_end].fill(0x80);
                                    }
                                }
                            }
                            let _ = buf_2d.Unlock2D();
                            let contig_len =
                                buf_2d.GetContiguousLength().unwrap_or(nv12_len as u32);
                            let max_len = in_buf.GetMaxLength().unwrap_or(contig_len);
                            in_buf
                                .SetCurrentLength(contig_len.min(max_len))
                                .map_err(|e| e.to_string())?;
                            return Ok(());
                        }
                        let _ = buf_2d.Unlock2D();
                    }
                }

                let mut dst_ptr: *mut u8 = ptr::null_mut();
                let mut max_len: u32 = 0;
                in_buf
                    .Lock(&mut dst_ptr, Some(&mut max_len), None)
                    .map_err(|e| format!("IMFMediaBuffer::Lock in: {e}"))?;
                if dst_ptr.is_null() {
                    let _ = in_buf.Unlock();
                    return Err("IMFMediaBuffer::Lock returned null".into());
                }
                let avail = max_len as usize;
                if avail < nv12_len {
                    let _ = in_buf.Unlock();
                    return Err(format!(
                        "IMFMediaBuffer::Lock capacity {avail} < required NV12 {nv12_len} bytes"
                    ));
                }
                let dst_slice = std::slice::from_raw_parts_mut(dst_ptr, avail);
                dst_slice[..nv12_len].copy_from_slice(packed_nv12);
                if avail > nv12_len {
                    dst_slice[nv12_len..avail].fill(0x80);
                }
                let _ = in_buf.Unlock();
                let target_len = input_alloc_bytes.max(nv12_len as u32).min(max_len);
                in_buf
                    .SetCurrentLength(target_len)
                    .map_err(|e| e.to_string())?;
                Ok(())
            }
        }

        #[allow(clippy::too_many_arguments)]
        unsafe fn write_rgba_into_mft_input_buffer(
            in_buf: &IMFMediaBuffer,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            even_w: u32,
            even_h: u32,
            input_alloc_bytes: u32,
            strided_scratch: &mut Vec<u8>,
        ) -> Result<(), String> {
            let nv12_len = (even_w as usize) * (even_h as usize) * 3 / 2;
            unsafe {
                if let Ok(buf_2d) = in_buf.cast::<IMF2DBuffer>() {
                    let mut scan0: *mut u8 = ptr::null_mut();
                    let mut pitch: i32 = 0;
                    if buf_2d.Lock2D(&mut scan0, &mut pitch).is_ok() {
                        if !scan0.is_null() && pitch >= even_w as i32 {
                            let stride = pitch as usize;
                            let total_rows = (even_h as usize) + (even_h as usize) / 2;
                            let span_len =
                                total_rows.saturating_sub(1) * stride + (even_w as usize);
                            let dst_slice = std::slice::from_raw_parts_mut(scan0, span_len);
                            let conv_res = super::rgba_to_nv12_scaled_strided_into_slice(
                                rgba,
                                (src_w, src_h),
                                (even_w, even_h),
                                stride,
                                dst_slice,
                                strided_scratch,
                            );
                            let _ = buf_2d.Unlock2D();
                            conv_res?;
                            let contig_len =
                                buf_2d.GetContiguousLength().unwrap_or(nv12_len as u32);
                            let max_len = in_buf.GetMaxLength().unwrap_or(contig_len);
                            in_buf
                                .SetCurrentLength(contig_len.min(max_len))
                                .map_err(|e| e.to_string())?;
                            return Ok(());
                        }
                        let _ = buf_2d.Unlock2D();
                    }
                }

                let mut dst_ptr: *mut u8 = ptr::null_mut();
                let mut max_len: u32 = 0;
                in_buf
                    .Lock(&mut dst_ptr, Some(&mut max_len), None)
                    .map_err(|e| format!("IMFMediaBuffer::Lock in: {e}"))?;
                if dst_ptr.is_null() {
                    let _ = in_buf.Unlock();
                    return Err("IMFMediaBuffer::Lock returned null".into());
                }
                let avail = max_len as usize;
                if avail < nv12_len {
                    let _ = in_buf.Unlock();
                    return Err(format!(
                        "IMFMediaBuffer::Lock capacity {avail} < required NV12 {nv12_len} bytes"
                    ));
                }
                let dst_slice = std::slice::from_raw_parts_mut(dst_ptr, avail);
                let conv_res = super::rgba_to_nv12_scaled_into_slice(
                    rgba,
                    src_w,
                    src_h,
                    even_w,
                    even_h,
                    &mut dst_slice[..nv12_len],
                );
                if conv_res.is_ok() && avail > nv12_len {
                    dst_slice[nv12_len..avail].fill(0x80);
                }
                let _ = in_buf.Unlock();
                conv_res?;
                let target_len = input_alloc_bytes
                    .max(nv12_len as u32)
                    .min(max_len);
                in_buf
                    .SetCurrentLength(target_len)
                    .map_err(|e| e.to_string())?;
                Ok(())
            }
        }

        unsafe fn ingest_mft_output_sample(
            &mut self,
            out_sample: &IMFSample,
            dw_status: u32,
            is_async_label: bool,
        ) -> Result<(), String> {
            let incomplete = (dw_status & MFT_OUTPUT_STATUS_INCOMPLETE_FLAG) != 0;
            unsafe {
                let buf_count = out_sample.GetBufferCount().unwrap_or(0);
                let clean_pt = out_sample
                    .GetUINT32(&MFSampleExtension_CleanPoint)
                    .unwrap_or(0)
                    != 0;
                let sample_pts = out_sample.GetSampleTime().ok();
                let contig = out_sample.ConvertToContiguousBuffer().map_err(|e| {
                    if is_async_label {
                        format!("Async MFT ConvertToContiguousBuffer failed: {e}")
                    } else {
                        e.to_string()
                    }
                })?;
                let mut out_ptr: *mut u8 = ptr::null_mut();
                let mut cur_len: u32 = 0;
                contig
                    .Lock(&mut out_ptr, None, Some(&mut cur_len))
                    .map_err(|e| {
                        if is_async_label {
                            format!("Async MFT buffer Lock failed: {e}")
                        } else {
                            e.to_string()
                        }
                    })?;
                let raw_bytes = if !out_ptr.is_null() && cur_len > 0 {
                    std::slice::from_raw_parts(out_ptr, cur_len as usize).to_vec()
                } else {
                    Vec::new()
                };
                let _ = contig.Unlock();
                if raw_bytes.is_empty() {
                    return Ok(());
                }

                if self.active_codec != kuku_proto::VideoFrameCodec::H264AnnexB {
                    let (mut merged_bytes, merged_kf) =
                        if let Some((mut st_au, st_kf, _)) = self.staging_incomplete_au.take() {
                            st_au.extend_from_slice(&raw_bytes);
                            (st_au, st_kf || clean_pt)
                        } else {
                            (raw_bytes, clean_pt)
                        };
                    if incomplete {
                        self.last_output_pts_100ns = sample_pts;
                        self.staging_incomplete_au = Some((merged_bytes, merged_kf, sample_pts));
                        return Ok(());
                    }
                    let normalized = match self.active_codec {
                        kuku_proto::VideoFrameCodec::HevcAnnexB => {
                            super::normalize_mf_hevc_annex_b_with_clean_point(
                                &merged_bytes,
                                &mut self.cached_seq_header,
                                merged_kf,
                            )
                        }
                        kuku_proto::VideoFrameCodec::Av1 => {
                            super::normalize_mf_av1_with_clean_point(
                                &merged_bytes,
                                &mut self.cached_seq_header,
                                merged_kf,
                            )
                        }
                        kuku_proto::VideoFrameCodec::Vp9 => {
                            let is_kf = merged_kf || super::vp9_frame_is_keyframe(&merged_bytes);
                            if merged_bytes.is_empty() {
                                None
                            } else {
                                Some((std::mem::take(&mut merged_bytes), is_kf))
                            }
                        }
                        _ => None,
                    };
                    if let Some((au, is_kf)) = normalized {
                        self.last_output_pts_100ns = sample_pts;
                        self.push_encoded_unit(au, is_kf);
                    }
                    return Ok(());
                }

                let incomplete_mid_nal_continuation = self.staging_incomplete_au.is_some()
                    && (sample_pts.is_none() || sample_pts == self.last_output_pts_100ns)
                    && super::parse_annex_b_nal_spans(&raw_bytes).is_empty();
                let same_pts_continuation = sample_pts.is_some()
                    && sample_pts == self.last_output_pts_100ns
                    && (self.staging_incomplete_au.is_some() || !self.pending_outputs.is_empty());
                if super::h264_annex_b_is_continuation_slice(&raw_bytes)
                    || same_pts_continuation
                    || incomplete_mid_nal_continuation
                {
                    if !self.saw_multi_slice_au {
                        self.saw_multi_slice_au = true;
                        let st_len = self
                            .staging_incomplete_au
                            .as_ref()
                            .map_or(0, |(b, _, _)| b.len());
                        record_mft_warn_once(&format!(
                            "detected multi-slice H.264 MFT output dw_status={dw_status:#x} incomplete={incomplete} raw_bytes={} buf_count={buf_count} pts={sample_pts:?} clean_pt={clean_pt} pending_len={} staging_len={st_len}",
                            raw_bytes.len(),
                            self.pending_outputs.len()
                        ));
                    }
                    if let Some((mut st_au, mut st_kf, st_pts)) = self.staging_incomplete_au.take() {
                        let _ = super::append_h264_continuation_slices_annex_b(&mut st_au, &raw_bytes);
                        st_kf |= clean_pt;
                        if incomplete {
                            self.staging_incomplete_au = Some((st_au, st_kf, st_pts));
                        } else {
                            self.push_encoded_unit(st_au, st_kf);
                        }
                    } else if let Some(back) = self.pending_outputs.back_mut() {
                        let _ =
                            super::append_h264_continuation_slices_annex_b(&mut back.0, &raw_bytes);
                        back.1 |= clean_pt;
                        if back.1 {
                            self.awaiting_forced_kf_output = false;
                        }
                    } else {
                        // Head slice was already popped before multi-slice mode was observed;
                        // never forward an orphan `first_mb_in_slice > 0` chunk to WebCodecs,
                        // and force an immediate clean IDR on the next frame.
                        record_mft_warn_once(&format!(
                            "dropped orphan H.264 continuation slice raw_bytes={} buf_count={buf_count} dw_status={dw_status:#x} pts={sample_pts:?} clean_pt={clean_pt} saw_multi={}",
                            raw_bytes.len(),
                            self.saw_multi_slice_au
                        ));
                        self.pending_force_idr = true;
                        self.awaiting_forced_kf_output = true;
                    }
                    return Ok(());
                }

                if let Some((st_au, st_kf, st_pts)) = self.staging_incomplete_au.take() {
                    // Never forward a truncated incomplete access unit when the next Slice 0
                    // arrives; drop it and force a clean IDR so decoders do not conceal the
                    // lower frame into 16x16 macroblock mosaic.
                    record_mft_warn_once(&format!(
                        "dropped truncated staging_incomplete_au st_bytes={} st_kf={st_kf} st_pts={st_pts:?} new_bytes={} new_pts={sample_pts:?} dw_status={dw_status:#x} buf_count={buf_count}",
                        st_au.len(),
                        raw_bytes.len()
                    ));
                    self.pending_force_idr = true;
                    self.awaiting_forced_kf_output = true;
                }

                if let Some((annex_b, is_kf)) = super::normalize_mf_h264_annex_b_with_clean_point(
                    &raw_bytes,
                    &mut self.cached_sps,
                    &mut self.cached_pps,
                    clean_pt,
                ) {
                    self.last_output_pts_100ns = sample_pts;
                    if incomplete {
                        self.staging_incomplete_au = Some((annex_b, is_kf, sample_pts));
                    } else {
                        self.push_encoded_unit(annex_b, is_kf);
                    }
                }
                Ok(())
            }
        }

        fn pop_pending_output_raw(&mut self) -> Option<(Vec<u8>, bool, u32, u32)> {
            self.pending_outputs
                .pop_front()
                .map(|(b, k)| (b, k, self.width, self.height))
        }

        pub fn take_pending_output(&mut self) -> Option<(Vec<u8>, bool, u32, u32)> {
            if self.is_async_mft
                && !self.is_shut_down
                && let Some((idle_us, max_us)) = self.trailing_slice_coalesce_budget_us()
            {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    let _ = self.coalesce_async_trailing_slices(idle_us, max_us);
                }
            }
            self.pop_pending_output_raw()
        }

        pub(crate) fn acquire_nv12_write_slot(&mut self, _w: u32, _h: u32) -> Option<&mut [u8]> {
            None
        }

        pub(crate) fn encode_acquired_nv12(
            &mut self,
            _w: u32,
            _h: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("acquired NV12 slot encode is only available on Linux backends".into())
        }

        fn trailing_slice_coalesce_budget_us(&self) -> Option<(u64, u64)> {
            let has_keyframe = self.pending_outputs.iter().any(|(_, is_kf)| *is_kf)
                || self
                    .staging_incomplete_au
                    .as_ref()
                    .is_some_and(|(_, is_kf, _)| *is_kf);
            super::win_mft_trailing_slice_coalesce_budget_us(
                self.pending_outputs.len(),
                self.staging_incomplete_au.is_some(),
                has_keyframe,
                self.saw_multi_slice_au,
                self.width,
                self.height,
            )
        }

        fn handle_async_event_type(
            &mut self,
            et: u32,
            have_output_count: &mut u32,
        ) -> Result<(), String> {
            use windows::Win32::Media::MediaFoundation::{
                MEError, METransformHaveOutput, METransformNeedInput,
            };
            if et == METransformNeedInput.0 as u32 {
                self.need_input_credits = self.need_input_credits.saturating_add(1);
            } else if et == METransformHaveOutput.0 as u32 {
                *have_output_count = have_output_count.saturating_add(1);
            } else if et == MEError.0 as u32 {
                self.pending_async_me_error = true;
                let cooldown_ms =
                    record_win_async_mft_stall_and_clear_winner_cache(self.active_codec);
                if !self.has_emitted_any_frame
                    && self.active_codec != kuku_proto::VideoFrameCodec::H264AnnexB
                {
                    mark_runtime_demoted_hw_codec(self.active_codec);
                }
                record_mft_warn_once(&format!(
                    "Windows Async HW MFT ({:?}) emitted MEError; cooling down for {}s before retrying this codec",
                    self.active_codec,
                    cooldown_ms / 1000
                ));
                return Err(format!("Async MFT ({:?}) emitted MEError", self.active_codec));
            }
            Ok(())
        }

        fn drain_ready_async_events(
            &mut self,
            have_output_count: &mut u32,
            max_events: usize,
        ) -> Result<(), String> {
            let mut batch = [0u32; 32];
            let cap = max_events.min(batch.len());
            let mut count = 0usize;
            if let Some(ref rx) = self.async_event_rx {
                while count < cap {
                    let Ok(et) = rx.try_recv() else {
                        break;
                    };
                    batch[count] = et;
                    count += 1;
                }
            }
            for &et in &batch[..count] {
                self.handle_async_event_type(et, have_output_count)?;
            }
            Ok(())
        }

        unsafe fn coalesce_async_trailing_slices(
            &mut self,
            idle_gap_us: u64,
            max_total_us: u64,
        ) -> Result<(), String> {
            if !self.is_async_mft || idle_gap_us == 0 || max_total_us == 0 {
                return Ok(());
            }
            let now = std::time::Instant::now();
            let total_deadline = now + std::time::Duration::from_micros(max_total_us);
            let mut idle_deadline =
                (now + std::time::Duration::from_micros(idle_gap_us)).min(total_deadline);
            let mut have_output_count = 0u32;
            while std::time::Instant::now() < idle_deadline {
                let rem = idle_deadline.saturating_duration_since(std::time::Instant::now());
                if rem.is_zero() {
                    break;
                }
                let Some(et) = self
                    .async_event_rx
                    .as_ref()
                    .and_then(|rx| rx.recv_timeout(rem).ok())
                else {
                    break;
                };
                let prev_out = have_output_count;
                self.handle_async_event_type(et, &mut have_output_count)?;
                if have_output_count > prev_out {
                    unsafe {
                        self.drain_async_outputs_once(&mut have_output_count)?;
                    }
                    if self.pending_outputs.len() >= 2 && self.staging_incomplete_au.is_none() {
                        break;
                    }
                    idle_deadline = (std::time::Instant::now()
                        + std::time::Duration::from_micros(idle_gap_us))
                    .min(total_deadline);
                }
            }
            Ok(())
        }

        /// Polls non-blocking pending Async/Sync MFT encoder outputs without submitting a new input frame.
        #[allow(clippy::type_complexity)]
        pub fn poll_pending_outputs(
            &mut self,
        ) -> Result<Option<(Vec<u8>, bool, u32, u32)>, String> {
            if self.pending_async_me_error {
                self.pending_async_me_error = false;
                return Err("Async MFT emitted MEError".into());
            }
            if self.is_async_mft && !self.is_shut_down {
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                    let mut have_output_count = 0u32;
                    self.drain_ready_async_events(&mut have_output_count, 32)?;
                    if have_output_count > 0 || self.pending_have_output_credits > 0 {
                        self.drain_async_outputs_once(&mut have_output_count)?;
                    }
                    if let Some((idle_us, max_us)) = self.trailing_slice_coalesce_budget_us() {
                        self.coalesce_async_trailing_slices(idle_us, max_us)?;
                    }
                }
            }
            let out = self.pop_pending_output_raw();
            if out.is_some() {
                self.async_empty_streak = 0;
                self.sync_empty_streak = 0;
                self.has_emitted_any_frame = true;
                if self.is_async_mft
                    && should_reset_win_async_mft_strikes(
                        self.frame_index,
                        self.created_at.elapsed().as_secs(),
                    )
                {
                    reset_win_async_mft_strikes_if_needed(self.active_codec);
                }
            }
            Ok(out)
        }

        unsafe fn handle_output_stream_change(&mut self) {
            unsafe {
                let target_subtype = mf_subtype_for_wire_codec(self.active_codec);
                let mut fallback_mt: Option<IMFMediaType> = None;
                let mut chosen_mt: Option<IMFMediaType> = None;
                for idx in 0..16u32 {
                    let Ok(mt) = self.transform.GetOutputAvailableType(0, idx) else {
                        break;
                    };
                    if fallback_mt.is_none() {
                        fallback_mt = Some(mt.clone());
                    }
                    if mt.GetGUID(&MF_MT_SUBTYPE).ok() == Some(target_subtype) {
                        chosen_mt = Some(mt);
                        break;
                    }
                }
                let Some(new_out) = chosen_mt.or(fallback_mt) else {
                    return;
                };
                if self.transform.SetOutputType(0, &new_out, 0).is_ok() {
                    if let Ok(out_info) = self.transform.GetOutputStreamInfo(0) {
                        self.provides_output_samples = self.is_async_mft
                            || (out_info.dwFlags
                                & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32
                                    | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES.0 as u32))
                                != 0;
                        if !self.provides_output_samples && self.reusable_out_sample.is_none() {
                            let buf_bytes = out_info.cbSize.max(1024 * 1024);
                            if let (Ok(s), Ok(b)) =
                                (MFCreateSample(), MFCreateMemoryBuffer(buf_bytes))
                                && s.AddBuffer(&b).is_ok()
                            {
                                self.reusable_out_sample = Some(s);
                            }
                        }
                    }
                    Self::cache_sequence_header_from_media_type(
                        &new_out,
                        self.active_codec,
                        &mut self.cached_sps,
                        &mut self.cached_pps,
                        &mut self.cached_seq_header,
                    );
                    if let Some(ref api) = self.codec_api {
                        let v_true = make_variant_bool(true);
                        let v_false = make_variant_bool(false);
                        let v_zero = make_variant_u32(0);
                        let v_refs = make_variant_u32(2);
                        let _ = api.SetValue(&CODECAPI_AVLowLatencyMode, &v_true);
                        let _ = api.SetValue(&CODECAPI_AVEncCommonLowLatency, &v_true);
                        let _ = api.SetValue(&CODECAPI_AVEncCommonRealTime, &v_true);
                        let _ = api.SetValue(&CODECAPI_AVEncMPVDefaultBPictureCount, &v_zero);
                        let _ = api.SetValue(&CODECAPI_AVEncMPVGOPOpen, &v_false);
                        let _ = api.SetValue(&CODECAPI_AVEncMPVSceneDetection, &v_zero);
                        let _ = api.SetValue(&CODECAPI_AVEncVideoMaxNumRefFrame, &v_refs);
                        if self.active_codec == kuku_proto::VideoFrameCodec::H264AnnexB
                            && self.chosen_prof >= H264_PROFILE_MAIN
                        {
                            let _ = api.SetValue(&CODECAPI_AVEncH264CABACEnable, &v_true);
                        }
                        self.applied_qp_bounds = (0, 0);
                        self.applied_mean_bps = 0;
                        self.applied_max_bps = 0;
                        self.applied_vbv_bytes = 0;
                        self.applied_quality_pct = 0;
                        let allow_rc_pulse = self.static_refinement_active && !self.is_intel_qsv;
                        Self::apply_rate_and_qp_props(
                            api,
                            (self.width, self.height),
                            self.bitrate_bps,
                            !self.is_sw_cpu_mft,
                            self.auto_bps_sw_floor,
                            self.active_codec,
                            self.explicit_qp_bounds,
                            allow_rc_pulse,
                            &mut self.applied_qp_bounds,
                            (
                                &mut self.applied_mean_bps,
                                &mut self.applied_max_bps,
                                &mut self.applied_vbv_bytes,
                                &mut self.applied_quality_pct,
                            ),
                        );
                        self.last_rc_prop_update_at = Some(std::time::Instant::now());
                    }
                }
            }
        }

        unsafe fn drain_async_outputs_once(
            &mut self,
            have_output_count: &mut u32,
        ) -> Result<(), String> {
            unsafe {
                let carried = std::mem::take(&mut self.pending_have_output_credits);
                *have_output_count = have_output_count.saturating_add(carried);
                let mut total_calls = 0u32;
                while *have_output_count > 0 && total_calls < 64 {
                    *have_output_count -= 1;
                    let mut stream_change_retried = false;
                    for _ in 0..32 {
                        if total_calls >= 64 {
                            break;
                        }
                        total_calls += 1;
                        let mut out_data = [MFT_OUTPUT_DATA_BUFFER {
                            dwStreamID: 0,
                            pSample: ManuallyDrop::new(None),
                            dwStatus: 0,
                            pEvents: ManuallyDrop::new(None),
                        }];
                        let mut status: u32 = 0;
                        let t_po = std::time::Instant::now();
                        let res = self.transform.ProcessOutput(0, &mut out_data, &mut status);
                        let po_ms = t_po.elapsed().as_millis();
                        let dw_status = out_data[0].dwStatus;
                        if po_ms >= 500 {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.encoder",
                                &format!(
                                    "slow Async MFT ProcessOutput took {po_ms}ms ok={} dw_status={dw_status:#x} size={}x{}",
                                    res.is_ok(),
                                    self.width,
                                    self.height
                                ),
                            );
                        }
                        let out_sample_opt = ManuallyDrop::take(&mut out_data[0].pSample);
                        let _ = ManuallyDrop::take(&mut out_data[0].pEvents);
                        match res {
                            Ok(()) => {
                                if !super::win_mft_output_has_no_sample(dw_status)
                                    && let Some(out_sample) = out_sample_opt
                                {
                                    self.ingest_mft_output_sample(&out_sample, dw_status, true)?;
                                }
                                if (dw_status & MFT_OUTPUT_STATUS_INCOMPLETE_FLAG) != 0 {
                                    continue;
                                }
                                break;
                            }
                            Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                                self.handle_output_stream_change();
                                if !stream_change_retried {
                                    stream_change_retried = true;
                                    continue;
                                }
                                break;
                            }
                            Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                                *have_output_count = 0;
                                self.pending_have_output_credits = 0;
                                return Ok(());
                            }
                            Err(e) => {
                                return Err(format!("Async MFT ProcessOutput failed: {e}"));
                            }
                        }
                    }
                }
                if *have_output_count > 0 {
                    self.pending_have_output_credits = self
                        .pending_have_output_credits
                        .saturating_add(*have_output_count);
                    *have_output_count = 0;
                }
                Ok(())
            }
        }

        unsafe fn drain_sync_outputs(&mut self) -> Result<(), String> {
            unsafe {
                for _ in 0..32 {
                    let alloc_sample: Option<IMFSample> = if self.provides_output_samples {
                        None
                    } else {
                        let s = self.reusable_out_sample.clone();
                        if let Some(ref sample) = s {
                            let _ = sample.DeleteAllItems();
                            if let Ok(buf) = sample.GetBufferByIndex(0) {
                                let _ = buf.SetCurrentLength(0);
                            }
                        }
                        s
                    };
                    let mut out_data = [MFT_OUTPUT_DATA_BUFFER {
                        dwStreamID: 0,
                        pSample: ManuallyDrop::new(alloc_sample),
                        dwStatus: 0,
                        pEvents: ManuallyDrop::new(None),
                    }];
                    let mut status: u32 = 0;
                    let res = self.transform.ProcessOutput(0, &mut out_data, &mut status);
                    let dw_status = out_data[0].dwStatus;
                    let out_sample_opt = ManuallyDrop::take(&mut out_data[0].pSample);
                    let _ = ManuallyDrop::take(&mut out_data[0].pEvents);

                    match res {
                        Ok(()) => {
                            if !super::win_mft_output_has_no_sample(dw_status)
                                && let Some(out_sample) = out_sample_opt
                            {
                                self.ingest_mft_output_sample(&out_sample, dw_status, false)?;
                            }
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_STREAM_CHANGE => {
                            self.handle_output_stream_change();
                        }
                        Err(e) if e.code() == MF_E_TRANSFORM_NEED_MORE_INPUT => {
                            return Ok(());
                        }
                        Err(e) => {
                            return Err(format!("MFT ProcessOutput failed: {e}"));
                        }
                    }
                }
                Ok(())
            }
        }

        pub fn encode_nv12(
            &mut self,
            nv12: &[u8],
            w: u32,
            h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            if w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0 || w > 4096 || h > 4096 {
                return Err(format!("invalid even NV12 dimensions {w}x{h}"));
            }
            let needed = (w as usize)
                .checked_mul(h as usize)
                .and_then(|y| y.checked_add(y / 2))
                .ok_or_else(|| "NV12 size overflow".to_owned())?;
            if nv12.len() < needed {
                return Err("NV12 frame shorter than expected dimensions".into());
            }
            self.encode_mft_input(
                MftInputSource::Nv12 { nv12, src_w: w, src_h: h },
                w,
                h,
                force_keyframe,
                None,
            )
        }

        pub fn encode_rgba(
            &mut self,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            self.encode_rgba_scaled(rgba, src_w, src_h, 0, force_keyframe)
        }

        pub fn encode_rgba_scaled(
            &mut self,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            max_short_edge_px: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let (scaled_even_w, scaled_even_h) =
                super::compute_scaled_even_dims(src_w, src_h, max_short_edge_px);
            self.encode_mft_input(
                MftInputSource::Rgba { rgba, src_w, src_h },
                scaled_even_w,
                scaled_even_h,
                force_keyframe,
                Some(max_short_edge_px),
            )
        }

        fn encode_mft_input(
            &mut self,
            input: MftInputSource<'_>,
            scaled_even_w: u32,
            scaled_even_h: u32,
            force_keyframe: bool,
            rgba_max_short_edge_px: Option<u32>,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let prefer_hw_now = crate::net_profile::active_network_profile().win_prefer_hw_mft
                && !is_win_async_mft_in_cooldown(self.active_codec);
            let allow_native_2k = self.explicit_qp_bounds.is_some_and(|(qmin, _)| qmin <= 10);
            let (mut even_w, mut even_h, _sw_ready_for_hw_retry, need_reinit) =
                super::plan_win_mft_frame_encode(
                    self.width,
                    self.height,
                    self.is_sw_cpu_mft,
                    self.cpu_720p_cap,
                    allow_native_2k,
                    self.pending_sw_original_reinit || self.pending_high_fps_reinit,
                    self.hw_cooldown_fallback,
                    prefer_hw_now,
                    self.frame_index,
                    scaled_even_w,
                    scaled_even_h,
                );
            let need_reinit = need_reinit || self.is_shut_down || self.input_ring.is_empty();
            if need_reinit {
                let prev_cpu_720p_cap = self.cpu_720p_cap;
                let saved_fps = self.fps;
                let saved_bps = self.bitrate_bps;
                let saved_qp = self.explicit_qp_bounds;
                let saved_effort = self.compression_effort;
                let saved_auto_bps_sw_floor = self.auto_bps_sw_floor;
                let saved_codec = if prefer_hw_now {
                    self.active_codec
                } else {
                    kuku_proto::VideoFrameCodec::H264AnnexB
                };
                // Shut down the old hardware MFT (`IMFShutdown::Shutdown` + `ShutdownObject`)
                // BEFORE opening the new MFT so NVENC/AMF/QSV VRAM sessions never overlap or leak!
                unsafe {
                    self.shutdown_mft_resources();
                }
                *self = with_win_sw_auto_bps_floor(saved_auto_bps_sw_floor, || {
                    Self::new_internal_with_codec(
                        even_w,
                        even_h,
                        saved_fps,
                        saved_bps,
                        prefer_hw_now,
                        saved_qp,
                        saved_codec,
                        saved_effort,
                    )
                })?;
                self.async_empty_streak = 0;
                if self.is_sw_cpu_mft && prev_cpu_720p_cap {
                    self.cpu_720p_cap = true;
                }
                even_w = self.width;
                even_h = self.height;
            }

            if force_keyframe || self.frame_index == 0 {
                self.pending_force_idr = true;
                self.awaiting_forced_kf_output = true;
            }

            unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

                if self.is_async_mft && self.async_event_rx.is_some() {
                    if self.pending_async_me_error {
                        self.pending_async_me_error = false;
                        return Err("Async MFT emitted MEError".into());
                    }
                    let mut have_output_count = 0u32;
                    // 1. Harvest all ready non-blocking events from `"kuku-mft-ev"` and drain ready
                    //    outputs BEFORE acquiring an `input_ring` slot so in-flight samples recycle
                    //    cleanly and unsubmitted frames never overwrite in-flight buffers!
                    self.drain_ready_async_events(&mut have_output_count, 32)?;
                    if have_output_count > 0 || self.pending_have_output_credits > 0 {
                        self.drain_async_outputs_once(&mut have_output_count)?;
                        self.drain_ready_async_events(&mut have_output_count, 32)?;
                        if have_output_count > 0 {
                            self.drain_async_outputs_once(&mut have_output_count)?;
                        }
                    }
                    // 2. Zero-spin kernel event wait (`<= 12ms`) when awaiting `METransformNeedInput`.
                    // 1-credit low-latency HW MFTs (Intel QSV / Kepler NVENC) typically finish the
                    // prior frame in 4-10ms and emit `HaveOutput` + `NeedInput`; waiting 12ms instead
                    // of 3ms avoids dropping every second 60Hz VBlank (60 -> 30 FPS halving).
                    if self.need_input_credits == 0 {
                        let deadline_in =
                            std::time::Instant::now() + std::time::Duration::from_millis(12);
                        while self.need_input_credits == 0 {
                            let now_w = std::time::Instant::now();
                            if now_w >= deadline_in {
                                break;
                            }
                            let rem = deadline_in.saturating_duration_since(now_w);
                            let got_ev = self
                                .async_event_rx
                                .as_ref()
                                .and_then(|rx| rx.recv_timeout(rem).ok());
                            let Some(first_et) = got_ev else {
                                break;
                            };
                            self.handle_async_event_type(first_et, &mut have_output_count)?;
                            self.drain_ready_async_events(&mut have_output_count, 32)?;
                            if have_output_count > 0 {
                                self.drain_async_outputs_once(&mut have_output_count)?;
                            }
                        }
                    }

                    let mut fed_input = false;
                    let mut dt_100ns_for_primer: i64 =
                        (10_000_000i64 / i64::from(self.fps.max(1))).max(41_666);
                    if self.need_input_credits > 0 {
                        if let Some(ref api) = self.codec_api {
                            if self.pending_force_idr {
                                let v_kf = make_variant_u32(1);
                                if api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf).is_err() {
                                    let v_kf_bool = make_variant_bool(true);
                                    let _ = api
                                        .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf_bool);
                                }
                                self.forced_kf_latched = true;
                            } else if self.forced_kf_latched {
                                let v_kf = make_variant_u32(0);
                                if api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf).is_err() {
                                    let v_kf_bool = make_variant_bool(false);
                                    let _ = api
                                        .SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf_bool);
                                }
                                self.forced_kf_latched = false;
                            }
                        }

                        let Some(ring_slot) = self.next_input_ring_slot() else {
                            return Err("Windows MFT input ring unavailable".into());
                        };
                        let (in_sample, in_buf) = self.input_ring[ring_slot].clone();
                        Self::write_input_source_into_mft_buffer(
                            &in_buf,
                            input,
                            even_w,
                            even_h,
                            self.input_alloc_bytes,
                            &mut self.strided_nv12_scratch,
                        )?;

                        let now_enc = std::time::Instant::now();
                        let nominal_100ns =
                            (10_000_000i64 / i64::from(self.fps.max(1))).max(41_666);
                        let dt_100ns = match self.last_encode_at {
                            Some(prev) => (now_enc.saturating_duration_since(prev).as_nanos()
                                / 100)
                                .clamp(41_666, 1_250_000)
                                as i64,
                            None => nominal_100ns,
                        };
                        dt_100ns_for_primer = dt_100ns;
                        self.last_encode_at = Some(now_enc);
                        let pts_100ns = self.next_pts_100ns;
                        self.next_pts_100ns = self.next_pts_100ns.saturating_add(dt_100ns);
                        self.frame_index = self.frame_index.saturating_add(1);
                        let _ = in_sample.SetSampleTime(pts_100ns);
                        let _ = in_sample.SetSampleDuration(dt_100ns);

                        let t_pi = std::time::Instant::now();
                        let pi_res = self.transform.ProcessInput(0, &in_sample, 0);
                        let pi_ms = t_pi.elapsed().as_millis();
                        if pi_ms >= 500 {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.encoder",
                                &format!(
                                    "slow Async MFT ProcessInput took {pi_ms}ms size={}x{} ok={}",
                                    self.width,
                                    self.height,
                                    pi_res.is_ok()
                                ),
                            );
                        }
                        if pi_res.is_ok() {
                            self.need_input_credits -= 1;
                            fed_input = true;
                            self.pending_force_idr = false;
                        } else {
                            self.async_empty_streak = self.async_empty_streak.saturating_add(2);
                        }
                    } else {
                        self.async_empty_streak = self.async_empty_streak.saturating_add(1);
                    }

                    // 3. Zero-spin kernel event wait (`0% CPU` while GPU NVENC/AMF/QSV encodes!),
                    // waking in <15µs on `METransformHaveOutput` with 45ms warmup on Frame 0,
                    // 18ms cold-primer step for 1-frame-pipelined QSV/AMF, and 28ms on forced IDR.
                    let max_wait_ms = if !self.has_emitted_any_frame {
                        45
                    } else if self.awaiting_forced_kf_output {
                        28
                    } else if self.need_input_credits == 0 {
                        20
                    } else {
                        14
                    };
                    let t_out = std::time::Instant::now();
                    let max_wait_dur = std::time::Duration::from_millis(max_wait_ms);
                    let primer_dur = std::time::Duration::from_millis(18);
                    let mut fed_cold_primer = false;
                    loop {
                        self.drain_ready_async_events(&mut have_output_count, 32)?;

                        if have_output_count > 0 {
                            self.drain_async_outputs_once(&mut have_output_count)?;
                        }

                        let has_satisfied_output = !self.pending_outputs.is_empty()
                            && self.staging_incomplete_au.is_none()
                            && (!force_keyframe || !self.awaiting_forced_kf_output);
                        if has_satisfied_output || !fed_input {
                            break;
                        }
                        let elapsed = t_out.elapsed();
                        if elapsed >= max_wait_dur {
                            break;
                        }
                        // If a 1-frame-pipelined QSV/AMF driver requests a second input before
                        // releasing Frame 0 IDR, write directly from `rgba` into a fresh ring slot
                        // without ever re-locking the in-flight `in_buf`!
                        if !self.has_emitted_any_frame
                            && !fed_cold_primer
                            && elapsed >= primer_dur
                            && self.need_input_credits > 0
                        {
                            fed_cold_primer = true;
                            let Some(next_slot) = self.next_input_ring_slot() else {
                                break;
                            };
                            let (p_sample, p_buf) = self.input_ring[next_slot].clone();
                            if Self::write_input_source_into_mft_buffer(
                                &p_buf,
                                input,
                                even_w,
                                even_h,
                                self.input_alloc_bytes,
                                &mut self.strided_nv12_scratch,
                            )
                            .is_ok()
                            {
                                let p_pts = self.next_pts_100ns;
                                self.next_pts_100ns =
                                    self.next_pts_100ns.saturating_add(dt_100ns_for_primer);
                                self.frame_index = self.frame_index.saturating_add(1);
                                let _ = p_sample.SetSampleTime(p_pts);
                                let _ = p_sample.SetSampleDuration(dt_100ns_for_primer);
                                if self.transform.ProcessInput(0, &p_sample, 0).is_ok() {
                                    self.need_input_credits -= 1;
                                }
                            }
                        }

                        let rem_total = max_wait_dur.saturating_sub(t_out.elapsed());
                        if rem_total.is_zero() {
                            break;
                        }
                        let wait_step = if !self.has_emitted_any_frame
                            && !fed_cold_primer
                            && t_out.elapsed() < primer_dur
                        {
                            rem_total.min(primer_dur.saturating_sub(t_out.elapsed()))
                        } else {
                            rem_total
                        };
                        let got_ev = self
                            .async_event_rx
                            .as_ref()
                            .and_then(|rx| rx.recv_timeout(wait_step).ok());
                        if let Some(et) = got_ev {
                            self.handle_async_event_type(et, &mut have_output_count)?;
                        } else if wait_step >= rem_total {
                            break;
                        }
                    }

                    // When an MFT emits sub-frame slices without setting `MFT_OUTPUT_DATA_BUFFER_INCOMPLETE`,
                    // coalesce any trailing continuation slices with a sliding idle gap (capped by a
                    // bounded total budget) before popping.
                    if let Some((idle_us, max_us)) = self.trailing_slice_coalesce_budget_us() {
                        self.coalesce_async_trailing_slices(idle_us, max_us)?;
                    }

                    if let Some((annex_b, is_kf)) = self.pending_outputs.pop_front() {
                        self.async_empty_streak = 0;
                        self.has_emitted_any_frame = true;
                        if should_reset_win_async_mft_strikes(
                            self.frame_index,
                            self.created_at.elapsed().as_secs(),
                        ) {
                            reset_win_async_mft_strikes_if_needed(self.active_codec);
                        }
                        return Ok((annex_b, is_kf, self.width, self.height));
                    }
                    self.async_empty_streak = self.async_empty_streak.saturating_add(1);
                    let stall_limit = if self.has_emitted_any_frame { 48 } else { 20 };
                    if self.async_empty_streak >= stall_limit {
                        // GPU driver Async MFT stalled -> enter per-codec cooldown (leaving other
                        // HW codecs such as H.264 QSV untouched) and fall back cleanly.
                        let failed_codec = self.active_codec;
                        let failed_before_first_frame = !self.has_emitted_any_frame;
                        let cooldown_ms =
                            record_win_async_mft_stall_and_clear_winner_cache(failed_codec);
                        if failed_before_first_frame
                            && failed_codec != kuku_proto::VideoFrameCodec::H264AnnexB
                        {
                            mark_runtime_demoted_hw_codec(failed_codec);
                        }
                        record_mft_warn_once(&format!(
                            "Windows Async HW MFT ({failed_codec:?}) stalled; cooling down for {}s before retrying this codec",
                            cooldown_ms / 1000
                        ));
                        let prefer_hw_h264 = failed_codec
                            != kuku_proto::VideoFrameCodec::H264AnnexB
                            && crate::net_profile::active_network_profile().win_prefer_hw_mft
                            && !is_win_async_mft_in_cooldown(
                                kuku_proto::VideoFrameCodec::H264AnnexB,
                            );
                        let (next_w, next_h) = if prefer_hw_h264 {
                            (even_w, even_h)
                        } else if self.cpu_720p_cap {
                            Self::clamp_cpu_mft_720p_dims(even_w, even_h)
                        } else {
                            Self::clamp_cpu_mft_dims_for_mode(even_w, even_h, allow_native_2k)
                        };
                        let saved_fps = self.fps;
                        let saved_bps = self.bitrate_bps;
                        let saved_qp = self.explicit_qp_bounds;
                        let saved_effort = self.compression_effort;
                        let saved_auto_bps_sw_floor = self.auto_bps_sw_floor;
                        self.shutdown_mft_resources();
                        *self = with_win_sw_auto_bps_floor(saved_auto_bps_sw_floor, || {
                            Self::new_internal_with_codec(
                                next_w,
                                next_h,
                                saved_fps,
                                saved_bps,
                                prefer_hw_h264,
                                saved_qp,
                                kuku_proto::VideoFrameCodec::H264AnnexB,
                                saved_effort,
                            )
                        })?;
                        return match (input, rgba_max_short_edge_px) {
                            (MftInputSource::Rgba { rgba, src_w, src_h }, Some(max_short)) => {
                                self.encode_rgba_scaled(rgba, src_w, src_h, max_short, true)
                            }
                            (MftInputSource::Nv12 { nv12, src_w, src_h }, _) => {
                                self.encode_nv12(nv12, src_w, src_h, true)
                            }
                            _ => self.encode_mft_input(
                                input,
                                scaled_even_w,
                                scaled_even_h,
                                true,
                                rgba_max_short_edge_px,
                            ),
                        };
                    }
                    return Ok((Vec::new(), false, self.width, self.height));
                }

                if let Some(ref api) = self.codec_api {
                    if self.pending_force_idr {
                        let v_kf = make_variant_u32(1);
                        if api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf).is_err() {
                            let v_kf_bool = make_variant_bool(true);
                            let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf_bool);
                        }
                        self.forced_kf_latched = true;
                    } else if self.forced_kf_latched {
                        let v_kf = make_variant_u32(0);
                        if api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf).is_err() {
                            let v_kf_bool = make_variant_bool(false);
                            let _ = api.SetValue(&CODECAPI_AVEncVideoForceKeyFrame, &v_kf_bool);
                        }
                        self.forced_kf_latched = false;
                    }
                }

                let Some(ring_slot) = self.next_input_ring_slot() else {
                    return Err("Windows MFT input ring unavailable".into());
                };
                let (in_sample, in_buf) = self.input_ring[ring_slot].clone();
                Self::write_input_source_into_mft_buffer(
                    &in_buf,
                    input,
                    even_w,
                    even_h,
                    self.input_alloc_bytes,
                    &mut self.strided_nv12_scratch,
                )?;

                let now_enc = std::time::Instant::now();
                let nominal_100ns = (10_000_000i64 / i64::from(self.fps.max(1))).max(41_666);
                let dt_100ns = match self.last_encode_at {
                    Some(prev) => (now_enc.saturating_duration_since(prev).as_nanos() / 100)
                        .clamp(41_666, 1_250_000) as i64,
                    None => nominal_100ns,
                };
                self.last_encode_at = Some(now_enc);
                let pts_100ns = self.next_pts_100ns;
                self.next_pts_100ns = self.next_pts_100ns.saturating_add(dt_100ns);
                self.frame_index = self.frame_index.saturating_add(1);
                let _ = in_sample.SetSampleTime(pts_100ns);
                let _ = in_sample.SetSampleDuration(dt_100ns);

                const MF_E_NOTACCEPTING_CODE: i32 = 0xC00D_36B5_u32 as i32;
                if let Err(e) = self.transform.ProcessInput(0, &in_sample, 0) {
                    if e.code().0 == MF_E_NOTACCEPTING_CODE {
                        // Drain any uncollected output buffer before retrying `ProcessInput`
                        // instead of treating `MF_E_NOTACCEPTING` as a fatal MFT reset!
                        self.drain_sync_outputs()?;
                        self.transform
                            .ProcessInput(0, &in_sample, 0)
                            .map_err(|e2| format!("MFT ProcessInput retry failed: {e2}"))?;
                    } else {
                        return Err(format!("MFT ProcessInput failed: {e}"));
                    }
                }
                self.pending_force_idr = false;

                self.drain_sync_outputs()?;
                if let Some((annex_b, is_kf)) = self.pending_outputs.pop_front() {
                    self.sync_empty_streak = 0;
                    self.has_emitted_any_frame = true;
                    return Ok((annex_b, is_kf, self.width, self.height));
                }
                self.sync_empty_streak = self.sync_empty_streak.saturating_add(1);
                if self.sync_empty_streak >= 12 {
                    return Err("Sync MFT produced 12 consecutive empty outputs".into());
                }
                Ok((Vec::new(), false, self.width, self.height))
            }
        }
    }

    enum WinEncoderImpl {
        Nvenc(Box<crate::win_enc::nvenc_d3d11::WinD3d11NvencEncoder>),
        Mft(Box<WinMfEncoder>),
    }

    /// Windows unified video encoder facade (`docs/37`):
    /// - Tier 1: In-process `dlopen` Direct3D 11 NVIDIA NVENC (`H.264` / `HEVC`)
    /// - Tier 2: Hardware Media Foundation MFT (cross-vendor LUID sanitized + headless D3D11 bind)
    /// - Tier 3: Microsoft CPU Software MFT
    pub struct VideoToolboxH264Encoder {
        inner: WinEncoderImpl,
        pref_epoch: u64,
        compression_effort: super::VideoCompressionEffort,
    }

    impl VideoToolboxH264Encoder {
        pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
            Self::new_with_codec(width, height, fps, bitrate_bps, false)
        }

        pub fn new_with_codec(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, prefer_hevc, None)
        }

        pub fn new_with_codec_and_qp(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            _prefer_hevc: bool,
            explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            Self::new_with_wire_codec_and_qp(
                width,
                height,
                fps,
                bitrate_bps,
                kuku_proto::VideoFrameCodec::H264AnnexB,
                explicit_qp,
            )
        }

        pub(crate) fn new_with_codec_qp_and_tag(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
            explicit_qp: Option<(u8, u8)>,
            _stream_tag: &'static str,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, prefer_hevc, explicit_qp)
        }

        pub fn new_with_wire_codec_and_qp(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            Self::new_with_wire_codec_qp_and_effort(
                width,
                height,
                fps,
                bitrate_bps,
                target_codec,
                explicit_qp,
                super::VideoCompressionEffort::HighCompression,
            )
        }

        pub(crate) fn new_with_wire_codec_qp_and_effort(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u8, u8)>,
            effort: super::VideoCompressionEffort,
        ) -> Result<Self, String> {
            use crate::win_enc::{
                HostVideoEncoderBackendPref, active_win_encoder_preference, demote_win_nvenc,
                dxgi_adapters::enumerate_hardware_adapters, is_win_nvenc_demoted,
                nvenc_d3d11::{NvencInitError, WinD3d11NvencEncoder},
                record_active_win_encoder, select_win_nvenc_adapter_order,
            };
            use kuku_proto::VideoFrameCodec;

            let normalized_target = match target_codec {
                VideoFrameCodec::HevcAnnexB | VideoFrameCodec::Av1 | VideoFrameCodec::Vp9 => {
                    target_codec
                }
                _ => VideoFrameCodec::H264AnnexB,
            };
            let pref_epoch = crate::win_enc::active_win_encoder_pref_epoch();
            let pref = active_win_encoder_preference();
            let net_prefer_hw = crate::net_profile::active_network_profile().win_prefer_hw_mft;
            let high_compression = effort == super::VideoCompressionEffort::HighCompression;

            if pref.backend == HostVideoEncoderBackendPref::Software {
                let mft = WinMfEncoder::new_internal_with_codec(
                    width,
                    height,
                    fps,
                    bitrate_bps,
                    false,
                    explicit_qp.map(|(lo, hi)| (u32::from(lo), u32::from(hi))),
                    VideoFrameCodec::H264AnnexB,
                    effort,
                )?;
                record_active_win_encoder(
                    "software",
                    String::new(),
                    String::new(),
                    mft.wire_codec(),
                );
                return Ok(Self {
                    inner: WinEncoderImpl::Mft(Box::new(mft)),
                    pref_epoch,
                    compression_effort: effort,
                });
            }

            let try_nvenc = matches!(
                pref.backend,
                HostVideoEncoderBackendPref::Auto | HostVideoEncoderBackendPref::Nvenc
            ) && matches!(
                normalized_target,
                VideoFrameCodec::H264AnnexB | VideoFrameCodec::HevcAnnexB | VideoFrameCodec::Av1
            ) && (net_prefer_hw || pref.backend == HostVideoEncoderBackendPref::Nvenc);

            if try_nvenc {
                let adapters = enumerate_hardware_adapters();
                let order = select_win_nvenc_adapter_order(&adapters, &pref);
                let mut last_err: Option<String> = None;
                for idx in order {
                    let ad = &adapters[idx];
                    if is_win_nvenc_demoted(normalized_target, ad.luid) {
                        continue;
                    }
                    match WinD3d11NvencEncoder::new_with_effort(
                        width,
                        height,
                        fps,
                        bitrate_bps,
                        normalized_target,
                        explicit_qp,
                        ad,
                        high_compression,
                    ) {
                        Ok(enc) => {
                            record_active_win_encoder(
                                "nvenc",
                                enc.adapter_key().to_owned(),
                                enc.adapter_name().to_owned(),
                                enc.wire_codec(),
                            );
                            return Ok(Self {
                                inner: WinEncoderImpl::Nvenc(Box::new(enc)),
                                pref_epoch,
                                compression_effort: effort,
                            });
                        }
                        Err(NvencInitError::SessionLimit(msg)) => {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.encoder",
                                &format!(
                                    "windows NVENC session limit on \"{}\" ({normalized_target:?}): {msg}; falling back without cooldown",
                                    ad.fingerprint.adapter_name
                                ),
                            );
                            last_err = Some(msg);
                        }
                        Err(NvencInitError::Permanent(msg)) => {
                            demote_win_nvenc(normalized_target, ad.luid, &msg);
                            last_err = Some(msg);
                        }
                    }
                }
                if pref.backend == HostVideoEncoderBackendPref::Nvenc && !pref.fallback_on_failure {
                    return Err(last_err.unwrap_or_else(|| {
                        "KUKU_WIN_ENCODER_BACKEND=nvenc forced, but no matching NVIDIA NVENC adapter is available"
                            .to_owned()
                    }));
                }
                if let Some(err) = last_err
                    && pref.backend == HostVideoEncoderBackendPref::Nvenc
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.encoder",
                        &format!(
                            "host video encoder preference fallback: requested=nvenc actual=mft reason={err}"
                        ),
                    );
                }
            }

            let prefer_hw_mft = net_prefer_hw && !is_win_async_mft_in_cooldown(normalized_target);
            let mapped_qp = explicit_qp.map(|(lo, hi)| (u32::from(lo), u32::from(hi)));
            let mft = WinMfEncoder::new_internal_with_codec(
                width,
                height,
                fps,
                bitrate_bps,
                prefer_hw_mft,
                mapped_qp,
                normalized_target,
                effort,
            )?;
            record_active_win_encoder(
                if mft.is_hardware_accelerated() {
                    "mft"
                } else {
                    "software"
                },
                String::new(),
                String::new(),
                mft.wire_codec(),
            );
            Ok(Self {
                inner: WinEncoderImpl::Mft(Box::new(mft)),
                pref_epoch,
                compression_effort: effort,
            })
        }

        pub(crate) fn set_compression_effort(
            &mut self,
            effort: super::VideoCompressionEffort,
        ) -> bool {
            self.compression_effort == effort
        }

        pub const fn supports_hevc() -> bool {
            false
        }

        pub fn probe_mft_codec_labels_for_ui() -> Vec<String> {
            WinMfEncoder::probe_mft_supported_wire_codecs()
                .into_iter()
                .map(|c| match c {
                    kuku_proto::VideoFrameCodec::Av1 => "av1".to_owned(),
                    kuku_proto::VideoFrameCodec::HevcAnnexB => "hevc".to_owned(),
                    kuku_proto::VideoFrameCodec::Vp9 => "vp9".to_owned(),
                    _ => "h264".to_owned(),
                })
                .collect()
        }

        pub fn probe_supported_wire_codecs() -> Vec<kuku_proto::VideoFrameCodec> {
            use kuku_proto::VideoFrameCodec;
            let nvenc_codecs =
                crate::win_enc::nvenc_d3d11::probe_nvenc_supported_wire_codecs();
            let mft_codecs = WinMfEncoder::probe_mft_supported_wire_codecs();
            let mut out = Vec::with_capacity(4);
            for candidate in [
                VideoFrameCodec::Av1,
                VideoFrameCodec::HevcAnnexB,
                VideoFrameCodec::Vp9,
                VideoFrameCodec::H264AnnexB,
            ] {
                if candidate == VideoFrameCodec::H264AnnexB
                    || nvenc_codecs.contains(&candidate)
                    || mft_codecs.contains(&candidate)
                {
                    out.push(candidate);
                }
            }
            out
        }

        pub fn dimensions(&self) -> (u32, u32) {
            match &self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.dimensions(),
                WinEncoderImpl::Mft(mft) => mft.dimensions(),
            }
        }

        pub fn bitrate_bps(&self) -> u32 {
            match &self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.bitrate_bps(),
                WinEncoderImpl::Mft(mft) => mft.bitrate_bps(),
            }
        }

        pub fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
            match &self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.wire_codec(),
                WinEncoderImpl::Mft(mft) => mft.wire_codec(),
            }
        }

        pub fn is_hevc(&self) -> bool {
            match &self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.is_hevc(),
                WinEncoderImpl::Mft(mft) => mft.is_hevc(),
            }
        }

        pub fn is_hardware_accelerated(&self) -> bool {
            match &self.inner {
                WinEncoderImpl::Nvenc(_) => true,
                WinEncoderImpl::Mft(mft) => mft.is_hardware_accelerated(),
            }
        }

        pub(crate) fn is_warming_up(&self) -> bool {
            match &self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.is_warming_up(),
                WinEncoderImpl::Mft(mft) => mft.is_warming_up(),
            }
        }

        pub fn set_bitrate(&mut self, bitrate_bps: u32) {
            match &mut self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.set_bitrate(bitrate_bps),
                WinEncoderImpl::Mft(mft) => mft.set_bitrate(bitrate_bps),
            }
        }

        pub fn set_fps(&mut self, fps: u32) {
            match &mut self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.set_fps(fps),
                WinEncoderImpl::Mft(mft) => mft.set_fps(fps),
            }
        }

        pub fn set_quality_bounds(&mut self, qp_min: u8, qp_max: u8) {
            self.set_quality_bounds_for_step(qp_min, qp_max, false);
        }

        pub fn set_quality_bounds_for_step(
            &mut self,
            qp_min: u8,
            qp_max: u8,
            is_static_refinement: bool,
        ) {
            match &mut self.inner {
                WinEncoderImpl::Nvenc(nv) => {
                    nv.set_quality_bounds_for_step(qp_min, qp_max, is_static_refinement);
                }
                WinEncoderImpl::Mft(mft) => {
                    mft.set_quality_bounds_for_step(qp_min, qp_max, is_static_refinement);
                }
            }
        }

        pub fn encode_iosurface(
            &mut self,
            _surface_id: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("IOSurface zero-copy encode is macOS-only".into())
        }

        pub fn encode_iosurface_scaled(
            &mut self,
            _surface_id: u32,
            _max_short_edge_px: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("IOSurface zero-copy encode is macOS-only".into())
        }

        pub fn take_pending_output(&mut self) -> Option<(Vec<u8>, bool, u32, u32)> {
            match &mut self.inner {
                WinEncoderImpl::Nvenc(_) => None,
                WinEncoderImpl::Mft(mft) => mft.take_pending_output(),
            }
        }

        #[allow(clippy::type_complexity)]
        pub fn poll_pending_outputs(
            &mut self,
        ) -> Result<Option<(Vec<u8>, bool, u32, u32)>, String> {
            match &mut self.inner {
                WinEncoderImpl::Nvenc(_) => Ok(None),
                WinEncoderImpl::Mft(mft) => mft.poll_pending_outputs(),
            }
        }

        pub(crate) fn acquire_nv12_write_slot(&mut self, _w: u32, _h: u32) -> Option<&mut [u8]> {
            None
        }

        pub(crate) fn encode_acquired_nv12(
            &mut self,
            _w: u32,
            _h: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("acquired NV12 slot encode is only available on Linux backends".into())
        }

        fn maybe_rebuild_for_preference_change(&mut self, target_w: u32, target_h: u32) -> bool {
            let latest_epoch = crate::win_enc::active_win_encoder_pref_epoch();
            if self.pref_epoch == latest_epoch {
                return false;
            }
            let (fps, bitrate_bps, explicit_qp, wire_codec) = match &self.inner {
                WinEncoderImpl::Nvenc(nv) => (
                    nv.fps(),
                    nv.bitrate_bps(),
                    nv.explicit_qp_u8(),
                    nv.wire_codec(),
                ),
                WinEncoderImpl::Mft(mft) => (
                    mft.fps(),
                    mft.bitrate_bps(),
                    mft.explicit_qp_u8(),
                    mft.wire_codec(),
                ),
            };
            // Always advance epoch so a failing user-locked preference does not thrash every frame.
            self.pref_epoch = latest_epoch;
            if let Ok(mut cache) = mft_winner_cache().write() {
                cache.clear();
            }
            let (even_w, even_h) = ((target_w & !1).max(16), (target_h & !1).max(16));
            match Self::new_with_wire_codec_qp_and_effort(
                even_w,
                even_h,
                fps,
                bitrate_bps,
                wire_codec,
                explicit_qp,
                self.compression_effort,
            ) {
                Ok(rebuilt) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "video.encoder",
                        &format!(
                            "hot-rebuilt Windows video encoder for updated preference (epoch={latest_epoch} {even_w}x{even_h} codec={:?})",
                            rebuilt.wire_codec()
                        ),
                    );
                    *self = rebuilt;
                    true
                }
                Err(err) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.encoder",
                        &format!(
                            "failed to hot-rebuild Windows video encoder for updated preference (epoch={latest_epoch}): {err}"
                        ),
                    );
                    false
                }
            }
        }

        fn recover_nvenc_failure_into_new_encoder(
            &mut self,
            target_w: u32,
            target_h: u32,
            reason: &str,
        ) -> Result<(), String> {
            use crate::win_enc::{
                demote_win_nvenc, dxgi_adapters::enumerate_hardware_adapters,
                nvenc_d3d11::WinD3d11NvencEncoder, record_active_win_encoder,
            };

            let (failed_luid, failed_codec, saved_fps, saved_bps, saved_qp, exceeded_max_dims, device_removed, failed_key) =
                match &self.inner {
                    WinEncoderImpl::Nvenc(nv) => {
                        let (max_w, max_h) = nv.max_encode_dims();
                        (
                            nv.adapter_luid(),
                            nv.wire_codec(),
                            nv.fps(),
                            nv.bitrate_bps(),
                            nv.explicit_qp_u8(),
                            target_w > max_w || target_h > max_h,
                            nv.is_device_removed(),
                            nv.adapter_key().to_owned(),
                        )
                    }
                    WinEncoderImpl::Mft(_) => return Err(reason.to_owned()),
                };

            if device_removed {
                crate::win_enc::nvenc_d3d11::evict_shared_d3d11_device_for_luid(failed_luid);
            }

            // Resize beyond session `max_encode_w/h`: try a clean NVENC recreate first.
            if !device_removed
                && exceeded_max_dims
                && let Some(ad) = enumerate_hardware_adapters()
                    .into_iter()
                    .find(|a| a.luid == failed_luid)
                && let Ok(recreated) = WinD3d11NvencEncoder::new_with_effort(
                    target_w,
                    target_h,
                    saved_fps,
                    saved_bps,
                    failed_codec,
                    saved_qp,
                    &ad,
                    self.compression_effort == super::VideoCompressionEffort::HighCompression,
                )
            {
                record_active_win_encoder(
                    "nvenc",
                    recreated.adapter_key().to_owned(),
                    recreated.adapter_name().to_owned(),
                    recreated.wire_codec(),
                );
                self.inner = WinEncoderImpl::Nvenc(Box::new(recreated));
                return Ok(());
            }

            demote_win_nvenc(failed_codec, failed_luid, reason);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "video.encoder",
                &format!(
                    "windows NVENC runtime failure (adapter={failed_key} codec={failed_codec:?}): {reason}; switching cleanly to MFT"
                ),
            );
            let prefer_hw_mft = crate::net_profile::active_network_profile().win_prefer_hw_mft
                && !is_win_async_mft_in_cooldown(failed_codec);
            let mft = WinMfEncoder::new_internal_with_codec(
                target_w,
                target_h,
                saved_fps,
                saved_bps,
                prefer_hw_mft,
                saved_qp.map(|(lo, hi)| (u32::from(lo), u32::from(hi))),
                failed_codec,
                self.compression_effort,
            )?;
            record_active_win_encoder(
                if mft.is_hardware_accelerated() {
                    "mft"
                } else {
                    "software"
                },
                String::new(),
                String::new(),
                mft.wire_codec(),
            );
            self.inner = WinEncoderImpl::Mft(Box::new(mft));
            Ok(())
        }

        pub fn encode_nv12(
            &mut self,
            nv12: &[u8],
            w: u32,
            h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let pref_rebuilt = self.maybe_rebuild_for_preference_change(w, h);
            let eff_force_kf = force_keyframe || pref_rebuilt;
            match &mut self.inner {
                WinEncoderImpl::Nvenc(nv) => {
                    match nv.encode_nv12(nv12, w, h, eff_force_kf) {
                        Ok(res) => Ok(res),
                        Err(err) => {
                            self.recover_nvenc_failure_into_new_encoder(w, h, &err)?;
                            match &mut self.inner {
                                WinEncoderImpl::Nvenc(nv2) => {
                                    nv2.encode_nv12(nv12, w, h, true)
                                }
                                WinEncoderImpl::Mft(mft) => {
                                    mft.encode_nv12(nv12, w, h, true)
                                }
                            }
                        }
                    }
                }
                WinEncoderImpl::Mft(mft) => mft.encode_nv12(nv12, w, h, eff_force_kf),
            }
        }

        pub fn encode_rgba(
            &mut self,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            self.encode_rgba_scaled(rgba, src_w, src_h, 0, force_keyframe)
        }

        pub fn encode_rgba_scaled(
            &mut self,
            rgba: &[u8],
            src_w: u32,
            src_h: u32,
            max_short_edge_px: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let (ew, eh) = super::compute_scaled_even_dims(src_w, src_h, max_short_edge_px);
            let pref_rebuilt = self.maybe_rebuild_for_preference_change(ew, eh);
            let eff_force_kf = force_keyframe || pref_rebuilt;
            match &mut self.inner {
                WinEncoderImpl::Nvenc(nv) => {
                    match nv.encode_rgba_scaled(rgba, src_w, src_h, max_short_edge_px, eff_force_kf)
                    {
                        Ok(res) => Ok(res),
                        Err(err) => {
                            self.recover_nvenc_failure_into_new_encoder(ew, eh, &err)?;
                            match &mut self.inner {
                                WinEncoderImpl::Nvenc(nv2) => nv2.encode_rgba_scaled(
                                    rgba,
                                    src_w,
                                    src_h,
                                    max_short_edge_px,
                                    true,
                                ),
                                WinEncoderImpl::Mft(mft) => mft.encode_rgba_scaled(
                                    rgba,
                                    src_w,
                                    src_h,
                                    max_short_edge_px,
                                    true,
                                ),
                            }
                        }
                    }
                }
                WinEncoderImpl::Mft(mft) => {
                    mft.encode_rgba_scaled(rgba, src_w, src_h, max_short_edge_px, eff_force_kf)
                }
            }
        }

        /// Returns the shared `ID3D11Device` backing an active D3D11 NVENC session so WGC capture
        /// on the same GPU can feed textures directly into [`Self::encode_d3d11_bgra_texture`].
        #[allow(dead_code)]
        pub fn nvenc_d3d11_device(
            &self,
        ) -> Option<windows::Win32::Graphics::Direct3D11::ID3D11Device> {
            match &self.inner {
                WinEncoderImpl::Nvenc(nv) => Some(nv.d3d11_device().clone()),
                WinEncoderImpl::Mft(_) => None,
            }
        }

        /// Same-GPU zero-copy D3D11 `BGRA -> NV12` encode fast path (`docs/37` W3.3).
        #[allow(dead_code)]
        pub fn encode_d3d11_bgra_texture(
            &mut self,
            src_tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
            src_w: u32,
            src_h: u32,
            dst_w: u32,
            dst_h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let pref_rebuilt = self.maybe_rebuild_for_preference_change(dst_w, dst_h);
            let eff_force_kf = force_keyframe || pref_rebuilt;
            match &mut self.inner {
                WinEncoderImpl::Nvenc(nv) => nv.encode_d3d11_bgra_texture(
                    src_tex,
                    src_w,
                    src_h,
                    dst_w,
                    dst_h,
                    eff_force_kf,
                ),
                WinEncoderImpl::Mft(_) => {
                    Err("encode_d3d11_bgra_texture requires active D3D11 NVENC".into())
                }
            }
        }
    }
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux"
)))]
mod stub_vt {
    pub struct VideoToolboxH264Encoder;

    impl VideoToolboxH264Encoder {
        pub fn new(_width: u32, _height: u32, _fps: u32, _bitrate_bps: u32) -> Result<Self, String> {
            Err("Hardware H.264 encoder is only available on macOS/Windows hosts".into())
        }

        pub fn new_with_codec(
            _width: u32,
            _height: u32,
            _fps: u32,
            _bitrate_bps: u32,
            _prefer_hevc: bool,
        ) -> Result<Self, String> {
            Err("Hardware H.264/HEVC encoder is only available on macOS/Windows hosts".into())
        }

        pub fn new_with_codec_and_qp(
            _width: u32,
            _height: u32,
            _fps: u32,
            _bitrate_bps: u32,
            _prefer_hevc: bool,
            _explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            Err("Hardware H.264/HEVC encoder is only available on macOS/Windows hosts".into())
        }

        pub(crate) fn new_with_codec_qp_and_tag(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            prefer_hevc: bool,
            explicit_qp: Option<(u8, u8)>,
            _stream_tag: &'static str,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, prefer_hevc, explicit_qp)
        }

        pub const fn supports_hevc() -> bool {
            false
        }

        pub fn probe_supported_wire_codecs() -> Vec<kuku_proto::VideoFrameCodec> {
            vec![kuku_proto::VideoFrameCodec::H264AnnexB]
        }

        pub fn new_with_wire_codec_and_qp(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            _target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u8, u8)>,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, false, explicit_qp)
        }

        pub(crate) fn new_with_wire_codec_qp_and_effort(
            width: u32,
            height: u32,
            fps: u32,
            bitrate_bps: u32,
            _target_codec: kuku_proto::VideoFrameCodec,
            explicit_qp: Option<(u8, u8)>,
            _effort: super::VideoCompressionEffort,
        ) -> Result<Self, String> {
            Self::new_with_codec_and_qp(width, height, fps, bitrate_bps, false, explicit_qp)
        }

        pub(crate) fn set_compression_effort(
            &mut self,
            _effort: super::VideoCompressionEffort,
        ) -> bool {
            true
        }

        pub fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
            kuku_proto::VideoFrameCodec::H264AnnexB
        }

        pub fn is_hevc(&self) -> bool {
            false
        }

        pub fn is_hardware_accelerated(&self) -> bool {
            false
        }

        pub fn dimensions(&self) -> (u32, u32) {
            (0, 0)
        }

        pub fn bitrate_bps(&self) -> u32 {
            0
        }

        pub fn set_bitrate(&mut self, _bitrate_bps: u32) {}

        pub fn set_fps(&mut self, _fps: u32) {}

        pub fn set_quality_bounds(&mut self, _qp_min: u8, _qp_max: u8) {}

        pub fn set_quality_bounds_for_step(
            &mut self,
            _qp_min: u8,
            _qp_max: u8,
            _is_static_refinement: bool,
        ) {}

        pub(crate) fn is_warming_up(&self) -> bool {
            false
        }

        pub fn encode_iosurface(
            &mut self,
            _surface_id: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("Hardware H.264 encoder is only available on macOS/Windows hosts".into())
        }

        pub fn encode_iosurface_scaled(
            &mut self,
            _surface_id: u32,
            _max_short_edge_px: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("Hardware H.264 encoder is only available on macOS/Windows hosts".into())
        }

        pub fn take_pending_output(&mut self) -> Option<(Vec<u8>, bool, u32, u32)> {
            None
        }

        pub(crate) fn acquire_nv12_write_slot(&mut self, _w: u32, _h: u32) -> Option<&mut [u8]> {
            None
        }

        pub(crate) fn encode_acquired_nv12(
            &mut self,
            _w: u32,
            _h: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("Hardware H.264 encoder is only available on macOS/Windows/Linux hosts".into())
        }

        #[allow(clippy::type_complexity)]
        pub fn poll_pending_outputs(
            &mut self,
        ) -> Result<Option<(Vec<u8>, bool, u32, u32)>, String> {
            Ok(self.take_pending_output())
        }

        pub fn encode_nv12(
            &mut self,
            _nv12: &[u8],
            _w: u32,
            _h: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("unsupported".into())
        }

        pub fn encode_rgba(
            &mut self,
            _rgba: &[u8],
            _src_w: u32,
            _src_h: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("Hardware H.264 encoder is only available on macOS/Windows hosts".into())
        }

        pub fn encode_rgba_scaled(
            &mut self,
            _rgba: &[u8],
            _src_w: u32,
            _src_h: u32,
            _max_short_edge_px: u32,
            _force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            Err("Hardware H.264 encoder is only available on macOS/Windows hosts".into())
        }
    }
}

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub use macos_vt::VideoToolboxH264Encoder;
#[cfg(target_os = "windows")]
pub use win_mf::VideoToolboxH264Encoder;
#[cfg(target_os = "linux")]
pub use crate::linux_enc::LinuxVideoEncoder as VideoToolboxH264Encoder;
#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "windows",
    target_os = "linux"
)))]
pub use stub_vt::VideoToolboxH264Encoder;

#[inline]
fn split_dual_yuv444_bitrate(total_bps: u32) -> (u32, u32) {
    let main_bps = ((u64::from(total_bps) * 65) / 100).max(100_000) as u32;
    let aux_bps = total_bps.saturating_sub(main_bps).max(100_000);
    (main_bps, aux_bps)
}

/// Lossless-chroma dual-H.264 encoder pairing a standalone-decodable 4:2:0 `main_enc` (~65% bitrate)
/// and an auxiliary chroma-recovery `aux_enc` (~35% bitrate) packed as
/// `[main_len: u32 LE][main_annex_b][aux_annex_b]`.
pub struct DualYuv444H264Encoder {
    main_enc: VideoToolboxH264Encoder,
    aux_enc: VideoToolboxH264Encoder,
    main_nv12: Vec<u8>,
    aux_nv12: Vec<u8>,
    need_sync_idr: bool,
    sync_no_output_since: Option<std::time::Instant>,
}

impl DualYuv444H264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_bps: u32) -> Result<Self, String> {
        Self::new_with_qp(width, height, fps, bitrate_bps, None)
    }

    pub fn new_with_qp(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        explicit_qp: Option<(u8, u8)>,
    ) -> Result<Self, String> {
        let (main_bps, aux_bps) = split_dual_yuv444_bitrate(bitrate_bps);
        let main_enc = VideoToolboxH264Encoder::new_with_codec_qp_and_tag(
            width,
            height,
            fps,
            main_bps,
            false,
            explicit_qp,
            "yuv444-main",
        )?;
        let aux_enc = VideoToolboxH264Encoder::new_with_codec_qp_and_tag(
            width,
            height,
            fps,
            aux_bps,
            false,
            explicit_qp,
            "yuv444-aux",
        )?;
        Ok(Self {
            main_enc,
            aux_enc,
            main_nv12: Vec::new(),
            aux_nv12: Vec::new(),
            need_sync_idr: true,
            sync_no_output_since: None,
        })
    }

    pub fn is_hardware_accelerated(&self) -> bool {
        self.main_enc.is_hardware_accelerated() && self.aux_enc.is_hardware_accelerated()
    }

    pub fn set_bitrate(&mut self, bitrate_bps: u32) {
        let (main_bps, aux_bps) = split_dual_yuv444_bitrate(bitrate_bps);
        self.main_enc.set_bitrate(main_bps);
        self.aux_enc.set_bitrate(aux_bps);
    }

    pub fn set_fps(&mut self, fps: u32) {
        self.main_enc.set_fps(fps);
        self.aux_enc.set_fps(fps);
    }

    pub fn set_quality_bounds(&mut self, qp_min: u8, qp_max: u8) {
        self.main_enc.set_quality_bounds(qp_min, qp_max);
        self.aux_enc.set_quality_bounds(qp_min, qp_max);
    }

    pub fn set_quality_bounds_for_step(
        &mut self,
        qp_min: u8,
        qp_max: u8,
        is_static_refinement: bool,
    ) {
        self.main_enc
            .set_quality_bounds_for_step(qp_min, qp_max, is_static_refinement);
        self.aux_enc
            .set_quality_bounds_for_step(qp_min, qp_max, is_static_refinement);
    }

    pub fn encode_rgba_scaled(
        &mut self,
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        max_height: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        let (ew, eh) = compute_scaled_even_dims(src_w, src_h, max_height);
        let req_kf = force_keyframe || self.need_sync_idr;
        let main_enc = &mut self.main_enc;
        let aux_enc = &mut self.aux_enc;
        let (used_direct_slots, (main_res, aux_res)) = if let (Some(main_slot), Some(aux_slot)) = (
            main_enc.acquire_nv12_write_slot(ew, eh),
            aux_enc.acquire_nv12_write_slot(ew, eh),
        ) {
            rgba_to_dual_nv12_into_slices(rgba, src_w, src_h, ew, eh, main_slot, aux_slot)?;
            let pair = std::thread::scope(|s| {
                let aux_handle = s.spawn(move || aux_enc.encode_acquired_nv12(ew, eh, req_kf));
                let main_res = main_enc.encode_acquired_nv12(ew, eh, req_kf);
                let aux_res = match aux_handle.join() {
                    Ok(res) => res,
                    Err(_) => Err("DualYuv444H264Encoder aux thread panicked".to_owned()),
                };
                (main_res, aux_res)
            });
            (true, pair)
        } else {
            let (dw, dh) = rgba_to_dual_nv12(
                rgba,
                src_w,
                src_h,
                max_height,
                &mut self.main_nv12,
                &mut self.aux_nv12,
            )?;
            let main_nv12 = &self.main_nv12;
            let aux_nv12 = &self.aux_nv12;
            let pair = std::thread::scope(|s| {
                let aux_handle = s.spawn(move || aux_enc.encode_nv12(aux_nv12, dw, dh, req_kf));
                let main_res = main_enc.encode_nv12(main_nv12, dw, dh, req_kf);
                let aux_res = match aux_handle.join() {
                    Ok(res) => res,
                    Err(_) => Err("DualYuv444H264Encoder aux thread panicked".to_owned()),
                };
                (main_res, aux_res)
            });
            (false, pair)
        };
        let (mut main_au, mut main_is_key, out_w, out_h) = main_res?;
        let (mut aux_au, mut aux_is_key, aux_w, aux_h) = aux_res?;

        let sync_start = *self
            .sync_no_output_since
            .get_or_insert_with(std::time::Instant::now);
        if main_au.is_empty() || aux_au.is_empty() || (out_w, out_h) != (aux_w, aux_h) {
            let warmup_pending = (out_w, out_h) == (aux_w, aux_h)
                && ((main_au.is_empty() && self.main_enc.is_warming_up())
                    || (aux_au.is_empty() && self.aux_enc.is_warming_up()));
            if !warmup_pending {
                self.need_sync_idr = true;
            }
            if sync_start.elapsed() >= std::time::Duration::from_secs(4) {
                return Err(
                    "DualYuv444H264Encoder produced 0 synchronized frames for >= 4s".into(),
                );
            }
            return Ok((Vec::new(), false, out_w, out_h));
        }

        if aux_is_key && !main_is_key {
            let (m2, mk2, mw2, mh2) = if used_direct_slots {
                self.main_enc.encode_acquired_nv12(out_w, out_h, true)?
            } else {
                self.main_enc.encode_nv12(&self.main_nv12, out_w, out_h, true)?
            };
            if mk2 && !m2.is_empty() && (mw2, mh2) == (out_w, out_h) {
                main_au = m2;
                main_is_key = true;
            } else {
                self.need_sync_idr = true;
                if sync_start.elapsed() >= std::time::Duration::from_secs(4) {
                    return Err(
                        "DualYuv444H264Encoder failed to sync main IDR within 4s".into(),
                    );
                }
                return Ok((Vec::new(), false, out_w, out_h));
            }
        } else if main_is_key && !aux_is_key {
            let (a2, ak2, aw2, ah2) = if used_direct_slots {
                self.aux_enc.encode_acquired_nv12(out_w, out_h, true)?
            } else {
                self.aux_enc.encode_nv12(&self.aux_nv12, out_w, out_h, true)?
            };
            if ak2 && !a2.is_empty() && (aw2, ah2) == (out_w, out_h) {
                aux_au = a2;
                aux_is_key = true;
            } else {
                self.need_sync_idr = true;
                if sync_start.elapsed() >= std::time::Duration::from_secs(4) {
                    return Err(
                        "DualYuv444H264Encoder failed to sync aux IDR within 4s".into(),
                    );
                }
                return Ok((Vec::new(), false, out_w, out_h));
            }
        }

        self.need_sync_idr = false;
        self.sync_no_output_since = None;
        let is_key = main_is_key && aux_is_key;
        let mut payload = Vec::with_capacity(4 + main_au.len() + aux_au.len());
        payload.extend_from_slice(&(main_au.len() as u32).to_le_bytes());
        payload.extend_from_slice(&main_au);
        payload.extend_from_slice(&aux_au);
        Ok((payload, is_key, out_w, out_h))
    }
}

#[cfg(test)]
mod cross_platform_h264_tests {
    use super::*;
    use crate::linux_enc::ffmpeg_cli::*;

    #[test]
    fn rgba_to_nv12_converts_luma_and_chroma_planes_cleanly() {
        let (w, h) = (4u32, 4u32);
        // Pure red RGBA pixels: [255, 0, 0, 255]
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            rgba.extend_from_slice(&[255, 0, 0, 255]);
        }
        let mut nv12 = Vec::new();
        rgba_to_nv12(&rgba, w, w, h, &mut nv12).unwrap();
        assert_eq!(nv12.len(), (w * h * 3 / 2) as usize);
        // BT.709 studio red: Y ~= 63, U ~= 102, V ~= 240
        assert!((nv12[0] as i32 - 63).abs() <= 2);
        assert!((nv12[16] as i32 - 102).abs() <= 2);
        assert!((nv12[17] as i32 - 240).abs() <= 2);

        // Single-pass scaled 8x8 -> 4x4 conversion with zero intermediate RGBA buffer
        let mut rgba_8 = Vec::with_capacity(8 * 8 * 4);
        for _ in 0..64 {
            rgba_8.extend_from_slice(&[255, 0, 0, 255]);
        }
        let mut scaled_nv12 = vec![0u8; 4 * 4 * 3 / 2];
        rgba_to_nv12_scaled_into_slice(&rgba_8, 8, 8, 4, 4, &mut scaled_nv12).unwrap();
        assert!((scaled_nv12[0] as i32 - 63).abs() <= 2);
        assert!((scaled_nv12[16] as i32 - 102).abs() <= 2);
        assert!((scaled_nv12[17] as i32 - 240).abs() <= 2);
    }

    #[test]
    fn compute_scaled_even_dims_bounds_ultrawide_within_level_42_box() {
        // 21.6:10 ultrawide virtual display (`2772x1280`) capped at 1080p box -> `1920x886`
        assert_eq!(compute_scaled_even_dims(2772, 1280, 1080), (1920, 886));
        // Native `0` preserves full even resolution for `Ultra` preset up to 4096-px silicon limit
        assert_eq!(compute_scaled_even_dims(2772, 1280, 0), (2772, 1280));
        assert_eq!(compute_scaled_even_dims(3840, 2160, 0), (3840, 2160));
        // 32:9 super-ultrawide (`5120x1440`) capped at 1080p -> `1920x540` (`4,080 <= 8,192` MBs)
        let (uw_w, uw_h) = compute_scaled_even_dims(5120, 1440, 1080);
        assert_eq!((uw_w, uw_h), (1920, 540));
        assert!(uw_w.div_ceil(16) * uw_h.div_ceil(16) <= 8_192);
        // 32:9 super-ultrawide (`5120x1440`) in `0` (`Ultra`) mode clamps cleanly to `4096x1152`
        assert_eq!(compute_scaled_even_dims(5120, 1440, 0), (4096, 1152));
        // `1088` short-edge ceiling still enforces Level 4.2 (`<= 8,192` macroblocks)
        let (l42_w, l42_h) = compute_scaled_even_dims(3840, 2160, 1088);
        assert!(l42_w.div_ceil(16) * l42_h.div_ceil(16) <= 8_192);
        // Standard 16:9 2K (`2560x1440`) capped at 1080p -> `1920x1080`
        assert_eq!(compute_scaled_even_dims(2560, 1440, 1080), (1920, 1080));
        // 16:10 WUXGA (`1920x1200`) stays 1:1 unscaled at 1080p tier (never 0.9x -> `1728x1080`)
        assert_eq!(compute_scaled_even_dims(1920, 1200, 1080), (1920, 1200));
        assert_eq!(compute_scaled_even_dims(1200, 1920, 1080), (1200, 1920));
        // Portrait mobile (`1080x2400`) capped at 1080p -> `864x1920`
        assert_eq!(compute_scaled_even_dims(1080, 2400, 1080), (864, 1920));
        // Level 5.0/5.1/5.2 2K/2.5K/4K preservation (`short_cap > 1088`):
        // 16:10 2.5K WQXGA (`2560x1600`), 21:9 2K ultrawide (`3440x1440`), 20:9 2K (`3200x1440`), and 4K (`3840x2160`)
        assert_eq!(compute_scaled_even_dims(2560, 1600, 1440), (2560, 1600));
        assert_eq!(compute_scaled_even_dims(3440, 1440, 1440), (3440, 1440));
        assert_eq!(compute_scaled_even_dims(3200, 1440, 1440), (3200, 1440));
        assert_eq!(compute_scaled_even_dims(3840, 2160, 2160), (3840, 2160));
        // Standard 1366x768 laptop panels must stay native 1366x768 (not 1364x766 subpixel blur).
        assert_eq!(compute_scaled_even_dims(1366, 768, 768), (1366, 768));
        // Tiny/zero/odd & u32::MAX inputs never panic or underflow 16x16
        assert_eq!(compute_scaled_even_dims(0, 0, 0), (16, 16));
        assert_eq!(compute_scaled_even_dims(1, 15, 1080), (16, 16));
        assert_eq!(compute_scaled_even_dims(17, 19, 0), (16, 18));
        let (max_w, max_h) = compute_scaled_even_dims(u32::MAX, u32::MAX, u32::MAX);
        assert_eq!((max_w, max_h), (4096, 4096));
    }

    #[test]
    fn rgba_bilinear_groups_match_center_samples_across_resolution_changes() {
        let mut scaler = RgbaBilinearRowScaler::new();
        // Reuse larger scratch rows, including for a near miss with the same
        // output width. Only the current source width determines the phases.
        for (sw, sh, dw, dh) in [
            (96, 36, 64, 24),
            (95, 36, 64, 24),
            (80, 32, 60, 24),
            (72, 31, 54, 28),
            (60, 31, 40, 23),
        ] {
            let mut src = vec![0u8; sw * sh * 4];
            for (i, byte) in src.iter_mut().enumerate() {
                *byte = ((i * 73) ^ (i >> 3) ^ (i >> 7)) as u8;
            }
            let mut dst = vec![0u8; dw * dh * 4];
            scaler.scale_rows_into(
                (sw as u32, sh as u32),
                (dw as u32, dh as u32),
                &mut dst,
                |y, row| row.copy_from_slice(&src[y * sw * 4..(y + 1) * sw * 4]),
            );
            for (i, out) in dst.as_chunks::<4>().0.iter().enumerate() {
                let (x0, x1, wx) = bilinear_center_sample_coord(i % dw, sw, dw);
                let (y0, y1, wy) = bilinear_center_sample_coord(i / dw, sh, dh);
                for (c, &actual) in out[..3].iter().enumerate() {
                    let sample = |x: usize, y: usize| u32::from(src[(y * sw + x) * 4 + c]);
                    let sum = sample(x0, y0) * (256 - wx) * (256 - wy)
                        + sample(x1, y0) * wx * (256 - wy)
                        + sample(x0, y1) * (256 - wx) * wy
                        + sample(x1, y1) * wx * wy;
                    assert_eq!(actual, ((sum + 32_768) >> 16) as u8);
                }
                assert_eq!(out[3], 255);
            }
        }
    }

    #[test]
    fn rgba_bilinear_row_scaler_preserves_1px_white_lines_from_4k_to_1080p_and_2k() {
        const SRC_W: u32 = 3840;
        const SRC_H: u32 = 2160;
        let mut scaler = RgbaBilinearRowScaler::new();

        for &(dst_w, dst_h) in &[(1920u32, 1080u32), (2560u32, 1440u32)] {
            // Test all 3 modulo-3 phase alignments (`1919, 1920, 1921` and `1079, 1080, 1081`)
            for phase in 0..3usize {
                let line_x = 1919 + phase;
                let line_y = 1079 + phase;
                let mut row_loads = vec![0u32; SRC_H as usize];
                let mut dst = vec![0u8; (dst_w * dst_h * 4) as usize];

                scaler.scale_rows_into((SRC_W, SRC_H), (dst_w, dst_h), &mut dst, |sy, out_row| {
                    row_loads[sy] += 1;
                    if sy == line_y {
                        out_row.fill(255);
                    } else {
                        out_row.fill(0);
                        for px in out_row.as_chunks_mut::<4>().0 {
                            px[3] = 255;
                        }
                        let v_off = line_x * 4;
                        out_row[v_off] = 255;
                        out_row[v_off + 1] = 255;
                        out_row[v_off + 2] = 255;
                    }
                });

                assert!(
                    row_loads.iter().all(|&c| c <= 1),
                    "each 4K source row must be loaded at most once for {dst_w}x{dst_h} (phase={phase})"
                );

                // 1) Every output row `dy` MUST retain the 1px vertical white line (`max_r > 0`)
                for dy in 0..(dst_h as usize) {
                    let row = &dst[dy * (dst_w as usize) * 4..(dy + 1) * (dst_w as usize) * 4];
                    let max_v = row.as_chunks::<4>().0.iter().map(|px| px[0]).max().unwrap_or(0);
                    assert!(
                        max_v >= 64,
                        "1px vertical line at x={line_x} dropped out on row dy={dy} ({SRC_W}x{SRC_H} -> {dst_w}x{dst_h}): max_v={max_v}"
                    );
                }

                // 2) Every output column `dx` MUST retain the 1px horizontal white line (`max_r > 0`)
                let mut best_row_min = 0u8;
                for dy in 0..(dst_h as usize) {
                    let row = &dst[dy * (dst_w as usize) * 4..(dy + 1) * (dst_w as usize) * 4];
                    let row_min = row.as_chunks::<4>().0.iter().map(|px| px[0]).min().unwrap_or(0);
                    best_row_min = best_row_min.max(row_min);
                }
                assert!(
                    best_row_min >= 64,
                    "1px horizontal line at y={line_y} dropped out ({SRC_W}x{SRC_H} -> {dst_w}x{dst_h}): best_row_min={best_row_min}"
                );
            }
        }
    }

    #[test]
    fn nv12_converters_handle_tiny_odd_and_reject_malformed_slices_without_panicking() {
        // Reject `src_w < even_w` (previously risked reading past end of row on small stride)
        let buf_10x16 = vec![128u8; 16 * 16 * 4];
        let mut out = vec![0u8; 16 * 16 * 3 / 2];
        assert!(rgba_to_nv12_into_slice(&buf_10x16, 10, 16, 16, &mut out).is_err());

        let mut vec_out = Vec::new();
        assert!(rgba_to_nv12(&[], 4, u32::MAX, u32::MAX, &mut vec_out).is_err());
        assert!(rgba_to_nv12(&buf_10x16, 16, 15, 16, &mut vec_out).is_err());
        assert!(rgba_to_nv12(&buf_10x16[..64], 16, 16, 16, &mut vec_out).is_err());

        // Odd source dimensions (`17x19`) with even target (`16x18`) crop/stride-step cleanly
        let odd_rgba = vec![200u8; 17 * 19 * 4];
        let mut odd_nv12 = vec![0u8; 16 * 18 * 3 / 2];
        rgba_to_nv12_scaled_into_slice(&odd_rgba, 17, 19, 16, 16, &mut odd_nv12[..16 * 16 * 3 / 2])
            .unwrap();
        rgba_to_nv12_into_slice(&odd_rgba, 17, 16, 18, &mut odd_nv12).unwrap();

        // Tiny `2x2 -> 16x16` upscale succeeds with zero out-of-bounds reads
        let tiny_rgba = vec![90u8; 2 * 2 * 4];
        let mut up_nv12 = vec![0u8; 16 * 16 * 3 / 2];
        rgba_to_nv12_scaled_into_slice(&tiny_rgba, 2, 2, 16, 16, &mut up_nv12).unwrap();

        // `0x0` / `1x1` / odd `dst` / short `out_nv12` return clean `Err` without panicking
        assert!(rgba_to_nv12_scaled_into_slice(&tiny_rgba, 1, 2, 16, 16, &mut up_nv12).is_err());
        assert!(rgba_to_nv12_scaled_into_slice(&odd_rgba, 17, 19, 15, 16, &mut up_nv12).is_err());
        assert!(rgba_to_nv12_scaled_into_slice(&tiny_rgba, 2, 2, 16, 16, &mut up_nv12[..10]).is_err());

        // Multi-band odd-source HD downscale (`1921x1081 -> 1280x720`)
        let hd_odd_rgba = vec![140u8; 1921 * 1081 * 4];
        let mut hd_nv12 = vec![0u8; 1280 * 720 * 3 / 2];
        rgba_to_nv12_scaled_into_slice(&hd_odd_rgba, 1921, 1081, 1280, 720, &mut hd_nv12).unwrap();
    }

    #[test]
    fn normalize_mf_annex_b_caches_sps_pps_and_prepends_to_idr() {
        let mut sps = Vec::new();
        let mut pps = Vec::new();
        // First buffer has SPS(7) + PPS(8) + IDR(5) with 3-byte and 4-byte start codes
        let first = [
            0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f, // SPS
            0, 0, 1, 0x68, 0xce, 0x3c, 0x80, // PPS
            0, 0, 0, 1, 0x65, 0x88, 0x84, // IDR
        ];
        let (out1, idr1) = normalize_mf_h264_annex_b(&first, &mut sps, &mut pps).unwrap();
        assert!(idr1);
        assert_eq!(sps, vec![0x67, 0x42, 0x00, 0x1f]);
        assert_eq!(pps, vec![0x68, 0xce, 0x3c, 0x80]);
        assert!(out1.starts_with(&[0, 0, 0, 1, 0x67]));

        // Subsequent P-frame (NAL 1) must NOT be marked IDR
        let p_raw = [0, 0, 0, 1, 0x41, 0x9a, 0x22];
        let (_, idr2) = normalize_mf_h264_annex_b(&p_raw, &mut sps, &mut pps).unwrap();
        assert!(!idr2);

        // Subsequent bare IDR without inline SPS/PPS gets cached SPS+PPS prepended automatically
        let bare_idr = [0, 0, 0, 1, 0x65, 0x11, 0x22];
        let (out3, idr3) = normalize_mf_h264_annex_b(&bare_idr, &mut sps, &mut pps).unwrap();
        assert!(idr3);
        assert!(out3.starts_with(&[0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f, 0, 0, 0, 1, 0x68]));
    }

    #[test]
    fn normalize_mf_annex_b_handles_hw_mft_midstream_aud_sei_idr_and_clean_point_without_headers() {
        let mut sps = Vec::new();
        let mut pps = Vec::new();
        // Out-of-band `MF_MT_MPEG_SEQUENCE_HEADER` blob with trailing 0x00 padding (QSV / NVENC)
        let seq_hdr_blob = [
            0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0x00, 0x00, // SPS + trailing 0s
            0, 0, 0, 1, 0x68, 0xee, 0x3c, 0xb0, 0x00, // PPS + trailing 0
        ];
        extract_sps_pps_from_annex_b(&seq_hdr_blob, &mut sps, &mut pps);
        assert_eq!(sps, vec![0x67, 0x64, 0x00, 0x28]);
        assert_eq!(pps, vec![0x68, 0xee, 0x3c, 0xb0]);

        // Mid-stream `CODECAPI_AVEncVideoForceKeyFrame` output with AUD(9) + SEI(6) + IDR(5) and NO inline SPS/PPS:
        // AUD(9) must remain strictly first per ITU-T H.264 §7.4.1.2.3, followed by SPS(7) -> PPS(8) -> SEI(6) -> IDR(5).
        let hw_forced_idr = [
            0, 0, 0, 1, 0x09, 0xf0, // AUD (NAL 9)
            0, 0, 0, 1, 0x06, 0x05, 0x01, 0xaa, // SEI (NAL 6)
            0, 0, 0, 1, 0x65, 0x88, 0x80, // IDR (NAL 5)
        ];
        let (out_aud_idr, is_kf1) =
            normalize_mf_h264_annex_b_with_clean_point(&hw_forced_idr, &mut sps, &mut pps, false)
                .unwrap();
        assert!(is_kf1);
        assert_eq!(
            out_aud_idr,
            vec![
                0, 0, 0, 1, 0x09, 0xf0, // AUD first
                0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, // Cached SPS
                0, 0, 0, 1, 0x68, 0xee, 0x3c, 0xb0, // Cached PPS
                0, 0, 0, 1, 0x06, 0x05, 0x01, 0xaa, // SEI
                0, 0, 0, 1, 0x65, 0x88, 0x80, // IDR
            ]
        );

        // Hardware MFT recovery Intra slice (`NAL 1`) flagged via `MFSampleExtension_CleanPoint = 1`
        let clean_point_i_slice = [0, 0, 0, 1, 0x41, 0x9a, 0x55];
        let (out_cp, is_kf2) = normalize_mf_h264_annex_b_with_clean_point(
            &clean_point_i_slice,
            &mut sps,
            &mut pps,
            true,
        )
        .unwrap();
        assert!(is_kf2);
        assert_eq!(
            out_cp,
            vec![
                0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, // Cached SPS
                0, 0, 0, 1, 0x68, 0xee, 0x3c, 0xb0, // Cached PPS
                0, 0, 0, 1, 0x41, 0x9a, 0x55, // Recovery Intra slice
            ]
        );
    }

    #[test]
    fn win_mft_ceilings_distinguish_true_cpu_mft_from_sync_hw_mft() {
        // Synchronous hardware MFT (`is_sw_cpu_mft == false`): full 144 FPS and 100 Mbps headroom,
        // no 1080p CPU dimension clamping.
        assert_eq!(
            compute_win_mft_ceilings(false, 144, 50_000_000),
            (144, 144, 50_000_000)
        );
        assert_eq!(
            compute_win_mft_ceilings(false, 120, 80_000_000),
            (120, 120, 80_000_000)
        );
        assert_eq!(
            compute_win_mft_ceilings(false, 144, 120_000_000),
            (144, 144, 100_000_000)
        );

        // True CPU MFT (`CLSID_CMS_H264_ENCODER_MFT`, `is_sw_cpu_mft == true`):
        // manual FPS raised to 60 (`15..=60` nominal init, `1..=60` runtime) and bitrate to 24 Mbps,
        // while keeping `<= 1920x1080` dimension safety clamp (`<= 1280x720` when 720p-capped).
        assert_eq!(
            compute_win_mft_ceilings(true, 120, 45_000_000),
            (60, 60, 24_000_000)
        );
        assert_eq!(
            compute_win_mft_ceilings(true, 10, 16_000_000),
            (15, 10, 16_000_000)
        );
        assert_eq!(clamp_win_cpu_mft_dims(3840, 2160, false), (1920, 1080));
        assert_eq!(clamp_win_cpu_mft_dims(2560, 1440, true), (1280, 720));

        // Original clarity mode (`allow_native_2k == true`) preserves 2560x1440 & 2560x1600 1:1
        // unscaled, relaxes CPU QP floor to 12 (`<= 14` -> `14`), and opens 32 Mbps bitrate allowance.
        assert_eq!(
            clamp_win_cpu_mft_dims_for_mode(2560, 1440, false, true),
            (2560, 1440)
        );
        assert_eq!(
            clamp_win_cpu_mft_dims_for_mode(2560, 1600, false, true),
            (2560, 1600)
        );
        assert_eq!(
            compute_win_mft_ceilings_for_mode(true, true, 60, 32_000_000),
            (60, 60, 32_000_000)
        );
        assert_eq!(effective_win_cpu_qp_min(10, false, Some((10, 22))), 12);
        assert_eq!(effective_win_cpu_qp_min(12, false, Some((12, 25))), 14);
        assert_eq!(effective_win_cpu_qp_min(10, false, Some((15, 32))), 18);

        assert_eq!(
            compute_win_mft_ceilings(false, 144, 32_000_000),
            (144, 144, 32_000_000)
        );
        assert!(should_reinit_win_mft_for_fps(false, 60, 120, false));
        assert!(!should_reinit_win_mft_for_fps(false, 60, 120, true));
        assert!(!should_reinit_win_mft_for_fps(false, 120, 144, false));
        assert!(!should_reinit_win_mft_for_fps(false, 60, 60, false));
        assert!(!should_reinit_win_mft_for_fps(true, 60, 120, false));
    }

    #[test]
    fn calc_h264_q_values_clamps_high_motion_blur_and_scales_with_bitrate() {
        let (qmin_low, qmax_low, qual_low) = calc_h264_q_values(1920, 1080, 600_000);
        let (qmin_mid, qmax_mid, qual_mid) = calc_h264_q_values(1920, 1080, 6_000_000);
        let (qmin_hi, qmax_hi, qual_hi) = calc_h264_q_values(1920, 1080, 16_000_000);
        let (qmin_peak, qmax_peak, qual_peak) = calc_h264_q_values(1920, 1080, 24_000_000);
        assert!(qmin_hi < qmin_mid && qmin_mid <= qmin_low);
        assert!(qmax_hi < qmax_mid && qmax_mid <= qmax_low);
        assert!(qmax_low <= 44, "QP ceiling must stay <= 44 to prevent QP 51 macroblock soup");
        assert!(qual_hi > qual_mid && qual_mid > qual_low);
        assert_eq!((qmin_peak, qmax_peak, qual_peak), (10, 22, 96));

        // BPP-coupled Windows HW MFT `MaxQP`: crisp `22` at high BPP, automatic relaxation at low BPP (`4K @ 4 Mbps`)
        assert_eq!(effective_win_hw_qp_max(22, qmax_peak, true, qmin_peak), 22);
        let (qmin_4k_low, qmax_4k_low, _) = calc_h264_q_values(3840, 2160, 4_000_000);
        let hw_relaxed = effective_win_hw_qp_max(22, qmax_4k_low, true, qmin_4k_low);
        assert!(
            hw_relaxed >= 36,
            "4K @ 4 Mbps HW MFT must relax MaxQP >= 36 to prevent VBV lower-half mosaic, got {hw_relaxed}"
        );
        assert_eq!(effective_win_hw_qp_max(22, qmax_4k_low, false, 12), 22);

        // Motion/IDR step preserves `4K @ 4 Mbps -> >= 42` and `1920x1200 @ 1.2 Mbps -> 42`
        // VBV overflow protection on Windows HW MFT.
        assert!(
            effective_win_hw_qp_max_for_step(24, qmax_4k_low, true, 18, 4_000_000, false) >= 42
        );
        let (qmin_1200_low, qmax_1200_low, _) = calc_h264_q_values(1920, 1200, 1_200_000);
        assert_eq!(
            effective_win_hw_qp_max_for_step(
                22,
                qmax_1200_low,
                true,
                qmin_1200_low,
                1_200_000,
                false
            ),
            42
        );
        // Zero-motion static refinement P-frame lifts the weak-link MaxQP=42 clamp and caps at 24
        // so dark-mode UI text sharpens cleanly.
        assert_eq!(
            effective_win_hw_qp_max_for_step(28, qmax_low, true, 14, 1_200_000, true),
            24
        );
        assert_eq!(
            effective_win_hw_qp_max_for_step(22, qmax_low, true, 14, 1_500_000, true),
            22
        );
        assert_eq!(
            effective_win_hw_qp_max_for_step(24, qmax_low, true, 18, 1_500_000, true),
            24
        );

        // Low-bitrate Windows HW MFT static refinement temporarily pulses mean/max/VBV/quality
        // and restores exact normal values for motion frames (and never pulses SW MFT).
        let pulsed_1200k = compute_win_mft_static_refinement_rate_override(
            1_200_000,
            true,
            true,
            1_500_000,
            100 * 1024,
            40,
        );
        assert_eq!(
            pulsed_1200k,
            WinMftStepRateProps {
                mean_bps: 4_500_000,
                max_bps: 5_625_000,
                vbv_bytes: 384 * 1024,
                quality_pct: 88,
            }
        );
        let pulsed_2500k = compute_win_mft_static_refinement_rate_override(
            2_500_000,
            true,
            true,
            3_125_000,
            208 * 1024,
            45,
        );
        assert_eq!(
            pulsed_2500k,
            WinMftStepRateProps {
                mean_bps: 7_500_000,
                max_bps: 9_375_000,
                vbv_bytes: 384 * 1024,
                quality_pct: 88,
            }
        );
        let pulsed_5000k = compute_win_mft_static_refinement_rate_override(
            5_000_000,
            true,
            true,
            5_750_000,
            625 * 1024,
            54,
        );
        assert_eq!(
            pulsed_5000k,
            WinMftStepRateProps {
                mean_bps: 9_000_000,
                max_bps: 11_250_000,
                vbv_bytes: 625 * 1024,
                quality_pct: 88,
            }
        );
        let pulsed_6500k = compute_win_mft_static_refinement_rate_override(
            6_500_000,
            true,
            true,
            7_475_000,
            812_500,
            60,
        );
        assert_eq!(
            pulsed_6500k,
            WinMftStepRateProps {
                mean_bps: 9_000_000,
                max_bps: 11_250_000,
                vbv_bytes: 812_500,
                quality_pct: 88,
            }
        );
        let pulsed_20000k = compute_win_mft_static_refinement_rate_override(
            20_000_000,
            true,
            true,
            23_000_000,
            2_500_000,
            92,
        );
        assert_eq!(
            pulsed_20000k,
            WinMftStepRateProps {
                mean_bps: 20_000_000,
                max_bps: 23_000_000,
                vbv_bytes: 2_500_000,
                quality_pct: 92,
            }
        );
        assert_eq!(
            compute_win_mft_static_refinement_rate_override(
                1_200_000,
                true,
                false,
                1_500_000,
                100 * 1024,
                40,
            ),
            WinMftStepRateProps {
                mean_bps: 1_200_000,
                max_bps: 1_500_000,
                vbv_bytes: 100 * 1024,
                quality_pct: 40,
            }
        );
        assert_eq!(
            compute_win_mft_static_refinement_rate_override(
                1_200_000,
                false,
                true,
                1_500_000,
                100 * 1024,
                40,
            ),
            WinMftStepRateProps {
                mean_bps: 1_200_000,
                max_bps: 1_500_000,
                vbv_bytes: 100 * 1024,
                quality_pct: 40,
            }
        );
    }

    #[test]
    fn win_mft_incomplete_and_no_sample_flags_match_media_foundation() {
        assert_eq!(WIN_MFT_OUTPUT_DATA_BUFFER_INCOMPLETE, 0x0100_0000);
        assert_ne!(WIN_MFT_OUTPUT_DATA_BUFFER_INCOMPLETE, 0x0000_0001);
        assert_eq!(WIN_MFT_OUTPUT_DATA_BUFFER_NO_SAMPLE, 0x0000_0300);

        assert!(win_mft_output_has_no_sample(0x0000_0300));
        assert!(win_mft_output_has_no_sample(0x0100_0300));
        // `FORMAT_CHANGE` (`0x100`) and `STREAM_END` (`0x200`) share bits with `0x300`
        // and must NOT be misclassified as `NO_SAMPLE`.
        assert!(!win_mft_output_has_no_sample(0x0000_0100));
        assert!(!win_mft_output_has_no_sample(0x0000_0200));
        assert!(!win_mft_output_has_no_sample(0x0100_0000));
        assert!(!win_mft_output_has_no_sample(0));
    }

    #[test]
    fn win_mft_trailing_slice_coalesce_budget_handles_staging_and_multislice() {
        assert_eq!(
            win_mft_trailing_slice_coalesce_budget_us(0, false, false, false, 1920, 1020),
            None
        );
        assert_eq!(
            win_mft_trailing_slice_coalesce_budget_us(2, false, true, true, 1920, 1020),
            None
        );
        assert_eq!(
            win_mft_trailing_slice_coalesce_budget_us(1, false, false, false, 1920, 1020),
            None
        );
        assert_eq!(
            win_mft_trailing_slice_coalesce_budget_us(1, false, true, false, 1920, 1020),
            Some((2_500, 6_000))
        );
        assert_eq!(
            win_mft_trailing_slice_coalesce_budget_us(1, false, false, true, 1920, 1020),
            Some((2_500, 6_000))
        );
        assert_eq!(
            win_mft_trailing_slice_coalesce_budget_us(1, false, true, true, 1920, 1020),
            Some((3_000, 12_000))
        );
        assert_eq!(
            win_mft_trailing_slice_coalesce_budget_us(0, true, false, false, 1280, 720),
            Some((3_000, 12_000))
        );
    }

    #[test]
    fn win_hw_mft_moving_frame_vbv_guard_covers_1920x1020_lan_bitrates() {
        // High-bitrate LAN `1920x1020` (`8..24 Mbps`) has `auto_qmax < 34`; moving frames must
        // still relax `MaxQP >= 38` to avoid mid-row VBV starvation during full-page scrolling.
        for bps in [8_000_000u32, 16_000_000, 24_000_000] {
            let (qmin, qmax, _) = calc_h264_q_values(1920, 1020, bps);
            let moving = effective_win_hw_qp_max_for_step(22, qmax, true, qmin, bps, false);
            assert!(
                moving >= 38,
                "1920x1020 @ {bps} bps moving HW MFT must relax MaxQP >= 38, got {moving}"
            );
            let static_ref = effective_win_hw_qp_max_for_step(22, qmax, true, qmin, bps, true);
            assert!(
                static_ref <= 24,
                "1920x1020 @ {bps} bps static refinement must stay <= 24, got {static_ref}"
            );
        }
        // `> 25 Mbps` moving HW MFT frames still relax to `>= 34`.
        let (qmin_30m, qmax_30m, _) = calc_h264_q_values(1920, 1020, 30_000_000);
        assert!(
            effective_win_hw_qp_max_for_step(22, qmax_30m, true, qmin_30m, 30_000_000, false) >= 34
        );
        // SW CPU MFT is untouched by both the HW moving VBV guard and the HW static refinement clamp.
        assert_eq!(
            effective_win_hw_qp_max_for_step(22, 24, false, 12, 16_000_000, false),
            22
        );
        assert_eq!(
            effective_win_hw_qp_max_for_step(34, 34, false, 18, 1_200_000, true),
            34
        );
    }

    #[test]
    fn win_mft_vendor_mismatch_and_legacy_intel_non_mod16_helpers() {
        // Cross-vendor global MFT returned by adapter-scoped MFTEnum2 must not inherit wrong LUID.
        assert!(win_mft_is_vendor_mismatch_global_fallback(
            "NVIDIA H.264 Encoder MFT",
            "Intel(R) HD Graphics 4600"
        ));
        assert!(win_mft_is_vendor_mismatch_global_fallback(
            "AMDh264Encoder",
            "Intel(R) HD Graphics 4600"
        ));
        assert!(!win_mft_is_vendor_mismatch_global_fallback(
            "Intel® Quick Sync Video H.264 Encoder MFT",
            "Intel(R) HD Graphics 4600"
        ));
        assert!(!win_mft_is_vendor_mismatch_global_fallback(
            "NVIDIA H.264 Encoder MFT",
            "NVIDIA GeForce RTX 4070"
        ));

        // Legacy Intel HD 4600 non-mod-16 (`1920x1020`) uses 1D aligned input buffer.
        assert!(win_mft_is_legacy_intel_non_mod16(
            "Intel(R) HD Graphics 4600",
            "Intel® Quick Sync Video H.264 Encoder MFT",
            1920,
            1020
        ));
        // Mod-16 (`1920x1088`, `1280x720`) and modern GPUs keep 2D input buffer.
        assert!(!win_mft_is_legacy_intel_non_mod16(
            "Intel(R) HD Graphics 4600",
            "Intel® Quick Sync Video H.264 Encoder MFT",
            1920,
            1088
        ));
        assert!(!win_mft_is_legacy_intel_non_mod16(
            "Intel(R) UHD Graphics 770",
            "Intel® Quick Sync Video H.264 Encoder MFT",
            1920,
            1020
        ));
        assert!(!win_mft_is_legacy_intel_non_mod16(
            "NVIDIA GeForce GTX 1060",
            "NVIDIA H.264 Encoder MFT",
            1920,
            1020
        ));
    }

    #[test]
    fn win_mft_intel_qsv_detection_and_bitrate_hysteresis() {
        assert!(win_mft_is_intel_qsv(
            "Intel® Quick Sync Video H.264 Encoder MFT",
            "Intel(R) UHD Graphics 630"
        ));
        assert!(win_mft_is_intel_qsv(
            "Intel® Hardware H265 Encoder MFT",
            "Microsoft Basic Render Driver"
        ));
        assert!(win_mft_is_intel_qsv("Unknown MFT", "Intel(R) Iris Xe Graphics"));
        assert!(!win_mft_is_intel_qsv(
            "NVIDIA H.264 Encoder MFT",
            "NVIDIA GeForce RTX 4070"
        ));
        assert!(!win_mft_is_intel_qsv("AMDh264Encoder", "AMD Radeon(TM) Graphics"));

        // Intel QSV blocks small/rapid mid-stream rate tweaks (< 1500ms or < max(500k, cur/6)).
        assert!(!win_mft_should_apply_dynamic_bitrate_change(
            true, false, 12_000_000, 10_000_000, 1_499
        ));
        assert!(!win_mft_should_apply_dynamic_bitrate_change(
            true, false, 12_000_000, 10_600_000, 3_000
        ));
        assert!(win_mft_should_apply_dynamic_bitrate_change(
            true, false, 12_000_000, 10_000_000, 1_500
        ));
        // Emergency >= 25% drop allowed after 500ms, blocked before 500ms.
        assert!(!win_mft_should_apply_dynamic_bitrate_change(
            true, true, 12_000_000, 9_000_000, 499
        ));
        assert!(win_mft_should_apply_dynamic_bitrate_change(
            true, true, 12_000_000, 9_000_000, 500
        ));
        // Narrowband QSV upward ramp (`800k -> 1.2M`, delta `400k`) is allowed after 1500ms.
        assert!(!win_mft_should_apply_dynamic_bitrate_change(
            true, false, 800_000, 1_200_000, 1_499
        ));
        assert!(win_mft_should_apply_dynamic_bitrate_change(
            true, false, 800_000, 1_200_000, 1_500
        ));
        // Non-QSV keeps tighter delta threshold without 1500ms hold.
        assert!(win_mft_should_apply_dynamic_bitrate_change(
            false, false, 12_000_000, 11_400_000, 50
        ));
        assert!(!win_mft_should_apply_dynamic_bitrate_change(
            false, false, 12_000_000, 11_600_000, 5_000
        ));
    }

    #[test]
    fn win_mft_expected_vendor_id_and_effective_adapter_luid_remap() {
        assert_eq!(
            win_mft_expected_vendor_id("NVIDIA H.264 Encoder MFT"),
            Some(0x10DE)
        );
        assert_eq!(win_mft_expected_vendor_id("NVENC HEVC"), Some(0x10DE));
        assert_eq!(
            win_mft_expected_vendor_id("Intel® Quick Sync Video H.264 Encoder MFT"),
            Some(0x8086)
        );
        assert_eq!(
            win_mft_expected_vendor_id("Intel Hardware H265 Encoder MFT"),
            Some(0x8086)
        );
        assert_eq!(win_mft_expected_vendor_id("AMD AMF H.264"), Some(0x1002));
        assert_eq!(
            win_mft_expected_vendor_id("Microsoft H264 Encoder MFT"),
            None
        );

        const LUID_P4: u64 = 0x1001;
        const LUID_UHD630: u64 = 0x2002;
        const LUID_INTEL_DISP: u64 = 0x3003;

        // Exact Issue #92 topology: VDD display on NVIDIA Tesla P4, headless Intel UHD 630.
        let issue92_adapters = vec![
            (LUID_P4, true, 0x10DE, "NVIDIA Tesla P4".to_owned()),
            (
                LUID_UHD630,
                false,
                0x8086,
                "Intel(R) UHD Graphics 630".to_owned(),
            ),
        ];

        // Even when MFTEnum2 stamps raw_luid = Tesla P4, Intel QSV MFT must remap to UHD 630.
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "Intel® Quick Sync Video H.264 Encoder MFT",
                Some(LUID_P4),
                Some(LUID_P4),
                &issue92_adapters,
            ),
            Some(LUID_UHD630)
        );
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "Intel® Hardware H265 Encoder MFT",
                Some(LUID_P4),
                None,
                &issue92_adapters,
            ),
            Some(LUID_UHD630)
        );
        // Missing raw_luid with mismatched loop_luid remaps to UHD 630.
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "Intel® Quick Sync Video H.264 Encoder MFT",
                None,
                Some(LUID_P4),
                &issue92_adapters,
            ),
            Some(LUID_UHD630)
        );
        // Global MFTEnumEx (None, None) pins Intel QSV to UHD 630 instead of default adapter 0.
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "Intel® Quick Sync Video H.264 Encoder MFT",
                None,
                None,
                &issue92_adapters,
            ),
            Some(LUID_UHD630)
        );
        // NVIDIA NVENC MFT stamped with Intel LUID remaps to Tesla P4.
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "NVIDIA H.264 Encoder MFT",
                Some(LUID_UHD630),
                Some(LUID_UHD630),
                &issue92_adapters,
            ),
            Some(LUID_P4)
        );
        // AMD MFT on NVIDIA+Intel host has no matching adapter -> None.
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "AMDh264Encoder",
                Some(LUID_P4),
                Some(LUID_P4),
                &issue92_adapters,
            ),
            None
        );
        // Generic / Microsoft MFT preserves raw_luid.or(loop_luid).
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "Microsoft H264 Encoder MFT",
                Some(LUID_P4),
                Some(LUID_UHD630),
                &issue92_adapters,
            ),
            Some(LUID_P4)
        );
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "Microsoft H264 Encoder MFT",
                None,
                Some(LUID_UHD630),
                &issue92_adapters,
            ),
            Some(LUID_UHD630)
        );

        // Dual Intel adapters: prefer the display-attached Intel GPU.
        let dual_intel_adapters = vec![
            (
                LUID_UHD630,
                false,
                0x8086,
                "Intel(R) UHD Graphics 630".to_owned(),
            ),
            (
                LUID_INTEL_DISP,
                true,
                0x8086,
                "Intel(R) Arc(TM) A770 Graphics".to_owned(),
            ),
            (LUID_P4, true, 0x10DE, "NVIDIA Tesla P4".to_owned()),
        ];
        assert_eq!(
            win_mft_resolve_effective_adapter_luid(
                "Intel® Quick Sync Video H.264 Encoder MFT",
                Some(LUID_P4),
                Some(LUID_P4),
                &dual_intel_adapters,
            ),
            Some(LUID_INTEL_DISP)
        );
    }

    #[test]
    fn rgba_to_nv12_handles_odd_tail_widths_and_multi_band_frames() {
        for &(w, h) in &[(18u32, 6u32), (26, 8), (34, 10), (1280, 720)] {
            let mut rgba = vec![0u8; (w * h * 4) as usize];
            for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                px[0] = ((i * 73) & 0xff) as u8;
                px[1] = ((i * 151 + 19) & 0xff) as u8;
                px[2] = ((i * 211 + 83) & 0xff) as u8;
                px[3] = 255;
            }
            let mut nv12 = Vec::new();
            rgba_to_nv12(&rgba, w, w, h, &mut nv12).unwrap();
            assert_eq!(nv12.len(), (w * h * 3 / 2) as usize);

            // Verify against direct scalar reference across entire frame
            let ew = w as usize;
            let eh = h as usize;
            let mut ref_nv12 = vec![0u8; ew * eh * 3 / 2];
            let (ref_y, ref_uv) = ref_nv12.split_at_mut(ew * eh);
            for py in (0..eh).step_by(2) {
                let r0 = &rgba[py * ew * 4..(py + 1) * ew * 4];
                let r1 = &rgba[(py + 1) * ew * 4..(py + 2) * ew * 4];
                let (yr0, yr1) = ref_y[py * ew..(py + 2) * ew].split_at_mut(ew);
                let uvr = &mut ref_uv[(py / 2) * ew..(py / 2 + 1) * ew];
                convert_rgba_row_pair_to_nv12_scalar_tail(r0, r1, 0, ew, yr0, yr1, uvr);
            }
            assert_eq!(nv12, ref_nv12, "NV12 mismatch for {w}x{h}");

            #[cfg(target_arch = "x86_64")]
            {
                if std::arch::is_x86_feature_detected!("ssse3") {
                    let mut ssse3_nv12 = vec![0u8; ew * eh * 3 / 2];
                    let (sy, suv) = ssse3_nv12.split_at_mut(ew * eh);
                    unsafe {
                        convert_rgba_band_to_nv12_ssse3(&rgba, ew * 4, ew, ew, 0, sy, suv);
                    }
                    assert_eq!(ssse3_nv12, ref_nv12, "SSSE3 NV12 mismatch for {w}x{h}");
                }
                if std::arch::is_x86_feature_detected!("avx2") {
                    let mut avx2_nv12 = vec![0u8; ew * eh * 3 / 2];
                    let (ay, auv) = avx2_nv12.split_at_mut(ew * eh);
                    unsafe {
                        convert_rgba_band_to_nv12_avx2(&rgba, ew * 4, ew, ew, 0, ay, auv);
                    }
                    assert_eq!(avx2_nv12, ref_nv12, "AVX2 NV12 mismatch for {w}x{h}");
                }
            }
        }
    }

    #[test]
    fn strided_2d_nv12_and_neutral_prefill_eliminate_zero_chroma_green_padding() {
        // Reproduce Issue #8 geometry: 1920x1080 active picture inside a 2048-pitched x 1088-aligned
        // hardware NV12 surface (`cbSize = 3_342_336` bytes > `3_110_400` tightly packed bytes).
        let (w, h) = (1920u32, 1080u32);
        let stride = 2048usize;
        let aligned_cb_size = stride * 1088 * 3 / 2;
        let mut rgba = vec![0u8; (w as usize) * (h as usize) * 4];
        for (i, px) in rgba.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = ((i * 37 + 11) & 0xff) as u8;
            px[1] = ((i * 91 + 53) & 0xff) as u8;
            px[2] = ((i * 173 + 129) & 0xff) as u8;
            px[3] = 255;
        }

        let mut tight_ref = vec![0u8; (w as usize) * (h as usize) * 3 / 2];
        rgba_to_nv12_scaled_into_slice(&rgba, w, h, w, h, &mut tight_ref).unwrap();

        let mut pitched_buf = vec![0u8; aligned_cb_size];
        prefill_nv12_buffer_neutral(&mut pitched_buf, stride * (h as usize));
        // Before frame conversion, zero bytes (`0x00`, neon green `U=0, V=0`) must not exist anywhere.
        assert!(
            !pitched_buf.contains(&0u8),
            "neutral NV12 prefill must never leave 0x00 green chroma bytes"
        );

        let mut scratch = Vec::new();
        let total_2d_rows = (h as usize) + (h as usize) / 2;
        let min_span = (total_2d_rows - 1) * stride + (w as usize);
        // Works even when destination slice ends right at the final active pixel of the last UV row!
        rgba_to_nv12_scaled_strided_into_slice(
            &rgba,
            (w, h),
            (w, h),
            stride,
            &mut pitched_buf[..min_span],
            &mut scratch,
        )
        .unwrap();

        let ref_y = &tight_ref[..(w as usize) * (h as usize)];
        let ref_uv = &tight_ref[(w as usize) * (h as usize)..];
        for y in 0..(h as usize) {
            let row_off = y * stride;
            assert_eq!(
                &pitched_buf[row_off..row_off + (w as usize)],
                &ref_y[y * (w as usize)..(y + 1) * (w as usize)],
                "luma row {y} mismatch under 2048 pitch"
            );
            assert!(
                pitched_buf[row_off + (w as usize)..row_off + stride]
                    .iter()
                    .all(|&b| b == 0x10),
                "luma horizontal pitch padding on row {y} must be 0x10 studio black"
            );
        }
        for uv_y in 0..((h as usize) / 2) {
            let row_off = ((h as usize) + uv_y) * stride;
            assert_eq!(
                &pitched_buf[row_off..row_off + (w as usize)],
                &ref_uv[uv_y * (w as usize)..(uv_y + 1) * (w as usize)],
                "UV row {uv_y} mismatch under 2048 pitch"
            );
            if uv_y + 1 < (h as usize) / 2 {
                assert!(
                    pitched_buf[row_off + (w as usize)..row_off + stride]
                        .iter()
                        .all(|&b| b == 0x80),
                    "UV horizontal pitch padding on row {uv_y} must be 0x80 neutral chroma"
                );
            }
        }
        // Tail padding rows (`1080..1088` alignment tail up to `cbSize`) stay neutral `0x80`, never `0x00`!
        assert!(
            pitched_buf[total_2d_rows * stride..]
                .iter()
                .all(|&b| b == 0x80),
            "tail bytes beyond active UV rows must remain 0x80 neutral chroma"
        );
    }

    #[test]
    fn h264_multi_slice_continuation_detection_and_coalescing_preserve_full_access_unit() {
        let mut sps_cache = Vec::new();
        let mut pps_cache = Vec::new();

        // Slice 0: SPS (NAL 7) + PPS (NAL 8) + IDR Slice 0 (`0x65`, `first_mb_in_slice = 0` -> MSB `1` = `0x88`)
        let idr_slice0 = [
            0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0, 0, 0, 1, 0x68, 0xee, 0x3c, 0x80, 0, 0, 0, 1,
            0x65, 0x88, 0x84, 0x21,
        ];
        // Continuation IDR Slice 1 (`0x65`, `first_mb_in_slice > 0` -> leading `0` bits in ue(v) = `0x04`)
        let idr_slice1 = [0, 0, 0, 1, 0x65, 0x04, 0x11, 0x22, 0x33];

        assert!(
            !h264_annex_b_is_continuation_slice(&idr_slice0),
            "first slice with SPS/PPS and first_mb_in_slice==0 must not be treated as continuation"
        );
        assert!(
            h264_annex_b_is_continuation_slice(&idr_slice1),
            "second IDR slice with first_mb_in_slice>0 must be detected as continuation"
        );

        let (mut au, is_kf) =
            normalize_mf_h264_annex_b_with_clean_point(&idr_slice0, &mut sps_cache, &mut pps_cache, true)
                .unwrap();
        assert!(is_kf);
        assert!(append_h264_continuation_slices_annex_b(&mut au, &idr_slice1));

        let spans = parse_annex_b_nal_spans(&au);
        let nal_types: Vec<u8> = spans.iter().map(|&(_, _, nt)| nt).collect();
        // Exactly one SPS, one PPS, followed by BOTH IDR slices in order!
        assert_eq!(nal_types, vec![7, 8, 5, 5]);

        // P-frame Slice 0 (`first_mb_in_slice == 0` -> `0x9a`) vs P-frame Slice 1 (`first_mb_in_slice > 0` -> `0x02`)
        let p_slice0 = [0, 0, 0, 1, 0x41, 0x9a, 0x55];
        let p_slice1 = [0, 0, 1, 0x41, 0x02, 0x66, 0x77];
        assert!(!h264_annex_b_is_continuation_slice(&p_slice0));
        assert!(h264_annex_b_is_continuation_slice(&p_slice1));

        // Mid-NAL continuation without start codes (`MFT_OUTPUT_STATUS_INCOMPLETE` split inside a slice)
        // must append raw bytes directly rather than dropping them.
        let mut mid_nal_au = p_slice0.to_vec();
        assert!(append_h264_continuation_slices_annex_b(&mut mid_nal_au, &[0xaa, 0xbb, 0xcc]));
        assert_eq!(mid_nal_au, vec![0, 0, 0, 1, 0x41, 0x9a, 0x55, 0xaa, 0xbb, 0xcc]);
    }

    #[test]
    fn win_mft_frame_plan_clamps_gpu_less_2k_without_reinit_storm() {
        // GPU-less SW MFT running at clamped 1920x1080 on a 2560x1440 monitor (`prefer_hw_now=true`,
        // `hw_cooldown_fallback=false`) must clamp consistently and never trigger re-init on frame 1 or 300.
        for fidx in [0i64, 1, 299, 300, 600] {
            let (ew, eh, retry, reinit) = plan_win_mft_frame_encode(
                1920,
                1080,
                true,
                false,
                false,
                false,
                false,
                true,
                fidx,
                2560,
                1440,
            );
            assert_eq!((ew, eh), (1920, 1080));
            assert!(!retry);
            assert!(!reinit, "unexpected reinit on GPU-less SW MFT frame {fidx}");
        }

        // Genuine post-cooldown retry triggers cleanly at frame 300 with unclamped source dims.
        let (rw, rh, retry, reinit) = plan_win_mft_frame_encode(
            1920, 1080, true, false, false, false, true, true, 300, 2560, 1440,
        );
        assert_eq!((rw, rh), (2560, 1440));
        assert!(retry);
        assert!(reinit);
    }

    #[test]
    fn linux_annex_b_splits_aud_and_frame_boundaries_and_detects_keyframes() {
        // 1) H.264 stream with AUD (NAL 9) + SPS (NAL 7) + PPS (NAL 8) + IDR (NAL 5),
        //    followed by a 3-byte start-code AUD + P-frame (NAL 1), and a multi-slice IDR without AUD.
        let mut h264_stream = Vec::new();
        h264_stream.extend_from_slice(&[0, 0, 0, 1, 0x09, 0xf0]); // AUD
        h264_stream.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1e]); // SPS
        h264_stream.extend_from_slice(&[0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80]); // PPS
        h264_stream.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21]); // IDR (first_mb=0)
        h264_stream.extend_from_slice(&[0, 0, 1, 0x09, 0x30]); // 3-byte AUD
        h264_stream.extend_from_slice(&[0, 0, 1, 0x41, 0x9a, 0x55]); // P-slice (first_mb=0)

        let aus = parse_annex_b_aus(&h264_stream, false);
        assert_eq!(aus.len(), 2);
        assert!(aus[0].1, "first H.264 AU with SPS+IDR must be a keyframe");
        assert!(!aus[1].1, "second H.264 AU with P-slice must not be a keyframe");
        assert!(annex_b_au_has_keyframe(&aus[0].0, false));
        assert!(!annex_b_au_has_keyframe(&aus[1].0, false));

        // Frame-boundary split without AUDs, coalescing multi-slice IDR (`first_mb > 0` -> 0x02)
        let mut no_aud_stream = Vec::new();
        no_aud_stream.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1e]); // SPS
        no_aud_stream.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x11]); // IDR slice 0
        no_aud_stream.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x02, 0x22]); // IDR slice 1 (continuation)
        no_aud_stream.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x9a, 0x33]); // P frame 1
        no_aud_stream.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x9a, 0x44]); // P frame 2
        let no_aud_aus = parse_annex_b_aus(&no_aud_stream, false);
        assert_eq!(no_aud_aus.len(), 3);
        assert!(no_aud_aus[0].1);
        assert!(!no_aud_aus[1].1);
        assert!(!no_aud_aus[2].1);

        // 2) HEVC stream with AUD (NAL 35 = 0x46), IDR_W_RADL (NAL 19 = 0x26), IDR_N_LP (NAL 20 = 0x28),
        //    and TRAIL_R P-frame (NAL 1 = 0x02).
        let mut hevc_stream = Vec::new();
        hevc_stream.extend_from_slice(&[0, 0, 0, 1, 0x46, 0x01, 0x10]); // HEVC AUD (35)
        hevc_stream.extend_from_slice(&[0, 0, 0, 1, 0x26, 0x01, 0xaf, 0x00]); // IDR_W_RADL (19)
        hevc_stream.extend_from_slice(&[0, 0, 0, 1, 0x46, 0x01, 0x10]); // HEVC AUD (35)
        hevc_stream.extend_from_slice(&[0, 0, 0, 1, 0x02, 0x01, 0xd0, 0x11]); // TRAIL_R (1)
        hevc_stream.extend_from_slice(&[0, 0, 1, 0x46, 0x01, 0x10]); // HEVC AUD (35)
        hevc_stream.extend_from_slice(&[0, 0, 1, 0x28, 0x01, 0xaf, 0x22]); // IDR_N_LP (20)

        let hevc_aus = parse_annex_b_aus(&hevc_stream, true);
        assert_eq!(hevc_aus.len(), 3);
        assert!(hevc_aus[0].1, "HEVC NAL 19 must be detected as keyframe");
        assert!(!hevc_aus[1].1, "HEVC NAL 1 must not be a keyframe");
        assert!(hevc_aus[2].1, "HEVC NAL 20 must be detected as keyframe");

        // 3) Streaming buffer must retain parameter-set-only prefix until VCL arrives
        let mut partial_buf = vec![0, 0, 0, 1, 0x09, 0xf0, 0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1e];
        assert!(drain_annex_b_aus_from_buf(&mut partial_buf, false, true, false).is_empty());
        assert!(!partial_buf.is_empty());
        partial_buf.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x88, 0x84]);
        let completed = drain_annex_b_aus_from_buf(&mut partial_buf, false, true, false);
        assert_eq!(completed.len(), 1);
        assert!(completed[0].1);
        assert!(partial_buf.is_empty());
    }

    #[test]
    fn linux_ffmpeg_cli_args_enforce_low_latency_and_aud() {
        let nvenc_modern = build_linux_ffmpeg_args(
            LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::ModernUll),
            1920,
            1080,
            60,
            8_000_000,
        );
        for req in [
            "h264_nvenc",
            "-preset",
            "p4",
            "-tune",
            "ull",
            "-rc",
            "cbr",
            "-multipass",
            "qres",
            "-spatial-aq",
            "1",
            "-aq-strength",
            "8",
            "-refs",
            "2",
            "-zerolatency",
            "1",
            "-bf",
            "0",
            "-forced-idr",
            "1",
            "-aud",
            "1",
            "h264",
        ] {
            assert!(
                nvenc_modern.iter().any(|a| a == req),
                "missing {req} in {nvenc_modern:?}"
            );
        }
        assert!(
            !nvenc_modern.iter().any(|a| a == "-fflags" || a == "nobuffer"),
            "rawvideo stdin args must not include -fflags nobuffer: {nvenc_modern:?}"
        );

        let nvenc_legacy = build_linux_ffmpeg_args(
            LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::LegacyLlhp),
            1920,
            1080,
            60,
            8_000_000,
        );
        assert!(nvenc_legacy.windows(2).any(|w| w == ["-preset", "llhp"]));
        assert!(!nvenc_legacy.iter().any(|a| a == "-tune" || a == "ull"));

        let nvenc_minimal = build_linux_ffmpeg_args(
            LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::Minimal),
            1920,
            1080,
            60,
            8_000_000,
        );
        assert!(nvenc_minimal.windows(2).any(|w| w == ["-preset", "fast"]));
        assert!(nvenc_minimal.windows(2).any(|w| w == ["-bf", "0"]));
        assert!(!nvenc_minimal.iter().any(|a| {
            matches!(
                a.as_str(),
                "-tune" | "-rc" | "-zerolatency" | "-forced-idr" | "-aud"
            )
        }));

        let hevc_nvenc = build_linux_ffmpeg_args(
            LinuxFfmpegCodec::HevcNvenc(LinuxNvencProfile::ModernUll),
            2560,
            1440,
            120,
            12_000_000,
        );
        assert!(hevc_nvenc.iter().any(|a| a == "hevc_nvenc"));
        assert!(hevc_nvenc.iter().any(|a| a == "hevc"));
        assert!(hevc_nvenc.windows(2).any(|w| w == ["-preset", "p3"]));
        assert!(hevc_nvenc.windows(2).any(|w| w == ["-tune", "ull"]));
        assert!(hevc_nvenc.windows(2).any(|w| w == ["-multipass", "qres"]));
        assert!(hevc_nvenc.windows(2).any(|w| w == ["-spatial-aq", "1"]));
        assert!(hevc_nvenc.windows(2).any(|w| w == ["-refs", "2"]));

        let hevc_nvenc_legacy = build_linux_ffmpeg_args(
            LinuxFfmpegCodec::HevcNvenc(LinuxNvencProfile::LegacyLlhp),
            1920,
            1080,
            60,
            8_000_000,
        );
        assert!(hevc_nvenc_legacy.windows(2).any(|w| w == ["-preset", "llhp"]));

        let hevc_nvenc_min = build_linux_ffmpeg_args(
            LinuxFfmpegCodec::HevcNvenc(LinuxNvencProfile::Minimal),
            1920,
            1080,
            60,
            8_000_000,
        );
        assert!(hevc_nvenc_min.windows(2).any(|w| w == ["-preset", "fast"]));
        assert!(!hevc_nvenc_min.iter().any(|a| a == "-tune" || a == "-aud"));

        let vaapi = build_linux_ffmpeg_args(LinuxFfmpegCodec::H264Vaapi, 1920, 1080, 60, 6_000_000);
        assert!(vaapi.iter().any(|a| a.starts_with("/dev/dri/renderD")));
        let vaapi_explicit = build_linux_ffmpeg_args_with_node(
            LinuxFfmpegCodec::H264Vaapi,
            1920,
            1080,
            60,
            6_000_000,
            Some("/dev/dri/renderD130"),
        );
        assert!(
            vaapi_explicit
                .windows(2)
                .any(|w| w == ["-vaapi_device", "/dev/dri/renderD130"])
        );
        assert!(vaapi.iter().any(|a| a == "format=nv12,hwupload"));
        assert!(vaapi.iter().any(|a| a == "h264_vaapi"));
        assert!(!vaapi.iter().any(|a| a == "-fflags" || a == "nobuffer"));
        assert_eq!(
            select_linux_vaapi_render_node_with(|p| p == "/dev/dri/renderD129").as_deref(),
            Some("/dev/dri/renderD129")
        );
        assert_eq!(select_linux_vaapi_render_node_with(|_| false), None);
        assert_eq!(
            list_ranked_linux_vaapi_render_nodes_with(
                |p| matches!(
                    p,
                    "/dev/dri/renderD128" | "/dev/dri/renderD129" | "/dev/dri/renderD130"
                ),
                |idx| match idx {
                    128 => Some("DRIVER=nvidia-drm\nPCI_CLASS=30000\n".to_owned()),
                    129 => Some("DRIVER=vgem\n".to_owned()),
                    130 => Some("DRIVER=amdgpu\nPCI_CLASS=30000\n".to_owned()),
                    _ => None,
                },
            ),
            vec!["/dev/dri/renderD130".to_owned()]
        );
        assert_eq!(
            list_ranked_linux_vaapi_render_nodes_with(
                |p| matches!(p, "/dev/dri/renderD128" | "/dev/dri/renderD129"),
                |idx| match idx {
                    128 => Some("DRIVER=nouveau\n".to_owned()),
                    129 => Some("DRIVER=i915\n".to_owned()),
                    _ => None,
                },
            ),
            vec![
                "/dev/dri/renderD129".to_owned(),
                "/dev/dri/renderD128".to_owned(),
            ]
        );

        let hevc_vaapi =
            build_linux_ffmpeg_args(LinuxFfmpegCodec::HevcVaapi, 1920, 1080, 60, 6_000_000);
        assert!(hevc_vaapi.iter().any(|a| a == "hevc_vaapi"));
        assert!(hevc_vaapi.iter().any(|a| a == "hevc"));

        let qsv = build_linux_ffmpeg_args(LinuxFfmpegCodec::H264Qsv, 1280, 720, 60, 4_000_000);
        assert!(qsv.iter().any(|a| a == "h264_qsv"));
        assert!(qsv.windows(2).any(|w| w == ["-look_ahead", "0"]));
        assert!(!qsv.iter().any(|a| a == "-fflags" || a == "nobuffer"));

        let hevc_qsv =
            build_linux_ffmpeg_args(LinuxFfmpegCodec::HevcQsv, 1280, 720, 60, 4_000_000);
        assert!(hevc_qsv.iter().any(|a| a == "hevc_qsv"));
        assert!(hevc_qsv.iter().any(|a| a == "hevc"));
        assert!(
            !hevc_qsv.iter().any(|a| a == "-look_ahead"),
            "hevc_qsv must NOT receive -look_ahead: {hevc_qsv:?}"
        );

        let x264 = build_linux_ffmpeg_args(LinuxFfmpegCodec::Libx264, 1280, 720, 30, 3_000_000);
        assert!(x264.iter().any(|a| a == "libx264"));
        assert!(x264.iter().any(|a| a == "zerolatency"));
        #[cfg(target_arch = "aarch64")]
        {
            assert!(x264.iter().any(|a| a == "superfast"));
            assert!(
                x264.iter()
                    .any(|a| a.contains("aud=1") && !a.contains("aq-mode=2") && a.contains("ref=1"))
            );
            let x264_1080 =
                build_linux_ffmpeg_args(LinuxFfmpegCodec::Libx264, 1920, 1080, 30, 4_000_000);
            assert!(x264_1080.iter().any(|a| a == "ultrafast"));
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            assert!(x264.iter().any(|a| a == "veryfast"));
            assert!(
                x264.iter()
                    .any(|a| a.contains("aud=1") && a.contains("aq-mode=2") && a.contains("ref=2"))
            );
        }
        assert!(!x264.iter().any(|a| a == "-fflags" || a == "nobuffer"));

        // Abundant-network mode relaxes NVENC to P1/single-pass/1-ref and libx264 to ultrafast/1-ref.
        let nvenc_fast = build_linux_ffmpeg_args_with_node_and_effort(
            LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::ModernUll),
            2560,
            1440,
            60,
            30_000_000,
            None,
            false,
        );
        let p_idx = nvenc_fast.iter().position(|a| a == "-preset").unwrap();
        assert_eq!(nvenc_fast[p_idx + 1], "p1");
        let mp_idx = nvenc_fast.iter().position(|a| a == "-multipass").unwrap();
        assert_eq!(nvenc_fast[mp_idx + 1], "disabled");
        let ref_idx = nvenc_fast.iter().position(|a| a == "-refs").unwrap();
        assert_eq!(nvenc_fast[ref_idx + 1], "1");
        assert!(!nvenc_fast.iter().any(|a| a == "-spatial-aq"));

        let x264_fast = build_linux_ffmpeg_args_with_node_and_effort(
            LinuxFfmpegCodec::Libx264,
            1920,
            1080,
            60,
            30_000_000,
            None,
            false,
        );
        assert!(x264_fast.iter().any(|a| a == "ultrafast"));
        assert!(x264_fast.iter().any(|a| a.contains("aud=1") && a.contains("ref=1") && !a.contains("aq-mode=2")));

        let x264_4k_hi = build_linux_ffmpeg_args_with_node_and_effort(
            LinuxFfmpegCodec::Libx264,
            3840,
            2160,
            60,
            20_000_000,
            None,
            true,
        );
        #[cfg(target_arch = "aarch64")]
        {
            assert!(x264_4k_hi.iter().any(|a| a == "ultrafast"));
            assert!(
                x264_4k_hi
                    .iter()
                    .any(|a| !a.contains("aq-mode=2") && a.contains("ref=1"))
            );
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            assert!(x264_4k_hi.iter().any(|a| a == "superfast"));
            assert!(
                x264_4k_hi
                    .iter()
                    .any(|a| a.contains("aq-mode=2") && a.contains("ref=2"))
            );
        }
    }

    #[test]
    fn linux_ffmpeg_env_sanitization_and_binary_resolution() {
        assert_eq!(
            sanitize_linux_ffmpeg_ld_library_path(
                Some("/tmp/.mount_KuKuAbCd/usr/lib:/usr/lib/x86_64-linux-gnu:/opt/app/lib/:/opt/other/lib"),
                Some("/opt/app")
            ),
            Some("/usr/lib/x86_64-linux-gnu:/opt/other/lib".to_owned())
        );
        assert_eq!(
            sanitize_linux_ffmpeg_ld_library_path(
                Some("/tmp/.mount_KuKu123/usr/lib:/tmp/.mount_KuKu123/lib:/usr/local/cuda/lib64"),
                Some("/tmp/.mount_KuKu123")
            ),
            Some("/usr/local/cuda/lib64".to_owned())
        );
        assert_eq!(
            sanitize_linux_ffmpeg_ld_library_path(
                Some("/tmp/.mount_KuKu123/usr/lib"),
                Some("/tmp/.mount_KuKu123")
            ),
            None
        );
        assert_eq!(sanitize_linux_ffmpeg_ld_library_path(None, None), None);

        assert_eq!(
            resolve_linux_ffmpeg_binary_with(
                Some(std::ffi::OsStr::new("/custom/bin:/usr/bin")),
                |p| p == std::path::Path::new("/custom/bin/ffmpeg")
            ),
            std::path::PathBuf::from("/custom/bin/ffmpeg")
        );
        assert_eq!(
            resolve_linux_ffmpeg_binary_with(None, |p| {
                p == std::path::Path::new("/usr/bin/ffmpeg")
            }),
            std::path::PathBuf::from("/usr/bin/ffmpeg")
        );
        assert_eq!(
            resolve_linux_ffmpeg_binary_with(None, |p| {
                p == std::path::Path::new("/usr/local/bin/ffmpeg")
            }),
            std::path::PathBuf::from("/usr/local/bin/ffmpeg")
        );
        assert_eq!(
            resolve_linux_ffmpeg_binary_with(None, |_| false),
            std::path::PathBuf::from("ffmpeg")
        );

        let long_err = format!("{}tail-marker-512", "x".repeat(700));
        let bounded = read_stderr_tail_bounded(std::io::Cursor::new(long_err.as_bytes()), 512);
        assert!(bounded.len() <= 512);
        assert!(bounded.ends_with("tail-marker-512"));
    }

    #[test]
    fn dual_nv12_roundtrip_preserves_1px_colored_strokes_losslessly() {
        let (w, h) = (32u32, 32u32);
        let red = [255u8, 60, 60, 255];
        let dark_green = [18u8, 36, 28, 255];
        let mut rgba = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let is_red = ((x + y) & 1) == 0 || x == 7 || y == 13;
                rgba.extend_from_slice(if is_red { &red } else { &dark_green });
            }
        }

        let mut main_nv12 = Vec::new();
        let mut aux_nv12 = Vec::new();
        let (ew, eh) = rgba_to_dual_nv12(&rgba, w, h, 0, &mut main_nv12, &mut aux_nv12).unwrap();
        assert_eq!((ew, eh), (w, h));
        assert_eq!(main_nv12.len(), (w * h * 3 / 2) as usize);
        assert_eq!(aux_nv12.len(), (w * h * 3 / 2) as usize);

        let mut direct_main = vec![0u8; main_nv12.len()];
        let mut direct_aux = vec![0u8; aux_nv12.len()];
        rgba_to_dual_nv12_into_slices(&rgba, w, h, ew, eh, &mut direct_main, &mut direct_aux)
            .unwrap();
        assert_eq!(direct_main, main_nv12);
        assert_eq!(direct_aux, aux_nv12);

        let main_view = Yuv420PlaneView::from_nv12(&main_nv12, ew, eh).unwrap();
        let aux_view = Yuv420PlaneView::from_nv12(&aux_nv12, ew, eh).unwrap();
        let mut out_rgba = vec![0u8; (ew * eh * 4) as usize];
        reconstruct_yuv444_from_dual_nv12(ew, eh, main_view, aux_view, &mut out_rgba).unwrap();

        for (idx, (src_px, dst_px)) in rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(out_rgba.as_chunks::<4>().0.iter())
            .enumerate()
        {
            for c in 0..3 {
                let diff = (i32::from(src_px[c]) - i32::from(dst_px[c])).abs();
                assert!(
                    diff <= 2,
                    "pixel {idx} channel {c} mismatch: src={src_px:?} dst={dst_px:?}"
                );
            }
            assert_eq!(dst_px[3], 255);
        }
    }

    #[test]
    fn parse_dual_yuv444_packet_accepts_valid_and_rejects_malformed() {
        let mut valid = Vec::new();
        let main_bytes = [0x00, 0x00, 0x00, 0x01, 0x65, 0x88];
        let aux_bytes = [0x00, 0x00, 0x00, 0x01, 0x65, 0x99, 0xAA];
        valid.extend_from_slice(&(main_bytes.len() as u32).to_le_bytes());
        valid.extend_from_slice(&main_bytes);
        valid.extend_from_slice(&aux_bytes);

        let (m, a) = parse_dual_yuv444_packet(&valid).expect("valid dual packet must parse");
        assert_eq!(m, &main_bytes);
        assert_eq!(a, &aux_bytes);

        assert!(parse_dual_yuv444_packet(&[]).is_none());
        assert!(parse_dual_yuv444_packet(&[1, 0, 0]).is_none());
        assert!(parse_dual_yuv444_packet(&[0, 0, 0, 0, 1, 2]).is_none());
        assert!(parse_dual_yuv444_packet(&[10, 0, 0, 0, 1, 2]).is_none());
        let mut empty_aux = Vec::new();
        empty_aux.extend_from_slice(&3u32.to_le_bytes());
        empty_aux.extend_from_slice(&[1, 2, 3]);
        assert!(parse_dual_yuv444_packet(&empty_aux).is_none());
    }

    #[test]
    fn linux_ffmpeg_child_restart_wait_budget_and_demotion_chain() {
        // 1. Re-latched force_keyframe or bitrate change MUST NOT restart/kill child before emitting Frame #1
        assert_eq!(
            decide_linux_child_action(1920, 1080, 1920, 1080, true, true, 0, true, true, false),
            LinuxChildAction::Keep
        );
        // Once child emitted >= 1 AU, force_keyframe restarts ONLY when cooldown permits;
        // cooldown suppresses force_keyframe while still allowing bitrate/resize recovery.
        assert_eq!(
            decide_linux_child_action(1920, 1080, 1920, 1080, true, true, 1, false, true, false),
            LinuxChildAction::Restart { clear_queue: true }
        );
        assert_eq!(
            decide_linux_child_action(1920, 1080, 1920, 1080, true, false, 1, false, true, false),
            LinuxChildAction::Keep
        );
        assert_eq!(
            decide_linux_child_action(1920, 1080, 1920, 1080, true, false, 1, true, true, false),
            LinuxChildAction::Restart { clear_queue: true }
        );
        assert_eq!(
            decide_linux_child_action(1920, 1080, 1920, 1080, false, false, 1, true, true, false),
            LinuxChildAction::Restart { clear_queue: false }
        );
        // Child EOF before emitting any frame fails fast instead of looping
        assert_eq!(
            decide_linux_child_action(1920, 1080, 1920, 1080, false, false, 0, false, true, true),
            LinuxChildAction::FailEofBeforeOutput
        );
        // Resolution change restarts even when emitted_from_child == 0 and cooldown is active
        assert_eq!(
            decide_linux_child_action(1280, 720, 1920, 1080, false, false, 0, false, true, false),
            LinuxChildAction::Restart { clear_queue: true }
        );

        // 2. Frame #1 wait budget is 400ms (allowing CUDA/NVENC init), subsequent IDR is 120ms, P-frame is 15ms
        assert_eq!(
            linux_submit_wait_budget(0, 1, true),
            std::time::Duration::from_millis(400)
        );
        assert_eq!(
            linux_submit_wait_budget(1, 2, true),
            std::time::Duration::from_millis(120)
        );
        assert_eq!(
            linux_submit_wait_budget(1, 2, false),
            std::time::Duration::from_millis(15)
        );

        // 3. Persistent zero-output fails at >= 3.5s or >= 24 consecutive empty polls
        assert!(
            linux_no_output_failure_reason(std::time::Duration::from_millis(3499), 23).is_none()
        );
        assert!(
            linux_no_output_failure_reason(std::time::Duration::from_millis(3500), 1).is_some()
        );
        assert!(
            linux_no_output_failure_reason(std::time::Duration::from_millis(500), 24).is_some()
        );

        // 4. Runtime demotion cooldown skips failed hardware codecs in fallback order, preserves Libx264, and expires after 300s
        let mut demotions = Vec::new();
        let t0 = std::time::Instant::now();
        assert!(record_linux_codec_demotion(
            &mut demotions,
            LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::ModernUll),
            t0
        ));
        assert!(!record_linux_codec_demotion(
            &mut demotions,
            LinuxFfmpegCodec::Libx264,
            t0
        ));
        let next_h264 = LINUX_H264_CODEC_ORDER
            .iter()
            .copied()
            .find(|&c| !is_linux_codec_demoted_at(&mut demotions, c, t0 + std::time::Duration::from_secs(10)));
        assert_eq!(
            next_h264,
            Some(LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::LegacyLlhp))
        );
        // After 5-minute cooldown, ModernUll becomes eligible again
        assert!(!is_linux_codec_demoted_at(
            &mut demotions,
            LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::ModernUll),
            t0 + LINUX_CODEC_DEMOTION_COOLDOWN
        ));
        assert_eq!(
            LINUX_HEVC_CODEC_ORDER[0],
            LinuxFfmpegCodec::HevcNvenc(LinuxNvencProfile::ModernUll)
        );
    }

    #[test]
    fn linux_bitrate_hysteresis_and_gop_and_dual_split_behave_cleanly() {
        // Asymmetric bitrate hysteresis: drops <45% and rises <60% do NOT trigger ffmpeg respawn
        assert!(!linux_bitrate_changed_significantly(21_775_000, 15_000_000));
        assert!(!linux_bitrate_changed_significantly(20_000_000, 24_000_000));
        assert!(!linux_bitrate_changed_significantly(20_000_000, 11_000_001));
        assert!(!linux_bitrate_changed_significantly(20_000_000, 31_999_999));

        // Drops >=45% and rises >=60% DO trigger reinit
        assert!(linux_bitrate_changed_significantly(20_000_000, 11_000_000));
        assert!(linux_bitrate_changed_significantly(20_000_000, 32_000_000));

        // GOP uses 60s closed interval (`fps * 60` clamped within `300..=3600`) with instant on-demand PLI
        let args_60 = build_linux_ffmpeg_args_with_node(
            LinuxFfmpegCodec::Libx264,
            1920,
            1080,
            60,
            8_000_000,
            None,
        );
        assert!(args_60.windows(2).any(|w| w == ["-g", "3600"]));

        let args_10 = build_linux_ffmpeg_args_with_node(
            LinuxFfmpegCodec::Libx264,
            1920,
            1080,
            10,
            2_000_000,
            None,
        );
        assert!(args_10.windows(2).any(|w| w == ["-g", "600"]));

        let args_144 = build_linux_ffmpeg_args_with_node(
            LinuxFfmpegCodec::Libx264,
            1920,
            1080,
            144,
            12_000_000,
            None,
        );
        assert!(args_144.windows(2).any(|w| w == ["-g", "3600"]));

        // Dual YUV444 bitrate split stays 65%/35% with >= 100 kbps floor on both substreams
        assert_eq!(split_dual_yuv444_bitrate(20_000_000), (13_000_000, 7_000_000));
        assert_eq!(split_dual_yuv444_bitrate(200_000), (130_000, 100_000));
    }

    #[test]
    fn mf_hevc_and_av1_sequence_header_prepends_on_clean_point() {
        let vps = [0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0c];
        let sps = [0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01];
        let idr = [0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xaf];
        let mut full = Vec::new();
        full.extend_from_slice(&vps);
        full.extend_from_slice(&sps);
        full.extend_from_slice(&idr);

        let mut cached_hevc = Vec::new();
        let (out_full, kf0) =
            normalize_mf_hevc_annex_b_with_clean_point(&full, &mut cached_hevc, true).unwrap();
        assert!(kf0);
        assert_eq!(out_full, full);
        assert!(!cached_hevc.is_empty());

        let (out_idr, kf1) =
            normalize_mf_hevc_annex_b_with_clean_point(&idr, &mut cached_hevc, true).unwrap();
        assert!(kf1);
        assert!(out_idr.starts_with(&cached_hevc));
        assert!(out_idr.ends_with(&idr));

        // AV1 sequence header OBU extraction & prepend on clean point when absent
        let mut cached_av1 = Vec::new();
        let av1_seq_and_frame = [0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x02, 0x11, 0x22];
        let (out_av1_0, av1_kf_0) =
            normalize_mf_av1_with_clean_point(&av1_seq_and_frame, &mut cached_av1, true).unwrap();
        assert!(av1_kf_0);
        assert_eq!(out_av1_0, av1_seq_and_frame);
        assert_eq!(cached_av1, vec![0x0a, 0x02, 0xaa, 0xbb]);

        let av1_frame_only = [0x32, 0x02, 0x11, 0x22];
        let (out_av1, av1_kf) =
            normalize_mf_av1_with_clean_point(&av1_frame_only, &mut cached_av1, true).unwrap();
        assert!(av1_kf);
        assert!(out_av1.starts_with(&cached_av1));
        assert!(out_av1.ends_with(&av1_frame_only));

        assert!(!av1_has_seq_header_obu(&av1_frame_only));
        assert!(av1_has_seq_header_obu(&out_av1));
        assert!(vp9_frame_is_keyframe(&[0x80, 0x49, 0x83, 0x42]));
        assert!(!vp9_frame_is_keyframe(&[0x84, 0x00, 0x01]));
    }

    #[test]
    fn microsoft_sw_encoder_name_filter_rejects_cpu_mfts_and_keeps_gpu_mfts() {
        for sw in [
            "Microsoft H264 Video Encoder MFT",
            "Microsoft H265 Video Encoder MFT",
            "Microsoft HEVC Video Encoder MFT",
            "VP9VideoExtensionEncoder",
            "AV1VideoExtensionEncoder",
            "H265VideoExtensionEncoder",
            "WMVideo9 Encoder DMO",
        ] {
            assert!(
                is_known_microsoft_sw_encoder_name(sw),
                "expected SW MFT filter to reject {sw:?}"
            );
        }
        for hw in [
            "NVIDIA AV1 Encoder MFT",
            "NVIDIA H.264 Encoder MFT",
            "Intel® Hardware H265 Encoder MFT",
            "AMDh265Encoder",
        ] {
            assert!(
                !is_known_microsoft_sw_encoder_name(hw),
                "expected SW MFT filter to allow HW MFT {hw:?}"
            );
        }
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    fn find_nal_types(annex_b: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 4 < annex_b.len() {
            if annex_b[i..i + 4] == [0, 0, 0, 1] {
                out.push(annex_b[i + 4] & 0x1f);
                i += 4;
            } else {
                i += 1;
            }
        }
        out
    }

    #[test]
    fn videotoolbox_encodes_annex_b_idr_and_p_frames_with_sps_pps() {
        let (w, h) = (640u32, 360u32);
        let mut enc = VideoToolboxH264Encoder::new(w, h, 60, 1_500_000)
            .expect("Apple Silicon macOS VideoToolbox session should initialize");

        let mut frame = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                frame[idx] = ((x * 255) / w) as u8;
                frame[idx + 1] = ((y * 255) / h) as u8;
                frame[idx + 2] = 64;
                frame[idx + 3] = 255;
            }
        }

        let (idr_bytes, is_key, ew, eh) = enc.encode_rgba(&frame, w, h, true).unwrap();
        assert_eq!((ew, eh), (w, h));
        assert!(is_key, "first frame must be an IDR keyframe");
        let idr_nals = find_nal_types(&idr_bytes);
        assert!(idr_nals.contains(&7), "IDR must include SPS (NAL 7), got {idr_nals:?}");
        assert!(idr_nals.contains(&8), "IDR must include PPS (NAL 8), got {idr_nals:?}");
        assert!(idr_nals.contains(&5), "IDR must include IDR slice (NAL 5), got {idr_nals:?}");

        // Small UI change should encode to a compact P-frame (NAL 1)
        for x in 100..160 {
            let idx = ((100 * w + x) * 4) as usize;
            frame[idx] = 255;
            frame[idx + 1] = 255;
            frame[idx + 2] = 0;
        }
        let (p_bytes, p_key, _, _) = enc.encode_rgba(&frame, w, h, false).unwrap();
        assert!(!p_key, "second frame should be a P-frame");
        let p_nals = find_nal_types(&p_bytes);
        assert!(p_nals.contains(&1), "P-frame must contain non-IDR slice (NAL 1), got {p_nals:?}");
        assert!(
            p_bytes.len() < (w * h * 4) as usize / 20,
            "H.264 P-frame ({} B) should be >20x smaller than raw RGBA",
            p_bytes.len()
        );

        // Dynamic bitrate/QP adjustment + explicit keyframe request must succeed up to 100 Mbps
        enc.set_quality_bounds(10, 22);
        enc.set_bitrate(120_000_000);
        assert_eq!(enc.bitrate_bps(), 100_000_000);
        enc.set_bitrate(700_000);
        let (idr2, is_key2, _, _) = enc.encode_rgba(&frame, w, h, true).unwrap();
        assert!(is_key2);
        assert!(find_nal_types(&idr2).contains(&5));

        // Odd dimensions (`641x361`) and malformed tiny/short buffers never panic
        let odd_frame = vec![128u8; 641 * 361 * 4];
        let (_, _, ow, oh) = enc.encode_rgba(&odd_frame, 641, 361, true).unwrap();
        assert_eq!((ow, oh), (640, 360));
        assert!(enc.encode_rgba(&[0u8; 4], 1, 1, true).is_err());
        assert!(enc.encode_rgba(&[0u8; 64], 8, 8, true).is_err());
    }

    #[test]
    fn dual_yuv444_encoder_produces_valid_annex_b_substreams_and_sync_keyframes() {
        let (w, h) = (320u32, 180u32);
        let mut enc = DualYuv444H264Encoder::new(w, h, 60, 2_400_000)
            .expect("DualYuv444H264Encoder should initialize on macOS");

        let mut frame = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                if (x + y) % 2 == 0 {
                    frame.extend_from_slice(&[255, 60, 60, 255]);
                } else {
                    frame.extend_from_slice(&[18, 36, 28, 255]);
                }
            }
        }

        let (pkt0, key0, ew0, eh0) = enc.encode_rgba_scaled(&frame, w, h, 0, true).unwrap();
        assert_eq!((ew0, eh0), (w, h));
        assert!(key0, "first dual YUV 4:4:4 frame must be a synchronized IDR keyframe");
        let (main0, aux0) = parse_dual_yuv444_packet(&pkt0).expect("valid dual packet");
        let main0_nals = find_nal_types(main0);
        let aux0_nals = find_nal_types(aux0);
        assert!(main0_nals.contains(&7) && main0_nals.contains(&5), "main IDR nals={main0_nals:?}");
        assert!(aux0_nals.contains(&7) && aux0_nals.contains(&5), "aux IDR nals={aux0_nals:?}");

        for x in 40..90 {
            let idx = ((60 * w + x) * 4) as usize;
            frame[idx] = 40;
            frame[idx + 1] = 220;
            frame[idx + 2] = 255;
        }
        let (pkt1, key1, _, _) = enc.encode_rgba_scaled(&frame, w, h, 0, false).unwrap();
        assert!(!key1, "second dual frame should be a P-frame");
        let (main1, aux1) = parse_dual_yuv444_packet(&pkt1).expect("valid dual P-frame");
        assert!(find_nal_types(main1).contains(&1));
        assert!(find_nal_types(aux1).contains(&1));
    }
}

#[cfg(test)]
mod win_async_mft_policy_tests {
    use super::*;

    #[test]
    fn win_async_mft_cooldown_escalates_and_requires_two_minutes_before_reset() {
        assert_eq!(win_async_mft_cooldown_ms_for_strikes(1), 30_000);
        assert_eq!(win_async_mft_cooldown_ms_for_strikes(2), 300_000);
        assert_eq!(win_async_mft_cooldown_ms_for_strikes(3), 3_600_000);
        assert_eq!(win_async_mft_cooldown_ms_for_strikes(9), 3_600_000);

        // Must NOT reset after only 60 frames / 1s (previous bug looped 30s forever).
        assert!(!should_reset_win_async_mft_strikes(60, 1));
        assert!(!should_reset_win_async_mft_strikes(900, 15));
        assert!(!should_reset_win_async_mft_strikes(599, 120));
        assert!(should_reset_win_async_mft_strikes(600, 120));
        assert!(should_reset_win_async_mft_strikes(7200, 125));
    }

    #[test]
    fn win_async_mft_cooldown_and_demotion_are_isolated_per_codec() {
        use kuku_proto::VideoFrameCodec;
        let state = WinAsyncMftCodecCooldownState::new();
        assert!(!state.is_in_cooldown(VideoFrameCodec::Av1, 100));
        assert!(!state.is_in_cooldown(VideoFrameCodec::H264AnnexB, 100));
        assert!(!state.is_in_cooldown(VideoFrameCodec::Vp9, 100));
        assert!(!state.is_in_cooldown(VideoFrameCodec::HevcAnnexB, 100));

        // First frame-0 AV1 MEError cools down ONLY AV1 (30s) without permanently demoting it.
        let cd = state.record_stall(VideoFrameCodec::Av1, 100);
        assert_eq!(cd, 30_000);
        state.mark_runtime_demoted_non_h264(VideoFrameCodec::Av1);

        assert!(state.is_in_cooldown(VideoFrameCodec::Av1, 1_000));
        assert!(!state.is_in_cooldown(VideoFrameCodec::Av1, 30_100));
        assert!(!state.is_in_cooldown(VideoFrameCodec::H264AnnexB, 1_000));
        assert!(!state.is_in_cooldown(VideoFrameCodec::Vp9, 1_000));
        assert!(!state.is_in_cooldown(VideoFrameCodec::HevcAnnexB, 1_000));
        assert!(!state.is_runtime_demoted(VideoFrameCodec::Av1));

        // Second frame-0 AV1 failure (`strikes >= 2`) escalates cooldown (300s) & permanently demotes AV1.
        let cd2 = state.record_stall(VideoFrameCodec::Av1, 31_000);
        assert_eq!(cd2, 300_000);
        state.mark_runtime_demoted_non_h264(VideoFrameCodec::Av1);

        assert!(state.is_runtime_demoted(VideoFrameCodec::Av1));
        assert!(!state.is_runtime_demoted(VideoFrameCodec::H264AnnexB));
        assert!(!state.is_runtime_demoted(VideoFrameCodec::Vp9));
        assert!(!state.is_runtime_demoted(VideoFrameCodec::HevcAnnexB));

        // H.264 can NEVER be permanently demoted even with repeated failures (`strikes >= 2`).
        let _ = state.record_stall(VideoFrameCodec::H264AnnexB, 100);
        let _ = state.record_stall(VideoFrameCodec::H264AnnexB, 200);
        state.mark_runtime_demoted_non_h264(VideoFrameCodec::H264AnnexB);
        assert!(!state.is_runtime_demoted(VideoFrameCodec::H264AnnexB));

        // Resetting AV1 strikes does not affect HEVC strikes.
        let _ = state.record_stall(VideoFrameCodec::HevcAnnexB, 200);
        state.reset_strikes_if_needed(VideoFrameCodec::Av1);
        assert_eq!(state.record_stall(VideoFrameCodec::Av1, 40_000), 30_000);
        assert_eq!(state.record_stall(VideoFrameCodec::HevcAnnexB, 40_000), 300_000);
    }
}

#[cfg(all(test, target_os = "windows"))]
mod win_com_tests {
    use super::*;

    #[test]
    fn probe_supported_wire_codecs_does_not_poison_caller_thread_with_mta() {
        let handle = std::thread::Builder::new()
            .name("kuku-win-sta-check".into())
            .spawn(|| {
                let codecs = VideoToolboxH264Encoder::probe_supported_wire_codecs();
                assert!(
                    codecs.contains(&kuku_proto::VideoFrameCodec::H264AnnexB),
                    "probed codecs must always include H.264 fallback: {codecs:?}"
                );
                unsafe {
                    let hr = windows::Win32::System::Ole::OleInitialize(None);
                    assert!(
                        hr.is_ok(),
                        "OleInitialize(STA) must succeed after probe_supported_wire_codecs, got {hr:?}"
                    );
                    windows::Win32::System::Ole::OleUninitialize();
                }
            })
            .expect("spawn STA check thread");
        handle.join().expect("STA check thread should not panic");
    }
}
