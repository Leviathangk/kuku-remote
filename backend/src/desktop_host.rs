//! Native Desktop Host backend for **macOS** (`RemoteNodeKind::MacOsDesktop`) and **Windows**
//! (`RemoteNodeKind::WindowsDesktop`) inside `KuKu Remote` (`kuku-remote` ONLY — `KuKuVM` never
//! acts as a macOS desktop controlled host).
//!
//! Architecture overview:
//! - **macOS**:
//!   - Multi-monitor enumeration via `CoreGraphics` (`CGGetActiveDisplayList` + `CGDisplayBounds`).
//!   - Demand-driven GPU capture via Apple `ScreenCaptureKit` (`macos_capture.m` `SCStream`,
//!     0% CPU when no remote viewer is subscribed).
//!   - Mouse / Scroll / HID Keyboard / Unicode Text injection via `CoreGraphics` `CGEventPost`.
//!   - System clipboard (`pbpaste`/`pbcopy`) + Lock Screen + TCC permission helpers.
//! - **Windows**:
//!   - Per-Monitor V2 multi-monitor enumeration via Win32 `EnumDisplayMonitors` + `GetMonitorInfoW`
//!     with live `WM_DISPLAYCHANGE` / `WM_DPICHANGED` topology invalidation.
//!   - Dedicated HWND-free VBlank worker thread per active monitor (`IDXGIOutputDuplication`
//!     Tier-1 -> `Windows.Graphics.Capture` Tier-2 -> GDI DIB Tier-3, auto-idling after 3s).
//!   - Mouse / Wheel / Lock-Synced HID Keyboard / Unicode UTF-16 Text injection via `SendInput`.
//!   - Native Win32 Clipboard (`CF_UNICODETEXT`) + `LockWorkStation()`.

use kuku_proto::{CursorShapeKind, CursorShapeSync, KrpInputPacket};
#[cfg(any(target_os = "macos", target_os = "windows"))]
use kuku_proto::NavActionCode;

/// Virtual target ID representing all connected displays composited into a single combined desktop
/// (`"全部显示器合并同屏"`, `Issue #3-3 Mode B`).
pub const ALL_MONITORS_TARGET_ID: &str = "desktop-all";

/// Marker `dwExtraInfo` value stamped onto self-injected `SendInput` events so the Windows
/// low-level keyboard hook (`system_key_hook`) ignores our own synthetic keys.
pub const KUKU_SYNTHETIC_WIN_EXTRA_INFO: usize = 0x4B55_4B55;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DesktopMonitorInfo {
    pub id: String,
    pub name: String,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub pixel_width: u32,
    #[serde(default)]
    pub pixel_height: u32,
    pub origin_x: i32,
    pub origin_y: i32,
    pub refresh_rate: u32,
    pub is_primary: bool,
    pub is_virtual: bool,
    pub native_id: u64,
}

impl DesktopMonitorInfo {
    /// Returns physical framebuffer pixel dimensions when available (`> 0`),
    /// falling back to logical `(width, height)` on 1x or non-HiDPI platforms.
    pub fn effective_pixel_resolution(&self) -> (u32, u32) {
        if self.pixel_width > 0 && self.pixel_height > 0 {
            (self.pixel_width, self.pixel_height)
        } else {
            (self.width, self.height)
        }
    }
}

/// Computes the global virtual-desktop bounding box across all connected physical/virtual displays
/// (`id != ALL_MONITORS_TARGET_ID`). Returns `None` when fewer than 2 displays are present.
pub fn compute_virtual_desktop_bounds(
    monitors: &[DesktopMonitorInfo],
) -> Option<DesktopMonitorInfo> {
    let mut count = 0usize;
    let mut min_x = i64::MAX;
    let mut min_y = i64::MAX;
    let mut max_x = i64::MIN;
    let mut max_y = i64::MIN;
    let mut max_hz = 0u32;

    for m in monitors {
        if m.id == ALL_MONITORS_TARGET_ID {
            continue;
        }
        let ox = i64::from(m.origin_x);
        let oy = i64::from(m.origin_y);
        let rx = ox + i64::from(m.width.max(1));
        let ry = oy + i64::from(m.height.max(1));
        min_x = min_x.min(ox);
        min_y = min_y.min(oy);
        max_x = max_x.max(rx);
        max_y = max_y.max(ry);
        max_hz = max_hz.max(m.refresh_rate);
        count += 1;
    }

    if count < 2 || max_x <= min_x || max_y <= min_y {
        return None;
    }

    let total_w = (max_x - min_x).clamp(1, 32_768) as u32;
    let total_h = (max_y - min_y).clamp(1, 32_768) as u32;
    let origin_x = min_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;
    let origin_y = min_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32;

    Some(DesktopMonitorInfo {
        id: ALL_MONITORS_TARGET_ID.to_owned(),
        name: "All Displays".to_owned(),
        width: total_w,
        height: total_h,
        pixel_width: 0,
        pixel_height: 0,
        origin_x,
        origin_y,
        refresh_rate: if max_hz > 0 { max_hz } else { 60 },
        is_primary: false,
        is_virtual: false,
        native_id: 0,
    })
}

/// Resolves a target `DesktopMonitorInfo` for `monitor_id` (`Some("desktop-all")` resolves to
/// `compute_virtual_desktop_bounds(monitors)`, falling back to the primary or first monitor).
pub fn resolve_target_monitor(
    monitors: &[DesktopMonitorInfo],
    monitor_id: Option<&str>,
) -> Option<DesktopMonitorInfo> {
    if let Some(tid) = monitor_id.map(str::trim).filter(|s| !s.is_empty()) {
        if tid == ALL_MONITORS_TARGET_ID {
            if let Some(all) = compute_virtual_desktop_bounds(monitors) {
                return Some(all);
            }
        } else if let Some(found) = monitors.iter().find(|m| m.id == tid) {
            return Some(found.clone());
        }
    }
    monitors
        .iter()
        .find(|m| m.id != ALL_MONITORS_TARGET_ID && m.is_primary)
        .or_else(|| monitors.iter().find(|m| m.id != ALL_MONITORS_TARGET_ID))
        .cloned()
}

/// Computes proportional even output dimensions `(canvas_w, canvas_h)` for a combined `"desktop-all"`
/// virtual desktop of size `(total_w, total_h)` bounded by `3840 × 2160` (and optional `max_short_edge`)
/// so Windows Media Foundation, macOS VideoToolbox, and WebCodecs hardware H.264/HEVC decoders never
/// overflow Level 5.1/5.2 macroblock limits.
pub fn compute_all_monitors_canvas_dims(
    total_w: u32,
    total_h: u32,
    max_short_edge: u32,
) -> (u32, u32) {
    const MAX_CANVAS_W: u32 = 3840;
    const MAX_CANVAS_H: u32 = 2160;
    let tw = total_w.max(16);
    let th = total_h.max(16);
    let mut scale = 1.0_f64;
    if tw > MAX_CANVAS_W {
        scale = scale.min(f64::from(MAX_CANVAS_W) / f64::from(tw));
    }
    if th > MAX_CANVAS_H {
        scale = scale.min(f64::from(MAX_CANVAS_H) / f64::from(th));
    }
    if max_short_edge > 0 {
        let eff_short = max_short_edge.clamp(360, MAX_CANVAS_H);
        let cur_short = (f64::from(tw.min(th)) * scale).round().max(1.0);
        if cur_short > f64::from(eff_short) {
            scale *= f64::from(eff_short) / cur_short;
        }
    }
    let dw = (((f64::from(tw) * scale).round() as u32) & !1).clamp(16, MAX_CANVAS_W);
    let dh = (((f64::from(th) * scale).round() as u32) & !1).clamp(16, MAX_CANVAS_H);
    (dw, dh)
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub struct MonitorRgbaSource<'a> {
    pub monitor: &'a DesktopMonitorInfo,
    pub src_w: u32,
    pub src_h: u32,
    pub rgba: &'a [u8],
}

/// Composites multiple per-monitor RGBA framebuffers onto a single `(canvas_w, canvas_h)` virtual
/// desktop RGBA8888 canvas according to each monitor's placement inside `virtual_bounds`
/// (including negative `origin_x` / `origin_y` left/top secondary monitors and mixed-DPI setups).
#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub fn composite_monitors_into_rgba_canvas(
    virtual_bounds: &DesktopMonitorInfo,
    canvas_w: u32,
    canvas_h: u32,
    sources: &[MonitorRgbaSource<'_>],
    out_rgba: &mut Vec<u8>,
) -> bool {
    if canvas_w == 0 || canvas_h == 0 || virtual_bounds.width == 0 || virtual_bounds.height == 0 {
        return false;
    }
    let Some(total_bytes) = (canvas_w as usize)
        .checked_mul(canvas_h as usize)
        .and_then(|px| px.checked_mul(4))
    else {
        return false;
    };
    out_rgba.resize(total_bytes, 0);
    // Initialize background (gaps between staggered-height monitors) to opaque black `[0, 0, 0, 255]`.
    out_rgba.as_chunks_mut::<4>().0.fill([0, 0, 0, 255]);

    let vw = u64::from(virtual_bounds.width.max(1));
    let vh = u64::from(virtual_bounds.height.max(1));
    let cw = u64::from(canvas_w);
    let ch = u64::from(canvas_h);
    let dst_stride = (canvas_w as usize) * 4;
    let mut painted_any = false;

    let sample_coord = |dst_idx: usize, src_len: usize, dst_len: usize| -> (usize, usize, u32) {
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
        let w = (pos & 0xFF) as u32;
        let s1 = if w == 0 { s0 } else { s0 + 1 };
        (s0, s1, w)
    };

    for item in sources {
        if item.src_w == 0 || item.src_h == 0 {
            continue;
        }
        let Some(expected_src) = (item.src_w as usize)
            .checked_mul(item.src_h as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            continue;
        };
        if item.rgba.len() < expected_src {
            continue;
        }

        let rel_x0 = (i64::from(item.monitor.origin_x) - i64::from(virtual_bounds.origin_x)).max(0) as u64;
        let rel_y0 = (i64::from(item.monitor.origin_y) - i64::from(virtual_bounds.origin_y)).max(0) as u64;
        let rel_x1 = (rel_x0 + u64::from(item.monitor.width)).min(vw);
        let rel_y1 = (rel_y0 + u64::from(item.monitor.height)).min(vh);
        if rel_x1 <= rel_x0 || rel_y1 <= rel_y0 {
            continue;
        }

        let dst_x0 = ((rel_x0 * cw + vw / 2) / vw).min(cw) as usize;
        let dst_y0 = ((rel_y0 * ch + vh / 2) / vh).min(ch) as usize;
        let dst_x1 = ((rel_x1 * cw + vw / 2) / vw).min(cw) as usize;
        let dst_y1 = ((rel_y1 * ch + vh / 2) / vh).min(ch) as usize;
        if dst_x1 <= dst_x0 || dst_y1 <= dst_y0 {
            continue;
        }

        let dst_w = dst_x1 - dst_x0;
        let dst_h = dst_y1 - dst_y0;
        let src_w = item.src_w as usize;
        let src_h = item.src_h as usize;
        let src_stride = src_w * 4;

        if dst_w == src_w && dst_h == src_h {
            let row_bytes = dst_w * 4;
            for sy in 0..src_h {
                let s_off = sy * src_stride;
                let d_off = (dst_y0 + sy) * dst_stride + dst_x0 * 4;
                out_rgba[d_off..d_off + row_bytes]
                    .copy_from_slice(&item.rgba[s_off..s_off + row_bytes]);
            }
            painted_any = true;
            continue;
        }

        let mut x_coords: Vec<(usize, usize, u32)> = Vec::with_capacity(dst_w);
        for dx in 0..dst_w {
            x_coords.push(sample_coord(dx, src_w, dst_w));
        }

        for dy in 0..dst_h {
            let (sy0, sy1, wy) = sample_coord(dy, src_h, dst_h);
            let row0 = &item.rgba[sy0 * src_stride..(sy0 + 1) * src_stride];
            let row1 = &item.rgba[sy1 * src_stride..(sy1 + 1) * src_stride];
            let d_row_start = (dst_y0 + dy) * dst_stride + dst_x0 * 4;
            let dst_row = &mut out_rgba[d_row_start..d_row_start + dst_w * 4];
            let inv_wy = 256 - wy;

            for (out_px, &(sx0, sx1, wx)) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(x_coords.iter()) {
                let o0 = sx0 * 4;
                let o1 = sx1 * 4;
                let inv_wx = 256 - wx;
                if wy == 0 {
                    out_px[0] = ((u32::from(row0[o0]) * inv_wx + u32::from(row0[o1]) * wx + 128) >> 8) as u8;
                    out_px[1] = ((u32::from(row0[o0 + 1]) * inv_wx + u32::from(row0[o1 + 1]) * wx + 128) >> 8) as u8;
                    out_px[2] = ((u32::from(row0[o0 + 2]) * inv_wx + u32::from(row0[o1 + 2]) * wx + 128) >> 8) as u8;
                } else {
                    let tr = u32::from(row0[o0]) * inv_wx + u32::from(row0[o1]) * wx;
                    let br = u32::from(row1[o0]) * inv_wx + u32::from(row1[o1]) * wx;
                    out_px[0] = ((tr * inv_wy + br * wy + 32_768) >> 16) as u8;

                    let tg = u32::from(row0[o0 + 1]) * inv_wx + u32::from(row0[o1 + 1]) * wx;
                    let bg = u32::from(row1[o0 + 1]) * inv_wx + u32::from(row1[o1 + 1]) * wx;
                    out_px[1] = ((tg * inv_wy + bg * wy + 32_768) >> 16) as u8;

                    let tb = u32::from(row0[o0 + 2]) * inv_wx + u32::from(row0[o1 + 2]) * wx;
                    let bb = u32::from(row1[o0 + 2]) * inv_wx + u32::from(row1[o1 + 2]) * wx;
                    out_px[2] = ((tb * inv_wy + bb * wy + 32_768) >> 16) as u8;
                }
                out_px[3] = 255;
            }
        }
        painted_any = true;
    }

    painted_any
}

pub fn score_display_mode_fit(req_w: u32, req_h: u32, mw: u32, mh: u32) -> f64 {
    let rw = (req_w.max(320)) as f64;
    let rh = (req_h.max(240)) as f64;
    let cw = (mw.max(320)) as f64;
    let ch = (mh.max(240)) as f64;
    let req_aspect = rw / rh;
    let mode_aspect = cw / ch;
    let aspect_err = (mode_aspect.ln() - req_aspect.ln()).abs();
    let size_err = ((cw / rw).ln().abs() + (ch / rh).ln().abs()) * 0.5;
    let undershoot_penalty = if cw < rw * 0.92 || ch < rh * 0.92 {
        0.08
    } else {
        0.0
    };
    aspect_err * 4.0 + size_err + undershoot_penalty
}

#[cfg(any(target_os = "windows", test))]
pub(crate) const WIN_CCD_DPI_PERCENT_STEPS: [u32; 12] =
    [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WinCcdScaleSummary {
    pub current_percent: u32,
    pub recommended_percent: u32,
    pub options: Vec<u32>,
    pub rec_idx: usize,
    pub min_idx: usize,
    pub max_idx: usize,
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn compute_win_ccd_scale_summary(
    min_rel: i32,
    cur_rel: i32,
    max_rel: i32,
) -> WinCcdScaleSummary {
    let rec_idx = (-min_rel).clamp(0, 11) as usize;
    let min_idx = (rec_idx as i32 + min_rel).clamp(0, 11) as usize;
    let max_idx = (rec_idx as i32 + max_rel).clamp(0, 11) as usize;
    let cur_idx = (rec_idx as i32 + cur_rel).clamp(min_idx as i32, max_idx.max(min_idx) as i32) as usize;
    let current_percent = WIN_CCD_DPI_PERCENT_STEPS[cur_idx];
    let recommended_percent = WIN_CCD_DPI_PERCENT_STEPS[rec_idx];
    let options = if max_idx >= min_idx {
        WIN_CCD_DPI_PERCENT_STEPS[min_idx..=max_idx].to_vec()
    } else {
        vec![current_percent]
    };
    WinCcdScaleSummary {
        current_percent,
        recommended_percent,
        options,
        rec_idx,
        min_idx,
        max_idx,
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn resolve_win_ccd_target_rel(min_rel: i32, max_rel: i32, target_percent: u32) -> i32 {
    let summary = compute_win_ccd_scale_summary(min_rel, 0, max_rel);
    let lo = summary.min_idx;
    let hi = summary.max_idx.max(lo);
    let mut best_idx = lo;
    let mut best_diff = u32::MAX;
    for (idx, &pct) in WIN_CCD_DPI_PERCENT_STEPS.iter().enumerate().take(hi + 1).skip(lo) {
        let diff = pct.abs_diff(target_percent);
        if diff < best_diff {
            best_diff = diff;
            best_idx = idx;
        }
    }
    ((best_idx as i32) - (summary.rec_idx as i32)).clamp(min_rel, max_rel)
}

#[cfg(any(target_os = "windows", test))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn win_input_desktop_access_masks(write_access: bool) -> &'static [u32] {
    if write_access {
        // Prefer full access, then fall back to progressive minimal bind/input masks
        // (`DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS | DESKTOP_HOOKCONTROL = 0x0089`,
        // `DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS = 0x0081`) when Winlogon ACLs restrict GENERIC_ALL.
        const WRITE_MASKS: [u32; 4] = [0x1000_0000, 0x01FF, 0x0089, 0x0081];
        &WRITE_MASKS
    } else {
        // Querying desktop name only needs `DESKTOP_READOBJECTS (0x0001)` before wider fallbacks.
        const READ_MASKS: [u32; 3] = [0x0001, 0x01FF, 0x1000_0000];
        &READ_MASKS
    }
}

#[cfg(any(target_os = "windows", test))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn should_emit_winlogon_click_wake_pulse(
    is_system_worker: bool,
    relative: bool,
    btn_flags: u32,
) -> bool {
    const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
    is_system_worker && !relative && (btn_flags & MOUSEEVENTF_LEFTDOWN) != 0
}

#[cfg(any(target_os = "windows", test))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn should_respawn_bound_input_worker(
    has_worker: bool,
    bound_desktop: &str,
    active_desktop: Option<&str>,
) -> bool {
    !has_worker
        || bound_desktop.is_empty()
        || active_desktop
            .is_some_and(|d| !d.is_empty() && !bound_desktop.eq_ignore_ascii_case(d))
}

/// State for quantizing sub-`WHEEL_DELTA` (`< 120`) scroll events into exact `±120 * k`
/// Win32 detents when targeting integer-division Win32 consumers (Android emulators such as
/// LDPlayer / MuMu / BlueStacks / Nox / MEmu and hypervisor VM guest viewports).
#[derive(Debug, Clone, Copy, Default)]
pub struct WinWheelDetentQuantizer {
    pub accum_v: f32,
    pub accum_h: f32,
    pub last_ms: u64,
    pub smooth_until_v_ms: u64,
    pub smooth_until_h_ms: u64,
}

#[derive(Debug, Clone, Default)]
pub struct DesktopInputState {
    pub last_buttons: u8,
    pub last_abs_x: f64,
    pub last_abs_y: f64,
    pub seeded_abs: bool,
    pub last_rel_move_ms: u64,
    pub multitouch_down: bool,
    pub held_modifier_mask: u8,
    pub fn_globe_held: bool,
    pub pinch_zoom_accum: f32,
    pub last_left_down_ms: u64,
    pub last_left_down_x: f64,
    pub last_left_down_y: f64,
    pub left_click_count: i64,
    #[cfg(target_os = "windows")]
    pub pending_caps_sync: Option<(bool, u64)>,
    #[cfg(target_os = "windows")]
    pub pending_num_sync: Option<(bool, u64)>,
    #[cfg(target_os = "windows")]
    pub routed_via_uac_bridge: bool,
    #[cfg(target_os = "windows")]
    pub uac_bridge_buttons: u8,
    #[cfg(target_os = "windows")]
    pub uac_bridge_mods: u8,
    #[cfg(target_os = "windows")]
    pub win_wheel_quantizer: WinWheelDetentQuantizer,
}

/// Returns `true` when Windows UIPI requires a `SYSTEM` + `TokenUIAccess = 1` bridge process
/// to deliver `SendInput` from `(own_il_rid, own_uiaccess)` to `(target_il_rid, target_uiaccess)`.
///
/// Windows `win32k` permits direct injection iff `caller_il >= target_il` AND
/// `(caller_uiaccess >= target_uiaccess || caller_il >= SECURITY_MANDATORY_SYSTEM_RID)`.
/// Elevated Admin hosts run at `High` (`0x3000`, `UIAccess = 0`), which CANNOT inject into
/// `consent.exe` (`System` `0x4000`, `UIAccess = 1`) even on `WinSta0\Default`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn uipi_requires_system_bridge(
    own_il_rid: u32,
    own_uiaccess: bool,
    target_il_rid: u32,
    target_uiaccess: bool,
) -> bool {
    const SECURITY_MANDATORY_SYSTEM_RID: u32 = 0x4000;
    target_il_rid > own_il_rid
        || (target_uiaccess && !own_uiaccess && own_il_rid < SECURITY_MANDATORY_SYSTEM_RID)
}

/// Returns `true` when a `HidKey` press represents a Windows 10/11 system task-switching chord
/// (`Alt+Tab`, `Alt+Shift+Tab`, `Alt+Esc`, `Win+Tab`) that `explorer.exe` ignores unless injected
/// from a process token with `TokenUIAccess = 1`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn is_windows_uiaccess_task_switch_hid(
    own_uiaccess: bool,
    usb_hid_usage: u16,
    pressed: bool,
    packet_modifiers: u8,
    held_modifier_mask: u8,
) -> bool {
    if own_uiaccess || !pressed {
        return false;
    }
    let eff_mods = packet_modifiers | held_modifier_mask;
    let alt_or_win_held = (eff_mods & (0x04 | 0x40 | 0x08 | 0x80)) != 0;
    alt_or_win_held && matches!(usb_hid_usage, 0x2B | 0x29)
}

/// Returns `true` when a named key-combo string targets the Windows 10/11 task switcher
/// (`alt+tab`, `alt+shift+tab`, `alt+esc`, `win+tab`, etc.) and the caller lacks `TokenUIAccess`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn is_windows_uiaccess_task_switch_combo(own_uiaccess: bool, combo: &str) -> bool {
    if own_uiaccess {
        return false;
    }
    let mut has_alt_or_win = false;
    let mut has_tab_or_esc = false;
    for raw in combo.split(['+', '-']) {
        match raw.trim().to_ascii_lowercase().as_str() {
            "alt" | "lalt" | "ralt" | "option" | "win" | "lwin" | "rwin" | "meta" | "super"
            | "cmd" => has_alt_or_win = true,
            "tab" | "esc" | "escape" => has_tab_or_esc = true,
            _ => {}
        }
    }
    has_alt_or_win && has_tab_or_esc
}

/// Expands a `held_modifier_mask` bitfield (`0x01..=0x80`) into USB HID modifier usages (`0xE0..=0xE7`)
/// so modifiers held locally can be asserted cleanly on `--uac-desktop-worker` on bridge entry.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
pub(crate) fn held_modifier_hid_usages_from_mask(mask: u8) -> Vec<u16> {
    const MAP: [(u8, u16); 8] = [
        (0x01, 0xE0),
        (0x02, 0xE1),
        (0x04, 0xE2),
        (0x08, 0xE3),
        (0x10, 0xE4),
        (0x20, 0xE5),
        (0x40, 0xE6),
        (0x80, 0xE7),
    ];
    MAP.into_iter()
        .filter_map(|(bit, usage)| ((mask & bit) != 0).then_some(usage))
        .collect()
}

/// Reconciles `held_modifier_mask` against an incoming `KrpInputPacket::HidKey` packet so that a
/// dropped, reordered, or OS-swallowed modifier key-up (such as Windows `Alt` / `WH_KEYBOARD_LL`
/// / WebView2 menu-focus transitions) can NEVER leave a modifier permanently latched on the host.
///
/// Returns `(stale_modifier_usages_to_release, effective_modifier_mask)`:
/// - For a modifier key (`0xE0..=0xE7`):
///   - Updates `held_modifier_mask` bit `1 << (usage - 0xE0)`.
///   - On release (`!pressed`), clears that modifier family (`Ctrl=0x11`, `Shift=0x22`, `Alt=0x44`,
///     `Meta=0x88`) from `packet_modifiers` unless the opposite side of that same family is still
///     held in `held_modifier_mask`, preventing WebViews that still report `e.altKey == true`
///     during `Alt` `keyup` from keeping the modifier asserted in the host OS.
///   - Also clears any *other* modifier family that is `0` in `packet_modifiers` while stale in
///     `held_modifier_mask`, returning those stale HID usages to release first.
/// - For a non-modifier key (`!(0xE0..=0xE7)`):
///   - Treats `packet_modifiers` as authoritative across all 4 modifier families: any family set
///     in `held_modifier_mask` whose bits are `0` in `packet_modifiers` is cleared and returned
///     in `stale_modifier_usages_to_release` so the host releases them BEFORE injecting the key.
///   - Preserves left/right side specificity from surviving `held_modifier_mask` bits whenever
///     that family IS asserted in `packet_modifiers`, while decoupling from any cleared family.
pub fn reconcile_held_modifier_mask(
    held_modifier_mask: &mut u8,
    usb_hid_usage: u16,
    pressed: bool,
    packet_modifiers: u8,
) -> (Vec<u16>, u8) {
    const MOD_FAMILIES: [(u8, u16, u16); 4] = [
        (0x11, 0xE0, 0xE4), // Ctrl (L/R)
        (0x22, 0xE1, 0xE5), // Shift (L/R)
        (0x44, 0xE2, 0xE6), // Alt / Option (L/R)
        (0x88, 0xE3, 0xE7), // Meta / Command / Win (L/R)
    ];

    let mut stale_usages = Vec::new();
    if (0xE0..=0xE7).contains(&usb_hid_usage) {
        let bit = 1u8 << (usb_hid_usage - 0xE0);
        let self_family = match (usb_hid_usage - 0xE0) & 0x03 {
            0 => 0x11u8,
            1 => 0x22u8,
            2 => 0x44u8,
            _ => 0x88u8,
        };
        if pressed {
            *held_modifier_mask |= bit;
        } else {
            *held_modifier_mask &= !bit;
        }
        for &(family, left_hid, right_hid) in &MOD_FAMILIES {
            if family == self_family {
                continue;
            }
            if (packet_modifiers & family) == 0 && (*held_modifier_mask & family) != 0 {
                let left_bit = 1u8 << (left_hid - 0xE0);
                let right_bit = 1u8 << (right_hid - 0xE0);
                if (*held_modifier_mask & left_bit) != 0 {
                    stale_usages.push(left_hid);
                }
                if (*held_modifier_mask & right_bit) != 0 {
                    stale_usages.push(right_hid);
                }
                *held_modifier_mask &= !family;
            }
        }
        let mut cleaned_packet = packet_modifiers;
        if !pressed && (*held_modifier_mask & self_family) == 0 {
            cleaned_packet &= !self_family;
        } else if pressed {
            cleaned_packet |= bit;
        }
        let effective = cleaned_packet | *held_modifier_mask;
        (stale_usages, effective)
    } else {
        let mut effective = 0u8;
        for &(family, left_hid, right_hid) in &MOD_FAMILIES {
            if (packet_modifiers & family) == 0 {
                if (*held_modifier_mask & family) != 0 {
                    let left_bit = 1u8 << (left_hid - 0xE0);
                    let right_bit = 1u8 << (right_hid - 0xE0);
                    if (*held_modifier_mask & left_bit) != 0 {
                        stale_usages.push(left_hid);
                    }
                    if (*held_modifier_mask & right_bit) != 0 {
                        stale_usages.push(right_hid);
                    }
                    *held_modifier_mask &= !family;
                }
            } else {
                let held_side = *held_modifier_mask & family;
                effective |= if held_side != 0 {
                    held_side
                } else {
                    packet_modifiers & family
                };
            }
        }
        (stale_usages, effective)
    }
}

/// Translates a `KrpInputPacket::Multitouch` packet arriving at a desktop host (`macOS`, `Windows`,
/// `Linux`) into an optional `KrpInputPacket::PointerMouse` packet while tracking `state.multitouch_down`.
///
/// Lift-only packets (`tracking_id < 0 || pressure == 0`) when `!state.multitouch_down` (such as
/// defensive 10-slot release sweeps at `(0, 0)`) return `None` so a connected mobile controller
/// never warps or snaps the desktop host's physical mouse cursor back to `(0, 0)`.
pub fn translate_desktop_multitouch_packet(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    normalized: bool,
    slots: &[kuku_core::TouchSlotCommand],
) -> Option<kuku_proto::KrpInputPacket> {
    let map_coords = |slot: &kuku_core::TouchSlotCommand| -> (i32, i32) {
        if normalized {
            (slot.x as i32, slot.y as i32)
        } else {
            (
                ((u64::from(slot.x) * 65_535) / u64::from(monitor.width.saturating_sub(1).max(1)))
                    as i32,
                ((u64::from(slot.y) * 65_535) / u64::from(monitor.height.saturating_sub(1).max(1)))
                    as i32,
            )
        }
    };

    if let Some(active) = slots.iter().find(|s| s.tracking_id >= 0 && s.pressure > 0) {
        state.multitouch_down = true;
        let (nx, ny) = map_coords(active);
        return Some(kuku_proto::KrpInputPacket::PointerMouse {
            relative: false,
            buttons: state.last_buttons | 0x01,
            x_or_dx: nx,
            y_or_dy: ny,
        });
    }

    if !state.multitouch_down {
        return None;
    }
    state.multitouch_down = false;

    let is_bulk_or_zero_release = slots.len() > 1
        || slots
            .first()
            .is_none_or(|s| s.x == 0 && s.y == 0 && s.tracking_id < 0);
    if is_bulk_or_zero_release {
        return Some(kuku_proto::KrpInputPacket::PointerMouse {
            relative: true,
            buttons: state.last_buttons & !0x01,
            x_or_dx: 0,
            y_or_dy: 0,
        });
    }

    let slot = slots.first()?;
    let (nx, ny) = map_coords(slot);
    Some(kuku_proto::KrpInputPacket::PointerMouse {
        relative: false,
        buttons: state.last_buttons & !0x01,
        x_or_dx: nx,
        y_or_dy: ny,
    })
}

/// Returns `true` when the current desktop host supports native OS multi-touch injection
/// (`InitializeTouchInjection` / `InjectTouchInput` on Windows 8+).
pub fn supports_native_multitouch() -> bool {
    #[cfg(target_os = "windows")]
    {
        platform::supports_native_multitouch()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_MAX_TOUCH_CONTACTS: usize = 10;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_PT_TOUCH: u32 = 2;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_INRANGE: u32 = 0x2;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_INCONTACT: u32 = 0x4;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_PRIMARY: u32 = 0x2000;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_CONFIDENCE: u32 = 0x4000;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_CANCELED: u32 = 0x8000;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_DOWN: u32 = 0x10000;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_UPDATE: u32 = 0x20000;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_POINTER_FLAG_UP: u32 = 0x40000;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_TOUCH_MASK_CONTACTAREA: u32 = 0x1;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_TOUCH_MASK_ORIENTATION: u32 = 0x2;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_TOUCH_MASK_PRESSURE: u32 = 0x4;
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub const WIN_TOUCH_FEEDBACK_DEFAULT: u32 = 0x1;

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WinPoint {
    pub x: i32,
    pub y: i32,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WinRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// Exact Win32 `POINTER_INFO` ABI (`winuser.h`, 96 bytes on 64-bit Windows).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinPointerInfo {
    pub pointer_type: u32,
    pub pointer_id: u32,
    pub frame_id: u32,
    pub pointer_flags: u32,
    pub source_device: *mut std::ffi::c_void,
    pub hwnd_target: *mut std::ffi::c_void,
    pub pt_pixel_location: WinPoint,
    pub pt_himetric_location: WinPoint,
    pub pt_pixel_location_raw: WinPoint,
    pub pt_himetric_location_raw: WinPoint,
    pub dw_time: u32,
    pub history_count: u32,
    pub input_data: i32,
    pub dw_key_states: u32,
    pub performance_count: u64,
    pub button_change_type: i32,
}

/// Exact Win32 `POINTER_TOUCH_INFO` ABI (`winuser.h`, 144 bytes on 64-bit Windows).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[repr(C)]
#[derive(Clone, Copy)]
pub struct WinPointerTouchInfo {
    pub pointer_info: WinPointerInfo,
    pub touch_flags: u32,
    pub touch_mask: u32,
    pub rc_contact: WinRect,
    pub rc_contact_raw: WinRect,
    pub orientation: u32,
    pub pressure: u32,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WinTouchContactInput {
    pub slot: u32,
    pub tracking_id: i32,
    pub px: i32,
    pub py: i32,
    pub pressure: u16,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
struct ActiveWinTouch {
    tracking_id: i32,
    px: i32,
    py: i32,
    pressure: u16,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn make_win_pointer_touch_info(
    pointer_id: u32,
    pointer_flags: u32,
    px: i32,
    py: i32,
    pressure_raw: u16,
    active: bool,
) -> WinPointerTouchInfo {
    let rc = WinRect {
        left: px.saturating_sub(2),
        top: py.saturating_sub(2),
        right: px.saturating_add(2),
        bottom: py.saturating_add(2),
    };
    let pressure = if active {
        ((u32::from(pressure_raw) * 1024) / 1000).clamp(1, 1024)
    } else {
        0
    };
    WinPointerTouchInfo {
        pointer_info: WinPointerInfo {
            pointer_type: WIN_PT_TOUCH,
            pointer_id,
            frame_id: 0,
            pointer_flags,
            source_device: std::ptr::null_mut(),
            hwnd_target: std::ptr::null_mut(),
            pt_pixel_location: WinPoint { x: px, y: py },
            pt_himetric_location: WinPoint { x: 0, y: 0 },
            pt_pixel_location_raw: WinPoint { x: px, y: py },
            pt_himetric_location_raw: WinPoint { x: 0, y: 0 },
            dw_time: 0,
            history_count: 0,
            input_data: 0,
            dw_key_states: 0,
            performance_count: 0,
            button_change_type: 0,
        },
        touch_flags: 0,
        touch_mask: WIN_TOUCH_MASK_CONTACTAREA | WIN_TOUCH_MASK_ORIENTATION | WIN_TOUCH_MASK_PRESSURE,
        rc_contact: rc,
        rc_contact_raw: rc,
        orientation: 90,
        pressure,
    }
}

/// Stateful per-slot Windows `InjectTouchInput` frame builder (pure, cross-platform testable).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Default)]
pub struct WinTouchState {
    active: [Option<ActiveWinTouch>; WIN_MAX_TOUCH_CONTACTS],
    primary_slot: Option<usize>,
    pub initialized: bool,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
impl WinTouchState {
    pub fn has_active(&self) -> bool {
        self.active.iter().any(|c| c.is_some())
    }

    pub fn clear_active(&mut self) {
        self.active = [None; WIN_MAX_TOUCH_CONTACTS];
        self.primary_slot = None;
    }

    /// Builds an optional rollover-cancel pre-frame and the primary `InjectTouchInput` frame.
    ///
    /// Guarantees:
    /// - Idle lift sweeps (`!self.has_active()` and no incoming active contact) return `(None, vec![])`.
    /// - Duplicate slot entries in one batch collapse with last-entry-wins semantics.
    /// - `tracking_id` changes on an active slot emit a pre-frame lifting the old contact with
    ///   `UP | CANCELED` while keeping other active fingers as `UPDATE | INRANGE | INCONTACT | CONFIDENCE`.
    /// - Every currently active finger is included in the primary frame so Windows never drops
    ///   untouched contacts during multi-finger gestures.
    /// - At most one contact per frame carries `WIN_POINTER_FLAG_PRIMARY`, locked to the initial
    ///   contact slot until it lifts/cancels; remaining contacts are never promoted mid-gesture.
    pub fn build_frames(
        &mut self,
        incoming: &[WinTouchContactInput],
    ) -> (Option<Vec<WinPointerTouchInfo>>, Vec<WinPointerTouchInfo>) {
        let mut dedup: [Option<WinTouchContactInput>; WIN_MAX_TOUCH_CONTACTS] =
            [None; WIN_MAX_TOUCH_CONTACTS];
        for item in incoming {
            let idx = item.slot as usize;
            if idx < WIN_MAX_TOUCH_CONTACTS {
                dedup[idx] = Some(*item);
            }
        }

        let any_incoming_active = dedup
            .iter()
            .flatten()
            .any(|c| c.tracking_id >= 0 && c.pressure > 0);
        if !self.has_active() && !any_incoming_active {
            return (None, Vec::new());
        }
        if let Some(p) = self.primary_slot
            && self.active.get(p).copied().flatten().is_none()
        {
            self.primary_slot = None;
        }

        let mut rollover_slots = [false; WIN_MAX_TOUCH_CONTACTS];
        let mut has_rollover = false;
        for i in 0..WIN_MAX_TOUCH_CONTACTS {
            if let (Some(prev), Some(inp)) = (self.active[i], dedup[i])
                && inp.tracking_id >= 0
                && inp.pressure > 0
                && inp.tracking_id != prev.tracking_id
            {
                rollover_slots[i] = true;
                has_rollover = true;
            }
        }

        let pre_frame = if has_rollover {
            let pre_primary = self.primary_slot;
            let mut frame = Vec::new();
            for (i, (&is_rollover, active_slot)) in rollover_slots
                .iter()
                .zip(self.active.iter())
                .enumerate()
            {
                if let Some(prev) = *active_slot {
                    let primary_flag = if pre_primary == Some(i) {
                        WIN_POINTER_FLAG_PRIMARY
                    } else {
                        0
                    };
                    if is_rollover {
                        frame.push(make_win_pointer_touch_info(
                            i as u32,
                            WIN_POINTER_FLAG_UP | WIN_POINTER_FLAG_CANCELED | primary_flag,
                            prev.px,
                            prev.py,
                            0,
                            false,
                        ));
                    } else {
                        frame.push(make_win_pointer_touch_info(
                            i as u32,
                            WIN_POINTER_FLAG_UPDATE
                                | WIN_POINTER_FLAG_INRANGE
                                | WIN_POINTER_FLAG_INCONTACT
                                | WIN_POINTER_FLAG_CONFIDENCE
                                | primary_flag,
                            prev.px,
                            prev.py,
                            prev.pressure,
                            true,
                        ));
                    }
                }
            }
            for (i, (&is_rollover, active_slot)) in rollover_slots
                .iter()
                .zip(self.active.iter_mut())
                .enumerate()
            {
                if is_rollover {
                    *active_slot = None;
                    if self.primary_slot == Some(i) {
                        self.primary_slot = None;
                    }
                }
            }
            Some(frame)
        } else {
            None
        };

        if self.primary_slot.is_none() && !self.has_active() {
            self.primary_slot = dedup.iter().enumerate().find_map(|(i, entry)| match *entry {
                Some(inp) if inp.tracking_id >= 0 && inp.pressure > 0 => Some(i),
                _ => None,
            });
        }
        let frame_primary = self.primary_slot;

        let mut primary_frame = Vec::new();
        for (i, entry) in dedup.iter().enumerate() {
            let primary_flag = if frame_primary == Some(i) {
                WIN_POINTER_FLAG_PRIMARY
            } else {
                0
            };
            match *entry {
                Some(inp) if inp.tracking_id >= 0 && inp.pressure > 0 => {
                    let base = if self.active[i].is_some() {
                        WIN_POINTER_FLAG_UPDATE
                    } else {
                        WIN_POINTER_FLAG_DOWN
                    };
                    let flags = base
                        | WIN_POINTER_FLAG_INRANGE
                        | WIN_POINTER_FLAG_INCONTACT
                        | WIN_POINTER_FLAG_CONFIDENCE
                        | primary_flag;
                    self.active[i] = Some(ActiveWinTouch {
                        tracking_id: inp.tracking_id,
                        px: inp.px,
                        py: inp.py,
                        pressure: inp.pressure,
                    });
                    primary_frame.push(make_win_pointer_touch_info(
                        i as u32,
                        flags,
                        inp.px,
                        inp.py,
                        inp.pressure,
                        true,
                    ));
                }
                Some(_) => {
                    if let Some(prev) = self.active[i].take() {
                        if self.primary_slot == Some(i) {
                            self.primary_slot = None;
                        }
                        // Win32 InjectTouchInput requires POINTER_FLAG_UP ptPixelLocation to
                        // exactly match the previous active frame or it returns ERROR_INVALID_PARAMETER.
                        primary_frame.push(make_win_pointer_touch_info(
                            i as u32,
                            WIN_POINTER_FLAG_UP | WIN_POINTER_FLAG_CONFIDENCE | primary_flag,
                            prev.px,
                            prev.py,
                            0,
                            false,
                        ));
                    }
                }
                None => {
                    if let Some(prev) = self.active[i] {
                        primary_frame.push(make_win_pointer_touch_info(
                            i as u32,
                            WIN_POINTER_FLAG_UPDATE
                                | WIN_POINTER_FLAG_INRANGE
                                | WIN_POINTER_FLAG_INCONTACT
                                | WIN_POINTER_FLAG_CONFIDENCE
                                | primary_flag,
                            prev.px,
                            prev.py,
                            prev.pressure,
                            true,
                        ));
                    }
                }
            }
        }

        (pre_frame, primary_frame)
    }

    pub fn build_cancel_all_frame(&mut self) -> Vec<WinPointerTouchInfo> {
        let frame_primary = self.primary_slot.take();
        let mut frame = Vec::new();
        for (i, slot) in self.active.iter_mut().enumerate() {
            if let Some(prev) = slot.take() {
                let primary_flag = if frame_primary == Some(i) {
                    WIN_POINTER_FLAG_PRIMARY
                } else {
                    0
                };
                frame.push(make_win_pointer_touch_info(
                    i as u32,
                    WIN_POINTER_FLAG_UP | WIN_POINTER_FLAG_CANCELED | primary_flag,
                    prev.px,
                    prev.py,
                    0,
                    false,
                ));
            }
        }
        frame
    }
}

/// Computes a deterministic 64-bit FNV-1a signature over a monitor topology slice so hosts can
/// detect hotplug / resolution / DPI layout changes in `O(N)` without string allocations.
pub fn hash_monitor_topology(monitors: &[DesktopMonitorInfo]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = FNV_OFFSET ^ (monitors.len() as u64);
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(FNV_PRIME);
    };
    for m in monitors {
        mix(m.native_id);
        mix((u64::from(m.width) << 32) | u64::from(m.height));
        mix((u64::from(m.pixel_width) << 32) | u64::from(m.pixel_height));
        mix(((m.origin_x as i64 as u64) << 32) ^ (m.origin_y as i64 as u32 as u64));
        mix(
            u64::from(m.refresh_rate)
                | (u64::from(m.is_primary) << 16)
                | (u64::from(m.is_virtual) << 17),
        );
    }
    h.max(1)
}

/// Thresholds a 32-bit ARGB cursor bitmap into a boolean visibility mask.
///
/// Windows 10/11 Aero cursors carry soft semi-transparent drop shadows (`alpha` ~24..95)
/// offset by +2..+4px right/down that otherwise inflate bounding boxes, widen I-beam stems,
/// and skew horizontal/vertical resize aspect ratios. When opaque cursor pixels (`alpha >= 128`)
/// exist, we classify strictly on the crisp glyph silhouette (`alpha >= 128`), falling back to
/// `alpha >= 24` only for translucent-only cursors.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn build_argb_cursor_visibility_mask(color_px: &[u32]) -> Vec<bool> {
    let has_opaque = color_px.iter().any(|&p| (p >> 24) >= 128);
    let threshold = if has_opaque { 128u32 } else { 24u32 };
    color_px.iter().map(|&p| (p >> 24) >= threshold).collect()
}

/// Decision for Windows `current_cursor_shape()` given `GetCursorInfo` flags/handle and
/// host capture state.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WinCursorPollAction {
    /// Host video stream already embeds a visible OS cursor; controller should hide its local cursor.
    EmbeddedInVideo,
    /// Host explicitly has no cursor handle (`SetCursor(NULL)`).
    Hidden,
    /// Classify `ci.h_cursor` and emit a local CSS cursor shape to the controller.
    ClassifyHandle,
}

/// Resolves how Windows `current_cursor_shape()` should interpret `GetCursorInfo`:
/// - On headless PCs without a physical mouse (`SM_MOUSEPRESENT == 0`, `flags == 0`), touch/VDD
///   cursor suppression (`CURSOR_SUPPRESSED == 0x2`), or typing vanish (`SPI_SETMOUSEVANISH`),
///   `(flags & CURSOR_SHOWING) == 0` even while `ci.h_cursor` still tracks `IDC_IBEAM`,
///   `IDC_SIZEWE`, `IDC_SIZENS`, etc. Returning `Hidden` would cause the controller to fall back
///   to a frozen `"default"` arrow! Whenever `has_hcursor` is true and the OS is not visibly
///   baking a cursor into the captured video (`!cursor_showing || !capture_embedded_cursor || host_cloaked`),
///   we must classify `ci.h_cursor` normally.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn resolve_win_cursor_poll_action(
    cursor_flags: u32,
    has_hcursor: bool,
    want_video_cursor: bool,
    capture_embedded_cursor: bool,
    host_cloaked: bool,
) -> WinCursorPollAction {
    const CURSOR_SHOWING: u32 = 0x0000_0001;
    if want_video_cursor {
        return WinCursorPollAction::EmbeddedInVideo;
    }
    if !has_hcursor {
        return WinCursorPollAction::Hidden;
    }
    let cursor_showing = (cursor_flags & CURSOR_SHOWING) != 0;
    if cursor_showing && capture_embedded_cursor && !host_cloaked {
        return WinCursorPollAction::EmbeddedInVideo;
    }
    WinCursorPollAction::ClassifyHandle
}

/// Debounces transient Windows `Wait` (`IDC_WAIT`) / `Progress` (`IDC_APPSTARTING`) cursor
/// spikes shorter than `threshold_ms` (e.g., 150ms) back to the last non-busy shape so brief
/// background thread wakeups or explorer micro-stalls never flash a loading spinner on the
/// controller cursor.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn stabilize_win_busy_cursor_shape(
    shape: CursorShapeKind,
    now_ms: u64,
    busy_since_ms: &mut u64,
    last_non_busy_shape: &mut CursorShapeKind,
    threshold_ms: u64,
) -> CursorShapeKind {
    if matches!(shape, CursorShapeKind::Wait | CursorShapeKind::Progress) {
        if *busy_since_ms == 0 {
            *busy_since_ms = now_ms.max(1);
        }
        if now_ms.saturating_sub(*busy_since_ms) < threshold_ms {
            return *last_non_busy_shape;
        }
        return shape;
    }
    *busy_since_ms = 0;
    if !matches!(shape, CursorShapeKind::Hidden | CursorShapeKind::EmbeddedInVideo) {
        *last_non_busy_shape = shape;
    }
    shape
}

/// Snapshot of Windows cursor visibility, pointer confinement, and recent remote pointer
/// movement fed into [`WinSmartRelativeCursorDetector`] on each cursor poll tick.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, Default)]
pub struct WinSmartRelativeCursorSample {
    pub now_ms: u64,
    pub mouse_present: bool,
    pub cursor_suppressed: bool,
    pub cursor_showing: bool,
    pub has_hcursor: bool,
    pub is_tight_clip: bool,
    pub is_sub_monitor_clip: bool,
    pub cursor_in_clip_rect: bool,
    pub is_shell_foreground: bool,
    pub cursor_pos: (i32, i32),
    pub remote_move_dist_px: u64,
    pub last_remote_move_ms: u64,
    pub last_remote_key_ms: u64,
}

/// Stateful hysteresis detector that identifies when a Windows host app (e.g., FPS/3D game)
/// has entered relative pointer capture while ignoring typing auto-hide, video player idle hide,
/// free-moving `cursor: none` web UIs, work-area clip rects, shell foreground, and touch suppression.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
#[derive(Debug, Clone, Default)]
pub struct WinSmartRelativeCursorDetector {
    active: bool,
    hidden_since_ms: u64,
    visible_since_ms: u64,
    hidden_anchor_pos: Option<(i32, i32)>,
    hidden_base_move_dist_px: u64,
    post_hide_motion_since_ms: u64,
    max_cursor_disp_px: u64,
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
impl WinSmartRelativeCursorDetector {
    pub fn update(&mut self, sample: WinSmartRelativeCursorSample) -> bool {
        if !sample.mouse_present || sample.cursor_suppressed || sample.is_shell_foreground {
            *self = Self::default();
            return false;
        }
        let cursor_hidden = !sample.cursor_showing || !sample.has_hcursor;
        if !cursor_hidden {
            self.hidden_since_ms = 0;
            self.hidden_anchor_pos = None;
            self.hidden_base_move_dist_px = 0;
            self.post_hide_motion_since_ms = 0;
            self.max_cursor_disp_px = 0;
            if self.active {
                if self.visible_since_ms == 0 {
                    self.visible_since_ms = sample.now_ms.max(1);
                }
                if sample.now_ms.saturating_sub(self.visible_since_ms) >= 50 {
                    self.active = false;
                    self.visible_since_ms = 0;
                }
            }
            return self.active;
        }

        self.visible_since_ms = 0;
        if self.hidden_since_ms == 0 {
            self.hidden_since_ms = sample.now_ms.max(1);
            self.hidden_anchor_pos = Some(sample.cursor_pos);
            self.hidden_base_move_dist_px = sample.remote_move_dist_px;
            self.post_hide_motion_since_ms = 0;
            self.max_cursor_disp_px = 0;
        }

        if self.post_hide_motion_since_ms == 0
            && sample.last_remote_move_ms <= self.hidden_since_ms.saturating_add(80)
        {
            self.hidden_base_move_dist_px = sample.remote_move_dist_px;
            self.hidden_anchor_pos = Some(sample.cursor_pos);
        }

        let post_hide_dist = sample
            .remote_move_dist_px
            .saturating_sub(self.hidden_base_move_dist_px);
        if post_hide_dist > 0
            && sample.last_remote_move_ms > self.hidden_since_ms.saturating_add(80)
            && sample.now_ms.saturating_sub(sample.last_remote_move_ms) <= 1500
            && self.post_hide_motion_since_ms == 0
        {
            self.post_hide_motion_since_ms = sample.now_ms.max(1);
        }

        let anchor = self.hidden_anchor_pos.unwrap_or(sample.cursor_pos);
        let dx = i64::from(sample.cursor_pos.0) - i64::from(anchor.0);
        let dy = i64::from(sample.cursor_pos.1) - i64::from(anchor.1);
        let cur_disp = ((dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))) as f64)
            .sqrt()
            .round() as u64;
        self.max_cursor_disp_px = self.max_cursor_disp_px.max(cur_disp);

        let cursor_pinned_or_warped = (post_hide_dist >= 64 && self.max_cursor_disp_px <= 24)
            || (post_hide_dist >= 80 && cur_disp.saturating_mul(4) < post_hide_dist);

        if !self.active {
            let hidden_elapsed = sample.now_ms.saturating_sub(self.hidden_since_ms);
            // Branch A: Tight cursor clip box with the cursor actually inside it.
            let tight_lock = sample.is_tight_clip
                && sample.cursor_in_clip_rect
                && hidden_elapsed >= 200;
            let recent_typing = sample.last_remote_key_ms > 0
                && sample.now_ms.saturating_sub(sample.last_remote_key_ms) < 1200;
            // Branch B: Truly hidden cursor (`!has_hcursor`) + sustained post-hide motion +
            // pinned or repeatedly warped cursor (UE4/Unity/RawInput camera capture), excluding
            // recent remote typing auto-hide.
            let hidden_camera_lock = !sample.has_hcursor
                && !recent_typing
                && self.post_hide_motion_since_ms > 0
                && sample.now_ms.saturating_sub(self.post_hide_motion_since_ms) >= 250
                && cursor_pinned_or_warped;
            // Branch C: Viewport-sized sub-monitor ClipCursor + hidden cursor (e.g. VMware
            // Workstation grabbed guest without VMware Tools or optimized for games), requiring
            // sustained post-hide motion and pinned/warped cursor so absolute apps never trigger.
            let sub_monitor_clip_lock = sample.is_sub_monitor_clip
                && sample.cursor_in_clip_rect
                && !sample.cursor_showing
                && !recent_typing
                && self.post_hide_motion_since_ms > 0
                && sample.now_ms.saturating_sub(self.post_hide_motion_since_ms) >= 250
                && cursor_pinned_or_warped;
            if tight_lock || hidden_camera_lock || sub_monitor_clip_lock {
                self.active = true;
            }
        }
        self.active
    }
}

/// Returns `true` when a Windows host-side `ClipCursor` rectangle is a sub-virtual-screen
/// confinement (e.g. VMware Workstation/Player guest grab) and an absolute button-down click
/// targets coordinates strictly outside that rectangle, so the host should call `ClipCursor(NULL)`
/// to let the remote controller click outside the grabbed VM window.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn should_clear_host_clip_cursor(
    relative: bool,
    has_btn_down: bool,
    target_x: i32,
    target_y: i32,
    clip_rect: (i32, i32, i32, i32),
    virtual_rect: (i32, i32, i32, i32),
) -> bool {
    if relative || !has_btn_down {
        return false;
    }
    let clip_w = clip_rect.2.saturating_sub(clip_rect.0);
    let clip_h = clip_rect.3.saturating_sub(clip_rect.1);
    let virt_w = virtual_rect.2.saturating_sub(virtual_rect.0);
    let virt_h = virtual_rect.3.saturating_sub(virtual_rect.1);
    if clip_w <= 0 || clip_h <= 0 || virt_w <= 0 || virt_h <= 0 {
        return false;
    }
    if clip_w.saturating_add(4) >= virt_w && clip_h.saturating_add(4) >= virt_h {
        return false;
    }
    target_x < clip_rect.0
        || target_x >= clip_rect.2
        || target_y < clip_rect.1
        || target_y >= clip_rect.3
}

/// Computes the tracked modifier bitmask for the Windows UAC/SYSTEM desktop input bridge,
/// clearing stale Ctrl, Shift, Alt, and Win pairs symmetrically when caller reports them up
/// on an unrelated key-up event.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn compute_uac_bridge_next_mods(
    prev_mods: u8,
    usb_hid_usage: u16,
    pressed: bool,
    modifiers: u8,
) -> u8 {
    let mod_bit: u8 = match usb_hid_usage {
        0xE0 => 0x01,
        0xE1 => 0x02,
        0xE2 => 0x04,
        0xE3 => 0x08,
        0xE4 => 0x10,
        0xE5 => 0x20,
        0xE6 => 0x40,
        0xE7 => 0x80,
        _ => 0,
    };
    let mut next = prev_mods;
    if mod_bit != 0 {
        if pressed {
            next |= mod_bit;
        } else {
            next &= !mod_bit;
        }
    }
    // Combine caller-reported modifier bits without clearing held Right-side bits
    // unless both sides are released.
    if !pressed {
        for &(left, right) in &[
            (0x01u8, 0x10u8), // Ctrl
            (0x02, 0x20),     // Shift
            (0x04, 0x40),     // Alt
            (0x08, 0x80),     // Win
        ] {
            let pair = left | right;
            if (modifiers & pair) == 0 && (mod_bit & pair) == 0 {
                next &= !pair;
            }
        }
    } else {
        next |= modifiers;
    }
    next
}

/// Returns `true` for hypervisor guest viewport window classes whose windowed desktop uses a
/// sub-monitor `ClipCursor` grab (e.g. VMware Workstation/Player/VMRC, VirtualBox, QEMU).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn is_windows_vm_guest_window_class(class_name: &str) -> bool {
    let cls = class_name.trim();
    cls.eq_ignore_ascii_case("MKSEmbedded")
        || cls.eq_ignore_ascii_case("VMUIFrame")
        || cls.eq_ignore_ascii_case("VMPlayerFrame")
        || cls.eq_ignore_ascii_case("VMRC")
        || cls.eq_ignore_ascii_case("VMRCFrame")
        || cls.eq_ignore_ascii_case("VirtualBoxVM")
        || cls.eq_ignore_ascii_case("QEMU")
        || cls
            .get(.."MKSWindow".len())
            .is_some_and(|head| head.eq_ignore_ascii_case("MKSWindow"))
}

/// Returns `true` for hypervisor guest process executable basenames (case-insensitive), used as a
/// fallback when a guest viewport window uses a generic or versioned window class.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn is_windows_vm_guest_process_name(exe_name: &str) -> bool {
    let name = exe_name
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("");
    name.eq_ignore_ascii_case("vmware.exe")
        || name.eq_ignore_ascii_case("vmware-vmx.exe")
        || name.eq_ignore_ascii_case("vmware-vmx-debug.exe")
        || name.eq_ignore_ascii_case("vmware-vmx-stats.exe")
        || name.eq_ignore_ascii_case("vmware-kvm.exe")
        || name.eq_ignore_ascii_case("mkssandbox.exe")
        || name.eq_ignore_ascii_case("mkssandbox-debug.exe")
        || name.eq_ignore_ascii_case("mkssandbox-stats.exe")
        || name.eq_ignore_ascii_case("vmplayer.exe")
        || name.eq_ignore_ascii_case("vmrc.exe")
        || name.eq_ignore_ascii_case("virtualboxvm.exe")
        || (name
            .get(.."qemu-system-".len())
            .is_some_and(|head| head.eq_ignore_ascii_case("qemu-system-"))
            && name
                .len()
                .checked_sub(4)
                .and_then(|start| name.get(start..))
                .is_some_and(|ext| ext.eq_ignore_ascii_case(".exe")))
}

/// Returns `true` for desktop input packets that should route through the Windows
/// `SYSTEM` + `TokenUIAccess = 1` UAC bridge whenever a hypervisor VM guest window
/// (VMware Workstation/Player/VMRC `MKSEmbedded` / `VMUIFrame`, VirtualBox, QEMU) owns
/// foreground or keyboard focus, unifying guest input (`vmware-vmx` / `mkssandbox`) and
/// outer-menu `ClipCursor(NULL)` escape clicks in a single `TokenUIAccess = 1` context.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn is_windows_vm_guest_uac_bridge_packet(packet: &kuku_proto::KrpInputPacket) -> bool {
    match packet {
        kuku_proto::KrpInputPacket::HidKey { .. }
        | kuku_proto::KrpInputPacket::TextCommit(_)
        | kuku_proto::KrpInputPacket::PointerMouse { .. }
        | kuku_proto::KrpInputPacket::WheelScroll { .. }
        | kuku_proto::KrpInputPacket::Multitouch { .. }
        | kuku_proto::KrpInputPacket::TrackpadGesture { .. } => true,
        kuku_proto::KrpInputPacket::NavAction(_)
        | kuku_proto::KrpInputPacket::Gamepad { .. }
        | kuku_proto::KrpInputPacket::ReleaseAll
        | kuku_proto::KrpInputPacket::TargetBind { .. } => false,
    }
}

/// Returns `true` for unmistakable Windows Android emulator window classes (e.g. LDPlayer
/// `LDPlayerMainFrame` / `subWin`, BlueStacks `BlueStacksApp`, MuMu `nemudisplay`, Nox
/// `ScreenBoardClassWindow`). Kept intentionally separate from `is_windows_vm_guest_window_class`
/// so `ClipCursor` grab detection and `KEYEVENTF_UNICODE` CJK text input stay unaffected.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn is_windows_android_emulator_window_class(class_name: &str) -> bool {
    let cls = class_name.trim();
    cls.eq_ignore_ascii_case("LDPlayerMainFrame")
        || cls.eq_ignore_ascii_case("subWin")
        || cls.eq_ignore_ascii_case("BlueStacksApp")
        || cls.eq_ignore_ascii_case("nemudisplay")
        || cls.eq_ignore_ascii_case("ScreenBoardClassWindow")
}

/// Returns `true` for Windows Android emulator process executable basenames (LDPlayer, MuMu,
/// BlueStacks, Nox, MEmu, Tencent GameLoop, WSA, Google Play Games). Generic child classes
/// such as `RenderWindow` or `Qt5156QWindowIcon` are matched safely via owning PID image name.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn is_windows_android_emulator_process_name(exe_name: &str) -> bool {
    let name = exe_name
        .trim()
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or("");
    name.eq_ignore_ascii_case("dnplayer.exe")
        || name.eq_ignore_ascii_case("ldplayer.exe")
        || name.eq_ignore_ascii_case("ldplayer4.exe")
        || name.eq_ignore_ascii_case("ldplayer9.exe")
        || name.eq_ignore_ascii_case("ld9boxheadless.exe")
        || name.eq_ignore_ascii_case("ldvboxheadless.exe")
        || name.eq_ignore_ascii_case("ldboxheadless.exe")
        || name.eq_ignore_ascii_case("mumuplayer.exe")
        || name.eq_ignore_ascii_case("mumunxmain.exe")
        || name.eq_ignore_ascii_case("mumunxdevice.exe")
        || name.eq_ignore_ascii_case("mumuvmmheadless.exe")
        || name.eq_ignore_ascii_case("mumuvmsvc.exe")
        || name.eq_ignore_ascii_case("nemuplayer.exe")
        || name.eq_ignore_ascii_case("nemuheadless.exe")
        || name.eq_ignore_ascii_case("hd-player.exe")
        || name.eq_ignore_ascii_case("bluestacks.exe")
        || name.eq_ignore_ascii_case("bstksvc.exe")
        || name.eq_ignore_ascii_case("nox.exe")
        || name.eq_ignore_ascii_case("noxvmhandle.exe")
        || name.eq_ignore_ascii_case("memu.exe")
        || name.eq_ignore_ascii_case("memuheadless.exe")
        || name.eq_ignore_ascii_case("androidemulator.exe")
        || name.eq_ignore_ascii_case("androidemulatoren.exe")
        || name.eq_ignore_ascii_case("androidemulatorex.exe")
        || name.eq_ignore_ascii_case("aow_exe.exe")
        || name.eq_ignore_ascii_case("wsaclient.exe")
        || name.eq_ignore_ascii_case("crosvm.exe")
}

/// Quantizes Win32 `MOUSEEVENTF_WHEEL` / `MOUSEEVENTF_HWHEEL` deltas into exact integer
/// multiples of `WHEEL_DELTA` (`120`) when targeting Android emulators or VM guest windows
/// (`quantize_120 == true`), while passing sub-120 pixel deltas straight through for regular
/// Win32/Chromium/UWP apps (`quantize_120 == false`).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn quantize_windows_wheel_detents(
    q: &mut WinWheelDetentQuantizer,
    raw_v: Option<i32>,
    raw_h: Option<i32>,
    phase_flags: u8,
    line_units: bool,
    quantize_120: bool,
    now_ms: u64,
) -> (Option<i32>, Option<i32>) {
    if !quantize_120 {
        *q = WinWheelDetentQuantizer::default();
        return (raw_v, raw_h);
    }
    if q.last_ms == 0 || now_ms.saturating_sub(q.last_ms) > 800 {
        q.accum_v = 0.0;
        q.accum_h = 0.0;
        q.smooth_until_v_ms = 0;
        q.smooth_until_h_ms = 0;
    }
    q.last_ms = now_ms.max(1);

    let v_abs = raw_v.map_or(0, |v| v.saturating_abs());
    let h_abs = raw_h.map_or(0, |h| h.saturating_abs());
    if phase_flags != 0 || (!line_units && v_abs > 0 && v_abs < 55) {
        q.smooth_until_v_ms = now_ms.saturating_add(180);
    }
    if phase_flags != 0 || (!line_units && h_abs > 0 && h_abs < 55) {
        q.smooth_until_h_ms = now_ms.saturating_add(180);
    }
    let in_smooth_v = phase_flags != 0 || now_ms < q.smooth_until_v_ms;
    let in_smooth_h = phase_flags != 0 || now_ms < q.smooth_until_h_ms;

    let quantize_axis = |raw: Option<i32>, accum: &mut f32, in_smooth_stream: bool| -> Option<i32> {
        let d = raw?;
        if d == 0 {
            return None;
        }
        if (*accum > 0.0 && d < 0) || (*accum < 0.0 && d > 0) {
            *accum = 0.0;
        }
        *accum += d as f32;
        if !in_smooth_stream && !line_units && (55..120).contains(&d.saturating_abs()) {
            if (*accum).abs() >= 120.0 {
                let steps = (*accum / 120.0).trunc() as i32;
                *accum -= (steps * 120) as f32;
                return Some(steps.saturating_mul(120));
            }
            *accum = 0.0;
            return Some(d.signum() * 120);
        }
        let steps = (*accum / 120.0).trunc() as i32;
        if steps != 0 {
            *accum -= (steps * 120) as f32;
            Some(steps.saturating_mul(120))
        } else {
            None
        }
    };

    let out_v = quantize_axis(raw_v, &mut q.accum_v, in_smooth_v);
    let out_h = quantize_axis(raw_h, &mut q.accum_h, in_smooth_h);
    (out_v, out_h)
}

/// Packs `(wParam, lParam)` for Win32 `WM_MOUSEWHEEL` (`0x020A`) / `WM_MOUSEHWHEEL` (`0x020E`)
/// with signed 16-bit wheel delta, `MK_*` button/modifier flags, and signed screen coordinates.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn encode_win_mousewheel_message_params(
    wheel_delta: i32,
    buttons: u8,
    held_mods: u8,
    screen_x: i32,
    screen_y: i32,
) -> (usize, isize) {
    let mut mk: usize = 0;
    if (buttons & 0x01) != 0 {
        mk |= 0x0001; // MK_LBUTTON
    }
    if (buttons & 0x02) != 0 {
        mk |= 0x0002; // MK_RBUTTON
    }
    if (held_mods & 0x22) != 0 {
        mk |= 0x0004; // MK_SHIFT
    }
    if (held_mods & 0x11) != 0 {
        mk |= 0x0008; // MK_CONTROL
    }
    if (buttons & 0x04) != 0 {
        mk |= 0x0010; // MK_MBUTTON
    }
    if (buttons & 0x08) != 0 {
        mk |= 0x0020; // MK_XBUTTON1
    }
    if (buttons & 0x10) != 0 {
        mk |= 0x0040; // MK_XBUTTON2
    }
    let clamped_delta = wheel_delta.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16;
    let wparam = ((clamped_delta as usize) << 16) | mk;
    let lx = (screen_x.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16) as usize;
    let ly = (screen_y.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16) as usize;
    let lparam = ((ly << 16) | lx) as isize;
    (wparam, lparam)
}

/// Computes the worker/bridge reply timeout for a Windows `SendInput` dispatch.
/// Non-`TextCommit` packets keep the tight `280ms` interactive budget; paced `TextCommit`
/// batches scale with character count so long inputs do not prematurely time out and trigger
/// concurrent retry/fallback double-typing.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn compute_win_input_dispatch_timeout_ms(packet: &kuku_proto::KrpInputPacket) -> u64 {
    match packet {
        kuku_proto::KrpInputPacket::TextCommit(text) => {
            (600u64.saturating_add((text.chars().count() as u64).saturating_mul(12)))
                .clamp(600, 15_000)
        }
        _ => 280,
    }
}

/// Returns `true` for nested remote-desktop, console, SSH, Java, X11, or VNC window classes that
/// need single-character paced `TextCommit` dispatch instead of 16-unit bursts.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn is_windows_paced_text_window_class(class_name: &str) -> bool {
    let cls = class_name.trim();
    if cls.is_empty() {
        return false;
    }
    if cls.eq_ignore_ascii_case("TscShellContainerClass")
        || cls.eq_ignore_ascii_case("InputCaptureWindow")
        || cls.eq_ignore_ascii_case("ConsoleWindowClass")
        || cls.eq_ignore_ascii_case("CASCADIA_HOSTING_WINDOW_CLASS")
        || cls.eq_ignore_ascii_case("PuTTY")
        || cls.eq_ignore_ascii_case("KiTTY")
        || cls.eq_ignore_ascii_case("mintty")
        || cls.eq_ignore_ascii_case("VirtualConsoleClass")
        || cls.eq_ignore_ascii_case("CtxICADisp")
        || cls.eq_ignore_ascii_case("Transparent Windows Client")
        || cls.eq_ignore_ascii_case("TvnWindowClass")
        || cls.eq_ignore_ascii_case("vwr::CDesktopWindow")
        || cls.eq_ignore_ascii_case("SunAwtFrame")
        || cls.eq_ignore_ascii_case("SunAwtDialog")
        || cls.eq_ignore_ascii_case("cygwin/x")
        || cls.eq_ignore_ascii_case("Xming")
        || cls.eq_ignore_ascii_case("VcXsrv")
    {
        return true;
    }
    let lower = cls.to_ascii_lowercase();
    lower.starts_with("afx:")
        || lower.starts_with("afxframeorview")
        || lower.contains("xshell")
        || lower.contains("putty")
        || lower.contains("mobaxterm")
        || lower.contains("securecrt")
        || lower.contains("terminal")
        || lower.contains("xterm")
        || lower.contains("vnc")
}

/// Returns `true` for window classes that drop or corrupt `KEYEVENTF_UNICODE` (`VK_PACKET`)
/// `wScan` payloads and must translate printable ASCII via `VkKeyScanExW` into real VK/scancode
/// events. Standard Unicode Win32/Chromium/UWP/RDP windows are intentionally excluded so
/// `KEYEVENTF_UNICODE` continues bypassing Chinese TSF IME composition.
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub(crate) fn is_windows_vk_ascii_text_window_class(class_name: &str) -> bool {
    if is_windows_vm_guest_window_class(class_name) {
        return true;
    }
    let cls = class_name.trim();
    if cls.is_empty() {
        return false;
    }
    if cls.eq_ignore_ascii_case("cygwin/x")
        || cls.eq_ignore_ascii_case("Xming")
        || cls.eq_ignore_ascii_case("VcXsrv")
        || cls.eq_ignore_ascii_case("TvnWindowClass")
        || cls.eq_ignore_ascii_case("vwr::CDesktopWindow")
        || cls.eq_ignore_ascii_case("SDL_app")
    {
        return true;
    }
    let lower = cls.to_ascii_lowercase();
    lower.contains("cygwin/x")
        || lower.contains("xming")
        || lower.contains("vcxsrv")
        || lower.contains("vnc")
}

/// Classifies a custom monochrome/ARGB cursor visibility mask (`vis.len() == w * h`) + hotspot
/// `(hx, hy)` into a `CursorShapeKind` (`Hidden` for 0-alpha blank cursors, `Text` for I-beams,
/// `EwResize`/`NsResize`/`NwseResize`/`NeswResize` for splitters/handles, `Crosshair`, `Pointer`,
/// `Grab`, or `Default`).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn classify_custom_cursor_mask(
    w: i32,
    h: i32,
    hx: i32,
    hy: i32,
    vis: &[bool],
) -> kuku_proto::CursorShapeKind {
    use kuku_proto::CursorShapeKind;
    if w <= 0 || h <= 0 || vis.len() < (w as usize) * (h as usize) {
        return CursorShapeKind::Default;
    }
    let wu = w as usize;
    let hu = h as usize;
    let mut min_x = w;
    let mut max_x = -1i32;
    let mut min_y = h;
    let mut max_y = -1i32;
    let mut vis_count = 0usize;

    for y in 0..hu {
        let row = &vis[y * wu..(y + 1) * wu];
        for (x, &on) in row.iter().enumerate() {
            if on {
                let xi = x as i32;
                let yi = y as i32;
                min_x = min_x.min(xi);
                max_x = max_x.max(xi);
                min_y = min_y.min(yi);
                max_y = max_y.max(yi);
                vis_count += 1;
            }
        }
    }
    if vis_count == 0 || max_x < min_x || max_y < min_y {
        // Blank 0-alpha cursor used by video players / games to hide the pointer cleanly
        return CursorShapeKind::Hidden;
    }

    let bw = max_x - min_x + 1;
    let bh = max_y - min_y + 1;
    let cx = (min_x as f32 + max_x as f32) * 0.5;
    let cy = (min_y as f32 + max_y as f32) * 0.5;
    let fill = (vis_count as f32) / ((bw * bh).max(1) as f32);

    let row_span = |y: i32| -> i32 {
        let r = &vis[(y as usize) * wu..(y as usize + 1) * wu];
        let mut lx = w;
        let mut rx = -1i32;
        for x in min_x..=max_x {
            if r[x as usize] {
                lx = lx.min(x);
                rx = rx.max(x);
            }
        }
        if rx >= lx { rx - lx + 1 } else { 0 }
    };
    let col_span = |x: i32| -> i32 {
        let mut ty = h;
        let mut by = -1i32;
        for y in min_y..=max_y {
            if vis[(y as usize) * wu + (x as usize)] {
                ty = ty.min(y);
                by = by.max(y);
            }
        }
        if by >= ty { by - ty + 1 } else { 0 }
    };

    // 1. Top-edge tip cursors (arrow vs pointing index finger hand)
    // Scale tip tolerance with DPI (`bh / 6` capped to `3..=12` px) so 150%/200% DPI hand/arrow
    // cursors are still recognized cleanly without capturing wide centered horizontal resize bars.
    let tip_y_tol = (bh / 6).clamp(3, 12);
    let tip_x_tol = (bw / 6).clamp(3, 12);
    if hy <= min_y + tip_y_tol && bh * 10 >= bw * 8 {
        if hx <= min_x + tip_x_tol {
            return CursorShapeKind::Default;
        }
        if bw >= 8 && bh >= 10 && hx >= min_x + (bw / 5).max(2) && hx <= min_x + (bw * 4 / 5) {
            let q_h = (bh / 4).max(1);
            let mut top_sum = 0f32;
            for y in min_y..(min_y + q_h) {
                top_sum += row_span(y) as f32;
            }
            let top_avg = top_sum / (q_h as f32);
            let mid_start = min_y + bh / 2;
            let mid_cnt = (max_y - mid_start + 1).max(1);
            let mut low_sum = 0f32;
            for y in mid_start..=max_y {
                low_sum += row_span(y) as f32;
            }
            let low_avg = low_sum / (mid_cnt as f32);
            if low_avg > top_avg * 1.3 {
                return CursorShapeKind::Pointer;
            }
        }
    }

    // 2. Centered-hotspot tool/resize/text cursors
    let centered = (hx as f32 - cx).abs() <= (bw as f32 * 0.28).max(3.0)
        && (hy as f32 - cy).abs() <= (bh as f32 * 0.30).max(3.0);
    if centered {
        // I-Beam (`Text`): tall narrow stem in middle third.
        // Distinguish HiDPI/outlined I-beams from vertical double-arrows (`NsResize`):
        // an I-beam has wide flat horizontal serifs right at `min_y`/`max_y` (or a thin bar `bw <= 5`),
        // whereas `NsResize` tapers to a narrow arrowhead point at `min_y` and `max_y`.
        if (bh >= 10 && bw <= 5) || (bh >= 11 && (bh as f32) >= (bw as f32) * 1.50) {
            let y0 = min_y + bh / 3;
            let y1 = (max_y - bh / 3).max(y0);
            let mut stem_sum = 0f32;
            let mut stem_n = 0f32;
            for y in y0..=y1 {
                stem_sum += row_span(y) as f32;
                stem_n += 1.0;
            }
            let stem_avg = stem_sum / stem_n.max(1.0);
            let edge_band = (bh / 10).clamp(1, 3);
            let edge_top = (min_y..=(min_y + edge_band).min(max_y))
                .map(&row_span)
                .max()
                .unwrap_or(0) as f32;
            let edge_bot = ((max_y - edge_band).max(min_y)..=max_y)
                .map(&row_span)
                .max()
                .unwrap_or(0) as f32;
            let tip_top = row_span(min_y);
            let tip_bot = row_span(max_y);
            let pointed_arrow_tips = bw >= 7 && tip_top <= 3 && tip_bot <= 3;
            let flat_serifs = !pointed_arrow_tips
                && edge_top >= (bw as f32) * 0.65
                && edge_bot >= (bw as f32) * 0.65;
            let wide_125_outlined_ibeam = flat_serifs
                && bh >= 18
                && tip_top >= (bw - 2).max(4)
                && tip_bot >= (bw - 2).max(4)
                && edge_top >= stem_avg + 2.0
                && edge_bot >= stem_avg + 2.0
                && stem_avg <= (bw as f32 * 0.62).max(4.2);
            if bw <= 5
                || (flat_serifs && stem_avg <= (bw as f32 * 0.54).max(3.8))
                || wide_125_outlined_ibeam
                || (!pointed_arrow_tips
                    && !flat_serifs
                    && (bh as f32) >= (bw as f32) * 1.65
                    && stem_avg <= (bw as f32 * 0.42).max(3.2)
                    && tip_top as f32 >= (bw as f32) * 0.50
                    && tip_bot as f32 >= (bw as f32) * 0.50)
            {
                return CursorShapeKind::Text;
            }
        }

        // Chromium / Electron / WebView2 `col-resize` (`<||>`) and `row-resize` (`^/==/v`):
        // Near-square sparse splitters combine a full-height/width center bar with perpendicular
        // outer arrowheads and empty corners, which would otherwise match `+` `Crosshair`.
        // Distinguish them BEFORE `Crosshair` by detecting narrow outer tips (`1..6px`) flaring
        // into intermediate arrowhead barbs on one axis while the perpendicular bar ends stay flat.
        if bw >= 11 && bh >= 11 {
            let wing_w = (bw * 2 / 5).max(3);
            let wing_h = (bh * 2 / 5).max(3);
            let max_inter_col = (bh * 3 / 4).max(5);
            let max_inter_row = (bw * 3 / 4).max(5);

            let left_tip = col_span(min_x);
            let right_tip = col_span(max_x);
            let left_barb = ((min_x + 1)..=(min_x + wing_w).min(max_x))
                .map(&col_span)
                .filter(|&s| s <= max_inter_col)
                .max()
                .unwrap_or(0);
            let right_barb = ((max_x - wing_w).max(min_x)..max_x)
                .map(&col_span)
                .filter(|&s| s <= max_inter_col)
                .max()
                .unwrap_or(0);

            let top_tip = row_span(min_y);
            let bot_tip = row_span(max_y);
            let top_barb = ((min_y + 1)..=(min_y + wing_h).min(max_y))
                .map(&row_span)
                .filter(|&s| s <= max_inter_row)
                .max()
                .unwrap_or(0);
            let bot_barb = ((max_y - wing_h).max(min_y)..max_y)
                .map(&row_span)
                .filter(|&s| s <= max_inter_row)
                .max()
                .unwrap_or(0);

            let tip_cap_v = (bh / 4).clamp(3, 6);
            let tip_cap_h = (bw / 4).clamp(3, 6);
            let ew_arrowheads = left_tip <= tip_cap_v
                && right_tip <= tip_cap_v
                && left_barb >= (left_tip + 3).max(5)
                && right_barb >= (right_tip + 3).max(5);
            let ns_arrowheads = top_tip <= tip_cap_h
                && bot_tip <= tip_cap_h
                && top_barb >= (top_tip + 3).max(5)
                && bot_barb >= (bot_tip + 3).max(5);

            if ew_arrowheads && !ns_arrowheads {
                return CursorShapeKind::EwResize;
            }
            if ns_arrowheads && !ew_arrowheads {
                return CursorShapeKind::NsResize;
            }
        }

        // Crosshair (`Crosshair`): near-square sparse `+` with empty outer corners
        let aspect = (bw as f32) / (bh.max(1) as f32);
        if (0.75..=1.35).contains(&aspect) && bw >= 11 && bh >= 11 && fill < 0.32 {
            let cxi = cx.round() as i32;
            let cyi = cy.round() as i32;
            let h_bar = ((cxi - 1).max(min_x)..=(cxi + 1).min(max_x))
                .map(&col_span)
                .max()
                .unwrap_or(0);
            let w_bar = ((cyi - 1).max(min_y)..=(cyi + 1).min(max_y))
                .map(&row_span)
                .max()
                .unwrap_or(0);
            let cw = (bw / 3).max(2);
            let ch = (bh / 3).max(2);
            let corner_area = (cw * ch) as usize;
            let count_rect = |rx0: i32, ry0: i32| -> usize {
                let mut c = 0usize;
                for y in ry0..(ry0 + ch) {
                    for x in rx0..(rx0 + cw) {
                        if vis[(y as usize) * wu + (x as usize)] {
                            c += 1;
                        }
                    }
                }
                c
            };
            let max_corner = [
                count_rect(min_x, min_y),
                count_rect(max_x - cw + 1, min_y),
                count_rect(min_x, max_y - ch + 1),
                count_rect(max_x - cw + 1, max_y - ch + 1),
            ]
            .into_iter()
            .max()
            .unwrap_or(0);
            if (h_bar as f32) >= (bh as f32) * 0.78
                && (w_bar as f32) >= (bw as f32) * 0.78
                && (max_corner as f32) <= (corner_area as f32) * 0.12
            {
                return CursorShapeKind::Crosshair;
            }
        }

        // Horizontal Resize (`<->` double arrow or `<|>` column splitter)
        if bw >= 10 && (bw as f32) >= (bh as f32) * 1.45 {
            return CursorShapeKind::EwResize;
        }
        if bw >= 12 && bh >= 9 {
            let mid_y0 = min_y + bh / 3;
            let mid_y1 = (max_y - bh / 3).max(mid_y0);
            let mid_s = (mid_y0..=mid_y1).map(&row_span).max().unwrap_or(0) as f32;
            let qh = (bh / 4).max(1);
            let top_s = (min_y..min_y + qh).map(&row_span).max().unwrap_or(0) as f32;
            let bot_s = (max_y - qh + 1..=max_y).map(&row_span).max().unwrap_or(0) as f32;
            if mid_s >= (bw as f32) * 0.80
                && top_s <= (bw as f32 * 0.36).max(4.0)
                && bot_s <= (bw as f32 * 0.36).max(4.0)
            {
                return CursorShapeKind::EwResize;
            }
            // Chunky Aero/HiDPI horizontal double-arrow (`<-->`): wide horizontal shaft through
            // middle rows, thin vertical shaft around `cx`, tapered tips at `min_x`/`max_x`.
            if (bw as f32) >= (bh as f32) * 1.18 && mid_s >= (bw as f32) * 0.78 {
                let cx0 = (cx.floor() as i32 - (bw / 8).max(1)).max(min_x);
                let cx1 = (cx.ceil() as i32 + (bw / 8).max(1)).min(max_x);
                let center_col_min = (cx0..=cx1).map(&col_span).min().unwrap_or(bh) as f32;
                let left_tip = col_span(min_x) as f32;
                let right_tip = col_span(max_x) as f32;
                if center_col_min <= (bh as f32 * 0.52).max(4.0)
                    && left_tip <= (bh as f32 * 0.55).max(4.0)
                    && right_tip <= (bh as f32 * 0.55).max(4.0)
                {
                    return CursorShapeKind::EwResize;
                }
            }
        }

        // Vertical Resize (`NS` double arrow or horizontal row splitter)
        if bh >= 10 && (bh as f32) >= (bw as f32) * 1.45 {
            return CursorShapeKind::NsResize;
        }
        if bw >= 9 && bh >= 12 {
            let mid_x0 = min_x + bw / 3;
            let mid_x1 = (max_x - bw / 3).max(mid_x0);
            let mid_s = (mid_x0..=mid_x1).map(&col_span).max().unwrap_or(0) as f32;
            let qw = (bw / 4).max(1);
            let left_s = (min_x..min_x + qw).map(&col_span).max().unwrap_or(0) as f32;
            let right_s = (max_x - qw + 1..=max_x).map(&col_span).max().unwrap_or(0) as f32;
            if mid_s >= (bh as f32) * 0.80
                && left_s <= (bh as f32 * 0.36).max(4.0)
                && right_s <= (bh as f32 * 0.36).max(4.0)
            {
                return CursorShapeKind::NsResize;
            }
            // Chunky Aero/HiDPI vertical double-arrow (`^v`): tall vertical shaft through middle
            // columns, thin horizontal shaft around `cy`, tapered tips at `min_y`/`max_y`.
            if (bh as f32) >= (bw as f32) * 1.18 && mid_s >= (bh as f32) * 0.78 {
                let cy0 = (cy.floor() as i32 - (bh / 8).max(1)).max(min_y);
                let cy1 = (cy.ceil() as i32 + (bh / 8).max(1)).min(max_y);
                let center_row_min = (cy0..=cy1).map(&row_span).min().unwrap_or(bw) as f32;
                let top_tip = row_span(min_y) as f32;
                let bot_tip = row_span(max_y) as f32;
                if center_row_min <= (bw as f32 * 0.52).max(4.0)
                    && top_tip <= (bw as f32 * 0.55).max(4.0)
                    && bot_tip <= (bw as f32 * 0.55).max(4.0)
                {
                    return CursorShapeKind::NsResize;
                }
            }
        }

        // Diagonal Resize (`NwseResize` vs `NeswResize`)
        if (0.72..=1.38).contains(&aspect) && bw >= 10 && bh >= 10 {
            let mut q_nw = 0usize;
            let mut q_ne = 0usize;
            let mut q_sw = 0usize;
            let mut q_se = 0usize;
            for y in min_y..=max_y {
                for x in min_x..=max_x {
                    if !vis[(y as usize) * wu + (x as usize)] {
                        continue;
                    }
                    let west = (x as f32) < cx - 0.5;
                    let east = (x as f32) > cx + 0.5;
                    let north = (y as f32) < cy - 0.5;
                    let south = (y as f32) > cy + 0.5;
                    if north && west {
                        q_nw += 1;
                    } else if north && east {
                        q_ne += 1;
                    } else if south && west {
                        q_sw += 1;
                    } else if south && east {
                        q_se += 1;
                    }
                }
            }
            let nwse = (q_nw + q_se) as f32;
            let nesw = (q_ne + q_sw) as f32;
            if nwse > (nesw * 2.2).max(6.0) {
                return CursorShapeKind::NwseResize;
            }
            if nesw > (nwse * 2.2).max(6.0) {
                return CursorShapeKind::NeswResize;
            }
        }

        // Open / Closed Hand (`Grab`)
        if (0.70..=1.42).contains(&aspect) && bw >= 12 && bh >= 12 && fill >= 0.38 {
            return CursorShapeKind::Grab;
        }
    }

    CursorShapeKind::Default
}

static CAPTURE_CURSOR_IN_VIDEO: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Dynamically toggles whether the controlled host composites its OS cursor into captured video
/// frames (`false` in local-cursor absolute mode to guarantee a single cursor; `true` in locked
/// relative mouse mode; `docs/08` §5.3).
pub fn set_cursor_capture_enabled(enabled: bool) {
    let prev = CAPTURE_CURSOR_IN_VIDEO.swap(enabled, std::sync::atomic::Ordering::AcqRel);
    if prev != enabled {
        platform::on_cursor_capture_changed(enabled);
    }
}

/// Returns whether the controlled host currently composites its OS cursor into captured video frames.
pub fn is_cursor_capture_enabled() -> bool {
    CAPTURE_CURSOR_IN_VIDEO.load(std::sync::atomic::Ordering::Acquire)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct DesktopPermissionStatus {
    pub supported: bool,
    pub platform: String,
    pub screen_capture_granted: bool,
    pub input_control_granted: bool,
    #[serde(default)]
    pub is_elevated: bool,
    #[serde(default)]
    pub service_bridge_ready: bool,
    #[serde(default)]
    pub firewall_ready: bool,
    #[serde(default)]
    pub virtual_display_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capture_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_backend: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wayland_restore_token_saved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub portal_session_active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub macos_bundle_path: Option<String>,
    #[serde(default)]
    pub macos_app_translocated: bool,
    #[serde(default)]
    pub macos_outside_applications: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VirtualDisplayHostStatus {
    pub supported: bool,
    pub platform: String,
    pub driver_installed: bool,
    pub driver_active: bool,
    pub driver_name: String,
    pub os_compatible: bool,
    pub os_build: u32,
    pub iddcx_present: bool,
    pub preferred_gpu: String,
    pub physical_display_count: u32,
    pub virtual_display_count: u32,
    pub basic_display_only: bool,
    pub headless_takeover_active: bool,
    pub headless_auto_enabled: bool,
    pub can_silent_install: bool,
    pub status_code: String,
    pub detail: String,
}

static HEADLESS_VIRTUAL_DISPLAY_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(true);

pub fn is_headless_virtual_display_enabled() -> bool {
    HEADLESS_VIRTUAL_DISPLAY_ENABLED.load(std::sync::atomic::Ordering::Acquire)
}

pub fn set_headless_virtual_display_enabled(enabled: bool) {
    HEADLESS_VIRTUAL_DISPLAY_ENABLED.store(enabled, std::sync::atomic::Ordering::Release);
    #[cfg(target_os = "windows")]
    crate::win_vdd::write_headless_vdd_flag(enabled);
    platform::on_headless_virtual_display_pref_changed(enabled);
}

pub fn init_headless_virtual_display_enabled(enabled: bool) {
    HEADLESS_VIRTUAL_DISPLAY_ENABLED.store(enabled, std::sync::atomic::Ordering::Release);
    #[cfg(target_os = "windows")]
    crate::win_vdd::write_headless_vdd_flag(enabled);
}

static LINUX_PREFER_DRM_CAPTURE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn is_linux_prefer_drm_capture() -> bool {
    LINUX_PREFER_DRM_CAPTURE.load(std::sync::atomic::Ordering::Acquire)
}

pub fn set_linux_prefer_drm_capture(enabled: bool) {
    LINUX_PREFER_DRM_CAPTURE.store(enabled, std::sync::atomic::Ordering::Release);
    #[cfg(target_os = "linux")]
    platform::invalidate_linux_capture_caches();
}

static LINUX_CLOSE_PORTAL_ON_IDLE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn is_linux_close_portal_on_idle() -> bool {
    LINUX_CLOSE_PORTAL_ON_IDLE.load(std::sync::atomic::Ordering::Acquire)
}

pub fn set_linux_close_portal_on_idle(enabled: bool) {
    LINUX_CLOSE_PORTAL_ON_IDLE.store(enabled, std::sync::atomic::Ordering::Release);
}

/// Fast 4-lane ILP 64-bit word hash over a raw BGRA/RGBA frame buffer for zero-waste static-screen detection.
pub fn fast_hash_frame_u64(bytes: &[u8]) -> u64 {
    const P0: u64 = 0x0000_0100_0000_01b3;
    const P1: u64 = 0x9e37_79b9_7f4a_7c15;
    let mut h0: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h1: u64 = 0x8422_2325_cbf2_9ce4;
    let mut h2: u64 = 0x517c_c1b7_2722_0a95;
    let mut h3: u64 = 0x2722_0a95_517c_c1b7;

    let (chunks32, rem32) = bytes.as_chunks::<32>();
    for c in chunks32 {
        let w0 = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        let w1 = u64::from_le_bytes([c[8], c[9], c[10], c[11], c[12], c[13], c[14], c[15]]);
        let w2 = u64::from_le_bytes([c[16], c[17], c[18], c[19], c[20], c[21], c[22], c[23]]);
        let w3 = u64::from_le_bytes([c[24], c[25], c[26], c[27], c[28], c[29], c[30], c[31]]);
        h0 = (h0 ^ w0).wrapping_mul(P0);
        h1 = (h1 ^ w1).wrapping_mul(P1);
        h2 = (h2 ^ w2).wrapping_mul(P0);
        h3 = (h3 ^ w3).wrapping_mul(P1);
    }

    let mut h = h0
        .rotate_left(5)
        ^ h1.rotate_left(17)
        ^ h2.rotate_left(31)
        ^ h3.rotate_left(47);
    let (chunks8, rem) = rem32.as_chunks::<8>();
    for c in chunks8 {
        let w = u64::from_le_bytes(*c);
        h = (h ^ w).wrapping_mul(P0);
    }
    for &b in rem {
        h = (h ^ u64::from(b)).wrapping_mul(P0);
    }
    h ^ (bytes.len() as u64)
}

/// Fast BGRA -> RGBA swizzle (sets alpha = 255) for desktop framebuffer capture.
///
/// Uses runtime-dispatched AVX2 (8 px/iter) or SSSE3 (4 px/iter) on `x86_64`, NEON (4 px/iter)
/// on `aarch64`, and a 32-bit scalar word loop for any trailing pixels or fallback targets.
pub fn bgra_to_rgba_u32(src: &[u8], dst: &mut [u8]) {
    let pixel_bytes = src.len().min(dst.len()) & !3;
    if pixel_bytes == 0 {
        return;
    }
    let src = &src[..pixel_bytes];
    let dst = &mut dst[..pixel_bytes];

    #[cfg(target_arch = "x86_64")]
    {
        if std::arch::is_x86_feature_detected!("avx2") {
            // SAFETY: Runtime feature check confirmed AVX2 support on this CPU.
            unsafe {
                bgra_to_rgba_avx2(src, dst);
            }
            return;
        }
        if std::arch::is_x86_feature_detected!("ssse3") {
            // SAFETY: Runtime feature check confirmed SSSE3 support on this CPU.
            unsafe {
                bgra_to_rgba_ssse3(src, dst);
            }
            return;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    {
        // SAFETY: NEON is baseline on aarch64 targets with `neon` enabled.
        unsafe {
            bgra_to_rgba_neon(src, dst);
        }
        return;
    }

    #[allow(unreachable_code)]
    bgra_to_rgba_scalar(src, dst);
}

#[inline]
fn bgra_to_rgba_scalar(src: &[u8], dst: &mut [u8]) {
    for (&s, d) in src
        .as_chunks::<4>()
        .0
        .iter()
        .zip(dst.as_chunks_mut::<4>().0.iter_mut())
    {
        let px = u32::from_le_bytes(s);
        let rgba = ((px & 0x0000_00FF) << 16)
            | (px & 0x0000_FF00)
            | ((px >> 16) & 0x0000_00FF)
            | 0xFF00_0000;
        *d = rgba.to_le_bytes();
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn bgra_to_rgba_ssse3(src: &[u8], dst: &mut [u8]) {
    use std::arch::x86_64::{
        __m128i, _mm_loadu_si128, _mm_or_si128, _mm_set1_epi32, _mm_setr_epi8, _mm_shuffle_epi8,
        _mm_storeu_si128,
    };
    let shuf = _mm_setr_epi8(2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);
    let alpha = _mm_set1_epi32(0xFF00_0000_u32 as i32);
    let simd_len = src.len() & !15;
    let mut offset = 0usize;
    while offset < simd_len {
        // SAFETY: `offset + 16 <= src.len()` and `dst.len()`; unaligned 128-bit load/store.
        unsafe {
            let v = _mm_loadu_si128(src.as_ptr().add(offset).cast::<__m128i>());
            let swapped = _mm_shuffle_epi8(v, shuf);
            let out = _mm_or_si128(swapped, alpha);
            _mm_storeu_si128(dst.as_mut_ptr().add(offset).cast::<__m128i>(), out);
        }
        offset += 16;
    }
    if offset < src.len() {
        bgra_to_rgba_scalar(&src[offset..], &mut dst[offset..]);
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn bgra_to_rgba_avx2(src: &[u8], dst: &mut [u8]) {
    use std::arch::x86_64::{
        __m256i, _mm256_loadu_si256, _mm256_or_si256, _mm256_set1_epi32, _mm256_setr_epi8,
        _mm256_shuffle_epi8, _mm256_storeu_si256,
    };
    let shuf = _mm256_setr_epi8(
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15, 2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11,
        14, 13, 12, 15,
    );
    let alpha = _mm256_set1_epi32(0xFF00_0000_u32 as i32);
    let simd_len = src.len() & !31;
    let mut offset = 0usize;
    while offset < simd_len {
        // SAFETY: `offset + 32 <= src.len()` and `dst.len()`; unaligned 256-bit load/store.
        unsafe {
            let v = _mm256_loadu_si256(src.as_ptr().add(offset).cast::<__m256i>());
            let swapped = _mm256_shuffle_epi8(v, shuf);
            let out = _mm256_or_si256(swapped, alpha);
            _mm256_storeu_si256(dst.as_mut_ptr().add(offset).cast::<__m256i>(), out);
        }
        offset += 32;
    }
    if offset < src.len() {
        bgra_to_rgba_scalar(&src[offset..], &mut dst[offset..]);
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[target_feature(enable = "neon")]
unsafe fn bgra_to_rgba_neon(src: &[u8], dst: &mut [u8]) {
    use std::arch::aarch64::{uint8x16_t, vld1q_u8, vorrq_u8, vqtbl1q_u8, vst1q_u8};
    let shuf_bytes: [u8; 16] = [2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15];
    let alpha_bytes: [u8; 16] = [0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255];
    // SAFETY: Fixed 16-byte stack arrays.
    let (shuf, alpha): (uint8x16_t, uint8x16_t) =
        unsafe { (vld1q_u8(shuf_bytes.as_ptr()), vld1q_u8(alpha_bytes.as_ptr())) };
    let simd_len = src.len() & !15;
    let mut offset = 0usize;
    while offset < simd_len {
        // SAFETY: `offset + 16 <= src.len()` and `dst.len()`.
        unsafe {
            let v = vld1q_u8(src.as_ptr().add(offset));
            let swapped = vqtbl1q_u8(v, shuf);
            let out = vorrq_u8(swapped, alpha);
            vst1q_u8(dst.as_mut_ptr().add(offset), out);
        }
        offset += 16;
    }
    if offset < src.len() {
        bgra_to_rgba_scalar(&src[offset..], &mut dst[offset..]);
    }
}

/// Pixel-center bilinear RGBA downscaler (8-bit fixed-point weights,
/// `pos = ((2*d + 1)*src * 128) / dst - 128`) when `max_short_edge > 0` and the source exceeds it.
#[allow(dead_code)]
pub fn downscale_rgba_short_edge(
    w: u32,
    h: u32,
    rgba: &[u8],
    max_short_edge: u32,
) -> Option<(u32, u32, Vec<u8>)> {
    if max_short_edge == 0 || w == 0 || h == 0 {
        return None;
    }
    let short_edge = w.min(h);
    if short_edge <= max_short_edge {
        return None;
    }
    let expected = (w as usize).checked_mul(h as usize)?.checked_mul(4)?;
    if rgba.len() < expected {
        return None;
    }
    let scale = f64::from(max_short_edge) / f64::from(short_edge);
    let dst_w = (((f64::from(w) * scale).round() as u32) & !1).max(160);
    let dst_h = (((f64::from(h) * scale).round() as u32) & !1).max(160);
    if dst_w >= w && dst_h >= h {
        return None;
    }

    let max_x_fp = (i64::from(w) - 1) * 256;
    let max_y_fp = (i64::from(h) - 1) * 256;
    let max_sx = (w - 1) as usize;
    let max_sy = (h - 1) as usize;
    let w_i64 = i64::from(w);
    let h_i64 = i64::from(h);
    let dst_w_i64 = i64::from(dst_w);
    let dst_h_i64 = i64::from(dst_h);

    let mut x_taps = Vec::with_capacity(dst_w as usize);
    for dx in 0..dst_w {
        let pos_x = (((2 * i64::from(dx) + 1) * w_i64 * 128) / dst_w_i64 - 128).clamp(0, max_x_fp);
        let sx0 = (pos_x >> 8) as usize;
        let sx1 = (sx0 + 1).min(max_sx);
        let wx1 = (pos_x & 0xFF) as u32;
        let wx0 = 256 - wx1;
        x_taps.push((sx0 * 4, sx1 * 4, wx0, wx1));
    }

    let mut out = vec![255u8; (dst_w as usize) * (dst_h as usize) * 4];
    let src_stride = (w as usize) * 4;
    let dst_stride = (dst_w as usize) * 4;
    for dy in 0..dst_h {
        let pos_y = (((2 * i64::from(dy) + 1) * h_i64 * 128) / dst_h_i64 - 128).clamp(0, max_y_fp);
        let sy0 = (pos_y >> 8) as usize;
        let sy1 = (sy0 + 1).min(max_sy);
        let wy1 = (pos_y & 0xFF) as u32;
        let wy0 = 256 - wy1;
        let row0 = &rgba[sy0 * src_stride..(sy0 + 1) * src_stride];
        let row1 = &rgba[sy1 * src_stride..(sy1 + 1) * src_stride];
        let dst_row = &mut out[(dy as usize) * dst_stride..(dy as usize + 1) * dst_stride];
        for (dx, &(o00, o10, wx0, wx1)) in x_taps.iter().enumerate() {
            let w00 = wy0 * wx0;
            let w10 = wy0 * wx1;
            let w01 = wy1 * wx0;
            let w11 = wy1 * wx1;
            let d = dx * 4;
            for c in 0..3 {
                let acc = u32::from(row0[o00 + c]) * w00
                    + u32::from(row0[o10 + c]) * w10
                    + u32::from(row1[o00 + c]) * w01
                    + u32::from(row1[o10 + c]) * w11;
                dst_row[d + c] = ((acc + 32_768) >> 16) as u8;
            }
            dst_row[d + 3] = 255;
        }
    }
    Some((dst_w, dst_h, out))
}

/// Maps normalized `0..=65535` (or raw pixel) desktop pointer coords onto a monitor's global bounds.
pub fn map_pointer_to_monitor(
    monitor: &DesktopMonitorInfo,
    x_or_dx: i32,
    y_or_dy: i32,
) -> (f64, f64) {
    let nx = (x_or_dx.clamp(0, 65_535) as f64) / 65_535.0;
    let ny = (y_or_dy.clamp(0, 65_535) as f64) / 65_535.0;
    let gx = (monitor.origin_x as f64) + nx * (monitor.width.saturating_sub(1).max(1) as f64);
    let gy = (monitor.origin_y as f64) + ny * (monitor.height.saturating_sub(1).max(1) as f64);
    (gx, gy)
}

/// Maps USB HID Usage Page `0x07` key codes to macOS virtual `CGKeyCode`s.
pub fn hid_usage_to_macos_keycode(usage: u16) -> Option<u16> {
    let code = match usage {
        0x04 => 0x00, // A
        0x05 => 0x0B, // B
        0x06 => 0x08, // C
        0x07 => 0x02, // D
        0x08 => 0x0E, // E
        0x09 => 0x03, // F
        0x0A => 0x05, // G
        0x0B => 0x04, // H
        0x0C => 0x22, // I
        0x0D => 0x26, // J
        0x0E => 0x28, // K
        0x0F => 0x25, // L
        0x10 => 0x2E, // M
        0x11 => 0x2D, // N
        0x12 => 0x1F, // O
        0x13 => 0x23, // P
        0x14 => 0x0C, // Q
        0x15 => 0x0F, // R
        0x16 => 0x01, // S
        0x17 => 0x11, // T
        0x18 => 0x20, // U
        0x19 => 0x09, // V
        0x1A => 0x0D, // W
        0x1B => 0x07, // X
        0x1C => 0x10, // Y
        0x1D => 0x06, // Z
        0x1E => 0x12, // 1
        0x1F => 0x13, // 2
        0x20 => 0x14, // 3
        0x21 => 0x15, // 4
        0x22 => 0x17, // 5
        0x23 => 0x16, // 6
        0x24 => 0x1A, // 7
        0x25 => 0x1C, // 8
        0x26 => 0x19, // 9
        0x27 => 0x1D, // 0
        0x28 => 0x24, // Return
        0x29 => 0x35, // Escape
        0x2A => 0x33, // Backspace
        0x2B => 0x30, // Tab
        0x2C => 0x31, // Space
        0x2D => 0x1B, // -
        0x2E => 0x18, // =
        0x2F => 0x21, // [
        0x30 => 0x1E, // ]
        0x31 => 0x2A, // \
        0x33 => 0x29, // ;
        0x34 => 0x27, // '
        0x35 => 0x32, // `
        0x36 => 0x2B, // ,
        0x37 => 0x2F, // .
        0x38 => 0x2C, // /
        0x39 => 0x39, // CapsLock
        0x3A => 0x7A, // F1
        0x3B => 0x78, // F2
        0x3C => 0x63, // F3
        0x3D => 0x76, // F4
        0x3E => 0x60, // F5
        0x3F => 0x61, // F6
        0x40 => 0x62, // F7
        0x41 => 0x64, // F8
        0x42 => 0x65, // F9
        0x43 => 0x6D, // F10
        0x44 => 0x67, // F11
        0x45 => 0x6F, // F12
        0x46 => 0x69, // PrintScreen -> F13
        0x47 => 0x6B, // ScrollLock -> F14
        0x48 => 0x71, // Pause -> F15
        0x49 => 0x72, // Insert -> Help/Insert
        0x4A => 0x73, // Home
        0x4B => 0x74, // PageUp
        0x4C => 0x75, // ForwardDelete
        0x4D => 0x77, // End
        0x4E => 0x79, // PageDown
        0x4F => 0x7C, // RightArrow
        0x50 => 0x7B, // LeftArrow
        0x51 => 0x7D, // DownArrow
        0x52 => 0x7E, // UpArrow
        0x53 => 0x47, // KeypadClear / NumLock
        0x54 => 0x4B, // KeypadDivide
        0x55 => 0x43, // KeypadMultiply
        0x56 => 0x4E, // KeypadMinus
        0x57 => 0x45, // KeypadPlus
        0x58 => 0x4C, // KeypadEnter
        0x59 => 0x53, // Keypad1
        0x5A => 0x54, // Keypad2
        0x5B => 0x55, // Keypad3
        0x5C => 0x56, // Keypad4
        0x5D => 0x57, // Keypad5
        0x5E => 0x58, // Keypad6
        0x5F => 0x59, // Keypad7
        0x60 => 0x5B, // Keypad8
        0x61 => 0x5C, // Keypad9
        0x62 => 0x52, // Keypad0
        0x63 => 0x41, // KeypadDecimal
        0x65 => 0x6E, // ContextualMenu
        0x67 => 0x51, // KeypadEquals (Apple Magic Keyboard with Numeric Keypad)
        0x68 => 0x69, // F13
        0x69 => 0x6B, // F14
        0x6A => 0x71, // F15
        0x6B => 0x6A, // F16
        0x6C => 0x40, // F17
        0x6D => 0x4F, // F18
        0x6E => 0x50, // F19
        0x6F => 0x5A, // F20
        0x7F => 0x4A, // Mute
        0x80 => 0x48, // VolumeUp
        0x81 => 0x49, // VolumeDown
        0xE0 => 0x3B, // LeftControl
        0xE1 => 0x38, // LeftShift
        0xE2 => 0x3A, // LeftAlt/Option
        0xE3 => 0x37, // LeftGUI/Command
        0xE4 => 0x3E, // RightControl
        0xE5 => 0x3C, // RightShift
        0xE6 => 0x3D, // RightAlt/Option
        0xE7 => 0x36, // RightGUI/Command
        0xEE => 0x3F, // Fn / Globe (kVK_Function on Apple Magic Keyboard)
        _ => return None,
    };
    Some(code)
}

/// Maps USB HID Usage Page `0x07` key codes to Win32 Virtual-Key (`VK_*`) codes.
pub fn hid_usage_to_windows_vk(usage: u16) -> Option<u16> {
    let vk = match usage {
        0x04..=0x1D => 0x41 + (usage - 0x04), // A-Z
        0x1E..=0x26 => 0x31 + (usage - 0x1E), // 1-9
        0x27 => 0x30,                         // 0
        0x28 => 0x0D,                         // VK_RETURN
        0x29 => 0x1B,                         // VK_ESCAPE
        0x2A => 0x08,                         // VK_BACK
        0x2B => 0x09,                         // VK_TAB
        0x2C => 0x20,                         // VK_SPACE
        0x2D => 0xBD,                         // VK_OEM_MINUS
        0x2E => 0xBB,                         // VK_OEM_PLUS
        0x2F => 0xDB,                         // VK_OEM_4 '['
        0x30 => 0xDD,                         // VK_OEM_6 ']'
        0x31 | 0x32 => 0xDC,                  // VK_OEM_5 '\' / Non-US '#'
        0x33 => 0xBA,                         // VK_OEM_1 ';'
        0x34 => 0xDE,                         // VK_OEM_7 '\''
        0x35 => 0xC0,                         // VK_OEM_3 '`'
        0x36 => 0xBC,                         // VK_OEM_COMMA
        0x37 => 0xBE,                         // VK_OEM_PERIOD
        0x38 => 0xBF,                         // VK_OEM_2 '/'
        0x39 => 0x14,                         // VK_CAPITAL
        0x3A..=0x45 => 0x70 + (usage - 0x3A), // F1-F12
        0x46 => 0x2C,                         // VK_SNAPSHOT (PrintScreen)
        0x47 => 0x91,                         // VK_SCROLL (ScrollLock)
        0x48 => 0x13,                         // VK_PAUSE
        0x49 => 0x2D,                         // VK_INSERT
        0x4A => 0x24,                         // VK_HOME
        0x4B => 0x21,                         // VK_PRIOR (PageUp)
        0x4C => 0x2E,                         // VK_DELETE
        0x4D => 0x23,                         // VK_END
        0x4E => 0x22,                         // VK_NEXT (PageDown)
        0x4F => 0x27,                         // VK_RIGHT
        0x50 => 0x25,                         // VK_LEFT
        0x51 => 0x28,                         // VK_DOWN
        0x52 => 0x26,                         // VK_UP
        0x53 => 0x90,                         // VK_NUMLOCK
        0x54 => 0x6F,                         // VK_DIVIDE
        0x55 => 0x6A,                         // VK_MULTIPLY
        0x56 => 0x6D,                         // VK_SUBTRACT
        0x57 => 0x6B,                         // VK_ADD
        0x58 => 0x0D,                         // Numpad Enter (VK_RETURN + extended)
        0x59..=0x61 => 0x61 + (usage - 0x59), // VK_NUMPAD1..=VK_NUMPAD9
        0x62 => 0x60,                         // VK_NUMPAD0
        0x63 => 0x6E,                         // VK_DECIMAL
        0x64 => 0xE2,                         // VK_OEM_102
        0x65 => 0x5D,                         // VK_APPS (Context Menu)
        0x67 => 0xBB,                         // KeypadEquals -> VK_OEM_PLUS
        0x68..=0x73 => 0x7C + (usage - 0x68), // VK_F13..=VK_F24
        0x7F => 0xAD,                         // VK_VOLUME_MUTE
        0x80 => 0xAF,                         // VK_VOLUME_UP
        0x81 => 0xAE,                         // VK_VOLUME_DOWN
        0xE0 => 0xA2,                         // VK_LCONTROL
        0xE1 => 0xA0,                         // VK_LSHIFT
        0xE2 => 0xA4,                         // VK_LMENU
        0xE3 => 0x5B,                         // VK_LWIN
        0xE4 => 0xA3,                         // VK_RCONTROL
        0xE5 => 0xA1,                         // VK_RSHIFT
        0xE6 => 0xA5,                         // VK_RMENU
        0xE7 => 0x5C,                         // VK_RWIN
        0xE8 => 0xB3,                         // VK_MEDIA_PLAY_PAUSE
        0xE9 => 0xB0,                         // VK_MEDIA_NEXT_TRACK
        0xEA => 0xB1,                         // VK_MEDIA_PREV_TRACK
        _ => return None,
    };
    Some(vk)
}

/// Maps Apple Magic Keyboard media / consumer HID usages to IOKit `NX_KEYTYPE_*` codes
/// (`<IOKit/hidsystem/ev_keymap.h>`, injected via `NSEventTypeSystemDefined` subtype `8` on macOS).
pub fn macos_media_nx_keytype(usage: u16) -> Option<i32> {
    let nx = match usage {
        0x7F => 7,  // NX_KEYTYPE_MUTE
        0x80 => 0,  // NX_KEYTYPE_SOUND_UP
        0x81 => 1,  // NX_KEYTYPE_SOUND_DOWN
        0xE8 => 16, // NX_KEYTYPE_PLAY
        0xE9 => 17, // NX_KEYTYPE_NEXT
        0xEA => 18, // NX_KEYTYPE_PREVIOUS
        0xEB => 3,  // NX_KEYTYPE_BRIGHTNESS_DOWN
        0xEC => 2,  // NX_KEYTYPE_BRIGHTNESS_UP
        0xED => 14, // NX_KEYTYPE_EJECT
        _ => return None,
    };
    Some(nx)
}

/// Returns whether a Win32 Virtual-Key requires `KEYEVENTF_EXTENDEDKEY` (`0x0001`) so games,
/// DirectX/Unreal/Unity titles, terminals, and RDP distinguish navigation/right-hand keys from Numpad.
pub fn is_windows_extended_vk(vk: u16, hid_usage: u16) -> bool {
    if hid_usage == 0x58 || hid_usage == 0x54 {
        return true;
    }
    matches!(
        vk,
        0x21..=0x28
            | 0x2C
            | 0x2D
            | 0x2E
            | 0x5B
            | 0x5C
            | 0x5D
            | 0x6F
            | 0x90
            | 0xA3
            | 0xA5
            | 0xAD
            | 0xAE
            | 0xAF
            | 0xB0
            | 0xB1
            | 0xB3
    )
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalClipboardFileEntry {
    pub local_path: String,
    pub name: String,
    pub size_bytes: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalClipboardBundle {
    pub kind: String, // "files" | "text" | "image" | "empty"
    pub text: String,
    pub files: Vec<LocalClipboardFileEntry>,
    pub seq: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_png_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_sha256: Option<String>,
}

const CLIPBOARD_PNG_MAGIC: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

#[cfg_attr(not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)), allow(dead_code))]
pub fn sha256_hex_bytes(data: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(data);
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

pub fn is_valid_png_bytes(data: &[u8]) -> bool {
    data.len() >= CLIPBOARD_PNG_MAGIC.len()
        && data.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES
        && data[..8] == CLIPBOARD_PNG_MAGIC
}

#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
fn extract_bitfield_u8(px: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    if bits == 0 || bits > 16 {
        return 0;
    }
    let max_val = (1u32 << bits) - 1;
    let val = (px & mask) >> shift;
    if bits == 8 {
        val as u8
    } else {
        ((val.saturating_mul(255) + (max_val / 2)) / max_val).min(255) as u8
    }
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
struct BoundedVecWriter {
    buf: Vec<u8>,
    max: usize,
}

impl std::io::Write for BoundedVecWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if self.buf.len().saturating_add(data.len()) > self.max {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "PNG exceeds clipboard image cap",
            ));
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
const CLIPBOARD_PNG_DOWNSCALE_FACTORS: &[f64] = &[0.75, 0.5, 0.35, 0.25];

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
fn pack_rgb_if_opaque(rgba: &[u8]) -> Option<Vec<u8>> {
    let pixels = rgba.as_chunks::<4>().0;
    if pixels.iter().any(|px| px[3] < 255) {
        return None;
    }
    let mut rgb = Vec::with_capacity(pixels.len() * 3);
    for px in pixels {
        rgb.extend_from_slice(&px[..3]);
    }
    Some(rgb)
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
fn encode_png_bounded(
    pixels: &[u8],
    width: u32,
    height: u32,
    color_type: png::ColorType,
    compression: png::Compression,
) -> Option<Vec<u8>> {
    let mut bounded = BoundedVecWriter {
        buf: Vec::new(),
        max: kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES,
    };
    {
        let mut enc = png::Encoder::new(&mut bounded, width, height);
        enc.set_color(color_type);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(compression);
        enc.set_filter(png::Filter::Adaptive);
        let mut writer = enc.write_header().ok()?;
        writer.write_image_data(pixels).ok()?;
    }
    Some(bounded.buf)
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
fn downscale_area_u8(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    channels: usize,
) -> Vec<u8> {
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let mut dst = vec![0u8; dw * dh * channels];
    let x_scale = sw as f64 / dw as f64;
    let y_scale = sh as f64 / dh as f64;
    let mut acc = [0.0f64; 4];

    for dy in 0..dh {
        let y0 = dy as f64 * y_scale;
        let y1 = (dy + 1) as f64 * y_scale;
        let sy0 = (y0.floor() as usize).min(sh - 1);
        let sy1 = (y1.ceil() as usize).min(sh);
        for dx in 0..dw {
            let x0 = dx as f64 * x_scale;
            let x1 = (dx + 1) as f64 * x_scale;
            let sx0 = (x0.floor() as usize).min(sw - 1);
            let sx1 = (x1.ceil() as usize).min(sw);
            for v in &mut acc[..channels] {
                *v = 0.0;
            }
            let mut weight_sum = 0.0f64;
            for sy in sy0..sy1 {
                let wy = (y1.min((sy + 1) as f64) - y0.max(sy as f64)).max(0.0);
                let row_off = sy * sw * channels;
                for sx in sx0..sx1 {
                    let wx = (x1.min((sx + 1) as f64) - x0.max(sx as f64)).max(0.0);
                    let w = wx * wy;
                    let s_off = row_off + sx * channels;
                    for c in 0..channels {
                        acc[c] += src[s_off + c] as f64 * w;
                    }
                    weight_sum += w;
                }
            }
            let d_off = (dy * dw + dx) * channels;
            if weight_sum > 0.0 {
                for c in 0..channels {
                    dst[d_off + c] = (acc[c] / weight_sum).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
    }
    dst
}

#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
fn fit_pixels_to_clipboard_png(
    pixels: &[u8],
    width: u32,
    height: u32,
    channels: usize,
) -> Option<Vec<u8>> {
    let color_type = match channels {
        3 => png::ColorType::Rgb,
        4 => png::ColorType::Rgba,
        _ => return None,
    };
    if let Some(buf) =
        encode_png_bounded(pixels, width, height, color_type, png::Compression::Balanced)
    {
        return Some(buf);
    }
    if let Some(buf) =
        encode_png_bounded(pixels, width, height, color_type, png::Compression::High)
    {
        return Some(buf);
    }
    for &scale in CLIPBOARD_PNG_DOWNSCALE_FACTORS {
        let nw = ((f64::from(width) * scale).round() as u32).max(1);
        let nh = ((f64::from(height) * scale).round() as u32).max(1);
        if nw == width && nh == height {
            continue;
        }
        let scaled = downscale_area_u8(pixels, width, height, nw, nh, channels);
        if let Some(buf) =
            encode_png_bounded(&scaled, nw, nh, color_type, png::Compression::Balanced)
        {
            return Some(buf);
        }
        if let Some(buf) = encode_png_bounded(&scaled, nw, nh, color_type, png::Compression::High) {
            return Some(buf);
        }
    }
    None
}

/// Ensures a raw clipboard PNG buffer is a valid PNG fitting within
/// `kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES` (4 MiB). Opaque RGBA PNGs are
/// stripped to RGB, recompressed with `Default`/`Best` + `Adaptive` filtering,
/// and progressively area-downscaled if still oversized.
#[cfg_attr(
    not(any(target_os = "windows", target_os = "macos", target_os = "linux", test)),
    allow(dead_code)
)]
pub(crate) fn fit_clipboard_png_bytes(raw_png: Vec<u8>) -> Option<Vec<u8>> {
    if raw_png.len() < CLIPBOARD_PNG_MAGIC.len() || raw_png[..8] != CLIPBOARD_PNG_MAGIC {
        return None;
    }
    if raw_png.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES {
        return Some(raw_png);
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(&raw_png));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let info = reader.info();
    let width = info.width;
    let height = info.height;
    if width == 0
        || height == 0
        || width > 8192
        || height > 8192
        || u64::from(width) * u64::from(height) > 16_777_216
    {
        return None;
    }
    let buf_len = reader.output_buffer_size()?;
    if buf_len > 64 * 1024 * 1024 {
        return None;
    }
    let mut decoded = vec![0u8; buf_len];
    let out_info = reader.next_frame(&mut decoded).ok()?;
    let src = &decoded[..out_info.buffer_size()];
    let pixel_count = (width as usize).checked_mul(height as usize)?;
    match out_info.color_type {
        png::ColorType::Rgb => {
            if src.len() < pixel_count.checked_mul(3)? {
                return None;
            }
            fit_pixels_to_clipboard_png(&src[..pixel_count * 3], width, height, 3)
        }
        png::ColorType::Rgba => {
            let needed = pixel_count.checked_mul(4)?;
            if src.len() < needed {
                return None;
            }
            let rgba = &src[..needed];
            if let Some(rgb) = pack_rgb_if_opaque(rgba) {
                fit_pixels_to_clipboard_png(&rgb, width, height, 3)
            } else {
                fit_pixels_to_clipboard_png(rgba, width, height, 4)
            }
        }
        png::ColorType::Grayscale => {
            if src.len() < pixel_count {
                return None;
            }
            let mut rgb = Vec::with_capacity(pixel_count * 3);
            for &g in &src[..pixel_count] {
                rgb.extend_from_slice(&[g, g, g]);
            }
            fit_pixels_to_clipboard_png(&rgb, width, height, 3)
        }
        png::ColorType::GrayscaleAlpha => {
            let needed = pixel_count.checked_mul(2)?;
            if src.len() < needed {
                return None;
            }
            let mut rgba = Vec::with_capacity(pixel_count * 4);
            for px in src[..needed].as_chunks::<2>().0 {
                rgba.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
            }
            if let Some(rgb) = pack_rgb_if_opaque(&rgba) {
                fit_pixels_to_clipboard_png(&rgb, width, height, 3)
            } else {
                fit_pixels_to_clipboard_png(&rgba, width, height, 4)
            }
        }
        _ => None,
    }
}

/// Detects clipboard text buffers that actually contain a raw or mojibaked binary PNG stream
/// (e.g., UTF-8/CP1252-decoded `\x89PNG\r\n\x1a\n` or stripped `PNG\r\n\x1a\nIHDR` header),
/// preventing binary payloads from syncing as plain text or suppressing image probing.
pub fn looks_like_binary_png_text(s: &str) -> bool {
    let head = if s.len() > 64 {
        let mut end = 64;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        &s[..end]
    } else {
        s
    };
    let head_no_bom = head.strip_prefix('\u{FEFF}').unwrap_or(head);
    if head_no_bom.starts_with("\u{0089}PNG\r\n")
        || head_no_bom.starts_with("\u{2030}PNG\r\n")
        || head_no_bom.starts_with("\u{FFFD}PNG\r\n")
        || head_no_bom.starts_with("PNG\r\n\x1a\n")
    {
        return true;
    }
    // Raw PNG signature within the first 32 bytes: ordered `PNG` + `\x1a\n` + `IHDR`.
    let bytes = head_no_bom.as_bytes();
    let window = &bytes[..bytes.len().min(32)];
    if let Some(png_pos) = window.windows(3).position(|w| w == b"PNG") {
        let after_png = &window[png_pos + 3..];
        if let Some(sub_pos) = after_png.windows(2).position(|w| w == b"\x1a\n") {
            let after_sub = &after_png[sub_pos + 2..];
            if after_sub.windows(4).any(|w| w == b"IHDR") {
                return true;
            }
        }
    }
    false
}

/// Converts a Windows `CF_DIB` / `CF_DIBV5` memory block (`BITMAPINFOHEADER` / `V4` / `V5`)
/// into a compact lossless PNG (`<= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES`).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn dib_to_png_bytes(dib: &[u8]) -> Option<Vec<u8>> {
    if dib.len() < 40 {
        return None;
    }
    let bi_size = u32::from_le_bytes(dib[0..4].try_into().ok()?) as usize;
    if bi_size < 40 || bi_size > dib.len() {
        return None;
    }
    let raw_w = i32::from_le_bytes(dib[4..8].try_into().ok()?);
    let raw_h = i32::from_le_bytes(dib[8..12].try_into().ok()?);
    if raw_w <= 0 || raw_w > 8192 || raw_h == 0 || raw_h.unsigned_abs() > 8192 {
        return None;
    }
    let width = raw_w as u32;
    let height = raw_h.unsigned_abs();
    let top_down = raw_h < 0;
    if u64::from(width) * u64::from(height) > 16_777_216 {
        return None;
    }
    let planes = u16::from_le_bytes(dib[12..14].try_into().ok()?);
    let bpp = u16::from_le_bytes(dib[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(dib[16..20].try_into().ok()?);
    let clr_used = u32::from_le_bytes(dib[32..36].try_into().ok()?);
    if planes != 1 || !(bpp == 24 || bpp == 32) || clr_used > 256 {
        return None;
    }
    // BI_RGB = 0, BI_BITFIELDS = 3
    if compression != 0 && !(bpp == 32 && compression == 3) {
        return None;
    }
    let palette_bytes = (clr_used as usize) * 4;
    let bitfields_after_hdr = if bi_size == 40 && compression == 3 { 12 } else { 0 };
    let mut pixel_offset = bi_size
        .checked_add(bitfields_after_hdr)?
        .checked_add(palette_bytes)?;
    let row_stride = if bpp == 32 {
        (width as usize).checked_mul(4)?
    } else {
        ((width as usize).checked_mul(3)?.checked_add(3)?) & !3
    };
    let pixel_bytes = row_stride.checked_mul(height as usize)?;
    // Windows GDI appends 12 duplicate bitmask bytes when synthesizing CF_DIBV4 (`bi_size == 108`)
    // or CF_DIBV5 (`bi_size == 124`) with `BI_BITFIELDS` from `CF_BITMAP` / `CF_DIB`.
    if (bi_size == 108 || bi_size == 124)
        && compression == 3
        && clr_used == 0
        && dib.len() >= pixel_offset.checked_add(12)?.checked_add(pixel_bytes)?
        && dib[pixel_offset..pixel_offset + 12] == dib[40..52]
    {
        pixel_offset += 12;
    }
    let needed = pixel_offset.checked_add(pixel_bytes)?;
    if needed > dib.len() {
        return None;
    }

    let (r_mask, g_mask, b_mask, a_mask) = if compression == 3 && dib.len() >= 52 {
        let rm = u32::from_le_bytes(dib[40..44].try_into().ok()?);
        let gm = u32::from_le_bytes(dib[44..48].try_into().ok()?);
        let bm = u32::from_le_bytes(dib[48..52].try_into().ok()?);
        let am = if bi_size >= 56 && dib.len() >= 56 {
            u32::from_le_bytes(dib[52..56].try_into().ok()?)
        } else {
            0
        };
        (rm, gm, bm, am)
    } else {
        (0x00FF_0000, 0x0000_FF00, 0x0000_00FF, 0xFF00_0000)
    };

    let wu = width as usize;
    let hu = height as usize;
    let mut rgba = vec![0u8; wu * hu * 4];
    let mut any_nonzero_alpha = bpp == 24 || (compression == 3 && a_mask == 0);
    for y in 0..hu {
        let src_y = if top_down { y } else { hu - 1 - y };
        let src_row = &dib[pixel_offset + src_y * row_stride..pixel_offset + (src_y + 1) * row_stride];
        let dst_row = &mut rgba[y * wu * 4..(y + 1) * wu * 4];
        if bpp == 24 {
            for x in 0..wu {
                let s = x * 3;
                let d = x * 4;
                dst_row[d] = src_row[s + 2];
                dst_row[d + 1] = src_row[s + 1];
                dst_row[d + 2] = src_row[s];
                dst_row[d + 3] = 255;
            }
        } else if compression == 0 {
            for x in 0..wu {
                let s = x * 4;
                let a = src_row[s + 3];
                if a != 0 {
                    any_nonzero_alpha = true;
                }
                dst_row[s] = src_row[s + 2];
                dst_row[s + 1] = src_row[s + 1];
                dst_row[s + 2] = src_row[s];
                dst_row[s + 3] = a;
            }
        } else {
            for x in 0..wu {
                let s = x * 4;
                let px = u32::from_le_bytes([
                    src_row[s],
                    src_row[s + 1],
                    src_row[s + 2],
                    src_row[s + 3],
                ]);
                let a = if a_mask == 0 {
                    255
                } else {
                    let av = extract_bitfield_u8(px, a_mask);
                    if av != 0 {
                        any_nonzero_alpha = true;
                    }
                    av
                };
                dst_row[s] = extract_bitfield_u8(px, r_mask);
                dst_row[s + 1] = extract_bitfield_u8(px, g_mask);
                dst_row[s + 2] = extract_bitfield_u8(px, b_mask);
                dst_row[s + 3] = a;
            }
        }
    }
    if !any_nonzero_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    if let Some(rgb) = pack_rgb_if_opaque(&rgba) {
        fit_pixels_to_clipboard_png(&rgb, width, height, 3)
    } else {
        fit_pixels_to_clipboard_png(&rgba, width, height, 4)
    }
}

/// Decodes a validated PNG payload (`<= MAX_CLIPBOARD_IMAGE_PNG_BYTES`) into a bottom-up 32bpp
/// `BI_RGB` Windows `CF_DIB` (`BITMAPINFOHEADER` + BGRA pixel array).
#[cfg_attr(not(any(target_os = "windows", test)), allow(dead_code))]
pub fn png_to_dib_bytes(png_bytes: &[u8]) -> Result<Vec<u8>, String> {
    if !is_valid_png_bytes(png_bytes) {
        return Err("INVALID_CLIPBOARD_PNG: invalid PNG header or exceeds max size".into());
    }
    let mut decoder = png::Decoder::new(std::io::Cursor::new(png_bytes));
    decoder.set_transformations(
        png::Transformations::EXPAND | png::Transformations::STRIP_16 | png::Transformations::ALPHA,
    );
    let mut reader = decoder
        .read_info()
        .map_err(|e| format!("PNG_DECODE_FAILED: {e}"))?;
    let info = reader.info();
    let width = info.width;
    let height = info.height;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(format!("CLIPBOARD_IMAGE_DIMS_INVALID: {width}x{height}"));
    }
    if u64::from(width) * u64::from(height) > 16_777_216 {
        return Err(format!("CLIPBOARD_IMAGE_TOO_MANY_PIXELS: {width}x{height}"));
    }
    let buf_len = reader
        .output_buffer_size()
        .ok_or_else(|| "PNG_DECODE_FAILED: unknown output buffer size".to_owned())?;
    if buf_len > 64 * 1024 * 1024 {
        return Err(format!("CLIPBOARD_IMAGE_DECODED_TOO_LARGE: {buf_len} bytes"));
    }
    let mut raw = vec![0u8; buf_len];
    let out_info = reader
        .next_frame(&mut raw)
        .map_err(|e| format!("PNG_DECODE_FAILED: {e}"))?;
    let src = &raw[..out_info.buffer_size()];
    let wu = width as usize;
    let hu = height as usize;
    let image_bytes = wu
        .checked_mul(hu)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "CLIPBOARD_IMAGE_OVERFLOW".to_owned())?;
    let mut dib = Vec::with_capacity(40 + image_bytes);
    dib.extend_from_slice(&40u32.to_le_bytes()); // biSize
    dib.extend_from_slice(&(width as i32).to_le_bytes()); // biWidth
    dib.extend_from_slice(&(height as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
    dib.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib.extend_from_slice(&32u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&0u32.to_le_bytes()); // biCompression (BI_RGB)
    dib.extend_from_slice(&(image_bytes as u32).to_le_bytes()); // biSizeImage
    dib.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    dib.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    dib.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let row_bytes = wu * 4;
    for dst_y in 0..hu {
        let src_y = hu - 1 - dst_y;
        match out_info.color_type {
            png::ColorType::Rgba => {
                let row = &src[src_y * row_bytes..(src_y + 1) * row_bytes];
                for px in row.as_chunks::<4>().0 {
                    dib.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                }
            }
            png::ColorType::Rgb => {
                let r3 = wu * 3;
                let row = &src[src_y * r3..(src_y + 1) * r3];
                for px in row.as_chunks::<3>().0 {
                    dib.extend_from_slice(&[px[2], px[1], px[0], 255]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                let r2 = wu * 2;
                let row = &src[src_y * r2..(src_y + 1) * r2];
                for px in row.as_chunks::<2>().0 {
                    dib.extend_from_slice(&[px[0], px[0], px[0], px[1]]);
                }
            }
            png::ColorType::Grayscale => {
                let row = &src[src_y * wu..(src_y + 1) * wu];
                for &g in row {
                    dib.extend_from_slice(&[g, g, g, 255]);
                }
            }
            other => {
                return Err(format!("PNG_UNSUPPORTED_COLOR_TYPE: {other:?}"));
            }
        }
    }
    Ok(dib)
}

#[derive(Debug, Clone, Copy, Default)]
struct ClipboardSeqTimestampState {
    initialized: bool,
    last_observed_seq: u64,
    updated_at_ms: u64,
}

static CLIPBOARD_SEQ_TS_STATE: std::sync::OnceLock<std::sync::Mutex<ClipboardSeqTimestampState>> =
    std::sync::OnceLock::new();

pub fn now_clipboard_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn clipboard_age_ms(updated_at_ms: u64) -> Option<u64> {
    (updated_at_ms > 0).then(|| now_clipboard_epoch_ms().saturating_sub(updated_at_ms))
}

/// Observes the OS clipboard sequence counter without reading clipboard payload data.
/// The first boot observation seeds `last_observed_seq` with `updated_at_ms = 0` so pre-existing
/// stale clipboard contents are never misreported as freshly copied at process startup.
pub fn observe_clipboard_seq(seq: u64) -> u64 {
    if seq == 0 {
        return 0;
    }
    let store = CLIPBOARD_SEQ_TS_STATE
        .get_or_init(|| std::sync::Mutex::new(ClipboardSeqTimestampState::default()));
    let mut g = store.lock().unwrap_or_else(|e| e.into_inner());
    if !g.initialized {
        g.initialized = true;
        g.last_observed_seq = seq;
        g.updated_at_ms = 0;
        return 0;
    }
    if seq != g.last_observed_seq {
        g.last_observed_seq = seq;
        g.updated_at_ms = now_clipboard_epoch_ms();
    }
    g.updated_at_ms
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub fn stamp_clipboard_write_seq(seq: u64, updated_at_ms: u64) {
    if seq == 0 {
        return;
    }
    let store = CLIPBOARD_SEQ_TS_STATE
        .get_or_init(|| std::sync::Mutex::new(ClipboardSeqTimestampState::default()));
    let mut g = store.lock().unwrap_or_else(|e| e.into_inner());
    g.initialized = true;
    g.last_observed_seq = seq;
    g.updated_at_ms = if updated_at_ms > 0 {
        updated_at_ms
    } else {
        now_clipboard_epoch_ms()
    };
}

/// Lightweight metadata-only clipboard sequence poll (`NSPasteboard.changeCount` on macOS,
/// `GetClipboardSequenceNumber()` on Windows) invoked at startup and periodically in background.
pub fn tick_clipboard_timestamp_watcher() {
    let seq = platform::poll_clipboard_seq_probe();
    if seq != 0 {
        let _ = observe_clipboard_seq(seq);
    }
}

/// Fast non-allocating probe of the host OS clipboard sequence number (`0` when unsupported).
pub fn poll_clipboard_seq_probe() -> u64 {
    platform::poll_clipboard_seq_probe()
}

/// Returns `true` when background clipboard polling can run passively without spawning helper
/// windows or stealing compositor focus (always `true` on macOS/Windows and X11; on Wayland
/// requires `zwlr_data_control_manager_v1` or `ext_data_control_manager_v1`).
pub fn supports_passive_clipboard_poll() -> bool {
    #[cfg(target_os = "linux")]
    {
        platform::supports_passive_clipboard_poll()
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LocalDropTargetHint {
    pub target_kind: String,
    pub target_dir: Option<String>,
    pub display_label: String,
    pub prefer_clipboard_paste: bool,
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux", test))]
pub fn build_clipboard_file_entries(
    raw_paths: &[String],
    max_entries: usize,
) -> Vec<LocalClipboardFileEntry> {
    let mut seen = std::collections::HashSet::new();
    let mut entries = Vec::new();
    for raw in raw_paths {
        let trimmed = raw.trim();
        if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
            continue;
        }
        let path = std::path::Path::new(trimmed);
        let Ok(meta) = std::fs::metadata(path) else {
            continue;
        };
        let is_dir = meta.is_dir();
        let size_bytes = if is_dir { 0 } else { meta.len() };
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(trimmed)
            .to_owned();
        entries.push(LocalClipboardFileEntry {
            local_path: trimmed.to_owned(),
            name,
            size_bytes,
            is_dir,
        });
        if entries.len() >= max_entries {
            break;
        }
    }
    entries
}

#[cfg(any(target_os = "linux", test))]
pub fn percent_decode_uri_path(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
struct TestClipboardSlot {
    text: String,
    files: Vec<LocalClipboardFileEntry>,
    image_png: Option<Vec<u8>>,
    seq: u64,
    updated_at_ms: u64,
    forced_err: Option<String>,
}

#[cfg(test)]
fn test_clipboard_store() -> &'static std::sync::Mutex<TestClipboardSlot> {
    static STORE: std::sync::OnceLock<std::sync::Mutex<TestClipboardSlot>> =
        std::sync::OnceLock::new();
    STORE.get_or_init(|| {
        std::sync::Mutex::new(TestClipboardSlot {
            text: String::new(),
            files: Vec::new(),
            image_png: None,
            seq: 0,
            updated_at_ms: 0,
            forced_err: None,
        })
    })
}

#[cfg(test)]
pub fn test_clipboard_get() -> Result<String, String> {
    let g = test_clipboard_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ref err) = g.forced_err {
        return Err(err.clone());
    }
    Ok(g.text.clone())
}

#[cfg(test)]
pub fn test_clipboard_set(text: &str) -> Result<(), String> {
    let mut g = test_clipboard_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ref err) = g.forced_err {
        return Err(err.clone());
    }
    g.text = text.to_owned();
    g.files.clear();
    g.image_png = None;
    g.seq = g.seq.saturating_add(1).max(1);
    g.updated_at_ms = now_clipboard_epoch_ms();
    stamp_clipboard_write_seq(g.seq, g.updated_at_ms);
    Ok(())
}

#[cfg(test)]
pub fn test_clipboard_get_bundle() -> Result<LocalClipboardBundle, String> {
    test_clipboard_get_bundle_ex(true)
}

#[cfg(test)]
pub fn test_clipboard_get_bundle_ex(include_files: bool) -> Result<LocalClipboardBundle, String> {
    let g = test_clipboard_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ref err) = g.forced_err {
        return Err(err.clone());
    }
    let updated_at_ms = g.updated_at_ms;
    let age_ms = clipboard_age_ms(updated_at_ms);
    if include_files && !g.files.is_empty() {
        Ok(LocalClipboardBundle {
            kind: "files".into(),
            text: String::new(),
            files: g.files.clone(),
            seq: g.seq,
            updated_at_ms,
            age_ms,
            image_png_base64: None,
            image_sha256: None,
        })
    } else if !g.text.is_empty() {
        Ok(LocalClipboardBundle {
            kind: "text".into(),
            text: g.text.clone(),
            files: Vec::new(),
            seq: g.seq,
            updated_at_ms,
            age_ms,
            image_png_base64: None,
            image_sha256: None,
        })
    } else if let Some(ref png) = g.image_png {
        Ok(LocalClipboardBundle {
            kind: "image".into(),
            text: String::new(),
            files: Vec::new(),
            seq: g.seq,
            updated_at_ms,
            age_ms,
            image_png_base64: Some(kuku_remote::base64_encode(png)),
            image_sha256: Some(sha256_hex_bytes(png)),
        })
    } else {
        Ok(LocalClipboardBundle {
            kind: "empty".into(),
            text: String::new(),
            files: Vec::new(),
            seq: g.seq,
            updated_at_ms,
            age_ms,
            image_png_base64: None,
            image_sha256: None,
        })
    }
}

#[cfg(test)]
pub fn test_clipboard_set_files(paths: &[String]) -> Result<u64, String> {
    let mut g = test_clipboard_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ref err) = g.forced_err {
        return Err(err.clone());
    }
    let entries = build_clipboard_file_entries(paths, 64);
    if entries.is_empty() {
        return Err("NO_VALID_CLIPBOARD_FILES: no existing local paths to stage".into());
    }
    g.files = entries;
    g.text.clear();
    g.image_png = None;
    g.seq = g.seq.saturating_add(1).max(1);
    g.updated_at_ms = now_clipboard_epoch_ms();
    stamp_clipboard_write_seq(g.seq, g.updated_at_ms);
    Ok(g.seq)
}

#[cfg(test)]
pub fn test_clipboard_set_image(png_bytes: &[u8]) -> Result<u64, String> {
    if !is_valid_png_bytes(png_bytes) {
        return Err("INVALID_CLIPBOARD_PNG: invalid PNG header or exceeds max size".into());
    }
    let mut g = test_clipboard_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(ref err) = g.forced_err {
        return Err(err.clone());
    }
    g.image_png = Some(png_bytes.to_vec());
    g.text.clear();
    g.files.clear();
    g.seq = g.seq.saturating_add(1).max(1);
    g.updated_at_ms = now_clipboard_epoch_ms();
    stamp_clipboard_write_seq(g.seq, g.updated_at_ms);
    Ok(g.seq)
}

#[cfg(all(test, feature = "role-agent"))]
pub fn set_test_clipboard_forced_error(err: Option<String>) {
    let mut g = test_clipboard_store()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    g.forced_err = err;
}

// ============================================================================
#[cfg(target_os = "macos")]
#[path = "desktop_host_macos.rs"]
mod platform;

#[cfg(target_os = "windows")]
#[path = "desktop_host_windows.rs"]
pub mod platform;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
#[path = "desktop_host_linux.rs"]
pub mod platform;

pub use platform::{
    core_capture_input_permissions, create_virtual_display, current_cursor_shape, dispatch_input,
    ensure_capture_started, ensure_headless_virtual_display_if_needed, get_clipboard,
    init_process_dpi_awareness, inspect_active_file_drag, inspect_ui_tree,
    is_virtual_display_ready, latest_capture_seq, latest_h264_seq, list_monitor_display_modes,
    list_monitors, monitor_topology_epoch, open_files_and_folders_privacy_settings,
    permission_status, prepare_virtual_display_driver, prepare_virtual_display_driver_with_preset,
    query_session_lock_state,
    read_local_clipboard_bundle, read_local_clipboard_bundle_ex, release_all_modifiers,
    release_single_instance_mutex, remove_virtual_display, request_h264_keyframe,
    request_permission, resolve_drop_target_at, restore_all_display_resolutions, send_key_combo,
    set_capture_fps, set_clipboard, set_h264_bitrate, set_h264_mode, set_hevc_mode,
    set_max_height, set_monitor_display_resolution,
    start_native_outbound_file_drag, startup_recover_host_cursor_cloak, stop_capture,
    supports_host_cursor_cloak, sync_host_power_keepawake, take_captured_audio, take_captured_h264,
    take_captured_rgba, take_captured_video, try_acquire_single_instance_or_signal_existing,
    virtual_display_host_status, wake_capture, write_local_clipboard_files,
    write_local_clipboard_image,
};

/// Queries the current cursor shape scoped to `target_id` on Windows (preventing cross-monitor
/// smart-relative false triggers) or delegates to `current_cursor_shape()` on non-Windows hosts.
pub fn current_cursor_shape_for_target(target_id: &str) -> kuku_proto::CursorShapeSync {
    #[cfg(target_os = "windows")]
    {
        platform::current_cursor_shape_for_target(target_id)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_id;
        current_cursor_shape()
    }
}

/// Wakes a specific capture target (`target_id`) on Windows when its worker is still warm, or
/// wakes the platform capture loop unconditionally on non-Windows targets.
pub fn wake_capture_for_target(target_id: &str, wake_fps: u32) -> bool {
    #[cfg(target_os = "windows")]
    {
        platform::wake_capture_for_target(target_id, wake_fps)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_id;
        wake_capture(wake_fps);
        true
    }
}

/// Performs verified OS lockscreen / pre-login password-field probe (`None`) or submission
/// (`Some(secret)`). Returns `false` when unlocked, unverified, or unsupported.
pub fn desktop_unlock_password_field(password: Option<&str>) -> bool {
    platform::unlock_password_field(password)
}

#[cfg(target_os = "macos")]
pub use self::platform::{
    activate_app_foreground, clear_local_event_suppression, has_any_active_capture_stream,
    peek_lazy_idle_rgba, peek_lazy_idle_rgba_into, set_h264_quality_bounds,
    start_relative_mouse_monitor, stop_relative_mouse_monitor, take_captured_video_with_dirty,
    take_user_stopped_capture,
};

/// Triggers at most one macOS Screen Recording TCC registration/prompt per process without
/// opening System Settings; no-op on non-macOS platforms.
pub fn request_screen_capture_tcc_once() {
    #[cfg(target_os = "macos")]
    {
        platform::request_screen_capture_tcc_once();
    }
}

/// Logs macOS bundle location, TCC preflight state, and codesign summary on a background thread;
/// no-op on non-macOS platforms.
pub fn log_macos_tcc_boot_diagnostics() {
    #[cfg(target_os = "macos")]
    {
        platform::log_macos_tcc_boot_diagnostics();
    }
}

/// Explicitly resets macOS ScreenCapture & Accessibility TCC grants for `com.kukuvm.remote`,
/// clears cached probe state, re-prompts, and opens System Settings.
/// Must ONLY be called after an explicit user click (`macos_tcc_reset`).
pub fn reset_macos_tcc_permissions() -> Result<DesktopPermissionStatus, String> {
    #[cfg(target_os = "macos")]
    {
        platform::reset_macos_tcc_permissions()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err("unsupported platform".to_owned())
    }
}

/// Registers the macOS Carbon global disconnect hotkey slot (`id = 2`, distinct from Boss Key
/// `id = 1`, works without Accessibility permission); returns `false` on non-macOS platforms.
pub fn register_macos_disconnect_hotkey(
    keycode: u32,
    mods: u32,
    cb: extern "C" fn(),
) -> bool {
    #[cfg(target_os = "macos")]
    {
        platform::register_disconnect_hotkey(keycode, mods, cb)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (keycode, mods, cb);
        false
    }
}

/// Unregisters the macOS Carbon global disconnect hotkey slot (`id = 2`); no-op on non-macOS.
pub fn unregister_macos_disconnect_hotkey() {
    #[cfg(target_os = "macos")]
    {
        platform::unregister_disconnect_hotkey();
    }
}

pub fn pause_capture_on_disconnect() {
    #[cfg(target_os = "linux")]
    {
        platform::pause_capture_on_disconnect();
    }
    #[cfg(not(target_os = "linux"))]
    {
        stop_capture();
    }
}

pub fn shutdown_linux_portal_session() {
    #[cfg(target_os = "linux")]
    {
        crate::linux::pipewire_capture::shutdown_portal_session();
    }
}

pub fn linux_desktop_has_capture_capability() -> bool {
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        platform::linux_desktop_has_capture_capability()
    }
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    {
        true
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CursorCloakReasons {
    explicit: bool,
    blackout: bool,
    effective_applied: bool,
}

impl CursorCloakReasons {
    #[inline]
    fn want(self) -> bool {
        self.explicit || self.blackout
    }

    #[cfg(test)]
    fn apply_with<F>(
        &mut self,
        op: CursorCloakOp,
        target_id: &str,
        mut apply_platform: F,
    ) -> Result<(), String>
    where
        F: FnMut(&str, bool) -> Result<(), String>,
    {
        match op {
            CursorCloakOp::Explicit(hidden) => {
                if target_id.eq_ignore_ascii_case("all") && !hidden {
                    self.explicit = false;
                    self.blackout = false;
                    let res = apply_platform("all", false);
                    if res.is_ok() {
                        self.effective_applied = false;
                    }
                    return res;
                }
                if hidden {
                    let prev_explicit = self.explicit;
                    self.explicit = true;
                    match apply_platform(target_id, true) {
                        Ok(()) => {
                            self.effective_applied = true;
                            Ok(())
                        }
                        Err(e) => {
                            self.explicit = prev_explicit;
                            Err(e)
                        }
                    }
                } else {
                    // Explicit user request to unhide overrides active blackout cloak for this
                    // session while leaving blackout itself active.
                    self.explicit = false;
                    self.blackout = false;
                    let res = apply_platform(target_id, false);
                    if res.is_ok() {
                        self.effective_applied = false;
                    }
                    res
                }
            }
            CursorCloakOp::Blackout(enabled) => {
                let prev_blackout = self.blackout;
                self.blackout = enabled;
                let want = self.want();
                if want != self.effective_applied {
                    match apply_platform("all", want) {
                        Ok(()) => {
                            self.effective_applied = want;
                        }
                        Err(_) if enabled && !self.effective_applied => {
                            self.blackout = prev_blackout;
                        }
                        Err(_) => {}
                    }
                }
                Ok(())
            }
            CursorCloakOp::ForceClearAll => {
                self.explicit = false;
                self.blackout = false;
                let _ = apply_platform("all", false);
                self.effective_applied = false;
                Ok(())
            }
        }
    }
}

#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CursorCloakOp {
    Explicit(bool),
    Blackout(bool),
    ForceClearAll,
}

static CURSOR_CLOAK_REASONS: std::sync::OnceLock<std::sync::Mutex<CursorCloakReasons>> =
    std::sync::OnceLock::new();

fn cursor_cloak_reasons() -> &'static std::sync::Mutex<CursorCloakReasons> {
    CURSOR_CLOAK_REASONS.get_or_init(|| std::sync::Mutex::new(CursorCloakReasons::default()))
}

pub fn set_host_cursor_hidden(target_id: &str, hidden: bool) -> Result<(), String> {
    let mut state = cursor_cloak_reasons()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if target_id.eq_ignore_ascii_case("all") && !hidden {
        state.explicit = false;
        state.blackout = false;
        let res = platform::set_host_cursor_hidden("all", false);
        if res.is_ok() {
            state.effective_applied = false;
        }
        return res;
    }
    if hidden {
        let prev_explicit = state.explicit;
        state.explicit = true;
        match platform::set_host_cursor_hidden(target_id, true) {
            Ok(()) => {
                state.effective_applied = true;
                Ok(())
            }
            Err(e) => {
                state.explicit = prev_explicit;
                Err(e)
            }
        }
    } else {
        // Explicit user request to unhide reveals the host cursor even when blackout is active,
        // without turning off blackout itself.
        state.explicit = false;
        state.blackout = false;
        let res = platform::set_host_cursor_hidden(target_id, false);
        if res.is_ok() {
            state.effective_applied = false;
        }
        res
    }
}

pub(crate) fn set_blackout_cursor_cloak(enabled: bool) {
    let mut state = cursor_cloak_reasons()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev_blackout = state.blackout;
    state.blackout = enabled;
    let want = state.want();
    if want != state.effective_applied {
        match platform::set_host_cursor_hidden("all", want) {
            Ok(()) => {
                state.effective_applied = want;
            }
            Err(_) if enabled && !state.effective_applied => {
                state.blackout = prev_blackout;
            }
            Err(_) => {}
        }
    }
}

#[cfg(any(target_os = "windows", target_os = "macos"))]
pub(crate) fn force_clear_all_cursor_cloak() {
    let mut state = cursor_cloak_reasons()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    state.explicit = false;
    state.blackout = false;
    let _ = platform::set_host_cursor_hidden("all", false);
    state.effective_applied = false;
}

pub fn set_privacy_blackout(enabled: bool) -> Result<(), String> {
    platform::set_privacy_blackout(enabled)?;
    #[cfg(target_os = "windows")]
    if !enabled {
        // Windows blackout enable transitions cloak asynchronously inside the curtain thread once
        // affinity is verified (avoiding races on RDP/unsupported hosts); disable is immediate.
        set_blackout_cursor_cloak(false);
    }
    #[cfg(not(target_os = "windows"))]
    {
        set_blackout_cursor_cloak(enabled);
    }
    Ok(())
}

/// Registers a callback invoked when the host privacy curtain is dismissed locally via
/// the hardware emergency escape hotkey (`Ctrl+Alt+Shift+B` or `Ctrl+Alt+Delete` on Linux).
pub fn register_privacy_emergency_exit_callback<F>(cb: F)
where
    F: Fn() + Send + Sync + 'static,
{
    #[cfg(target_os = "linux")]
    platform::register_privacy_emergency_exit_callback(std::sync::Arc::new(cb));
    #[cfg(not(target_os = "linux"))]
    let _ = cb;
}

/// Returns and clears whether the privacy curtain was dismissed locally via the emergency
/// escape hotkey since the last poll or `set_privacy_blackout(true)` call.
pub fn take_privacy_emergency_exited() -> bool {
    #[cfg(target_os = "linux")]
    {
        platform::take_privacy_emergency_exited()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
pub use platform::sync_controller_app_nap_keepawake;

#[cfg(target_os = "windows")]
pub use platform::{
    UacBoundCaptureState, UacHelperCaptureOutcome, bind_fresh_thread_to_active_input_desktop,
    capture_monitor_rgba_now, capture_rebind_epoch, dispatch_input_on_bound_desktop,
    dispatch_key_combo_on_bound_desktop,
    apply_firewall_rules_elevated_direct, ensure_windows_firewall_rules_if_elevated,
    exclude_hwnd_from_capture, set_win_window_rounded_corners,
    has_active_remote_session_flag, init_worker_dpi_and_timer, is_process_elevated,
    is_screen_off_virtual_takeover_active, last_capture_tenths_ms_for, latest_capture_seq_for,
    latest_captured_rgba_arc, latest_gpu_move_hint_for, mark_system_desktop_worker_mode,
    query_active_input_desktop_name,
    recycle_rgba_arc, register_frame_notify, restore_auto_virtual_display_if_active,
};

#[cfg(target_os = "linux")]
pub use platform::{
    is_screen_capture_granted_fast, latest_captured_rgba_arc, recycle_rgba_arc,
    register_frame_notify,
};
#[cfg(target_os = "linux")]
pub(crate) use platform::{notify_capture_worker, take_pooled_rgba_vec};

/// Returns `true` when `monitor` is a session virtual display created or adopted by KuKu Remote
/// (rather than a pre-existing permanent third-party virtual display on Windows that KuKu did not
/// create and must not detach).
pub fn is_managed_virtual_monitor(monitor: &DesktopMonitorInfo) -> bool {
    #[cfg(target_os = "windows")]
    {
        platform::is_managed_virtual_monitor(monitor)
    }
    #[cfg(not(target_os = "windows"))]
    {
        monitor.is_virtual
    }
}

/// Cleans up any orphaned KuKu-managed virtual display left over from a prior ungraceful exit on
/// Windows hosts that have at least one real physical display attached.
pub fn cleanup_orphaned_kuku_virtual_displays_on_startup() {
    #[cfg(all(target_os = "windows", not(test)))]
    platform::cleanup_orphaned_kuku_virtual_displays_on_startup();
}

/// Signals background desktop capture/audio/privacy threads to exit and release OS resources
/// before process teardown so exits never leave displays dimmed, input grabbed, or COM active.
pub fn shutdown_for_process_exit() {
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    platform::shutdown_for_process_exit();
}

/// Enables cross-integrity (`Medium-IL explorer.exe` -> `High-IL requireAdministrator`) native file
/// drag-and-drop on a Win32 `HWND` via `ChangeWindowMessageFilterEx` + `DragAcceptFiles` +
/// `WM_DROPFILES` interception (`Issue #2`). Clean no-op on non-Windows targets.
pub fn enable_window_uipi_file_drop<F>(hwnd_isize: isize, on_files_dropped: F)
where
    F: Fn(Vec<String>, i32, i32) + Send + Sync + 'static,
{
    #[cfg(target_os = "windows")]
    {
        platform::enable_window_uipi_file_drop_impl(
            hwnd_isize,
            std::sync::Arc::new(on_files_dropped),
        );
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (hwnd_isize, on_files_dropped);
    }
}

#[cfg(any(not(any(target_os = "android", target_os = "ios")), test))]
#[derive(Debug, Clone, Copy)]
pub struct HostGuardWorkRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[cfg(any(not(any(target_os = "android", target_os = "ios")), test))]
pub fn compute_host_guard_dodge_pos(
    work: HostGuardWorkRect,
    cur_pos: (i32, i32),
    win_size: (i32, i32),
    ptr: (i32, i32),
) -> (i32, i32) {
    let (cur_x, cur_y) = cur_pos;
    let win_w = win_size.0.max(80);
    let win_h = win_size.1.max(24);
    let (ptr_x, ptr_y) = ptr;
    let hits_ptr = |x: i32, y: i32| -> bool {
        ptr_x >= x - 8 && ptr_x <= x + win_w + 8 && ptr_y >= y - 8 && ptr_y <= y + win_h + 8
    };

    let min_x = work.left + 16;
    let max_x = (work.right - win_w - 16).max(min_x);
    let min_y = work.top + 12;
    let max_y = (work.bottom - win_h - 16).max(min_y);
    let mid_y = work.top + (work.bottom - work.top) / 2;

    let keep_x = cur_x.clamp(min_x, max_x);
    let keep_y = cur_y.clamp(min_y, max_y);

    // Candidate 1 / 2: prefer sidestepping up back toward home when already pushed below top row;
    // otherwise sidestep locally below cursor while staying in the upper half.
    let down_y = ptr_y
        .saturating_add(24)
        .max(cur_y.saturating_add(win_h).saturating_add(16));
    let up_y = ptr_y
        .saturating_sub(win_h)
        .saturating_sub(24)
        .min(cur_y.saturating_sub(win_h).saturating_sub(16));
    if cur_y > work.top + 80 && up_y >= min_y && !hits_ptr(keep_x, up_y) {
        return (keep_x, up_y);
    }
    if down_y <= max_y && down_y <= mid_y && !hits_ptr(keep_x, down_y) {
        return (keep_x, down_y);
    }
    if up_y >= min_y && !hits_ptr(keep_x, up_y) {
        return (keep_x, up_y);
    }

    // Candidate 3: horizontal sidestep left on the same top row (never drops to bottom-right).
    let left_x = cur_x.saturating_sub(win_w).saturating_sub(24).max(min_x);
    if !hits_ptr(left_x, keep_y) {
        return (left_x, keep_y);
    }

    // Candidate 4: horizontal sidestep right on the same row.
    let right_x = cur_x.saturating_add(win_w).saturating_add(24).min(max_x);
    if !hits_ptr(right_x, keep_y) {
        return (right_x, keep_y);
    }

    // Fallback for tiny displays only.
    if cur_y + win_h / 2 >= mid_y {
        (keep_x, (work.top + 44).clamp(min_y, max_y))
    } else {
        (keep_x, max_y)
    }
}

/// Clears any temporary remote-pointer dodge state for `host-guard-banner` across desktop hosts.
pub fn clear_host_guard_dodge_state() {
    #[cfg(target_os = "windows")]
    platform::clear_host_guard_dodge_state();
    #[cfg(target_os = "macos")]
    platform::clear_host_guard_dodge_state();
    #[cfg(target_os = "linux")]
    platform::clear_host_guard_dodge_state();
}

#[cfg(target_os = "linux")]
pub fn register_linux_host_guard_dodge_hook<F>(cb: F)
where
    F: Fn(i32, i32) + Send + Sync + 'static,
{
    platform::register_linux_host_guard_dodge_hook(std::sync::Arc::new(cb));
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn build_windows_relaunch_elevated_args(
    data_dir: Option<&std::path::Path>,
    is_portable: bool,
) -> String {
    let mut parts = vec!["--relaunch-elevated".to_owned()];
    if is_portable {
        parts.push("--portable".to_owned());
    }
    if let Some(dir) = data_dir {
        let raw = dir.to_string_lossy();
        let trimmed = raw.trim();
        let clean = if trimmed.len() > 3 {
            trimmed.trim_end_matches('\\')
        } else {
            trimmed
        };
        if !clean.is_empty() && !clean.contains(['"', '\r', '\n']) {
            parts.push("--data-dir".to_owned());
            parts.push(format!("\"{clean}\""));
        }
    }
    parts.join(" ")
}

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) struct WinClonedTopologySnapshot {
    pub attached_total: usize,
    pub attached_real_physical: usize,
    pub attached_basic_display: usize,
    pub attached_virtual: usize,
    pub attached_kuku_managed_virtual: usize,
    pub headless_virtual_display_enabled: bool,
    pub ccd_cloned_with_virtual_target: bool,
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn should_uncollapse_cloned_win_virtual_display(
    enum_monitor_count: usize,
    snap: WinClonedTopologySnapshot,
) -> bool {
    if enum_monitor_count != 1 {
        return false;
    }
    let has_kuku_managed_virtual_attached = snap.attached_kuku_managed_virtual > 0;
    let is_headless_basic_plus_virtual = snap.headless_virtual_display_enabled
        && snap.attached_basic_display > 0
        && snap.attached_real_physical == 0
        && snap.attached_virtual > 0;
    if !has_kuku_managed_virtual_attached && !is_headless_basic_plus_virtual {
        return false;
    }
    snap.attached_total >= 2 || snap.ccd_cloned_with_virtual_target
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn ccd_paths_share_source_with_virtual_target(paths: &[(u32, i32, u32, u32)]) -> bool {
    const DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED: u32 = 16;
    const DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL: u32 = 17;

    let mut groups: std::collections::HashMap<(u32, i32, u32), (usize, bool)> =
        std::collections::HashMap::with_capacity(paths.len());
    for &(adapter_low, adapter_high, source_id, output_technology) in paths {
        let is_virtual_target = matches!(
            output_technology,
            DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_WIRED
                | DISPLAYCONFIG_OUTPUT_TECHNOLOGY_INDIRECT_VIRTUAL
        );
        let entry = groups
            .entry((adapter_low, adapter_high, source_id))
            .or_insert((0, false));
        entry.0 += 1;
        entry.1 |= is_virtual_target;
    }
    groups
        .into_values()
        .any(|(count, has_virtual_target)| count >= 2 && has_virtual_target)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_cursor_mask_classifier_distinguishes_blank_ibeam_resize_and_crosshair() {
        let blank = vec![false; 32 * 32];
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 0, 0, &blank),
            kuku_proto::CursorShapeKind::Hidden
        );

        // Tall thin-stem I-beam (`32x32`, top/bottom serifs `x=11..=19`, vertical stem `x=15`, `y=6..=25`)
        let mut ibeam = vec![false; 32 * 32];
        for x in 11..=19 {
            ibeam[6 * 32 + x] = true;
            ibeam[25 * 32 + x] = true;
        }
        for y in 6..=25 {
            ibeam[y * 32 + 15] = true;
        }
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 15, 15, &ibeam),
            kuku_proto::CursorShapeKind::Text
        );

        // Horizontal resize arrow (`<-->`, `x=6..=25`, `y=14..=17`)
        let mut ew = vec![false; 32 * 32];
        for y in 14..=17 {
            for x in 6..=25 {
                ew[y * 32 + x] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 15, 15, &ew),
            kuku_proto::CursorShapeKind::EwResize
        );

        // Centered `+` crosshair (`x=8..=24` at `y=16`, `y=8..=24` at `x=16`)
        let mut cross = vec![false; 32 * 32];
        for k in 8..=24 {
            cross[16 * 32 + k] = true;
            cross[k * 32 + 16] = true;
        }
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 16, 16, &cross),
            kuku_proto::CursorShapeKind::Crosshair
        );
    }

    #[test]
    fn custom_cursor_classifier_handles_hidpi_outlined_ibeam_and_aero_resize_arrows() {
        // 200% DPI outlined I-beam (`64x64`, `bw=15`, `bh=32`, 6px outlined stem = 40%..48% width)
        let mut ibeam_hidpi = vec![false; 64 * 64];
        for y in [16usize, 17, 18, 45, 46, 47] {
            for x in 24..=38 {
                ibeam_hidpi[y * 64 + x] = true;
            }
        }
        for y in 16..=47 {
            for x in 28..=34 {
                ibeam_hidpi[y * 64 + x] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(64, 64, 31, 31, &ibeam_hidpi),
            kuku_proto::CursorShapeKind::Text
        );

        // Chunky Aero horizontal resize arrow (`<-->`, `bw=21`, `bh=15`, ratio 1.40 < 1.45)
        let mut aero_ew = vec![false; 32 * 32];
        // Horizontal shaft: y=15..=17, x=5..=25
        for y in 15..=17 {
            for x in 5..=25 {
                aero_ew[y * 32 + x] = true;
            }
        }
        // Left & right arrowheads widening to y=9..=23
        for d in 0..=7usize {
            let x_l = 5 + d;
            let x_r = 25 - d;
            for y in (16 - d)..=(16 + d) {
                aero_ew[y * 32 + x_l] = true;
                aero_ew[y * 32 + x_r] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 15, 16, &aero_ew),
            kuku_proto::CursorShapeKind::EwResize
        );

        // Chunky Aero vertical resize arrow (`^v`, `bw=15`, `bh=21`, pointed tips at top & bottom)
        let mut aero_ns = vec![false; 32 * 32];
        for y in 5..=25 {
            for x in 15..=17 {
                aero_ns[y * 32 + x] = true;
            }
        }
        for d in 0..=7usize {
            let y_t = 5 + d;
            let y_b = 25 - d;
            for x in (16 - d)..=(16 + d) {
                aero_ns[y_t * 32 + x] = true;
                aero_ns[y_b * 32 + x] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 16, 15, &aero_ns),
            kuku_proto::CursorShapeKind::NsResize
        );

        // ARGB shadow stripping keeps opaque glyph (alpha=255) and drops soft Aero shadow (alpha=64)
        let argb = vec![0x0000_0000, 0x4000_0000, 0xFF00_0000];
        assert_eq!(build_argb_cursor_visibility_mask(&argb), vec![false, false, true]);
        // Translucent-only cursor falls back to alpha >= 24
        let translucent = vec![0x0800_0000, 0x30FF_FFFF];
        assert_eq!(build_argb_cursor_visibility_mask(&translucent), vec![false, true]);
    }

    #[test]
    fn custom_cursor_classifier_handles_125_dpi_outlined_ibeam_pointed_ns_and_chromium_splitters() {
        // 1. 125% DPI (`40x40`) outlined I-beam (`bw = 9`, `bh = 22`, `stem = 5`, wide flat serifs)
        let mut ibeam_125 = vec![false; 40 * 40];
        // Top & bottom flat serifs (`x = 15..=23`, `bw = 9`; outer tip rows beveled to `x = 16..=22` = 7px = `bw - 2`)
        for x in 16..=22 {
            ibeam_125[9 * 40 + x] = true;
            ibeam_125[30 * 40 + x] = true;
        }
        for y in [10usize, 11, 28, 29] {
            for x in 15..=23 {
                ibeam_125[y * 40 + x] = true;
            }
        }
        // 5px outlined vertical stem (`x = 17..=21`)
        for y in 10..=29 {
            for x in 17..=21 {
                ibeam_125[y * 40 + x] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(40, 40, 19, 20, &ibeam_125),
            kuku_proto::CursorShapeKind::Text
        );

        // 2. Pointed `40x40` vertical double-arrow (`tip = 2px`, wide barbs `bw = 10`, narrow 4px shaft)
        let mut ns_125 = vec![false; 40 * 40];
        // Vertical shaft (`x = 18..=21` = 4px, `y = 9..=30` = 22px)
        for y in 9..=30 {
            for x in 18..=21 {
                ns_125[y * 40 + x] = true;
            }
        }
        // Top & bottom pointed triangles (`d = 0` -> `x = 19..=20` = 2px tip, flaring to `d = 4` -> `x = 15..=24` = 10px barbs)
        for d in 0..=4usize {
            let yt = 9 + d;
            let yb = 30 - d;
            for x in (19 - d)..=(20 + d) {
                ns_125[yt * 40 + x] = true;
                ns_125[yb * 40 + x] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(40, 40, 19, 19, &ns_125),
            kuku_proto::CursorShapeKind::NsResize
        );

        // 3. Chromium / Electron / WebView2 `col-resize` (`<||>`, near-square `bw = 19`, `bh = 19`, sparse)
        let mut col_split = vec![false; 32 * 32];
        // Full-height double vertical bar `||` at `x = 14, 15` and `x = 17, 18` (`y = 6..=24`)
        for y in 6..=24 {
            for x in [14usize, 15, 17, 18] {
                col_split[y * 32 + x] = true;
            }
        }
        // Left/right horizontal shafts (`y = 15`) and arrowheads (`x = 7..=10` and `x = 22..=25`)
        for x in 7..=13 {
            col_split[15 * 32 + x] = true;
        }
        for x in 19..=25 {
            col_split[15 * 32 + x] = true;
        }
        for d in 0..=3usize {
            let xl = 7 + d;
            let xr = 25 - d;
            for y in (15 - d)..=(15 + d) {
                col_split[y * 32 + xl] = true;
                col_split[y * 32 + xr] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 16, 15, &col_split),
            kuku_proto::CursorShapeKind::EwResize
        );

        // 4. Chromium / Electron / WebView2 `row-resize` (`^/==/v`, near-square `bw = 19`, `bh = 19`, sparse)
        let mut row_split = vec![false; 32 * 32];
        for x in 6..=24 {
            for y in [14usize, 15, 17, 18] {
                row_split[y * 32 + x] = true;
            }
        }
        for y in 7..=13 {
            row_split[y * 32 + 15] = true;
        }
        for y in 19..=25 {
            row_split[y * 32 + 15] = true;
        }
        for d in 0..=3usize {
            let yt = 7 + d;
            let yb = 25 - d;
            for x in (15 - d)..=(15 + d) {
                row_split[yt * 32 + x] = true;
                row_split[yb * 32 + x] = true;
            }
        }
        assert_eq!(
            classify_custom_cursor_mask(32, 32, 15, 16, &row_split),
            kuku_proto::CursorShapeKind::NsResize
        );
    }

    #[test]
    fn windows_cursor_poll_action_classifies_headless_and_suppressed_cursors() {
        // Headless Windows PC with no physical mouse (`flags == 0`, valid `h_cursor`): must classify!
        assert_eq!(
            resolve_win_cursor_poll_action(0, true, false, false, false),
            WinCursorPollAction::ClassifyHandle
        );
        // `CURSOR_SUPPRESSED` (`0x2`, touch/VDD/no-mouse): must classify even if capture flagged embedded!
        assert_eq!(
            resolve_win_cursor_poll_action(0x2, true, false, true, false),
            WinCursorPollAction::ClassifyHandle
        );
        // Visible OS cursor baked into DXGI texture (uncloaked): must use EmbeddedInVideo (avoid double cursor)
        assert_eq!(
            resolve_win_cursor_poll_action(0x1, true, false, true, false),
            WinCursorPollAction::EmbeddedInVideo
        );
        // Host cursor cloaked (`SetHostCursorHidden(true)`): embedded cursor is blank, keep classifying!
        assert_eq!(
            resolve_win_cursor_poll_action(0x1, true, false, true, true),
            WinCursorPollAction::ClassifyHandle
        );
        // Locked/relative mouse mode (`want_video_cursor == true`): always EmbeddedInVideo
        assert_eq!(
            resolve_win_cursor_poll_action(0x1, true, true, false, false),
            WinCursorPollAction::EmbeddedInVideo
        );
        // Explicit `SetCursor(NULL)` (`has_hcursor == false`): Hidden
        assert_eq!(
            resolve_win_cursor_poll_action(0x1, false, false, false, false),
            WinCursorPollAction::Hidden
        );
    }

    #[test]
    fn windows_busy_cursor_stabilizer_suppresses_transient_spinner_spikes() {
        let mut busy_since = 0u64;
        let mut last_non_busy = kuku_proto::CursorShapeKind::Default;

        assert_eq!(
            stabilize_win_busy_cursor_shape(
                kuku_proto::CursorShapeKind::Text,
                1000,
                &mut busy_since,
                &mut last_non_busy,
                150,
            ),
            kuku_proto::CursorShapeKind::Text
        );
        // Transient < 150ms Progress / Wait spike keeps Text
        assert_eq!(
            stabilize_win_busy_cursor_shape(
                kuku_proto::CursorShapeKind::Progress,
                1020,
                &mut busy_since,
                &mut last_non_busy,
                150,
            ),
            kuku_proto::CursorShapeKind::Text
        );
        assert_eq!(
            stabilize_win_busy_cursor_shape(
                kuku_proto::CursorShapeKind::Wait,
                1140,
                &mut busy_since,
                &mut last_non_busy,
                150,
            ),
            kuku_proto::CursorShapeKind::Text
        );
        // Sustained >= 150ms passes through
        assert_eq!(
            stabilize_win_busy_cursor_shape(
                kuku_proto::CursorShapeKind::Progress,
                1175,
                &mut busy_since,
                &mut last_non_busy,
                150,
            ),
            kuku_proto::CursorShapeKind::Progress
        );
        // Returning to non-busy resets timer immediately
        assert_eq!(
            stabilize_win_busy_cursor_shape(
                kuku_proto::CursorShapeKind::Default,
                1200,
                &mut busy_since,
                &mut last_non_busy,
                150,
            ),
            kuku_proto::CursorShapeKind::Default
        );
        assert_eq!(busy_since, 0);
        assert_eq!(
            stabilize_win_busy_cursor_shape(
                kuku_proto::CursorShapeKind::Wait,
                1210,
                &mut busy_since,
                &mut last_non_busy,
                150,
            ),
            kuku_proto::CursorShapeKind::Default
        );
    }

    #[test]
    fn maps_normalized_desktop_pointer_to_secondary_monitor_bounds() {
        let mon = DesktopMonitorInfo {
            id: "display-1".into(),
            name: "Display 2".into(),
            width: 2560,
            height: 1440,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 1920,
            origin_y: -200,
            refresh_rate: 120,
            is_primary: false,
            is_virtual: false,
            native_id: 2,
        };
        let (x0, y0) = map_pointer_to_monitor(&mon, 0, 0);
        assert_eq!((x0.round() as i32, y0.round() as i32), (1920, -200));

        let (x1, y1) = map_pointer_to_monitor(&mon, 65_535, 65_535);
        assert_eq!((x1.round() as i32, y1.round() as i32), (1920 + 2559, -200 + 1439));
    }

    #[test]
    fn hid_usage_tables_map_letters_arrows_and_modifiers_on_macos_and_windows() {
        assert_eq!(hid_usage_to_macos_keycode(0x04), Some(0x00)); // A
        assert_eq!(hid_usage_to_macos_keycode(0x28), Some(0x24)); // Enter
        assert_eq!(hid_usage_to_macos_keycode(0x58), Some(0x4C)); // KeypadEnter
        assert_eq!(hid_usage_to_macos_keycode(0x67), Some(0x51)); // KeypadEquals
        assert_eq!(hid_usage_to_macos_keycode(0x68), Some(0x69)); // F13
        assert_eq!(hid_usage_to_macos_keycode(0x6F), Some(0x5A)); // F20
        assert_eq!(hid_usage_to_macos_keycode(0xE3), Some(0x37)); // Left Command
        assert_eq!(hid_usage_to_macos_keycode(0xEE), Some(0x3F)); // Fn / Globe
        assert_eq!(macos_media_nx_keytype(0xE8), Some(16)); // Play/Pause
        assert_eq!(macos_media_nx_keytype(0x80), Some(0)); // Sound Up
        assert_eq!(hid_usage_to_windows_vk(0x04), Some(0x41)); // VK_A
        assert_eq!(hid_usage_to_windows_vk(0x28), Some(0x0D)); // VK_RETURN
        assert_eq!(hid_usage_to_windows_vk(0xE3), Some(0x5B)); // VK_LWIN
        assert_eq!(hid_usage_to_windows_vk(0xE8), Some(0xB3)); // VK_MEDIA_PLAY_PAUSE
        assert_eq!(hid_usage_to_windows_vk(0x58), Some(0x0D)); // Numpad Enter
        assert_eq!(hid_usage_to_windows_vk(0x59), Some(0x61)); // VK_NUMPAD1
        assert_eq!(hid_usage_to_windows_vk(0x65), Some(0x5D)); // VK_APPS
        assert_eq!(hid_usage_to_windows_vk(0x68), Some(0x7C)); // VK_F13
        assert_eq!(hid_usage_to_windows_vk(0x73), Some(0x87)); // VK_F24
        assert!(is_windows_extended_vk(0x25, 0x50)); // VK_LEFT
        assert!(is_windows_extended_vk(0x2E, 0x4C)); // VK_DELETE
        assert!(is_windows_extended_vk(0x0D, 0x58)); // Numpad Enter is extended
        assert!(!is_windows_extended_vk(0x0D, 0x28)); // Main Enter is NOT extended
    }

    #[test]
    fn bgra_u32_swizzle_and_dirty_frame_hash_are_exact() {
        let mut bgra = vec![10u8, 20, 30, 0, 200, 150, 100, 128];
        let mut rgba = vec![0u8; bgra.len()];
        bgra_to_rgba_u32(&bgra, &mut rgba);
        assert_eq!(rgba, vec![30, 20, 10, 255, 100, 150, 200, 255]);

        // Verify SIMD chunk paths + trailing scalar pixels across multiple pixel counts.
        for pixels in [0usize, 1, 3, 4, 7, 8, 9, 17, 65] {
            let src: Vec<u8> = (0..(pixels * 4)).map(|i| (i.wrapping_mul(37) & 0xFF) as u8).collect();
            let mut simd_dst = vec![0u8; pixels * 4];
            let mut ref_dst = vec![0u8; pixels * 4];
            bgra_to_rgba_u32(&src, &mut simd_dst);
            bgra_to_rgba_scalar(&src, &mut ref_dst);
            assert_eq!(simd_dst, ref_dst, "mismatch for {pixels} pixels");
        }

        let h1 = fast_hash_frame_u64(&bgra);
        let h2 = fast_hash_frame_u64(&bgra);
        assert_eq!(h1, h2);
        bgra[5] ^= 1;
        let h3 = fast_hash_frame_u64(&bgra);
        assert_ne!(h1, h3);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn enumerates_live_macos_displays_without_panicking() {
        let mons = list_monitors();
        assert!(!mons.is_empty(), "macOS host must report at least one display");
        assert!(mons[0].width >= 320 && mons[0].height >= 240);
    }

    #[test]
    fn cursor_capture_toggle_and_release_all_reset_input_state() {
        assert!(!is_cursor_capture_enabled());
        set_cursor_capture_enabled(true);
        assert!(is_cursor_capture_enabled());
        set_cursor_capture_enabled(false);
        assert!(!is_cursor_capture_enabled());

        let mon = DesktopMonitorInfo {
            id: "display-0".into(),
            name: "Display 1".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: true,
            is_virtual: false,
            native_id: 1,
        };
        let mut st = DesktopInputState {
            last_buttons: 0x03,
            multitouch_down: true,
            held_modifier_mask: 0x05,
            ..DesktopInputState::default()
        };
        dispatch_input(&mon, &mut st, &KrpInputPacket::ReleaseAll).unwrap();
        assert_eq!(st.last_buttons, 0);
        assert!(!st.multitouch_down);
        assert_eq!(st.held_modifier_mask, 0);
        assert!(send_key_combo("release_all_modifiers").is_ok());

        // Stale AltLeft in `held_modifier_mask` is automatically healed when a subsequent `KeyF`
        // arrives with `modifiers == 0` (e.g. lost/delayed Windows Alt keyup):
        let mut held_mod = 0u8;
        let (stale_down, eff_down) = reconcile_held_modifier_mask(&mut held_mod, 0xE2, true, 0x04);
        assert!(stale_down.is_empty());
        assert_eq!(held_mod, 0x04);
        assert_eq!(eff_down, 0x04);

        // Simulate dropped AltLeft keyup followed by plain `KeyF` (`0x09`, `modifiers = 0`):
        let (stale_f, eff_f) = reconcile_held_modifier_mask(&mut held_mod, 0x09, true, 0x00);
        assert_eq!(stale_f, vec![0xE2]);
        assert_eq!(held_mod, 0x00);
        assert_eq!(eff_f, 0x00);

        // Simulate WebView reporting stale `e.altKey == true` (`0x04`) during `AltLeft` keyup:
        let _ = reconcile_held_modifier_mask(&mut held_mod, 0xE2, true, 0x04);
        let (stale_up, eff_up) = reconcile_held_modifier_mask(&mut held_mod, 0xE2, false, 0x04);
        assert!(stale_up.is_empty());
        assert_eq!(held_mod, 0x00);
        assert_eq!(eff_up, 0x00);

        // Holding both Left Alt (`0xE2`) and Right Alt (`0xE6`) keeps Alt active until both release:
        let _ = reconcile_held_modifier_mask(&mut held_mod, 0xE2, true, 0x04);
        let _ = reconcile_held_modifier_mask(&mut held_mod, 0xE6, true, 0x04);
        assert_eq!(held_mod, 0x44);
        let (_, eff_after_left_up) = reconcile_held_modifier_mask(&mut held_mod, 0xE2, false, 0x04);
        assert_eq!(held_mod, 0x40);
        assert_eq!(eff_after_left_up, 0x44);
        let (_, eff_f_with_ralt) = reconcile_held_modifier_mask(&mut held_mod, 0x09, true, 0x04);
        assert_eq!(eff_f_with_ralt, 0x40);
        let (_, eff_after_right_up) = reconcile_held_modifier_mask(&mut held_mod, 0xE6, false, 0x00);
        assert_eq!(held_mod, 0x00);
        assert_eq!(eff_after_right_up, 0x00);

        // Idle 10-slot Multitouch(0,0) release sweep MUST NOT synthesize a PointerMouse jump to (0,0)!
        let mut idle_st = DesktopInputState {
            last_abs_x: 1420.0,
            last_abs_y: 860.0,
            seeded_abs: true,
            ..DesktopInputState::default()
        };
        let sweep_slots: Vec<kuku_core::TouchSlotCommand> = (0..10u32)
            .map(|slot| kuku_core::TouchSlotCommand {
                slot,
                tracking_id: -1,
                x: 0,
                y: 0,
                pressure: 0,
            })
            .collect();
        assert!(
            translate_desktop_multitouch_packet(&mon, &mut idle_st, true, &sweep_slots).is_none()
        );
        dispatch_input(
            &mon,
            &mut idle_st,
            &KrpInputPacket::Multitouch {
                normalized: true,
                slots: sweep_slots.clone(),
            },
        )
        .unwrap();
        assert_eq!(idle_st.last_abs_x, 1420.0);
        assert_eq!(idle_st.last_abs_y, 860.0);

        // Active touch-down followed by a 10-slot (0,0) release sweep releases Left button in-place
        let down_pkt = translate_desktop_multitouch_packet(
            &mon,
            &mut idle_st,
            true,
            &[kuku_core::TouchSlotCommand {
                slot: 0,
                tracking_id: 1,
                x: 32_768,
                y: 32_768,
                pressure: 1024,
            }],
        )
        .expect("touch down translates to pointer down");
        assert!(idle_st.multitouch_down);
        assert_eq!(
            down_pkt,
            KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x01,
                x_or_dx: 32_768,
                y_or_dy: 32_768,
            }
        );
        idle_st.last_buttons = 0x01;
        let up_pkt = translate_desktop_multitouch_packet(&mon, &mut idle_st, true, &sweep_slots)
            .expect("active touch sweep translates to in-place button up");
        assert!(!idle_st.multitouch_down);
        assert_eq!(
            up_pkt,
            KrpInputPacket::PointerMouse {
                relative: true,
                buttons: 0,
                x_or_dx: 0,
                y_or_dy: 0,
            }
        );
    }

    #[test]
    fn clipboard_bundle_entry_builder_and_uri_decoder_handle_files_dirs_and_percent_escapes() {
        let tmp = std::env::temp_dir().join(format!("kuku_clip_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let file_a = tmp.join("hello world.txt");
        let dir_b = tmp.join("sub dir");
        std::fs::write(&file_a, b"abcde").unwrap();
        std::fs::create_dir_all(&dir_b).unwrap();

        let missing = tmp.join("does_not_exist.bin");
        let raw = vec![
            file_a.to_string_lossy().into_owned(),
            file_a.to_string_lossy().into_owned(),
            dir_b.to_string_lossy().into_owned(),
            missing.to_string_lossy().into_owned(),
        ];
        let entries = build_clipboard_file_entries(&raw, 64);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].name, "hello world.txt");
        assert_eq!(entries[0].size_bytes, 5);
        assert!(!entries[0].is_dir);
        assert_eq!(entries[1].name, "sub dir");
        assert_eq!(entries[1].size_bytes, 0);
        assert!(entries[1].is_dir);

        assert_eq!(
            percent_decode_uri_path("/tmp/hello%20world%25test%231.txt"),
            "/tmp/hello world%test#1.txt"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn compute_virtual_desktop_bounds_and_pointer_mapping_handle_negative_origins() {
        let single = vec![DesktopMonitorInfo {
            id: "display-0".into(),
            name: "Display 1 (Primary)".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: true,
            is_virtual: false,
            native_id: 1,
        }];
        assert!(compute_virtual_desktop_bounds(&single).is_none());

        // Single physical monitor + already-present `"desktop-all"` entry must still return `None`.
        let mut with_existing = single.clone();
        with_existing.push(DesktopMonitorInfo {
            id: ALL_MONITORS_TARGET_ID.into(),
            name: "All Displays".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: false,
            is_virtual: false,
            native_id: 0,
        });
        assert!(compute_virtual_desktop_bounds(&with_existing).is_none());

        // Dual monitor with secondary monitor arranged to the LEFT and ABOVE primary:
        // Monitor 2 (`-2560..-0`, `-360..1080` @ 144Hz), Monitor 1 (`0..1920`, `0..1080` @ 60Hz)
        // -> Combined bounding box `(-2560, -360)` with `width = 4480`, `height = 1440`, `refresh_rate = 144`.
        let monitors = vec![
            DesktopMonitorInfo {
                id: "display-0".into(),
                name: "Display 1 (Primary)".into(),
                width: 1920,
                height: 1080,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: 0,
                origin_y: 0,
                refresh_rate: 60,
                is_primary: true,
                is_virtual: false,
                native_id: 1,
            },
            DesktopMonitorInfo {
                id: "display-1".into(),
                name: "Display 2".into(),
                width: 2560,
                height: 1440,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: -2560,
                origin_y: -360,
                refresh_rate: 144,
                is_primary: false,
                is_virtual: false,
                native_id: 2,
            },
        ];

        let all = compute_virtual_desktop_bounds(&monitors).expect("2 monitors produce desktop-all");
        assert_eq!(all.id, ALL_MONITORS_TARGET_ID);
        assert_eq!(all.origin_x, -2560);
        assert_eq!(all.origin_y, -360);
        assert_eq!(all.width, 4480);
        assert_eq!(all.height, 1440);
        assert_eq!(all.refresh_rate, 144);
        assert!(!all.is_primary);
        assert!(!all.is_virtual);

        let resolved =
            resolve_target_monitor(&monitors, Some(ALL_MONITORS_TARGET_ID)).expect("resolves desktop-all");
        assert_eq!(resolved.id, ALL_MONITORS_TARGET_ID);
        assert_eq!((resolved.origin_x, resolved.origin_y), (-2560, -360));

        // Top-left corner `(0, 0)` maps to `(-2560, -360)` on negative-origin Monitor 2
        let (tl_x, tl_y) = map_pointer_to_monitor(&all, 0, 0);
        assert_eq!((tl_x.round() as i32, tl_y.round() as i32), (-2560, -360));

        // Bottom-right corner `(65535, 65535)` maps to `(1919, 1079)` on Monitor 1
        let (br_x, br_y) = map_pointer_to_monitor(&all, 65_535, 65_535);
        assert_eq!((br_x.round() as i32, br_y.round() as i32), (1919, 1079));

        // Exact boundary click inside Monitor 2 (`x = -1280, y = 360`) via normalized coords
        let norm_m2_x = (((-1280.0_f64 - (-2560.0_f64)) / 4479.0_f64) * 65_535.0_f64).round() as i32;
        let norm_m2_y = (((360.0_f64 - (-360.0_f64)) / 1439.0_f64) * 65_535.0_f64).round() as i32;
        let (m2_gx, m2_gy) = map_pointer_to_monitor(&all, norm_m2_x, norm_m2_y);
        assert_eq!((m2_gx.round() as i32, m2_gy.round() as i32), (-1280, 360));

        // Canvas sizing caps dual-4K (`7680x2160`) proportionally to `3840x1080` even dimensions
        assert_eq!(compute_all_monitors_canvas_dims(7680, 2160, 0), (3840, 1080));
        assert_eq!(compute_all_monitors_canvas_dims(3840, 1080, 0), (3840, 1080));
        assert_eq!(compute_all_monitors_canvas_dims(3840, 4320, 0), (1920, 2160));
        let (cw, ch) = compute_all_monitors_canvas_dims(4480, 1440, 0);
        assert_eq!(cw, 3840);
        assert_eq!(ch % 2, 0);
        assert!(ch <= 2160);

        // Compositor paints negative-origin left monitor (Red) and primary right monitor (Blue)
        let left_mon = DesktopMonitorInfo {
            id: "display-1".into(),
            name: "Left".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: -1920,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: false,
            is_virtual: false,
            native_id: 2,
        };
        let right_mon = DesktopMonitorInfo {
            id: "display-0".into(),
            name: "Right".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: true,
            is_virtual: false,
            native_id: 1,
        };
        let pair = [right_mon.clone(), left_mon.clone()];
        let vbounds = compute_virtual_desktop_bounds(&pair).unwrap();
        let red_rgba: Vec<u8> = [220u8, 20, 30, 255].repeat(40 * 20);
        let blue_rgba: Vec<u8> = [10u8, 80, 240, 255].repeat(40 * 20);
        let mut canvas = Vec::new();
        assert!(composite_monitors_into_rgba_canvas(
            &vbounds,
            80,
            20,
            &[
                MonitorRgbaSource {
                    monitor: &left_mon,
                    src_w: 40,
                    src_h: 20,
                    rgba: &red_rgba,
                },
                MonitorRgbaSource {
                    monitor: &right_mon,
                    src_w: 40,
                    src_h: 20,
                    rgba: &blue_rgba,
                },
            ],
            &mut canvas,
        ));
        assert_eq!(canvas.len(), 80 * 20 * 4);
        let left_px_off = (10 * 80 + 10) * 4;
        let right_px_off = (10 * 80 + 60) * 4;
        assert_eq!(&canvas[left_px_off..left_px_off + 4], &[220, 20, 30, 255]);
        assert_eq!(&canvas[right_px_off..right_px_off + 4], &[10, 80, 240, 255]);
    }

    #[test]
    fn clipboard_seq_timestamp_tracker_distinguishes_boot_seed_from_fresh_copy() {
        let store = CLIPBOARD_SEQ_TS_STATE
            .get_or_init(|| std::sync::Mutex::new(ClipboardSeqTimestampState::default()));
        {
            let mut g = store.lock().unwrap_or_else(|e| e.into_inner());
            *g = ClipboardSeqTimestampState::default();
        }
        // First boot observation of pre-existing OS sequence counter must seed `updated_at_ms = 0`
        assert_eq!(observe_clipboard_seq(100), 0);
        assert_eq!(observe_clipboard_seq(100), 0);
        assert_eq!(clipboard_age_ms(0), None);

        // Advancing sequence counter records a non-zero epoch timestamp and finite `age_ms`
        let ts = observe_clipboard_seq(101);
        assert!(ts > 1_700_000_000_000, "expected valid epoch ms, got {ts}");
        let age = clipboard_age_ms(ts).expect("fresh timestamp must produce age_ms");
        assert!(age < 5_000, "freshly observed copy age should be < 5s, got {age}");

        // Explicit write stamp preserves exact timestamp
        stamp_clipboard_write_seq(202, ts - 12_000);
        assert_eq!(observe_clipboard_seq(202), ts - 12_000);
    }

    #[test]
    fn windows_dib_and_png_roundtrip_handles_24bpp_padding_32bpp_zero_alpha_and_bitfields() {
        // 1. 24-bit BGR bottom-up 3x2 DIB (row stride = 12 bytes with 3-byte padding)
        let mut dib24 = Vec::new();
        dib24.extend_from_slice(&40u32.to_le_bytes());
        dib24.extend_from_slice(&3i32.to_le_bytes());
        dib24.extend_from_slice(&2i32.to_le_bytes()); // bottom-up
        dib24.extend_from_slice(&1u16.to_le_bytes());
        dib24.extend_from_slice(&24u16.to_le_bytes());
        dib24.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        dib24.extend_from_slice(&24u32.to_le_bytes());
        dib24.extend_from_slice(&[0u8; 16]);
        // Bottom row (y=1): (10,20,30), (40,50,60), (70,80,90) in BGR + 3 padding bytes
        dib24.extend_from_slice(&[30, 20, 10, 60, 50, 40, 90, 80, 70, 0, 0, 0]);
        // Top row (y=0): (200,100,50), (210,110,60), (220,120,70) in BGR + 3 padding bytes
        dib24.extend_from_slice(&[50, 100, 200, 60, 110, 210, 70, 120, 220, 0, 0, 0]);

        let png24 = dib_to_png_bytes(&dib24).expect("24bpp padded DIB must encode to PNG");
        assert!(is_valid_png_bytes(&png24));
        let round_dib = png_to_dib_bytes(&png24).expect("PNG must decode back to 32bpp DIB");
        assert_eq!(i32::from_le_bytes(round_dib[4..8].try_into().unwrap()), 3);
        assert_eq!(i32::from_le_bytes(round_dib[8..12].try_into().unwrap()), 2);
        assert_eq!(u16::from_le_bytes(round_dib[14..16].try_into().unwrap()), 32);
        // Bottom-left pixel (y=1, x=0) in BGRA
        assert_eq!(&round_dib[40..44], &[30, 20, 10, 255]);
        // Top-right pixel (y=0, x=2) in BGRA
        assert_eq!(&round_dib[40 + (3 + 2) * 4..40 + (3 + 3) * 4], &[70, 120, 220, 255]);

        // 2. 32-bit BI_RGB with all-zero alpha (standard GDI/PrintScreen behavior) -> alpha promoted to 255
        let mut dib32_zero_a = Vec::new();
        dib32_zero_a.extend_from_slice(&40u32.to_le_bytes());
        dib32_zero_a.extend_from_slice(&1i32.to_le_bytes());
        dib32_zero_a.extend_from_slice(&(-1i32).to_le_bytes()); // top-down
        dib32_zero_a.extend_from_slice(&1u16.to_le_bytes());
        dib32_zero_a.extend_from_slice(&32u16.to_le_bytes());
        dib32_zero_a.extend_from_slice(&0u32.to_le_bytes());
        dib32_zero_a.extend_from_slice(&4u32.to_le_bytes());
        dib32_zero_a.extend_from_slice(&[0u8; 16]);
        dib32_zero_a.extend_from_slice(&[11, 22, 33, 0]);
        let png32 = dib_to_png_bytes(&dib32_zero_a).expect("32bpp zero-alpha DIB must encode");
        let rt32 = png_to_dib_bytes(&png32).unwrap();
        assert_eq!(&rt32[40..44], &[11, 22, 33, 255]);

        // 3. 32-bit top-down BITMAPV5HEADER with BI_BITFIELDS preserving partial alpha
        let mut dib_v5 = vec![0u8; 124 + 4];
        dib_v5[0..4].copy_from_slice(&124u32.to_le_bytes());
        dib_v5[4..8].copy_from_slice(&1i32.to_le_bytes());
        dib_v5[8..12].copy_from_slice(&(-1i32).to_le_bytes());
        dib_v5[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib_v5[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib_v5[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dib_v5[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        dib_v5[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        dib_v5[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        dib_v5[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // A
        dib_v5[124..128].copy_from_slice(&0x80_12_34_56u32.to_le_bytes()); // ARGB
        let png_v5 = dib_to_png_bytes(&dib_v5).expect("BITFIELDS V5 DIB must encode");
        let rt_v5 = png_to_dib_bytes(&png_v5).unwrap();
        assert_eq!(&rt_v5[40..44], &[0x56, 0x34, 0x12, 0x80]);

        // 4. Reject invalid / oversized PNG
        assert!(png_to_dib_bytes(b"not-a-png").is_err());
        let mut huge = Vec::from(CLIPBOARD_PNG_MAGIC);
        huge.resize(kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES + 1, 0);
        assert!(!is_valid_png_bytes(&huge));
        assert!(png_to_dib_bytes(&huge).is_err());
    }

    #[test]
    fn cursor_cloak_dual_reason_state_machine_covers_blackout_explicit_override_and_force_clear() {
        let mut state = CursorCloakReasons::default();
        let calls = std::cell::RefCell::new(Vec::<(String, bool)>::new());
        let mut rec = |tid: &str, h: bool| -> Result<(), String> {
            calls.borrow_mut().push((tid.to_owned(), h));
            Ok(())
        };

        // 1. Blackout ON -> cursor hidden; Blackout OFF -> cursor restored.
        state
            .apply_with(CursorCloakOp::Blackout(true), "all", &mut rec)
            .unwrap();
        assert!(state.blackout && !state.explicit && state.effective_applied);
        state
            .apply_with(CursorCloakOp::Blackout(false), "all", &mut rec)
            .unwrap();
        assert!(!state.blackout && !state.explicit && !state.effective_applied);
        assert_eq!(
            *calls.borrow(),
            vec![("all".to_owned(), true), ("all".to_owned(), false)]
        );
        calls.borrow_mut().clear();

        // 2. Explicit ON -> Blackout ON -> Blackout OFF keeps cursor hidden -> Explicit OFF restores.
        state
            .apply_with(CursorCloakOp::Explicit(true), "display-0", &mut rec)
            .unwrap();
        state
            .apply_with(CursorCloakOp::Blackout(true), "all", &mut rec)
            .unwrap();
        state
            .apply_with(CursorCloakOp::Blackout(false), "all", &mut rec)
            .unwrap();
        assert!(state.explicit && !state.blackout && state.effective_applied);
        assert_eq!(*calls.borrow(), vec![("display-0".to_owned(), true)]);
        state
            .apply_with(CursorCloakOp::Explicit(false), "display-0", &mut rec)
            .unwrap();
        assert!(!state.explicit && !state.effective_applied);
        assert_eq!(
            *calls.borrow(),
            vec![
                ("display-0".to_owned(), true),
                ("display-0".to_owned(), false)
            ]
        );
        calls.borrow_mut().clear();

        // 3. Blackout ON -> Explicit OFF (user override) reveals immediately -> Blackout OFF no-op.
        state
            .apply_with(CursorCloakOp::Blackout(true), "all", &mut rec)
            .unwrap();
        state
            .apply_with(CursorCloakOp::Explicit(false), "display-0", &mut rec)
            .unwrap();
        assert!(!state.explicit && !state.blackout && !state.effective_applied);
        state
            .apply_with(CursorCloakOp::Blackout(false), "all", &mut rec)
            .unwrap();
        assert_eq!(
            *calls.borrow(),
            vec![("all".to_owned(), true), ("display-0".to_owned(), false)]
        );
        calls.borrow_mut().clear();

        // 4. Both active -> ForceClearAll ("all", false / local emergency hotkey) clears both.
        state
            .apply_with(CursorCloakOp::Explicit(true), "display-0", &mut rec)
            .unwrap();
        state
            .apply_with(CursorCloakOp::Blackout(true), "all", &mut rec)
            .unwrap();
        state
            .apply_with(CursorCloakOp::ForceClearAll, "all", &mut rec)
            .unwrap();
        assert!(!state.explicit && !state.blackout && !state.effective_applied);
        assert_eq!(
            *calls.borrow(),
            vec![("display-0".to_owned(), true), ("all".to_owned(), false)]
        );
    }

    #[test]
    fn windows_ccd_scale_summary_and_target_rel_cover_1080p_2k_4k_and_clamping() {
        // 1080p physical monitor: recommended = 100% (`min_rel = 0, max_rel = 3` -> 100..=175%)
        let s1080 = compute_win_ccd_scale_summary(0, 0, 3);
        assert_eq!(s1080.current_percent, 100);
        assert_eq!(s1080.recommended_percent, 100);
        assert_eq!(s1080.options, vec![100, 125, 150, 175]);
        assert_eq!(resolve_win_ccd_target_rel(0, 3, 150), 2);
        assert_eq!(resolve_win_ccd_target_rel(0, 3, 250), 3);

        // 2560x1600 laptop / virtual display: recommended = 150% (`min_rel = -2, cur_rel = 0, max_rel = 5`)
        let s2k = compute_win_ccd_scale_summary(-2, 0, 5);
        assert_eq!(s2k.current_percent, 150);
        assert_eq!(s2k.recommended_percent, 150);
        assert_eq!(s2k.options, vec![100, 125, 150, 175, 200, 225, 250, 300]);
        assert_eq!(resolve_win_ccd_target_rel(-2, 5, 100), -2);
        assert_eq!(resolve_win_ccd_target_rel(-2, 5, 150), 0);
        assert_eq!(resolve_win_ccd_target_rel(-2, 5, 200), 2);
        assert_eq!(resolve_win_ccd_target_rel(-2, 5, 50), -2);
        assert_eq!(resolve_win_ccd_target_rel(-2, 5, 500), 5);

        // 4K monitor: recommended = 200% (`min_rel = -4, cur_rel = -2, max_rel = 4` -> cur 150%, rec 200%)
        let s4k = compute_win_ccd_scale_summary(-4, -2, 4);
        assert_eq!(s4k.current_percent, 150);
        assert_eq!(s4k.recommended_percent, 200);
        assert_eq!(s4k.options, vec![100, 125, 150, 175, 200, 225, 250, 300, 350]);
        assert_eq!(resolve_win_ccd_target_rel(-4, 4, 175), -1);

        // Clamping when max_rel < min_rel or out-of-range cur_rel
        let degenerate = compute_win_ccd_scale_summary(0, 99, -1);
        assert_eq!(degenerate.current_percent, 100);
        assert_eq!(degenerate.options, vec![100]);
    }

    #[test]
    fn host_guard_dodge_sidesteps_locally_without_jumping_to_bottom_right() {
        let work = HostGuardWorkRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let home = (1920 - 476 - 16, 44);
        let size = (476, 58);

        // Pointer enters the top-right banner -> sidesteps just below cursor in upper half (not ~966 bottom-right).
        let (dx1, dy1) = compute_host_guard_dodge_pos(work, home, size, (1600, 70));
        assert_eq!(dx1, home.0);
        assert!(dy1 > 100 && dy1 < 300, "unexpected dodge y={dy1}");

        // Pointer chases down to the sidestepped banner -> moves back upward above cursor.
        let (dx2, dy2) = compute_host_guard_dodge_pos(work, (dx1, dy1), size, (1600, dy1 + 20));
        assert_eq!(dx2, home.0);
        assert!(dy2 >= 12 && dy2 + size.1 < dy1 + 20, "unexpected upward dodge y={dy2}");

        // Pointer blocks top-right AND space just below in tight space -> sidesteps left horizontally on top row.
        let (dx3, dy3) = compute_host_guard_dodge_pos(work, (home.0, 20), size, (1600, 50));
        if dy3 == 20 {
            assert!(dx3 + size.0 < 1600);
        } else {
            assert!(dy3 < 300);
        }
    }

    #[test]
    fn host_guard_dodge_clears_maximized_browser_tab_bar_taps_macos_and_windows() {
        let hits = |x: i32, y: i32, (w, h): (i32, i32), (px, py): (i32, i32)| -> bool {
            px >= x - 8 && px <= x + w + 8 && py >= y - 8 && py <= y + h + 8
        };

        // macOS Retina 2x (work_top = 25 below menu bar), default anchored at work_top + 44*2
        let mac_work = HostGuardWorkRect {
            left: 0,
            top: 25,
            right: 1728,
            bottom: 1080,
        };
        let mac_size = (952, 116);
        let mac_home = (1728 - 952 - 32, 25 + 88);
        let mac_tap = (mac_home.0 + 300, mac_home.1 + 24);
        let (mx, my) = compute_host_guard_dodge_pos(mac_work, mac_home, mac_size, mac_tap);
        assert!(!hits(mx, my, mac_size, mac_tap), "macOS dodged rect still intersects tap");
        assert!(mx >= mac_work.left && mx + mac_size.0 <= mac_work.right);
        assert!(my >= mac_work.top && my + mac_size.1 <= mac_work.bottom);

        // Windows 1080p (work_top = 0), touch tap lands directly inside banner
        let win_work = HostGuardWorkRect {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1040,
        };
        let win_size = (476, 58);
        let win_home = (1920 - 476 - 16, 44);
        let win_tap = (win_home.0 + 240, win_home.1 + 18);
        let (wx, wy) = compute_host_guard_dodge_pos(win_work, win_home, win_size, win_tap);
        assert!(!hits(wx, wy, win_size, win_tap), "Windows dodged rect still intersects tap");
        assert!(wx >= win_work.left && wx + win_size.0 <= win_work.right);
        assert!(wy >= win_work.top && wy + win_size.1 <= win_work.bottom);
    }

    #[test]
    fn windows_relaunch_elevated_args_forwards_sanitized_data_dir_and_portable_flag() {
        assert_eq!(
            build_windows_relaunch_elevated_args(None, false),
            "--relaunch-elevated"
        );
        assert_eq!(
            build_windows_relaunch_elevated_args(
                Some(std::path::Path::new(r"C:\Users\fraic\AppData\Roaming\KuKuRemote\")),
                false
            ),
            r#"--relaunch-elevated --data-dir "C:\Users\fraic\AppData\Roaming\KuKuRemote""#
        );
        assert_eq!(
            build_windows_relaunch_elevated_args(
                Some(std::path::Path::new(r"E:\My Tools\KuKu Remote\kuku-data")),
                true
            ),
            r#"--relaunch-elevated --portable --data-dir "E:\My Tools\KuKu Remote\kuku-data""#
        );
    }

    #[test]
    fn dibv5_bitfields_duplicate_masks_clr_used_and_pixel_cap_enforced() {
        // 1) Windows GDI CF_DIBV5 (bi_size = 124) + BI_BITFIELDS (compression = 3) with
        //    12-byte duplicate masks appended between header and pixel data:
        let mut dibv5 = vec![0u8; 124 + 12 + 4];
        dibv5[0..4].copy_from_slice(&124u32.to_le_bytes());
        dibv5[4..8].copy_from_slice(&1i32.to_le_bytes());
        dibv5[8..12].copy_from_slice(&(-1i32).to_le_bytes()); // top-down
        dibv5[12..14].copy_from_slice(&1u16.to_le_bytes());
        dibv5[14..16].copy_from_slice(&32u16.to_le_bytes());
        dibv5[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dibv5[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        dibv5[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        dibv5[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        dibv5[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // A
        // Duplicate 12-byte masks right after 124-byte header:
        let dup_masks = dibv5[40..52].to_vec();
        dibv5[124..136].copy_from_slice(&dup_masks);
        // Pixel: ARGB green = 0xFF00FF00 -> LE [0x00, 0xFF, 0x00, 0xFF]
        dibv5[136..140].copy_from_slice(&[0x00, 0xFF, 0x00, 0xFF]);
        let png = dib_to_png_bytes(&dibv5).expect("CF_DIBV5 with duplicate masks must decode");
        let dec = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!(&buf[..info.buffer_size()], &[0, 255, 0]);

        // 2) Excessive biClrUsed (> 256) must be rejected cleanly instead of shifting offsets:
        let mut bad_clr = vec![0u8; 40 + 4];
        bad_clr[0..4].copy_from_slice(&40u32.to_le_bytes());
        bad_clr[4..8].copy_from_slice(&1i32.to_le_bytes());
        bad_clr[8..12].copy_from_slice(&1i32.to_le_bytes());
        bad_clr[12..14].copy_from_slice(&1u16.to_le_bytes());
        bad_clr[14..16].copy_from_slice(&32u16.to_le_bytes());
        bad_clr[32..36].copy_from_slice(&300u32.to_le_bytes());
        assert!(dib_to_png_bytes(&bad_clr).is_none());

        // 3) >16 MP PNG bomb header must be rejected before allocating pixel buffers:
        let mut bomb_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bomb_png, 8192, 4096);
            enc.set_color(png::ColorType::Grayscale);
            enc.set_depth(png::BitDepth::One);
            let mut writer = enc.write_header().unwrap();
            let row = vec![0u8; 8192 / 8];
            let mut stream = writer.stream_writer().unwrap();
            for _ in 0..4096 {
                std::io::Write::write_all(&mut stream, &row).unwrap();
            }
            stream.finish().unwrap();
        }
        assert!(is_valid_png_bytes(&bomb_png));
        let err = png_to_dib_bytes(&bomb_png).unwrap_err();
        assert!(err.contains("CLIPBOARD_IMAGE_TOO_MANY_PIXELS"), "unexpected err: {err}");
    }

    #[test]
    fn dib_to_png_encodes_opaque_as_rgb_and_preserves_transparent_rgba() {
        let w = 64u32;
        let h = 64u32;
        let pixel_bytes = (w * h * 4) as usize;

        // 1. Opaque noisy 32bpp DIB (all alpha = 255) -> ColorType::Rgb and smaller than RGBA PNG
        let mut dib_opaque = vec![0u8; 40 + pixel_bytes];
        dib_opaque[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib_opaque[4..8].copy_from_slice(&(w as i32).to_le_bytes());
        dib_opaque[8..12].copy_from_slice(&(-(h as i32)).to_le_bytes());
        dib_opaque[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib_opaque[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib_opaque[16..20].copy_from_slice(&0u32.to_le_bytes());
        dib_opaque[20..24].copy_from_slice(&(pixel_bytes as u32).to_le_bytes());

        let mut rgba_ref = vec![0u8; pixel_bytes];
        let mut seed = 0x1234_5678u32;
        for i in 0..(w * h) as usize {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let r = (seed >> 24) as u8;
            let g = (seed >> 16) as u8;
            let b = (seed >> 8) as u8;
            let off = i * 4;
            dib_opaque[40 + off] = b;
            dib_opaque[40 + off + 1] = g;
            dib_opaque[40 + off + 2] = r;
            dib_opaque[40 + off + 3] = 255;
            rgba_ref[off] = r;
            rgba_ref[off + 1] = g;
            rgba_ref[off + 2] = b;
            rgba_ref[off + 3] = 255;
        }

        let opaque_png = dib_to_png_bytes(&dib_opaque).expect("opaque DIB must encode");
        assert!(is_valid_png_bytes(&opaque_png));
        let rgba_baseline = encode_png_bounded(
            &rgba_ref,
            w,
            h,
            png::ColorType::Rgba,
            png::Compression::Balanced,
        )
        .expect("RGBA baseline must encode");
        assert!(
            opaque_png.len() < rgba_baseline.len(),
            "RGB PNG ({}) should be smaller than RGBA PNG ({})",
            opaque_png.len(),
            rgba_baseline.len()
        );
        let dec = png::Decoder::new(std::io::Cursor::new(&opaque_png));
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!(info.width, w);
        assert_eq!(info.height, h);
        assert_eq!(&buf[..3], &rgba_ref[..3]);

        // 2. Transparent 32bpp BITMAPV5HEADER with BI_BITFIELDS -> preserves ColorType::Rgba
        let mut dib_trans = vec![0u8; 124 + pixel_bytes];
        dib_trans[0..4].copy_from_slice(&124u32.to_le_bytes());
        dib_trans[4..8].copy_from_slice(&(w as i32).to_le_bytes());
        dib_trans[8..12].copy_from_slice(&(-(h as i32)).to_le_bytes());
        dib_trans[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib_trans[14..16].copy_from_slice(&32u16.to_le_bytes());
        dib_trans[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dib_trans[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes());
        dib_trans[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes());
        dib_trans[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes());
        dib_trans[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes());
        for i in 0..(w * h) as usize {
            let off = 124 + i * 4;
            let a = if i == 0 { 128u8 } else { 255u8 };
            dib_trans[off..off + 4].copy_from_slice(&[10, 20, 30, a]);
        }

        let trans_png = dib_to_png_bytes(&dib_trans).expect("transparent DIB must encode");
        assert!(is_valid_png_bytes(&trans_png));
        let dec = png::Decoder::new(std::io::Cursor::new(&trans_png));
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgba);
        assert_eq!(&buf[..4], &[30, 20, 10, 128]);
    }

    #[test]
    fn fit_clipboard_png_bytes_compresses_and_downscales_oversized_png() {
        // Invalid header rejected
        assert!(fit_clipboard_png_bytes(b"not-a-png".to_vec()).is_none());

        // Oversized (> 4 MiB) opaque RGBA noisy PNG -> re-encoded as RGB and downscaled to <= 4 MiB
        let w = 1280u32;
        let h = 1152u32;
        let mut rgba = vec![0u8; (w * h * 4) as usize];
        let mut seed = 0xDEAD_BEEFu32;
        for px in rgba.as_chunks_mut::<4>().0 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let s2 = seed.rotate_left(13).wrapping_mul(2246822519);
            px[0] = (seed >> 24) as u8;
            px[1] = (seed >> 16) as u8;
            px[2] = (s2 >> 24) as u8;
            px[3] = 255;
        }
        let mut oversized_png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut oversized_png, w, h);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            let mut writer = enc.write_header().unwrap();
            writer.write_image_data(&rgba).unwrap();
        }
        assert!(
            oversized_png.len() > kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES,
            "expected test PNG > 4 MiB, got {} bytes",
            oversized_png.len()
        );

        let fitted =
            fit_clipboard_png_bytes(oversized_png).expect("oversized PNG must fit <= 4 MiB");
        assert!(fitted.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES);
        assert!(is_valid_png_bytes(&fitted));

        let dec = png::Decoder::new(std::io::Cursor::new(&fitted));
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert!(info.width > 0 && info.height > 0);
        assert!(info.width <= w && info.height <= h);
    }

    #[test]
    fn windows_cloned_topology_preserves_duplicated_physical_monitors() {
        // 1. Dual physical monitors in Duplicate mode with zero attached virtual displays -> never touch.
        assert!(!should_uncollapse_cloned_win_virtual_display(
            1,
            WinClonedTopologySnapshot {
                attached_total: 2,
                attached_real_physical: 2,
                attached_basic_display: 0,
                attached_virtual: 0,
                attached_kuku_managed_virtual: 0,
                headless_virtual_display_enabled: true,
                ccd_cloned_with_virtual_target: false,
            }
        ));

        // 2. Dual physical monitors in Duplicate mode + pre-existing third-party virtual display -> never touch.
        assert!(!should_uncollapse_cloned_win_virtual_display(
            1,
            WinClonedTopologySnapshot {
                attached_total: 3,
                attached_real_physical: 2,
                attached_basic_display: 0,
                attached_virtual: 1,
                attached_kuku_managed_virtual: 0,
                headless_virtual_display_enabled: true,
                ccd_cloned_with_virtual_target: true,
            }
        ));

        // 3. Headless Microsoft Basic Display + attached virtual display obeys headless preference.
        let headless_snap = WinClonedTopologySnapshot {
            attached_total: 2,
            attached_real_physical: 0,
            attached_basic_display: 1,
            attached_virtual: 1,
            attached_kuku_managed_virtual: 0,
            headless_virtual_display_enabled: true,
            ccd_cloned_with_virtual_target: false,
        };
        assert!(should_uncollapse_cloned_win_virtual_display(1, headless_snap));
        assert!(!should_uncollapse_cloned_win_virtual_display(
            1,
            WinClonedTopologySnapshot {
                headless_virtual_display_enabled: false,
                ..headless_snap
            }
        ));

        // 4. KuKu-managed virtual display attached & collapsed -> uncollapse to Extend.
        assert!(should_uncollapse_cloned_win_virtual_display(
            1,
            WinClonedTopologySnapshot {
                attached_total: 2,
                attached_real_physical: 1,
                attached_basic_display: 0,
                attached_virtual: 1,
                attached_kuku_managed_virtual: 1,
                headless_virtual_display_enabled: false,
                ccd_cloned_with_virtual_target: false,
            }
        ));
    }

    #[test]
    fn ccd_clone_detection_requires_same_adapter_source_and_virtual_target() {
        // Two physical outputs (HDMI=5, DP=10) duplicated on the same adapter+source -> false.
        assert!(!ccd_paths_share_source_with_virtual_target(&[
            (1, 0, 0, 5),
            (1, 0, 0, 10),
        ]));

        // Two distinct adapters both using source_id=0 (one physical, one indirect virtual=17) -> false.
        assert!(!ccd_paths_share_source_with_virtual_target(&[
            (1, 0, 0, 5),
            (2, 0, 0, 17),
        ]));

        // Same (adapter_low, adapter_high, source_id) cloning physical (5) + indirect virtual (17 or 16) -> true.
        assert!(ccd_paths_share_source_with_virtual_target(&[
            (1, 0, 0, 5),
            (1, 0, 0, 17),
        ]));
        assert!(ccd_paths_share_source_with_virtual_target(&[
            (1, 0, 2, 5),
            (1, 0, 2, 16),
        ]));
    }

    #[test]
    fn win_smart_relative_detector_ignores_headless_and_touch_suppression() {
        let mut det = WinSmartRelativeCursorDetector::default();
        // Headless (`mouse_present = false`) never activates even with tight clip + hidden cursor.
        for t in [100u64, 300, 600] {
            assert!(!det.update(WinSmartRelativeCursorSample {
                now_ms: t,
                mouse_present: false,
                cursor_suppressed: false,
                cursor_showing: false,
                has_hcursor: false,
                is_tight_clip: true,
                is_sub_monitor_clip: true,
                cursor_in_clip_rect: true,
                is_shell_foreground: false,
                cursor_pos: (960, 540),
                remote_move_dist_px: t,
                last_remote_move_ms: t,
                last_remote_key_ms: 0,
            }));
        }
        // Touch-suppressed (`cursor_suppressed = true`) stays false and resets active state.
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 1000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        assert!(det.update(WinSmartRelativeCursorSample {
            now_ms: 1200,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 1240,
            mouse_present: true,
            cursor_suppressed: true,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 200,
            last_remote_move_ms: 1240,
            last_remote_key_ms: 0,
        }));
        // Shell foreground (`Progman`/`WorkerW`/`Shell_TrayWnd`) also resets immediately.
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 2000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        assert!(det.update(WinSmartRelativeCursorSample {
            now_ms: 2210,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 2250,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: true,
            cursor_pos: (960, 540),
            remote_move_dist_px: 300,
            last_remote_move_ms: 2250,
            last_remote_key_ms: 0,
        }));
    }

    #[test]
    fn win_smart_relative_detector_ignores_typing_and_video_idle_hide() {
        let mut det = WinSmartRelativeCursorDetector::default();
        // Video player / typing hides cursor with zero motion while hidden and no clip rect.
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 1000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (500, 500),
            remote_move_dist_px: 100,
            last_remote_move_ms: 500,
            last_remote_key_ms: 1000,
        }));
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 6000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (500, 500),
            remote_move_dist_px: 100,
            last_remote_move_ms: 500,
            last_remote_key_ms: 5900,
        }));
        // Instant show on mouse move keeps detector false.
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 6010,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (520, 500),
            remote_move_dist_px: 120,
            last_remote_move_ms: 6010,
            last_remote_key_ms: 5900,
        }));
    }

    #[test]
    fn win_smart_relative_detector_engages_on_tight_clip_and_hysteresis_exits() {
        let mut det = WinSmartRelativeCursorDetector::default();
        // Tight clip with cursor OUTSIDE clip rect must NOT trigger.
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 500,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (100, 100),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 800,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (100, 100),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));

        // Reset via visible tick, then tight clip with cursor inside engages at 200ms.
        let _ = det.update(WinSmartRelativeCursorSample {
            now_ms: 900,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        });
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 1000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 1199,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        // Engages at 200ms hidden with tight clip + cursor inside clip rect.
        assert!(det.update(WinSmartRelativeCursorSample {
            now_ms: 1200,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: true,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        // Remains locked during idle pause while hidden.
        assert!(det.update(WinSmartRelativeCursorSample {
            now_ms: 5000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 0,
            last_remote_key_ms: 0,
        }));
        // Exits only after 50ms of visible cursor.
        assert!(det.update(WinSmartRelativeCursorSample {
            now_ms: 5100,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 5100,
            last_remote_key_ms: 0,
        }));
        assert!(det.update(WinSmartRelativeCursorSample {
            now_ms: 5149,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 5149,
            last_remote_key_ms: 0,
        }));
        assert!(!det.update(WinSmartRelativeCursorSample {
            now_ms: 5150,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 5150,
            last_remote_key_ms: 0,
        }));
    }

    #[test]
    fn win_smart_relative_detector_engages_on_pinned_hidden_motion_and_rejects_free_cursor_none() {
        // 1. UE4/Unity/RawInput: hidden cursor (`has_hcursor = false`) + sustained post-hide
        //    motion + cursor pinned/warped engages after 250ms of post-hide motion.
        let mut det_ue4 = WinSmartRelativeCursorDetector::default();
        assert!(!det_ue4.update(WinSmartRelativeCursorSample {
            now_ms: 3000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 100,
            last_remote_move_ms: 2900,
            last_remote_key_ms: 0,
        }));
        assert!(!det_ue4.update(WinSmartRelativeCursorSample {
            now_ms: 3150,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (966, 542),
            remote_move_dist_px: 180,
            last_remote_move_ms: 3150,
            last_remote_key_ms: 0,
        }));
        assert!(!det_ue4.update(WinSmartRelativeCursorSample {
            now_ms: 3399,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 260,
            last_remote_move_ms: 3399,
            last_remote_key_ms: 0,
        }));
        assert!(det_ue4.update(WinSmartRelativeCursorSample {
            now_ms: 3400,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 260,
            last_remote_move_ms: 3399,
            last_remote_key_ms: 0,
        }));
        // Opening pause menu (`cursor_showing = true`, `has_hcursor = true`) exits after 50ms.
        assert!(det_ue4.update(WinSmartRelativeCursorSample {
            now_ms: 3450,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (980, 550),
            remote_move_dist_px: 280,
            last_remote_move_ms: 3450,
            last_remote_key_ms: 0,
        }));
        assert!(det_ue4.update(WinSmartRelativeCursorSample {
            now_ms: 3499,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (990, 555),
            remote_move_dist_px: 290,
            last_remote_move_ms: 3499,
            last_remote_key_ms: 0,
        }));
        assert!(!det_ue4.update(WinSmartRelativeCursorSample {
            now_ms: 3500,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: true,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (1000, 560),
            remote_move_dist_px: 300,
            last_remote_move_ms: 3500,
            last_remote_key_ms: 0,
        }));

        // 2. Free-moving CSS `cursor: none` browser/video player (`has_hcursor = false`, cursor
        //    displacement matches remote move distance) MUST be rejected.
        let mut det_web = WinSmartRelativeCursorDetector::default();
        assert!(!det_web.update(WinSmartRelativeCursorSample {
            now_ms: 4000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (400, 300),
            remote_move_dist_px: 0,
            last_remote_move_ms: 3900,
            last_remote_key_ms: 0,
        }));
        for (t, x, dist) in [
            (4150u64, 480, 80u64),
            (4300, 580, 180),
            (4500, 700, 300),
            (4800, 850, 450),
        ] {
            assert!(!det_web.update(WinSmartRelativeCursorSample {
                now_ms: t,
                mouse_present: true,
                cursor_suppressed: false,
                cursor_showing: false,
                has_hcursor: false,
                is_tight_clip: false,
                is_sub_monitor_clip: false,
                cursor_in_clip_rect: false,
                is_shell_foreground: false,
                cursor_pos: (x, 300),
                remote_move_dist_px: dist,
                last_remote_move_ms: t,
                last_remote_key_ms: 0,
            }));
        }

        // 3. Warped cursor (`post_hide_dist = 200`, moved out to 60px then warped back to 10px)
        //    satisfies `cur_disp * 4 < post_hide_dist` and engages after 250ms.
        let mut det_warp = WinSmartRelativeCursorDetector::default();
        assert!(!det_warp.update(WinSmartRelativeCursorSample {
            now_ms: 5000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 4900,
            last_remote_key_ms: 0,
        }));
        assert!(!det_warp.update(WinSmartRelativeCursorSample {
            now_ms: 5120,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (1020, 540),
            remote_move_dist_px: 60,
            last_remote_move_ms: 5120,
            last_remote_key_ms: 0,
        }));
        assert!(det_warp.update(WinSmartRelativeCursorSample {
            now_ms: 5380,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (970, 540),
            remote_move_dist_px: 200,
            last_remote_move_ms: 5380,
            last_remote_key_ms: 0,
        }));
    }

    #[test]
    fn win_smart_relative_detector_rejects_sub_monitor_clip_typing_hide_and_idle_first_nudge() {
        // 4. Work-area `is_sub_monitor_clip` + `SPI_GETMOUSEVANISH` typing hide (`cursor_showing = false`,
        //    `has_hcursor = true`) MUST be rejected even with sustained remote motion.
        let mut det = WinSmartRelativeCursorDetector::default();
        for t in [1000u64, 1150, 1300, 1800, 2600] {
            assert!(!det.update(WinSmartRelativeCursorSample {
                now_ms: t,
                mouse_present: true,
                cursor_suppressed: false,
                cursor_showing: false,
                has_hcursor: true,
                is_tight_clip: false,
                is_sub_monitor_clip: true,
                cursor_in_clip_rect: true,
                is_shell_foreground: false,
                cursor_pos: (500, 500),
                remote_move_dist_px: t - 1000,
                last_remote_move_ms: t,
                last_remote_key_ms: t,
            }));
        }

        // 5. Idle-hide first-nudge: after a long idle hide, first motion does NOT fire in 8ms
        //    (requires 250ms of sustained post-hide motion + pinned/warped cursor).
        let mut det_idle = WinSmartRelativeCursorDetector::default();
        assert!(!det_idle.update(WinSmartRelativeCursorSample {
            now_ms: 1000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 500,
            last_remote_move_ms: 900,
            last_remote_key_ms: 0,
        }));
        assert!(!det_idle.update(WinSmartRelativeCursorSample {
            now_ms: 6000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 620,
            last_remote_move_ms: 6000,
            last_remote_key_ms: 0,
        }));
        assert!(!det_idle.update(WinSmartRelativeCursorSample {
            now_ms: 6008,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 640,
            last_remote_move_ms: 6008,
            last_remote_key_ms: 0,
        }));
        assert!(!det_idle.update(WinSmartRelativeCursorSample {
            now_ms: 6249,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 700,
            last_remote_move_ms: 6249,
            last_remote_key_ms: 0,
        }));
        assert!(det_idle.update(WinSmartRelativeCursorSample {
            now_ms: 6250,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 700,
            last_remote_move_ms: 6249,
            last_remote_key_ms: 0,
        }));

        // 6. Recent typing (< 1200ms) blocks unclipped hidden-camera lock even when `!has_hcursor`
        //    and cursor is pinned; once typing age reaches 1200ms it can engage.
        let mut det_type = WinSmartRelativeCursorDetector::default();
        assert!(!det_type.update(WinSmartRelativeCursorSample {
            now_ms: 1000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 0,
            last_remote_move_ms: 900,
            last_remote_key_ms: 1000,
        }));
        assert!(!det_type.update(WinSmartRelativeCursorSample {
            now_ms: 1200,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 120,
            last_remote_move_ms: 1200,
            last_remote_key_ms: 1000,
        }));
        assert!(!det_type.update(WinSmartRelativeCursorSample {
            now_ms: 2199,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 200,
            last_remote_move_ms: 2199,
            last_remote_key_ms: 1000,
        }));
        assert!(det_type.update(WinSmartRelativeCursorSample {
            now_ms: 2200,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: false,
            is_tight_clip: false,
            is_sub_monitor_clip: false,
            cursor_in_clip_rect: false,
            is_shell_foreground: false,
            cursor_pos: (960, 540),
            remote_move_dist_px: 200,
            last_remote_move_ms: 2199,
            last_remote_key_ms: 1000,
        }));

        // 7. VMware-style sub-monitor ClipCursor + hidden cursor (`cursor_showing=false` even when
        //    `has_hcursor=true`) engages Branch C after 250ms with post-hide motion, and stays off
        //    during recent typing.
        let mut det_vm = WinSmartRelativeCursorDetector::default();
        assert!(!det_vm.update(WinSmartRelativeCursorSample {
            now_ms: 1000,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: true,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (800, 450),
            remote_move_dist_px: 0,
            last_remote_move_ms: 900,
            last_remote_key_ms: 1000,
        }));
        assert!(!det_vm.update(WinSmartRelativeCursorSample {
            now_ms: 1300,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: true,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (860, 470),
            remote_move_dist_px: 80,
            last_remote_move_ms: 1300,
            last_remote_key_ms: 1000,
        }));
        assert!(det_vm.update(WinSmartRelativeCursorSample {
            now_ms: 2250,
            mouse_present: true,
            cursor_suppressed: false,
            cursor_showing: false,
            has_hcursor: true,
            is_tight_clip: false,
            is_sub_monitor_clip: true,
            cursor_in_clip_rect: true,
            is_shell_foreground: false,
            cursor_pos: (805, 452),
            remote_move_dist_px: 120,
            last_remote_move_ms: 2250,
            last_remote_key_ms: 1000,
        }));
    }

    #[test]
    fn downscale_rgba_short_edge_uses_centered_bilinear_weights() {
        // 300x300 -> 200x200 (1.5x non-integer ratio):
        // At dx=0, dy=0: pos = (1 * 300 * 128) / 200 - 128 = 192 - 128 = 64 (0.25 px),
        // weighting pixel(0,0) by 192/256 and neighbors by 64/256 instead of uncentered 50/50.
        let (w, h) = (300u32, 300u32);
        let mut src = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let idx = ((y * w + x) * 4) as usize;
                let r = if x == 0 { 200 } else { 0 };
                let g = if x + 1 == w { 200 } else { 0 };
                src[idx] = r;
                src[idx + 1] = g;
                src[idx + 2] = 100;
                src[idx + 3] = 255;
            }
        }
        let (dw, dh, out) = super::downscale_rgba_short_edge(w, h, &src, 200).expect("downscaled");
        assert_eq!((dw, dh), (200, 200));
        // Leftmost pixel (dx=0) must be symmetrically mirrored by rightmost pixel (dx=199):
        // 200 * 0.75 = 150 (whereas old uncentered top-left box gave 100 on left and 200 on right!).
        let left_r = out[0];
        let right_g = out[((dw - 1) * 4 + 1) as usize];
        assert_eq!(left_r, 150);
        assert_eq!(right_g, 150);
        assert_eq!(out[2], 100);
        assert_eq!(out[3], 255);
    }

    #[test]
    fn windows_lockscreen_input_helpers_cover_fallback_masks_pulse_and_respawn() {
        let write_masks = super::win_input_desktop_access_masks(true);
        assert_eq!(write_masks, &[0x1000_0000, 0x01FF, 0x0089, 0x0081]);
        let read_masks = super::win_input_desktop_access_masks(false);
        assert_eq!(read_masks, &[0x0001, 0x01FF, 0x1000_0000]);

        const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
        const MOUSEEVENTF_LEFTUP: u32 = 0x0004;
        assert!(super::should_emit_winlogon_click_wake_pulse(
            true,
            false,
            MOUSEEVENTF_LEFTDOWN
        ));
        assert!(!super::should_emit_winlogon_click_wake_pulse(
            true,
            true,
            MOUSEEVENTF_LEFTDOWN
        ));
        assert!(!super::should_emit_winlogon_click_wake_pulse(
            true,
            false,
            MOUSEEVENTF_LEFTUP
        ));
        assert!(!super::should_emit_winlogon_click_wake_pulse(
            true,
            false,
            0
        ));
        assert!(!super::should_emit_winlogon_click_wake_pulse(
            false,
            false,
            MOUSEEVENTF_LEFTDOWN
        ));

        assert!(super::should_respawn_bound_input_worker(
            false,
            "Winlogon",
            Some("Winlogon")
        ));
        assert!(super::should_respawn_bound_input_worker(
            true,
            "",
            Some("Winlogon")
        ));
        assert!(super::should_respawn_bound_input_worker(
            true,
            "Default",
            Some("Winlogon")
        ));
        assert!(super::should_respawn_bound_input_worker(
            true,
            "Winlogon",
            Some("Default")
        ));
        assert!(!super::should_respawn_bound_input_worker(
            true,
            "Winlogon",
            Some("winlogon")
        ));
        assert!(!super::should_respawn_bound_input_worker(
            true,
            "Winlogon",
            None
        ));
    }

    #[test]
    fn uipi_requires_system_bridge_covers_admin_vs_system_consent_and_uiaccess() {
        const MEDIUM_IL: u32 = 0x2000;
        const HIGH_IL: u32 = 0x3000;
        const SYSTEM_IL: u32 = 0x4000;

        // Medium -> Medium / High / System
        assert!(!super::uipi_requires_system_bridge(
            MEDIUM_IL, false, MEDIUM_IL, false
        ));
        assert!(super::uipi_requires_system_bridge(
            MEDIUM_IL, false, HIGH_IL, false
        ));
        assert!(super::uipi_requires_system_bridge(
            MEDIUM_IL, false, MEDIUM_IL, true
        ));
        // Elevated Admin host (`High`, UIAccess=0) -> normal Admin window
        assert!(!super::uipi_requires_system_bridge(
            HIGH_IL, false, HIGH_IL, false
        ));
        // Elevated Admin host -> UIAccess window (`osk.exe`, Windows Security)
        assert!(super::uipi_requires_system_bridge(
            HIGH_IL, false, HIGH_IL, true
        ));
        // Elevated Admin host -> `consent.exe` on `WinSta0\Default` (`System`, UIAccess=1)
        assert!(super::uipi_requires_system_bridge(
            HIGH_IL, false, SYSTEM_IL, true
        ));
        // SYSTEM + UIAccess worker -> anything on desktop
        assert!(!super::uipi_requires_system_bridge(
            SYSTEM_IL, true, SYSTEM_IL, true
        ));
    }

    #[test]
    fn windows_uiaccess_task_switch_detection_covers_alt_tab_and_win_tab() {
        // Alt+Tab / Alt+Shift+Tab / Alt+Esc / Win+Tab without UIAccess
        assert!(super::is_windows_uiaccess_task_switch_hid(
            false, 0x2B, true, 0x04, 0x00
        ));
        assert!(super::is_windows_uiaccess_task_switch_hid(
            false, 0x2B, true, 0x00, 0x40
        ));
        assert!(super::is_windows_uiaccess_task_switch_hid(
            false, 0x29, true, 0x04, 0x00
        ));
        assert!(super::is_windows_uiaccess_task_switch_hid(
            false, 0x2B, true, 0x08, 0x00
        ));
        // Key-up, plain Tab, or caller already possessing UIAccess
        assert!(!super::is_windows_uiaccess_task_switch_hid(
            false, 0x2B, false, 0x04, 0x00
        ));
        assert!(!super::is_windows_uiaccess_task_switch_hid(
            false, 0x2B, true, 0x00, 0x00
        ));
        assert!(!super::is_windows_uiaccess_task_switch_hid(
            true, 0x2B, true, 0x04, 0x00
        ));

        assert!(super::is_windows_uiaccess_task_switch_combo(
            false, "Alt+Tab"
        ));
        assert!(super::is_windows_uiaccess_task_switch_combo(
            false,
            "alt+shift+tab"
        ));
        assert!(super::is_windows_uiaccess_task_switch_combo(
            false, "Win+Tab"
        ));
        assert!(super::is_windows_uiaccess_task_switch_combo(
            false, "Alt-Esc"
        ));
        assert!(!super::is_windows_uiaccess_task_switch_combo(
            true, "Alt+Tab"
        ));
        assert!(!super::is_windows_uiaccess_task_switch_combo(
            false, "Ctrl+Shift+Esc"
        ));

        assert_eq!(
            super::held_modifier_hid_usages_from_mask(0x04 | 0x02),
            vec![0xE1, 0xE2]
        );
        assert!(super::held_modifier_hid_usages_from_mask(0).is_empty());
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn win_pointer_touch_info_matches_win32_x64_abi_sizes() {
        assert_eq!(std::mem::size_of::<super::WinPointerInfo>(), 96);
        assert_eq!(std::mem::size_of::<super::WinPointerTouchInfo>(), 144);
    }

    #[test]
    fn win_touch_state_single_tap_and_idle_sweep_noop() {
        let mut st = super::WinTouchState::default();
        // Idle 10-slot lift sweep is a complete no-op.
        let sweep: Vec<_> = (0..10u32)
            .map(|slot| super::WinTouchContactInput {
                slot,
                tracking_id: -1,
                px: 0,
                py: 0,
                pressure: 0,
            })
            .collect();
        let (pre, pri) = st.build_frames(&sweep);
        assert!(pre.is_none());
        assert!(pri.is_empty());
        assert!(!st.has_active());

        // Single finger DOWN.
        let (pre, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 0,
            tracking_id: 7,
            px: 400,
            py: 300,
            pressure: 500,
        }]);
        assert!(pre.is_none());
        assert_eq!(pri.len(), 1);
        assert_eq!(pri[0].pointer_info.pointer_id, 0);
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_DOWN
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
                | super::WIN_POINTER_FLAG_PRIMARY
        );
        assert_eq!(pri[0].pressure, (500 * 1024) / 1000);
        assert_eq!(pri[0].orientation, 90);
        assert_eq!(
            pri[0].rc_contact,
            super::WinRect {
                left: 398,
                top: 298,
                right: 402,
                bottom: 302,
            }
        );
        assert_eq!(
            pri[0].touch_mask,
            super::WIN_TOUCH_MASK_CONTACTAREA
                | super::WIN_TOUCH_MASK_ORIENTATION
                | super::WIN_TOUCH_MASK_PRESSURE
        );
        assert!(st.has_active());

        // Lift with (0, 0) reuses last known coordinates (400, 300) and retains PRIMARY | CONFIDENCE.
        let (pre, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 0,
            tracking_id: -1,
            px: 0,
            py: 0,
            pressure: 0,
        }]);
        assert!(pre.is_none());
        assert_eq!(pri.len(), 1);
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UP
                | super::WIN_POINTER_FLAG_CONFIDENCE
                | super::WIN_POINTER_FLAG_PRIMARY
        );
        assert_eq!(
            pri[0].pointer_info.pt_pixel_location,
            super::WinPoint { x: 400, y: 300 }
        );
        assert_eq!(pri[0].pressure, 0);
        assert!(!st.has_active());

        // Second tap on a different slot acquires PRIMARY cleanly after full lift.
        let (_, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 2,
            tracking_id: 8,
            px: 200,
            py: 150,
            pressure: 400,
        }]);
        assert_eq!(pri.len(), 1);
        assert_eq!(pri[0].pointer_info.pointer_id, 2);
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_DOWN
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
                | super::WIN_POINTER_FLAG_PRIMARY
        );
    }

    #[test]
    fn win_touch_state_pinch_preserves_untouched_active_finger_and_dedups() {
        let mut st = super::WinTouchState::default();
        let (_, pri) = st.build_frames(&[
            super::WinTouchContactInput {
                slot: 0,
                tracking_id: 1,
                px: 100,
                py: 200,
                pressure: 600,
            },
            super::WinTouchContactInput {
                slot: 1,
                tracking_id: 2,
                px: 300,
                py: 400,
                pressure: 600,
            },
            // Out-of-range slot ignored, duplicate slot 1 last-entry wins.
            super::WinTouchContactInput {
                slot: 10,
                tracking_id: 99,
                px: 1,
                py: 1,
                pressure: 100,
            },
            super::WinTouchContactInput {
                slot: 1,
                tracking_id: 2,
                px: 320,
                py: 420,
                pressure: 700,
            },
        ]);
        assert_eq!(pri.len(), 2);
        assert_eq!(
            pri.iter()
                .filter(|c| (c.pointer_info.pointer_flags & super::WIN_POINTER_FLAG_PRIMARY) != 0)
                .count(),
            1
        );
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_DOWN
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
                | super::WIN_POINTER_FLAG_PRIMARY
        );
        assert_eq!(
            pri[1].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_DOWN
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
        );
        assert_eq!(pri[1].pointer_info.pt_pixel_location, super::WinPoint { x: 320, y: 420 });

        // Update only slot 1; slot 0 must still be emitted as UPDATE | INRANGE | INCONTACT | CONFIDENCE | PRIMARY.
        let (pre, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 1,
            tracking_id: 2,
            px: 360,
            py: 460,
            pressure: 700,
        }]);
        assert!(pre.is_none());
        assert_eq!(pri.len(), 2);
        assert_eq!(pri[0].pointer_info.pointer_id, 0);
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UPDATE
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
                | super::WIN_POINTER_FLAG_PRIMARY
        );
        assert_eq!(pri[0].pointer_info.pt_pixel_location, super::WinPoint { x: 100, y: 200 });
        assert_eq!(pri[1].pointer_info.pointer_id, 1);
        assert_eq!(
            pri[1].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UPDATE
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
        );
        assert_eq!(pri[1].pointer_info.pt_pixel_location, super::WinPoint { x: 360, y: 460 });

        // Primary slot 0 lifts while slot 1 stays down: slot 0 keeps PRIMARY on UP,
        // and slot 1 is NOT promoted mid-gesture.
        let (_, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 0,
            tracking_id: -1,
            px: 0,
            py: 0,
            pressure: 0,
        }]);
        assert_eq!(pri.len(), 2);
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UP
                | super::WIN_POINTER_FLAG_CONFIDENCE
                | super::WIN_POINTER_FLAG_PRIMARY
        );
        assert_eq!(
            pri[1].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UPDATE
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
        );
        let (_, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 1,
            tracking_id: 2,
            px: 380,
            py: 480,
            pressure: 700,
        }]);
        assert_eq!(pri.len(), 1);
        assert_eq!(
            pri[0].pointer_info.pointer_flags & super::WIN_POINTER_FLAG_PRIMARY,
            0
        );
    }

    #[test]
    fn win_touch_state_rollover_emits_pre_cancel_and_preserves_other_fingers() {
        let mut st = super::WinTouchState::default();
        let _ = st.build_frames(&[
            super::WinTouchContactInput {
                slot: 0,
                tracking_id: 1,
                px: 10,
                py: 20,
                pressure: 500,
            },
            super::WinTouchContactInput {
                slot: 1,
                tracking_id: 2,
                px: 50,
                py: 60,
                pressure: 500,
            },
        ]);

        // Slot 0 changes tracking_id from 1 -> 9 while slot 1 stays down.
        let (pre_opt, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 0,
            tracking_id: 9,
            px: 15,
            py: 25,
            pressure: 400,
        }]);
        let pre = pre_opt.expect("rollover must emit pre-cancel frame");
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0].pointer_info.pointer_id, 0);
        assert_eq!(
            pre[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UP
                | super::WIN_POINTER_FLAG_CANCELED
                | super::WIN_POINTER_FLAG_PRIMARY
        );
        assert_eq!(pre[0].pointer_info.pt_pixel_location, super::WinPoint { x: 10, y: 20 });
        assert_eq!(pre[1].pointer_info.pointer_id, 1);
        assert_eq!(
            pre[1].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UPDATE
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
        );
        assert!(
            pre.iter()
                .filter(|c| (c.pointer_info.pointer_flags & super::WIN_POINTER_FLAG_PRIMARY) != 0)
                .count()
                <= 1
        );

        // Primary frame starts new DOWN on slot 0 and keeps slot 1 updated without promoting mid-gesture.
        assert_eq!(pri.len(), 2);
        assert_eq!(pri[0].pointer_info.pointer_id, 0);
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_DOWN
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
        );
        assert_eq!(pri[0].pointer_info.pt_pixel_location, super::WinPoint { x: 15, y: 25 });
        assert_eq!(pri[1].pointer_info.pointer_id, 1);
        assert_eq!(
            pri[1].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UPDATE
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
        );
    }

    #[test]
    fn win_touch_state_build_cancel_all_frame_clears_active() {
        let mut st = super::WinTouchState::default();
        let _ = st.build_frames(&[
            super::WinTouchContactInput {
                slot: 0,
                tracking_id: 1,
                px: 10,
                py: 20,
                pressure: 500,
            },
            super::WinTouchContactInput {
                slot: 3,
                tracking_id: 4,
                px: 70,
                py: 80,
                pressure: 500,
            },
        ]);
        let cancel = st.build_cancel_all_frame();
        assert_eq!(cancel.len(), 2);
        assert_eq!(
            cancel[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UP
                | super::WIN_POINTER_FLAG_CANCELED
                | super::WIN_POINTER_FLAG_PRIMARY
        );
        assert_eq!(
            cancel[1].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_UP | super::WIN_POINTER_FLAG_CANCELED
        );
        for c in &cancel {
            assert_eq!(c.pressure, 0);
        }
        assert!(!st.has_active());
        assert!(st.build_cancel_all_frame().is_empty());

        // Subsequent touch after cancel-all acquires PRIMARY cleanly on the new lowest slot.
        let (_, pri) = st.build_frames(&[super::WinTouchContactInput {
            slot: 3,
            tracking_id: 10,
            px: 90,
            py: 100,
            pressure: 500,
        }]);
        assert_eq!(pri.len(), 1);
        assert_eq!(
            pri[0].pointer_info.pointer_flags,
            super::WIN_POINTER_FLAG_DOWN
                | super::WIN_POINTER_FLAG_INRANGE
                | super::WIN_POINTER_FLAG_INCONTACT
                | super::WIN_POINTER_FLAG_CONFIDENCE
                | super::WIN_POINTER_FLAG_PRIMARY
        );
    }

    #[test]
    fn win_clip_cursor_escape_policy_handles_vmware_sub_monitor_clip() {
        let virt = (0, 0, 2560, 1440);
        let vmware_clip = (300, 150, 1900, 1150);
        // Inside clip -> false
        assert!(!super::should_clear_host_clip_cursor(
            false, true, 500, 500, vmware_clip, virt
        ));
        // Hover only outside clip -> false
        assert!(!super::should_clear_host_clip_cursor(
            false, false, 100, 100, vmware_clip, virt
        ));
        // Relative delta -> false
        assert!(!super::should_clear_host_clip_cursor(
            true, true, 100, 100, vmware_clip, virt
        ));
        // Full virtual screen clip -> false
        assert!(!super::should_clear_host_clip_cursor(
            false, true, -10, 100, (0, 0, 2560, 1440), virt
        ));
        // Button-down strictly outside sub-monitor clip -> true
        assert!(super::should_clear_host_clip_cursor(
            false, true, 100, 100, vmware_clip, virt
        ));
        assert!(super::should_clear_host_clip_cursor(
            false, true, 1900, 500, vmware_clip, virt
        ));
    }

    #[test]
    fn win_uac_bridge_next_mods_clears_shift_ctrl_alt_win_symmetrically() {
        // Unrelated non-modifier key-up with modifiers=0 clears all stale modifier families
        // including Shift (0x02 | 0x20).
        let stale = 0x01 | 0x02 | 0x04 | 0x08 | 0x10 | 0x20 | 0x40 | 0x80;
        assert_eq!(super::compute_uac_bridge_next_mods(stale, 0x04, false, 0), 0);

        // Releasing LShift alone while RShift is reported held keeps RShift (0x20).
        assert_eq!(
            super::compute_uac_bridge_next_mods(0x02 | 0x20, 0xE1, false, 0x20),
            0x20
        );
        // Releasing LShift when caller reports no Shift bits clears LShift and keeps unrelated Ctrl.
        assert_eq!(
            super::compute_uac_bridge_next_mods(0x01 | 0x02, 0xE1, false, 0x01),
            0x01
        );
        // Pressing Shift sets both key bit and caller modifiers.
        assert_eq!(
            super::compute_uac_bridge_next_mods(0, 0xE1, true, 0x02),
            0x02
        );
    }

    #[test]
    fn win_vm_guest_window_class_matches_known_hypervisors() {
        assert!(super::is_windows_vm_guest_window_class("MKSEmbedded"));
        assert!(super::is_windows_vm_guest_window_class("vmuiframe"));
        assert!(super::is_windows_vm_guest_window_class("VMPlayerFrame"));
        assert!(super::is_windows_vm_guest_window_class("VMRC"));
        assert!(super::is_windows_vm_guest_window_class("vmrcframe"));
        assert!(super::is_windows_vm_guest_window_class("MKSWindow"));
        assert!(super::is_windows_vm_guest_window_class("mkswindow#0"));
        assert!(super::is_windows_vm_guest_window_class("VirtualBoxVM"));
        assert!(super::is_windows_vm_guest_window_class("qemu"));
        assert!(!super::is_windows_vm_guest_window_class("Chrome_WidgetWin_1"));
    }

    #[test]
    fn looks_like_binary_png_text_guards_raw_headers_and_allows_normal_text() {
        assert!(super::looks_like_binary_png_text("\u{0089}PNG\r\n\x1a\n"));
        assert!(super::looks_like_binary_png_text("\u{2030}PNG\r\n\x1a\n\0\0\0\rIHDR"));
        assert!(super::looks_like_binary_png_text("\u{FFFD}PNG\r\n\x1a\n"));
        assert!(super::looks_like_binary_png_text("PNG\r\n\x1a\n"));
        assert!(super::looks_like_binary_png_text("PNG\r\n\x1a\n\0\0\0\rIHDR"));
        assert!(super::looks_like_binary_png_text("\u{FEFF}\u{0089}PNG\r\n\x1a\n"));
        assert!(super::looks_like_binary_png_text("xPNG\x1a\n\0\0\0\rIHDRrest"));

        assert!(!super::looks_like_binary_png_text(""));
        assert!(!super::looks_like_binary_png_text("PNG"));
        assert!(!super::looks_like_binary_png_text("hello.png"));
        assert!(!super::looks_like_binary_png_text(
            "The PNG spec starts with an IHDR chunk."
        ));
        assert!(!super::looks_like_binary_png_text("PNG\nnot binary\nIHDR"));
        assert!(!super::looks_like_binary_png_text(
            &format!("{}PNG\x1a\n\0\0\0\rIHDR", "a".repeat(32))
        ));
    }

    #[test]
    fn dibv4_bitfields_duplicate_masks_decode_properly() {
        let mut dibv4 = vec![0u8; 108 + 12 + 4];
        dibv4[0..4].copy_from_slice(&108u32.to_le_bytes());
        dibv4[4..8].copy_from_slice(&1i32.to_le_bytes());
        dibv4[8..12].copy_from_slice(&(-1i32).to_le_bytes()); // top-down
        dibv4[12..14].copy_from_slice(&1u16.to_le_bytes());
        dibv4[14..16].copy_from_slice(&32u16.to_le_bytes());
        dibv4[16..20].copy_from_slice(&3u32.to_le_bytes()); // BI_BITFIELDS
        dibv4[40..44].copy_from_slice(&0x00FF_0000u32.to_le_bytes()); // R
        dibv4[44..48].copy_from_slice(&0x0000_FF00u32.to_le_bytes()); // G
        dibv4[48..52].copy_from_slice(&0x0000_00FFu32.to_le_bytes()); // B
        dibv4[52..56].copy_from_slice(&0xFF00_0000u32.to_le_bytes()); // A
        let dup_masks = dibv4[40..52].to_vec();
        dibv4[108..120].copy_from_slice(&dup_masks);
        // Pixel: ARGB blue = 0xFF0000FF -> LE [0xFF, 0x00, 0x00, 0xFF]
        dibv4[120..124].copy_from_slice(&[0xFF, 0x00, 0x00, 0xFF]);
        let png = dib_to_png_bytes(&dibv4).expect("CF_DIBV4 with duplicate masks must decode");
        let dec = png::Decoder::new(std::io::Cursor::new(&png));
        let mut reader = dec.read_info().unwrap();
        let mut buf = vec![0u8; reader.output_buffer_size().unwrap()];
        let info = reader.next_frame(&mut buf).unwrap();
        assert_eq!(info.color_type, png::ColorType::Rgb);
        assert_eq!(&buf[..info.buffer_size()], &[0, 0, 255]);
    }

    #[test]
    fn win_vm_guest_process_name_matches_known_hypervisors() {
        assert!(super::is_windows_vm_guest_process_name("vmware.exe"));
        assert!(super::is_windows_vm_guest_process_name("VMWARE-VMX.EXE"));
        assert!(super::is_windows_vm_guest_process_name("vmware-vmx-debug.exe"));
        assert!(super::is_windows_vm_guest_process_name("vmware-vmx-stats.exe"));
        assert!(super::is_windows_vm_guest_process_name("vmware-kvm.exe"));
        assert!(super::is_windows_vm_guest_process_name("mkssandbox.exe"));
        assert!(super::is_windows_vm_guest_process_name("MKSSANDBOX-DEBUG.EXE"));
        assert!(super::is_windows_vm_guest_process_name("mkssandbox-stats.exe"));
        assert!(super::is_windows_vm_guest_process_name("vmplayer.exe"));
        assert!(super::is_windows_vm_guest_process_name("VMRC.exe"));
        assert!(super::is_windows_vm_guest_process_name("VirtualBoxVM.exe"));
        assert!(super::is_windows_vm_guest_process_name(
            "qemu-system-x86_64.exe"
        ));
        assert!(super::is_windows_vm_guest_process_name(
            r"C:\Program Files (x86)\VMware\VMware Workstation\vmware.exe"
        ));
        assert!(super::is_windows_vm_guest_process_name(
            r"C:\Program Files (x86)\VMware\VMware Workstation\x64\mkssandbox.exe"
        ));
        assert!(!super::is_windows_vm_guest_process_name("notepad.exe"));
        assert!(!super::is_windows_vm_guest_process_name("qemu-system-x86_64"));
    }

    #[test]
    fn win_vm_guest_uac_bridge_packet_classifies_all_krp_variants() {
        use kuku_core::TouchSlotCommand;
        use kuku_proto::{
            KrpInputPacket, NavActionCode, TrackpadGestureKind, TrackpadGesturePhase,
        };

        assert!(super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::HidKey {
                usb_hid_usage: 0x04,
                pressed: true,
                modifiers: 0,
                lock_flags: 0,
            }
        ));
        assert!(super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::TextCommit("hello".into())
        ));
        assert!(super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x01,
                x_or_dx: 1000,
                y_or_dy: 2000,
            }
        ));
        assert!(super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::WheelScroll {
                line_units: true,
                dx: 0.0,
                dy: -1.0,
                phase_flags: 0,
            }
        ));
        assert!(super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::Multitouch {
                normalized: true,
                slots: vec![TouchSlotCommand {
                    slot: 0,
                    tracking_id: 1,
                    x: 100,
                    y: 200,
                    pressure: 512,
                }],
            }
        ));
        assert!(super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::TrackpadGesture {
                kind: TrackpadGestureKind::Magnify,
                phase: TrackpadGesturePhase::Changed,
                value: 0.1,
                aux_value: 0.0,
            }
        ));

        assert!(!super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::NavAction(NavActionCode::Back)
        ));
        assert!(!super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::Gamepad {
                buttons: 0,
                lx: 0,
                ly: 0,
                rx: 0,
                ry: 0,
                lt: 0,
                rt: 0,
            }
        ));
        assert!(!super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::ReleaseAll
        ));
        assert!(!super::is_windows_vm_guest_uac_bridge_packet(
            &KrpInputPacket::TargetBind {
                target_id: "display-0".into(),
            }
        ));
    }

    #[test]
    fn win_text_commit_classification_and_timeouts_behave_deterministically() {
        use kuku_proto::KrpInputPacket;

        // Timeout scaling
        assert_eq!(
            super::compute_win_input_dispatch_timeout_ms(&KrpInputPacket::ReleaseAll),
            280
        );
        assert_eq!(
            super::compute_win_input_dispatch_timeout_ms(&KrpInputPacket::TextCommit(
                "hi".into()
            )),
            624
        );
        let long_txt = "a".repeat(200);
        assert_eq!(
            super::compute_win_input_dispatch_timeout_ms(&KrpInputPacket::TextCommit(long_txt)),
            3_000
        );
        let huge_txt = "x".repeat(5_000);
        assert_eq!(
            super::compute_win_input_dispatch_timeout_ms(&KrpInputPacket::TextCommit(huge_txt)),
            15_000
        );

        // Paced terminal/SSH/RDP/Java/X11/VNC classes
        assert!(super::is_windows_paced_text_window_class("TscShellContainerClass"));
        assert!(super::is_windows_paced_text_window_class("CASCADIA_HOSTING_WINDOW_CLASS"));
        assert!(super::is_windows_paced_text_window_class("ConsoleWindowClass"));
        assert!(super::is_windows_paced_text_window_class("AfxFrameOrView140u"));
        assert!(super::is_windows_paced_text_window_class("Afx:00400000:8:00010003:00000006"));
        assert!(super::is_windows_paced_text_window_class("PuTTY"));
        assert!(super::is_windows_paced_text_window_class("mintty"));
        assert!(super::is_windows_paced_text_window_class("MobaXtermForm"));
        assert!(super::is_windows_paced_text_window_class("SunAwtFrame"));
        assert!(super::is_windows_paced_text_window_class("TvnWindowClass"));
        assert!(!super::is_windows_paced_text_window_class("Chrome_WidgetWin_1"));
        assert!(!super::is_windows_paced_text_window_class(""));

        // VK-ASCII window classes (VM guests + X11/VNC/SDL, excluding standard Unicode/RDP)
        assert!(super::is_windows_vk_ascii_text_window_class("MKSEmbedded"));
        assert!(super::is_windows_vk_ascii_text_window_class("cygwin/x"));
        assert!(super::is_windows_vk_ascii_text_window_class("Xming"));
        assert!(super::is_windows_vk_ascii_text_window_class("VcXsrv"));
        assert!(super::is_windows_vk_ascii_text_window_class("TvnWindowClass"));
        assert!(super::is_windows_vk_ascii_text_window_class("vwr::CDesktopWindow"));
        assert!(super::is_windows_vk_ascii_text_window_class("SDL_app"));
        assert!(!super::is_windows_vk_ascii_text_window_class("TscShellContainerClass"));
        assert!(!super::is_windows_vk_ascii_text_window_class("Chrome_WidgetWin_1"));
        assert!(!super::is_windows_vk_ascii_text_window_class("CASCADIA_HOSTING_WINDOW_CLASS"));
    }

    #[test]
    fn win_android_emulator_classification_matches_ldplayer_mumu_bluestacks_and_skips_regular_apps() {
        assert!(super::is_windows_android_emulator_window_class("LDPlayerMainFrame"));
        assert!(super::is_windows_android_emulator_window_class("subWin"));
        assert!(super::is_windows_android_emulator_window_class("BlueStacksApp"));
        assert!(super::is_windows_android_emulator_window_class("nemudisplay"));
        assert!(!super::is_windows_android_emulator_window_class("Chrome_WidgetWin_1"));
        assert!(!super::is_windows_android_emulator_window_class("TXGuiFoundation"));
        assert!(!super::is_windows_android_emulator_window_class("RenderWindow"));
        // Android emulators must NOT be forced onto VK-ASCII text commit so CJK chat keeps KEYEVENTF_UNICODE.
        assert!(!super::is_windows_vk_ascii_text_window_class("LDPlayerMainFrame"));
        assert!(!super::is_windows_vk_ascii_text_window_class("subWin"));

        assert!(super::is_windows_android_emulator_process_name("dnplayer.exe"));
        assert!(super::is_windows_android_emulator_process_name(
            r"D:\LDPlayer\LDPlayer9\dnplayer.exe"
        ));
        assert!(super::is_windows_android_emulator_process_name("Ld9BoxHeadless.exe"));
        assert!(super::is_windows_android_emulator_process_name("MuMuNxDevice.exe"));
        assert!(super::is_windows_android_emulator_process_name("MuMuPlayer.exe"));
        assert!(super::is_windows_android_emulator_process_name("HD-Player.exe"));
        assert!(super::is_windows_android_emulator_process_name("Nox.exe"));
        assert!(super::is_windows_android_emulator_process_name("MEmu.exe"));
        assert!(super::is_windows_android_emulator_process_name("AndroidEmulatorEx.exe"));
        assert!(!super::is_windows_android_emulator_process_name("explorer.exe"));
        assert!(!super::is_windows_android_emulator_process_name("chrome.exe"));
        assert!(!super::is_windows_android_emulator_process_name("QQ.exe"));
    }

    #[test]
    fn win_wheel_detent_quantizer_promotes_discrete_dpi_notches_and_accumulates_smooth_streams() {
        let mut q = super::WinWheelDetentQuantizer::default();

        // 1. Regular non-emulator windows pass sub-120 pixel deltas straight through.
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-26), None, 0, false, false, 100),
            (Some(-26), None)
        );

        // 2. Legacy 0.1.9.040 controller (-115) & Windows 125%-200% DPI discrete wheel ticks
        //    (-96, -80, -60) immediately promote to full ±120 WHEEL_DELTA detents.
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-115), None, 0, false, true, 200),
            (Some(-120), None)
        );
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-80), None, 0, false, true, 240),
            (Some(-120), None)
        );
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(60), None, 0, false, true, 280),
            (Some(120), None)
        );

        // 3. Coalesced 2-notch DPI event (-160) emits -120 and carries -40 remainder into next -80 notch.
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-160), None, 0, false, true, 320),
            (Some(-120), None)
        );
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-80), None, 0, false, true, 350),
            (Some(-120), None)
        );

        // 4. Mobile touch scroll / Precision Touchpad stream (-26 steps) accumulates smoothly to -120.
        let mut emitted = Vec::new();
        for i in 0..5 {
            let (v, _) = super::quantize_windows_wheel_detents(
                &mut q,
                Some(-26),
                None,
                0,
                false,
                true,
                1_200 + i * 16,
            );
            emitted.push(v);
        }
        assert_eq!(emitted, vec![None, None, None, None, Some(-120)]);

        // Mid-gesture Precision Touchpad flick frame (-70 within 16ms of smooth stream) accumulates
        // instead of double-promoting (-10 remainder + -70 = -80 -> None, then -50 -> Some(-120)).
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-70), None, 0, false, true, 1_280),
            (None, None)
        );
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-50), None, 0, false, true, 1_296),
            (Some(-120), None)
        );

        // 5. Direction reversal resets stale remainder cleanly.
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(120), None, 0, false, true, 1_320),
            (Some(120), None)
        );

        // 6. Per-axis smooth tracking: a horizontal micro-pan (`dx = 15`) 20ms earlier MUST NOT
        //    suppress vertical discrete 150% DPI wheel promotion (`dy = -80` -> `-120`), and
        //    diagonal wheel tilt (`dy = -96`, `dx = 8`) promotes vertical while accumulating `dx`.
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, None, Some(15), 0, false, true, 1_600),
            (None, None)
        );
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-80), None, 0, false, true, 1_620),
            (Some(-120), None)
        );
        assert_eq!(
            super::quantize_windows_wheel_detents(
                &mut q,
                Some(-96),
                Some(8),
                0,
                false,
                true,
                1_660,
            ),
            (Some(-120), None)
        );
        assert_eq!(
            super::quantize_windows_wheel_detents(&mut q, Some(-96), None, 0, false, true, 1_690),
            (Some(-120), None)
        );
    }

    #[test]
    fn encode_win_mousewheel_message_params_packs_signed_delta_modifiers_and_negative_coords() {
        let (wparam, lparam) =
            super::encode_win_mousewheel_message_params(-120, 0x01, 0x12, -500, 320);
        let hi_delta = ((wparam >> 16) & 0xFFFF) as u16 as i16;
        let lo_mk = (wparam & 0xFFFF) as u16;
        let x = ((lparam as usize) & 0xFFFF) as u16 as i16;
        let y = (((lparam as usize) >> 16) & 0xFFFF) as u16 as i16;
        assert_eq!(hi_delta, -120);
        assert_eq!(lo_mk, 0x0001 | 0x0004 | 0x0008); // MK_LBUTTON | MK_SHIFT | MK_CONTROL
        assert_eq!((x, y), (-500, 320));
    }
}
