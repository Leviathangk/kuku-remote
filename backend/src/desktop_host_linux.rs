// Linux & Non-Windows/Non-macOS Desktop Host Implementation
//
// Commercial-grade zero-build-dep Linux Desktop Host (`RemoteNodeKind::LinuxDesktop`) with
// clean headless server (`LinuxServer`) & mobile target no-op fallbacks:
// - Tier-1 X11 / XWayland MIT-SHM (`XShmGetImage`) + `XGetImage` fallback loaded dynamically via
//   `dlopen("libX11.so.6")` + `dlopen("libXext.so.6")` (zero compile-time `libx11-dev` link dep).
// - Tier-2 Pure Wayland bounded-rate fallback via `grim -t ppm -` raw binary P6 PPM parser.
// - Live cursor shape synchronization via `dlopen("libXfixes.so.3")` (`XFixesGetCursorImage`).
// - Zero-daemon kernel `/dev/uinput` virtual input engine (`LinuxUinputInjector`: Tier 1 on Wayland,
//   Tier 2 on X11) + `dlopen("libXtst.so.6")` (Tier 1 on X11) + `xdotool` / `ydotool` / `wtype`
//   graceful CLI fallbacks.
// - Non-blocking X11/Wayland clipboard (`wl-paste`/`wl-copy`, `xclip`, `xsel`) immune to
//   background-fork pipe hangs.

use super::*;

#[cfg(any(target_os = "linux", test))]
use crate::linux::portal_input::extract_connector_from_monitor_name;

#[cfg(any(target_os = "linux", test))]
use kuku_proto::CursorShapeKind;
#[cfg(target_os = "linux")]
use kuku_proto::NavActionCode;

#[cfg(any(target_os = "linux", test))]
use std::ffi::c_long;
#[cfg(target_os = "linux")]
use std::ffi::{CStr, CString, c_char, c_int, c_short, c_uchar, c_uint, c_ulong, c_ushort, c_void};
#[cfg(target_os = "linux")]
use std::io::{Read, Write};
#[cfg(target_os = "linux")]
use std::process::{Command, Stdio};
#[cfg(target_os = "linux")]
use std::ptr;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use std::sync::{Condvar, Mutex, OnceLock};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

// ============================================================================
// Pure Cross-Platform Parsers & Pixel/Input Tables (`linux` + `test`)
// ============================================================================

#[cfg(any(target_os = "linux", test))]
pub fn fnv1a_str_id(input: &str) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = FNV_OFFSET;
    for &b in input.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h.max(1)
}

#[cfg(any(target_os = "linux", test))]
pub fn is_virtual_connector_name(name: &str) -> bool {
    let up = name.trim().to_ascii_uppercase();
    up.starts_with("VIRTUAL")
        || up.starts_with("DUMMY")
        || up.starts_with("HEADLESS")
        || up.starts_with("VKMS")
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XrandrOutputSummary {
    pub name: String,
    pub is_primary: bool,
    pub has_active_crtc: bool,
    pub has_kuku_active_mode: bool,
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_xrandr_output_summaries(xrandr_query: &str) -> Vec<XrandrOutputSummary> {
    let mut outputs: Vec<XrandrOutputSummary> = Vec::new();
    let mut cur: Option<XrandrOutputSummary> = None;
    for line in xrandr_query.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            if let Some(done) = cur.take() {
                outputs.push(done);
            }
            if !line.contains(" connected") {
                continue;
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            if tokens.len() < 2 || tokens[1] != "connected" {
                continue;
            }
            let mut is_primary = false;
            let mut has_active_crtc = false;
            for &tok in &tokens[2..] {
                if tok.starts_with('(') {
                    break;
                }
                if tok == "primary" {
                    is_primary = true;
                } else if !has_active_crtc && parse_xrandr_geometry_token(tok).is_some() {
                    has_active_crtc = true;
                }
            }
            cur = Some(XrandrOutputSummary {
                name: tokens[0].to_owned(),
                is_primary,
                has_active_crtc,
                has_kuku_active_mode: false,
            });
        } else if let Some(ref mut active) = cur {
            let trimmed = line.trim();
            if trimmed.starts_with("KuKu_") && trimmed.contains('*') {
                active.has_kuku_active_mode = true;
            }
        }
    }
    if let Some(done) = cur.take() {
        outputs.push(done);
    }
    outputs
}

#[cfg(any(target_os = "linux", test))]
pub fn select_removable_linux_virtual_outputs(
    xrandr_query: &str,
    tracked: &[String],
    target_filter: Option<&str>,
    target_native_id: Option<u64>,
) -> Vec<String> {
    let outputs = parse_xrandr_output_summaries(xrandr_query);
    let mut remaining_active = outputs.iter().filter(|o| o.has_active_crtc).count();
    let mut selected = Vec::new();
    for o in &outputs {
        let kuku_owned = tracked.iter().any(|t| t.eq_ignore_ascii_case(&o.name))
            || o.has_kuku_active_mode;
        if !kuku_owned || o.is_primary {
            continue;
        }
        if let Some(clean) = target_filter {
            let matches_filter = o.name.eq_ignore_ascii_case(clean)
                || target_native_id.is_some_and(|nid| fnv1a_str_id(&o.name) == nid)
                || clean
                    .rsplit([':', '/'])
                    .next()
                    .is_some_and(|suf| !suf.is_empty() && o.name.eq_ignore_ascii_case(suf));
            if !matches_filter {
                continue;
            }
        }
        if o.has_active_crtc {
            if remaining_active <= 1 {
                continue;
            }
            remaining_active -= 1;
        }
        selected.push(o.name.clone());
    }
    selected
}

#[cfg(any(target_os = "linux", test))]
pub fn select_x11_outputs_needing_crtc_recovery(xrandr_query: &str) -> Vec<String> {
    let outputs = parse_xrandr_output_summaries(xrandr_query);
    if outputs.is_empty() || outputs.iter().any(|o| o.has_active_crtc) {
        return Vec::new();
    }
    let primaries: Vec<String> = outputs
        .iter()
        .filter(|o| o.is_primary)
        .map(|o| o.name.clone())
        .collect();
    if !primaries.is_empty() {
        primaries
    } else {
        vec![outputs[0].name.clone()]
    }
}

#[cfg(any(target_os = "linux", test))]
pub fn select_x11_brightness_restore_outputs(
    xrandr_query: &str,
    dimmed_prev: &[String],
) -> Vec<String> {
    let outputs = parse_xrandr_output_summaries(xrandr_query);
    let active_names: Vec<&str> = outputs
        .iter()
        .filter(|o| o.has_active_crtc)
        .map(|o| o.name.as_str())
        .collect();
    if dimmed_prev.is_empty() {
        return active_names.into_iter().map(str::to_owned).collect();
    }
    dimmed_prev
        .iter()
        .filter(|name| active_names.iter().any(|a| a.eq_ignore_ascii_case(name)))
        .cloned()
        .collect()
}

/// Parses an `xrandr` geometry token such as `2560x1440+1920+0`, `1920x1080-1920-200`,
/// or `2560/597x1440/336+0+0` into `(width, height, origin_x, origin_y)`.
#[cfg(any(target_os = "linux", test))]
pub fn parse_xrandr_geometry_token(token: &str) -> Option<(u32, u32, i32, i32)> {
    let clean = token.trim();
    let (w_part, rest_after_x) = clean.split_once('x')?;
    let w_digits = w_part.split('/').next()?;
    let width = w_digits.parse::<u32>().ok()?;
    if width < 160 {
        return None;
    }

    let first_sign = rest_after_x.find(['+', '-'])?;
    let h_part = &rest_after_x[..first_sign];
    let h_digits = h_part.split('/').next()?;
    let height = h_digits.parse::<u32>().ok()?;
    if height < 120 {
        return None;
    }

    let offsets = &rest_after_x[first_sign..];
    let second_sign_rel = offsets[1..].find(['+', '-'])?;
    let split_idx = 1 + second_sign_rel;
    let x_str = &offsets[..split_idx];
    let y_str = &offsets[split_idx..];
    let origin_x = x_str.parse::<i32>().ok()?;
    let origin_y = y_str.parse::<i32>().ok()?;
    Some((width, height, origin_x, origin_y))
}

#[cfg(any(target_os = "linux", test))]
fn parse_refresh_rate_from_mode_line(trimmed: &str) -> Option<u32> {
    if !trimmed.contains('*') {
        return None;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    // Skip the first token (`2560x1440` or mode name)
    let mut prev_num: Option<f64> = None;
    for &tok in tokens.iter().skip(1) {
        if tok.starts_with('*') {
            if let Some(rate) = prev_num
                && rate >= 15.0
            {
                return Some((rate.round() as u32).clamp(30, 144));
            }
            continue;
        }
        if let Some( star_idx ) = tok.find('*') {
            let num_part = &tok[..star_idx];
            if let Ok(rate) = num_part.parse::<f64>()
                && rate >= 15.0
            {
                return Some((rate.round() as u32).clamp(30, 144));
            }
        }
        let cleaned = tok.trim_end_matches(['+', '*']);
        if let Ok(v) = cleaned.parse::<f64>() {
            prev_num = Some(v);
        }
    }
    None
}

/// Pure parser for `xrandr --query` output:
/// - Extracts connected outputs that have an active CRTC `WxH±X±Y` geometry,
/// - Detects `primary`, virtual outputs, and active `*` refresh rate,
/// - Sorts deterministically with primary output first, then `(origin_x, origin_y, connector_name)`,
/// - Assigns stable `display-0`, `display-1`, ... target IDs.
#[cfg(any(target_os = "linux", test))]
pub fn parse_xrandr_monitors(raw: &str) -> Vec<DesktopMonitorInfo> {
    struct RawParsedOutput {
        connector: String,
        width: u32,
        height: u32,
        origin_x: i32,
        origin_y: i32,
        refresh_rate: u32,
        is_primary: bool,
        has_kuku_active_mode: bool,
        is_virtual: bool,
    }

    let mut outputs: Vec<RawParsedOutput> = Vec::new();
    let mut cur: Option<RawParsedOutput> = None;

    for line in raw.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            if let Some(done) = cur.take() {
                outputs.push(done);
            }
            if !line.contains(" connected") {
                continue;
            }
            let tokens: Vec<&str> = line.split_whitespace().collect();
            if tokens.len() < 2 || tokens[1] != "connected" {
                continue;
            }
            let connector = tokens[0].to_owned();
            let mut is_primary = false;
            let mut geom: Option<(u32, u32, i32, i32)> = None;
            for &tok in &tokens[2..] {
                if tok.starts_with('(') {
                    break;
                }
                if tok == "primary" {
                    is_primary = true;
                } else if geom.is_none() {
                    geom = parse_xrandr_geometry_token(tok);
                }
            }
            if let Some((w, h, ox, oy)) = geom {
                cur = Some(RawParsedOutput {
                    connector,
                    width: w,
                    height: h,
                    origin_x: ox,
                    origin_y: oy,
                    refresh_rate: 60,
                    is_primary,
                    has_kuku_active_mode: false,
                    is_virtual: false,
                });
            }
        } else if let Some(ref mut active) = cur {
            let trimmed = line.trim();
            if trimmed.starts_with("KuKu_") && trimmed.contains('*') {
                active.has_kuku_active_mode = true;
            }
            if let Some(hz) = parse_refresh_rate_from_mode_line(trimmed) {
                active.refresh_rate = hz;
            }
        }
    }
    if let Some(done) = cur.take() {
        outputs.push(done);
    }
    if outputs.is_empty() {
        return Vec::new();
    }

    outputs.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.origin_x.cmp(&b.origin_x))
            .then_with(|| a.origin_y.cmp(&b.origin_y))
            .then_with(|| a.connector.cmp(&b.connector))
    });

    if !outputs.iter().any(|o| o.is_primary)
        && let Some(first) = outputs.first_mut()
    {
        first.is_primary = true;
    }

    let total_outputs = outputs.len();
    for o in &mut outputs {
        o.is_virtual = o.has_kuku_active_mode
            || (!o.is_primary && total_outputs > 1 && is_virtual_connector_name(&o.connector));
    }

    outputs
        .into_iter()
        .enumerate()
        .map(|(idx, o)| {
            let suffix = if o.is_virtual {
                " (Virtual)"
            } else if o.is_primary {
                " (Primary)"
            } else {
                ""
            };
            DesktopMonitorInfo {
                id: format!("display-{idx}"),
                name: format!("Display {} · {}{suffix}", idx + 1, o.connector),
                width: o.width,
                height: o.height,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: o.origin_x,
                origin_y: o.origin_y,
                refresh_rate: o.refresh_rate.clamp(30, 144),
                is_primary: o.is_primary,
                is_virtual: o.is_virtual,
                native_id: fnv1a_str_id(&o.connector),
            }
        })
        .collect()
}

/// Parses `(connector_name, status_txt, modes_txt)` tuples from `/sys/class/drm/card*-*` into
/// deterministic side-by-side `DesktopMonitorInfo` entries when `xrandr` / Xlib are unavailable.
#[cfg(any(target_os = "linux", test))]
pub fn parse_drm_sysfs_monitors(entries: &[(String, String, String)]) -> Vec<DesktopMonitorInfo> {
    let mut connected: Vec<(String, u32, u32, u32)> = Vec::new();
    for (raw_name, status, modes) in entries {
        if !status.trim().eq_ignore_ascii_case("connected") {
            continue;
        }
        let short_name = raw_name
            .split_once('-')
            .map(|(_, rest)| rest)
            .unwrap_or(raw_name.as_str())
            .trim()
            .to_owned();
        let mut chosen: Option<(u32, u32, u32)> = None;
        for line in modes.lines() {
            let tok = line.trim();
            let Some((ws, rest)) = tok.split_once('x') else {
                continue;
            };
            let h_end = rest
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(rest.len());
            let hs = &rest[..h_end];
            if let (Ok(w), Ok(h)) = (ws.parse::<u32>(), hs.parse::<u32>())
                && w >= 320
                && h >= 240
            {
                let hz = rest[h_end..]
                    .trim_start_matches(['p', 'i', '@', '_'])
                    .parse::<f64>()
                    .ok()
                    .map(|v| (v.round() as u32).clamp(30, 144))
                    .unwrap_or(60);
                chosen = Some((w, h, hz));
                break;
            }
        }
        if let Some((w, h, hz)) = chosen {
            connected.push((short_name, w, h, hz));
        }
    }
    if connected.is_empty() {
        return Vec::new();
    }
    connected.sort_by(|a, b| {
        let a_edp = a.0.starts_with("eDP") || a.0.starts_with("DSI");
        let b_edp = b.0.starts_with("eDP") || b.0.starts_with("DSI");
        b_edp.cmp(&a_edp).then_with(|| a.0.cmp(&b.0))
    });

    let mut cur_x: i32 = 0;
    let total_connected = connected.len();
    connected
        .into_iter()
        .enumerate()
        .map(|(idx, (conn, w, h, hz))| {
            let ox = cur_x;
            cur_x = cur_x.saturating_add(w as i32);
            let is_primary = idx == 0;
            let is_virtual = !is_primary && total_connected > 1 && is_virtual_connector_name(&conn);
            let suffix = if is_virtual {
                " (Virtual)"
            } else if is_primary {
                " (Primary)"
            } else {
                ""
            };
            DesktopMonitorInfo {
                id: format!("display-{idx}"),
                name: format!("Display {} · {conn}{suffix}", idx + 1),
                width: w,
                height: h,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: ox,
                origin_y: 0,
                refresh_rate: hz,
                is_primary,
                is_virtual,
                native_id: fnv1a_str_id(&conn),
            }
        })
        .collect()
}

/// Pure binary Netpbm `P6` (`RGB24` / `RGB48`) parser converting `grim -t ppm -` output directly
/// into tightly packed `RGBA8888` without any PNG/JPEG codec dependency.
#[cfg(any(target_os = "linux", test))]
pub fn parse_ppm_p6_to_rgba(ppm: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    if ppm.len() < 11 || &ppm[0..2] != b"P6" || !ppm[2].is_ascii_whitespace() && ppm[2] != b'#' {
        return Err("invalid PPM P6 magic header".into());
    }
    let mut pos = 2usize;
    let mut header_nums = [0u32; 3];
    for slot in &mut header_nums {
        while pos < ppm.len() {
            if ppm[pos] == b'#' {
                while pos < ppm.len() && ppm[pos] != b'\n' {
                    pos += 1;
                }
            } else if ppm[pos].is_ascii_whitespace() {
                pos += 1;
            } else {
                break;
            }
        }
        let start = pos;
        while pos < ppm.len() && ppm[pos].is_ascii_digit() {
            pos += 1;
        }
        if start == pos {
            return Err("truncated or malformed PPM P6 header".into());
        }
        let s = std::str::from_utf8(&ppm[start..pos]).map_err(|_| "invalid PPM ASCII number")?;
        *slot = s.parse::<u32>().map_err(|_| "PPM dimension overflow")?;
    }
    // Exactly one single whitespace character separates `maxval` from raw binary RGB raster bytes.
    if pos >= ppm.len() || !ppm[pos].is_ascii_whitespace() {
        return Err("missing single whitespace delimiter after PPM maxval".into());
    }
    pos += 1;

    let (width, height, maxval) = (header_nums[0], header_nums[1], header_nums[2]);
    if width == 0 || height == 0 || width > 16_384 || height > 16_384 {
        return Err(format!("unsupported PPM dimensions {width}x{height}"));
    }
    if maxval == 0 || maxval > 65_535 {
        return Err(format!("unsupported PPM maxval {maxval}"));
    }
    let px_count = (width as usize)
        .checked_mul(height as usize)
        .ok_or_else(|| "PPM pixel count overflow".to_owned())?;
    let rgba_len = px_count
        .checked_mul(4)
        .ok_or_else(|| "RGBA buffer size overflow".to_owned())?;
    let payload = &ppm[pos..];

    let mut rgba = vec![255u8; rgba_len];
    if maxval <= 255 {
        let needed = px_count
            .checked_mul(3)
            .ok_or_else(|| "RGB buffer size overflow".to_owned())?;
        if payload.len() < needed {
            return Err(format!(
                "truncated PPM P6 raster: expected {needed} bytes, got {}",
                payload.len()
            ));
        }
        if maxval == 255 {
            for (src, dst) in payload[..needed]
                .as_chunks::<3>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = src[0];
                dst[1] = src[1];
                dst[2] = src[2];
                dst[3] = 255;
            }
        } else {
            for (src, dst) in payload[..needed]
                .as_chunks::<3>()
                .0
                .iter()
                .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
            {
                dst[0] = ((u32::from(src[0]) * 255 + maxval / 2) / maxval) as u8;
                dst[1] = ((u32::from(src[1]) * 255 + maxval / 2) / maxval) as u8;
                dst[2] = ((u32::from(src[2]) * 255 + maxval / 2) / maxval) as u8;
                dst[3] = 255;
            }
        }
    } else {
        let needed = px_count
            .checked_mul(6)
            .ok_or_else(|| "RGB48 buffer size overflow".to_owned())?;
        if payload.len() < needed {
            return Err("truncated 16-bit PPM P6 raster".into());
        }
        for (src, dst) in payload[..needed]
            .as_chunks::<6>()
            .0
            .iter()
            .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
        {
            let r16 = u16::from_be_bytes([src[0], src[1]]) as u32;
            let g16 = u16::from_be_bytes([src[2], src[3]]) as u32;
            let b16 = u16::from_be_bytes([src[4], src[5]]) as u32;
            dst[0] = ((r16 * 255 + maxval / 2) / maxval).min(255) as u8;
            dst[1] = ((g16 * 255 + maxval / 2) / maxval).min(255) as u8;
            dst[2] = ((b16 * 255 + maxval / 2) / maxval).min(255) as u8;
            dst[3] = 255;
        }
    }
    Ok((width, height, rgba))
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy)]
pub struct X11RasterFormat {
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    pub bits_per_pixel: u32,
    pub red_mask: u32,
    pub green_mask: u32,
    pub blue_mask: u32,
}

/// Converts a strided X11 `ZPixmap` buffer (`32-bpp` `BGRX`/`RGBX`, `24-bpp`, or `16-bpp` `RGB565`)
/// into tightly packed `RGBA8888` (`alpha = 255`), reusing `dst`'s heap allocation across frames.
#[cfg(any(target_os = "linux", test))]
pub fn swizzle_bgra_to_rgba_into(
    src: &[u8],
    fmt: X11RasterFormat,
    dst: &mut Vec<u8>,
) -> bool {
    let X11RasterFormat {
        width,
        height,
        stride: src_stride,
        bits_per_pixel,
        red_mask,
        green_mask: _,
        blue_mask,
    } = fmt;
    if width == 0 || height == 0 {
        return false;
    }
    let Some(dst_len) = width.checked_mul(height).and_then(|n| n.checked_mul(4)) else {
        return false;
    };
    dst.resize(dst_len, 255);
    let dst_row_bytes = width * 4;

    match bits_per_pixel {
        32 => {
            let min_row = width * 4;
            let stride = src_stride.max(min_row);
            let Some(req) = height
                .saturating_sub(1)
                .checked_mul(stride)
                .and_then(|o| o.checked_add(min_row))
            else {
                return false;
            };
            if src.len() < req {
                return false;
            }
            let is_rgbx = red_mask == 0x0000_00FF && blue_mask == 0x00FF_0000;
            for y in 0..height {
                let s_row = &src[y * stride..y * stride + min_row];
                let d_row = &mut dst[y * dst_row_bytes..(y + 1) * dst_row_bytes];
                if is_rgbx {
                    for (s, d) in s_row
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
                    {
                        d[0] = s[0];
                        d[1] = s[1];
                        d[2] = s[2];
                        d[3] = 255;
                    }
                } else {
                    super::bgra_to_rgba_u32(s_row, d_row);
                }
            }
            true
        }
        24 => {
            let min_row = width * 3;
            let stride = src_stride.max(min_row);
            let Some(req) = height
                .saturating_sub(1)
                .checked_mul(stride)
                .and_then(|o| o.checked_add(min_row))
            else {
                return false;
            };
            if src.len() < req {
                return false;
            }
            let is_rgb = red_mask == 0x0000_00FF;
            for y in 0..height {
                let s_row = &src[y * stride..y * stride + min_row];
                let d_row = &mut dst[y * dst_row_bytes..(y + 1) * dst_row_bytes];
                for (s, d) in s_row
                    .as_chunks::<3>()
                    .0
                    .iter()
                    .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    if is_rgb {
                        d[0] = s[0];
                        d[1] = s[1];
                        d[2] = s[2];
                    } else {
                        d[0] = s[2];
                        d[1] = s[1];
                        d[2] = s[0];
                    }
                    d[3] = 255;
                }
            }
            true
        }
        16 => {
            let min_row = width * 2;
            let stride = src_stride.max(min_row);
            let Some(req) = height
                .saturating_sub(1)
                .checked_mul(stride)
                .and_then(|o| o.checked_add(min_row))
            else {
                return false;
            };
            if src.len() < req {
                return false;
            }
            for y in 0..height {
                let s_row = &src[y * stride..y * stride + min_row];
                let d_row = &mut dst[y * dst_row_bytes..(y + 1) * dst_row_bytes];
                for (&s, d) in s_row
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .zip(d_row.as_chunks_mut::<4>().0.iter_mut())
                {
                    let px = u16::from_le_bytes(s);
                    let r5 = ((px >> 11) & 0x1F) as u8;
                    let g6 = ((px >> 5) & 0x3F) as u8;
                    let b5 = (px & 0x1F) as u8;
                    d[0] = (r5 << 3) | (r5 >> 2);
                    d[1] = (g6 << 2) | (g6 >> 4);
                    d[2] = (b5 << 3) | (b5 >> 2);
                    d[3] = 255;
                }
            }
            true
        }
        _ => false,
    }
}

/// Computes a 64-bit dirty-grid + full-scanline frame digest so unchanged static frames skip
/// redundant downstream compression while even a 1-pixel terminal cursor blink is detected.
#[cfg(any(target_os = "linux", test))]
pub fn hash_rgba_dirty_grid(rgba: &[u8], width: u32, height: u32) -> u64 {
    // Fast sampled grid hash for large (>2 MiB, e.g. 1080p/4K) polled frames (X11 / DRM):
    // scans every 4th row plus the bottom row to cut full-frame hash CPU by ~4x while still
    // catching edge/taskbar/cursor updates; smaller frames hash 100% of bytes.
    let row_bytes = (width as usize).saturating_mul(4);
    let base = if rgba.len() > 2 * 1024 * 1024
        && height >= 16
        && row_bytes > 0
        && rgba.len() == row_bytes.saturating_mul(height as usize)
    {
        let h_usize = height as usize;
        let mut h: u64 = 0x9E37_79B9_7F4A_7C15 ^ (rgba.len() as u64);
        for y in (0..h_usize).step_by(4) {
            let start = y * row_bytes;
            let row_h = super::fast_hash_frame_u64(&rgba[start..start + row_bytes]);
            h = h.rotate_left(13) ^ row_h.wrapping_mul(0xBF58_476D_1CE4_E5B9);
        }
        let last_start = (h_usize - 1) * row_bytes;
        h.rotate_left(7)
            ^ super::fast_hash_frame_u64(&rgba[last_start..last_start + row_bytes])
    } else {
        super::fast_hash_frame_u64(rgba)
    };
    base ^ ((u64::from(width) << 32) | u64::from(height))
}

#[cfg(any(target_os = "linux", test))]
#[inline]
fn x11_raw_hash_mix(state: &mut u64, word: u64) {
    *state = (*state ^ word).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    *state = state.rotate_left(27);
}

/// Computes a 64-bit dirty hash over an X11 raw `ZPixmap` raster before swizzle, cursor
/// compositing, or downscaling. For 32-bpp rasters (`BGRX`/`RGBX`), masks out undefined
/// padding/alpha bytes so driver garbage in the unused channel never triggers false dirty frames.
#[cfg(any(target_os = "linux", test))]
fn hash_x11_raw_raster_dirty(raw: &[u8], fmt: X11RasterFormat) -> u64 {
    let X11RasterFormat {
        width,
        height,
        stride: src_stride,
        bits_per_pixel,
        red_mask,
        green_mask,
        blue_mask,
    } = fmt;
    let mut h: u64 = 0x9E37_79B9_7F4A_7C15
        ^ (width as u64).rotate_left(7)
        ^ (height as u64).rotate_left(19)
        ^ (src_stride as u64).rotate_left(31)
        ^ u64::from(bits_per_pixel).rotate_left(43)
        ^ u64::from(red_mask).rotate_left(11)
        ^ u64::from(green_mask).rotate_left(37)
        ^ u64::from(blue_mask).rotate_left(29);
    if width == 0 || height == 0 {
        return h;
    }
    let (row_bytes, rgb_mask_opt) = match bits_per_pixel {
        32 => {
            let raw_mask = red_mask | green_mask | blue_mask;
            let rgb_mask = if raw_mask == 0 { 0x00FF_FFFF } else { raw_mask };
            (width.saturating_mul(4), Some(rgb_mask))
        }
        24 => (width.saturating_mul(3), None),
        16 => (width.saturating_mul(2), None),
        _ => (
            width
                .saturating_mul(bits_per_pixel.max(8) as usize)
                .div_ceil(8),
            None,
        ),
    };
    let stride = src_stride.max(row_bytes);
    let Some(req) = height
        .saturating_sub(1)
        .checked_mul(stride)
        .and_then(|o| o.checked_add(row_bytes))
    else {
        return h;
    };
    if raw.len() < req {
        return h ^ (raw.len() as u64);
    }
    let sample_step = if req > 2 * 1024 * 1024 && height >= 16 {
        4
    } else {
        1
    };
    let hash_row = |state: &mut u64, row: &[u8]| {
        if let Some(mask) = rgb_mask_opt {
            let mut rh: u64 = 0x517C_C1B7_2722_0A95 ^ (row.len() as u64);
            let (chunks, _) = row.as_chunks::<4>();
            let (pairs, rem_chunks) = chunks.as_chunks::<2>();
            for pair in pairs {
                let p0 = u64::from(u32::from_ne_bytes(pair[0]) & mask);
                let p1 = u64::from(u32::from_ne_bytes(pair[1]) & mask);
                let combined = p0 | (p1 << 32);
                rh = (rh ^ combined).wrapping_mul(0x94D0_49BB_1331_11EB);
            }
            for rem in rem_chunks {
                let p = u64::from(u32::from_ne_bytes(*rem) & mask);
                rh = (rh ^ p).wrapping_mul(0x94D0_49BB_1331_11EB);
            }
            x11_raw_hash_mix(state, rh);
        } else {
            let rh = super::fast_hash_frame_u64(row);
            x11_raw_hash_mix(state, rh);
        }
    };
    for y in (0..height).step_by(sample_step) {
        let start = y * stride;
        let end = (start + row_bytes).min(raw.len());
        hash_row(&mut h, &raw[start..end]);
    }
    if sample_step > 1 {
        let last_start = (height - 1) * stride;
        let last_end = (last_start + row_bytes).min(raw.len());
        hash_row(&mut h, &raw[last_start..last_end]);
    }
    h
}

/// Maps USB HID Usage Page `0x07` (`0x04..=0xE7`) to standard X11 `KeySym` (`<X11/keysymdef.h>`).
#[cfg(any(target_os = "linux", test))]
pub fn hid_usage_to_x11_keysym(usage: u16) -> Option<u32> {
    let ks = match usage {
        0x04..=0x1D => 0x0061 + u32::from(usage - 0x04), // XK_a .. XK_z
        0x1E..=0x26 => 0x0031 + u32::from(usage - 0x1E), // XK_1 .. XK_9
        0x27 => 0x0030,                                  // XK_0
        0x28 => 0xFF0D,                                  // XK_Return
        0x29 => 0xFF1B,                                  // XK_Escape
        0x2A => 0xFF08,                                  // XK_BackSpace
        0x2B => 0xFF09,                                  // XK_Tab
        0x2C => 0x0020,                                  // XK_space
        0x2D => 0x002D,                                  // XK_minus
        0x2E => 0x003D,                                  // XK_equal
        0x2F => 0x005B,                                  // XK_bracketleft
        0x30 => 0x005D,                                  // XK_bracketright
        0x31 | 0x32 => 0x005C,                           // XK_backslash
        0x33 => 0x003B,                                  // XK_semicolon
        0x34 => 0x0027,                                  // XK_apostrophe
        0x35 => 0x0060,                                  // XK_grave
        0x36 => 0x002C,                                  // XK_comma
        0x37 => 0x002E,                                  // XK_period
        0x38 => 0x002F,                                  // XK_slash
        0x39 => 0xFFE5,                                  // XK_Caps_Lock
        0x3A..=0x45 => 0xFFBE + u32::from(usage - 0x3A), // XK_F1 .. XK_F12
        0x46 => 0xFF61,                                  // XK_Print
        0x47 => 0xFF14,                                  // XK_Scroll_Lock
        0x48 => 0xFF13,                                  // XK_Pause
        0x49 => 0xFF63,                                  // XK_Insert
        0x4A => 0xFF50,                                  // XK_Home
        0x4B => 0xFF55,                                  // XK_Page_Up
        0x4C => 0xFFFF,                                  // XK_Delete
        0x4D => 0xFF57,                                  // XK_End
        0x4E => 0xFF56,                                  // XK_Page_Down
        0x4F => 0xFF53,                                  // XK_Right
        0x50 => 0xFF51,                                  // XK_Left
        0x51 => 0xFF54,                                  // XK_Down
        0x52 => 0xFF52,                                  // XK_Up
        0x53 => 0xFF7F,                                  // XK_Num_Lock
        0x54 => 0xFFAF,                                  // XK_KP_Divide
        0x55 => 0xFFAA,                                  // XK_KP_Multiply
        0x56 => 0xFFAD,                                  // XK_KP_Subtract
        0x57 => 0xFFAB,                                  // XK_KP_Add
        0x58 => 0xFF8D,                                  // XK_KP_Enter
        0x59..=0x61 => 0xFFB1 + u32::from(usage - 0x59), // XK_KP_1 .. XK_KP_9
        0x62 => 0xFFB0,                                  // XK_KP_0
        0x63 => 0xFFAE,                                  // XK_KP_Decimal
        0x64 => 0x003C,                                  // XK_less (ISO Non-US backslash)
        0x65 => 0xFF67,                                  // XK_Menu
        0x67 => 0xFFBD,                                  // XK_KP_Equal
        0x68..=0x73 => 0xFFCA + u32::from(usage - 0x68), // XK_F13 .. XK_F24
        0x7F => 0x1008_FF12,                             // XF86XK_AudioMute
        0x80 => 0x1008_FF13,                             // XF86XK_AudioRaiseVolume
        0x81 => 0x1008_FF11,                             // XF86XK_AudioLowerVolume
        0xE0 => 0xFFE3,                                  // XK_Control_L
        0xE1 => 0xFFE1,                                  // XK_Shift_L
        0xE2 => 0xFFE9,                                  // XK_Alt_L
        0xE3 => 0xFFEB,                                  // XK_Super_L
        0xE4 => 0xFFE4,                                  // XK_Control_R
        0xE5 => 0xFFE2,                                  // XK_Shift_R
        0xE6 => 0xFFEA,                                  // XK_Alt_R
        0xE7 => 0xFFEC,                                  // XK_Super_R
        0xE8 => 0x1008_FF14,                             // XF86XK_AudioPlay
        0xE9 => 0x1008_FF17,                             // XF86XK_AudioNext
        0xEA => 0x1008_FF16,                             // XF86XK_AudioPrev
        0xEB => 0x1008_FF03,                             // XF86XK_MonBrightnessDown
        0xEC => 0x1008_FF02,                             // XF86XK_MonBrightnessUp
        0xED => 0x1008_FF2C,                             // XF86XK_Eject
        _ => return None,
    };
    Some(ks)
}

/// Maps USB HID Usage Page `0x07` (`0x04..=0xE7`) to Linux `<linux/input-event-codes.h>` `KEY_*`
/// codes for pure-Wayland `ydotool` fallback injection.
#[cfg(any(target_os = "linux", test))]
pub fn hid_usage_to_linux_evdev_keycode(usage: u16) -> Option<u16> {
    let ev = match usage {
        0x04 => 30, // KEY_A
        0x05 => 48, // KEY_B
        0x06 => 46, // KEY_C
        0x07 => 32, // KEY_D
        0x08 => 18, // KEY_E
        0x09 => 33, // KEY_F
        0x0A => 34, // KEY_G
        0x0B => 35, // KEY_H
        0x0C => 23, // KEY_I
        0x0D => 36, // KEY_J
        0x0E => 37, // KEY_K
        0x0F => 38, // KEY_L
        0x10 => 50, // KEY_M
        0x11 => 49, // KEY_N
        0x12 => 24, // KEY_O
        0x13 => 25, // KEY_P
        0x14 => 16, // KEY_Q
        0x15 => 19, // KEY_R
        0x16 => 31, // KEY_S
        0x17 => 20, // KEY_T
        0x18 => 22, // KEY_U
        0x19 => 47, // KEY_V
        0x1A => 17, // KEY_W
        0x1B => 45, // KEY_X
        0x1C => 21, // KEY_Y
        0x1D => 44, // KEY_Z
        0x1E..=0x26 => 2 + (usage - 0x1E), // KEY_1 .. KEY_9
        0x27 => 11, // KEY_0
        0x28 => 28, // KEY_ENTER
        0x29 => 1,  // KEY_ESC
        0x2A => 14, // KEY_BACKSPACE
        0x2B => 15, // KEY_TAB
        0x2C => 57, // KEY_SPACE
        0x2D => 12, // KEY_MINUS
        0x2E => 13, // KEY_EQUAL
        0x2F => 26, // KEY_LEFTBRACE
        0x30 => 27, // KEY_RIGHTBRACE
        0x31 | 0x32 => 43, // KEY_BACKSLASH
        0x33 => 39, // KEY_SEMICOLON
        0x34 => 40, // KEY_APOSTROPHE
        0x35 => 41, // KEY_GRAVE
        0x36 => 51, // KEY_COMMA
        0x37 => 52, // KEY_DOT
        0x38 => 53, // KEY_SLASH
        0x39 => 58, // KEY_CAPSLOCK
        0x3A..=0x43 => 59 + (usage - 0x3A), // KEY_F1 .. KEY_F10
        0x44 => 87, // KEY_F11
        0x45 => 88, // KEY_F12
        0x46 => 99, // KEY_SYSRQ
        0x47 => 70, // KEY_SCROLLLOCK
        0x48 => 119, // KEY_PAUSE
        0x49 => 110, // KEY_INSERT
        0x4A => 102, // KEY_HOME
        0x4B => 104, // KEY_PAGEUP
        0x4C => 111, // KEY_DELETE
        0x4D => 107, // KEY_END
        0x4E => 109, // KEY_PAGEDOWN
        0x4F => 106, // KEY_RIGHT
        0x50 => 105, // KEY_LEFT
        0x51 => 108, // KEY_DOWN
        0x52 => 103, // KEY_UP
        0x53 => 69, // KEY_NUMLOCK
        0x54 => 98, // KEY_KPSLASH
        0x55 => 55, // KEY_KPASTERISK
        0x56 => 74, // KEY_KPMINUS
        0x57 => 78, // KEY_KPPLUS
        0x58 => 96, // KEY_KPENTER
        0x59 => 79, // KEY_KP1
        0x5A => 80, // KEY_KP2
        0x5B => 81, // KEY_KP3
        0x5C => 75, // KEY_KP4
        0x5D => 76, // KEY_KP5
        0x5E => 77, // KEY_KP6
        0x5F => 71, // KEY_KP7
        0x60 => 72, // KEY_KP8
        0x61 => 73, // KEY_KP9
        0x62 => 82, // KEY_KP0
        0x63 => 83, // KEY_KPDOT
        0x64 => 86, // KEY_102ND
        0x65 => 127, // KEY_COMPOSE / MENU
        0x67 => 117, // KEY_KPEQUAL
        0x68..=0x73 => 183 + (usage - 0x68), // KEY_F13 .. KEY_F24
        0x7F => 113, // KEY_MUTE
        0x80 => 115, // KEY_VOLUMEUP
        0x81 => 114, // KEY_VOLUMEDOWN
        0xE0 => 29,  // KEY_LEFTCTRL
        0xE1 => 42,  // KEY_LEFTSHIFT
        0xE2 => 56,  // KEY_LEFTALT
        0xE3 => 125, // KEY_LEFTMETA
        0xE4 => 97,  // KEY_RIGHTCTRL
        0xE5 => 54,  // KEY_RIGHTSHIFT
        0xE6 => 100, // KEY_RIGHTALT
        0xE7 => 126, // KEY_RIGHTMETA
        0xE8 => 164, // KEY_PLAYPAUSE
        0xE9 => 163, // KEY_NEXTSONG
        0xEA => 165, // KEY_PREVIOUSSONG
        0xEB => 224, // KEY_BRIGHTNESSDOWN
        0xEC => 225, // KEY_BRIGHTNESSUP
        0xED => 161, // KEY_EJECTCD
        _ => return None,
    };
    Some(ev)
}

/// Maps printable ASCII characters & control chars to `(evdev_keycode, needs_shift)` so
/// `TextCommit` can inject ASCII text directly through `/dev/uinput` without external tools.
#[cfg(any(target_os = "linux", test))]
pub fn ascii_char_to_linux_evdev(ch: char) -> Option<(u16, bool)> {
    let pair = match ch {
        '\n' | '\r' => (28, false),       // KEY_ENTER
        '\t' => (15, false),              // KEY_TAB
        '\x08' | '\x7f' => (14, false),   // KEY_BACKSPACE
        ' ' => (57, false),               // KEY_SPACE
        'a'..='z' => (
            hid_usage_to_linux_evdev_keycode(0x04 + u16::from(ch as u8 - b'a'))?,
            false,
        ),
        'A'..='Z' => (
            hid_usage_to_linux_evdev_keycode(0x04 + u16::from(ch.to_ascii_lowercase() as u8 - b'a'))?,
            true,
        ),
        '1'..='9' => (2 + u16::from(ch as u8 - b'1'), false),
        '0' => (11, false),
        '!' => (2, true),
        '@' => (3, true),
        '#' => (4, true),
        '$' => (5, true),
        '%' => (6, true),
        '^' => (7, true),
        '&' => (8, true),
        '*' => (9, true),
        '(' => (10, true),
        ')' => (11, true),
        '-' => (12, false),
        '_' => (12, true),
        '=' => (13, false),
        '+' => (13, true),
        '[' => (26, false),
        '{' => (26, true),
        ']' => (27, false),
        '}' => (27, true),
        '\\' => (43, false),
        '|' => (43, true),
        ';' => (39, false),
        ':' => (39, true),
        '\'' => (40, false),
        '"' => (40, true),
        '`' => (41, false),
        '~' => (41, true),
        ',' => (51, false),
        '<' => (51, true),
        '.' => (52, false),
        '>' => (52, true),
        '/' => (53, false),
        '?' => (53, true),
        _ => return None,
    };
    Some(pair)
}

/// Maps normalized `0..=65535` monitor-local coordinates onto the compositor's global `0..=65535`
/// `EV_ABS` (`ABS_X`, `ABS_Y`) desktop bounding box across single- and multi-monitor layouts.
#[cfg(any(target_os = "linux", test))]
pub fn map_monitor_point_to_uinput_abs(
    monitor: &DesktopMonitorInfo,
    all_monitors: &[DesktopMonitorInfo],
    norm_x: i32,
    norm_y: i32,
) -> (i32, i32) {
    if all_monitors.len() <= 1 {
        return (norm_x.clamp(0, 65_535), norm_y.clamp(0, 65_535));
    }
    let (gx, gy) = super::map_pointer_to_monitor(monitor, norm_x, norm_y);
    let mut min_x = i64::from(monitor.origin_x);
    let mut min_y = i64::from(monitor.origin_y);
    let mut max_r = min_x + i64::from(monitor.width.max(1));
    let mut max_b = min_y + i64::from(monitor.height.max(1));
    for m in all_monitors {
        let mx = i64::from(m.origin_x);
        let my = i64::from(m.origin_y);
        min_x = min_x.min(mx);
        min_y = min_y.min(my);
        max_r = max_r.max(mx + i64::from(m.width.max(1)));
        max_b = max_b.max(my + i64::from(m.height.max(1)));
    }
    let span_x = ((max_r - min_x - 1).max(1)) as f64;
    let span_y = ((max_b - min_y - 1).max(1)) as f64;
    let ux = (((gx - (min_x as f64)) / span_x) * 65_535.0)
        .round()
        .clamp(0.0, 65_535.0) as i32;
    let uy = (((gy - (min_y as f64)) / span_y) * 65_535.0)
        .round()
        .clamp(0.0, 65_535.0) as i32;
    (ux, uy)
}

/// Returns `true` when the desktop session is Wayland (`XDG_SESSION_TYPE == "wayland"` or
/// `WAYLAND_DISPLAY` / `HYPRLAND_INSTANCE_SIGNATURE` / `SWAYSOCK` is active, even when XWayland
/// also exports `DISPLAY`), where Wayland capture (`grim`) and `/dev/uinput` are Tier 1 and
/// XWayland's rootless black root window must never be captured.
#[cfg(any(target_os = "linux", test))]
pub fn should_prefer_uinput_first(
    xdg_session_type: Option<&str>,
    has_wayland: bool,
    _has_x11: bool,
) -> bool {
    if let Some(st) = xdg_session_type {
        let trimmed = st.trim();
        if trimmed.eq_ignore_ascii_case("wayland") {
            return true;
        }
        if trimmed.eq_ignore_ascii_case("x11") && !has_wayland {
            return false;
        }
    }
    has_wayland
}

/// Builds a concise remediation hint when screen capture or GUI input injection is unavailable.
/// Prioritizes privilege-isolated `xdg-desktop-portal` on Wayland and optional isolated systemd Root
/// DRM/KMS daemon for lockscreen/unattended use rather than adding the user to the global `input` group.
#[cfg(any(target_os = "linux", test))]
pub fn format_linux_permission_hint_with_error(
    has_gui: bool,
    is_wayland: bool,
    _has_x11: bool,
    screen_ok: bool,
    input_ok: bool,
    last_wayland_error: Option<&str>,
) -> Option<String> {
    if screen_ok && input_ok {
        return None;
    }
    if !has_gui {
        return Some(
            "Headless Linux environment detected (neither DISPLAY nor WAYLAND_DISPLAY is set); Remote Terminal and File Transfer remain active".into(),
        );
    }
    if is_wayland {
        let mut missing = Vec::new();
        if !screen_ok {
            missing.push("click \"Grant Wayland Screen & Input\" to authorize xdg-desktop-portal + PipeWire (with persistent RestoreToken, no root or input group needed), or install the optional isolated systemd Root DRM/KMS pre-login service for unattended / lockscreen control");
        }
        if !input_ok {
            missing.push("authorize Wayland RemoteDesktop portal input via xdg-desktop-portal (no input group needed), or install the optional isolated systemd Root DRM/KMS pre-login service");
        }
        let mut hint = format!(
            "Wayland session missing permissions/tools: {}",
            missing.join("; ")
        );
        if !screen_ok
            && let Some(err) = last_wayland_error.map(str::trim).filter(|s| !s.is_empty())
        {
            hint.push_str(" (最近授权失败: ");
            hint.push_str(err);
            hint.push(')');
        }
        return Some(hint);
    }
    let mut missing = Vec::new();
    if !screen_ok {
        missing.push("install libX11.so.6 (libx11-6)");
    }
    if !input_ok {
        missing.push(
            "install libXtst.so.6 (libxtst6), install the optional isolated systemd Root pre-login service, or install xdotool",
        );
    }
    Some(format!(
        "X11 session missing permissions/tools: {} (ensure XAUTHORITY / DISPLAY grants local X11 access)",
        missing.join("; ")
    ))
}

#[cfg(any(target_os = "linux", test))]
pub fn format_linux_permission_hint(
    has_gui: bool,
    is_wayland: bool,
    has_x11: bool,
    screen_ok: bool,
    input_ok: bool,
) -> Option<String> {
    let last_err = if screen_ok {
        None
    } else {
        crate::linux::pipewire_capture::last_wayland_portal_error()
    };
    format_linux_permission_hint_with_error(
        has_gui,
        is_wayland,
        has_x11,
        screen_ok,
        input_ok,
        last_err.as_deref(),
    )
}

#[cfg(any(target_os = "linux", test))]
pub mod uinput_abi {
    use super::c_long;

    pub const UINPUT_MAX_NAME_SIZE: usize = 80;
    pub const EV_SYN: u16 = 0x00;
    pub const EV_KEY: u16 = 0x01;
    pub const EV_REL: u16 = 0x02;
    pub const EV_ABS: u16 = 0x03;

    pub const SYN_REPORT: u16 = 0x00;

    pub const REL_X: u16 = 0x00;
    pub const REL_Y: u16 = 0x01;
    pub const REL_HWHEEL: u16 = 0x06;
    pub const REL_WHEEL: u16 = 0x08;

    pub const ABS_X: u16 = 0x00;
    pub const ABS_Y: u16 = 0x01;

    pub const BTN_LEFT: u16 = 0x110;
    pub const BTN_RIGHT: u16 = 0x111;
    pub const BTN_MIDDLE: u16 = 0x112;
    pub const BTN_SIDE: u16 = 0x113;
    pub const BTN_EXTRA: u16 = 0x114;

    pub const BUS_USB: u16 = 0x03;

    pub const fn uinput_io(nr: u8) -> u64 {
        (0x55u64 << 8) | (nr as u64)
    }

    pub const fn uinput_iow<T>(nr: u8) -> u64 {
        (1u64 << 30)
            | ((std::mem::size_of::<T>() as u64) << 16)
            | (0x55u64 << 8)
            | (nr as u64)
    }

    pub const UI_DEV_CREATE: u64 = uinput_io(1);
    pub const UI_DEV_DESTROY: u64 = uinput_io(2);
    pub const UI_DEV_SETUP: u64 = uinput_iow::<LinuxUinputSetup>(3);
    pub const UI_ABS_SETUP: u64 = uinput_iow::<LinuxUinputAbsSetup>(4);
    pub const UI_SET_EVBIT: u64 = uinput_iow::<i32>(100);
    pub const UI_SET_KEYBIT: u64 = uinput_iow::<i32>(101);
    pub const UI_SET_RELBIT: u64 = uinput_iow::<i32>(102);
    pub const UI_SET_ABSBIT: u64 = uinput_iow::<i32>(103);

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LinuxInputId {
        pub bustype: u16,
        pub vendor: u16,
        pub product: u16,
        pub version: u16,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LinuxUinputSetup {
        pub id: LinuxInputId,
        pub name: [u8; UINPUT_MAX_NAME_SIZE],
        pub ff_effects_max: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LinuxInputAbsInfo {
        pub value: i32,
        pub minimum: i32,
        pub maximum: i32,
        pub fuzz: i32,
        pub flat: i32,
        pub resolution: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LinuxUinputAbsSetup {
        pub code: u16,
        pub absinfo: LinuxInputAbsInfo,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct LinuxInputEvent {
        pub tv_sec: c_long,
        pub tv_usec: c_long,
        pub kind: u16,
        pub code: u16,
        pub value: i32,
    }

    impl LinuxInputEvent {
        pub const fn new(kind: u16, code: u16, value: i32) -> Self {
            Self {
                tv_sec: 0,
                tv_usec: 0,
                kind,
                code,
                value,
            }
        }

        pub const fn syn_report() -> Self {
            Self::new(EV_SYN, SYN_REPORT, 0)
        }
    }
}

/// Maps printable ASCII characters & control chars to `(base_x11_keysym, needs_shift)` so
/// `TextCommit` can inject ASCII text directly through `XTest` even without `xdotool`.
#[cfg(any(target_os = "linux", test))]
pub fn ascii_char_to_x11_keysym(ch: char) -> Option<(u32, bool)> {
    let pair = match ch {
        '\n' | '\r' => (0xFF0D, false),
        '\t' => (0xFF09, false),
        '\x08' | '\x7f' => (0xFF08, false),
        ' ' => (0x0020, false),
        'a'..='z' => (ch as u32, false),
        'A'..='Z' => ((ch.to_ascii_lowercase()) as u32, true),
        '0'..='9' => (ch as u32, false),
        '!' => (b'1' as u32, true),
        '@' => (b'2' as u32, true),
        '#' => (b'3' as u32, true),
        '$' => (b'4' as u32, true),
        '%' => (b'5' as u32, true),
        '^' => (b'6' as u32, true),
        '&' => (b'7' as u32, true),
        '*' => (b'8' as u32, true),
        '(' => (b'9' as u32, true),
        ')' => (b'0' as u32, true),
        '-' => (0x002D, false),
        '_' => (0x002D, true),
        '=' => (0x003D, false),
        '+' => (0x003D, true),
        '[' => (0x005B, false),
        '{' => (0x005B, true),
        ']' => (0x005D, false),
        '}' => (0x005D, true),
        '\\' => (0x005C, false),
        '|' => (0x005C, true),
        ';' => (0x003B, false),
        ':' => (0x003B, true),
        '\'' => (0x0027, false),
        '"' => (0x0027, true),
        '`' => (0x0060, false),
        '~' => (0x0060, true),
        ',' => (0x002C, false),
        '<' => (0x002C, true),
        '.' => (0x002E, false),
        '>' => (0x002E, true),
        '/' => (0x002F, false),
        '?' => (0x002F, true),
        _ => return None,
    };
    Some(pair)
}

/// Maps Xcursor / XFixes cursor names (`xterm`, `hand2`, `sb_h_double_arrow`, `watch`, etc.)
/// to `CursorShapeKind`.
#[cfg(any(target_os = "linux", test))]
pub fn classify_xfixes_cursor_name(raw_name: &str) -> Option<CursorShapeKind> {
    let n = raw_name.trim().to_ascii_lowercase();
    if n.is_empty() {
        return None;
    }
    let kind = match n.as_str() {
        "default" | "arrow" | "left_ptr" | "top_left_arrow" => CursorShapeKind::Default,
        "hand" | "hand1" | "hand2" | "pointer" | "pointing_hand" | "e29285e634086352946a0e7090d73106" => {
            CursorShapeKind::Pointer
        }
        "xterm" | "ibeam" | "text" | "vertical-text" => CursorShapeKind::Text,
        "crosshair" | "cross" | "tcross" | "cross_reverse" | "diamond_cross" => {
            CursorShapeKind::Crosshair
        }
        "openhand" | "grab" | "fleur" | "all-scroll" | "size_all" | "move" => CursorShapeKind::Grab,
        "closedhand" | "grabbing" | "dnd-move" | "dnd-none" | "dnd-copy" | "dnd-link" => {
            CursorShapeKind::Grabbing
        }
        "sb_h_double_arrow" | "ew-resize" | "e-resize" | "w-resize" | "col-resize"
        | "size_hor" | "h_double_arrow" | "split_h" | "left_side" | "right_side" => {
            CursorShapeKind::EwResize
        }
        "sb_v_double_arrow" | "ns-resize" | "n-resize" | "s-resize" | "row-resize"
        | "size_ver" | "v_double_arrow" | "split_v" | "top_side" | "bottom_side" => {
            CursorShapeKind::NsResize
        }
        "bd_double_arrow" | "nwse-resize" | "nw-resize" | "se-resize" | "size_fdiag"
        | "top_left_corner" | "bottom_right_corner" => CursorShapeKind::NwseResize,
        "fd_double_arrow" | "nesw-resize" | "ne-resize" | "sw-resize" | "size_bdiag"
        | "top_right_corner" | "bottom_left_corner" => CursorShapeKind::NeswResize,
        "not-allowed" | "crossed_circle" | "forbidden" | "pirate" | "no-drop" | "circle" => {
            CursorShapeKind::NotAllowed
        }
        "watch" | "wait" => CursorShapeKind::Wait,
        "left_ptr_watch" | "progress" | "half-busy" => CursorShapeKind::Progress,
        "blank" | "none" => CursorShapeKind::Hidden,
        _ => return None,
    };
    Some(kind)
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_loginctl_locked_hint(raw: &str) -> Option<bool> {
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let val = t
            .strip_prefix("LockedHint=")
            .unwrap_or(t)
            .trim();
        if val.eq_ignore_ascii_case("yes") || val.eq_ignore_ascii_case("true") {
            return Some(true);
        }
        if val.eq_ignore_ascii_case("no") || val.eq_ignore_ascii_case("false") {
            return Some(false);
        }
    }
    None
}

// ============================================================================
// Runtime Dynamic Library Bindings (`dlopen` / `dlsym` — Linux Only)
// ============================================================================

#[cfg(target_os = "linux")]
mod sys_dl {
    use std::ffi::{CStr, c_char, c_int, c_void};

    pub const RTLD_LAZY: c_int = 0x00001;
    pub const RTLD_NOW: c_int = 0x00002;

    #[link(name = "dl")]
    unsafe extern "C" {
        pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    pub unsafe fn open_any(candidates: &[&CStr]) -> *mut c_void {
        for &cand in candidates {
            let h = unsafe { dlopen(cand.as_ptr(), RTLD_NOW) };
            if !h.is_null() {
                return h;
            }
            let h_lazy = unsafe { dlopen(cand.as_ptr(), RTLD_LAZY) };
            if !h_lazy.is_null() {
                return h_lazy;
            }
        }
        std::ptr::null_mut()
    }

    pub unsafe fn load_sym<T: Copy>(handle: *mut c_void, sym: &CStr) -> Option<T> {
        if handle.is_null() {
            return None;
        }
        let raw = unsafe { dlsym(handle, sym.as_ptr()) };
        if raw.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&raw) })
        }
    }
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct XImageFuncs {
    create_image: *const c_void,
    destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
    get_pixel: *const c_void,
    put_pixel: *const c_void,
    sub_image: *const c_void,
    add_pixel: *const c_void,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct XImage {
    width: c_int,
    height: c_int,
    xoffset: c_int,
    format: c_int,
    data: *mut c_char,
    byte_order: c_int,
    bitmap_unit: c_int,
    bitmap_bit_order: c_int,
    bitmap_pad: c_int,
    depth: c_int,
    bytes_per_line: c_int,
    bits_per_pixel: c_int,
    red_mask: c_ulong,
    green_mask: c_ulong,
    blue_mask: c_ulong,
    obdata: *mut c_char,
    f: XImageFuncs,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct XShmSegmentInfo {
    shmseg: c_ulong,
    shmid: c_int,
    shmaddr: *mut c_char,
    read_only: c_int,
}

#[cfg(target_os = "linux")]
#[repr(C)]
struct XFixesCursorImage {
    x: c_short,
    y: c_short,
    width: c_ushort,
    height: c_ushort,
    xhot: c_ushort,
    yhot: c_ushort,
    cursor_serial: c_ulong,
    pixels: *mut c_ulong,
    atom: c_ulong,
    name: *const c_char,
}

#[cfg(target_os = "linux")]
type XErrorHandlerFn = Option<unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int>;

#[cfg(target_os = "linux")]
static X11_TRAP_TRIGGERED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static X11_TRAP_MUTEX: Mutex<()> = Mutex::new(());

#[cfg(target_os = "linux")]
unsafe extern "C" fn x11_nonfatal_error_handler(_dpy: *mut c_void, _err: *mut c_void) -> c_int {
    X11_TRAP_TRIGGERED.store(true, Ordering::Release);
    0
}

#[cfg(target_os = "linux")]
struct X11Lib {
    open_display: unsafe extern "C" fn(*const c_char) -> *mut c_void,
    close_display: unsafe extern "C" fn(*mut c_void) -> c_int,
    default_screen: unsafe extern "C" fn(*mut c_void) -> c_int,
    root_window: unsafe extern "C" fn(*mut c_void, c_int) -> c_ulong,
    display_width: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    display_height: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    default_visual: unsafe extern "C" fn(*mut c_void, c_int) -> *mut c_void,
    default_depth: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    get_geometry: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        *mut c_ulong,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
        *mut c_uint,
    ) -> c_int,
    get_image: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        c_int,
        c_int,
        c_uint,
        c_uint,
        c_ulong,
        c_int,
    ) -> *mut XImage,
    destroy_image: Option<unsafe extern "C" fn(*mut XImage) -> c_int>,
    flush: unsafe extern "C" fn(*mut c_void) -> c_int,
    sync: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
    free: unsafe extern "C" fn(*mut c_void) -> c_int,
    set_error_handler: unsafe extern "C" fn(XErrorHandlerFn) -> XErrorHandlerFn,
    keysym_to_keycode: unsafe extern "C" fn(*mut c_void, c_ulong) -> c_uchar,
    query_pointer: unsafe extern "C" fn(
        *mut c_void,
        c_ulong,
        *mut c_ulong,
        *mut c_ulong,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_int,
        *mut c_uint,
    ) -> c_int,
}

#[cfg(target_os = "linux")]
unsafe impl Send for X11Lib {}
#[cfg(target_os = "linux")]
unsafe impl Sync for X11Lib {}

#[cfg(target_os = "linux")]
impl X11Lib {
    fn get() -> Option<&'static Self> {
        static LIB: OnceLock<Option<X11Lib>> = OnceLock::new();
        LIB.get_or_init(|| unsafe {
            let h = sys_dl::open_any(&[c"libX11.so.6", c"libX11.so"]);
            if h.is_null() {
                return None;
            }
            if let Some(init_threads) =
                sys_dl::load_sym::<unsafe extern "C" fn() -> c_int>(h, c"XInitThreads")
            {
                let _ = init_threads();
            }
            Some(X11Lib {
                open_display: sys_dl::load_sym(h, c"XOpenDisplay")?,
                close_display: sys_dl::load_sym(h, c"XCloseDisplay")?,
                default_screen: sys_dl::load_sym(h, c"XDefaultScreen")?,
                root_window: sys_dl::load_sym(h, c"XRootWindow")?,
                display_width: sys_dl::load_sym(h, c"XDisplayWidth")?,
                display_height: sys_dl::load_sym(h, c"XDisplayHeight")?,
                default_visual: sys_dl::load_sym(h, c"XDefaultVisual")?,
                default_depth: sys_dl::load_sym(h, c"XDefaultDepth")?,
                get_geometry: sys_dl::load_sym(h, c"XGetGeometry")?,
                get_image: sys_dl::load_sym(h, c"XGetImage")?,
                destroy_image: sys_dl::load_sym(h, c"XDestroyImage"),
                flush: sys_dl::load_sym(h, c"XFlush")?,
                sync: sys_dl::load_sym(h, c"XSync")?,
                free: sys_dl::load_sym(h, c"XFree")?,
                set_error_handler: sys_dl::load_sym(h, c"XSetErrorHandler")?,
                keysym_to_keycode: sys_dl::load_sym(h, c"XKeysymToKeycode")?,
                query_pointer: sys_dl::load_sym(h, c"XQueryPointer")?,
            })
        })
        .as_ref()
    }

    unsafe fn destroy_ximage(&self, img: *mut XImage) {
        if img.is_null() {
            return;
        }
        if let Some(destroy_fn) = self.destroy_image {
            unsafe {
                let _ = destroy_fn(img);
            }
        } else if let Some(f_destroy) = unsafe { (*img).f.destroy_image } {
            unsafe {
                let _ = f_destroy(img);
            }
        }
    }

    fn with_error_trap<F, R>(&self, f: F) -> (R, bool)
    where
        F: FnOnce() -> R,
    {
        let _guard = X11_TRAP_MUTEX
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        X11_TRAP_TRIGGERED.store(false, Ordering::Release);
        let prev = unsafe { (self.set_error_handler)(Some(x11_nonfatal_error_handler)) };
        let out = f();
        unsafe {
            let _ = (self.set_error_handler)(prev);
        }
        let had_err = X11_TRAP_TRIGGERED.swap(false, Ordering::AcqRel);
        (out, had_err)
    }
}

#[cfg(target_os = "linux")]
struct XShmLib {
    query_extension: unsafe extern "C" fn(*mut c_void) -> c_int,
    create_image: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        c_uint,
        c_int,
        *mut c_char,
        *mut XShmSegmentInfo,
        c_uint,
        c_uint,
    ) -> *mut XImage,
    attach: unsafe extern "C" fn(*mut c_void, *mut XShmSegmentInfo) -> c_int,
    detach: unsafe extern "C" fn(*mut c_void, *mut XShmSegmentInfo) -> c_int,
    get_image: unsafe extern "C" fn(*mut c_void, c_ulong, *mut XImage, c_int, c_int, c_ulong) -> c_int,
    shmget: unsafe extern "C" fn(c_int, usize, c_int) -> c_int,
    shmat: unsafe extern "C" fn(c_int, *const c_void, c_int) -> *mut c_void,
    shmdt: unsafe extern "C" fn(*const c_void) -> c_int,
    shmctl: unsafe extern "C" fn(c_int, c_int, *mut c_void) -> c_int,
}

#[cfg(target_os = "linux")]
unsafe impl Send for XShmLib {}
#[cfg(target_os = "linux")]
unsafe impl Sync for XShmLib {}

#[cfg(target_os = "linux")]
impl XShmLib {
    fn get() -> Option<&'static Self> {
        static LIB: OnceLock<Option<XShmLib>> = OnceLock::new();
        LIB.get_or_init(|| unsafe {
            let h_ext = sys_dl::open_any(&[c"libXext.so.6", c"libXext.so"]);
            if h_ext.is_null() {
                return None;
            }
            let h_libc = {
                let main_prog = sys_dl::dlopen(ptr::null(), sys_dl::RTLD_LAZY);
                if !main_prog.is_null() {
                    main_prog
                } else {
                    sys_dl::open_any(&[c"libc.so.6", c"libc.so"])
                }
            };
            if h_libc.is_null() {
                return None;
            }
            Some(XShmLib {
                query_extension: sys_dl::load_sym(h_ext, c"XShmQueryExtension")?,
                create_image: sys_dl::load_sym(h_ext, c"XShmCreateImage")?,
                attach: sys_dl::load_sym(h_ext, c"XShmAttach")?,
                detach: sys_dl::load_sym(h_ext, c"XShmDetach")?,
                get_image: sys_dl::load_sym(h_ext, c"XShmGetImage")?,
                shmget: sys_dl::load_sym(h_libc, c"shmget")?,
                shmat: sys_dl::load_sym(h_libc, c"shmat")?,
                shmdt: sys_dl::load_sym(h_libc, c"shmdt")?,
                shmctl: sys_dl::load_sym(h_libc, c"shmctl")?,
            })
        })
        .as_ref()
    }
}

#[cfg(target_os = "linux")]
struct XTestLib {
    query_extension: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int, *mut c_int, *mut c_int) -> c_int,
    fake_motion: unsafe extern "C" fn(*mut c_void, c_int, c_int, c_int, c_ulong) -> c_int,
    fake_rel_motion: unsafe extern "C" fn(*mut c_void, c_int, c_int, c_ulong) -> c_int,
    fake_button: unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int,
    fake_key: unsafe extern "C" fn(*mut c_void, c_uint, c_int, c_ulong) -> c_int,
}

#[cfg(target_os = "linux")]
unsafe impl Send for XTestLib {}
#[cfg(target_os = "linux")]
unsafe impl Sync for XTestLib {}

#[cfg(target_os = "linux")]
impl XTestLib {
    fn get() -> Option<&'static Self> {
        static LIB: OnceLock<Option<XTestLib>> = OnceLock::new();
        LIB.get_or_init(|| unsafe {
            let h = sys_dl::open_any(&[c"libXtst.so.6", c"libXtst.so"]);
            if h.is_null() {
                return None;
            }
            Some(XTestLib {
                query_extension: sys_dl::load_sym(h, c"XTestQueryExtension")?,
                fake_motion: sys_dl::load_sym(h, c"XTestFakeMotionEvent")?,
                fake_rel_motion: sys_dl::load_sym(h, c"XTestFakeRelativeMotionEvent")?,
                fake_button: sys_dl::load_sym(h, c"XTestFakeButtonEvent")?,
                fake_key: sys_dl::load_sym(h, c"XTestFakeKeyEvent")?,
            })
        })
        .as_ref()
    }
}

#[cfg(target_os = "linux")]
struct XFixesLib {
    query_extension: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int,
    query_version: unsafe extern "C" fn(*mut c_void, *mut c_int, *mut c_int) -> c_int,
    get_cursor_image: unsafe extern "C" fn(*mut c_void) -> *mut XFixesCursorImage,
    hide_cursor: Option<unsafe extern "C" fn(*mut c_void, c_ulong)>,
    show_cursor: Option<unsafe extern "C" fn(*mut c_void, c_ulong)>,
}

#[cfg(target_os = "linux")]
unsafe impl Send for XFixesLib {}
#[cfg(target_os = "linux")]
unsafe impl Sync for XFixesLib {}

#[cfg(target_os = "linux")]
impl XFixesLib {
    fn get() -> Option<&'static Self> {
        static LIB: OnceLock<Option<XFixesLib>> = OnceLock::new();
        LIB.get_or_init(|| unsafe {
            let h = sys_dl::open_any(&[c"libXfixes.so.3", c"libXfixes.so"]);
            if h.is_null() {
                return None;
            }
            Some(XFixesLib {
                query_extension: sys_dl::load_sym(h, c"XFixesQueryExtension")?,
                query_version: sys_dl::load_sym(h, c"XFixesQueryVersion")?,
                get_cursor_image: sys_dl::load_sym(h, c"XFixesGetCursorImage")?,
                hide_cursor: sys_dl::load_sym(h, c"XFixesHideCursor"),
                show_cursor: sys_dl::load_sym(h, c"XFixesShowCursor"),
            })
        })
        .as_ref()
    }
}

// ============================================================================
// Environment &Bounded Subprocess Helpers (`linux`)
// ============================================================================

#[cfg(target_os = "linux")]
fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn has_x11_env() -> bool {
    non_empty_env("DISPLAY").is_some()
}

#[cfg(target_os = "linux")]
fn has_wayland_env() -> bool {
    non_empty_env("WAYLAND_DISPLAY").is_some()
        || non_empty_env("KUKU_ORIG_WAYLAND_DISPLAY").is_some()
        || non_empty_env("HYPRLAND_INSTANCE_SIGNATURE").is_some()
        || non_empty_env("SWAYSOCK").is_some()
}

#[cfg(target_os = "linux")]
fn is_wayland_session() -> bool {
    let xdg = non_empty_env("XDG_SESSION_TYPE");
    should_prefer_uinput_first(xdg.as_deref(), has_wayland_env(), has_x11_env())
}

#[cfg(target_os = "linux")]
fn has_gui_session() -> bool {
    has_x11_env()
        || has_wayland_env()
        || crate::linux_service::is_linux_prelogin_service_mode()
        || crate::linux::helper_ipc::is_helper_connected_or_available()
}

#[cfg(target_os = "linux")]
fn command_exists(bin: &str) -> bool {
    if bin.contains('/') {
        return std::path::Path::new(bin).is_file();
    }
    let Some(path_os) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&path_os) {
        let candidate = dir.join(bin);
        if candidate.is_file() {
            return true;
        }
    }
    false
}

#[cfg(target_os = "linux")]
fn monotonic_ms() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    let start = EPOCH.get_or_init(Instant::now);
    start.elapsed().as_millis() as u64
}

#[cfg(target_os = "linux")]
fn apply_preserved_wayland_env(cmd: &mut Command) {
    if non_empty_env("WAYLAND_DISPLAY").is_none()
        && let Some(orig_display) = non_empty_env("KUKU_ORIG_WAYLAND_DISPLAY")
    {
        cmd.env("WAYLAND_DISPLAY", orig_display);
        if non_empty_env("WAYLAND_SOCKET").is_none()
            && let Some(orig_socket) = non_empty_env("KUKU_ORIG_WAYLAND_SOCKET")
        {
            cmd.env("WAYLAND_SOCKET", orig_socket);
        }
    }
}

/// Runs a subprocess capturing `stdout` (up to `max_bytes`) with a strict wall-clock `timeout`,
/// killing the child if it hangs so frozen X11/Wayland utilities never stall host worker threads.
#[cfg(target_os = "linux")]
fn run_command_stdout_bounded_inner(
    bin: &str,
    args: &[&str],
    timeout: Duration,
    max_bytes: usize,
    reject_if_exceeds: bool,
) -> Option<Vec<u8>> {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    apply_preserved_wayland_env(&mut cmd);
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
    let read_limit = if reject_if_exceeds {
        (max_bytes as u64).saturating_add(1)
    } else {
        max_bytes as u64
    };
    let _ = std::thread::Builder::new()
        .name("kuku-cmd-out".into())
        .spawn(move || {
            let mut buf = Vec::new();
            let _ = stdout.take(read_limit).read_to_end(&mut buf);
            let _ = tx.send(buf);
        });

    let deadline = Instant::now() + timeout.max(Duration::from_millis(60));
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let buf = rx.recv_timeout(Duration::from_millis(200)).ok()?;
                if reject_if_exceeds && buf.len() > max_bytes {
                    return None;
                }
                return Some(buf);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return None;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            Err(_) => return None,
        }
    }
}

#[cfg(target_os = "linux")]
fn run_command_stdout_bounded(
    bin: &str,
    args: &[&str],
    timeout: Duration,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    run_command_stdout_bounded_inner(bin, args, timeout, max_bytes, false)
}

#[cfg(target_os = "linux")]
fn run_command_status_bounded(bin: &str, args: &[&str], timeout: Duration) -> bool {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    apply_preserved_wayland_env(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };
    let deadline = Instant::now() + timeout.max(Duration::from_millis(60));
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return false;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            Err(_) => return false,
        }
    }
}

#[cfg(target_os = "linux")]
fn run_command_stdout_strict_max(
    bin: &str,
    args: &[&str],
    timeout: Duration,
    max_bytes: usize,
) -> Option<Vec<u8>> {
    run_command_stdout_bounded_inner(bin, args, timeout, max_bytes, true)
}

/// Writes `stdin_bytes` to a subprocess with `stdout`/`stderr` redirected to `/dev/null` so
/// clipboard tools (`xclip` / `wl-copy`) that fork background selection-owner daemons never keep
/// pipes open or block `wait_with_output`.
#[cfg(target_os = "linux")]
fn run_command_stdin_detached_safe(bin: &str, args: &[&str], stdin_bytes: &[u8], timeout: Duration) -> bool {
    let mut cmd = Command::new(bin);
    cmd.args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    apply_preserved_wayland_env(&mut cmd);
    let Ok(mut child) = cmd.spawn() else {
        return false;
    };

    if let Some(mut stdin) = child.stdin.take() {
        let payload = stdin_bytes.to_vec();
        let (tx, rx) = std::sync::mpsc::sync_channel::<bool>(1);
        let _ = std::thread::Builder::new()
            .name("kuku-cmd-in".into())
            .spawn(move || {
                let ok = stdin.write_all(&payload).is_ok() && stdin.flush().is_ok();
                drop(stdin);
                let _ = tx.send(ok);
            });
        if !rx.recv_timeout(timeout).unwrap_or(false) {
            let _ = child.kill();
            let _ = std::thread::spawn(move || {
                let _ = child.wait();
            });
            return false;
        }
    }

    let deadline = Instant::now() + timeout.max(Duration::from_millis(60));
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => {
                if Instant::now() >= deadline {
                    // Selection owner stayed resident in foreground after consuming EOF on stdin:
                    // reap asynchronously without killing so clipboard ownership remains intact.
                    let _ = std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    return true;
                }
                std::thread::sleep(Duration::from_millis(8));
            }
            Err(_) => return false,
        }
    }
}

#[cfg(target_os = "linux")]
fn open_x11_display(x11: &X11Lib) -> Option<*mut c_void> {
    let disp_env = non_empty_env("DISPLAY")?;
    let c_disp = CString::new(disp_env).ok()?;
    let (dpy, had_err) = x11.with_error_trap(|| unsafe { (x11.open_display)(c_disp.as_ptr()) });
    if dpy.is_null() || had_err {
        if !dpy.is_null() {
            unsafe {
                let _ = (x11.close_display)(dpy);
            }
        }
        None
    } else {
        Some(dpy)
    }
}

// ============================================================================
// 1. Multi-Monitor Enumeration & Topology Epoch (`list_monitors`)
// ============================================================================

#[cfg(target_os = "linux")]
static LINUX_TOPOLOGY_EPOCH: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "linux")]
struct MonitorCacheState {
    generation: u64,
    fetched_at: Option<Instant>,
    has_initial_snapshot: bool,
    topology_sig: u64,
    monitors: Vec<DesktopMonitorInfo>,
}

#[cfg(target_os = "linux")]
static LINUX_MONITOR_CACHE: OnceLock<Mutex<MonitorCacheState>> = OnceLock::new();

#[cfg(target_os = "linux")]
pub fn invalidate_monitor_cache() {
    if let Some(cache) = NIRI_LAYOUT_CACHE.get()
        && let Ok(mut cache) = cache.lock()
    {
        cache.invalidate();
    }
    if let Some(lk) = LINUX_MONITOR_CACHE.get()
        && let Ok(mut g) = lk.lock()
    {
        g.generation = g.generation.wrapping_add(1);
        g.fetched_at = None;
    }
}

#[cfg(target_os = "linux")]
fn probe_x11_root_monitor() -> Vec<DesktopMonitorInfo> {
    let Some(x11) = X11Lib::get() else {
        return Vec::new();
    };
    let Some(dpy) = open_x11_display(x11) else {
        return Vec::new();
    };
    let (dims, _) = x11.with_error_trap(|| unsafe {
        let scr = (x11.default_screen)(dpy);
        let w = (x11.display_width)(dpy, scr);
        let h = (x11.display_height)(dpy, scr);
        let _ = (x11.close_display)(dpy);
        (w, h)
    });
    if dims.0 >= 160 && dims.1 >= 120 {
        vec![DesktopMonitorInfo {
            id: "display-0".into(),
            name: "Display 1 · X11 (Primary)".into(),
            width: dims.0 as u32,
            height: dims.1 as u32,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: true,
            is_virtual: false,
            native_id: fnv1a_str_id("X11-Root-0"),
        }]
    } else {
        Vec::new()
    }
}

/// Selects active DRM sysfs connectors when present, otherwise falls back to connected-but-
/// disabled connectors (GNOME/Mutter DPMS-Off) so monitor enumeration and wake input never deadlock.
#[cfg(any(target_os = "linux", test))]
pub fn select_drm_sysfs_entries_with_dpms_fallback(
    enabled_entries: &[(String, String, String)],
    disabled_entries: &[(String, String, String)],
) -> Vec<DesktopMonitorInfo> {
    let active = parse_drm_sysfs_monitors(enabled_entries);
    if !active.is_empty() {
        return active;
    }
    parse_drm_sysfs_monitors(disabled_entries)
}

/// Returns `true` when DRM capture is genuinely available even if all CRTCs are temporarily
/// powered off by KMS DPMS blanking at GDM pre-login or the GNOME lockscreen.
#[cfg(any(target_os = "linux", test))]
pub fn is_drm_capture_capable_even_if_dpms_off(
    active_crtcs: u32,
    monitors_len: usize,
    cards_found: u32,
    cap_sys_admin_ok: bool,
    sysfs_connected: bool,
) -> bool {
    active_crtcs > 0
        || monitors_len > 0
        || (cards_found > 0 && cap_sys_admin_ok && sysfs_connected)
}

#[cfg(target_os = "linux")]
fn probe_drm_sysfs_monitors_live() -> Vec<DesktopMonitorInfo> {
    let Ok(rd) = std::fs::read_dir("/sys/class/drm") else {
        return Vec::new();
    };
    let mut enabled_entries: Vec<(String, String, String)> = Vec::new();
    let mut disabled_entries: Vec<(String, String, String)> = Vec::new();
    for item in rd.flatten() {
        let name = item.file_name().to_string_lossy().into_owned();
        if !name.starts_with("card") || !name.contains('-') {
            continue;
        }
        let dir = item.path();
        let Ok(status) = std::fs::read_to_string(dir.join("status")) else {
            continue;
        };
        let is_disabled = std::fs::read_to_string(dir.join("enabled"))
            .is_ok_and(|e| e.trim().eq_ignore_ascii_case("disabled"));
        let Ok(modes) = std::fs::read_to_string(dir.join("modes")) else {
            continue;
        };
        if is_disabled {
            disabled_entries.push((name, status, modes));
        } else {
            enabled_entries.push((name, status, modes));
        }
    }
    select_drm_sysfs_entries_with_dpms_fallback(&enabled_entries, &disabled_entries)
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_hyprctl_monitors_json(raw_json: &str) -> Vec<DesktopMonitorInfo> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut any_primary = false;
    for item in &items {
        if item.get("disabled").and_then(|v| v.as_bool()).unwrap_or(false) {
            continue;
        }
        let conn = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Wayland");
        let phys_w = item.get("width").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        let phys_h = item.get("height").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
        if phys_w == 0 || phys_h == 0 {
            continue;
        }
        let scale = item
            .get("scale")
            .and_then(|v| v.as_f64())
            .filter(|s| s.is_finite() && *s >= 0.25 && *s <= 8.0)
            .unwrap_or(1.0);
        let transform = item.get("transform").and_then(|v| v.as_u64()).unwrap_or(0);
        let (eff_phys_w, eff_phys_h) = if transform % 2 == 1 {
            (phys_h, phys_w)
        } else {
            (phys_w, phys_h)
        };
        let log_w = ((eff_phys_w as f64) / scale).round().max(64.0) as u32;
        let log_h = ((eff_phys_h as f64) / scale).round().max(64.0) as u32;
        let origin_x = item.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let origin_y = item.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32;
        let hz = item
            .get("refreshRate")
            .and_then(|v| v.as_f64())
            .map(|r| r.round().clamp(1.0, 500.0) as u32)
            .unwrap_or(60);
        let focused = item.get("focused").and_then(|v| v.as_bool()).unwrap_or(false);
        if focused {
            any_primary = true;
        }
        let idx = out.len();
        out.push(DesktopMonitorInfo {
            id: format!("display-{idx}"),
            name: format!(
                "Display {} · {conn}{}",
                idx + 1,
                if focused { " (Primary)" } else { "" }
            ),
            width: log_w,
            height: log_h,
            pixel_width: 0,
            pixel_height: 0,
            origin_x,
            origin_y,
            refresh_rate: hz,
            is_primary: focused,
            is_virtual: conn.starts_with("HEADLESS-"),
            native_id: item
                .get("id")
                .and_then(|v| v.as_u64())
                .unwrap_or_else(|| fnv1a_str_id(conn)),
        });
    }
    if !any_primary && let Some(first) = out.first_mut() {
        first.is_primary = true;
        if !first.name.ends_with("(Primary)") {
            first.name.push_str(" (Primary)");
        }
    }
    out
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_sway_outputs_json(raw_json: &str) -> Vec<DesktopMonitorInfo> {
    let Ok(serde_json::Value::Array(items)) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut any_primary = false;
    for item in &items {
        if !item.get("active").and_then(|v| v.as_bool()).unwrap_or(true) {
            continue;
        }
        let conn = item
            .get("name")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Wayland");
        let rect = item.get("rect");
        let log_w = rect
            .and_then(|r| r.get("width"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let log_h = rect
            .and_then(|r| r.get("height"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        if log_w == 0 || log_h == 0 {
            continue;
        }
        let origin_x = rect
            .and_then(|r| r.get("x"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as i32;
        let origin_y = rect
            .and_then(|r| r.get("y"))
            .and_then(|v| v.as_i64())
            .unwrap_or(0) as i32;
        let hz = item
            .get("current_mode")
            .and_then(|m| m.get("refresh"))
            .and_then(|v| v.as_u64())
            .map(|mhz| ((mhz as f64) / 1000.0).round().clamp(1.0, 500.0) as u32)
            .unwrap_or(60);
        let focused = item.get("focused").and_then(|v| v.as_bool()).unwrap_or(false);
        if focused {
            any_primary = true;
        }
        let idx = out.len();
        out.push(DesktopMonitorInfo {
            id: format!("display-{idx}"),
            name: format!(
                "Display {} · {conn}{}",
                idx + 1,
                if focused { " (Primary)" } else { "" }
            ),
            width: log_w,
            height: log_h,
            pixel_width: 0,
            pixel_height: 0,
            origin_x,
            origin_y,
            refresh_rate: hz,
            is_primary: focused,
            is_virtual: conn.starts_with("HEADLESS-"),
            native_id: fnv1a_str_id(conn),
        });
    }
    if !any_primary && let Some(first) = out.first_mut() {
        first.is_primary = true;
        if !first.name.ends_with("(Primary)") {
            first.name.push_str(" (Primary)");
        }
    }
    out
}

/// niri's IPC rectangles already include fractional scale and output transforms.
#[cfg(any(target_os = "linux", test))]
fn parse_niri_outputs_json(raw: &[u8]) -> Vec<DesktopMonitorInfo> {
    // The IPC object order is not guaranteed. Keep display ordinals stable across polls.
    let Ok(outputs) = serde_json::from_slice::<std::collections::BTreeMap<String, serde_json::Value>>(raw)
    else {
        return Vec::new();
    };
    let mut monitors = Vec::new();
    for (connector, output) in outputs {
        let Some(logical) = output.get("logical").filter(|it| it.is_object()) else {
            continue; // disabled output
        };
        let dim = |key: &str| u32::try_from(logical.get(key)?.as_u64()?).ok().filter(|&v| v > 0);
        let pos = |key: &str| i32::try_from(logical.get(key)?.as_i64()?).ok();
        let (Some(width), Some(height), Some(origin_x), Some(origin_y)) =
            (dim("width"), dim("height"), pos("x"), pos("y"))
        else {
            continue;
        };
        if connector.is_empty() || connector.chars().any(char::is_whitespace) {
            continue;
        }
        let refresh_rate = output
            .get("current_mode")
            .and_then(|v| usize::try_from(v.as_u64()?).ok())
            .and_then(|mode| output.get("modes")?.get(mode)?.get("refresh_rate")?.as_u64())
            .map(|mhz| ((mhz as f64) / 1000.0).round().clamp(1.0, 500.0) as u32)
            .unwrap_or(60);
        let idx = monitors.len();
        let primary = idx == 0;
        let suffix = if primary { " (Primary)" } else { "" };
        monitors.push(DesktopMonitorInfo {
            id: format!("display-{idx}"),
            name: format!("Display {} · {connector} [niri]{suffix}", idx + 1),
            width,
            height,
            pixel_width: 0,
            pixel_height: 0,
            origin_x,
            origin_y,
            refresh_rate,
            is_primary: primary,
            is_virtual: connector.starts_with("HEADLESS-") || connector.starts_with("Virtual-"),
            native_id: fnv1a_str_id(&connector),
        });
    }
    monitors
}

#[cfg(target_os = "linux")]
const NIRI_PROBE_RETRY: Duration = Duration::from_millis(250);

#[cfg(target_os = "linux")]
#[derive(Default)]
struct NiriLayoutCache {
    generation: u64,
    probing: bool,
    snapshot: Option<(Instant, Vec<DesktopMonitorInfo>)>,
    retry_after: Option<Instant>,
}

#[cfg(target_os = "linux")]
impl NiriLayoutCache {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.snapshot = None;
        self.retry_after = None;
    }

    fn get_or_probe(
        cache: &Mutex<Self>,
        probe: impl FnOnce() -> Vec<DesktopMonitorInfo>,
    ) -> Vec<DesktopMonitorInfo> {
        let generation = {
            let Ok(mut cached) = cache.lock() else {
                return Vec::new();
            };
            let now = Instant::now();
            if let Some((checked_at, monitors)) = &cached.snapshot
                && now.saturating_duration_since(*checked_at) < Duration::from_secs(5)
            {
                return monitors.clone();
            }
            if cached.probing || cached.retry_after.is_some_and(|retry| now < retry) {
                return Vec::new();
            }
            cached.probing = true;
            cached.generation
        };

        // Never hold the cache mutex while waiting for a compositor subprocess.
        let monitors = probe();
        let Ok(mut cached) = cache.lock() else {
            return Vec::new();
        };
        cached.probing = false;
        if cached.generation != generation {
            return Vec::new(); // The result belongs to the invalidated topology.
        }
        let now = Instant::now();
        if monitors.is_empty() {
            cached.snapshot = None;
            // A slow/missing compositor is not an authoritative empty layout.
            cached.retry_after = Some(now + NIRI_PROBE_RETRY);
        } else {
            cached.snapshot = Some((now, monitors.clone()));
            cached.retry_after = None;
        }
        monitors
    }
}

#[cfg(target_os = "linux")]
static NIRI_LAYOUT_CACHE: OnceLock<Mutex<NiriLayoutCache>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn is_niri_session() -> bool {
    non_empty_env("NIRI_SOCKET").is_some()
        || non_empty_env("XDG_CURRENT_DESKTOP").is_some_and(|value| {
            value.split(':').any(|desktop| desktop.eq_ignore_ascii_case("niri"))
        })
}

#[cfg(target_os = "linux")]
fn niri_logical_monitors() -> Vec<DesktopMonitorInfo> {
    if !is_niri_session() {
        return Vec::new();
    }
    NiriLayoutCache::get_or_probe(
        NIRI_LAYOUT_CACHE.get_or_init(|| Mutex::new(NiriLayoutCache::default())),
        || {
            run_command_stdout_strict_max(
                "niri", &["msg", "--json", "outputs"], Duration::from_millis(60), 256 * 1024,
            )
            .map(|bytes| parse_niri_outputs_json(&bytes))
            .unwrap_or_default()
        },
    )
}

#[cfg(target_os = "linux")]
fn query_monitors_uncached() -> Vec<DesktopMonitorInfo> {
    let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
    if prelogin {
        let drm = crate::linux::drm_capture::list_drm_monitors();
        if !drm.is_empty() {
            return drm;
        }
    }
    if !prelogin
        && super::is_linux_prefer_drm_capture()
        && let Some(resp) = crate::linux::helper_ipc::helper_list_drm_monitors()
        && !resp.monitors.is_empty()
    {
        return resp.monitors;
    }
    if !has_gui_session() {
        return Vec::new();
    }
    let wayland = is_wayland_session();
    if wayland {
        let portal_mons = crate::linux::pipewire_capture::list_portal_monitors();
        if !portal_mons.is_empty() {
            return portal_mons;
        }
        let niri_mons = niri_logical_monitors();
        if !niri_mons.is_empty() {
            return niri_mons;
        }
        if (non_empty_env("HYPRLAND_INSTANCE_SIGNATURE").is_some() || command_exists("hyprctl"))
            && let Some(stdout) =
                run_command_stdout_bounded("hyprctl", &["monitors", "-j"], Duration::from_millis(650), 256 * 1024)
        {
            let parsed = parse_hyprctl_monitors_json(&String::from_utf8_lossy(&stdout));
            if !parsed.is_empty() {
                return parsed;
            }
        }
        if (non_empty_env("SWAYSOCK").is_some() || command_exists("swaymsg"))
            && let Some(stdout) = run_command_stdout_bounded(
                "swaymsg",
                &["-t", "get_outputs", "-r"],
                Duration::from_millis(650),
                256 * 1024,
            )
        {
            let parsed = parse_sway_outputs_json(&String::from_utf8_lossy(&stdout));
            if !parsed.is_empty() {
                return parsed;
            }
        }
    }
    if !wayland
        && has_x11_env()
        && let Some(stdout) =
            run_command_stdout_bounded("xrandr", &["--current"], Duration::from_millis(900), 256 * 1024)
    {
        let txt = String::from_utf8_lossy(&stdout);
        let parsed = parse_xrandr_monitors(&txt);
        if !parsed.is_empty() {
            return parsed;
        }
    }
    if !wayland && has_x11_env() {
        let root_mons = probe_x11_root_monitor();
        if !root_mons.is_empty() {
            return root_mons;
        }
    }
    let drm_mons = probe_drm_sysfs_monitors_live();
    if !drm_mons.is_empty() {
        return drm_mons;
    }
    if !prelogin
        && let Some(resp) = crate::linux::helper_ipc::helper_list_drm_monitors()
        && !resp.monitors.is_empty()
    {
        return resp.monitors;
    }
    if has_wayland_env() && command_exists("grim") {
        // Nested/headless Wayland compositor without DRM sysfs entries: probe geometry via grim PPM header.
        if let Some(ppm) =
            run_command_stdout_bounded("grim", &["-t", "ppm", "-"], Duration::from_millis(900), 64 * 1024 * 1024)
            && let Ok((w, h, _)) = parse_ppm_p6_to_rgba(&ppm)
        {
            return vec![DesktopMonitorInfo {
                id: "display-0".into(),
                name: "Display 1 · Wayland (Primary)".into(),
                width: w,
                height: h,
                pixel_width: 0,
                pixel_height: 0,
                origin_x: 0,
                origin_y: 0,
                refresh_rate: 60,
                is_primary: true,
                is_virtual: false,
                native_id: fnv1a_str_id("Wayland-0"),
            }];
        }
    }
    Vec::new()
}

pub fn list_monitors() -> Vec<DesktopMonitorInfo> {
    #[cfg(target_os = "linux")]
    {
        if !has_gui_session() {
            let lk = LINUX_MONITOR_CACHE.get_or_init(|| {
                Mutex::new(MonitorCacheState {
                    generation: 0,
                    fetched_at: None,
                    has_initial_snapshot: false,
                    topology_sig: 0,
                    monitors: Vec::new(),
                })
            });
            if let Ok(mut g) = lk.lock() {
                if !g.monitors.is_empty() {
                    g.monitors.clear();
                    g.topology_sig = 0;
                    LINUX_TOPOLOGY_EPOCH.fetch_add(1, Ordering::AcqRel);
                }
                g.has_initial_snapshot = true;
                g.fetched_at = Some(Instant::now());
            }
            return Vec::new();
        }

        let lk = LINUX_MONITOR_CACHE.get_or_init(|| {
            Mutex::new(MonitorCacheState {
                generation: 0,
                fetched_at: None,
                has_initial_snapshot: false,
                topology_sig: 0,
                monitors: Vec::new(),
            })
        });
        // A Wayland/DRM fallback during a transient niri probe failure must not
        // outlive the retry window. Positive niri layouts are cached separately.
        let ttl = if is_niri_session() {
            NIRI_PROBE_RETRY
        } else {
            Duration::from_secs(5)
        };
        let generation = if let Ok(g) = lk.lock() {
            let effective_ttl = if g.monitors.is_empty() {
                Duration::from_millis(400)
            } else {
                ttl
            };
            if let Some(ts) = g.fetched_at
                && ts.elapsed() < effective_ttl
            {
                return g.monitors.clone();
            }
            Some(g.generation)
        } else {
            None
        };

        let fresh = query_monitors_uncached();
        let sig = super::hash_monitor_topology(&fresh);
        if let Ok(mut g) = lk.lock()
            && generation == Some(g.generation)
        {
            if g.has_initial_snapshot && g.topology_sig != sig {
                LINUX_TOPOLOGY_EPOCH.fetch_add(1, Ordering::AcqRel);
            }
            g.topology_sig = sig;
            g.has_initial_snapshot = true;
            g.fetched_at = Some(Instant::now());
            g.monitors = fresh.clone();
        }
        fresh
    }
    #[cfg(not(target_os = "linux"))]
    {
        Vec::new()
    }
}

pub fn init_process_dpi_awareness() {
    #[cfg(target_os = "linux")]
    if has_x11_env() {
        // Ensure XInitThreads() runs once on the main thread before Tokio/host threads
        // or winit/cpui open X11 connections.
        let _ = X11Lib::get();
    }
}
pub fn sync_host_power_keepawake(_listening: bool, _active_controllers: usize) {}

pub fn monitor_topology_epoch() -> u64 {
    #[cfg(target_os = "linux")]
    {
        let _ = list_monitors();
        LINUX_TOPOLOGY_EPOCH.load(Ordering::Acquire)
    }
    #[cfg(not(target_os = "linux"))]
    {
        1
    }
}

// ============================================================================
// Single-Instance File Lock (`flock`)
// ============================================================================

#[cfg(target_os = "linux")]
static LINUX_SINGLE_INSTANCE_LOCK: OnceLock<Mutex<Option<std::fs::File>>> = OnceLock::new();

#[cfg(target_os = "linux")]
pub fn try_acquire_single_instance_or_signal_existing(
    data_dir: &std::path::Path,
    allow_multi: bool,
) -> bool {
    if allow_multi {
        return true;
    }
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;

    let _ = std::fs::create_dir_all(data_dir);
    let is_autostart = std::env::args().any(|a| a == "--autostart");
    let lock_path = data_dir.join("kuku-remote-instance.lock");
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
    else {
        return true;
    };
    let is_relaunch = std::env::args()
        .any(|a| a == "--ota-relaunch" || a == "--relaunch-elevated" || a == "--handoff");
    let attempts = if is_relaunch { 40 } else { 1 };
    let mut locked = false;
    for i in 0..attempts {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) == 0 } {
            locked = true;
            break;
        }
    }
    if !locked {
        if !is_autostart {
            let _ = std::fs::write(data_dir.join("wake.signal"), b"wake");
        }
        return false;
    }
    let store = LINUX_SINGLE_INSTANCE_LOCK.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = store.lock() {
        *g = Some(file);
    }
    true
}

#[cfg(not(target_os = "linux"))]
pub fn try_acquire_single_instance_or_signal_existing(
    _data_dir: &std::path::Path,
    _allow_multi: bool,
) -> bool {
    true
}

#[cfg(target_os = "linux")]
pub fn release_single_instance_mutex() {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_UN: i32 = 8;
    if let Some(store) = LINUX_SINGLE_INSTANCE_LOCK.get()
        && let Ok(mut g) = store.lock()
        && let Some(file) = g.take()
    {
        unsafe {
            let _ = flock(file.as_raw_fd(), LOCK_UN);
        }
    }
}

#[cfg(not(target_os = "linux"))]
pub fn release_single_instance_mutex() {}

// ============================================================================
// 2. Permissions & Diagnostics (`permission_status`)
// ============================================================================

#[cfg(target_os = "linux")]
fn probe_x11_and_xtest_capabilities() -> (bool, bool) {
    if !has_x11_env() {
        return (false, false);
    }
    let Some(x11) = X11Lib::get() else {
        return (false, false);
    };
    let Some(dpy) = open_x11_display(x11) else {
        return (false, false);
    };
    let xtest_ok = if let Some(xtst) = XTestLib::get() {
        let mut ev_b: c_int = 0;
        let mut err_b: c_int = 0;
        let mut maj: c_int = 0;
        let mut min: c_int = 0;
        let (rc, had_err) = x11.with_error_trap(|| unsafe {
            (xtst.query_extension)(dpy, &mut ev_b, &mut err_b, &mut maj, &mut min)
        });
        rc != 0 && !had_err
    } else {
        false
    };
    unsafe {
        let _ = (x11.close_display)(dpy);
    }
    (true, xtest_ok)
}

#[cfg(target_os = "linux")]
fn build_linux_permission_hint(screen_ok: bool, input_ok: bool) -> Option<String> {
    format_linux_permission_hint(
        has_gui_session(),
        is_wayland_session(),
        has_x11_env(),
        screen_ok,
        input_ok,
    )
}

#[cfg(target_os = "linux")]
static LINUX_INPUT_HINT_LOGGED: AtomicBool = AtomicBool::new(false);

pub fn linux_desktop_has_capture_capability() -> bool {
    #[cfg(target_os = "linux")]
    {
        if crate::linux_service::is_linux_prelogin_service_mode() {
            return true;
        }
        if !has_gui_session() {
            return false;
        }
        if crate::linux::helper_ipc::is_helper_connected_or_available() {
            return true;
        }
        if is_wayland_session() {
            let portal_probe = crate::linux::portal_dbus::probe_portal_desktop_available();
            let pw_ok = crate::linux::pipewire_dl::PipeWireLib::is_available();
            return (portal_probe.screencast_available && pw_ok)
                || (has_wayland_env() && command_exists("grim"));
        }
        let (x11_ok, _) = probe_x11_and_xtest_capabilities();
        x11_ok || (has_wayland_env() && command_exists("grim"))
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

pub fn core_capture_input_permissions() -> (bool, bool) {
    #[cfg(target_os = "linux")]
    {
        let st = compute_linux_permission_status(false);
        (st.screen_capture_granted, st.input_control_granted)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (false, false)
    }
}

#[cfg(target_os = "linux")]
static HELPER_DRM_SCREEN_CACHE: OnceLock<Mutex<(Option<Instant>, bool)>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn helper_has_screen_capture_ready() -> bool {
    let cell = HELPER_DRM_SCREEN_CACHE.get_or_init(|| Mutex::new((None, false)));
    if let Ok(g) = cell.lock()
        && let Some(ts) = g.0
    {
        let ttl = if g.1 {
            Duration::from_secs(3)
        } else {
            Duration::from_millis(500)
        };
        if ts.elapsed() < ttl {
            return g.1;
        }
    }
    let sysfs_connected = !probe_drm_sysfs_monitors_live().is_empty();
    let ready = crate::linux::helper_ipc::helper_list_drm_monitors().is_some_and(|resp| {
        is_drm_capture_capable_even_if_dpms_off(
            resp.probe.active_crtcs,
            resp.monitors.len(),
            resp.probe.cards_found,
            resp.probe.cap_sys_admin_ok,
            sysfs_connected,
        )
    });
    if let Ok(mut g) = cell.lock() {
        *g = (Some(Instant::now()), ready);
    }
    ready
}

#[cfg(target_os = "linux")]
fn compute_linux_permission_status(include_hint: bool) -> DesktopPermissionStatus {
    let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
    let helper_ok = !prelogin && crate::linux::helper_ipc::is_helper_connected_or_available();
    let helper_screen_ok = helper_ok && helper_has_screen_capture_ready();
    let uinput_ok = probe_uinput_writable();
    if prelogin {
        let drm = crate::linux::drm_capture::probe_drm_kms_status();
        let sysfs_connected = !probe_drm_sysfs_monitors_live().is_empty();
        // When Root pre-login has CAP_SYS_ADMIN and at least one DRM card, keep `screen_ok = true`
        // even if `active_crtcs == 0` / sysfs `modes` is transiently empty right after boot so the
        // DRM capture worker + periodic DPMS wake loop always start instead of deadlocking.
        let screen_ok = (drm.cards_found > 0 && drm.cap_sys_admin_ok)
            || is_drm_capture_capable_even_if_dpms_off(
                drm.active_crtcs,
                0,
                drm.cards_found,
                drm.cap_sys_admin_ok,
                sysfs_connected,
            );
        let input_ok = uinput_ok;
        return DesktopPermissionStatus {
            supported: false,
            platform: "linux".to_owned(),
            screen_capture_granted: screen_ok,
            input_control_granted: input_ok,
            is_elevated: unsafe { libc::geteuid() == 0 },
            service_bridge_ready: false,
            firewall_ready: true,
            virtual_display_ready: is_virtual_display_ready(),
            session_type: Some("drm_prelogin".to_owned()),
            permission_hint: if include_hint {
                if screen_ok && input_ok {
                    None
                } else {
                    let mut missing = Vec::new();
                    if !screen_ok {
                        missing.push("pre-login Root DRM unavailable (check /dev/dri/card* and CAP_SYS_ADMIN)");
                    }
                    if !input_ok {
                        missing.push("pre-login /dev/uinput unavailable");
                    }
                    Some(format!(
                        "Linux pre-login service: {} (Remote Terminal & File Transfer remain available)",
                        missing.join("; ")
                    ))
                }
            } else {
                None
            },
            capture_backend: Some("linux_prelogin_drm".to_owned()),
            input_backend: Some("linux_uinput".to_owned()),
            wayland_restore_token_saved: None,
            portal_session_active: None,
            macos_bundle_path: None,
            macos_app_translocated: false,
            macos_outside_applications: false,
        };
    }

    let gui = has_gui_session();
    let wayland = is_wayland_session();
    let (x11_ok, xtest_ok) = if wayland {
        (false, false)
    } else {
        probe_x11_and_xtest_capabilities()
    };
    let portal_active = wayland && crate::linux::pipewire_capture::is_portal_session_active();
    let tok_saved = if wayland {
        let data_dir = kuku_remote::portable::resolve_remote_data_dir();
        let key = crate::linux::portal_token_store::current_portal_token_key();
        Some(crate::linux::portal_token_store::has_saved_restore_token(
            &data_dir, &key,
        ))
    } else {
        None
    };
    let portal_tok_saved = tok_saved == Some(true);
    let portal_probe = if wayland {
        crate::linux::portal_dbus::probe_portal_desktop_available()
    } else {
        crate::linux::portal_dbus::PortalProbeInfo::default()
    };
    let pw_ok = wayland && crate::linux::pipewire_dl::PipeWireLib::is_available();
    let portal_silent_failed =
        wayland && crate::linux::pipewire_capture::is_portal_silent_restore_failed();
    let portal_ready = portal_active
        || (portal_probe.screencast_available && pw_ok && portal_tok_saved && !portal_silent_failed);
    let root_drm_ok = if unsafe { libc::geteuid() == 0 } {
        let drm = crate::linux::drm_capture::probe_drm_kms_status();
        let sysfs_connected = !probe_drm_sysfs_monitors_live().is_empty();
        is_drm_capture_capable_even_if_dpms_off(
            drm.active_crtcs,
            0,
            drm.cards_found,
            drm.cap_sys_admin_ok,
            sysfs_connected,
        )
    } else {
        false
    };
    let wayland_capture_ok = has_wayland_env() && command_exists("grim");
    let cli_input_ok = if wayland {
        command_exists("ydotool")
            || (non_empty_env("HYPRLAND_INSTANCE_SIGNATURE").is_some()
                && command_exists("hyprctl")
                && (command_exists("wlrctl") || command_exists("wtype")))
    } else {
        (has_x11_env() && command_exists("xdotool")) || command_exists("ydotool")
    };
    let screen_ok = if wayland {
        gui && (portal_ready || helper_screen_ok || root_drm_ok || wayland_capture_ok)
    } else {
        gui && (x11_ok || helper_screen_ok || root_drm_ok || wayland_capture_ok)
    };
    if screen_ok {
        crate::linux::pipewire_capture::set_last_wayland_portal_error(None);
    }
    let portal_input_active =
        crate::linux::pipewire_capture::active_portal_input_backend_label().is_some();
    let portal_input_ready = portal_input_active
        || (portal_probe.remote_desktop_available && portal_tok_saved && !portal_silent_failed);
    let input_ok = if wayland {
        gui && (portal_input_ready || uinput_ok || helper_ok || cli_input_ok)
    } else {
        gui && (xtest_ok || uinput_ok || helper_ok || cli_input_ok)
    };
    if gui && !input_ok {
        if !LINUX_INPUT_HINT_LOGGED.swap(true, Ordering::Relaxed)
            && let Some(hint) = build_linux_permission_hint(screen_ok, false)
        {
            tracing::warn!(%hint, "Linux desktop GUI input control unavailable");
        }
    } else {
        LINUX_INPUT_HINT_LOGGED.store(false, Ordering::Relaxed);
    }

    let elevated = unsafe { libc::geteuid() == 0 };
    let session_type = Some(
        if !gui {
            "headless"
        } else if wayland {
            "wayland"
        } else {
            "x11"
        }
        .to_owned(),
    );
    let capture_backend = Some(
        if super::is_linux_prefer_drm_capture() && helper_ok {
            "linux_helper_drm"
        } else if wayland {
            if portal_active || (portal_tok_saved && pw_ok) {
                "wayland_portal_pipewire"
            } else if helper_ok {
                "linux_helper_drm"
            } else if wayland_capture_ok {
                "wayland_grim"
            } else {
                "none"
            }
        } else if x11_ok {
            "x11_xshm"
        } else if helper_ok {
            "linux_helper_drm"
        } else {
            "none"
        }
        .to_owned(),
    );
    let input_backend = Some(
        if wayland {
            if let Some(lbl) = crate::linux::pipewire_capture::active_portal_input_backend_label() {
                lbl
            } else if uinput_ok {
                "linux_uinput"
            } else if helper_ok {
                "linux_helper_uinput"
            } else if command_exists("ydotool") {
                "cli_fallback"
            } else {
                "none"
            }
        } else if xtest_ok {
            "x11_xtest"
        } else if uinput_ok {
            "linux_uinput"
        } else if helper_ok {
            "linux_helper_uinput"
        } else if cli_input_ok {
            "cli_fallback"
        } else {
            "none"
        }
        .to_owned(),
    );

    DesktopPermissionStatus {
        supported: gui,
        platform: "linux".to_owned(),
        screen_capture_granted: screen_ok,
        input_control_granted: input_ok,
        is_elevated: elevated,
        service_bridge_ready: false,
        firewall_ready: true,
        virtual_display_ready: is_virtual_display_ready(),
        session_type,
        permission_hint: if include_hint {
            build_linux_permission_hint(screen_ok, input_ok)
        } else {
            None
        },
        capture_backend,
        input_backend,
        wayland_restore_token_saved: tok_saved,
        portal_session_active: if wayland { Some(portal_active) } else { None },
        macos_bundle_path: None,
        macos_app_translocated: false,
        macos_outside_applications: false,
    }
}

#[cfg(target_os = "linux")]
static LINUX_PERM_CACHE: OnceLock<Mutex<(Option<Instant>, DesktopPermissionStatus)>> =
    OnceLock::new();

#[cfg(target_os = "linux")]
fn invalidate_permission_status_cache() {
    if let Some(cell) = LINUX_PERM_CACHE.get()
        && let Ok(mut g) = cell.lock()
    {
        g.0 = None;
    }
}

pub fn invalidate_linux_capture_caches() {
    #[cfg(target_os = "linux")]
    {
        if let Some(cell) = HELPER_DRM_SCREEN_CACHE.get()
            && let Ok(mut g) = cell.lock()
        {
            g.0 = None;
        }
        crate::linux::helper_ipc::invalidate_helper_avail_cache();
        invalidate_permission_status_cache();
        invalidate_monitor_cache();
    }
}

#[cfg(target_os = "linux")]
pub fn invalidate_negative_screen_capture_cache() {
    let neg_perm = LINUX_PERM_CACHE
        .get()
        .and_then(|cell| cell.lock().ok())
        .is_some_and(|g| !g.1.screen_capture_granted);
    let neg_helper_drm = HELPER_DRM_SCREEN_CACHE
        .get()
        .and_then(|cell| cell.lock().ok())
        .is_some_and(|g| !g.1);
    if neg_perm || neg_helper_drm {
        invalidate_linux_capture_caches();
    }
}

#[cfg(target_os = "linux")]
pub fn is_screen_capture_granted_fast() -> bool {
    if LINUX_CAPTURE_SEQ.load(Ordering::Acquire) > 0 {
        return true;
    }
    if let Some(cell) = LINUX_PERM_CACHE.get()
        && let Ok(g) = cell.lock()
        && g.0.is_some_and(|ts| ts.elapsed() < Duration::from_millis(2500))
    {
        return g.1.screen_capture_granted;
    }
    permission_status().screen_capture_granted
}

pub fn permission_status() -> DesktopPermissionStatus {
    #[cfg(target_os = "linux")]
    {
        let cell = LINUX_PERM_CACHE.get_or_init(|| {
            Mutex::new((Some(Instant::now()), compute_linux_permission_status(true)))
        });
        if let Ok(mut g) = cell.lock() {
            if g.0.is_some_and(|ts| ts.elapsed() < Duration::from_millis(2500)) {
                return g.1.clone();
            }
            let fresh = compute_linux_permission_status(true);
            *g = (Some(Instant::now()), fresh.clone());
            return fresh;
        }
        compute_linux_permission_status(true)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let (screen_capture_granted, input_control_granted) = core_capture_input_permissions();
        DesktopPermissionStatus {
            supported: false,
            platform: std::env::consts::OS.to_owned(),
            screen_capture_granted,
            input_control_granted,
            is_elevated: false,
            service_bridge_ready: false,
            firewall_ready: false,
            virtual_display_ready: false,
            session_type: None,
            permission_hint: None,
            capture_backend: None,
            input_backend: None,
            wayland_restore_token_saved: None,
            portal_session_active: None,
            macos_bundle_path: None,
            macos_app_translocated: false,
            macos_outside_applications: false,
        }
    }
}

pub fn request_permission(kind: &str) -> bool {
    #[cfg(target_os = "linux")]
    {
        let wants_input = matches!(kind, "accessibility" | "input" | "all");
        let wants_screen = matches!(kind, "screen" | "capture" | "all");
        if is_wayland_session() && !crate::linux_service::is_linux_prelogin_service_mode() {
            if super::is_linux_prefer_drm_capture()
                && crate::linux::helper_ipc::is_helper_connected_or_available()
            {
                invalidate_linux_capture_caches();
                let st = permission_status();
                return match kind {
                    "screen" | "capture" => st.screen_capture_granted,
                    "accessibility" | "input" => st.input_control_granted,
                    _ => st.screen_capture_granted && st.input_control_granted,
                };
            }
            invalidate_permission_status_cache();
            crate::linux::portal_dbus::invalidate_portal_probe_cache();
            let probe = crate::linux::portal_dbus::probe_portal_desktop_available_interactive();
            let pw_ok = crate::linux::pipewire_dl::PipeWireLib::is_available();
            if !pw_ok {
                let detail = crate::linux::pipewire_dl::last_pipewire_load_error()
                    .unwrap_or_else(|| "libpipewire-0.3.so.0 not found".to_owned());
                let reason = format!("PipeWire 动态库加载失败 ({detail})");
                crate::linux::pipewire_capture::set_last_wayland_portal_error(Some(reason.clone()));
                tracing::warn!(
                    kind,
                    error = %detail,
                    "Wayland PipeWire library unavailable for interactive permission request; \
                     install libpipewire-0.3 or the optional isolated systemd Root DRM pre-login service"
                );
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "host.perm",
                    &format!(
                        "interactive wayland permission request blocked (kind={kind}): {reason}"
                    ),
                );
            } else if !probe.dbus_reachable {
                let reason = "D-Bus 会话总线不可达 (dbus_unreachable; 请检查 DBUS_SESSION_BUS_ADDRESS 与 xdg-desktop-portal 服务)".to_owned();
                crate::linux::pipewire_capture::set_last_wayland_portal_error(Some(reason.clone()));
                tracing::warn!(
                    kind,
                    "Wayland session D-Bus unreachable for interactive permission request; \
                     install the optional isolated systemd Root DRM pre-login service for unattended / lockscreen control"
                );
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "host.perm",
                    &format!(
                        "interactive wayland permission request blocked (kind={kind}): {reason}"
                    ),
                );
            } else {
                if !probe.screencast_available {
                    let msg = format!(
                        "Wayland ScreenCast probe returned unavailable (rd_avail={}, rd_ver={}); attempting interactive portal session anyway",
                        probe.remote_desktop_available, probe.remote_desktop_version
                    );
                    tracing::warn!(kind, "{msg}");
                    kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                }
                if wants_input && !probe.remote_desktop_available {
                    tracing::warn!(
                        kind,
                        "Wayland org.freedesktop.portal.RemoteDesktop is unavailable on this compositor; \
                         install the optional isolated systemd Root DRM pre-login service for input control"
                    );
                }
                if let Err(err) = crate::linux::pipewire_capture::ensure_portal_session(true) {
                    crate::linux::pipewire_capture::set_last_wayland_portal_error(Some(err.clone()));
                    tracing::warn!(
                        %err,
                        kind,
                        screencast_available = probe.screencast_available,
                        remote_desktop_available = probe.remote_desktop_available,
                        "Interactive Wayland Portal authorization failed or cancelled"
                    );
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.perm",
                        &format!(
                            "interactive wayland portal request failed (kind={kind}, sc_avail={}, rd_avail={}): {err}",
                            probe.screencast_available, probe.remote_desktop_available
                        ),
                    );
                } else {
                    crate::linux::pipewire_capture::set_last_wayland_portal_error(None);
                    invalidate_monitor_cache();
                }
            }
        }
        invalidate_permission_status_cache();
        let st = permission_status();
        if wants_screen && !st.screen_capture_granted {
            tracing::warn!(
                kind,
                capture_backend = ?st.capture_backend,
                hint = ?st.permission_hint,
                "Linux screen capture permission remains unavailable after request"
            );
        }
        if wants_input && !st.input_control_granted {
            tracing::warn!(
                kind,
                input_backend = ?st.input_backend,
                hint = ?st.permission_hint,
                "Linux input control permission remains unavailable after request (requires Wayland RemoteDesktop Portal, X11 libXtst, or optional isolated systemd Root DRM pre-login service)"
            );
        }
        match kind {
            "screen" | "capture" => st.screen_capture_granted,
            "accessibility" | "input" => st.input_control_granted,
            _ => st.screen_capture_granted && st.input_control_granted,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = kind;
        false
    }
}

// ============================================================================
// 3. Background Capture Engine (`kuku-linux-cap`: XShmGetImage -> XGetImage -> grim PPM)
// ============================================================================

#[cfg(target_os = "linux")]
const ZPIXMAP: c_int = 2;
#[cfg(target_os = "linux")]
const ALL_PLANES: c_ulong = !0;
#[cfg(target_os = "linux")]
const IPC_PRIVATE: c_int = 0;
#[cfg(target_os = "linux")]
const IPC_CREAT: c_int = 0o1000;
#[cfg(target_os = "linux")]
const IPC_RMID: c_int = 0;
#[cfg(target_os = "linux")]
const CAPTURE_IDLE_TIMEOUT_MS: u64 = 3_000;

#[cfg(target_os = "linux")]
static LINUX_CAPTURE_SEQ: AtomicU32 = AtomicU32::new(0);
#[cfg(target_os = "linux")]
static LINUX_TARGET_FPS: AtomicU32 = AtomicU32::new(60);
#[cfg(target_os = "linux")]
static LINUX_MAX_HEIGHT: AtomicU32 = AtomicU32::new(0);
#[cfg(target_os = "linux")]
static LINUX_LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);

#[cfg(target_os = "linux")]
struct CapturedRgbaSlot {
    width: u32,
    height: u32,
    seq: u32,
    rgba: std::sync::Arc<Vec<u8>>,
}

#[cfg(target_os = "linux")]
static LINUX_FRAME_NOTIFY: OnceLock<std::sync::RwLock<Option<std::sync::Weak<tokio::sync::Notify>>>> =
    OnceLock::new();

#[cfg(target_os = "linux")]
pub fn register_frame_notify(notify: &std::sync::Arc<tokio::sync::Notify>) {
    let cell = LINUX_FRAME_NOTIFY.get_or_init(|| std::sync::RwLock::new(None));
    if let Ok(guard) = cell.read()
        && guard
            .as_ref()
            .is_some_and(|w| w.ptr_eq(&std::sync::Arc::downgrade(notify)))
    {
        return;
    }
    if let Ok(mut guard) = cell.write() {
        *guard = Some(std::sync::Arc::downgrade(notify));
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn notify_audio_frame_waiters() {
    notify_frame_waiters();
}

#[cfg(target_os = "linux")]
fn notify_frame_waiters() {
    if let Some(cell) = LINUX_FRAME_NOTIFY.get()
        && let Ok(guard) = cell.read()
        && let Some(weak) = guard.as_ref()
        && let Some(notify) = weak.upgrade()
    {
        notify.notify_waiters();
    }
}

#[cfg(target_os = "linux")]
const LINUX_RGBA_POOL_CAP: usize = 4;

#[cfg(target_os = "linux")]
static LINUX_RGBA_POOL: OnceLock<Mutex<Vec<Vec<u8>>>> = OnceLock::new();

#[cfg(target_os = "linux")]
const LINUX_RGBA_DEFERRED_CAP: usize = 3;

#[cfg(target_os = "linux")]
static LINUX_RGBA_DEFERRED_RECYCLE: OnceLock<Mutex<Vec<std::sync::Arc<Vec<u8>>>>> =
    OnceLock::new();

#[cfg(target_os = "linux")]
fn push_pooled_rgba_vec(mut buf: Vec<u8>) {
    if buf.capacity() >= 640 * 360 * 4 && buf.capacity() <= 7680 * 4320 * 4 {
        buf.clear();
        let pool =
            LINUX_RGBA_POOL.get_or_init(|| Mutex::new(Vec::with_capacity(LINUX_RGBA_POOL_CAP)));
        if let Ok(mut guard) = pool.lock()
            && guard.len() < LINUX_RGBA_POOL_CAP
        {
            guard.push(buf);
        }
    }
}

#[cfg(target_os = "linux")]
fn drain_deferred_rgba_recycle() {
    let Some(def) = LINUX_RGBA_DEFERRED_RECYCLE.get() else {
        return;
    };
    let ready: Vec<Vec<u8>> = if let Ok(mut guard) = def.lock() {
        let mut drained = Vec::new();
        let mut idx = 0;
        while idx < guard.len() {
            if std::sync::Arc::strong_count(&guard[idx]) == 1 {
                let arc = guard.swap_remove(idx);
                if let Ok(buf) = std::sync::Arc::try_unwrap(arc) {
                    drained.push(buf);
                }
            } else {
                idx += 1;
            }
        }
        drained
    } else {
        return;
    };
    for buf in ready {
        push_pooled_rgba_vec(buf);
    }
}

/// Pops a pre-allocated resident RGBA scratch buffer from the Linux capture pool, avoiding
/// per-frame `mmap` / soft page-fault churn on 4K desktop capture.
#[cfg(target_os = "linux")]
pub(crate) fn take_pooled_rgba_vec(required_len: usize) -> Vec<u8> {
    drain_deferred_rgba_recycle();
    let pool =
        LINUX_RGBA_POOL.get_or_init(|| Mutex::new(Vec::with_capacity(LINUX_RGBA_POOL_CAP)));
    let mut picked: Option<Vec<u8>> = None;
    if let Ok(mut guard) = pool.lock() {
        if required_len == 0 {
            if let Some(idx) = guard
                .iter()
                .enumerate()
                .max_by_key(|(_, b)| b.capacity())
                .map(|(i, _)| i)
            {
                picked = Some(guard.swap_remove(idx));
            }
        } else if let Some(idx) = guard.iter().position(|b| b.capacity() >= required_len) {
            picked = Some(guard.swap_remove(idx));
        } else if let Some(idx) = guard
            .iter()
            .enumerate()
            .max_by_key(|(_, b)| b.capacity())
            .map(|(i, _)| i)
        {
            picked = Some(guard.swap_remove(idx));
        }
    }
    let mut buf = picked.unwrap_or_default();
    if required_len == 0 {
        buf.clear();
    } else {
        buf.resize(required_len, 0);
    }
    buf
}

#[cfg(target_os = "linux")]
pub fn recycle_rgba_arc(arc: std::sync::Arc<Vec<u8>>) {
    drain_deferred_rgba_recycle();
    if arc.capacity() < 640 * 360 * 4 || arc.capacity() > 7680 * 4320 * 4 {
        return;
    }
    match std::sync::Arc::try_unwrap(arc) {
        Ok(buf) => push_pooled_rgba_vec(buf),
        Err(arc) => {
            let def = LINUX_RGBA_DEFERRED_RECYCLE
                .get_or_init(|| Mutex::new(Vec::with_capacity(LINUX_RGBA_DEFERRED_CAP)));
            if let Ok(mut guard) = def.lock() {
                if guard.len() >= LINUX_RGBA_DEFERRED_CAP {
                    guard.remove(0);
                }
                guard.push(arc);
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn notify_capture_worker() {
    if let Some((lock, cvar)) = LINUX_CAPTURE_CTRL.get() {
        if let Ok(mut g) = lock.try_lock() {
            g.pending_frame_wake = true;
        }
        cvar.notify_all();
    }
}

#[cfg(target_os = "linux")]
struct CaptureControlState {
    active: bool,
    capture_epoch: u64,
    defer_portal_close: bool,
    force_seed_frame: bool,
    pending_frame_wake: bool,
    monitor: Option<DesktopMonitorInfo>,
    latest_slot: Option<CapturedRgbaSlot>,
    worker_started: bool,
}

#[cfg(target_os = "linux")]
static LINUX_CAPTURE_CTRL: OnceLock<(Mutex<CaptureControlState>, Condvar)> = OnceLock::new();

#[cfg(target_os = "linux")]
fn capture_ctrl() -> &'static (Mutex<CaptureControlState>, Condvar) {
    LINUX_CAPTURE_CTRL.get_or_init(|| {
        (
            Mutex::new(CaptureControlState {
                active: false,
                capture_epoch: 0,
                defer_portal_close: false,
                force_seed_frame: true,
                pending_frame_wake: false,
                monitor: None,
                latest_slot: None,
                worker_started: false,
            }),
            Condvar::new(),
        )
    })
}

#[cfg(target_os = "linux")]
static LINUX_CAPTURE_ACTIVE: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
pub fn is_capture_active() -> bool {
    LINUX_CAPTURE_ACTIVE.load(Ordering::Acquire)
}

#[cfg(target_os = "linux")]
struct ShmSegmentGuard {
    x11: &'static X11Lib,
    xshm: &'static XShmLib,
    dpy: *mut c_void,
    ximage: *mut XImage,
    shminfo: Box<XShmSegmentInfo>,
    width: u32,
    height: u32,
    attached: bool,
}

#[cfg(target_os = "linux")]
impl ShmSegmentGuard {
    fn create(
        x11: &'static X11Lib,
        xshm: &'static XShmLib,
        dpy: *mut c_void,
        visual: *mut c_void,
        depth: u32,
        width: u32,
        height: u32,
    ) -> Option<Self> {
        let mut shminfo = Box::new(XShmSegmentInfo {
            shmseg: 0,
            shmid: -1,
            shmaddr: ptr::null_mut(),
            read_only: 0,
        });
        let (ximage, create_err) = x11.with_error_trap(|| unsafe {
            (xshm.create_image)(
                dpy,
                visual,
                depth,
                ZPIXMAP,
                ptr::null_mut(),
                &mut *shminfo,
                width,
                height,
            )
        });
        if ximage.is_null() || create_err {
            if !ximage.is_null() {
                unsafe {
                    (*ximage).data = ptr::null_mut();
                    x11.destroy_ximage(ximage);
                }
            }
            return None;
        }
        let bpl = unsafe { (*ximage).bytes_per_line }.max(0) as usize;
        let img_h = unsafe { (*ximage).height }.max(0) as usize;
        let seg_bytes = bpl.checked_mul(img_h)?.max(4096);

        let shmid = unsafe { (xshm.shmget)(IPC_PRIVATE, seg_bytes, IPC_CREAT | 0o600) };
        if shmid < 0 {
            unsafe {
                (*ximage).data = ptr::null_mut();
                x11.destroy_ximage(ximage);
            }
            return None;
        }
        let shmaddr = unsafe { (xshm.shmat)(shmid, ptr::null(), 0) };
        if shmaddr.is_null() || shmaddr == (-1isize as *mut c_void) {
            unsafe {
                let _ = (xshm.shmctl)(shmid, IPC_RMID, ptr::null_mut());
                (*ximage).data = ptr::null_mut();
                x11.destroy_ximage(ximage);
            }
            return None;
        }

        shminfo.shmid = shmid;
        shminfo.shmaddr = shmaddr.cast();
        shminfo.read_only = 0;
        unsafe {
            (*ximage).data = shmaddr.cast();
        }

        let (attach_ok, attach_err) = x11.with_error_trap(|| unsafe {
            let rc = (xshm.attach)(dpy, &mut *shminfo);
            let _ = (x11.sync)(dpy, 0);
            rc != 0
        });
        // Mark kernel segment for automatic cleanup once Xorg + this process detach/exit.
        unsafe {
            let _ = (xshm.shmctl)(shmid, IPC_RMID, ptr::null_mut());
        }

        if !attach_ok || attach_err {
            unsafe {
                (*ximage).data = ptr::null_mut();
                x11.destroy_ximage(ximage);
                let _ = (xshm.shmdt)(shmaddr);
            }
            return None;
        }

        Some(Self {
            x11,
            xshm,
            dpy,
            ximage,
            shminfo,
            width,
            height,
            attached: true,
        })
    }
}

#[cfg(target_os = "linux")]
impl Drop for ShmSegmentGuard {
    fn drop(&mut self) {
        unsafe {
            if self.attached && !self.dpy.is_null() {
                let _ = self.x11.with_error_trap(|| {
                    let _ = (self.xshm.detach)(self.dpy, &mut *self.shminfo);
                    let _ = (self.x11.sync)(self.dpy, 0);
                });
                self.attached = false;
            }
            if !self.ximage.is_null() {
                (*self.ximage).data = ptr::null_mut();
                self.x11.destroy_ximage(self.ximage);
                self.ximage = ptr::null_mut();
            }
            if !self.shminfo.shmaddr.is_null() {
                let _ = (self.xshm.shmdt)(self.shminfo.shmaddr.cast());
                self.shminfo.shmaddr = ptr::null_mut();
            }
        }
    }
}

#[cfg(target_os = "linux")]
enum X11CaptureOutcome {
    Changed(u32, u32),
    Unchanged,
    Failed,
}

#[cfg(target_os = "linux")]
struct X11CaptureSession {
    x11: &'static X11Lib,
    dpy: *mut c_void,
    root: c_ulong,
    visual: *mut c_void,
    depth: u32,
    shm_supported: bool,
    shm_guard: Option<ShmSegmentGuard>,
    xfixes_ready: bool,
    last_raw_hash: Option<u64>,
}

#[cfg(target_os = "linux")]
impl X11CaptureSession {
    fn open() -> Option<Self> {
        let x11 = X11Lib::get()?;
        let dpy = open_x11_display(x11)?;
        let (meta, had_err) = x11.with_error_trap(|| unsafe {
            let scr = (x11.default_screen)(dpy);
            let root = (x11.root_window)(dpy, scr);
            let vis = (x11.default_visual)(dpy, scr);
            let depth = (x11.default_depth)(dpy, scr).max(24) as u32;
            (root, vis, depth)
        });
        if had_err || meta.0 == 0 || meta.1.is_null() {
            unsafe {
                let _ = (x11.close_display)(dpy);
            }
            return None;
        }
        let shm_supported = if let Some(xshm) = XShmLib::get() {
            let (ok, err) = x11.with_error_trap(|| unsafe { (xshm.query_extension)(dpy) != 0 });
            ok && !err
        } else {
            false
        };
        let xfixes_ready = if let Some(xf) = XFixesLib::get() {
            let (ok, err) = x11.with_error_trap(|| unsafe {
                let mut ev_b: c_int = 0;
                let mut err_b: c_int = 0;
                let mut maj: c_int = 0;
                let mut min: c_int = 0;
                (xf.query_extension)(dpy, &mut ev_b, &mut err_b) != 0
                    && (xf.query_version)(dpy, &mut maj, &mut min) != 0
                    && maj >= 2
            });
            ok && !err
        } else {
            false
        };
        Some(Self {
            x11,
            dpy,
            root: meta.0,
            visual: meta.1,
            depth: meta.2,
            shm_supported,
            shm_guard: None,
            xfixes_ready,
            last_raw_hash: None,
        })
    }

    fn root_dimensions(&self) -> Option<(u32, u32)> {
        let mut root_ret: c_ulong = 0;
        let mut x_ret: c_int = 0;
        let mut y_ret: c_int = 0;
        let mut w_ret: c_uint = 0;
        let mut h_ret: c_uint = 0;
        let mut bw_ret: c_uint = 0;
        let mut depth_ret: c_uint = 0;
        let (rc, had_err) = self.x11.with_error_trap(|| unsafe {
            (self.x11.get_geometry)(
                self.dpy,
                self.root,
                &mut root_ret,
                &mut x_ret,
                &mut y_ret,
                &mut w_ret,
                &mut h_ret,
                &mut bw_ret,
                &mut depth_ret,
            )
        });
        if rc == 0 || had_err || w_ret < 64 || h_ret < 64 {
            None
        } else {
            Some((w_ret, h_ret))
        }
    }

    fn composite_cursor_if_requested(
        &self,
        cap_x: i32,
        cap_y: i32,
        cap_w: u32,
        cap_h: u32,
        rgba: &mut [u8],
    ) {
        if !self.xfixes_ready || !super::is_cursor_capture_enabled() {
            return;
        }
        let Some(xf) = XFixesLib::get() else {
            return;
        };
        let (cur_ptr, had_err) =
            self.x11
                .with_error_trap(|| unsafe { (xf.get_cursor_image)(self.dpy) });
        if cur_ptr.is_null() || had_err {
            if !cur_ptr.is_null() {
                unsafe {
                    let _ = (self.x11.free)(cur_ptr.cast());
                }
            }
            return;
        }
        unsafe {
            let cur = &*cur_ptr;
            let cw = usize::from(cur.width);
            let ch = usize::from(cur.height);
            if cw > 0 && ch > 0 && cw <= 256 && ch <= 256 && !cur.pixels.is_null() {
                let base_x = i32::from(cur.x) - i32::from(cur.xhot) - cap_x;
                let base_y = i32::from(cur.y) - i32::from(cur.yhot) - cap_y;
                let pixels = std::slice::from_raw_parts(cur.pixels, cw * ch);
                for cy in 0..ch {
                    let dy = base_y + (cy as i32);
                    if dy < 0 || dy >= (cap_h as i32) {
                        continue;
                    }
                    for cx in 0..cw {
                        let dx = base_x + (cx as i32);
                        if dx < 0 || dx >= (cap_w as i32) {
                            continue;
                        }
                        let argb = pixels[cy * cw + cx] as u32;
                        let a = (argb >> 24) & 0xFF;
                        if a == 0 {
                            continue;
                        }
                        let r = (argb >> 16) & 0xFF;
                        let g = (argb >> 8) & 0xFF;
                        let b = argb & 0xFF;
                        let off = ((dy as usize) * (cap_w as usize) + (dx as usize)) * 4;
                        if off + 4 <= rgba.len() {
                            let inv = 255 - a;
                            // XFixes pixels are premultiplied ARGB
                            rgba[off] = (r + (u32::from(rgba[off]) * inv + 127) / 255).min(255) as u8;
                            rgba[off + 1] =
                                (g + (u32::from(rgba[off + 1]) * inv + 127) / 255).min(255) as u8;
                            rgba[off + 2] =
                                (b + (u32::from(rgba[off + 2]) * inv + 127) / 255).min(255) as u8;
                            rgba[off + 3] = 255;
                        }
                    }
                }
            }
            let _ = (self.x11.free)(cur_ptr.cast());
        }
    }

    fn probe_x11_cursor_sig(&self, cap_x: i32, cap_y: i32, cap_w: u32, cap_h: u32) -> Option<u64> {
        if !super::is_cursor_capture_enabled() {
            return Some(0);
        }
        if !self.xfixes_ready {
            return Some(0);
        }
        let xf = XFixesLib::get()?;
        let (cur_ptr, had_err) = self
            .x11
            .with_error_trap(|| unsafe { (xf.get_cursor_image)(self.dpy) });
        if cur_ptr.is_null() || had_err {
            if !cur_ptr.is_null() {
                unsafe {
                    let _ = (self.x11.free)(cur_ptr.cast());
                }
            }
            return None;
        }
        let sig = unsafe {
            let cur = &*cur_ptr;
            let cw = i32::from(cur.width);
            let ch = i32::from(cur.height);
            let base_x = i32::from(cur.x) - i32::from(cur.xhot) - cap_x;
            let base_y = i32::from(cur.y) - i32::from(cur.yhot) - cap_y;
            let overlaps = cw > 0
                && ch > 0
                && base_x < (cap_w as i32)
                && base_y < (cap_h as i32)
                && base_x.saturating_add(cw) > 0
                && base_y.saturating_add(ch) > 0;
            let s = if overlaps {
                #[allow(clippy::unnecessary_cast)]
                let cursor_serial = cur.cursor_serial as u64;
                let mut h: u64 = 0xD6E8_FEB8_6659_FD93;
                for v in [
                    cursor_serial,
                    u64::from(cur.x as u16),
                    u64::from(cur.y as u16),
                    u64::from(cur.width),
                    u64::from(cur.height),
                    u64::from(cur.xhot),
                    u64::from(cur.yhot),
                ] {
                    h = (h ^ v).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                    h = h.rotate_left(23);
                }
                h
            } else {
                0
            };
            let _ = (self.x11.free)(cur_ptr.cast());
            s
        };
        Some(sig)
    }

    fn capture_monitor_into(
        &mut self,
        mon: &DesktopMonitorInfo,
        rgba_buf: &mut Vec<u8>,
        allow_unchanged_skip: bool,
    ) -> X11CaptureOutcome {
        if !allow_unchanged_skip {
            self.last_raw_hash = None;
        }
        let Some((root_w, root_h)) = self.root_dimensions() else {
            return X11CaptureOutcome::Failed;
        };
        let cap_x = mon.origin_x.clamp(0, (root_w.saturating_sub(1)) as i32);
        let cap_y = mon.origin_y.clamp(0, (root_h.saturating_sub(1)) as i32);
        let avail_w = root_w.saturating_sub(cap_x as u32);
        let avail_h = root_h.saturating_sub(cap_y as u32);
        let cap_w = mon.width.min(avail_w);
        let cap_h = mon.height.min(avail_h);
        if cap_w < 64 || cap_h < 64 {
            return X11CaptureOutcome::Failed;
        }

        enum X11Step {
            Changed(Option<u64>),
            Unchanged,
            Failed,
        }

        // Tier 1a: MIT-SHM zero-socket-copy shared-memory capture (`XShmGetImage`)
        if self.shm_supported
            && let Some(xshm) = XShmLib::get()
        {
            let needs_recreate = self
                .shm_guard
                .as_ref()
                .is_none_or(|g| g.width != cap_w || g.height != cap_h);
            if needs_recreate {
                self.last_raw_hash = None;
                self.shm_guard = None;
                self.shm_guard = ShmSegmentGuard::create(
                    self.x11,
                    xshm,
                    self.dpy,
                    self.visual,
                    self.depth,
                    cap_w,
                    cap_h,
                );
                if self.shm_guard.is_none() {
                    self.shm_supported = false;
                }
            }
            if let Some(ref guard) = self.shm_guard {
                let ximg_ptr = guard.ximage;
                let (ok, had_err) = self.x11.with_error_trap(|| unsafe {
                    (xshm.get_image)(self.dpy, self.root, ximg_ptr, cap_x, cap_y, ALL_PLANES) != 0
                });
                if ok && !had_err {
                    let cursor_sig = self.probe_x11_cursor_sig(cap_x, cap_y, cap_w, cap_h);
                    let step = unsafe {
                        let img = &*ximg_ptr;
                        let bpl = img.bytes_per_line.max(0) as usize;
                        let total = bpl.saturating_mul(cap_h as usize);
                        if !img.data.is_null() && total > 0 {
                            let raw = std::slice::from_raw_parts(img.data.cast::<u8>(), total);
                            let fmt = X11RasterFormat {
                                width: cap_w as usize,
                                height: cap_h as usize,
                                stride: bpl,
                                bits_per_pixel: img.bits_per_pixel.max(0) as u32,
                                red_mask: img.red_mask as u32,
                                green_mask: img.green_mask as u32,
                                blue_mask: img.blue_mask as u32,
                            };
                            let combined = cursor_sig.map(|csig| {
                                hash_x11_raw_raster_dirty(raw, fmt) ^ csig.rotate_left(17)
                            });
                            if allow_unchanged_skip
                                && let Some(c) = combined
                                && self.last_raw_hash == Some(c)
                            {
                                X11Step::Unchanged
                            } else if swizzle_bgra_to_rgba_into(raw, fmt, rgba_buf) {
                                X11Step::Changed(combined)
                            } else {
                                X11Step::Failed
                            }
                        } else {
                            X11Step::Failed
                        }
                    };
                    match step {
                        X11Step::Unchanged => return X11CaptureOutcome::Unchanged,
                        X11Step::Changed(combined) => {
                            self.composite_cursor_if_requested(cap_x, cap_y, cap_w, cap_h, rgba_buf);
                            self.last_raw_hash = combined;
                            return X11CaptureOutcome::Changed(cap_w, cap_h);
                        }
                        X11Step::Failed => {}
                    }
                } else {
                    self.last_raw_hash = None;
                    self.shm_guard = None;
                    self.shm_supported = false;
                }
            }
        }

        // Tier 1b: Automatic fallback to standard `XGetImage` (e.g. restricted container `/dev/shm`)
        let (img_ptr, had_err) = self.x11.with_error_trap(|| unsafe {
            (self.x11.get_image)(
                self.dpy,
                self.root,
                cap_x,
                cap_y,
                cap_w,
                cap_h,
                ALL_PLANES,
                ZPIXMAP,
            )
        });
        if img_ptr.is_null() || had_err {
            if !img_ptr.is_null() {
                unsafe {
                    self.x11.destroy_ximage(img_ptr);
                }
            }
            return X11CaptureOutcome::Failed;
        }
        let cursor_sig = self.probe_x11_cursor_sig(cap_x, cap_y, cap_w, cap_h);
        let step = unsafe {
            let img = &*img_ptr;
            let bpl = img.bytes_per_line.max(0) as usize;
            let total = bpl.saturating_mul(cap_h as usize);
            let res = if !img.data.is_null() && total > 0 {
                let raw = std::slice::from_raw_parts(img.data.cast::<u8>(), total);
                let fmt = X11RasterFormat {
                    width: cap_w as usize,
                    height: cap_h as usize,
                    stride: bpl,
                    bits_per_pixel: img.bits_per_pixel.max(0) as u32,
                    red_mask: img.red_mask as u32,
                    green_mask: img.green_mask as u32,
                    blue_mask: img.blue_mask as u32,
                };
                let combined = cursor_sig.map(|csig| {
                    hash_x11_raw_raster_dirty(raw, fmt) ^ csig.rotate_left(17)
                });
                if allow_unchanged_skip
                    && let Some(c) = combined
                    && self.last_raw_hash == Some(c)
                {
                    X11Step::Unchanged
                } else if swizzle_bgra_to_rgba_into(raw, fmt, rgba_buf) {
                    X11Step::Changed(combined)
                } else {
                    X11Step::Failed
                }
            } else {
                X11Step::Failed
            };
            self.x11.destroy_ximage(img_ptr);
            res
        };
        match step {
            X11Step::Unchanged => X11CaptureOutcome::Unchanged,
            X11Step::Changed(combined) => {
                self.composite_cursor_if_requested(cap_x, cap_y, cap_w, cap_h, rgba_buf);
                self.last_raw_hash = combined;
                X11CaptureOutcome::Changed(cap_w, cap_h)
            }
            X11Step::Failed => X11CaptureOutcome::Failed,
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for X11CaptureSession {
    fn drop(&mut self) {
        // Drop MIT-SHM segment before closing Display*
        self.shm_guard = None;
        if !self.dpy.is_null() {
            unsafe {
                let _ = (self.x11.close_display)(self.dpy);
            }
            self.dpy = ptr::null_mut();
        }
    }
}


#[cfg(target_os = "linux")]
fn capture_wayland_grim_ppm(mon: &DesktopMonitorInfo) -> Option<(u32, u32, Vec<u8>)> {
    if !has_wayland_env() || !command_exists("grim") {
        return None;
    }
    const MAX_PPM: usize = 64 * 1024 * 1024;
    let timeout = Duration::from_millis(650);
    let want_cursor = super::is_cursor_capture_enabled();
    if let Some(conn) = extract_connector_from_monitor_name(&mon.name) {
        let args: &[&str] = if want_cursor {
            &["-c", "-o", conn, "-t", "ppm", "-"]
        } else {
            &["-o", conn, "-t", "ppm", "-"]
        };
        if let Some(ppm) = run_command_stdout_bounded("grim", args, timeout, MAX_PPM)
            && let Ok(frame) = parse_ppm_p6_to_rgba(&ppm)
        {
            return Some(frame);
        }
    }
    let geom = format!("{},{} {}x{}", mon.origin_x, mon.origin_y, mon.width, mon.height);
    let geom_args: &[&str] = if want_cursor {
        &["-c", "-g", &geom, "-t", "ppm", "-"]
    } else {
        &["-g", &geom, "-t", "ppm", "-"]
    };
    if let Some(ppm) = run_command_stdout_bounded("grim", geom_args, timeout, MAX_PPM)
        && let Ok(frame) = parse_ppm_p6_to_rgba(&ppm)
    {
        return Some(frame);
    }
    let full_args: &[&str] = if want_cursor {
        &["-c", "-t", "ppm", "-"]
    } else {
        &["-t", "ppm", "-"]
    };
    let ppm = run_command_stdout_bounded("grim", full_args, timeout, MAX_PPM)?;
    parse_ppm_p6_to_rgba(&ppm).ok()
}

#[cfg(target_os = "linux")]
fn capture_wayland_grim_full_desktop() -> Option<(u32, u32, Vec<u8>)> {
    if !has_wayland_env() || !command_exists("grim") {
        return None;
    }
    const MAX_PPM: usize = 96 * 1024 * 1024;
    let timeout = Duration::from_millis(750);
    let want_cursor = super::is_cursor_capture_enabled();
    let full_args: &[&str] = if want_cursor {
        &["-c", "-t", "ppm", "-"]
    } else {
        &["-t", "ppm", "-"]
    };
    let ppm = run_command_stdout_bounded("grim", full_args, timeout, MAX_PPM)?;
    parse_ppm_p6_to_rgba(&ppm).ok()
}

#[cfg(any(target_os = "linux", test))]
#[inline]
fn should_run_idle_teardown(active: bool, current_epoch: u64, stop_epoch: u64) -> bool {
    !active && current_epoch == stop_epoch
}

#[cfg(target_os = "linux")]
#[inline]
fn is_idle_teardown_still_valid(stop_epoch: u64) -> bool {
    capture_ctrl()
        .0
        .lock()
        .ok()
        .is_some_and(|g| should_run_idle_teardown(g.active, g.capture_epoch, stop_epoch))
}

#[cfg(any(target_os = "linux", test))]
const CAPTURE_NO_FRAME_BACKOFF_MS: u64 = 50;

#[cfg(any(target_os = "linux", test))]
#[inline]
fn compute_capture_wait_duration(
    budget: Duration,
    elapsed: Duration,
    no_frame_produced: bool,
) -> Option<Duration> {
    let rem = budget.checked_sub(elapsed);
    if no_frame_produced {
        let backoff = Duration::from_millis(CAPTURE_NO_FRAME_BACKOFF_MS);
        Some(rem.map_or(backoff, |r| r.max(backoff)))
    } else {
        rem.filter(|r| !r.is_zero())
    }
}

#[cfg(any(target_os = "linux", test))]
#[inline]
fn should_force_pipewire_refresh(
    force_seed: bool,
    has_emitted_seed: bool,
    slot_empty: bool,
) -> bool {
    force_seed || !has_emitted_seed || slot_empty
}

#[cfg(any(target_os = "linux", test))]
#[inline]
fn should_emit_captured_frame(
    has_emitted_seed: bool,
    force_seed: bool,
    slot_empty: bool,
    cur_hash: u64,
    last_dirty_hash: u64,
) -> bool {
    !has_emitted_seed || force_seed || slot_empty || cur_hash != last_dirty_hash
}

#[cfg(any(target_os = "linux", test))]
#[inline]
fn should_use_direct_root_drm_fallback(
    captured_already: bool,
    portal_unchanged: bool,
    has_portal_frame: bool,
    prelogin_mode: bool,
    is_root_euid: bool,
) -> bool {
    !captured_already && !portal_unchanged && !has_portal_frame && !prelogin_mode && is_root_euid
}

#[cfg(any(target_os = "linux", test))]
fn compute_still_capture_backoff_fps(req_fps: u32, still_elapsed_ms: u64) -> u32 {
    let base = req_fps.max(1);
    if still_elapsed_ms < 300 {
        base
    } else if still_elapsed_ms < 1_000 {
        base.min(30)
    } else if still_elapsed_ms < 2_000 {
        base.min(15)
    } else if still_elapsed_ms < 4_000 {
        base.min(8)
    } else {
        base.min(4)
    }
}

#[cfg(target_os = "linux")]
static ACTIVE_CAPTURE_USING_DRM: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
fn linux_capture_worker_loop() {
    let (lock, cvar) = capture_ctrl();
    let mut x11_sess: Option<X11CaptureSession> = None;
    let mut x11_multi_sessions: Vec<Option<X11CaptureSession>> = Vec::new();
    let mut multi_bufs: Vec<Vec<u8>> = Vec::new();
    let mut scratch_rgba: Vec<u8> = Vec::new();
    let mut last_dirty_hash: u64 = 0;
    let mut has_emitted_seed = false;
    let mut still_since: Option<Instant> = None;
    let mut active_mon_key: (String, u32, u32, i32, i32) = (String::new(), 0, 0, 0, 0);
    let mut last_lock_probe_at: Option<Instant> = None;
    let mut last_prelogin_drm_warn_at: Option<Instant> = None;
    let mut last_lock_drm_fallback_warn_at: Option<Instant> = None;
    let mut cached_session_locked = false;
    ensure_linux_lockscreen_watcher();

    loop {
        let (mon, force_seed, tick_epoch) = {
            let mut g = lock.lock().unwrap_or_else(|p| p.into_inner());
            loop {
                let idle_expired = monotonic_ms().saturating_sub(LINUX_LAST_POLL_MS.load(Ordering::Acquire))
                    > CAPTURE_IDLE_TIMEOUT_MS;
                if !g.active || g.monitor.is_none() || idle_expired {
                    let should_close_portal = super::is_linux_close_portal_on_idle()
                        && (idle_expired || !g.defer_portal_close);
                    g.active = false;
                    LINUX_CAPTURE_ACTIVE.store(false, Ordering::Release);
                    let stop_epoch = g.capture_epoch;
                    drop(g);
                    // Tear down X11 MIT-SHM segment & connection immediately on idle/stop (0% CPU).
                    // Close the Wayland Portal Session when idle (only when a rotated restore_token
                    // makes reopen safe) so GNOME/KDE's screencast indicator disappears, or keep it
                    // open with paused PipeWire streams during the disconnect grace window / fallback.
                    // Re-check capture_epoch atomically inside PORTAL_OPEN_LOCK / PORTAL_MANAGER
                    // so a rapid Session-2 resume is never paused or closed (lock order:
                    // PORTAL_OPEN_LOCK -> PORTAL_MANAGER -> capture_ctrl()).
                    if is_idle_teardown_still_valid(stop_epoch) {
                        if should_close_portal {
                            crate::linux::pipewire_capture::shutdown_portal_session_on_idle_if(
                                || is_idle_teardown_still_valid(stop_epoch),
                            );
                        } else {
                            crate::linux::pipewire_capture::pause_portal_streams_idle_if(|| {
                                is_idle_teardown_still_valid(stop_epoch)
                            });
                        }
                        if is_idle_teardown_still_valid(stop_epoch)
                            && crate::linux_service::is_linux_prelogin_service_mode()
                        {
                            crate::linux::drm_capture::release_drm_card_pool();
                        }
                        if is_idle_teardown_still_valid(stop_epoch) {
                            ACTIVE_CAPTURE_USING_DRM.store(false, Ordering::Release);
                        }
                    }
                    x11_sess = None;
                    x11_multi_sessions.clear();
                    x11_multi_sessions.shrink_to_fit();
                    multi_bufs.clear();
                    multi_bufs.shrink_to_fit();
                    scratch_rgba.clear();
                    scratch_rgba.shrink_to_fit();
                    has_emitted_seed = false;
                    last_dirty_hash = 0;
                    still_since = None;
                    let mut parked = lock.lock().unwrap_or_else(|p| p.into_inner());
                    while !parked.active || parked.monitor.is_none() {
                        parked = cvar.wait(parked).unwrap_or_else(|p| p.into_inner());
                    }
                    g = parked;
                    continue;
                }
                let Some(m) = g.monitor.clone() else {
                    continue;
                };
                let fs = g.force_seed_frame;
                let ep = g.capture_epoch;
                g.force_seed_frame = false;
                break (m, fs, ep);
            }
        };

        let mon_key = (mon.id.clone(), mon.width, mon.height, mon.origin_x, mon.origin_y);
        let mon_switched = mon_key != active_mon_key;
        if mon_switched {
            active_mon_key = mon_key;
            has_emitted_seed = false;
            last_dirty_hash = 0;
            still_since = None;
            if mon.id != super::ALL_MONITORS_TARGET_ID && !x11_multi_sessions.is_empty() {
                x11_multi_sessions.clear();
                multi_bufs.clear();
            }
        }

        let tick_start = Instant::now();
        let slot_empty = LINUX_CAPTURE_SEQ.load(Ordering::Acquire) == 0;
        let allow_x11_unchanged_skip = has_emitted_seed && !force_seed && !slot_empty;
        let mut frame_published = false;
        let mut captured_dims: Option<(u32, u32)> = None;
        let mut tried_helper_drm = false;
        let mut portal_arc_frame: Option<(u32, u32, std::sync::Arc<Vec<u8>>)> = None;
        let mut portal_unchanged = false;
        let mut x11_unchanged = false;
        let mut already_scaled = false;
        let mut using_wayland_grim = false;
        let wayland_sess = is_wayland_session();
        let max_short = LINUX_MAX_HEIGHT.load(Ordering::Relaxed);
        let prelogin_mode = crate::linux_service::is_linux_prelogin_service_mode();
        let prefer_drm = super::is_linux_prefer_drm_capture();
        let include_cursor = super::is_cursor_capture_enabled();
        let session_locked = if !prelogin_mode && wayland_sess {
            let next_locked = if LINUX_LOCK_WATCHER_HEALTHY.load(Ordering::Acquire) {
                LINUX_SESSION_LOCKED_CACHE.load(Ordering::Acquire)
            } else if last_lock_probe_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(10)) {
                last_lock_probe_at = Some(Instant::now());
                query_session_lock_state().1
            } else {
                cached_session_locked
            };
            if next_locked != cached_session_locked {
                cached_session_locked = next_locked;
                invalidate_monitor_cache();
            }
            next_locked
        } else {
            false
        };

        if prelogin_mode {
            x11_sess = None;
            x11_multi_sessions.clear();
            if let Some(d) = crate::linux::drm_capture::capture_drm_monitor_into(
                &mon,
                max_short,
                include_cursor,
                &mut scratch_rgba,
            ) {
                captured_dims = Some(d);
                already_scaled = true;
                ACTIVE_CAPTURE_USING_DRM.store(true, Ordering::Release);
            } else if last_prelogin_drm_warn_at
                .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
            {
                last_prelogin_drm_warn_at = Some(Instant::now());
                let drm_status = crate::linux::drm_capture::probe_drm_kms_status();
                let egl_in_cooldown = crate::linux::egl_detile::is_egl_detile_in_cooldown();
                let last_err =
                    crate::linux::drm_capture::last_drm_capture_error().unwrap_or_default();
                tracing::warn!(
                    monitor_id = %mon.id,
                    cards_found = drm_status.cards_found,
                    active_crtcs = drm_status.active_crtcs,
                    cap_sys_admin_ok = drm_status.cap_sys_admin_ok,
                    egl_detile_available = drm_status.egl_detile_available,
                    egl_detile_cooldown = egl_in_cooldown,
                    nvidia_detected = drm_status.nvidia_detected,
                    nvidia_modeset_ok = drm_status.nvidia_modeset_ok,
                    last_err = %last_err,
                    "[video.prelogin_drm] capture_drm_monitor_into returned None"
                );
                if drm_status.cards_found > 0
                    && (drm_status.active_crtcs == 0 || last_err.contains("no_primary_plane_fb"))
                {
                    if drm_status.active_crtcs == 0 {
                        crate::linux::drm_capture::log_drm_zero_crtc_diagnostics();
                    }
                    maybe_wake_linux_dpms_display(if last_err.contains("no_primary_plane_fb") {
                        "prelogin_drm_no_primary_fb"
                    } else {
                        "prelogin_drm_zero_crtc"
                    });
                }
            }
        } else if (prefer_drm || session_locked)
            && crate::linux::helper_ipc::is_helper_connected_or_available()
        {
            x11_sess = None;
            x11_multi_sessions.clear();
            tried_helper_drm = true;
            if let Some(d) = crate::linux::helper_ipc::helper_capture_drm_into(
                &mon,
                max_short,
                include_cursor,
                &mut scratch_rgba,
            ) {
                captured_dims = Some(d);
                already_scaled = true;
                if !ACTIVE_CAPTURE_USING_DRM.swap(true, Ordering::AcqRel) {
                    invalidate_monitor_cache();
                }
            } else if (prefer_drm || (session_locked && wayland_sess))
                && last_lock_drm_fallback_warn_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_secs(5))
            {
                last_lock_drm_fallback_warn_at = Some(Instant::now());
                let last_err =
                    crate::linux::helper_ipc::last_helper_capture_error().unwrap_or_default();
                let msg = format!(
                    "helper_capture_drm_into returned None monitor_id={} session_locked={} prefer_drm={} wayland_sess={} err={}; falling back",
                    mon.id, session_locked, prefer_drm, wayland_sess, last_err
                );
                tracing::warn!(
                    monitor_id = %mon.id,
                    session_locked,
                    prefer_drm,
                    wayland_sess,
                    last_err = %last_err,
                    "[video.linux] {msg}"
                );
                kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "video.capture", &msg);
                if last_err.is_empty()
                    || last_err.contains("no_active_crtcs")
                    || last_err.contains("no_primary_plane_fb")
                {
                    maybe_wake_linux_dpms_display("helper_drm_none");
                }
            }
        }

        let skip_silent_portal_while_locked = session_locked
            && tried_helper_drm
            && !crate::linux::pipewire_capture::is_portal_session_active();
        if !prelogin_mode
            && captured_dims.is_none()
            && wayland_sess
            && !skip_silent_portal_while_locked
        {
            x11_sess = None;
            x11_multi_sessions.clear();
            match crate::linux::pipewire_capture::capture_portal_monitor_arc(
                &mon,
                max_short,
                include_cursor,
                should_force_pipewire_refresh(force_seed, has_emitted_seed, slot_empty),
            ) {
                Some(crate::linux::pipewire_capture::PortalCaptureOutcome::NewFrame {
                    width,
                    height,
                    rgba,
                }) => {
                    portal_arc_frame = Some((width, height, rgba));
                    if ACTIVE_CAPTURE_USING_DRM.swap(false, Ordering::AcqRel) {
                        invalidate_monitor_cache();
                    }
                }
                Some(crate::linux::pipewire_capture::PortalCaptureOutcome::Unchanged) => {
                    portal_unchanged = true;
                    if ACTIVE_CAPTURE_USING_DRM.swap(false, Ordering::AcqRel) {
                        invalidate_monitor_cache();
                    }
                }
                None => {
                    if !tried_helper_drm
                        && crate::linux::helper_ipc::is_helper_connected_or_available()
                        && let Some(d) = crate::linux::helper_ipc::helper_capture_drm_into(
                            &mon,
                            max_short,
                            include_cursor,
                            &mut scratch_rgba,
                        )
                    {
                        captured_dims = Some(d);
                        already_scaled = true;
                        if !ACTIVE_CAPTURE_USING_DRM.swap(true, Ordering::AcqRel) {
                            invalidate_monitor_cache();
                        }
                    }
                }
            }
        }

        if captured_dims.is_none() && !prelogin_mode && mon.id == super::ALL_MONITORS_TARGET_ID {
            let mons: Vec<DesktopMonitorInfo> = list_monitors()
                .into_iter()
                .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID)
                .take(4)
                .collect();
            if let Some(vbounds) = super::compute_virtual_desktop_bounds(&mons) {
                let (canvas_w, canvas_h) = super::compute_all_monitors_canvas_dims(
                    vbounds.width,
                    vbounds.height,
                    max_short,
                );
                if wayland_sess {
                    x11_sess = None;
                    x11_multi_sessions.clear();
                    if let Some((gw, gh, grgba)) = capture_wayland_grim_full_desktop() {
                        let full_src = [super::MonitorRgbaSource {
                            monitor: &vbounds,
                            src_w: gw,
                            src_h: gh,
                            rgba: &grgba,
                        }];
                        if super::composite_monitors_into_rgba_canvas(
                            &vbounds,
                            canvas_w,
                            canvas_h,
                            &full_src,
                            &mut scratch_rgba,
                        ) {
                            captured_dims = Some((canvas_w, canvas_h));
                            already_scaled = true;
                            using_wayland_grim = true;
                        }
                    }
                    if captured_dims.is_none() {
                        let mut per_frames: Vec<(usize, u32, u32, Vec<u8>)> =
                            Vec::with_capacity(mons.len());
                        for (idx, m) in mons.iter().enumerate() {
                            if let Some((gw, gh, grgba)) = capture_wayland_grim_ppm(m) {
                                per_frames.push((idx, gw, gh, grgba));
                            }
                        }
                        if !per_frames.is_empty() {
                            let mut sources = Vec::with_capacity(per_frames.len());
                            for (idx, gw, gh, grgba) in &per_frames {
                                sources.push(super::MonitorRgbaSource {
                                    monitor: &mons[*idx],
                                    src_w: *gw,
                                    src_h: *gh,
                                    rgba: grgba,
                                });
                            }
                            if super::composite_monitors_into_rgba_canvas(
                                &vbounds,
                                canvas_w,
                                canvas_h,
                                &sources,
                                &mut scratch_rgba,
                            ) {
                                captured_dims = Some((canvas_w, canvas_h));
                                already_scaled = true;
                                using_wayland_grim = true;
                            }
                        }
                    }
                } else {
                    if has_x11_env() {
                        x11_sess = None;
                        x11_multi_sessions.resize_with(mons.len(), || None);
                        multi_bufs.resize_with(mons.len(), Vec::new);
                        let mut dims_per_idx: Vec<Option<(u32, u32)>> =
                            Vec::with_capacity(mons.len());
                        for (idx, m) in mons.iter().enumerate() {
                            if x11_multi_sessions[idx].is_none() {
                                x11_multi_sessions[idx] = X11CaptureSession::open();
                            }
                            let got = if let Some(ref mut sess) = x11_multi_sessions[idx] {
                                match sess.capture_monitor_into(m, &mut multi_bufs[idx], false) {
                                    X11CaptureOutcome::Changed(w, h) => Some((w, h)),
                                    X11CaptureOutcome::Unchanged => None,
                                    X11CaptureOutcome::Failed => {
                                        x11_multi_sessions[idx] = None;
                                        None
                                    }
                                }
                            } else {
                                None
                            };
                            dims_per_idx.push(got);
                        }
                        let mut sources = Vec::with_capacity(mons.len());
                        for (idx, m) in mons.iter().enumerate() {
                            if let Some((sw, sh)) = dims_per_idx[idx] {
                                sources.push(super::MonitorRgbaSource {
                                    monitor: m,
                                    src_w: sw,
                                    src_h: sh,
                                    rgba: &multi_bufs[idx],
                                });
                            }
                        }
                        if !sources.is_empty()
                            && super::composite_monitors_into_rgba_canvas(
                                &vbounds,
                                canvas_w,
                                canvas_h,
                                &sources,
                                &mut scratch_rgba,
                            )
                        {
                            captured_dims = Some((canvas_w, canvas_h));
                            already_scaled = true;
                        }
                    }
                    if captured_dims.is_none()
                        && let Some((gw, gh, grgba)) = capture_wayland_grim_full_desktop()
                    {
                        let full_src = [super::MonitorRgbaSource {
                            monitor: &vbounds,
                            src_w: gw,
                            src_h: gh,
                            rgba: &grgba,
                        }];
                        if super::composite_monitors_into_rgba_canvas(
                            &vbounds,
                            canvas_w,
                            canvas_h,
                            &full_src,
                            &mut scratch_rgba,
                        ) {
                            captured_dims = Some((canvas_w, canvas_h));
                            already_scaled = true;
                            using_wayland_grim = true;
                        }
                    }
                }
            } else if let Some(single) = mons.first() {
                if wayland_sess {
                    x11_sess = None;
                    if let Some((gw, gh, grgba)) = capture_wayland_grim_ppm(single) {
                        scratch_rgba = grgba;
                        captured_dims = Some((gw, gh));
                        using_wayland_grim = true;
                    }
                } else if has_x11_env() {
                    if x11_sess.is_none() {
                        x11_sess = X11CaptureSession::open();
                    }
                    if let Some(ref mut sess) = x11_sess {
                        match sess.capture_monitor_into(
                            single,
                            &mut scratch_rgba,
                            allow_x11_unchanged_skip,
                        ) {
                            X11CaptureOutcome::Changed(w, h) => captured_dims = Some((w, h)),
                            X11CaptureOutcome::Unchanged => x11_unchanged = true,
                            X11CaptureOutcome::Failed => x11_sess = None,
                        }
                    }
                }
            }
        // CRITICAL: Under Wayland compositors with XWayland enabled (Hyprland, Sway, KDE, GNOME),
        // `DISPLAY` is set (`has_x11_env() == true`), and `XShmGetImage` on the XWayland root window
        // succeeds with zero X11 errors — returning a 100% solid black framebuffer (`RGB = 0,0,0`)!
        // Therefore, Wayland sessions MUST capture via native Wayland (`Portal+PipeWire` / `DRM` / `grim`)
        // and never touch `X11CaptureSession`.
        } else if captured_dims.is_none()
            && !portal_unchanged
            && portal_arc_frame.is_none()
            && !prelogin_mode
            && wayland_sess
        {
            x11_sess = None;
            if let Some((gw, gh, grgba)) = capture_wayland_grim_ppm(&mon) {
                scratch_rgba = grgba;
                captured_dims = Some((gw, gh));
                using_wayland_grim = true;
                ACTIVE_CAPTURE_USING_DRM.store(false, Ordering::Release);
            }
        } else if captured_dims.is_none()
            && !portal_unchanged
            && portal_arc_frame.is_none()
            && !prelogin_mode
        {
            if has_x11_env() {
                if x11_sess.is_none() {
                    x11_sess = X11CaptureSession::open();
                }
                if let Some(ref mut sess) = x11_sess {
                    match sess.capture_monitor_into(
                        &mon,
                        &mut scratch_rgba,
                        allow_x11_unchanged_skip,
                    ) {
                        X11CaptureOutcome::Changed(w, h) => {
                            captured_dims = Some((w, h));
                            ACTIVE_CAPTURE_USING_DRM.store(false, Ordering::Release);
                        }
                        X11CaptureOutcome::Unchanged => {
                            x11_unchanged = true;
                            ACTIVE_CAPTURE_USING_DRM.store(false, Ordering::Release);
                        }
                        X11CaptureOutcome::Failed => {
                            // Display connection dropped or root reconfigured: reopen on next tick.
                            x11_sess = None;
                        }
                    }
                }
            }

            if captured_dims.is_none()
                && !x11_unchanged
                && !tried_helper_drm
                && crate::linux::helper_ipc::is_helper_connected_or_available()
                && let Some(d) = crate::linux::helper_ipc::helper_capture_drm_into(
                    &mon,
                    max_short,
                    include_cursor,
                    &mut scratch_rgba,
                )
            {
                captured_dims = Some(d);
                already_scaled = true;
                ACTIVE_CAPTURE_USING_DRM.store(true, Ordering::Release);
            }

            if captured_dims.is_none()
                && !x11_unchanged
                && let Some((gw, gh, grgba)) = capture_wayland_grim_ppm(&mon)
            {
                scratch_rgba = grgba;
                captured_dims = Some((gw, gh));
                using_wayland_grim = true;
                ACTIVE_CAPTURE_USING_DRM.store(false, Ordering::Release);
            }
        }

        if !x11_unchanged
            && should_use_direct_root_drm_fallback(
                captured_dims.is_some(),
                portal_unchanged,
                portal_arc_frame.is_some(),
                prelogin_mode,
                unsafe { libc::geteuid() == 0 },
            )
            && let Some(d) = crate::linux::drm_capture::capture_drm_monitor_into(
            &mon,
            max_short,
            include_cursor,
            &mut scratch_rgba,
        ) {
            static LOGGED_ROOT_DRM_FALLBACK: AtomicBool = AtomicBool::new(false);
            if !LOGGED_ROOT_DRM_FALLBACK.swap(true, Ordering::Relaxed) {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "video.capture",
                    "activated direct root DRM/KMS fallback in GUI mode",
                );
            }
            captured_dims = Some(d);
            already_scaled = true;
            ACTIVE_CAPTURE_USING_DRM.store(true, Ordering::Release);
        }

        let had_portal_arc_frame = portal_arc_frame.is_some();
        if let Some((out_w, out_h, candidate_arc)) = portal_arc_frame {
            // Event-driven PipeWire frames are already dirty-gated by the compositor and delivered
            // zero-copy via `Arc<Vec<u8>>`; skip full-frame memcpy and dirty grid hashing.
            let mut stale_arc = None;
            let evicted = if let Ok(mut g) = lock.lock() {
                if g.active && g.capture_epoch == tick_epoch {
                    let mut next_seq = LINUX_CAPTURE_SEQ.load(Ordering::Acquire).wrapping_add(1);
                    if next_seq == 0 {
                        next_seq = 1;
                    }
                    let prev = g.latest_slot.replace(CapturedRgbaSlot {
                        width: out_w,
                        height: out_h,
                        seq: next_seq,
                        rgba: candidate_arc,
                    });
                    LINUX_CAPTURE_SEQ.store(next_seq, Ordering::Release);
                    frame_published = true;
                    has_emitted_seed = true;
                    prev
                } else {
                    stale_arc = Some(candidate_arc);
                    None
                }
            } else {
                stale_arc = Some(candidate_arc);
                None
            };
            if let Some(old) = evicted {
                recycle_rgba_arc(old.rgba);
            }
            if let Some(unused) = stale_arc {
                recycle_rgba_arc(unused);
            }
            if frame_published {
                notify_frame_waiters();
            }
        } else if let Some((raw_w, raw_h)) = captured_dims {
            let scaled_opt = if !already_scaled {
                super::downscale_rgba_short_edge(raw_w, raw_h, &scratch_rgba, max_short)
            } else {
                None
            };
            let (out_w, out_h, cur_hash) = if let Some((sw, sh, ref scaled)) = scaled_opt {
                (sw, sh, hash_rgba_dirty_grid(scaled, sw, sh))
            } else {
                (raw_w, raw_h, hash_rgba_dirty_grid(&scratch_rgba, raw_w, raw_h))
            };

            let must_emit = should_emit_captured_frame(
                has_emitted_seed,
                force_seed,
                slot_empty,
                cur_hash,
                last_dirty_hash,
            );
            if must_emit {
                let candidate_arc = if let Some((_, _, scaled)) = scaled_opt {
                    std::sync::Arc::new(scaled)
                } else {
                    let next_scratch = take_pooled_rgba_vec(0);
                    std::sync::Arc::new(std::mem::replace(&mut scratch_rgba, next_scratch))
                };
                let mut stale_arc = None;
                let evicted = if let Ok(mut g) = lock.lock() {
                    if g.active && g.capture_epoch == tick_epoch {
                        let mut next_seq =
                            LINUX_CAPTURE_SEQ.load(Ordering::Acquire).wrapping_add(1);
                        if next_seq == 0 {
                            next_seq = 1;
                        }
                        let prev = g.latest_slot.replace(CapturedRgbaSlot {
                            width: out_w,
                            height: out_h,
                            seq: next_seq,
                            rgba: candidate_arc,
                        });
                        LINUX_CAPTURE_SEQ.store(next_seq, Ordering::Release);
                        last_dirty_hash = cur_hash;
                        has_emitted_seed = true;
                        frame_published = true;
                        prev
                    } else {
                        stale_arc = Some(candidate_arc);
                        None
                    }
                } else {
                    stale_arc = Some(candidate_arc);
                    None
                };
                if let Some(old) = evicted {
                    recycle_rgba_arc(old.rgba);
                }
                if let Some(unused) = stale_arc {
                    recycle_rgba_arc(unused);
                }
                if frame_published {
                    notify_frame_waiters();
                }
            }
        }

        let should_relatch_force_seed = force_seed && !frame_published;
        let no_frame_produced =
            captured_dims.is_none() && !had_portal_arc_frame && !portal_unchanged && !x11_unchanged;
        let req_fps = LINUX_TARGET_FPS.load(Ordering::Relaxed).clamp(5, 144);
        let base_eff_fps = if using_wayland_grim {
            req_fps.min(20)
        } else {
            req_fps
        };
        let eff_fps =
            if frame_published || force_seed || no_frame_produced || should_relatch_force_seed {
                still_since = None;
                base_eff_fps
            } else {
                let still_ms = u64::try_from(
                    still_since
                        .get_or_insert_with(Instant::now)
                        .elapsed()
                        .as_millis(),
                )
                .unwrap_or(u64::MAX);
                compute_still_capture_backoff_fps(base_eff_fps, still_ms)
            };
        let budget = Duration::from_micros(1_000_000 / u64::from(eff_fps.max(1)));
        let elapsed = tick_start.elapsed();
        if let Some(wait_dur) = compute_capture_wait_duration(budget, elapsed, no_frame_produced) {
            let mut g = lock.lock().unwrap_or_else(|p| p.into_inner());
            if g.active && !g.force_seed_frame && !g.pending_frame_wake {
                let (mut waited, timeout_res) = cvar
                    .wait_timeout(g, wait_dur)
                    .unwrap_or_else(|p| p.into_inner());
                if waited.pending_frame_wake || waited.force_seed_frame || !timeout_res.timed_out()
                {
                    still_since = None;
                }
                waited.pending_frame_wake = false;
                if should_relatch_force_seed
                    && waited.active
                    && waited.capture_epoch == tick_epoch
                {
                    waited.force_seed_frame = true;
                }
            } else {
                if g.pending_frame_wake || g.force_seed_frame {
                    still_since = None;
                }
                g.pending_frame_wake = false;
                if should_relatch_force_seed && g.active && g.capture_epoch == tick_epoch {
                    g.force_seed_frame = true;
                }
            }
        } else if let Ok(mut g) = lock.lock() {
            if g.pending_frame_wake || g.force_seed_frame {
                still_since = None;
            }
            g.pending_frame_wake = false;
            if should_relatch_force_seed && g.active && g.capture_epoch == tick_epoch {
                g.force_seed_frame = true;
            }
        }
    }
}

pub fn ensure_capture_started(monitor: &DesktopMonitorInfo, fps: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        if !is_screen_capture_granted_fast() {
            return false;
        }
        LINUX_LAST_POLL_MS.store(monotonic_ms(), Ordering::Release);
        LINUX_TARGET_FPS.store(fps.clamp(12, 144), Ordering::Relaxed);
        let (lock, cvar) = capture_ctrl();
        let mut spawn_worker = false;
        let mut need_reset_backoff = false;
        if let Ok(mut g) = lock.lock() {
            let mon_changed = g.monitor.as_ref().is_none_or(|prev| {
                prev.id != monitor.id
                    || prev.width != monitor.width
                    || prev.height != monitor.height
                    || prev.origin_x != monitor.origin_x
                    || prev.origin_y != monitor.origin_y
            });
            if !g.active || mon_changed {
                g.force_seed_frame = true;
            }
            if !g.active {
                g.capture_epoch = g.capture_epoch.wrapping_add(1);
                need_reset_backoff = true;
            }
            g.monitor = Some(monitor.clone());
            g.defer_portal_close = false;
            g.active = true;
            LINUX_CAPTURE_ACTIVE.store(true, Ordering::Release);
            if !g.worker_started {
                g.worker_started = true;
                spawn_worker = true;
            }
        }
        if need_reset_backoff {
            crate::linux::pipewire_capture::reset_portal_silent_restore_backoff();
        }
        if spawn_worker {
            let _ = std::thread::Builder::new()
                .name("kuku-linux-cap".into())
                .spawn(linux_capture_worker_loop);
        }
        cvar.notify_all();
        true
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (monitor, fps);
        false
    }
}

#[cfg(target_os = "linux")]
fn stop_capture_inner(defer_portal_close: bool) {
    // 1. Mark inactive, snapshot capture_epoch, and clear frame slots + LINUX_CAPTURE_SEQ
    //    atomically under capture_ctrl() so the capture worker cannot race to publish a
    //    stale frame or reopen a Wayland portal session while teardown is in progress.
    let (lock, cvar) = capture_ctrl();
    let (evicted, stop_epoch) = if let Ok(mut g) = lock.lock() {
        g.active = false;
        LINUX_CAPTURE_ACTIVE.store(false, Ordering::Release);
        g.defer_portal_close = defer_portal_close;
        let prev = g.latest_slot.take();
        LINUX_CAPTURE_SEQ.store(0, Ordering::Release);
        (prev, Some(g.capture_epoch))
    } else {
        LINUX_CAPTURE_ACTIVE.store(false, Ordering::Release);
        LINUX_CAPTURE_SEQ.store(0, Ordering::Release);
        (None, None)
    };
    if let Some(old) = evicted {
        recycle_rgba_arc(old.rgba);
    }
    if let Some(pool) = LINUX_RGBA_POOL.get()
        && let Ok(mut p) = pool.lock()
    {
        p.clear();
    }
    crate::linux::audio_capture::on_capture_stopped();
    cvar.notify_all();

    // 2. Re-verify capture stayed inactive on the same epoch inside PORTAL_OPEN_LOCK /
    //    PORTAL_MANAGER before pausing/closing the portal session or releasing DRM pool.
    let still_stopped = || stop_epoch.is_none_or(is_idle_teardown_still_valid);
    if !still_stopped() {
        return;
    }
    if !defer_portal_close && super::is_linux_close_portal_on_idle() {
        crate::linux::pipewire_capture::shutdown_portal_session_on_idle_if(still_stopped);
    } else {
        crate::linux::pipewire_capture::pause_portal_streams_idle_if(still_stopped);
    }
    if !defer_portal_close
        && still_stopped()
        && crate::linux_service::is_linux_prelogin_service_mode()
    {
        crate::linux::drm_capture::release_drm_card_pool();
    }
}

#[cfg(target_os = "linux")]
pub fn pause_capture_on_disconnect() {
    stop_capture_inner(true);
}

pub fn stop_capture() {
    #[cfg(target_os = "linux")]
    {
        stop_capture_inner(false);
    }
}

pub fn set_h264_mode(_enabled: bool) {}
pub fn set_hevc_mode(_enabled: bool) {}
pub fn set_h264_bitrate(_bitrate_bps: u32) {}
#[allow(dead_code)]
pub fn set_h264_quality_bounds(_ratio: f32, _qp_min: u8, _qp_max: u8) {}

pub fn set_max_height(max_h: u32) {
    #[cfg(target_os = "linux")]
    {
        let prev = LINUX_MAX_HEIGHT.swap(max_h, Ordering::AcqRel);
        if prev != max_h {
            wake_capture(LINUX_TARGET_FPS.load(Ordering::Relaxed));
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = max_h;
    }
}

pub fn set_capture_fps(fps: u32) {
    #[cfg(target_os = "linux")]
    {
        LINUX_TARGET_FPS.store(fps.clamp(12, 144), Ordering::Relaxed);
        let (_, cvar) = capture_ctrl();
        cvar.notify_all();
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fps;
    }
}

pub fn request_h264_keyframe() {
    #[cfg(target_os = "linux")]
    {
        let (lock, cvar) = capture_ctrl();
        if let Ok(mut g) = lock.lock() {
            g.force_seed_frame = true;
        }
        cvar.notify_all();
    }
}

pub fn wake_capture(wake_fps: u32) {
    #[cfg(target_os = "linux")]
    {
        LINUX_LAST_POLL_MS.store(monotonic_ms(), Ordering::Release);
        if wake_fps > 0 {
            LINUX_TARGET_FPS.store(wake_fps.clamp(12, 144), Ordering::Relaxed);
        }
        let (lock, cvar) = capture_ctrl();
        let mut need_monitor_probe = false;
        let mut need_reset_backoff = false;
        let mut spawn_worker = false;
        if let Ok(mut g) = lock.lock() {
            g.force_seed_frame = true;
            if !g.active {
                if g.monitor.is_some() {
                    let needs_spawn = !g.worker_started;
                    g.capture_epoch = g.capture_epoch.wrapping_add(1);
                    need_reset_backoff = true;
                    g.defer_portal_close = false;
                    g.active = true;
                    LINUX_CAPTURE_ACTIVE.store(true, Ordering::Release);
                    g.worker_started = true;
                    spawn_worker = needs_spawn;
                } else {
                    need_monitor_probe = true;
                }
            }
        }
        if need_monitor_probe {
            // Probe outside capture_ctrl() so D-Bus/IPC monitor listing never blocks the worker.
            let fallback_mon = list_monitors().into_iter().next();
            if let Some(first_mon) = fallback_mon
                && let Ok(mut g) = lock.lock()
                && !g.active
            {
                if g.monitor.is_none() {
                    g.monitor = Some(first_mon);
                }
                let needs_spawn = !g.worker_started;
                g.capture_epoch = g.capture_epoch.wrapping_add(1);
                need_reset_backoff = true;
                g.defer_portal_close = false;
                g.active = true;
                LINUX_CAPTURE_ACTIVE.store(true, Ordering::Release);
                g.worker_started = true;
                spawn_worker = needs_spawn;
            }
        }
        if need_reset_backoff {
            crate::linux::pipewire_capture::reset_portal_silent_restore_backoff();
        }
        if spawn_worker {
            let _ = std::thread::Builder::new()
                .name("kuku-linux-cap".into())
                .spawn(linux_capture_worker_loop);
        }
        cvar.notify_all();
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = wake_fps;
    }
}

pub fn take_captured_video(_after_seq: u32) -> Option<(bool, u32, u32, u32, bool, Vec<u8>)> {
    None
}

pub fn take_captured_h264(_after_seq: u32) -> Option<(u32, u32, u32, bool, Vec<u8>)> {
    None
}

pub fn take_captured_audio(after_seq: u32) -> Option<(u32, std::sync::Arc<Vec<u8>>)> {
    #[cfg(target_os = "linux")]
    {
        crate::linux::audio_capture::take_captured_audio(after_seq)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = after_seq;
        None
    }
}

pub fn latest_capture_seq() -> u32 {
    #[cfg(target_os = "linux")]
    {
        let seq = LINUX_CAPTURE_SEQ.load(Ordering::Acquire);
        if seq > 0 {
            LINUX_LAST_POLL_MS.store(monotonic_ms(), Ordering::Release);
        }
        seq
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

pub fn latest_h264_seq() -> u32 {
    0
}

#[cfg(target_os = "linux")]
pub fn latest_captured_rgba_arc() -> Option<(u32, u32, u32, std::sync::Arc<Vec<u8>>)> {
    LINUX_LAST_POLL_MS.store(monotonic_ms(), Ordering::Release);
    let (lock, _) = capture_ctrl();
    let g = lock.lock().ok()?;
    let slot = g.latest_slot.as_ref()?;
    Some((
        slot.width,
        slot.height,
        slot.seq,
        std::sync::Arc::clone(&slot.rgba),
    ))
}

pub fn take_captured_rgba(since_seq: u32) -> Option<(u32, u32, u32, Vec<u8>)> {
    #[cfg(target_os = "linux")]
    {
        LINUX_LAST_POLL_MS.store(monotonic_ms(), Ordering::Release);
        let (lock, _) = capture_ctrl();
        let g = lock.lock().ok()?;
        let slot = g.latest_slot.as_ref()?;
        let is_newer =
            since_seq == 0 || (slot.seq != since_seq && slot.seq.wrapping_sub(since_seq) < 0x8000_0000);
        if is_newer {
            Some((slot.width, slot.height, slot.seq, (*slot.rgba).clone()))
        } else {
            None
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = since_seq;
        None
    }
}

pub(super) fn on_cursor_capture_changed(_enabled: bool) {
    #[cfg(target_os = "linux")]
    {
        request_h264_keyframe();
    }
}

// ============================================================================
// 4. Cursor Shape Synchronization (`libXfixes.so.3` -> `CursorShapeSync`)
// ============================================================================

#[cfg(target_os = "linux")]
struct X11CursorCache {
    dpy: *mut c_void,
    xfixes_supported: bool,
    last_serial: c_ulong,
    last_sync: CursorShapeSync,
}

#[cfg(target_os = "linux")]
unsafe impl Send for X11CursorCache {}

#[cfg(target_os = "linux")]
static LINUX_CURSOR_STATE: OnceLock<Mutex<Option<X11CursorCache>>> = OnceLock::new();

#[cfg(target_os = "linux")]
struct XFixesCloakHandle {
    dpy: *mut c_void,
    root: c_ulong,
}

#[cfg(target_os = "linux")]
unsafe impl Send for XFixesCloakHandle {}

#[cfg(target_os = "linux")]
static LINUX_CURSOR_CLOAK_HANDLE: OnceLock<Mutex<Option<XFixesCloakHandle>>> = OnceLock::new();

pub fn supports_host_cursor_cloak() -> bool {
    #[cfg(target_os = "linux")]
    {
        if is_wayland_session() || !has_x11_env() {
            return false;
        }
        static XFIXES_CLOAK_OK: OnceLock<bool> = OnceLock::new();
        *XFIXES_CLOAK_OK.get_or_init(|| {
            let Some(x11) = X11Lib::get() else {
                return false;
            };
            let Some(xf) = XFixesLib::get() else {
                return false;
            };
            if xf.hide_cursor.is_none() || xf.show_cursor.is_none() {
                return false;
            }
            let Some(dpy) = open_x11_display(x11) else {
                return false;
            };
            let (ok, err) = x11.with_error_trap(|| unsafe {
                let mut ev_b: c_int = 0;
                let mut err_b: c_int = 0;
                let mut maj: c_int = 0;
                let mut min: c_int = 0;
                (xf.query_extension)(dpy, &mut ev_b, &mut err_b) != 0
                    && (xf.query_version)(dpy, &mut maj, &mut min) != 0
                    && maj >= 4
            });
            unsafe {
                let _ = (x11.close_display)(dpy);
            }
            ok && !err
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

#[cfg(target_os = "linux")]
fn recover_orphaned_x11_zero_crtc_on_startup() {
    if is_wayland_session() || !has_x11_env() {
        return;
    }
    let Some(stdout) = run_command_stdout_bounded(
        "xrandr",
        &["--query"],
        Duration::from_millis(900),
        256 * 1024,
    ) else {
        return;
    };
    let txt = String::from_utf8_lossy(&stdout);
    let outputs = select_x11_outputs_needing_crtc_recovery(&txt);
    if outputs.is_empty() {
        return;
    }
    for name in outputs {
        let ok = run_command_status_bounded(
            "xrandr",
            &["--output", &name, "--auto"],
            Duration::from_millis(1500),
        );
        if ok {
            let _ = run_command_status_bounded(
                "xrandr",
                &["--output", &name, "--brightness", "1.0"],
                Duration::from_millis(1500),
            );
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "display.linux",
                &format!("recovered orphaned CRTC-less X11 output {name} via xrandr --auto"),
            );
        } else {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "display.linux",
                &format!("failed to recover CRTC-less X11 output {name} via xrandr --auto"),
            );
        }
    }
    invalidate_monitor_cache();
}

pub fn startup_recover_host_cursor_cloak() {
    #[cfg(target_os = "linux")]
    if !cfg!(test) && !crate::linux_service::is_linux_prelogin_service_mode() {
        crate::linux::privacy_curtain::mutter_gamma::recover_orphaned_mutter_gamma_on_startup();
        recover_orphaned_x11_zero_crtc_on_startup();
    }
    // XFixesHideCursor is automatically undone by the X server when the owning X11 Display*
    // connection closes on process exit/crash, so nothing lingers across restarts.
}

pub fn set_host_cursor_hidden(_target_id: &str, hidden: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if cfg!(test) {
            return Ok(());
        }
        let store = LINUX_CURSOR_CLOAK_HANDLE.get_or_init(|| Mutex::new(None));
        let mut guard = store.lock().unwrap_or_else(|e| e.into_inner());
        if !hidden {
            if let Some(handle) = guard.take()
                && !handle.dpy.is_null()
                && let Some(x11) = X11Lib::get()
            {
                if let Some(xf) = XFixesLib::get()
                    && let Some(show_fn) = xf.show_cursor
                {
                    let _ = x11.with_error_trap(|| unsafe {
                        show_fn(handle.dpy, handle.root);
                        let _ = (x11.flush)(handle.dpy);
                        let _ = (x11.sync)(handle.dpy, 0);
                    });
                }
                unsafe {
                    let _ = (x11.close_display)(handle.dpy);
                }
            }
            return Ok(());
        }

        if is_wayland_session() || !has_x11_env() {
            return Err("HOST_CURSOR_CLOAK_WAYLAND_UNSUPPORTED".into());
        }
        if guard.is_some() {
            return Ok(());
        }
        let (Some(x11), Some(xf)) = (X11Lib::get(), XFixesLib::get()) else {
            return Err("HOST_CURSOR_CLOAK_XFIXES_UNSUPPORTED: libX11 or libXfixes unavailable".into());
        };
        let Some(hide_fn) = xf.hide_cursor else {
            return Err("HOST_CURSOR_CLOAK_XFIXES_UNSUPPORTED: XFixesHideCursor unavailable".into());
        };
        let Some(dpy) = open_x11_display(x11) else {
            return Err("HOST_CURSOR_CLOAK_X11_CONNECT_FAILED".into());
        };
        let (ver_ok, ver_err) = x11.with_error_trap(|| unsafe {
            let mut ev_b: c_int = 0;
            let mut err_b: c_int = 0;
            let mut maj: c_int = 0;
            let mut min: c_int = 0;
            (xf.query_extension)(dpy, &mut ev_b, &mut err_b) != 0
                && (xf.query_version)(dpy, &mut maj, &mut min) != 0
                && maj >= 4
        });
        if !ver_ok || ver_err {
            unsafe {
                let _ = (x11.close_display)(dpy);
            }
            return Err("HOST_CURSOR_CLOAK_XFIXES_UNSUPPORTED: XFixes >= 4.0 required".into());
        }
        let root = unsafe {
            let scr = (x11.default_screen)(dpy);
            (x11.root_window)(dpy, scr)
        };
        let (_, had_err) = x11.with_error_trap(|| unsafe {
            hide_fn(dpy, root);
            let _ = (x11.flush)(dpy);
            let _ = (x11.sync)(dpy, 0);
        });
        if had_err {
            unsafe {
                let _ = (x11.close_display)(dpy);
            }
            return Err("HOST_CURSOR_CLOAK_XFIXES_ERROR".into());
        }
        *guard = Some(XFixesCloakHandle { dpy, root });
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = hidden;
        Err("HOST_CURSOR_CLOAK_UNSUPPORTED".into())
    }
}

pub fn current_cursor_shape() -> CursorShapeSync {
    #[cfg(target_os = "linux")]
    {
        if super::is_cursor_capture_enabled() {
            return CursorShapeSync {
                shape: CursorShapeKind::EmbeddedInVideo,
                visible: true,
                hot_x: 0,
                hot_y: 0,
            };
        }
        // On Wayland sessions (e.g. Ubuntu 24 GNOME/Mutter or KDE), XWayland `XFixesGetCursorImage`
        // does not observe native Wayland windows and freezes on stale border cursors (`#100`).
        // Prefer live PipeWire `SPA_META_Cursor` metadata and never fall through to XWayland XFixes.
        if is_wayland_session() {
            if crate::linux::pipewire_capture::portal_cursor_mode_is_embedded() {
                return CursorShapeSync {
                    shape: CursorShapeKind::EmbeddedInVideo,
                    visible: true,
                    hot_x: 0,
                    hot_y: 0,
                };
            }
            return crate::linux::pipewire_capture::latest_portal_cursor_shape().unwrap_or(
                CursorShapeSync {
                    shape: CursorShapeKind::Default,
                    visible: true,
                    hot_x: 0,
                    hot_y: 0,
                },
            );
        }
        if let Some(pw_cursor) = crate::linux::pipewire_capture::latest_portal_cursor_shape() {
            return pw_cursor;
        }
        if !has_x11_env() {
            return CursorShapeSync {
                shape: CursorShapeKind::Default,
                visible: true,
                hot_x: 0,
                hot_y: 0,
            };
        }
        let (Some(x11), Some(xf)) = (X11Lib::get(), XFixesLib::get()) else {
            return CursorShapeSync {
                shape: CursorShapeKind::Default,
                visible: true,
                hot_x: 0,
                hot_y: 0,
            };
        };

        let store = LINUX_CURSOR_STATE.get_or_init(|| Mutex::new(None));
        let Ok(mut guard) = store.lock() else {
            return CursorShapeSync::default();
        };

        if guard.is_none()
            && let Some(dpy) = open_x11_display(x11)
        {
            let (ok, err) = x11.with_error_trap(|| unsafe {
                let mut ev_b: c_int = 0;
                let mut err_b: c_int = 0;
                let mut maj: c_int = 0;
                let mut min: c_int = 0;
                (xf.query_extension)(dpy, &mut ev_b, &mut err_b) != 0
                    && (xf.query_version)(dpy, &mut maj, &mut min) != 0
                    && maj >= 2
            });
            *guard = Some(X11CursorCache {
                dpy,
                xfixes_supported: ok && !err,
                last_serial: 0,
                last_sync: CursorShapeSync {
                    shape: CursorShapeKind::Default,
                    visible: true,
                    hot_x: 0,
                    hot_y: 0,
                },
            });
        }

        let Some(ref mut st) = *guard else {
            return CursorShapeSync {
                shape: CursorShapeKind::Default,
                visible: true,
                hot_x: 0,
                hot_y: 0,
            };
        };
        if !st.xfixes_supported || st.dpy.is_null() {
            return st.last_sync;
        }

        let dpy = st.dpy;
        let (cur_ptr, had_err) = x11.with_error_trap(|| unsafe { (xf.get_cursor_image)(dpy) });
        if cur_ptr.is_null() || had_err {
            if !cur_ptr.is_null() {
                unsafe {
                    let _ = (x11.free)(cur_ptr.cast());
                }
            } else if had_err {
                unsafe {
                    let _ = (x11.close_display)(dpy);
                }
                *guard = None;
            }
            return CursorShapeSync {
                shape: CursorShapeKind::Default,
                visible: true,
                hot_x: 0,
                hot_y: 0,
            };
        }

        unsafe {
            let cur = &*cur_ptr;
            if cur.cursor_serial != 0 && cur.cursor_serial == st.last_serial {
                let cached = st.last_sync;
                let _ = (x11.free)(cur_ptr.cast());
                return cached;
            }
            let hot_x = cur.xhot;
            let hot_y = cur.yhot;
            let named_shape = if !cur.name.is_null() {
                let c_name = CStr::from_ptr(cur.name).to_string_lossy();
                classify_xfixes_cursor_name(&c_name)
            } else {
                None
            };

            let w = usize::from(cur.width);
            let h = usize::from(cur.height);
            let resolved_shape = if let Some(kind) = named_shape {
                // Even when named `left_ptr`, verify it is not an all-transparent hidden cursor.
                if matches!(kind, CursorShapeKind::Default)
                    && w > 0
                    && h > 0
                    && w <= 256
                    && h <= 256
                    && !cur.pixels.is_null()
                {
                    let px = std::slice::from_raw_parts(cur.pixels, w * h);
                    if px.iter().all(|&p| ((p as u32) >> 24) < 8) {
                        CursorShapeKind::Hidden
                    } else {
                        kind
                    }
                } else {
                    kind
                }
            } else if w > 0 && h > 0 && w <= 128 && h <= 128 && !cur.pixels.is_null() {
                let px = std::slice::from_raw_parts(cur.pixels, w * h);
                let vis: Vec<bool> = px.iter().map(|&p| ((p as u32) >> 24) >= 64).collect();
                super::classify_custom_cursor_mask(
                    w as i32,
                    h as i32,
                    i32::from(hot_x),
                    i32::from(hot_y),
                    &vis,
                )
            } else {
                CursorShapeKind::Default
            };

            let sync = CursorShapeSync {
                shape: resolved_shape,
                visible: resolved_shape != CursorShapeKind::Hidden,
                hot_x,
                hot_y,
            };
            st.last_serial = cur.cursor_serial;
            st.last_sync = sync;
            let _ = (x11.free)(cur_ptr.cast());
            sync
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        CursorShapeSync::default()
    }
}

// ============================================================================
// 5. Input Injection (`libXtst.so.6` + `libX11.so.6` -> `xdotool` / `ydotool` Fallback)
// ============================================================================

#[cfg(target_os = "linux")]
struct X11InputConn {
    x11: &'static X11Lib,
    xtst: &'static XTestLib,
    dpy: *mut c_void,
    root: c_ulong,
}

#[cfg(target_os = "linux")]
unsafe impl Send for X11InputConn {}

#[cfg(target_os = "linux")]
impl X11InputConn {
    fn open() -> Option<Self> {
        let x11 = X11Lib::get()?;
        let xtst = XTestLib::get()?;
        let dpy = open_x11_display(x11)?;
        let (root_and_ok, had_err) = x11.with_error_trap(|| unsafe {
            let mut ev_b: c_int = 0;
            let mut err_b: c_int = 0;
            let mut maj: c_int = 0;
            let mut min: c_int = 0;
            let ok = (xtst.query_extension)(dpy, &mut ev_b, &mut err_b, &mut maj, &mut min) != 0;
            let scr = (x11.default_screen)(dpy);
            let root = (x11.root_window)(dpy, scr);
            (ok, root)
        });
        if !root_and_ok.0 || had_err {
            unsafe {
                let _ = (x11.close_display)(dpy);
            }
            return None;
        }
        Some(Self {
            x11,
            xtst,
            dpy,
            root: root_and_ok.1,
        })
    }

    fn query_pointer_pos(&self) -> Option<(f64, f64)> {
        let mut root_ret: c_ulong = 0;
        let mut child_ret: c_ulong = 0;
        let mut rx: c_int = 0;
        let mut ry: c_int = 0;
        let mut wx: c_int = 0;
        let mut wy: c_int = 0;
        let mut mask: c_uint = 0;
        let (ok, err) = self.x11.with_error_trap(|| unsafe {
            (self.x11.query_pointer)(
                self.dpy,
                self.root,
                &mut root_ret,
                &mut child_ret,
                &mut rx,
                &mut ry,
                &mut wx,
                &mut wy,
                &mut mask,
            ) != 0
        });
        if ok && !err {
            Some((f64::from(rx), f64::from(ry)))
        } else {
            None
        }
    }

    fn resolve_keycode(&self, keysym: u32) -> Option<c_uint> {
        let kc = unsafe { (self.x11.keysym_to_keycode)(self.dpy, c_ulong::from(keysym)) };
        if kc != 0 {
            return Some(c_uint::from(kc));
        }
        // European AltGr layouts often map RightAlt to XK_ISO_Level3_Shift (`0xFE03`)
        if keysym == 0xFFEA {
            let altgr = unsafe { (self.x11.keysym_to_keycode)(self.dpy, 0xFE03) };
            if altgr != 0 {
                return Some(c_uint::from(altgr));
            }
        }
        None
    }

    fn send_key_sym(&self, keysym: u32, pressed: bool) -> bool {
        let Some(kc) = self.resolve_keycode(keysym) else {
            return false;
        };
        let (_, had_err) = self.x11.with_error_trap(|| unsafe {
            let _ = (self.xtst.fake_key)(self.dpy, kc, c_int::from(pressed), 0);
            let _ = (self.x11.flush)(self.dpy);
        });
        !had_err
    }

    fn tap_combo_keysyms(&self, modifiers: &[u32], main_keysym: u32) -> bool {
        let mut mod_kcs = Vec::with_capacity(modifiers.len());
        for &m in modifiers {
            if let Some(kc) = self.resolve_keycode(m) {
                mod_kcs.push(kc);
            }
        }
        let Some(main_kc) = self.resolve_keycode(main_keysym) else {
            return false;
        };
        let (_, had_err) = self.x11.with_error_trap(|| unsafe {
            for &kc in &mod_kcs {
                let _ = (self.xtst.fake_key)(self.dpy, kc, 1, 0);
            }
            let _ = (self.xtst.fake_key)(self.dpy, main_kc, 1, 0);
            let _ = (self.xtst.fake_key)(self.dpy, main_kc, 0, 0);
            for &kc in mod_kcs.iter().rev() {
                let _ = (self.xtst.fake_key)(self.dpy, kc, 0, 0);
            }
            let _ = (self.x11.flush)(self.dpy);
        });
        !had_err
    }
}

#[cfg(target_os = "linux")]
impl Drop for X11InputConn {
    fn drop(&mut self) {
        if !self.dpy.is_null() {
            unsafe {
                let _ = (self.x11.close_display)(self.dpy);
            }
            self.dpy = ptr::null_mut();
        }
    }
}

#[cfg(target_os = "linux")]
static LINUX_XTEST_CONN: OnceLock<Mutex<Option<X11InputConn>>> = OnceLock::new();
#[cfg(any(target_os = "linux", test))]
static LINUX_PIXEL_SCROLL_ACCUM: std::sync::OnceLock<std::sync::Mutex<(f32, f32)>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "linux")]
fn with_xtest_conn<F, R>(mut f: F) -> Option<R>
where
    F: FnMut(&X11InputConn) -> Result<R, ()>,
{
    if !has_x11_env() {
        return None;
    }
    let store = LINUX_XTEST_CONN.get_or_init(|| Mutex::new(None));
    let mut g = store.lock().ok()?;
    if g.is_none() {
        *g = X11InputConn::open();
    }
    if let Some(ref conn) = *g {
        if let Ok(val) = f(conn) {
            return Some(val);
        }
        // Reconnect once if Display* encountered a stale socket error
        *g = X11InputConn::open();
        if let Some(ref conn2) = *g
            && let Ok(val) = f(conn2)
        {
            return Some(val);
        }
    }
    None
}

// ============================================================================
// 5b. Persistent Zero-Crate Kernel `/dev/uinput` Virtual Input Engine (`linux`)
// ============================================================================

#[cfg(target_os = "linux")]
mod sys_uinput {
    use std::ffi::{c_char, c_int, c_ulong, c_void};

    pub const O_WRONLY: c_int = 0o1;
    pub const O_NONBLOCK: c_int = 0o4000;
    pub const O_CLOEXEC: c_int = 0o2_000_000;

    unsafe extern "C" {
        pub fn open(pathname: *const c_char, flags: c_int, ...) -> c_int;
        pub fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
        pub fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        pub fn close(fd: c_int) -> c_int;
    }

    pub fn open_uinput_raw_fd() -> Option<c_int> {
        for cand in [c"/dev/uinput", c"/dev/input/uinput"] {
            let fd = unsafe { open(cand.as_ptr(), O_WRONLY | O_NONBLOCK | O_CLOEXEC) };
            if fd >= 0 {
                return Some(fd);
            }
            let fd_compat = unsafe { open(cand.as_ptr(), O_WRONLY | O_NONBLOCK) };
            if fd_compat >= 0 {
                return Some(fd_compat);
            }
        }
        None
    }
}

/// Persistent zero-daemon Linux `/dev/uinput` virtual input device:
/// - `fd` registers `EV_KEY` (`BTN_LEFT..=BTN_EXTRA` + standard Linux `KEY_*` `1..=248`) and
///   `EV_REL` (`REL_X`, `REL_Y`, `REL_WHEEL`, `REL_HWHEEL`).
/// - `abs_fd` registers a dedicated absolute pointer (`EV_KEY` `BTN_LEFT..=BTN_EXTRA` + `EV_ABS`
///   `ABS_X` `0..=65535`, `ABS_Y` `0..=65535` via `uinput_abs_setup` + `UI_ABS_SETUP`) so
///   `libinput` on GNOME Mutter, KDE KWin, Sway, and Hyprland never disables `ABS_X`/`ABS_Y` due
///   to `REL_X`/`REL_Y` coexistence on the same node (falling back to single-fd registration if a
///   second fd cannot be opened).
/// - Cleanly issues `UI_DEV_DESTROY` + `close(fd)` on `Drop`.
#[cfg(target_os = "linux")]
struct LinuxUinputInjector {
    fd: c_int,
    abs_fd: c_int,
    rel_held_buttons: u8,
    abs_held_buttons: u8,
    last_abs_xy: Option<(i32, i32)>,
}

#[cfg(target_os = "linux")]
impl LinuxUinputInjector {
    const MOUSE_BUTTON_MAP: [(u8, u16); 5] = [
        (0x01, uinput_abi::BTN_LEFT),
        (0x02, uinput_abi::BTN_RIGHT),
        (0x04, uinput_abi::BTN_MIDDLE),
        (0x08, uinput_abi::BTN_SIDE),
        (0x10, uinput_abi::BTN_EXTRA),
    ];

    fn make_setup(dev_name: &[u8], product: u16) -> uinput_abi::LinuxUinputSetup {
        let mut name = [0u8; uinput_abi::UINPUT_MAX_NAME_SIZE];
        let copy_len = dev_name.len().min(uinput_abi::UINPUT_MAX_NAME_SIZE - 1);
        name[..copy_len].copy_from_slice(&dev_name[..copy_len]);
        uinput_abi::LinuxUinputSetup {
            id: uinput_abi::LinuxInputId {
                bustype: uinput_abi::BUS_USB,
                vendor: 0x1d6b,
                product,
                version: 0x0001,
            },
            name,
            ff_effects_max: 0,
        }
    }

    unsafe fn configure_abs_axes(target_fd: c_int) -> bool {
        use uinput_abi::{
            ABS_X, ABS_Y, EV_ABS, LinuxInputAbsInfo, LinuxUinputAbsSetup, UI_ABS_SETUP,
            UI_SET_ABSBIT, UI_SET_EVBIT,
        };
        if unsafe { sys_uinput::ioctl(target_fd, UI_SET_EVBIT as c_ulong, c_int::from(EV_ABS)) } < 0
        {
            return false;
        }
        for axis in [ABS_X, ABS_Y] {
            if unsafe { sys_uinput::ioctl(target_fd, UI_SET_ABSBIT as c_ulong, c_int::from(axis)) }
                < 0
            {
                return false;
            }
            let abs_setup = LinuxUinputAbsSetup {
                code: axis,
                absinfo: LinuxInputAbsInfo {
                    value: 0,
                    minimum: 0,
                    maximum: 65_535,
                    fuzz: 0,
                    flat: 0,
                    resolution: 0,
                },
            };
            if unsafe {
                sys_uinput::ioctl(
                    target_fd,
                    UI_ABS_SETUP as c_ulong,
                    &abs_setup as *const LinuxUinputAbsSetup,
                )
            } < 0
            {
                return false;
            }
        }
        true
    }

    fn open_abs_companion() -> Option<c_int> {
        use uinput_abi::{EV_KEY, UI_DEV_CREATE, UI_DEV_SETUP, UI_SET_EVBIT, UI_SET_KEYBIT};
        let afd = sys_uinput::open_uinput_raw_fd()?;
        let ok = unsafe {
            let mut valid =
                sys_uinput::ioctl(afd, UI_SET_EVBIT as c_ulong, c_int::from(EV_KEY)) >= 0;
            for &(_, btn_code) in &Self::MOUSE_BUTTON_MAP {
                valid = valid
                    && sys_uinput::ioctl(afd, UI_SET_KEYBIT as c_ulong, c_int::from(btn_code)) >= 0;
            }
            valid = valid && Self::configure_abs_axes(afd);
            let setup = Self::make_setup(b"KuKu Remote Absolute Pointer", 0x4b56);
            valid = valid
                && sys_uinput::ioctl(
                    afd,
                    UI_DEV_SETUP as c_ulong,
                    &setup as *const uinput_abi::LinuxUinputSetup,
                ) >= 0;
            valid && sys_uinput::ioctl(afd, UI_DEV_CREATE as c_ulong) >= 0
        };
        if ok {
            Some(afd)
        } else {
            unsafe {
                let _ = sys_uinput::close(afd);
            }
            None
        }
    }

    fn open() -> Option<Self> {
        use uinput_abi::{
            EV_KEY, EV_REL, REL_HWHEEL, REL_WHEEL, REL_X, REL_Y, UI_DEV_CREATE, UI_DEV_SETUP,
            UI_SET_EVBIT, UI_SET_KEYBIT, UI_SET_RELBIT,
        };
        let fd = sys_uinput::open_uinput_raw_fd()?;
        let abs_companion = Self::open_abs_companion();
        let ok = unsafe {
            let mut valid =
                sys_uinput::ioctl(fd, UI_SET_EVBIT as c_ulong, c_int::from(EV_KEY)) >= 0;
            for &(_, btn_code) in &Self::MOUSE_BUTTON_MAP {
                valid = valid
                    && sys_uinput::ioctl(fd, UI_SET_KEYBIT as c_ulong, c_int::from(btn_code)) >= 0;
            }
            for kc in 1u16..=248 {
                valid = valid
                    && sys_uinput::ioctl(fd, UI_SET_KEYBIT as c_ulong, c_int::from(kc)) >= 0;
            }
            valid =
                valid && sys_uinput::ioctl(fd, UI_SET_EVBIT as c_ulong, c_int::from(EV_REL)) >= 0;
            for rel_axis in [REL_X, REL_Y, REL_WHEEL, REL_HWHEEL] {
                valid = valid
                    && sys_uinput::ioctl(fd, UI_SET_RELBIT as c_ulong, c_int::from(rel_axis)) >= 0;
            }
            // Single-fd fallback if opening a companion fd was disallowed by strict fd limits
            if abs_companion.is_none() {
                valid = valid && Self::configure_abs_axes(fd);
            }
            let setup = Self::make_setup(b"KuKu Remote Virtual Input", 0x4b55);
            valid = valid
                && sys_uinput::ioctl(
                    fd,
                    UI_DEV_SETUP as c_ulong,
                    &setup as *const uinput_abi::LinuxUinputSetup,
                ) >= 0;
            valid && sys_uinput::ioctl(fd, UI_DEV_CREATE as c_ulong) >= 0
        };
        if !ok {
            if let Some(afd) = abs_companion {
                unsafe {
                    let _ = sys_uinput::ioctl(afd, uinput_abi::UI_DEV_DESTROY as c_ulong);
                    let _ = sys_uinput::close(afd);
                }
            }
            unsafe {
                let _ = sys_uinput::close(fd);
            }
            return None;
        }
        // One-time 250ms settle window on initial device creation so `systemd-udevd`, `logind`,
        // and GDM/Mutter (`libinput`) finish attaching the new `/dev/input/event*` node before the
        // first wake input is injected.
        std::thread::sleep(Duration::from_millis(250));
        Some(Self {
            fd,
            abs_fd: abs_companion.unwrap_or(-1),
            rel_held_buttons: 0,
            abs_held_buttons: 0,
            last_abs_xy: None,
        })
    }

    fn write_events_raw(target_fd: c_int, events: &[uinput_abi::LinuxInputEvent]) -> bool {
        if target_fd < 0 || events.is_empty() {
            return false;
        }
        let byte_len = std::mem::size_of_val(events);
        let written = unsafe {
            sys_uinput::write(target_fd, events.as_ptr().cast::<c_void>(), byte_len)
        };
        written == (byte_len as isize)
    }

    fn effective_abs_fd(&self) -> c_int {
        if self.abs_fd >= 0 {
            self.abs_fd
        } else {
            self.fd
        }
    }

    fn inject_pointer_abs(&mut self, abs_x: i32, abs_y: i32, buttons: u8) -> bool {
        use uinput_abi::{ABS_X, ABS_Y, EV_ABS, EV_KEY, LinuxInputEvent};
        let cx = abs_x.clamp(0, 65_535);
        let cy = abs_y.clamp(0, 65_535);
        let afd = self.effective_abs_fd();

        // Balance any button that was previously pressed on `rel` fd and is now released
        let rel_to_release = self.rel_held_buttons & !buttons;
        if rel_to_release != 0 && self.abs_fd >= 0 {
            let mut rel_cleanup = Vec::with_capacity(6);
            for &(mask, btn_code) in &Self::MOUSE_BUTTON_MAP {
                if (rel_to_release & mask) != 0 {
                    rel_cleanup.push(LinuxInputEvent::new(EV_KEY, btn_code, 0));
                }
            }
            rel_cleanup.push(LinuxInputEvent::syn_report());
            let _ = Self::write_events_raw(self.fd, &rel_cleanup);
            self.rel_held_buttons &= !rel_to_release;
        }

        let changed_abs = self.abs_held_buttons ^ buttons;
        // If clicking at the exact same normalized coordinate as the previous packet, nudge `ABS_X`
        // by 1 LSB first so kernel `input_handle_abs_event` re-emits absolute warp even if a local
        // physical mouse moved the compositor cursor in between.
        if (changed_abs & buttons) != 0 && self.last_abs_xy == Some((cx, cy)) {
            let nudge = [
                LinuxInputEvent::new(EV_ABS, ABS_X, cx ^ 1),
                LinuxInputEvent::syn_report(),
            ];
            let _ = Self::write_events_raw(afd, &nudge);
        }

        let mut batch = Vec::with_capacity(8);
        batch.push(LinuxInputEvent::new(EV_ABS, ABS_X, cx));
        batch.push(LinuxInputEvent::new(EV_ABS, ABS_Y, cy));
        for &(mask, btn_code) in &Self::MOUSE_BUTTON_MAP {
            if (changed_abs & mask) != 0 {
                let is_down = i32::from((buttons & mask) != 0);
                batch.push(LinuxInputEvent::new(EV_KEY, btn_code, is_down));
            }
        }
        batch.push(LinuxInputEvent::syn_report());
        if Self::write_events_raw(afd, &batch) {
            self.abs_held_buttons = buttons;
            self.last_abs_xy = Some((cx, cy));
            true
        } else {
            false
        }
    }

    fn inject_pointer_rel(&mut self, dx: i32, dy: i32, buttons: u8) -> bool {
        use uinput_abi::{EV_KEY, EV_REL, LinuxInputEvent, REL_X, REL_Y};
        let abs_to_release = self.abs_held_buttons & !buttons;
        if abs_to_release != 0 && self.abs_fd >= 0 {
            let mut abs_cleanup = Vec::with_capacity(6);
            for &(mask, btn_code) in &Self::MOUSE_BUTTON_MAP {
                if (abs_to_release & mask) != 0 {
                    abs_cleanup.push(LinuxInputEvent::new(EV_KEY, btn_code, 0));
                }
            }
            abs_cleanup.push(LinuxInputEvent::syn_report());
            let _ = Self::write_events_raw(self.abs_fd, &abs_cleanup);
            self.abs_held_buttons &= !abs_to_release;
        }

        let changed_rel = self.rel_held_buttons ^ buttons;
        let mut batch = Vec::with_capacity(8);
        if dx != 0 {
            batch.push(LinuxInputEvent::new(EV_REL, REL_X, dx));
        }
        if dy != 0 {
            batch.push(LinuxInputEvent::new(EV_REL, REL_Y, dy));
        }
        for &(mask, btn_code) in &Self::MOUSE_BUTTON_MAP {
            if (changed_rel & mask) != 0 {
                let is_down = i32::from((buttons & mask) != 0);
                batch.push(LinuxInputEvent::new(EV_KEY, btn_code, is_down));
            }
        }
        if batch.is_empty() {
            return true;
        }
        batch.push(LinuxInputEvent::syn_report());
        if Self::write_events_raw(self.fd, &batch) {
            self.rel_held_buttons = buttons;
            true
        } else {
            false
        }
    }

    fn inject_wheel(&mut self, sx: i32, sy: i32) -> bool {
        use uinput_abi::{EV_REL, LinuxInputEvent, REL_HWHEEL, REL_WHEEL};
        if sx == 0 && sy == 0 {
            return true;
        }
        let mut batch = Vec::with_capacity(3);
        if sy != 0 {
            batch.push(LinuxInputEvent::new(EV_REL, REL_WHEEL, sy));
        }
        if sx != 0 {
            batch.push(LinuxInputEvent::new(EV_REL, REL_HWHEEL, sx));
        }
        batch.push(LinuxInputEvent::syn_report());
        Self::write_events_raw(self.fd, &batch)
    }

    fn inject_key(&mut self, keycode: u16, pressed: bool) -> bool {
        use uinput_abi::{EV_KEY, LinuxInputEvent};
        let events = [
            LinuxInputEvent::new(EV_KEY, keycode, i32::from(pressed)),
            LinuxInputEvent::syn_report(),
        ];
        Self::write_events_raw(self.fd, &events)
    }

    fn tap_combo_evdev(&mut self, modifiers: &[u16], main_key: Option<u16>) -> bool {
        use uinput_abi::{EV_KEY, LinuxInputEvent};
        let mut batch = Vec::with_capacity((modifiers.len() * 2 + 2) * 2);
        for &m in modifiers {
            batch.push(LinuxInputEvent::new(EV_KEY, m, 1));
            batch.push(LinuxInputEvent::syn_report());
        }
        if let Some(mk) = main_key {
            batch.push(LinuxInputEvent::new(EV_KEY, mk, 1));
            batch.push(LinuxInputEvent::syn_report());
            batch.push(LinuxInputEvent::new(EV_KEY, mk, 0));
            batch.push(LinuxInputEvent::syn_report());
        }
        for &m in modifiers.iter().rev() {
            batch.push(LinuxInputEvent::new(EV_KEY, m, 0));
            batch.push(LinuxInputEvent::syn_report());
        }
        Self::write_events_raw(self.fd, &batch)
    }

    fn exec_ydo_spec_sequence(&mut self, specs: &[&str]) -> bool {
        use uinput_abi::{EV_KEY, LinuxInputEvent};
        if specs.is_empty() {
            return false;
        }
        let mut batch = Vec::with_capacity(specs.len() * 2);
        for &spec in specs {
            let Some((kc_str, st_str)) = spec.split_once(':') else {
                return false;
            };
            let (Ok(kc), Ok(val)) = (kc_str.parse::<u16>(), st_str.parse::<i32>()) else {
                return false;
            };
            batch.push(LinuxInputEvent::new(EV_KEY, kc, i32::from(val != 0)));
            batch.push(LinuxInputEvent::syn_report());
        }
        Self::write_events_raw(self.fd, &batch)
    }

    fn inject_ascii_text(&mut self, text: &str) -> bool {
        use uinput_abi::{EV_KEY, LinuxInputEvent};
        const KEY_LEFTSHIFT: u16 = 42;
        let mut chars = text.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '\r' && chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            let Some((kc, need_shift)) = ascii_char_to_linux_evdev(ch) else {
                return false;
            };
            let mut seq = Vec::with_capacity(8);
            if need_shift {
                seq.push(LinuxInputEvent::new(EV_KEY, KEY_LEFTSHIFT, 1));
                seq.push(LinuxInputEvent::syn_report());
            }
            seq.push(LinuxInputEvent::new(EV_KEY, kc, 1));
            seq.push(LinuxInputEvent::syn_report());
            seq.push(LinuxInputEvent::new(EV_KEY, kc, 0));
            seq.push(LinuxInputEvent::syn_report());
            if need_shift {
                seq.push(LinuxInputEvent::new(EV_KEY, KEY_LEFTSHIFT, 0));
                seq.push(LinuxInputEvent::syn_report());
            }
            if !Self::write_events_raw(self.fd, &seq) {
                return false;
            }
        }
        true
    }

    fn release_all_modifiers_and_buttons(&mut self, release_buttons: bool) {
        use uinput_abi::{EV_KEY, LinuxInputEvent};
        let mut kbd_batch = Vec::with_capacity(24);
        for kc in [29u16, 97, 42, 54, 56, 100, 125, 126] {
            kbd_batch.push(LinuxInputEvent::new(EV_KEY, kc, 0));
        }
        if release_buttons && self.rel_held_buttons != 0 {
            for &(mask, btn_code) in &Self::MOUSE_BUTTON_MAP {
                if (self.rel_held_buttons & mask) != 0 {
                    kbd_batch.push(LinuxInputEvent::new(EV_KEY, btn_code, 0));
                }
            }
            self.rel_held_buttons = 0;
        }
        kbd_batch.push(LinuxInputEvent::syn_report());
        let _ = Self::write_events_raw(self.fd, &kbd_batch);

        if release_buttons && self.abs_held_buttons != 0 {
            let afd = self.effective_abs_fd();
            let mut abs_batch = Vec::with_capacity(6);
            for &(mask, btn_code) in &Self::MOUSE_BUTTON_MAP {
                if (self.abs_held_buttons & mask) != 0 {
                    abs_batch.push(LinuxInputEvent::new(EV_KEY, btn_code, 0));
                }
            }
            abs_batch.push(LinuxInputEvent::syn_report());
            let _ = Self::write_events_raw(afd, &abs_batch);
            self.abs_held_buttons = 0;
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxUinputInjector {
    fn drop(&mut self) {
        unsafe {
            if self.abs_fd >= 0 {
                let _ = sys_uinput::ioctl(self.abs_fd, uinput_abi::UI_DEV_DESTROY as c_ulong);
                let _ = sys_uinput::close(self.abs_fd);
                self.abs_fd = -1;
            }
            if self.fd >= 0 {
                let _ = sys_uinput::ioctl(self.fd, uinput_abi::UI_DEV_DESTROY as c_ulong);
                let _ = sys_uinput::close(self.fd);
                self.fd = -1;
            }
        }
    }
}

#[cfg(target_os = "linux")]
static LINUX_UINPUT_INJECTOR: OnceLock<Mutex<Option<LinuxUinputInjector>>> = OnceLock::new();

#[cfg(target_os = "linux")]
pub fn probe_uinput_writable_public() -> bool {
    probe_uinput_writable()
}

#[cfg(target_os = "linux")]
pub fn inject_via_root_uinput_direct(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
    wheel_clicks: (i32, i32),
) -> bool {
    try_dispatch_via_uinput(monitor, state, packet, wheel_clicks)
}

#[cfg(target_os = "linux")]
pub fn send_key_combo_root_uinput(combo: &str) -> Result<String, String> {
    send_key_combo(combo)
}

#[cfg(target_os = "linux")]
pub fn release_all_root_uinput_direct(held_buttons: u8) -> bool {
    let _ = held_buttons;
    with_existing_uinput_injector(|inj| {
        inj.release_all_modifiers_and_buttons(true);
    })
}

#[cfg(target_os = "linux")]
fn probe_uinput_writable() -> bool {
    if let Some(store) = LINUX_UINPUT_INJECTOR.get()
        && let Ok(g) = store.lock()
        && g.is_some()
    {
        return true;
    }
    if let Some(fd) = sys_uinput::open_uinput_raw_fd() {
        unsafe {
            let _ = sys_uinput::close(fd);
        }
        true
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
fn with_uinput_injector<F, R>(mut f: F) -> Option<R>
where
    F: FnMut(&mut LinuxUinputInjector) -> Result<R, ()>,
{
    let store = LINUX_UINPUT_INJECTOR.get_or_init(|| Mutex::new(None));
    let mut g = store.lock().ok()?;
    if g.is_none() {
        *g = LinuxUinputInjector::open();
    }
    if let Some(ref mut inj) = *g {
        if let Ok(val) = f(inj) {
            return Some(val);
        }
        // Recreate once if `/dev/uinput` handle became stale
        *g = LinuxUinputInjector::open();
        if let Some(ref mut inj2) = *g
            && let Ok(val) = f(inj2)
        {
            return Some(val);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn with_existing_uinput_injector<F>(f: F) -> bool
where
    F: FnOnce(&mut LinuxUinputInjector),
{
    let Some(store) = LINUX_UINPUT_INJECTOR.get() else {
        return false;
    };
    let Ok(mut g) = store.lock() else {
        return false;
    };
    if let Some(ref mut inj) = *g {
        f(inj);
        true
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
fn spawn_fire_and_forget(bin: &str, args: &[&str]) -> bool {
    if let Ok(mut child) = Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        let _ = std::thread::spawn(move || {
            let _ = child.wait();
        });
        true
    } else {
        false
    }
}

#[cfg(any(target_os = "linux", test))]
fn accumulate_pixel_wheel_axis(acc: &mut f32, delta: f32) -> i32 {
    const PIXELS_PER_WHEEL_NOTCH: f32 = 120.0;
    const MAX_WHEEL_CLICKS_PER_PACKET: i32 = 4;
    const MAX_WHEEL_ACCUM: f32 = 480.0;
    if delta.abs() < 0.01 {
        return 0;
    }
    *acc = (*acc + delta).clamp(-MAX_WHEEL_ACCUM, MAX_WHEEL_ACCUM);
    let raw_clicks = (*acc / PIXELS_PER_WHEEL_NOTCH).round() as i32;
    if raw_clicks == 0 {
        return 0;
    }
    let clicks = raw_clicks.clamp(-MAX_WHEEL_CLICKS_PER_PACKET, MAX_WHEEL_CLICKS_PER_PACKET);
    *acc -= (clicks as f32) * PIXELS_PER_WHEEL_NOTCH;
    clicks
}

#[cfg(any(target_os = "linux", test))]
fn compute_wheel_clicks_with_acc(
    acc: &mut (f32, f32),
    line_units: bool,
    dx: f32,
    dy: f32,
) -> (i32, i32) {
    if !dx.is_finite() || !dy.is_finite() {
        return (0, 0);
    }
    // KRP wire `dx < 0` means scroll RIGHT (`-WebEvent.deltaX`), whereas Linux `REL_HWHEEL > 0`
    // and X11 `Button 7` (`sx > 0`) mean scroll RIGHT -> negate `dx` across all Linux tiers.
    let eff_dx = -dx;
    if line_units {
        let vx = if eff_dx.abs() < 0.05 {
            0
        } else {
            let r = eff_dx.round().clamp(-4.0, 4.0) as i32;
            if r != 0 {
                r
            } else if eff_dx > 0.0 {
                1
            } else {
                -1
            }
        };
        let vy = if dy.abs() < 0.05 {
            0
        } else {
            let r = dy.round().clamp(-4.0, 4.0) as i32;
            if r != 0 {
                r
            } else if dy > 0.0 {
                1
            } else {
                -1
            }
        };
        return (vx, vy);
    }
    let step_x = accumulate_pixel_wheel_axis(&mut acc.0, eff_dx);
    let step_y = accumulate_pixel_wheel_axis(&mut acc.1, dy);
    (step_x, step_y)
}

#[cfg(any(target_os = "linux", test))]
pub fn compute_wheel_clicks(line_units: bool, dx: f32, dy: f32) -> (i32, i32) {
    if !dx.is_finite() || !dy.is_finite() {
        return (0, 0);
    }
    let acc_lk = LINUX_PIXEL_SCROLL_ACCUM.get_or_init(|| std::sync::Mutex::new((0.0, 0.0)));
    let Ok(mut acc) = acc_lk.lock() else {
        let eff_dx = -dx;
        if line_units {
            let mut tmp = (0.0, 0.0);
            return compute_wheel_clicks_with_acc(&mut tmp, true, dx, dy);
        }
        return (
            (eff_dx / 120.0).round().clamp(-4.0, 4.0) as i32,
            (dy / 120.0).round().clamp(-4.0, 4.0) as i32,
        );
    };
    compute_wheel_clicks_with_acc(&mut acc, line_units, dx, dy)
}

#[cfg(any(target_os = "linux", test))]
pub fn validate_linux_sys_power_state(
    power_state_raw: &str,
    power_disk_raw: Option<&str>,
    hibernate: bool,
) -> Result<(), String> {
    let has_token = |want: &str| power_state_raw.split_whitespace().any(|t| t == want);
    if hibernate {
        if !has_token("disk")
            || power_disk_raw.is_some_and(|d| d.contains("[disabled]"))
        {
            return Err(
                "CAPABILITY_UNSUPPORTED: Linux kernel /sys/power/state does not support hibernation ('disk') on this host (swap/resume may not be configured)"
                    .into(),
            );
        }
    } else if !has_token("mem") && !has_token("freeze") && !has_token("standby") {
        return Err(
            "CAPABILITY_UNSUPPORTED: Linux kernel /sys/power/state does not support system sleep ('mem'/'freeze') on this host"
                .into(),
        );
    }
    Ok(())
}

/// Best-effort release of all held keyboard modifiers on Linux hosts (`docs/11` §8.4).
pub fn release_all_modifiers() {
    #[cfg(target_os = "linux")]
    {
        if cfg!(test) {
            return;
        }
        let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
        let released_via_portal = !prelogin
            && is_wayland_session()
            && crate::linux::pipewire_capture::release_portal_modifiers_and_buttons(0);
        let released_via_uinput =
            with_existing_uinput_injector(|inj| inj.release_all_modifiers_and_buttons(false));
        let released_via_helper = !prelogin
            && (ACTIVE_CAPTURE_USING_DRM.load(Ordering::Acquire) || is_wayland_session())
            && crate::linux::helper_ipc::is_helper_connected_or_available()
            && crate::linux::helper_ipc::helper_release_all(0);
        let released_via_xtest = if is_wayland_session()
            && (released_via_portal || released_via_uinput || released_via_helper)
        {
            true
        } else {
            with_xtest_conn(|conn| {
                let (_, had_err) = conn.x11.with_error_trap(|| unsafe {
                    for ks in [
                        0xFFE3u32, // Control_L
                        0xFFE4,    // Control_R
                        0xFFE1,    // Shift_L
                        0xFFE2,    // Shift_R
                        0xFFE9,    // Alt_L
                        0xFFEA,    // Alt_R
                        0xFE03,    // ISO_Level3_Shift
                        0xFFEB,    // Super_L
                        0xFFEC,    // Super_R
                    ] {
                        if let Some(kc) = conn.resolve_keycode(ks) {
                            let _ = (conn.xtst.fake_key)(conn.dpy, kc, 0, 0);
                        }
                    }
                    let _ = (conn.x11.flush)(conn.dpy);
                });
                if had_err { Err(()) } else { Ok(()) }
            })
            .is_some()
        };

        if !released_via_portal && !released_via_uinput && !released_via_helper && !released_via_xtest
        {
            if !is_wayland_session() && has_x11_env() && command_exists("xdotool") {
                let _ = spawn_fire_and_forget(
                    "xdotool",
                    &[
                        "keyup",
                        "Control_L",
                        "Control_R",
                        "Shift_L",
                        "Shift_R",
                        "Alt_L",
                        "Alt_R",
                        "Super_L",
                        "Super_R",
                    ],
                );
            } else if command_exists("ydotool") {
                let _ = spawn_fire_and_forget(
                    "ydotool",
                    &[
                        "key", "29:0", "97:0", "42:0", "54:0", "56:0", "100:0", "125:0", "126:0",
                    ],
                );
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn dispatch_input_cli_fallback(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
    precomputed_wheel: Option<(i32, i32)>,
) -> Result<(), String> {
    let has_xdotool = has_x11_env() && command_exists("xdotool");
    let has_ydotool = command_exists("ydotool");
    if !has_xdotool && !has_ydotool {
        let hint = build_linux_permission_hint(permission_status().screen_capture_granted, false)
            .unwrap_or_else(|| {
                "Linux desktop GUI input injection unavailable; authorize Wayland RemoteDesktop Portal, install libxtst6 (X11), or install the optional isolated systemd Root DRM pre-login service".into()
            });
        return Err(format!("CAPABILITY_UNSUPPORTED: {hint}"));
    }
    let use_xdotool = has_xdotool && (!is_wayland_session() || !has_ydotool);

    match packet {
        KrpInputPacket::PointerMouse {
            relative,
            buttons,
            x_or_dx,
            y_or_dy,
        } => {
            if *relative {
                if use_xdotool {
                    let dx_s = x_or_dx.to_string();
                    let dy_s = y_or_dy.to_string();
                    let _ = spawn_fire_and_forget(
                        "xdotool",
                        &["mousemove_relative", "--", &dx_s, &dy_s],
                    );
                } else {
                    let dx_s = x_or_dx.to_string();
                    let dy_s = y_or_dy.to_string();
                    let _ = spawn_fire_and_forget("ydotool", &["mousemove", "--", "-x", &dx_s, "-y", &dy_s]);
                }
            } else {
                let (gx, gy) = super::map_pointer_to_monitor(monitor, *x_or_dx, *y_or_dy);
                state.last_abs_x = gx;
                state.last_abs_y = gy;
                state.seeded_abs = true;
                let px_s = (gx.round() as i32).to_string();
                let py_s = (gy.round() as i32).to_string();
                if use_xdotool {
                    let _ = spawn_fire_and_forget("xdotool", &["mousemove", "--", &px_s, &py_s]);
                } else {
                    let _ = spawn_fire_and_forget(
                        "ydotool",
                        &["mousemove", "--absolute", "-x", &px_s, "-y", &py_s],
                    );
                }
            }
            let changed = state.last_buttons ^ *buttons;
            state.last_buttons = *buttons;
            for (mask, x11_btn, ydo_code) in [
                (0x01u8, "1", ("0x40", "0x80")),
                (0x02, "3", ("0x41", "0x81")),
                (0x04, "2", ("0x42", "0x82")),
                (0x08, "8", ("0x43", "0x83")),
                (0x10, "9", ("0x44", "0x84")),
            ] {
                if (changed & mask) != 0 {
                    let down = (*buttons & mask) != 0;
                    if use_xdotool {
                        let op = if down { "mousedown" } else { "mouseup" };
                        let _ = spawn_fire_and_forget("xdotool", &[op, x11_btn]);
                    } else {
                        let code = if down { ydo_code.0 } else { ydo_code.1 };
                        let _ = spawn_fire_and_forget("ydotool", &["click", code]);
                    }
                }
            }
            Ok(())
        }
        KrpInputPacket::WheelScroll {
            line_units,
            dx,
            dy,
            ..
        } => {
            let (sx, sy) = precomputed_wheel.unwrap_or_else(|| compute_wheel_clicks(*line_units, *dx, *dy));
            if use_xdotool {
                if sy != 0 {
                    let btn = if sy > 0 { "4" } else { "5" };
                    let cnt = sy.abs().to_string();
                    let _ = spawn_fire_and_forget("xdotool", &["click", "--repeat", &cnt, btn]);
                }
                if sx != 0 {
                    let btn = if sx > 0 { "7" } else { "6" };
                    let cnt = sx.abs().to_string();
                    let _ = spawn_fire_and_forget("xdotool", &["click", "--repeat", &cnt, btn]);
                }
            } else if sy != 0 || sx != 0 {
                let wx = sx.to_string();
                let wy = sy.to_string();
                let _ = spawn_fire_and_forget("ydotool", &["mousemove", "-w", "--", "-x", &wx, "-y", &wy]);
            }
            Ok(())
        }
        KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed,
            ..
        } => {
            if use_xdotool {
                if let Some(ks) = hid_usage_to_x11_keysym(*usb_hid_usage) {
                    let sym_hex = format!("0x{ks:04x}");
                    let op = if *pressed { "keydown" } else { "keyup" };
                    let _ = spawn_fire_and_forget("xdotool", &[op, &sym_hex]);
                }
            } else if let Some(ev_kc) = hid_usage_to_linux_evdev_keycode(*usb_hid_usage) {
                let spec = format!("{ev_kc}:{}", u8::from(*pressed));
                let _ = spawn_fire_and_forget("ydotool", &["key", &spec]);
            }
            Ok(())
        }
        KrpInputPacket::TextCommit(text) => {
            if !is_wayland_session() && use_xdotool {
                let _ = run_command_stdout_bounded(
                    "xdotool",
                    &["type", "--clearmodifiers", "--delay", "0", "--", text],
                    Duration::from_millis(1500),
                    1024,
                );
            } else if has_wayland_env() && command_exists("wtype") {
                let _ = run_command_stdout_bounded(
                    "wtype",
                    &["--", text],
                    Duration::from_millis(1500),
                    1024,
                );
            } else if has_ydotool {
                let _ = spawn_fire_and_forget("ydotool", &["type", "--", text]);
            } else if use_xdotool {
                let _ = run_command_stdout_bounded(
                    "xdotool",
                    &["type", "--clearmodifiers", "--delay", "0", "--", text],
                    Duration::from_millis(1500),
                    1024,
                );
            }
            Ok(())
        }
        KrpInputPacket::NavAction(code) => {
            if matches!(code, NavActionCode::LockScreen) {
                let _ = send_key_combo("lock_screen");
            }
            Ok(())
        }
        KrpInputPacket::Multitouch { normalized, slots } => {
            if let Some(synthetic) =
                super::translate_desktop_multitouch_packet(monitor, state, *normalized, slots)
            {
                return dispatch_input_cli_fallback(monitor, state, &synthetic, None);
            }
            Ok(())
        }
        KrpInputPacket::Gamepad { .. }
        | KrpInputPacket::TrackpadGesture { .. }
        | KrpInputPacket::TargetBind { .. }
        | KrpInputPacket::ReleaseAll => Ok(()),
    }
}

/// A portal session may capture only one screen; the uinput device still spans
/// every niri output. Identify the captured monitor before converting to EV_ABS.
#[cfg(any(target_os = "linux", test))]
fn niri_uinput_target<'a>(
    monitor: &'a DesktopMonitorInfo,
    outputs: &'a [DesktopMonitorInfo],
) -> Option<&'a DesktopMonitorInfo> {
    if outputs.is_empty() {
        return None;
    }
    if monitor.id == super::ALL_MONITORS_TARGET_ID {
        // Retain the selected canvas bounds; the mapping denominator spans all outputs.
        return Some(monitor);
    }
    let connector = extract_connector_from_monitor_name(&monitor.name);
    if let Some(output) = outputs.iter().find(|m| {
        (monitor.name.contains(" [niri]") && m.native_id == monitor.native_id)
            || connector.is_some_and(|name| extract_connector_from_monitor_name(&m.name) == Some(name))
    }) {
        return Some(output);
    }
    let mut matches = outputs.iter().filter(|m| {
        (m.origin_x, m.origin_y, m.width, m.height)
            == (monitor.origin_x, monitor.origin_y, monitor.width, monitor.height)
    });
    let first = matches.next()?;
    if matches.next().is_some() { None } else { Some(first) }
}

#[cfg(target_os = "linux")]
fn try_dispatch_via_uinput(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
    wheel_clicks: (i32, i32),
) -> bool {
    match packet {
        KrpInputPacket::PointerMouse {
            relative,
            buttons,
            x_or_dx,
            y_or_dy,
        } => {
            let cur_btns = *buttons;
            if *relative {
                let ok = with_uinput_injector(|inj| {
                    if inj.inject_pointer_rel(*x_or_dx, *y_or_dy, cur_btns) {
                        Ok(())
                    } else {
                        Err(())
                    }
                })
                .is_some();
                if ok {
                    state.last_buttons = cur_btns;
                }
                ok
            } else {
                let compositor = if is_wayland_session()
                    && !crate::linux_service::is_linux_prelogin_service_mode()
                {
                    niri_logical_monitors()
                } else {
                    Vec::new()
                };
                let fallback;
                let (target, outputs) = if let Some(target) = niri_uinput_target(monitor, &compositor) {
                    (target, compositor.as_slice())
                } else {
                    fallback = list_monitors();
                    (monitor, fallback.as_slice())
                };
                let (abs_x, abs_y) =
                    map_monitor_point_to_uinput_abs(target, outputs, *x_or_dx, *y_or_dy);
                let (dodge_gx, dodge_gy) =
                    super::map_pointer_to_monitor(target, *x_or_dx, *y_or_dy);
                fire_linux_host_guard_dodge_hook(
                    dodge_gx.round() as i32,
                    dodge_gy.round() as i32,
                );
                let ok = with_uinput_injector(|inj| {
                    if inj.inject_pointer_abs(abs_x, abs_y, cur_btns) {
                        Ok(())
                    } else {
                        Err(())
                    }
                })
                .is_some();
                if ok {
                    let (gx, gy) = super::map_pointer_to_monitor(target, *x_or_dx, *y_or_dy);
                    state.last_abs_x = gx;
                    state.last_abs_y = gy;
                    state.seeded_abs = true;
                    state.last_buttons = cur_btns;
                }
                ok
            }
        }
        KrpInputPacket::WheelScroll { .. } => {
            let (sx, sy) = wheel_clicks;
            if sx == 0 && sy == 0 {
                return true;
            }
            with_uinput_injector(|inj| {
                if inj.inject_wheel(sx, sy) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some()
        }
        KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed,
            modifiers,
            ..
        } => {
            let Some(ev_kc) = hid_usage_to_linux_evdev_keycode(*usb_hid_usage) else {
                return true;
            };
            let transient_mask = if *pressed && !(0xE0..=0xE7).contains(usb_hid_usage) {
                *modifiers & !state.held_modifier_mask
            } else {
                0
            };
            with_uinput_injector(|inj| {
                if transient_mask != 0 {
                    use uinput_abi::{EV_KEY, LinuxInputEvent};
                    const EV_MODS: [(u8, u16); 8] = [
                        (0x01, 29),
                        (0x02, 42),
                        (0x04, 56),
                        (0x08, 125),
                        (0x10, 97),
                        (0x20, 54),
                        (0x40, 100),
                        (0x80, 126),
                    ];
                    let mut active = Vec::with_capacity(4);
                    for &(bit, mk) in &EV_MODS {
                        if (transient_mask & bit) != 0 {
                            active.push(mk);
                        }
                    }
                    let mut seq = Vec::with_capacity((active.len() * 2 + 1) * 2);
                    for &mk in &active {
                        seq.push(LinuxInputEvent::new(EV_KEY, mk, 1));
                        seq.push(LinuxInputEvent::syn_report());
                    }
                    seq.push(LinuxInputEvent::new(EV_KEY, ev_kc, 1));
                    seq.push(LinuxInputEvent::syn_report());
                    for &mk in active.iter().rev() {
                        seq.push(LinuxInputEvent::new(EV_KEY, mk, 0));
                        seq.push(LinuxInputEvent::syn_report());
                    }
                    if LinuxUinputInjector::write_events_raw(inj.fd, &seq) {
                        Ok(())
                    } else {
                        Err(())
                    }
                } else if inj.inject_key(ev_kc, *pressed) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some()
        }
        KrpInputPacket::TextCommit(text) => {
            if text.is_empty() {
                return true;
            }
            if text.chars().all(|c| ascii_char_to_linux_evdev(c).is_some()) {
                let ok = with_uinput_injector(|inj| {
                    if inj.inject_ascii_text(text) {
                        Ok(())
                    } else {
                        Err(())
                    }
                })
                .is_some();
                if ok {
                    return true;
                }
            }
            if has_wayland_env()
                && command_exists("wtype")
                && run_command_stdout_bounded(
                    "wtype",
                    &["--", text],
                    Duration::from_millis(1500),
                    1024,
                )
                .is_some()
            {
                return true;
            }
            // Non-ASCII UTF-8 text via clipboard stage + uinput Ctrl+V (`KEY_LEFTCTRL=29`, `KEY_V=47`)
            set_clipboard(text).is_ok()
                && with_uinput_injector(|inj| {
                    if inj.tap_combo_evdev(&[29], Some(47)) {
                        Ok(())
                    } else {
                        Err(())
                    }
                })
                .is_some()
        }
        KrpInputPacket::NavAction(code) => match code {
            NavActionCode::LockScreen => {
                let _ = send_key_combo("lock_screen");
                true
            }
            NavActionCode::WakeScreen => {
                let _ = send_key_combo("wake_screen");
                true
            }
            NavActionCode::Back => with_uinput_injector(|inj| {
                if inj.tap_combo_evdev(&[], Some(1)) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some(),
            NavActionCode::VolumeUp => with_uinput_injector(|inj| {
                if inj.tap_combo_evdev(&[], Some(115)) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some(),
            NavActionCode::VolumeDown => with_uinput_injector(|inj| {
                if inj.tap_combo_evdev(&[], Some(114)) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some(),
            _ => true,
        },
        KrpInputPacket::Gamepad { .. }
        | KrpInputPacket::Multitouch { .. }
        | KrpInputPacket::TrackpadGesture { .. }
        | KrpInputPacket::TargetBind { .. }
        | KrpInputPacket::ReleaseAll => true,
    }
}

#[cfg(target_os = "linux")]
fn try_dispatch_via_xtest(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
    wheel_clicks: (i32, i32),
) -> bool {
    match packet {
        KrpInputPacket::PointerMouse {
            relative,
            buttons,
            x_or_dx,
            y_or_dy,
        } => {
            let prev_btns = state.last_buttons;
            let cur_btns = *buttons;
            let changed = prev_btns ^ cur_btns;
            let ok = with_xtest_conn(|conn| {
                if *relative {
                    if !state.seeded_abs && state.last_abs_x == 0.0 && state.last_abs_y == 0.0 {
                        let (sx, sy) = conn.query_pointer_pos().unwrap_or((
                            f64::from(monitor.origin_x) + f64::from(monitor.width) * 0.5,
                            f64::from(monitor.origin_y) + f64::from(monitor.height) * 0.5,
                        ));
                        state.last_abs_x = sx;
                        state.last_abs_y = sy;
                        state.seeded_abs = true;
                    }
                    state.last_abs_x = (state.last_abs_x + f64::from(*x_or_dx)).clamp(
                        f64::from(monitor.origin_x),
                        f64::from(monitor.origin_x)
                            + f64::from(monitor.width.saturating_sub(1).max(1)),
                    );
                    state.last_abs_y = (state.last_abs_y + f64::from(*y_or_dy)).clamp(
                        f64::from(monitor.origin_y),
                        f64::from(monitor.origin_y)
                            + f64::from(monitor.height.saturating_sub(1).max(1)),
                    );
                } else {
                    let (gx, gy) = super::map_pointer_to_monitor(monitor, *x_or_dx, *y_or_dy);
                    state.last_abs_x = gx;
                    state.last_abs_y = gy;
                    state.seeded_abs = true;
                }
                let px = state.last_abs_x.round() as c_int;
                let py = state.last_abs_y.round() as c_int;
                fire_linux_host_guard_dodge_hook(px, py);
                let (_, had_err) = conn.x11.with_error_trap(|| unsafe {
                    if *relative {
                        if *x_or_dx != 0 || *y_or_dy != 0 {
                            let _ = (conn.xtst.fake_rel_motion)(
                                conn.dpy,
                                *x_or_dx as c_int,
                                *y_or_dy as c_int,
                                0,
                            );
                        }
                    } else {
                        // `screen = -1` targets global RandR/Xinerama root coordinates across all monitors.
                        let _ = (conn.xtst.fake_motion)(conn.dpy, -1, px, py, 0);
                    }
                    for (mask, btn) in [
                        (0x01u8, 1u32), // Left
                        (0x02, 3),      // Right
                        (0x04, 2),      // Middle
                        (0x08, 8),      // Back
                        (0x10, 9),      // Forward
                    ] {
                        if (changed & mask) != 0 {
                            let is_press = c_int::from((cur_btns & mask) != 0);
                            let _ = (conn.xtst.fake_button)(conn.dpy, btn, is_press, 0);
                        }
                    }
                    let _ = (conn.x11.flush)(conn.dpy);
                });
                if had_err { Err(()) } else { Ok(()) }
            })
            .is_some();
            if ok {
                state.last_buttons = cur_btns;
            }
            ok
        }
        KrpInputPacket::WheelScroll { .. } => {
            let (sx, sy) = wheel_clicks;
            if sx == 0 && sy == 0 {
                return true;
            }
            with_xtest_conn(|conn| {
                let (_, had_err) = conn.x11.with_error_trap(|| unsafe {
                    if sy != 0 {
                        let btn: c_uint = if sy > 0 { 4 } else { 5 };
                        for _ in 0..sy.unsigned_abs() {
                            let _ = (conn.xtst.fake_button)(conn.dpy, btn, 1, 0);
                            let _ = (conn.xtst.fake_button)(conn.dpy, btn, 0, 0);
                        }
                    }
                    if sx != 0 {
                        let btn: c_uint = if sx > 0 { 7 } else { 6 };
                        for _ in 0..sx.unsigned_abs() {
                            let _ = (conn.xtst.fake_button)(conn.dpy, btn, 1, 0);
                            let _ = (conn.xtst.fake_button)(conn.dpy, btn, 0, 0);
                        }
                    }
                    let _ = (conn.x11.flush)(conn.dpy);
                });
                if had_err { Err(()) } else { Ok(()) }
            })
            .is_some()
        }
        KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed,
            modifiers,
            ..
        } => {
            let Some(keysym) = hid_usage_to_x11_keysym(*usb_hid_usage) else {
                return true;
            };
            let transient_mask = if *pressed && !(0xE0..=0xE7).contains(usb_hid_usage) {
                *modifiers & !state.held_modifier_mask
            } else {
                0
            };
            with_xtest_conn(|conn| {
                if transient_mask != 0 {
                    const X11_MODS: [(u8, u32); 8] = [
                        (0x01, 0xFFE3),
                        (0x02, 0xFFE1),
                        (0x04, 0xFFE9),
                        (0x08, 0xFFEB),
                        (0x10, 0xFFE4),
                        (0x20, 0xFFE2),
                        (0x40, 0xFFEA),
                        (0x80, 0xFFEC),
                    ];
                    let mut mod_kcs = Vec::with_capacity(4);
                    for &(bit, ks) in &X11_MODS {
                        if (transient_mask & bit) != 0
                            && let Some(kc) = conn.resolve_keycode(ks)
                        {
                            mod_kcs.push(kc);
                        }
                    }
                    let Some(main_kc) = conn.resolve_keycode(keysym) else {
                        return Err(());
                    };
                    let (_, had_err) = conn.x11.with_error_trap(|| unsafe {
                        for &kc in &mod_kcs {
                            let _ = (conn.xtst.fake_key)(conn.dpy, kc, 1, 0);
                        }
                        let _ = (conn.xtst.fake_key)(conn.dpy, main_kc, 1, 0);
                        for &kc in mod_kcs.iter().rev() {
                            let _ = (conn.xtst.fake_key)(conn.dpy, kc, 0, 0);
                        }
                        let _ = (conn.x11.flush)(conn.dpy);
                    });
                    if had_err { Err(()) } else { Ok(()) }
                } else if conn.send_key_sym(keysym, *pressed) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some()
        }
        KrpInputPacket::TextCommit(text) => {
            if text.is_empty() {
                return true;
            }
            let all_ascii_typable = text.chars().all(|c| ascii_char_to_x11_keysym(c).is_some());
            if all_ascii_typable {
                let ok = with_xtest_conn(|conn| {
                    let shift_kc = conn.resolve_keycode(0xFFE1);
                    let (_, had_err) = conn.x11.with_error_trap(|| unsafe {
                        let mut chars = text.chars().peekable();
                        while let Some(ch) = chars.next() {
                            if ch == '\r' && chars.peek() == Some(&'\n') {
                                let _ = chars.next();
                            }
                            if let Some((ks, need_shift)) = ascii_char_to_x11_keysym(ch)
                                && let Some(kc) = conn.resolve_keycode(ks)
                            {
                                if need_shift && let Some(skc) = shift_kc {
                                    let _ = (conn.xtst.fake_key)(conn.dpy, skc, 1, 0);
                                }
                                let _ = (conn.xtst.fake_key)(conn.dpy, kc, 1, 0);
                                let _ = (conn.xtst.fake_key)(conn.dpy, kc, 0, 0);
                                if need_shift && let Some(skc) = shift_kc {
                                    let _ = (conn.xtst.fake_key)(conn.dpy, skc, 0, 0);
                                }
                            }
                        }
                        let _ = (conn.x11.flush)(conn.dpy);
                    });
                    if had_err { Err(()) } else { Ok(()) }
                })
                .is_some();
                if ok {
                    return true;
                }
            } else if has_x11_env()
                && command_exists("xdotool")
                && run_command_stdout_bounded(
                    "xdotool",
                    &["type", "--clearmodifiers", "--delay", "0", "--", text],
                    Duration::from_millis(1500),
                    1024,
                )
                .is_some()
            {
                return true;
            }
            // Unicode fallback when xdotool is absent: stage into clipboard and paste Ctrl+V
            set_clipboard(text).is_ok()
                && with_xtest_conn(|conn| {
                    if conn.tap_combo_keysyms(&[0xFFE3], 0x0076) {
                        Ok(())
                    } else {
                        Err(())
                    }
                })
                .is_some()
        }
        KrpInputPacket::NavAction(code) => match code {
            NavActionCode::LockScreen => {
                let _ = send_key_combo("lock_screen");
                true
            }
            NavActionCode::WakeScreen => {
                let _ = send_key_combo("wake_screen");
                true
            }
            NavActionCode::Back => with_xtest_conn(|conn| {
                if conn.tap_combo_keysyms(&[], 0xFF1B) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some(),
            NavActionCode::VolumeUp => with_xtest_conn(|conn| {
                if conn.tap_combo_keysyms(&[], 0x1008_FF13) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some(),
            NavActionCode::VolumeDown => with_xtest_conn(|conn| {
                if conn.tap_combo_keysyms(&[], 0x1008_FF11) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some(),
            _ => true,
        },
        KrpInputPacket::Gamepad { .. }
        | KrpInputPacket::Multitouch { .. }
        | KrpInputPacket::TrackpadGesture { .. }
        | KrpInputPacket::TargetBind { .. }
        | KrpInputPacket::ReleaseAll => true,
    }
}

pub fn dispatch_input(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
) -> Result<(), String> {
    if matches!(packet, KrpInputPacket::ReleaseAll) {
        let held_btns = state.last_buttons;
        state.last_buttons = 0;
        state.multitouch_down = false;
        state.held_modifier_mask = 0;
        state.fn_globe_held = false;
        state.pinch_zoom_accum = 0.0;
        #[cfg(target_os = "linux")]
        if !cfg!(test) {
            let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
            if !prelogin && is_wayland_session() {
                let _ = crate::linux::pipewire_capture::release_portal_modifiers_and_buttons(
                    held_btns,
                );
            }
            let _ = with_existing_uinput_injector(|inj| {
                inj.release_all_modifiers_and_buttons(true);
            });
            if !prelogin && crate::linux::helper_ipc::is_helper_connected_or_available() {
                let _ = crate::linux::helper_ipc::helper_release_all(held_btns);
            }
        }
        release_all_modifiers();
        #[cfg(target_os = "linux")]
        if held_btns != 0 && !cfg!(test) {
            let _ = with_xtest_conn(|conn| {
                let (_, had_err) = conn.x11.with_error_trap(|| unsafe {
                    for (mask, btn) in [
                        (0x01u8, 1u32),
                        (0x02, 3),
                        (0x04, 2),
                        (0x08, 8),
                        (0x10, 9),
                    ] {
                        if (held_btns & mask) != 0 {
                            let _ = (conn.xtst.fake_button)(conn.dpy, btn, 0, 0);
                        }
                    }
                    let _ = (conn.x11.flush)(conn.dpy);
                });
                if had_err { Err(()) } else { Ok(()) }
            });
        }
        #[cfg(not(target_os = "linux"))]
        let _ = (monitor, held_btns);
        return Ok(());
    }

    #[cfg(target_os = "linux")]
    {
        let live_all;
        let monitor = if !cfg!(test)
            && monitor.id == super::ALL_MONITORS_TARGET_ID
            && let Some(vb) = super::compute_virtual_desktop_bounds(&list_monitors())
        {
            live_all = vb;
            &live_all
        } else {
            monitor
        };
        if let KrpInputPacket::Multitouch { normalized, slots } = packet {
            if let Some(synthetic) =
                super::translate_desktop_multitouch_packet(monitor, state, *normalized, slots)
            {
                return dispatch_input(monitor, state, &synthetic);
            }
            return Ok(());
        }

        let reconciled_packet: Option<KrpInputPacket> = if let KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed,
            modifiers,
            lock_flags,
        } = packet
        {
            let (stale_mods, effective_mods) = super::reconcile_held_modifier_mask(
                &mut state.held_modifier_mask,
                *usb_hid_usage,
                *pressed,
                *modifiers,
            );
            for stale_hid in stale_mods {
                let release_pkt = KrpInputPacket::HidKey {
                    usb_hid_usage: stale_hid,
                    pressed: false,
                    modifiers: effective_mods,
                    lock_flags: 0,
                };
                if is_wayland_session() {
                    if !(crate::linux::pipewire_capture::try_dispatch_portal_input(
                        monitor,
                        state,
                        &release_pkt,
                        (0, 0),
                    ) || try_dispatch_via_uinput(monitor, state, &release_pkt, (0, 0))
                        || (crate::linux::helper_ipc::is_helper_connected_or_available()
                            && crate::linux::helper_ipc::helper_inject_uinput(
                                monitor,
                                &release_pkt,
                                (0, 0),
                            )))
                    {
                        let _ = try_dispatch_via_xtest(monitor, state, &release_pkt, (0, 0));
                    }
                } else if !try_dispatch_via_xtest(monitor, state, &release_pkt, (0, 0)) {
                    let _ = try_dispatch_via_uinput(monitor, state, &release_pkt, (0, 0));
                }
            }
            Some(KrpInputPacket::HidKey {
                usb_hid_usage: *usb_hid_usage,
                pressed: *pressed,
                modifiers: effective_mods,
                lock_flags: *lock_flags,
            })
        } else {
            None
        };
        let packet = reconciled_packet.as_ref().unwrap_or(packet);

        if let KrpInputPacket::TrackpadGesture {
            kind,
            phase,
            value,
            ..
        } = packet
        {
            use kuku_proto::{TrackpadGestureKind, TrackpadGesturePhase};
            match kind {
                TrackpadGestureKind::Magnify => {
                    match phase {
                        TrackpadGesturePhase::Began => {
                            state.pinch_zoom_accum = *value;
                        }
                        TrackpadGesturePhase::Changed
                        | TrackpadGesturePhase::None
                        | TrackpadGesturePhase::Ended
                        | TrackpadGesturePhase::Cancelled => {
                            state.pinch_zoom_accum += *value;
                        }
                        TrackpadGesturePhase::MayBegin => {}
                    }
                    if state.pinch_zoom_accum.abs() >= 0.04 {
                        let steps =
                            (state.pinch_zoom_accum * 10.0).round().clamp(-5.0, 5.0) as i32;
                        state.pinch_zoom_accum = 0.0;
                        if steps != 0 {
                            let chord = if steps > 0 { "ctrl+=" } else { "ctrl+-" };
                            for _ in 0..steps.unsigned_abs() {
                                let _ = send_key_combo(chord);
                            }
                        }
                    }
                    if matches!(
                        phase,
                        TrackpadGesturePhase::Ended | TrackpadGesturePhase::Cancelled
                    ) {
                        state.pinch_zoom_accum = 0.0;
                    }
                }
                TrackpadGestureKind::Rotate => {}
                TrackpadGestureKind::SmartMagnify => {
                    let _ = send_key_combo("ctrl+0");
                }
                TrackpadGestureKind::SwipeNav => {
                    if *value < -0.05 {
                        let _ = send_key_combo("alt+left");
                    } else if *value > 0.05 {
                        let _ = send_key_combo("alt+right");
                    }
                }
                TrackpadGestureKind::MissionControl
                | TrackpadGestureKind::AppExpose
                | TrackpadGestureKind::Launchpad => {
                    let _ = send_key_combo("mission_control");
                }
                TrackpadGestureKind::SwitchSpace => {
                    if *value < -0.05 {
                        let _ = send_key_combo("space_left");
                    } else if *value > 0.05 {
                        let _ = send_key_combo("space_right");
                    }
                }
                TrackpadGestureKind::ShowDesktop => {
                    let _ = send_key_combo("show_desktop");
                }
                TrackpadGestureKind::LookupQuickLook => {
                    let _ = send_key_combo("space");
                }
            }
            return Ok(());
        }

        let wheel_clicks = match packet {
            KrpInputPacket::WheelScroll {
                line_units,
                dx,
                dy,
                ..
            } => {
                let clicks = compute_wheel_clicks(*line_units, *dx, *dy);
                if clicks == (0, 0) {
                    return Ok(());
                }
                clicks
            }
            _ => (0, 0),
        };

        // Session-aware input tiering:
        // - Pre-login Root service: direct root `/dev/uinput`.
        // - Wayland (`XDG_SESSION_TYPE == "wayland"` or pure `WAYLAND_DISPLAY`):
        //     If DRM capture is active (lockscreen / Prefer DRM): Helper IPC `uinput` -> `/dev/uinput`.
        //     Otherwise: Tier 1a/1b `Portal (EIS -> Notify*)` -> Tier 2 `/dev/uinput` / Helper IPC
        //     -> Tier 3 `ydotool`/`wtype` CLI -> Tier 4 XWayland `libXtst`.
        // - Pure X11 (`XDG_SESSION_TYPE != "wayland"`):
        //     Tier 1 `libXtst` -> Tier 2 `/dev/uinput` / Helper IPC -> Tier 3 `xdotool`/`ydotool`.
        if crate::linux_service::is_linux_prelogin_service_mode() {
            if try_dispatch_via_uinput(monitor, state, packet, wheel_clicks) {
                return Ok(());
            }
            return Err("root uinput injector unavailable".into());
        }

        if is_wayland_session() {
            let drm_active = ACTIVE_CAPTURE_USING_DRM.load(Ordering::Acquire)
                || super::is_linux_prefer_drm_capture();
            if drm_active {
                if crate::linux::helper_ipc::is_helper_connected_or_available()
                    && crate::linux::helper_ipc::helper_inject_uinput(monitor, packet, wheel_clicks)
                {
                    return Ok(());
                }
                if try_dispatch_via_uinput(monitor, state, packet, wheel_clicks) {
                    return Ok(());
                }
            } else {
                if crate::linux::pipewire_capture::try_dispatch_portal_input(
                    monitor,
                    state,
                    packet,
                    wheel_clicks,
                ) {
                    return Ok(());
                }
                if try_dispatch_via_uinput(monitor, state, packet, wheel_clicks) {
                    return Ok(());
                }
                if crate::linux::helper_ipc::is_helper_connected_or_available()
                    && crate::linux::helper_ipc::helper_inject_uinput(monitor, packet, wheel_clicks)
                {
                    return Ok(());
                }
            }
            if command_exists("ydotool")
                || (matches!(packet, KrpInputPacket::TextCommit(_)) && command_exists("wtype"))
            {
                return dispatch_input_cli_fallback(monitor, state, packet, Some(wheel_clicks));
            }
            if try_dispatch_via_xtest(monitor, state, packet, wheel_clicks) {
                return Ok(());
            }
            dispatch_input_cli_fallback(monitor, state, packet, Some(wheel_clicks))
        } else {
            if try_dispatch_via_xtest(monitor, state, packet, wheel_clicks) {
                return Ok(());
            }
            if try_dispatch_via_uinput(monitor, state, packet, wheel_clicks) {
                return Ok(());
            }
            if crate::linux::helper_ipc::is_helper_connected_or_available()
                && crate::linux::helper_ipc::helper_inject_uinput(monitor, packet, wheel_clicks)
            {
                return Ok(());
            }
            dispatch_input_cli_fallback(monitor, state, packet, Some(wheel_clicks))
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (monitor, state, packet);
        Err("CAPABILITY_UNSUPPORTED: desktop GUI input injection is unavailable on this target".into())
    }
}

#[cfg(target_os = "linux")]
std::thread_local! {
    static ACTIVE_KEY_COMBO: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

#[cfg(target_os = "linux")]
struct ActiveKeyComboGuard(Option<String>);

#[cfg(target_os = "linux")]
impl ActiveKeyComboGuard {
    fn push(combo: &str) -> Self {
        let prev = ACTIVE_KEY_COMBO.with(|c| c.replace(Some(combo.to_owned())));
        Self(prev)
    }
}

#[cfg(target_os = "linux")]
impl Drop for ActiveKeyComboGuard {
    fn drop(&mut self) {
        let prev = self.0.take();
        ACTIVE_KEY_COMBO.with(|c| {
            let _ = c.replace(prev);
        });
    }
}

#[cfg(target_os = "linux")]
fn try_portal_ydo_sequence_with_unwind(ydo_keys: &[&str]) -> bool {
    if ydo_keys.is_empty() {
        return false;
    }
    let mut parsed = Vec::with_capacity(ydo_keys.len());
    for &spec in ydo_keys {
        let Some((kc_s, st_s)) = spec.split_once(':') else {
            return false;
        };
        let (Ok(kc), Ok(st)) = (kc_s.parse::<u16>(), st_s.parse::<i32>()) else {
            return false;
        };
        parsed.push((kc, st != 0));
    }
    let mut held: Vec<u16> = Vec::with_capacity(4);
    for (kc, down) in parsed {
        if !crate::linux::pipewire_capture::try_portal_key_evdev(kc, down) {
            for &pk in held.iter().rev() {
                let _ = crate::linux::pipewire_capture::try_portal_key_evdev(pk, false);
            }
            return false;
        }
        if down {
            held.push(kc);
        } else if let Some(pos) = held.iter().rposition(|&x| x == kc) {
            held.remove(pos);
        }
    }
    true
}

#[cfg(target_os = "linux")]
fn inject_combo_with_fallback(
    mods_x11: &[u32],
    main_x11: Option<u32>,
    xdo_combo: &str,
    ydo_keys: &[&str],
) -> Result<(), String> {
    let try_xtest = || {
        with_xtest_conn(|conn| {
            let ok = if let Some(main_ks) = main_x11 {
                conn.tap_combo_keysyms(mods_x11, main_ks)
            } else if let Some(&solo) = mods_x11.first() {
                conn.tap_combo_keysyms(&[], solo)
            } else {
                false
            };
            if ok { Ok(()) } else { Err(()) }
        })
        .is_some()
    };
    let try_uinput = || {
        !ydo_keys.is_empty()
            && with_uinput_injector(|inj| {
                if inj.exec_ydo_spec_sequence(ydo_keys) {
                    Ok(())
                } else {
                    Err(())
                }
            })
            .is_some()
    };
    let try_helper_combo = || {
        if crate::linux_service::is_linux_prelogin_service_mode()
            || !crate::linux::helper_ipc::is_helper_connected_or_available()
        {
            return false;
        }
        let combo_opt = ACTIVE_KEY_COMBO.with(|c| c.borrow().clone());
        combo_opt
            .as_deref()
            .is_some_and(|c| crate::linux::helper_ipc::helper_send_key_combo(c).is_ok())
    };

    if is_wayland_session() {
        if try_uinput() {
            return Ok(());
        }
        if !crate::linux_service::is_linux_prelogin_service_mode()
            && try_portal_ydo_sequence_with_unwind(ydo_keys)
        {
            return Ok(());
        }
        if try_helper_combo() {
            return Ok(());
        }
        if command_exists("ydotool") && !ydo_keys.is_empty() {
            let mut args = Vec::with_capacity(1 + ydo_keys.len());
            args.push("key");
            args.extend_from_slice(ydo_keys);
            if spawn_fire_and_forget("ydotool", &args) {
                return Ok(());
            }
        }
        if try_xtest() {
            return Ok(());
        }
        if has_x11_env()
            && command_exists("xdotool")
            && spawn_fire_and_forget("xdotool", &["key", xdo_combo])
        {
            return Ok(());
        }
    } else {
        if try_xtest() {
            return Ok(());
        }
        if try_uinput() {
            return Ok(());
        }
        if try_helper_combo() {
            return Ok(());
        }
        if has_x11_env()
            && command_exists("xdotool")
            && spawn_fire_and_forget("xdotool", &["key", xdo_combo])
        {
            return Ok(());
        }
        if command_exists("ydotool") && !ydo_keys.is_empty() {
            let mut args = Vec::with_capacity(1 + ydo_keys.len());
            args.push("key");
            args.extend_from_slice(ydo_keys);
            if spawn_fire_and_forget("ydotool", &args) {
                return Ok(());
            }
        }
    }
    Err("desktop_key_combo_unavailable".into())
}

#[cfg(target_os = "linux")]
fn schedule_linux_power_suspend(hibernate: bool) -> Result<String, String> {
    let power_state = std::fs::read_to_string("/sys/power/state").map_err(|e| {
        format!("CAPABILITY_UNSUPPORTED: unable to read /sys/power/state on Linux host: {e}")
    })?;
    let power_disk = std::fs::read_to_string("/sys/power/disk").ok();
    validate_linux_sys_power_state(&power_state, power_disk.as_deref(), hibernate)?;

    if !command_exists("systemctl") && !command_exists("loginctl") {
        return Err(
            "CAPABILITY_UNSUPPORTED: neither systemctl nor loginctl is available to trigger power suspend"
                .into(),
        );
    }
    sync_host_power_keepawake(false, 0);
    if !cfg!(test) {
        let verb = if hibernate { "hibernate" } else { "suspend" };
        let _ = std::thread::Builder::new()
            .name("kuku-linux-pwr".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_millis(800));
                #[cfg(feature = "role-agent")]
                crate::agent_host::notify_active_host_power_evict(
                    "host_power_suspend",
                    "被控端已进入休眠，远程连接已自动断开",
                );
                kuku_remote::cloud::notify_host_power_suspending_and_wait(
                    Duration::from_millis(400),
                );
                let ok = Command::new("systemctl")
                    .arg(verb)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success());
                if !ok {
                    let _ = Command::new("loginctl")
                        .arg(verb)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                kuku_remote::cloud::set_host_power_suspended(false);
            });
    }
    Ok(format!(
        "scheduled Linux {} (800ms flush delay)",
        if hibernate { "hibernate" } else { "sleep" }
    ))
}

#[cfg(target_os = "linux")]
fn inject_linux_hid_chord(
    modifiers: u8,
    usb_hid_usage: u16,
    canonical: &str,
) -> Result<String, String> {
    if cfg!(test) {
        if hid_usage_to_x11_keysym(usb_hid_usage).is_none()
            && hid_usage_to_linux_evdev_keycode(usb_hid_usage).is_none()
        {
            return Err(format!(
                "INVALID_ARGUMENT: key '{canonical}' (HID 0x{usb_hid_usage:02X}) has no Linux keycode mapping"
            ));
        }
        return Ok(format!("sent {canonical}"));
    }
    let main_x11 = hid_usage_to_x11_keysym(usb_hid_usage);
    let main_ev = hid_usage_to_linux_evdev_keycode(usb_hid_usage);
    if main_x11.is_none() && main_ev.is_none() {
        return Err(format!(
            "INVALID_ARGUMENT: key '{canonical}' (HID 0x{usb_hid_usage:02X}) has no Linux keycode mapping"
        ));
    }

    const MOD_SPECS: [(u8, u16, u32, &str, u16); 8] = [
        (kuku_proto::HID_MOD_LCTRL, 0xE0, 0xFFE3, "Control_L", 29),
        (kuku_proto::HID_MOD_LSHIFT, 0xE1, 0xFFE1, "Shift_L", 42),
        (kuku_proto::HID_MOD_LALT, 0xE2, 0xFFE9, "Alt_L", 56),
        (kuku_proto::HID_MOD_LMETA, 0xE3, 0xFFEB, "Super_L", 125),
        (kuku_proto::HID_MOD_RCTRL, 0xE4, 0xFFE4, "Control_R", 97),
        (kuku_proto::HID_MOD_RSHIFT, 0xE5, 0xFFE2, "Shift_R", 54),
        (kuku_proto::HID_MOD_RALT, 0xE6, 0xFFEA, "Alt_R", 100),
        (kuku_proto::HID_MOD_RMETA, 0xE7, 0xFFEC, "Super_R", 126),
    ];

    let mut mods_x11: Vec<u32> = Vec::with_capacity(4);
    let mut xdo_parts: Vec<String> = Vec::with_capacity(5);
    let mut ev_mods: Vec<u16> = Vec::with_capacity(4);
    for &(bit, mod_hid, ks, xdo_name, ev_kc) in &MOD_SPECS {
        if (modifiers & bit) != 0 && mod_hid != usb_hid_usage {
            mods_x11.push(ks);
            xdo_parts.push(xdo_name.to_owned());
            ev_mods.push(ev_kc);
        }
    }
    if let Some(ks) = main_x11 {
        xdo_parts.push(format!("0x{ks:04x}"));
    }
    let xdo_combo = xdo_parts.join("+");

    let mut ydo_owned: Vec<String> = Vec::with_capacity(ev_mods.len() * 2 + 2);
    if let Some(ev_kc) = main_ev {
        for &m in &ev_mods {
            ydo_owned.push(format!("{m}:1"));
        }
        ydo_owned.push(format!("{ev_kc}:1"));
        ydo_owned.push(format!("{ev_kc}:0"));
        for &m in ev_mods.iter().rev() {
            ydo_owned.push(format!("{m}:0"));
        }
    }
    let ydo_refs: Vec<&str> = ydo_owned.iter().map(String::as_str).collect();
    inject_combo_with_fallback(&mods_x11, main_x11, &xdo_combo, &ydo_refs)?;
    Ok(format!("sent {canonical}"))
}

pub fn send_key_combo(combo: &str) -> Result<String, String> {
    use kuku_proto::ParsedKeyAction;

    let parsed = kuku_proto::parse_key_chord(combo, &[])
        .map_err(|e| format!("INVALID_ARGUMENT: {e}"))?;
    if matches!(parsed, ParsedKeyAction::SystemMacro("release_all_modifiers")) {
        release_all_modifiers();
        return Ok("released all modifiers".into());
    }
    #[cfg(target_os = "linux")]
    {
        if !cfg!(test)
            && !crate::linux_service::is_linux_prelogin_service_mode()
            && (ACTIVE_CAPTURE_USING_DRM.load(Ordering::Acquire)
                || (combo.eq_ignore_ascii_case("wake_screen")
                    && (super::is_linux_prefer_drm_capture() || is_session_locked_fast())))
            && crate::linux::helper_ipc::is_helper_connected_or_available()
            && let Ok(msg) = crate::linux::helper_ipc::helper_send_key_combo(combo)
        {
            return Ok(msg);
        }
        let _combo_guard = ActiveKeyComboGuard::push(combo);
        let res = match parsed {
            ParsedKeyAction::SystemMacro(macro_name) => match macro_name {
                "lock_screen" => {
                    if cfg!(test) {
                        return Ok("locked Linux session".into());
                    }
                    let locked_session = if let Some(sid) = non_empty_env("XDG_SESSION_ID") {
                        run_command_stdout_bounded(
                            "loginctl",
                            &["lock-session", sid.as_str()],
                            Duration::from_millis(900),
                            1024,
                        )
                        .is_some()
                    } else {
                        run_command_stdout_bounded(
                            "loginctl",
                            &["lock-session"],
                            Duration::from_millis(900),
                            1024,
                        )
                        .is_some()
                    };
                    let locked_dbus = !locked_session
                        && ((command_exists("gdbus")
                            && run_command_stdout_bounded(
                                "gdbus",
                                &[
                                    "call",
                                    "--session",
                                    "--dest",
                                    "org.gnome.ScreenSaver",
                                    "--object-path",
                                    "/org/gnome/ScreenSaver",
                                    "--method",
                                    "org.gnome.ScreenSaver.Lock",
                                ],
                                Duration::from_millis(900),
                                1024,
                            )
                            .is_some())
                            || (command_exists("dbus-send")
                                && run_command_stdout_bounded(
                                    "dbus-send",
                                    &[
                                        "--session",
                                        "--type=method_call",
                                        "--dest=org.freedesktop.ScreenSaver",
                                        "/ScreenSaver",
                                        "org.freedesktop.ScreenSaver.Lock",
                                    ],
                                    Duration::from_millis(900),
                                    1024,
                                )
                                .is_some()));
                    if locked_session
                        || locked_dbus
                        || (command_exists("xdg-screensaver")
                            && spawn_fire_and_forget("xdg-screensaver", &["lock"]))
                    {
                        return Ok("locked Linux session".into());
                    }
                    inject_combo_with_fallback(
                        &[0xFFEB],
                        Some(0x006C),
                        "Super_L+l",
                        &["125:1", "38:1", "38:0", "125:0"],
                    )?;
                    Ok("sent Super+L lock shortcut".into())
                }
                "wake_screen" => {
                    if !cfg!(test) {
                        let mut xset_ok = false;
                        if has_x11_env() && command_exists("xset") {
                            let dpms_ok = spawn_fire_and_forget("xset", &["dpms", "force", "on"]);
                            let reset_ok = spawn_fire_and_forget("xset", &["s", "reset"]);
                            xset_ok = dpms_ok || reset_ok;
                        }
                        let wayland = is_wayland_session();
                        let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
                        let locked = is_session_locked_fast();
                        let prefer_drm = super::is_linux_prefer_drm_capture();
                        let escalate_wake = prelogin || locked || prefer_drm;
                        let mut ok_steps = 0u32;
                        let mut errs: Vec<String> = Vec::new();
                        let mut attempted_input = false;
                        let mut detail = format!("xset_ok={xset_ok}");
                        if wayland
                            || prelogin
                            || ACTIVE_CAPTURE_USING_DRM.load(Ordering::Acquire)
                            || crate::linux::helper_ipc::is_helper_connected_or_available()
                        {
                            attempted_input = true;
                            let mon = list_monitors()
                                .into_iter()
                                .next()
                                .unwrap_or(DesktopMonitorInfo {
                                    id: "display-0".into(),
                                    name: "Primary".into(),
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
                                });
                            let mut tmp_state = DesktopInputState::default();
                            static WAKE_NUDGE_PARITY: std::sync::atomic::AtomicU32 =
                                std::sync::atomic::AtomicU32::new(0);
                            let (dx1, dy1, dx2, dy2, sleep_ms): (i32, i32, i32, i32, u64) =
                                if escalate_wake {
                                    let sign = if WAKE_NUDGE_PARITY
                                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
                                        .is_multiple_of(2)
                                    {
                                        1
                                    } else {
                                        -1
                                    };
                                    (16 * sign, 8 * sign, -12 * sign, -6 * sign, 45)
                                } else {
                                    (2, 0, -2, 0, 40)
                                };
                            match dispatch_input(
                                &mon,
                                &mut tmp_state,
                                &KrpInputPacket::PointerMouse {
                                    relative: true,
                                    buttons: 0,
                                    x_or_dx: dx1,
                                    y_or_dy: dy1,
                                },
                            ) {
                                Ok(()) => ok_steps += 1,
                                Err(e) => errs.push(format!("ptr1({dx1},{dy1}): {e}")),
                            }
                            std::thread::sleep(Duration::from_millis(sleep_ms));
                            match dispatch_input(
                                &mon,
                                &mut tmp_state,
                                &KrpInputPacket::PointerMouse {
                                    relative: true,
                                    buttons: 0,
                                    x_or_dx: dx2,
                                    y_or_dy: dy2,
                                },
                            ) {
                                Ok(()) => ok_steps += 1,
                                Err(e) => errs.push(format!("ptr2({dx2},{dy2}): {e}")),
                            }
                            // Tap harmless KEY_LEFTSHIFT (80ms) on pre-login/lockscreen/DRM-preferred
                            // hosts so GDM/Mutter wakes reliably even if it coalesces relative motion,
                            // without toggling fcitx5/ibus IME inside a normal unlocked user session.
                            let shift_ms = if escalate_wake { 80u64 } else { 0u64 };
                            if shift_ms > 0 {
                                match dispatch_input(
                                    &mon,
                                    &mut tmp_state,
                                    &KrpInputPacket::HidKey {
                                        usb_hid_usage: 0x00E1,
                                        pressed: true,
                                        modifiers: kuku_proto::HID_MOD_LSHIFT,
                                        lock_flags: 0,
                                    },
                                ) {
                                    Ok(()) => {
                                        ok_steps += 1;
                                        std::thread::sleep(Duration::from_millis(shift_ms));
                                        match dispatch_input(
                                            &mon,
                                            &mut tmp_state,
                                            &KrpInputPacket::HidKey {
                                                usb_hid_usage: 0x00E1,
                                                pressed: false,
                                                modifiers: 0,
                                                lock_flags: 0,
                                            },
                                        ) {
                                            Ok(()) => ok_steps += 1,
                                            Err(e) => errs.push(format!("shift_up: {e}")),
                                        }
                                    }
                                    Err(e) => errs.push(format!("shift_down: {e}")),
                                }
                            }
                            detail = format!(
                                "mode={} xset_ok={xset_ok} ok_steps={ok_steps} ptr=({dx1},{dy1})->({dx2},{dy2}) shift_ms={shift_ms} errs={}",
                                if prelogin {
                                    "prelogin"
                                } else if locked {
                                    "locked"
                                } else if prefer_drm {
                                    "drm_preferred"
                                } else {
                                    "session"
                                },
                                errs.len()
                            );
                        }
                        if attempted_input && ok_steps == 0 && (wayland || !xset_ok) {
                            let msg = format!("wake_screen failed ({detail}): {}", errs.join("; "));
                            tracing::warn!("[video.linux] {msg}");
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.linux",
                                &msg,
                            );
                            return Err(msg);
                        }
                        if !errs.is_empty() {
                            let msg = format!(
                                "wake_screen partial failure ({detail}): {}",
                                errs.join("; ")
                            );
                            tracing::warn!("[video.linux] {msg}");
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.linux",
                                &msg,
                            );
                        } else {
                            let msg = if attempted_input {
                                format!("woke Linux display ({detail})")
                            } else {
                                format!("woke Linux display (xset_ok={xset_ok})")
                            };
                            tracing::info!("[video.linux] {msg}");
                            return Ok(msg);
                        }
                        return Ok(format!("woke Linux display ({detail})"));
                    }
                    Ok("woke Linux display".into())
                }
                "ctrl_alt_del" | "task_manager" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3, 0xFFE9],
                            Some(0xFFFF),
                            "Control_L+Alt_L+Delete",
                            &["29:1", "56:1", "111:1", "111:0", "56:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+Alt+Delete".into())
                }
                "mission_control" | "app_expose" | "launchpad" | "start_menu" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFEB],
                            None,
                            "Super_L",
                            &["125:1", "125:0"],
                        )?;
                    }
                    Ok("sent Super".into())
                }
                "space_left" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3, 0xFFE9],
                            Some(0xFF51),
                            "Control_L+Alt_L+Left",
                            &["29:1", "56:1", "105:1", "105:0", "56:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+Alt+Left".into())
                }
                "space_right" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3, 0xFFE9],
                            Some(0xFF53),
                            "Control_L+Alt_L+Right",
                            &["29:1", "56:1", "106:1", "106:0", "56:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+Alt+Right".into())
                }
                "input_source_switch" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFEB],
                            Some(0x0020),
                            "Super_L+space",
                            &["125:1", "57:1", "57:0", "125:0"],
                        )?;
                    }
                    Ok("sent Super+Space".into())
                }
                "emoji_picker" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x002E),
                            "Control_L+period",
                            &["29:1", "52:1", "52:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+.".into())
                }
                "lookup_quicklook" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[],
                            Some(0x0020),
                            "space",
                            &["57:1", "57:0"],
                        )?;
                    }
                    Ok("sent Space".into())
                }
                "show_desktop" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFEB],
                            Some(0x0064),
                            "Super_L+d",
                            &["125:1", "32:1", "32:0", "125:0"],
                        )?;
                    }
                    Ok("sent Super+D".into())
                }
                "close_window" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE9],
                            Some(0xFFC1),
                            "Alt_L+F4",
                            &["56:1", "62:1", "62:0", "56:0"],
                        )?;
                    }
                    Ok("sent Alt+F4".into())
                }
                "minimize_window" => {
                    if cfg!(test) {
                        return Ok("minimized Linux active window".into());
                    }
                    if !is_wayland_session() && has_x11_env() {
                        if command_exists("xdotool")
                            && run_command_stdout_bounded(
                                "xdotool",
                                &["getactivewindow", "windowminimize"],
                                Duration::from_millis(600),
                                512,
                            )
                            .is_some()
                        {
                            return Ok("minimized active X11 window via xdotool".into());
                        }
                        if command_exists("wmctrl")
                            && run_command_stdout_bounded(
                                "wmctrl",
                                &["-r", ":ACTIVE:", "-b", "add,hidden"],
                                Duration::from_millis(600),
                                512,
                            )
                            .is_some()
                        {
                            return Ok("minimized active X11 window via wmctrl".into());
                        }
                    }
                    let de = non_empty_env("XDG_CURRENT_DESKTOP")
                        .unwrap_or_default()
                        .to_ascii_uppercase();
                    if de.contains("KDE") || de.contains("XFCE") || de.contains("MATE") {
                        inject_combo_with_fallback(
                            &[0xFFE9],
                            Some(0xFFC6),
                            "Alt_L+F9",
                            &["56:1", "67:1", "67:0", "56:0"],
                        )?;
                        Ok("sent Alt+F9 (minimize window)".into())
                    } else {
                        inject_combo_with_fallback(
                            &[0xFFEB],
                            Some(0x0068),
                            "Super_L+h",
                            &["125:1", "35:1", "35:0", "125:0"],
                        )?;
                        Ok("sent Super+H (minimize window)".into())
                    }
                }
                "screenshot" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(&[0xFF61], None, "Print", &["99:1", "99:0"])?;
                    }
                    Ok("sent PrintScreen".into())
                }
                "notifications" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFEB],
                            Some(0x0076),
                            "Super_L+v",
                            &["125:1", "47:1", "47:0", "125:0"],
                        )?;
                    }
                    Ok("sent Super+V (notifications)".into())
                }
                "copy" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x0063),
                            "Control_L+c",
                            &["29:1", "46:1", "46:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+C".into())
                }
                "cut" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x0078),
                            "Control_L+x",
                            &["29:1", "45:1", "45:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+X".into())
                }
                "paste" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x0076),
                            "Control_L+v",
                            &["29:1", "47:1", "47:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+V".into())
                }
                "select_all" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x0061),
                            "Control_L+a",
                            &["29:1", "30:1", "30:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+A".into())
                }
                "undo" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x007A),
                            "Control_L+z",
                            &["29:1", "44:1", "44:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+Z".into())
                }
                "redo" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x0079),
                            "Control_L+y",
                            &["29:1", "21:1", "21:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+Y".into())
                }
                "save" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x0073),
                            "Control_L+s",
                            &["29:1", "31:1", "31:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+S".into())
                }
                "find" => {
                    if !cfg!(test) {
                        inject_combo_with_fallback(
                            &[0xFFE3],
                            Some(0x0066),
                            "Control_L+f",
                            &["29:1", "33:1", "33:0", "29:0"],
                        )?;
                    }
                    Ok("sent Ctrl+F".into())
                }
                "host_mute_on" => {
                    if !cfg!(test)
                        && !spawn_fire_and_forget(
                            "pactl",
                            &["set-sink-mute", "@DEFAULT_SINK@", "1"],
                        )
                    {
                        let _ = spawn_fire_and_forget(
                            "wpctl",
                            &["set-mute", "@DEFAULT_AUDIO_SINK@", "1"],
                        );
                    }
                    Ok("muted Linux audio output".into())
                }
                "host_mute_off" => {
                    if !cfg!(test)
                        && !spawn_fire_and_forget(
                            "pactl",
                            &["set-sink-mute", "@DEFAULT_SINK@", "0"],
                        )
                    {
                        let _ = spawn_fire_and_forget(
                            "wpctl",
                            &["set-mute", "@DEFAULT_AUDIO_SINK@", "0"],
                        );
                    }
                    Ok("unmuted Linux audio output".into())
                }
                "sleep" => schedule_linux_power_suspend(false),
                "hibernate" => schedule_linux_power_suspend(true),
                other => Err(format!(
                    "CAPABILITY_UNSUPPORTED: system macro '{other}' is unavailable on Linux"
                )),
            },
            ParsedKeyAction::HidChord {
                modifiers,
                usb_hid_usage,
                canonical,
            } => inject_linux_hid_chord(modifiers, usb_hid_usage, &canonical),
        };
        if res.is_err()
            && !cfg!(test)
            && !crate::linux_service::is_linux_prelogin_service_mode()
            && crate::linux::helper_ipc::is_helper_connected_or_available()
            && let Ok(msg) = crate::linux::helper_ipc::helper_send_key_combo(combo)
        {
            return Ok(msg);
        }
        res
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("CAPABILITY_UNSUPPORTED: desktop_key_combo_unsupported".into())
    }
}

// ============================================================================
// 6. Non-Blocking Clipboard & Session Lock State
// ============================================================================

#[cfg_attr(test, allow(unreachable_code))]
pub fn get_clipboard() -> Result<String, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_get();
    }
    #[cfg(target_os = "linux")]
    {
        if !has_gui_session() {
            return Err("CAPABILITY_UNSUPPORTED: no active Linux X11 or Wayland display session".into());
        }
        let has_wl_paste = command_exists("wl-paste");
        let has_xclip = command_exists("xclip");
        let has_xsel = command_exists("xsel");
        let wayland_env = has_wayland_env();
        let use_wl_paste = if wayland_env {
            has_wl_paste
        } else {
            !(has_xclip || has_xsel)
        };
        let candidates: &[(&str, &[&str])] = if use_wl_paste {
            &[
                ("wl-paste", &["--no-newline", "--type", "text/plain;charset=utf-8"]),
                ("wl-paste", &["--no-newline", "--type", "text/plain"]),
            ]
        } else {
            &[
                ("xclip", &["-selection", "clipboard", "-o"]),
                ("xsel", &["--clipboard", "--output"]),
            ]
        };
        const MAX_CLIP_BYTES: usize = 4 * 1024 * 1024;
        for &(bin, args) in candidates {
            let exists = match bin {
                "wl-paste" => has_wl_paste,
                "xclip" => has_xclip,
                "xsel" => has_xsel,
                _ => command_exists(bin),
            };
            if !exists {
                continue;
            }
            if let Some(out) =
                run_command_stdout_bounded(bin, args, Duration::from_millis(350), MAX_CLIP_BYTES)
            {
                return Ok(String::from_utf8_lossy(&out).into_owned());
            }
        }
        Err("CAPABILITY_UNSUPPORTED: install wl-clipboard (Wayland) or xclip / xsel (X11) to read Linux clipboard".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(String::new())
    }
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn set_clipboard(text: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set(text);
    }
    #[cfg(target_os = "linux")]
    {
        if !has_gui_session() {
            return Err("CAPABILITY_UNSUPPORTED: no active Linux X11 or Wayland display session".into());
        }
        let candidates: &[(&str, &[&str])] = if has_wayland_env() {
            &[
                ("wl-copy", &[]),
                ("xclip", &["-selection", "clipboard", "-i"]),
                ("xsel", &["--clipboard", "--input"]),
            ]
        } else {
            &[
                ("xclip", &["-selection", "clipboard", "-i"]),
                ("xsel", &["--clipboard", "--input"]),
                ("wl-copy", &[]),
            ]
        };
        for &(bin, args) in candidates {
            if !command_exists(bin) {
                continue;
            }
            if run_command_stdin_detached_safe(
                bin,
                args,
                text.as_bytes(),
                Duration::from_millis(800),
            ) {
                let fp = if text.is_empty() {
                    "empty".to_owned()
                } else {
                    format!("text:{:x}", super::fast_hash_frame_u64(text.as_bytes()))
                };
                let _ = bump_or_read_linux_clip_seq(&fp, true);
                return Ok(());
            }
        }
        Err("CAPABILITY_UNSUPPORTED: install wl-clipboard (Wayland) or xclip / xsel (X11) to write Linux clipboard".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = text;
        Ok(())
    }
}

#[cfg(any(target_os = "linux", test))]
pub fn parse_linux_clipboard_uris(raw: &str, is_gnome_copied_files: bool) -> (bool, Vec<String>) {
    let mut paths = Vec::new();
    let mut is_cut = false;
    for (idx, line) in raw.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if is_gnome_copied_files && idx == 0 {
            if trimmed.eq_ignore_ascii_case("cut") {
                is_cut = true;
                break;
            }
            if trimmed.eq_ignore_ascii_case("copy") {
                continue;
            }
        }
        if let Some(rest) = trimmed.strip_prefix("file://") {
            let path_part = if let Some(after_host) = rest.strip_prefix("localhost/") {
                format!("/{after_host}")
            } else if rest.starts_with('/') {
                rest.to_owned()
            } else {
                continue;
            };
            let decoded = super::percent_decode_uri_path(&path_part);
            if !decoded.is_empty() {
                paths.push(decoded);
            }
            if paths.len() >= 64 {
                break;
            }
        }
    }
    (is_cut, paths)
}

#[cfg(any(target_os = "linux", test))]
pub fn encode_file_uri(local_path: &str) -> String {
    let mut out = String::from("file://");
    for &b in local_path.as_bytes() {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'/' | b'-' | b'_' | b'.' | b'~');
        if keep {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

pub fn poll_clipboard_seq_probe() -> u64 {
    0
}

#[cfg(any(target_os = "linux", test))]
pub fn is_wayland_data_control_interface(iface: &str) -> bool {
    matches!(
        iface.trim(),
        "zwlr_data_control_manager_v1" | "ext_data_control_manager_v1"
    )
}

#[cfg(any(target_os = "linux", test))]
pub fn classify_passive_clipboard_poll_support(
    is_wayland: bool,
    wayland_data_control_ok: bool,
) -> bool {
    !is_wayland || wayland_data_control_ok
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
fn probe_wayland_data_control_protocol() -> bool {
    #[repr(C)]
    #[derive(Clone, Copy)]
    union WlArgument {
        _u: u32,
        o: *mut c_void,
    }

    #[repr(C)]
    struct WlRegistryListener {
        global: Option<
            unsafe extern "C" fn(*mut c_void, *mut c_void, u32, *const c_char, u32),
        >,
        global_remove: Option<unsafe extern "C" fn(*mut c_void, *mut c_void, u32)>,
    }

    unsafe extern "C" fn on_wl_registry_global(
        data: *mut c_void,
        _registry: *mut c_void,
        _name: u32,
        interface: *const c_char,
        _version: u32,
    ) {
        if data.is_null() || interface.is_null() {
            return;
        }
        let Ok(iface_name) = unsafe { CStr::from_ptr(interface) }.to_str() else {
            return;
        };
        if is_wayland_data_control_interface(iface_name) {
            let found = unsafe { &*(data.cast::<AtomicBool>()) };
            found.store(true, Ordering::Release);
        }
    }

    unsafe {
        let h = sys_dl::open_any(&[c"libwayland-client.so.0", c"libwayland-client.so"]);
        if h.is_null() {
            return false;
        }
        let Some(wl_display_connect) = sys_dl::load_sym::<
            unsafe extern "C" fn(*const c_char) -> *mut c_void,
        >(h, c"wl_display_connect") else {
            return false;
        };
        let Some(wl_display_disconnect) =
            sys_dl::load_sym::<unsafe extern "C" fn(*mut c_void)>(h, c"wl_display_disconnect")
        else {
            return false;
        };
        let Some(wl_display_roundtrip) = sys_dl::load_sym::<unsafe extern "C" fn(*mut c_void) -> c_int>(
            h,
            c"wl_display_roundtrip",
        ) else {
            return false;
        };
        let Some(wl_proxy_marshal_array_constructor) = sys_dl::load_sym::<
            unsafe extern "C" fn(*mut c_void, u32, *mut WlArgument, *const c_void) -> *mut c_void,
        >(h, c"wl_proxy_marshal_array_constructor") else {
            return false;
        };
        let Some(wl_proxy_add_listener) = sys_dl::load_sym::<
            unsafe extern "C" fn(*mut c_void, *mut *const c_void, *mut c_void) -> c_int,
        >(h, c"wl_proxy_add_listener") else {
            return false;
        };
        let Some(wl_proxy_destroy) =
            sys_dl::load_sym::<unsafe extern "C" fn(*mut c_void)>(h, c"wl_proxy_destroy")
        else {
            return false;
        };
        let Some(wl_registry_interface) =
            sys_dl::load_sym::<*const c_void>(h, c"wl_registry_interface")
        else {
            return false;
        };
        if wl_registry_interface.is_null() {
            return false;
        }

        let explicit_disp = if non_empty_env("WAYLAND_DISPLAY").is_some() {
            None
        } else if let Some(orig) = non_empty_env("KUKU_ORIG_WAYLAND_DISPLAY") {
            CString::new(orig).ok()
        } else {
            return false;
        };
        let disp_ptr = explicit_disp.as_ref().map_or(ptr::null(), |s| s.as_ptr());
        let display = wl_display_connect(disp_ptr);
        if display.is_null() {
            return false;
        }

        const WL_DISPLAY_GET_REGISTRY: u32 = 1;
        let mut args = [WlArgument { o: ptr::null_mut() }];
        let registry = wl_proxy_marshal_array_constructor(
            display,
            WL_DISPLAY_GET_REGISTRY,
            args.as_mut_ptr(),
            wl_registry_interface,
        );
        if registry.is_null() {
            wl_display_disconnect(display);
            return false;
        }

        let found = AtomicBool::new(false);
        let listener = WlRegistryListener {
            global: Some(on_wl_registry_global),
            global_remove: None,
        };
        let listener_ptr = (&raw const listener).cast::<*const c_void>().cast_mut();
        let data_ptr = (&raw const found).cast_mut().cast::<c_void>();
        if wl_proxy_add_listener(registry, listener_ptr, data_ptr) == 0 {
            let _ = wl_display_roundtrip(display);
        }
        wl_proxy_destroy(registry);
        wl_display_disconnect(display);
        found.load(Ordering::Acquire)
    }
}

#[cfg(all(target_os = "linux", target_env = "musl"))]
fn probe_wayland_data_control_protocol() -> bool {
    false
}

pub fn supports_passive_clipboard_poll() -> bool {
    #[cfg(target_os = "linux")]
    {
        if !is_wayland_session() {
            return classify_passive_clipboard_poll_support(false, false);
        }
        static WAYLAND_DATA_CONTROL_PROBE: OnceLock<bool> = OnceLock::new();
        let ok = *WAYLAND_DATA_CONTROL_PROBE.get_or_init(probe_wayland_data_control_protocol);
        classify_passive_clipboard_poll_support(true, ok)
    }
    #[cfg(not(target_os = "linux"))]
    {
        true
    }
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct LinuxClipboardSeqState {
    initialized: bool,
    seq: u64,
    fingerprint: String,
    updated_at_ms: u64,
}

#[cfg(target_os = "linux")]
static LINUX_CLIPBOARD_SEQ_STATE: OnceLock<Mutex<LinuxClipboardSeqState>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn bump_or_read_linux_clip_seq(fingerprint: &str, force_bump: bool) -> (u64, u64) {
    let store =
        LINUX_CLIPBOARD_SEQ_STATE.get_or_init(|| Mutex::new(LinuxClipboardSeqState::default()));
    let mut g = store.lock().unwrap_or_else(|e| e.into_inner());
    if !g.initialized {
        g.initialized = true;
        g.seq = 1;
        g.fingerprint = fingerprint.to_owned();
        g.updated_at_ms = if force_bump {
            super::now_clipboard_epoch_ms()
        } else {
            0
        };
        return (g.seq, g.updated_at_ms);
    }
    if force_bump || g.fingerprint != fingerprint {
        g.seq = g.seq.saturating_add(1).max(1);
        g.fingerprint = fingerprint.to_owned();
        g.updated_at_ms = super::now_clipboard_epoch_ms();
    }
    (g.seq, g.updated_at_ms)
}

#[cfg(target_os = "linux")]
fn read_cached_linux_clip_seq() -> (u64, u64) {
    let Some(store) = LINUX_CLIPBOARD_SEQ_STATE.get() else {
        return (0, 0);
    };
    let g = store.lock().unwrap_or_else(|e| e.into_inner());
    if !g.initialized {
        (0, 0)
    } else {
        (g.seq, g.updated_at_ms)
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WlPasteOfferedMimes {
    has_gnome_copied_files: bool,
    has_uri_list: bool,
    has_text: bool,
    has_image_png: bool,
}

#[cfg(any(target_os = "linux", test))]
fn parse_wl_paste_mime_types(raw: &[u8]) -> WlPasteOfferedMimes {
    let mut out = WlPasteOfferedMimes::default();
    let s = String::from_utf8_lossy(raw);
    for line in s.lines() {
        let mime = line.trim().to_ascii_lowercase();
        if mime == "x-special/gnome-copied-files" {
            out.has_gnome_copied_files = true;
        } else if mime == "text/uri-list" {
            out.has_uri_list = true;
        } else if mime == "text/plain"
            || mime.starts_with("text/plain;")
            || mime == "utf8_string"
            || mime == "string"
        {
            out.has_text = true;
        } else if mime == "image/png" {
            out.has_image_png = true;
        }
    }
    out
}

#[cfg(any(target_os = "linux", test))]
enum LinuxUriProbeOutcome {
    Empty,
    Cut,
    Files {
        fingerprint: String,
        files: Vec<super::LocalClipboardFileEntry>,
    },
}

#[cfg(any(target_os = "linux", test))]
fn classify_linux_uri_probe_outcome(
    include_files: bool,
    raw: &str,
    is_gnome: bool,
) -> LinuxUriProbeOutcome {
    let (is_cut, decoded_paths) = parse_linux_clipboard_uris(raw, is_gnome);
    if is_cut {
        return LinuxUriProbeOutcome::Cut;
    }
    if decoded_paths.is_empty() {
        return LinuxUriProbeOutcome::Empty;
    }
    if include_files {
        let files = super::build_clipboard_file_entries(&decoded_paths, 64);
        if files.is_empty() {
            return LinuxUriProbeOutcome::Empty;
        }
        let fingerprint = format!(
            "files:{}",
            files
                .iter()
                .map(|f| f.local_path.as_str())
                .collect::<Vec<_>>()
                .join("\n")
        );
        LinuxUriProbeOutcome::Files { fingerprint, files }
    } else {
        let fingerprint = format!("files:{}", decoded_paths.join("\n"));
        LinuxUriProbeOutcome::Files {
            fingerprint,
            files: Vec::new(),
        }
    }
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn read_local_clipboard_bundle_ex(
    include_files: bool,
) -> Result<super::LocalClipboardBundle, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_get_bundle_ex(include_files);
    }
    #[cfg(not(target_os = "linux"))]
    let _ = include_files;
    #[cfg(target_os = "linux")]
    {
        if !has_gui_session() {
            return Err("CAPABILITY_UNSUPPORTED: no active Linux X11 or Wayland display session".into());
        }
        let has_wl_paste = command_exists("wl-paste");
        let has_xclip = command_exists("xclip");
        let has_xsel = command_exists("xsel");
        let wayland_env = has_wayland_env();
        let use_wl_paste = if wayland_env { has_wl_paste } else { !has_xclip };
        let wl_mimes = if use_wl_paste && has_wl_paste {
            run_command_stdout_bounded(
                "wl-paste",
                &["--list-types"],
                Duration::from_millis(350),
                64 * 1024,
            )
            .filter(|raw| !raw.is_empty())
            .map(|raw| parse_wl_paste_mime_types(&raw))
        } else {
            None
        };
        let uri_candidates: &[(&str, &[&str], bool)] = if use_wl_paste {
            &[
                ("wl-paste", &["--no-newline", "--type", "x-special/gnome-copied-files"], true),
                ("wl-paste", &["--no-newline", "--type", "text/uri-list"], false),
            ]
        } else {
            &[
                ("xclip", &["-selection", "clipboard", "-o", "-t", "x-special/gnome-copied-files"], true),
                ("xclip", &["-selection", "clipboard", "-o", "-t", "text/uri-list"], false),
            ]
        };
        let mut uri_probe_timed_out = false;
        for &(bin, args, is_gnome) in uri_candidates {
            if use_wl_paste
                && let Some(mimes) = wl_mimes
            {
                let offered = if is_gnome {
                    mimes.has_gnome_copied_files
                } else {
                    mimes.has_uri_list
                };
                if !offered {
                    continue;
                }
            }
            let exists = match bin {
                "wl-paste" => has_wl_paste,
                "xclip" => has_xclip,
                _ => command_exists(bin),
            };
            if !exists {
                continue;
            }
            if let Some(out) =
                run_command_stdout_bounded(bin, args, Duration::from_millis(350), 256 * 1024)
            {
                let raw = String::from_utf8_lossy(&out);
                match classify_linux_uri_probe_outcome(include_files, &raw, is_gnome) {
                    LinuxUriProbeOutcome::Cut => break,
                    LinuxUriProbeOutcome::Empty => {}
                    LinuxUriProbeOutcome::Files { fingerprint, files } => {
                        let (seq, updated_at_ms) =
                            bump_or_read_linux_clip_seq(&fingerprint, false);
                        let age_ms = super::clipboard_age_ms(updated_at_ms);
                        return Ok(super::LocalClipboardBundle {
                            kind: "files".into(),
                            text: String::new(),
                            files,
                            seq,
                            updated_at_ms,
                            age_ms,
                            image_png_base64: None,
                            image_sha256: None,
                        });
                    }
                }
            } else if use_wl_paste && wl_mimes.is_some() {
                uri_probe_timed_out = true;
            }
        }

        let should_probe_text = wl_mimes.is_none_or(|m| {
            m.has_text || (!m.has_image_png && !m.has_gnome_copied_files && !m.has_uri_list)
        });
        let should_probe_image = wl_mimes.is_none_or(|m| m.has_image_png);
        let has_tool = has_wl_paste || has_xclip || has_xsel;
        let clip_text_res = if should_probe_text {
            get_clipboard()
        } else {
            Ok(String::new())
        };
        match clip_text_res {
            Ok(text) if !text.is_empty() && !super::looks_like_binary_png_text(&text) => {
                let fp = format!("text:{:x}", super::fast_hash_frame_u64(text.as_bytes()));
                let (seq, updated_at_ms) = bump_or_read_linux_clip_seq(&fp, false);
                let age_ms = super::clipboard_age_ms(updated_at_ms);
                Ok(super::LocalClipboardBundle {
                    kind: "text".into(),
                    text,
                    files: Vec::new(),
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: None,
                    image_sha256: None,
                })
            }
            Ok(_) => {
                if should_probe_image
                    && let Some(png_bytes) = read_linux_clipboard_image_png(wl_mimes.as_ref())
                {
                    let sha = super::sha256_hex_bytes(&png_bytes);
                    let fp = format!("image:{sha}");
                    let (seq, updated_at_ms) = bump_or_read_linux_clip_seq(&fp, false);
                    let age_ms = super::clipboard_age_ms(updated_at_ms);
                    return Ok(super::LocalClipboardBundle {
                        kind: "image".into(),
                        text: String::new(),
                        files: Vec::new(),
                        seq,
                        updated_at_ms,
                        age_ms,
                        image_png_base64: Some(kuku_remote::base64_encode(&png_bytes)),
                        image_sha256: Some(sha),
                    });
                }
                let (seq, updated_at_ms) = if uri_probe_timed_out
                    && wl_mimes.is_some_and(|m| !m.has_text && !m.has_image_png)
                {
                    read_cached_linux_clip_seq()
                } else {
                    bump_or_read_linux_clip_seq("empty", false)
                };
                let age_ms = super::clipboard_age_ms(updated_at_ms);
                Ok(super::LocalClipboardBundle {
                    kind: "empty".into(),
                    text: String::new(),
                    files: Vec::new(),
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: None,
                    image_sha256: None,
                })
            }
            Err(_) if has_tool => {
                if should_probe_image
                    && let Some(png_bytes) = read_linux_clipboard_image_png(wl_mimes.as_ref())
                {
                    let sha = super::sha256_hex_bytes(&png_bytes);
                    let fp = format!("image:{sha}");
                    let (seq, updated_at_ms) = bump_or_read_linux_clip_seq(&fp, false);
                    let age_ms = super::clipboard_age_ms(updated_at_ms);
                    return Ok(super::LocalClipboardBundle {
                        kind: "image".into(),
                        text: String::new(),
                        files: Vec::new(),
                        seq,
                        updated_at_ms,
                        age_ms,
                        image_png_base64: Some(kuku_remote::base64_encode(&png_bytes)),
                        image_sha256: Some(sha),
                    });
                }
                // Transient `wl-paste`/`xclip` read failure: preserve cached `(seq, updated_at_ms)`
                // instead of bumping `"empty"` so controller retries are never poisoned.
                let (seq, updated_at_ms) = read_cached_linux_clip_seq();
                let age_ms = super::clipboard_age_ms(updated_at_ms);
                Ok(super::LocalClipboardBundle {
                    kind: "empty".into(),
                    text: String::new(),
                    files: Vec::new(),
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: None,
                    image_sha256: None,
                })
            }
            Err(e) => Err(e),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        Ok(super::LocalClipboardBundle {
            kind: "empty".into(),
            ..Default::default()
        })
    }
}

pub fn read_local_clipboard_bundle() -> Result<super::LocalClipboardBundle, String> {
    read_local_clipboard_bundle_ex(crate::is_clipboard_file_sync_enabled())
}

pub fn open_files_and_folders_privacy_settings() -> Result<bool, String> {
    Ok(false)
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn write_local_clipboard_files(paths: &[String]) -> Result<u64, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set_files(paths);
    }
    #[cfg(target_os = "linux")]
    {
        if !has_gui_session() {
            return Err("CAPABILITY_UNSUPPORTED: no active Linux X11 or Wayland display session".into());
        }
        let entries = super::build_clipboard_file_entries(paths, 64);
        if entries.is_empty() {
            return Err("NO_VALID_CLIPBOARD_FILES: no existing local paths to stage".into());
        }
        let uris: Vec<String> = entries
            .iter()
            .map(|e| encode_file_uri(&e.local_path))
            .collect();
        let gnome_payload = format!("copy\n{}", uris.join("\n"));
        let uri_list_payload = format!("{}\r\n", uris.join("\r\n"));

        let candidates: [(&str, &[&str], &str); 4] = if has_wayland_env() {
            [
                ("wl-copy", &["--type", "x-special/gnome-copied-files"], gnome_payload.as_str()),
                ("wl-copy", &["--type", "text/uri-list"], uri_list_payload.as_str()),
                ("xclip", &["-selection", "clipboard", "-i", "-t", "x-special/gnome-copied-files"], gnome_payload.as_str()),
                ("xclip", &["-selection", "clipboard", "-i", "-t", "text/uri-list"], uri_list_payload.as_str()),
            ]
        } else {
            [
                ("xclip", &["-selection", "clipboard", "-i", "-t", "x-special/gnome-copied-files"], gnome_payload.as_str()),
                ("xclip", &["-selection", "clipboard", "-i", "-t", "text/uri-list"], uri_list_payload.as_str()),
                ("wl-copy", &["--type", "x-special/gnome-copied-files"], gnome_payload.as_str()),
                ("wl-copy", &["--type", "text/uri-list"], uri_list_payload.as_str()),
            ]
        };

        for (bin, args, payload) in candidates {
            if !command_exists(bin) {
                continue;
            }
            if run_command_stdin_detached_safe(
                bin,
                args,
                payload.as_bytes(),
                Duration::from_millis(800),
            ) {
                let fp = format!(
                    "files:{}",
                    entries
                        .iter()
                        .map(|f| f.local_path.as_str())
                        .collect::<Vec<_>>()
                        .join("\n")
                );
                return Ok(bump_or_read_linux_clip_seq(&fp, true).0);
            }
        }
        Err("CAPABILITY_UNSUPPORTED: install wl-clipboard (Wayland) or xclip (X11) to stage Linux file clipboard".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = paths;
        Err("CAPABILITY_UNSUPPORTED: file clipboard is unsupported on this platform".into())
    }
}

#[cfg(target_os = "linux")]
fn read_linux_clipboard_image_png(wl_mimes_hint: Option<&WlPasteOfferedMimes>) -> Option<Vec<u8>> {
    let has_wl_paste = command_exists("wl-paste");
    let has_xclip = command_exists("xclip");
    let wayland_env = has_wayland_env();
    let use_wl_paste = if wayland_env { has_wl_paste } else { !has_xclip };
    let probes: &[(&str, &[&str], &str, &[&str])] = if use_wl_paste {
        &[(
            "wl-paste",
            &["--list-types"],
            "wl-paste",
            &["--no-newline", "--type", "image/png"],
        )]
    } else {
        &[(
            "xclip",
            &["-selection", "clipboard", "-o", "-t", "TARGETS"],
            "xclip",
            &["-selection", "clipboard", "-o", "-t", "image/png"],
        )]
    };
    for &(list_bin, list_args, read_bin, read_args) in probes {
        let exists = match list_bin {
            "wl-paste" => has_wl_paste,
            "xclip" => has_xclip,
            _ => command_exists(list_bin),
        };
        if !exists {
            continue;
        }
        let has_png_mime = if list_bin == "wl-paste"
            && let Some(mimes) = wl_mimes_hint
        {
            mimes.has_image_png
        } else {
            let Some(types_raw) = run_command_stdout_bounded(
                list_bin,
                list_args,
                Duration::from_millis(350),
                64 * 1024,
            ) else {
                continue;
            };
            String::from_utf8_lossy(&types_raw)
                .lines()
                .any(|line| line.trim().eq_ignore_ascii_case("image/png"))
        };
        if !has_png_mime {
            continue;
        }
        if let Some(png_bytes) = run_command_stdout_strict_max(
            read_bin,
            read_args,
            Duration::from_millis(900),
            16 * 1024 * 1024,
        ) && let Some(fitted) = super::fit_clipboard_png_bytes(png_bytes)
            && super::is_valid_png_bytes(&fitted)
        {
            return Some(fitted);
        }
    }
    None
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn write_local_clipboard_image(png_bytes: &[u8]) -> Result<u64, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set_image(png_bytes);
    }
    #[cfg(target_os = "linux")]
    {
        if !has_gui_session() {
            return Err("CAPABILITY_UNSUPPORTED: no active Linux X11 or Wayland display session".into());
        }
        if !super::is_valid_png_bytes(png_bytes) {
            return Err("INVALID_CLIPBOARD_PNG: invalid PNG header or exceeds max size".into());
        }
        let candidates: [(&str, &[&str]); 2] = if has_wayland_env() {
            [
                ("wl-copy", &["--type", "image/png"]),
                ("xclip", &["-selection", "clipboard", "-t", "image/png", "-i"]),
            ]
        } else {
            [
                ("xclip", &["-selection", "clipboard", "-t", "image/png", "-i"]),
                ("wl-copy", &["--type", "image/png"]),
            ]
        };
        for (bin, args) in candidates {
            if !command_exists(bin) {
                continue;
            }
            if run_command_stdin_detached_safe(
                bin,
                args,
                png_bytes,
                Duration::from_millis(3000),
            ) {
                let fp = format!("image:{}", super::sha256_hex_bytes(png_bytes));
                return Ok(bump_or_read_linux_clip_seq(&fp, true).0);
            }
        }
        Err("CAPABILITY_UNSUPPORTED: install wl-clipboard (Wayland) or xclip (X11) to stage Linux image clipboard".into())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = png_bytes;
        Err("CAPABILITY_UNSUPPORTED: image clipboard is unsupported on this platform".into())
    }
}

pub fn resolve_drop_target_at(
    monitor: &DesktopMonitorInfo,
    norm_x: u16,
    norm_y: u16,
) -> super::LocalDropTargetHint {
    let _ = (monitor, norm_x, norm_y);
    #[cfg(target_os = "linux")]
    {
        if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
            let desk = home.join("Desktop");
            if desk.is_dir() {
                return super::LocalDropTargetHint {
                    target_kind: "desktop".into(),
                    target_dir: Some(desk.to_string_lossy().into_owned()),
                    display_label: "Desktop".into(),
                    prefer_clipboard_paste: false,
                };
            }
        }
    }
    super::LocalDropTargetHint {
        target_kind: "fallback".into(),
        target_dir: None,
        display_label: String::new(),
        prefer_clipboard_paste: false,
    }
}

pub fn inspect_active_file_drag() -> super::LocalClipboardBundle {
    super::LocalClipboardBundle {
        kind: "empty".into(),
        ..Default::default()
    }
}

pub fn start_native_outbound_file_drag(
    _window_ptr: usize,
    _paths: &[String],
) -> Result<bool, String> {
    Ok(false)
}

// ============================================================================
// 7. Display Modes, Virtual Display, Lock State & Privacy Blackout
// ============================================================================

#[cfg(target_os = "linux")]
static LINUX_SAVED_MODES: OnceLock<Mutex<std::collections::HashMap<String, (u32, u32)>>> =
    OnceLock::new();

#[cfg(target_os = "linux")]
struct XrandrOutputModes {
    connector: String,
    active: (u32, u32),
    modes: Vec<(u32, u32)>,
}

#[cfg(target_os = "linux")]
struct ParsedXrandrOutputEntry {
    name: String,
    is_primary: bool,
    active: (u32, u32),
    modes: Vec<(u32, u32)>,
}

#[cfg(target_os = "linux")]
fn query_xrandr_output_modes(monitor: &DesktopMonitorInfo) -> Option<XrandrOutputModes> {
    if !has_x11_env() {
        return None;
    }
    let stdout =
        run_command_stdout_bounded("xrandr", &["--query"], Duration::from_millis(900), 256 * 1024)?;
    let txt = String::from_utf8_lossy(&stdout);
    let mut parsed: Vec<ParsedXrandrOutputEntry> = Vec::new();
    let mut cur_name: Option<String> = None;
    let mut cur_primary = false;
    let mut cur_active: (u32, u32) = (0, 0);
    let mut cur_modes: Vec<(u32, u32)> = Vec::new();

    for line in txt.lines() {
        if !line.starts_with(' ') && !line.starts_with('\t') {
            if let Some(name) = cur_name.take() {
                parsed.push(ParsedXrandrOutputEntry {
                    name,
                    is_primary: cur_primary,
                    active: cur_active,
                    modes: std::mem::take(&mut cur_modes),
                });
            }
            if line.contains(" connected") {
                let mut it = line.split_whitespace();
                if let Some(name) = it.next() {
                    cur_name = Some(name.to_owned());
                    cur_primary = line.contains(" primary ");
                    cur_active = (0, 0);
                }
            }
        } else if cur_name.is_some() {
            let trimmed = line.trim();
            if let Some(res_tok) = trimmed.split_whitespace().next()
                && let Some((ws, hs)) = res_tok.split_once('x')
                && let (Ok(w), Ok(h)) = (ws.parse::<u32>(), hs.parse::<u32>())
            {
                if trimmed.contains('*') {
                    cur_active = (w, h);
                }
                if w >= 800 && h >= 600 && !cur_modes.contains(&(w, h)) {
                    cur_modes.push((w, h));
                }
            }
        }
    }
    if let Some(name) = cur_name.take() {
        parsed.push(ParsedXrandrOutputEntry {
            name,
            is_primary: cur_primary,
            active: cur_active,
            modes: cur_modes,
        });
    }
    if parsed.is_empty() {
        return None;
    }
    let target_conn = extract_connector_from_monitor_name(&monitor.name);
    let selected = target_conn
        .and_then(|tc| parsed.iter().find(|e| e.name == tc))
        .or_else(|| parsed.iter().find(|e| fnv1a_str_id(&e.name) == monitor.native_id))
        .or_else(|| parsed.iter().find(|e| e.active == (monitor.width, monitor.height)))
        .or_else(|| parsed.iter().find(|e| e.is_primary))
        .or_else(|| parsed.first())?;
    let active = if selected.active.0 >= 320 && selected.active.1 >= 240 {
        selected.active
    } else {
        (monitor.width, monitor.height)
    };
    Some(XrandrOutputModes {
        connector: selected.name.clone(),
        active,
        modes: selected.modes.clone(),
    })
}

pub fn list_monitor_display_modes(
    monitor: &DesktopMonitorInfo,
) -> Result<kuku_proto::DisplayModesSnapshot, String> {
    #[cfg(target_os = "linux")]
    {
        if monitor.id == super::ALL_MONITORS_TARGET_ID {
            let vb = super::compute_virtual_desktop_bounds(&list_monitors())
                .unwrap_or_else(|| monitor.clone());
            let cur = (vb.width.max(320), vb.height.max(240));
            return Ok(kuku_proto::DisplayModesSnapshot {
                current: cur,
                original: cur,
                modes: vec![kuku_proto::DisplayResolutionOption {
                    width: cur.0,
                    height: cur.1,
                    is_native: true,
                    has_hi_dpi: false,
                    has_lo_dpi: true,
                }],
                current_hi_dpi: false,
                supports_hi_dpi: false,
                current_scale_percent: None,
                recommended_scale_percent: None,
                scale_options: Vec::new(),
            });
        }
        let Some(info) = query_xrandr_output_modes(monitor) else {
            let cur = (monitor.width, monitor.height);
            return Ok(kuku_proto::DisplayModesSnapshot {
                current: cur,
                original: cur,
                modes: vec![kuku_proto::DisplayResolutionOption {
                    width: cur.0,
                    height: cur.1,
                    is_native: true,
                    has_hi_dpi: false,
                    has_lo_dpi: true,
                }],
                current_hi_dpi: false,
                supports_hi_dpi: false,
                current_scale_percent: None,
                recommended_scale_percent: None,
                scale_options: Vec::new(),
            });
        };
        let mut unique = info.modes;
        let cur = info.active;
        let orig = LINUX_SAVED_MODES
            .get_or_init(|| Mutex::new(std::collections::HashMap::new()))
            .lock()
            .ok()
            .and_then(|g| g.get(&info.connector).copied())
            .unwrap_or(cur);
        if !unique.contains(&orig) {
            unique.push(orig);
        }
        if !unique.contains(&cur) {
            unique.push(cur);
        }
        unique.sort_by_key(|a| std::cmp::Reverse(a.0 as u64 * a.1 as u64));
        let modes = unique
            .into_iter()
            .take(40)
            .map(|(w, h)| kuku_proto::DisplayResolutionOption {
                width: w,
                height: h,
                is_native: (w, h) == orig,
                has_hi_dpi: false,
                has_lo_dpi: true,
            })
            .collect();
        Ok(kuku_proto::DisplayModesSnapshot {
            current: cur,
            original: orig,
            modes,
            current_hi_dpi: false,
            supports_hi_dpi: false,
            current_scale_percent: None,
            recommended_scale_percent: None,
            scale_options: Vec::new(),
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let cur = (monitor.width, monitor.height);
        Ok(kuku_proto::DisplayModesSnapshot {
            current: cur,
            original: cur,
            modes: vec![kuku_proto::DisplayResolutionOption {
                width: cur.0,
                height: cur.1,
                is_native: true,
                has_hi_dpi: false,
                has_lo_dpi: true,
            }],
            current_hi_dpi: false,
            supports_hi_dpi: false,
            current_scale_percent: None,
            recommended_scale_percent: None,
            scale_options: Vec::new(),
        })
    }
}

pub fn set_monitor_display_resolution(
    monitor: &DesktopMonitorInfo,
    width: u32,
    height: u32,
    hi_dpi: Option<bool>,
    permanent: bool,
    scale_percent: Option<u32>,
) -> Result<kuku_proto::AppliedDisplayResolution, String> {
    #[cfg(target_os = "linux")]
    {
        let _ = hi_dpi;
        if monitor.id == super::ALL_MONITORS_TARGET_ID {
            return Err(
                "COMBINED_DESKTOP_FIXED_TOPOLOGY: display resolution cannot be changed on combined All Displays view"
                    .into(),
            );
        }
        if (width == 0 || height == 0) && scale_percent.is_some() {
            return Err(
                "DISPLAY_SCALE_UNSUPPORTED: 当前 Linux 桌面环境暂不支持远程动态调整系统缩放倍率"
                    .into(),
            );
        }
        let Some(info) = query_xrandr_output_modes(monitor) else {
            return Err("当前系统暂不支持远程切换物理屏幕分辨率".into());
        };
        let out_name = info.connector;
        let cur = info.active;
        let modes = info.modes;
        let saved_lock =
            LINUX_SAVED_MODES.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
        if width == 0 || height == 0 {
            let saved = saved_lock
                .lock()
                .ok()
                .and_then(|mut g| g.remove(&out_name))
                .unwrap_or(cur);
            let mode_arg = format!("{}x{}", saved.0, saved.1);
            let status = Command::new("xrandr")
                .args(["--output", &out_name, "--mode", &mode_arg])
                .status()
                .map_err(|e| format!("xrandr 恢复分辨率失败: {e}"))?;
            if !status.success() {
                return Err(format!("xrandr 恢复分辨率 {mode_arg} 失败"));
            }
            invalidate_monitor_cache();
            return Ok(kuku_proto::AppliedDisplayResolution {
                logical: saved,
                pixel: saved,
                hi_dpi: false,
                scale_percent: None,
            });
        }

        if !permanent && let Ok(mut g) = saved_lock.lock() {
            g.entry(out_name.clone()).or_insert(cur);
        }

        let (chosen_w, chosen_h) = if modes.contains(&(width, height)) {
            (width, height)
        } else if let Some(&(bw, bh)) = modes.iter().min_by(|a, b| {
            let pa = super::score_display_mode_fit(width, height, a.0, a.1);
            let pb = super::score_display_mode_fit(width, height, b.0, b.1);
            pa.partial_cmp(&pb).unwrap_or(std::cmp::Ordering::Equal)
        }) {
            (bw, bh)
        } else {
            (width, height)
        };

        let mode_arg = format!("{chosen_w}x{chosen_h}");
        let status = Command::new("xrandr")
            .args(["--output", &out_name, "--mode", &mode_arg])
            .status()
            .map_err(|e| format!("xrandr 切换分辨率失败: {e}"))?;
        if !status.success() {
            return Err(format!("xrandr 不支持切换至 {chosen_w}×{chosen_h}"));
        }
        if permanent && let Ok(mut g) = saved_lock.lock() {
            g.remove(&out_name);
        }
        invalidate_monitor_cache();
        Ok(kuku_proto::AppliedDisplayResolution {
            logical: (chosen_w, chosen_h),
            pixel: (chosen_w, chosen_h),
            hi_dpi: false,
            scale_percent: None,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (monitor, width, height, hi_dpi, permanent, scale_percent);
        Err("当前系统暂不支持远程切换物理屏幕分辨率".into())
    }
}

pub fn restore_all_display_resolutions() {
    #[cfg(target_os = "linux")]
    {
        let _ = set_host_cursor_hidden("all", false);
        if let Some(lock) = LINUX_SAVED_MODES.get()
            && let Ok(mut g) = lock.lock()
        {
            for (out_name, (w, h)) in g.drain() {
                let mode_arg = format!("{w}x{h}");
                let _ = Command::new("xrandr")
                    .args(["--output", &out_name, "--mode", &mode_arg])
                    .status();
            }
        }
        let _ = remove_virtual_display("all");
        invalidate_monitor_cache();
    }
}

#[cfg(target_os = "linux")]
static LINUX_VIRTUAL_OUTPUTS: OnceLock<Mutex<Vec<String>>> = OnceLock::new();

#[cfg(target_os = "linux")]
static LINUX_VDD_READY_CACHE: OnceLock<Mutex<(Instant, bool)>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn invalidate_linux_vdd_ready_cache() {
    if let Some(lk) = LINUX_VDD_READY_CACHE.get()
        && let Ok(mut g) = lk.lock()
    {
        g.0 = Instant::now()
            .checked_sub(Duration::from_secs(30))
            .unwrap_or_else(Instant::now);
    }
}

#[cfg(target_os = "linux")]
fn parse_xrandr_virtual_ready(txt: &str) -> bool {
    for line in txt.lines() {
        let trimmed = line.trim();
        if (trimmed.contains(" disconnected") || trimmed.contains(" connected"))
            && let Some(name) = trimmed.split_whitespace().next()
            && is_virtual_connector_name(name)
        {
            return true;
        }
    }
    false
}

pub fn is_virtual_display_ready() -> bool {
    #[cfg(target_os = "linux")]
    {
        if is_wayland_session() || !has_x11_env() {
            return false;
        }
        if LINUX_VIRTUAL_OUTPUTS
            .get()
            .and_then(|lk| lk.lock().ok())
            .is_some_and(|g| !g.is_empty())
        {
            return true;
        }
        let cache = LINUX_VDD_READY_CACHE.get_or_init(|| {
            let init = run_command_stdout_bounded(
                "xrandr",
                &["--current"],
                Duration::from_millis(700),
                256 * 1024,
            )
            .is_some_and(|out| parse_xrandr_virtual_ready(&String::from_utf8_lossy(&out)));
            Mutex::new((Instant::now(), init))
        });
        if let Ok(mut g) = cache.lock() {
            if g.0.elapsed() >= Duration::from_secs(30) {
                g.0 = Instant::now();
                g.1 = run_command_stdout_bounded(
                    "xrandr",
                    &["--current"],
                    Duration::from_millis(700),
                    256 * 1024,
                )
                .is_some_and(|out| parse_xrandr_virtual_ready(&String::from_utf8_lossy(&out)));
            }
            return g.1;
        }
        false
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

pub fn ensure_headless_virtual_display_if_needed() -> bool {
    false
}

pub fn on_headless_virtual_display_pref_changed(_enabled: bool) {}

pub fn virtual_display_host_status() -> super::VirtualDisplayHostStatus {
    #[cfg(target_os = "linux")]
    {
        let ready = is_virtual_display_ready();
        let mons = list_monitors();
        let phys_cnt = mons
            .iter()
            .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID && !m.is_virtual)
            .count() as u32;
        let virt_cnt = mons
            .iter()
            .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID && m.is_virtual)
            .count() as u32;
        super::VirtualDisplayHostStatus {
            supported: has_x11_env() && !is_wayland_session(),
            platform: "linux".to_owned(),
            driver_installed: ready,
            driver_active: ready || virt_cnt > 0,
            driver_name: if ready {
                "X11 xrandr VIRTUAL".to_owned()
            } else {
                String::new()
            },
            os_compatible: has_x11_env() && !is_wayland_session(),
            os_build: 0,
            iddcx_present: false,
            preferred_gpu: String::new(),
            physical_display_count: phys_cnt,
            virtual_display_count: virt_cnt,
            basic_display_only: false,
            headless_takeover_active: false,
            headless_auto_enabled: super::is_headless_virtual_display_enabled(),
            can_silent_install: false,
            status_code: if ready {
                "ready".to_owned()
            } else {
                "unsupported".to_owned()
            },
            detail: if ready {
                format!("X11 VIRTUAL output ready · {phys_cnt} physical / {virt_cnt} virtual")
            } else {
                "Requires X11 virtual output (xserver-xorg-video-dummy / Intel VirtualHeads)".to_owned()
            },
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        super::VirtualDisplayHostStatus {
            supported: false,
            platform: std::env::consts::OS.to_owned(),
            driver_installed: false,
            driver_active: false,
            driver_name: String::new(),
            os_compatible: false,
            os_build: 0,
            iddcx_present: false,
            preferred_gpu: String::new(),
            physical_display_count: 0,
            virtual_display_count: 0,
            basic_display_only: false,
            headless_takeover_active: false,
            headless_auto_enabled: super::is_headless_virtual_display_enabled(),
            can_silent_install: false,
            status_code: "unsupported".to_owned(),
            detail: "Virtual display host management is only supported on desktop hosts".to_owned(),
        }
    }
}

pub fn prepare_virtual_display_driver(
    activate_now: bool,
) -> Result<super::VirtualDisplayHostStatus, String> {
    prepare_virtual_display_driver_with_preset(activate_now, None, None, None)
}

pub fn prepare_virtual_display_driver_with_preset(
    activate_now: bool,
    width: Option<u32>,
    height: Option<u32>,
    hi_dpi: Option<bool>,
) -> Result<super::VirtualDisplayHostStatus, String> {
    if activate_now {
        let w = width.unwrap_or(1920).clamp(800, 3840);
        let h = height.unwrap_or(1080).clamp(600, 2160);
        let _ = create_virtual_display(w, h, 60, hi_dpi.unwrap_or(false), None, None)?;
    }
    Ok(virtual_display_host_status())
}

pub fn create_virtual_display(
    width: u32,
    height: u32,
    refresh_rate: u32,
    _hi_dpi: bool,
    _name: Option<&str>,
    _scale_percent: Option<u32>,
) -> Result<String, String> {
    #[cfg(target_os = "linux")]
    {
        if list_monitors().is_empty() {
            return Err("CAPABILITY_UNSUPPORTED: Linux desktop screen capture is inactive".into());
        }
        let w = width.clamp(800, 3840);
        let h = height.clamp(600, 2160);
        let hz = refresh_rate.clamp(30, 144);
        let Some(stdout) =
            run_command_stdout_bounded("xrandr", &["--query"], Duration::from_millis(900), 256 * 1024)
        else {
            return Err("VIRTUAL_DISPLAY_XRANDR_MISSING: xrandr is unavailable or host is Wayland-only".into());
        };
        let txt = String::from_utf8_lossy(&stdout);
        let mut primary_out: Option<String> = None;
        let mut disconnected_virt: Option<String> = None;
        for line in txt.lines() {
            let trimmed = line.trim();
            if trimmed.contains(" connected") && primary_out.is_none() {
                primary_out = trimmed.split_whitespace().next().map(str::to_owned);
            } else if trimmed.contains(" disconnected")
                && let Some(name) = trimmed.split_whitespace().next()
                && is_virtual_connector_name(name)
            {
                disconnected_virt = Some(name.to_owned());
                break;
            }
        }
        let Some(vout) = disconnected_virt else {
            return Err("VIRTUAL_DISPLAY_NO_FREE_OUTPUT: no disconnected VIRTUAL output exposed by X11 driver".into());
        };
        let mode_name = format!("KuKu_{w}x{h}_{hz}");
        if let Ok(cvt) = Command::new("cvt")
            .args([w.to_string(), h.to_string(), hz.to_string()])
            .output()
        {
            let cvt_txt = String::from_utf8_lossy(&cvt.stdout);
            if let Some(modeline) = cvt_txt.lines().find(|l| l.trim_start().starts_with("Modeline")) {
                let parts: Vec<&str> = modeline.split_whitespace().skip(2).collect();
                if !parts.is_empty() {
                    let mut newmode_args = vec!["--newmode", &mode_name];
                    newmode_args.extend(parts);
                    let _ = Command::new("xrandr").args(&newmode_args).status();
                }
            }
        }
        let _ = Command::new("xrandr")
            .args(["--addmode", &vout, &mode_name])
            .status();
        let mut enable_args = vec![
            "--output".to_owned(),
            vout.clone(),
            "--mode".to_owned(),
            mode_name,
        ];
        if let Some(p) = primary_out {
            enable_args.push("--right-of".into());
            enable_args.push(p);
        }
        let ok = Command::new("xrandr")
            .args(&enable_args)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            return Err(format!("VIRTUAL_DISPLAY_ENABLE_FAILED: failed to enable virtual output {vout}"));
        }
        let store = LINUX_VIRTUAL_OUTPUTS.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(mut g) = store.lock()
            && !g.contains(&vout)
        {
            g.push(vout.clone());
        }
        invalidate_monitor_cache();
        invalidate_linux_vdd_ready_cache();
        let mons = list_monitors();
        let resolved_id = mons
            .iter()
            .find(|m| m.native_id == fnv1a_str_id(&vout))
            .map(|m| m.id.clone())
            .unwrap_or_else(|| format!("display-{}", mons.len().saturating_sub(1)));
        Ok(resolved_id)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (width, height, refresh_rate);
        Err("CAPABILITY_UNSUPPORTED: virtual displays are unavailable on this target".into())
    }
}

pub fn remove_virtual_display(target_id: &str) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        let clean = target_id.trim();
        if clean == super::ALL_MONITORS_TARGET_ID {
            return Err(
                "VIRTUAL_DISPLAY_PHYSICAL_PROTECTED: combined desktop target cannot be removed"
                    .into(),
            );
        }
        let is_all = clean.is_empty() || clean.eq_ignore_ascii_case("all");
        let tracked = LINUX_VIRTUAL_OUTPUTS
            .get()
            .and_then(|lk| lk.lock().ok())
            .map(|g| g.clone())
            .unwrap_or_default();
        if is_all {
            let Some(stdout) = run_command_stdout_bounded(
                "xrandr",
                &["--query"],
                Duration::from_millis(900),
                256 * 1024,
            ) else {
                // Never blindly run `xrandr --output ... --off` when we cannot verify active CRTCs.
                return Ok(());
            };
            let txt = String::from_utf8_lossy(&stdout);
            let to_disable = select_removable_linux_virtual_outputs(&txt, &tracked, None, None);
            let mut disabled_ok: Vec<String> = Vec::new();
            for name in &to_disable {
                if run_command_status_bounded(
                    "xrandr",
                    &["--output", name, "--off"],
                    Duration::from_millis(1500),
                ) {
                    disabled_ok.push(name.clone());
                }
            }
            if !tracked.is_empty()
                && let Some(lk) = LINUX_VIRTUAL_OUTPUTS.get()
                && let Ok(mut g) = lk.lock()
            {
                let summaries = parse_xrandr_output_summaries(&txt);
                g.retain(|n| {
                    !disabled_ok.iter().any(|d| d.eq_ignore_ascii_case(n))
                        && summaries
                            .iter()
                            .any(|s| s.name.eq_ignore_ascii_case(n) && s.has_active_crtc)
                });
            }
            if !disabled_ok.is_empty() {
                invalidate_monitor_cache();
                invalidate_linux_vdd_ready_cache();
            }
            return Ok(());
        }

        let mons = list_monitors();
        if let Some(m) = mons.iter().find(|m| m.id == clean)
            && !m.is_virtual
        {
            return Err("VIRTUAL_DISPLAY_PHYSICAL_PROTECTED: physical displays cannot be removed".into());
        }

        let target_native = mons
            .iter()
            .find(|m| m.id == clean && m.is_virtual)
            .map(|m| m.native_id);

        let Some(stdout) = run_command_stdout_bounded(
            "xrandr",
            &["--query"],
            Duration::from_millis(900),
            256 * 1024,
        ) else {
            return Err("VIRTUAL_DISPLAY_NOT_FOUND: xrandr unavailable".into());
        };
        let txt = String::from_utf8_lossy(&stdout);
        let candidates =
            select_removable_linux_virtual_outputs(&txt, &tracked, Some(clean), target_native);
        let Some(out_name) = candidates.into_iter().next() else {
            if mons
                .iter()
                .any(|m| m.id == clean && (m.is_primary || mons.len() <= 1))
            {
                return Err(
                    "VIRTUAL_DISPLAY_PHYSICAL_PROTECTED: primary or sole display cannot be removed"
                        .into(),
                );
            }
            return Err("VIRTUAL_DISPLAY_NOT_FOUND: no matching virtual display found".into());
        };
        let off_ok = run_command_status_bounded(
            "xrandr",
            &["--output", &out_name, "--off"],
            Duration::from_millis(1500),
        );
        if off_ok {
            if let Some(lk) = LINUX_VIRTUAL_OUTPUTS.get()
                && let Ok(mut g) = lk.lock()
            {
                g.retain(|n| !n.eq_ignore_ascii_case(&out_name));
            }
            invalidate_monitor_cache();
            invalidate_linux_vdd_ready_cache();
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = target_id;
        Ok(())
    }
}

#[cfg(target_os = "linux")]
static LINUX_SESSION_LOCKED_CACHE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static LINUX_LOCK_WATCHER_STARTED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static LINUX_LOCK_WATCHER_HEALTHY: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
pub(crate) fn is_session_locked_fast() -> bool {
    LINUX_LOCK_WATCHER_HEALTHY.load(Ordering::Acquire)
        && LINUX_SESSION_LOCKED_CACHE.load(Ordering::Acquire)
}

#[cfg(target_os = "linux")]
async fn next_zbus_stream_item<S>(stream: &mut S) -> Option<S::Item>
where
    S: zbus::export::futures_core::Stream + Unpin,
{
    std::future::poll_fn(|cx| std::pin::Pin::new(&mut *stream).poll_next(cx)).await
}

#[cfg(target_os = "linux")]
async fn watch_screensaver_bus() -> bool {
    let Ok(conn) = zbus::Connection::session().await else {
        return false;
    };
    let mut subscribed = false;
    for (dest, path, iface) in [
        (
            "org.freedesktop.ScreenSaver",
            "/org/freedesktop/ScreenSaver",
            "org.freedesktop.ScreenSaver",
        ),
        (
            "org.freedesktop.ScreenSaver",
            "/ScreenSaver",
            "org.freedesktop.ScreenSaver",
        ),
        (
            "org.gnome.ScreenSaver",
            "/org/gnome/ScreenSaver",
            "org.gnome.ScreenSaver",
        ),
    ] {
        let Ok(builder) = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(&conn)
            .destination(dest)
            .and_then(|b| b.path(path))
            .and_then(|b| b.interface(iface))
        else {
            continue;
        };
        let Ok(proxy) = builder
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
        else {
            continue;
        };
        if let Ok(reply) = proxy.call_method("GetActive", &()).await
            && let Ok(active) = reply.body().deserialize::<bool>()
        {
            LINUX_SESSION_LOCKED_CACHE.store(active, Ordering::Release);
            if let Ok(mut sigs) = proxy.receive_signal("ActiveChanged").await {
                subscribed = true;
                LINUX_LOCK_WATCHER_HEALTHY.store(true, Ordering::Release);
                tokio::spawn(async move {
                    let _proxy_keep = proxy;
                    while let Some(msg) = next_zbus_stream_item(&mut sigs).await {
                        if let Ok(active) = msg.body().deserialize::<bool>() {
                            LINUX_SESSION_LOCKED_CACHE.store(active, Ordering::Release);
                        }
                    }
                    LINUX_LOCK_WATCHER_HEALTHY.store(false, Ordering::Release);
                });
                break;
            }
        }
    }
    subscribed
}

#[cfg(target_os = "linux")]
async fn watch_login1_session_lock() -> bool {
    let Ok(conn) = zbus::Connection::system().await else {
        return false;
    };
    let mgr = match zbus::proxy::Builder::<zbus::Proxy<'_>>::new(&conn)
        .destination("org.freedesktop.login1")
        .and_then(|b| b.path("/org/freedesktop/login1"))
        .and_then(|b| b.interface("org.freedesktop.login1.Manager"))
    {
        Ok(b) => match b
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
        {
            Ok(p) => p,
            Err(_) => return false,
        },
        Err(_) => return false,
    };

    let sid = non_empty_env("XDG_SESSION_ID").unwrap_or_else(|| "auto".to_owned());
    let sess_path: zbus::zvariant::OwnedObjectPath = match mgr.call_method("GetSession", &(sid.as_str(),)).await {
        Ok(m) => match m.body().deserialize() {
            Ok(p) => p,
            Err(_) => return false,
        },
        Err(_) => {
            let Ok(m) = mgr.call_method("GetSession", &("auto",)).await else {
                return false;
            };
            let Ok(p) = m.body().deserialize() else {
                return false;
            };
            p
        }
    };

    let Ok(sess_builder) = zbus::proxy::Builder::<zbus::Proxy<'_>>::new(&conn)
        .destination("org.freedesktop.login1")
        .and_then(|b| b.path(sess_path))
        .and_then(|b| b.interface("org.freedesktop.login1.Session"))
    else {
        return false;
    };
    let Ok(sess_proxy) = sess_builder
        .cache_properties(zbus::proxy::CacheProperties::Yes)
        .build()
        .await
    else {
        return false;
    };
    if let Ok(hint) = sess_proxy.get_property::<bool>("LockedHint").await {
        LINUX_SESSION_LOCKED_CACHE.store(hint, Ordering::Release);
    }
    let Ok(mut lock_sig) = sess_proxy.receive_signal("Lock").await else {
        return false;
    };
    let Ok(mut unlock_sig) = sess_proxy.receive_signal("Unlock").await else {
        return false;
    };
    let mut hint_stream = sess_proxy.receive_property_changed::<bool>("LockedHint").await;
    LINUX_LOCK_WATCHER_HEALTHY.store(true, Ordering::Release);

    tokio::spawn(async move {
        let _keep = (conn, mgr, sess_proxy);
        loop {
            tokio::select! {
                msg = next_zbus_stream_item(&mut lock_sig) => {
                    if msg.is_none() { break; }
                    LINUX_SESSION_LOCKED_CACHE.store(true, Ordering::Release);
                }
                msg = next_zbus_stream_item(&mut unlock_sig) => {
                    if msg.is_none() { break; }
                    LINUX_SESSION_LOCKED_CACHE.store(false, Ordering::Release);
                }
                prop = next_zbus_stream_item(&mut hint_stream) => {
                    let Some(p) = prop else { break; };
                    if let Ok(v) = p.get().await {
                        LINUX_SESSION_LOCKED_CACHE.store(v, Ordering::Release);
                    }
                }
            }
        }
        LINUX_LOCK_WATCHER_HEALTHY.store(false, Ordering::Release);
    });
    true
}

#[cfg(target_os = "linux")]
fn ensure_linux_lockscreen_watcher() {
    if cfg!(test) || crate::linux_service::is_linux_prelogin_service_mode() || !has_gui_session() {
        return;
    }
    if LINUX_LOCK_WATCHER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-linux-lock-watch".into())
        .spawn(|| {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return;
            };
            rt.block_on(async {
                for attempt in 0..3 {
                    let s1 = watch_screensaver_bus().await;
                    let s2 = watch_login1_session_lock().await;
                    if s1 || s2 {
                        LINUX_LOCK_WATCHER_HEALTHY.store(true, Ordering::Release);
                        std::future::pending::<()>().await;
                        return;
                    }
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                }
            });
        });
}

pub fn query_session_lock_state() -> (bool, bool) {
    #[cfg(target_os = "linux")]
    {
        let logged_in = has_gui_session() || non_empty_env("XDG_SESSION_ID").is_some();
        ensure_linux_lockscreen_watcher();
        if LINUX_LOCK_WATCHER_HEALTHY.load(Ordering::Acquire) {
            return (logged_in, LINUX_SESSION_LOCKED_CACHE.load(Ordering::Acquire));
        }
        if let Some(out) = run_command_stdout_bounded(
            "loginctl",
            &["show-session", "auto", "-p", "LockedHint", "--value"],
            Duration::from_millis(700),
            4096,
        ) && let Some(locked) = parse_loginctl_locked_hint(&String::from_utf8_lossy(&out))
        {
            LINUX_SESSION_LOCKED_CACHE.store(locked, Ordering::Release);
            return (true, locked);
        }
        if let Some(sid) = non_empty_env("XDG_SESSION_ID")
            && let Some(out) = run_command_stdout_bounded(
                "loginctl",
                &["show-session", &sid, "-p", "LockedHint"],
                Duration::from_millis(700),
                4096,
            )
            && let Some(locked) = parse_loginctl_locked_hint(&String::from_utf8_lossy(&out))
        {
            LINUX_SESSION_LOCKED_CACHE.store(locked, Ordering::Release);
            return (true, locked);
        }
        (logged_in, false)
    }
    #[cfg(not(target_os = "linux"))]
    {
        (true, false)
    }
}

#[cfg(any(target_os = "linux", test))]
fn can_inject_ascii_password_cleanly(secret: &str) -> bool {
    !secret.is_empty()
        && secret.len() <= 1024
        && secret
            .chars()
            .all(|ch| (' '..='~').contains(&ch) && ascii_char_to_linux_evdev(ch).is_some())
}

#[cfg(target_os = "linux")]
pub(crate) fn verify_linux_lock_or_prelogin_fresh() -> bool {
    if crate::linux_service::is_linux_prelogin_service_mode() {
        let Some(list_out) = run_command_stdout_bounded(
            "loginctl",
            &["list-sessions", "--no-legend"],
            Duration::from_millis(700),
            8192,
        ) else {
            return false;
        };
        let listing = String::from_utf8_lossy(&list_out);
        let mut saw_greeter_or_locked = false;
        for line in listing.lines() {
            let Some(sid) = line.split_whitespace().next() else {
                continue;
            };
            let Some(info_out) = run_command_stdout_bounded(
                "loginctl",
                &[
                    "show-session",
                    sid,
                    "-p",
                    "Seat",
                    "-p",
                    "Active",
                    "-p",
                    "Class",
                    "-p",
                    "Type",
                    "-p",
                    "LockedHint",
                ],
                Duration::from_millis(500),
                4096,
            ) else {
                return false;
            };
            let info = String::from_utf8_lossy(&info_out);
            let mut seat = "";
            let mut active = false;
            let mut class = "";
            let mut stype = "";
            let mut locked_hint = false;
            for kv in info.lines() {
                if let Some(v) = kv.strip_prefix("Seat=") {
                    seat = v.trim();
                } else if let Some(v) = kv.strip_prefix("Active=") {
                    active = v.trim().eq_ignore_ascii_case("yes");
                } else if let Some(v) = kv.strip_prefix("Class=") {
                    class = v.trim();
                } else if let Some(v) = kv.strip_prefix("Type=") {
                    stype = v.trim();
                } else if let Some(v) = kv.strip_prefix("LockedHint=") {
                    locked_hint = v.trim().eq_ignore_ascii_case("yes");
                }
            }
            if !seat.eq_ignore_ascii_case("seat0") || !active {
                continue;
            }
            if class.eq_ignore_ascii_case("greeter") || locked_hint {
                saw_greeter_or_locked = true;
            } else if matches!(stype, "x11" | "wayland") && class.eq_ignore_ascii_case("user") {
                return false;
            }
        }
        return saw_greeter_or_locked;
    }

    if let Some(out) = run_command_stdout_bounded(
        "loginctl",
        &["show-session", "auto", "-p", "LockedHint", "--value"],
        Duration::from_millis(700),
        4096,
    ) && let Some(locked) = parse_loginctl_locked_hint(&String::from_utf8_lossy(&out))
    {
        return locked;
    }
    if let Some(sid) = non_empty_env("XDG_SESSION_ID")
        && let Some(out) = run_command_stdout_bounded(
            "loginctl",
            &["show-session", &sid, "-p", "LockedHint"],
            Duration::from_millis(700),
            4096,
        )
        && let Some(locked) = parse_loginctl_locked_hint(&String::from_utf8_lossy(&out))
    {
        return locked;
    }
    // Fail closed when lock state cannot be freshly confirmed via logind; never rely on stale cache.
    false
}

#[cfg(target_os = "linux")]
pub(crate) fn unlock_password_field_root_uinput(password: Option<&str>) -> bool {
    if !verify_linux_lock_or_prelogin_fresh() {
        return false;
    }
    let Some(secret) = password else {
        let _ = send_key_combo_root_uinput("wake_screen");
        std::thread::sleep(Duration::from_millis(250));
        return verify_linux_lock_or_prelogin_fresh();
    };
    if !can_inject_ascii_password_cleanly(secret) || !verify_linux_lock_or_prelogin_fresh() {
        return false;
    }
    // Inject strictly in-process through `/dev/uinput`: never clipboard, never CLI args (`wtype`/`xdotool`).
    let typed = with_uinput_injector(|inj| {
        if inj.inject_ascii_text(secret) {
            Ok(())
        } else {
            Err(())
        }
    })
    .is_some();
    if !typed || !verify_linux_lock_or_prelogin_fresh() {
        return false;
    }
    with_uinput_injector(|inj| {
        if inj.inject_key(28, true) && inj.inject_key(28, false) {
            Ok(())
        } else {
            Err(())
        }
    })
    .is_some()
}

pub(crate) fn unlock_password_field(password: Option<&str>) -> bool {
    #[cfg(target_os = "linux")]
    {
        if crate::linux_service::is_linux_prelogin_service_mode() {
            return unlock_password_field_root_uinput(password);
        }
        if crate::linux::helper_ipc::is_helper_connected_or_available() {
            if !verify_linux_lock_or_prelogin_fresh() {
                return false;
            }
            return crate::linux::helper_ipc::helper_desktop_unlock(password).unwrap_or(false);
        }
        // X11-only in-process XTest fallback (never spawns `xdotool` CLI with secret args).
        if !has_x11_env() || is_wayland_session() || !verify_linux_lock_or_prelogin_fresh() {
            return false;
        }
        let Some(secret) = password else {
            let _ = send_key_combo("wake_screen");
            std::thread::sleep(Duration::from_millis(250));
            return verify_linux_lock_or_prelogin_fresh();
        };
        if !can_inject_ascii_password_cleanly(secret)
            || !secret.chars().all(|c| ascii_char_to_x11_keysym(c).is_some())
            || !verify_linux_lock_or_prelogin_fresh()
        {
            return false;
        }
        with_xtest_conn(|conn| {
            let shift_kc = conn.resolve_keycode(0xFFE1);
            let ret_kc = conn.resolve_keycode(0xFF0D).ok_or(())?;
            let (_, had_err) = conn.x11.with_error_trap(|| unsafe {
                for ch in secret.chars() {
                    if let Some((ks, need_shift)) = ascii_char_to_x11_keysym(ch)
                        && let Some(kc) = conn.resolve_keycode(ks)
                    {
                        if need_shift && let Some(skc) = shift_kc {
                            let _ = (conn.xtst.fake_key)(conn.dpy, skc, 1, 0);
                        }
                        let _ = (conn.xtst.fake_key)(conn.dpy, kc, 1, 0);
                        let _ = (conn.xtst.fake_key)(conn.dpy, kc, 0, 0);
                        if need_shift && let Some(skc) = shift_kc {
                            let _ = (conn.xtst.fake_key)(conn.dpy, skc, 0, 0);
                        }
                    }
                }
                let _ = (conn.xtst.fake_key)(conn.dpy, ret_kc, 1, 0);
                let _ = (conn.xtst.fake_key)(conn.dpy, ret_kc, 0, 0);
                let _ = (conn.x11.flush)(conn.dpy);
            });
            if had_err { Err(()) } else { Ok(()) }
        })
        .is_some()
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = password;
        false
    }
}

pub fn inspect_ui_tree(
    _monitor: &DesktopMonitorInfo,
    _max_depth: u8,
    _max_nodes: u16,
    _clickable_only: bool,
) -> Result<(String, u32, u32, Vec<kuku_proto::UiNodeSummary>, bool), String> {
    Err("CAPABILITY_UNSUPPORTED: semantic UI tree is not exposed on this desktop environment".into())
}

#[cfg(target_os = "linux")]
static PRIVACY_EMERGENCY_EXITED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
type PrivacyEmergencyCallback = std::sync::Arc<dyn Fn() + Send + Sync + 'static>;

#[cfg(target_os = "linux")]
static PRIVACY_EMERGENCY_CALLBACK: OnceLock<Mutex<Option<PrivacyEmergencyCallback>>> =
    OnceLock::new();

#[cfg(target_os = "linux")]
struct ActiveLinuxPrivacySession {
    session_id: u64,
    is_wayland: bool,
    helper_engaged: bool,
    prelogin_guard:
        Option<std::sync::Arc<Mutex<crate::linux::privacy_curtain::LinuxPrivacyGuard>>>,
    dimmed_x11_outputs: Vec<String>,
    stop_flag: std::sync::Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "linux")]
static NEXT_PRIVACY_SESSION_ID: AtomicU64 = AtomicU64::new(1);

#[cfg(target_os = "linux")]
static LINUX_PRIVACY_RUNTIME: OnceLock<Mutex<Option<ActiveLinuxPrivacySession>>> = OnceLock::new();

#[cfg(target_os = "linux")]
fn clear_linux_privacy_runtime_if_session_matches(session_id: u64) {
    if let Ok(mut g) = LINUX_PRIVACY_RUNTIME
        .get_or_init(|| Mutex::new(None))
        .lock()
        && g.as_ref().is_some_and(|s| s.session_id == session_id)
    {
        *g = None;
    }
}

#[cfg(target_os = "linux")]
pub fn register_privacy_emergency_exit_callback(
    cb: std::sync::Arc<dyn Fn() + Send + Sync + 'static>,
) {
    let cell = PRIVACY_EMERGENCY_CALLBACK.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some(cb);
    }
}

#[cfg(target_os = "linux")]
static LINUX_HOST_GUARD_DODGE_HOOK: OnceLock<
    std::sync::Arc<dyn Fn(i32, i32) + Send + Sync + 'static>,
> = OnceLock::new();

#[cfg(target_os = "linux")]
pub fn register_linux_host_guard_dodge_hook(
    cb: std::sync::Arc<dyn Fn(i32, i32) + Send + Sync + 'static>,
) {
    let _ = LINUX_HOST_GUARD_DODGE_HOOK.set(cb);
}

#[cfg(target_os = "linux")]
pub fn clear_host_guard_dodge_state() {
    // Dodge state is cleared synchronously inside `desktop_tray.rs` when repositioning/hiding.
}

#[cfg(target_os = "linux")]
fn fire_linux_host_guard_dodge_hook(sx: i32, sy: i32) {
    if let Some(cb) = LINUX_HOST_GUARD_DODGE_HOOK.get() {
        cb(sx, sy);
    }
}

#[cfg(target_os = "linux")]
pub fn take_privacy_emergency_exited() -> bool {
    PRIVACY_EMERGENCY_EXITED.swap(false, Ordering::AcqRel)
}

#[cfg(target_os = "linux")]
fn fire_privacy_emergency_exit_callback() {
    let cb = PRIVACY_EMERGENCY_CALLBACK
        .get()
        .and_then(|c| c.lock().ok().and_then(|g| g.clone()));
    if let Some(f) = cb {
        f();
    }
}

#[cfg(target_os = "linux")]
static LINUX_X11_DIMMED_EVER: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
fn restore_x11_outputs(prev: Vec<String>) {
    if !has_x11_env() {
        return;
    }
    let Some(stdout) = run_command_stdout_bounded(
        "xrandr",
        &["--query"],
        Duration::from_millis(900),
        256 * 1024,
    ) else {
        return;
    };
    let txt = String::from_utf8_lossy(&stdout);
    let targets = select_x11_brightness_restore_outputs(&txt, &prev);
    for name in targets {
        let _ = run_command_status_bounded(
            "xrandr",
            &["--output", &name, "--brightness", "1.0"],
            Duration::from_millis(1500),
        );
    }
}

#[cfg(target_os = "linux")]
fn dim_x11_outputs() -> Vec<String> {
    let mut dimmed = Vec::new();
    if !has_x11_env() {
        return dimmed;
    }
    if let Some(stdout) = run_command_stdout_bounded(
        "xrandr",
        &["--query"],
        Duration::from_millis(900),
        256 * 1024,
    ) {
        let txt = String::from_utf8_lossy(&stdout);
        for out in parse_xrandr_output_summaries(&txt) {
            if out.has_active_crtc
                && run_command_status_bounded(
                    "xrandr",
                    &["--output", &out.name, "--brightness", "0.0"],
                    Duration::from_millis(1500),
                )
            {
                dimmed.push(out.name);
            }
        }
    }
    if !dimmed.is_empty() {
        LINUX_X11_DIMMED_EVER.store(true, Ordering::Release);
    }
    dimmed
}

#[cfg(target_os = "linux")]
fn teardown_linux_privacy_session(restore_x11_when_empty: bool) {
    let taken = LINUX_PRIVACY_RUNTIME
        .get_or_init(|| Mutex::new(None))
        .lock()
        .ok()
        .and_then(|mut g| g.take());
    if let Some(mut sess) = taken {
        sess.stop_flag.store(true, Ordering::Release);
        if let Some(jh) = sess.worker.take() {
            let _ = jh.join();
        }
        let had_prelogin_guard = sess.prelogin_guard.is_some();
        if let Some(pg) = sess.prelogin_guard.take()
            && let Ok(mut guard) = pg.lock()
        {
            guard.release_now();
        }
        if sess.helper_engaged && !crate::linux_service::is_linux_prelogin_service_mode() {
            let _ = crate::linux::helper_ipc::helper_set_privacy_blackout(false, false, false);
        }
        if !sess.is_wayland && !had_prelogin_guard {
            if !sess.dimmed_x11_outputs.is_empty() {
                restore_x11_outputs(sess.dimmed_x11_outputs);
            }
            LINUX_X11_DIMMED_EVER.store(false, Ordering::Release);
        }
    } else if restore_x11_when_empty
        && !is_wayland_session()
        && !crate::linux_service::is_linux_prelogin_service_mode()
        && LINUX_X11_DIMMED_EVER.swap(false, Ordering::AcqRel)
    {
        restore_x11_outputs(Vec::new());
    }
}

#[cfg(target_os = "linux")]
fn sleep_interruptible(stop_flag: &AtomicBool, total_ms: u64) -> bool {
    let mut elapsed = 0u64;
    while elapsed < total_ms {
        if stop_flag.load(Ordering::Acquire) {
            return true;
        }
        let step = (total_ms - elapsed).min(100);
        std::thread::sleep(Duration::from_millis(step));
        elapsed += step;
    }
    stop_flag.load(Ordering::Acquire)
}

#[cfg(target_os = "linux")]
pub fn shutdown_for_process_exit() {
    crate::linux::audio_capture::shutdown_for_process_exit();
    teardown_linux_privacy_session(false);
    super::set_blackout_cursor_cloak(false);
}

#[cfg(any(target_os = "linux", test))]
pub fn check_linux_privacy_blackout_support(
    enabled: bool,
    is_wayland: bool,
    mutter_gamma_ok: bool,
    helper_backlight_ok: bool,
) -> Result<(), String> {
    if enabled && is_wayland && !mutter_gamma_ok && !helper_backlight_ok {
        return Err(crate::linux::privacy_curtain::format_wayland_unsupported_error(
            "当前 Wayland 合成器不支持 Mutter DisplayConfig Gamma LUT 调暗，且未检测到 Root Helper 可控背光 (/sys/class/backlight/*)",
        ));
    }
    Ok(())
}

/// Linux Real Privacy Curtain (`Issue #48`):
/// - On GNOME/Mutter Wayland: Layer 1 CRTC gamma LUT blackout via `org.gnome.Mutter.DisplayConfig`
///   (keeping PipeWire `ScreenCast` & DRM `GETFB2` alive, periodically re-asserted against `gsd-color`)
///   + Layer 2 Root Helper backlight off (`/sys/class/backlight/*`) and `evdev` `EVIOCGRAB` input lock.
/// - On X11: `xrandr --brightness 0.0` + Layer 2 Root Helper `evdev` input lock if connected.
pub fn set_privacy_blackout(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "linux")]
    {
        if cfg!(test) {
            return Ok(());
        }
        if !enabled {
            teardown_linux_privacy_session(true);
            PRIVACY_EMERGENCY_EXITED.store(false, Ordering::Release);
            return Ok(());
        }

        // Tear down any previous active curtain cleanly before re-enabling.
        teardown_linux_privacy_session(false);
        PRIVACY_EMERGENCY_EXITED.store(false, Ordering::Release);

        let wayland = is_wayland_session();
        let is_prelogin = crate::linux_service::is_linux_prelogin_service_mode();

        // Pre-login service mode runs as root without a user desktop session D-Bus:
        // engage LinuxPrivacyGuard directly instead of silently succeeding.
        if is_prelogin {
            let mut guard = crate::linux::privacy_curtain::LinuxPrivacyGuard::new();
            let resp = guard.enable(true, true);
            if !resp.backlight_dimmed {
                guard.release_now();
                super::set_blackout_cursor_cloak(false);
                return Err(
                    crate::linux::privacy_curtain::format_wayland_unsupported_error(
                        resp.message.as_deref().unwrap_or(
                            "no controllable /sys/class/backlight found in pre-login service mode",
                        ),
                    ),
                );
            }
            let session_id = NEXT_PRIVACY_SESSION_ID.fetch_add(1, Ordering::Relaxed);
            let shared_guard = std::sync::Arc::new(Mutex::new(guard));
            let worker_guard = std::sync::Arc::clone(&shared_guard);
            let stop_flag = std::sync::Arc::new(AtomicBool::new(false));
            let thread_stop = std::sync::Arc::clone(&stop_flag);
            let worker = match std::thread::Builder::new()
                .name("kuku-linux-privacy-hb".into())
                .spawn(move || {
                    let mut emergency_triggered = false;
                    while !sleep_interruptible(
                        &thread_stop,
                        crate::linux::privacy_curtain::PRIVACY_HEARTBEAT_INTERVAL_MS,
                    ) {
                        let hb = worker_guard.lock().ok().map(|g| g.heartbeat());
                        match hb {
                            Some(r) if r.emergency_exited => {
                                emergency_triggered = true;
                                break;
                            }
                            Some(r) if r.ok => {}
                            _ => {
                                emergency_triggered = true;
                                break;
                            }
                        }
                    }
                    if let Ok(mut g) = worker_guard.lock() {
                        g.release_now();
                    }
                    if emergency_triggered {
                        clear_linux_privacy_runtime_if_session_matches(session_id);
                        PRIVACY_EMERGENCY_EXITED.store(true, Ordering::Release);
                        super::set_blackout_cursor_cloak(false);
                        fire_privacy_emergency_exit_callback();
                    }
                }) {
                Ok(jh) => jh,
                Err(e) => {
                    if let Ok(mut g) = shared_guard.lock() {
                        g.release_now();
                    }
                    super::set_blackout_cursor_cloak(false);
                    return Err(format!("failed to spawn privacy heartbeat thread: {e}"));
                }
            };
            if let Ok(mut g) = LINUX_PRIVACY_RUNTIME
                .get_or_init(|| Mutex::new(None))
                .lock()
            {
                *g = Some(ActiveLinuxPrivacySession {
                    session_id,
                    is_wayland: wayland,
                    helper_engaged: false,
                    prelogin_guard: Some(shared_guard),
                    dimmed_x11_outputs: Vec::new(),
                    stop_flag,
                    worker: Some(worker),
                });
            }
            return Ok(());
        }

        if wayland {
            // Layer 1: GNOME/Mutter DisplayConfig CRTC gamma blackout.
            let mut mutter_guard =
                crate::linux::privacy_curtain::mutter_gamma::MutterGammaGuard::default();
            let mutter_res = mutter_guard.save_and_blackout();
            let mutter_ok = mutter_res.is_ok();

            // Layer 2: Root Helper backlight off + evdev EVIOCGRAB local input lock.
            let helper_resp =
                crate::linux::helper_ipc::helper_set_privacy_blackout(true, true, true);
            let backlight_dimmed = helper_resp.as_ref().is_some_and(|r| r.backlight_dimmed);
            let helper_engaged = helper_resp
                .as_ref()
                .is_some_and(|r| r.ok || r.input_locked || r.backlight_dimmed);

            if let Err(err) = check_linux_privacy_blackout_support(
                true,
                true,
                mutter_ok,
                backlight_dimmed,
            ) {
                if helper_engaged {
                    let _ =
                        crate::linux::helper_ipc::helper_set_privacy_blackout(false, false, false);
                }
                mutter_guard.restore();
                super::set_blackout_cursor_cloak(false);
                let mut detail_parts = Vec::new();
                if let Err(m_err) = mutter_res {
                    detail_parts.push(m_err);
                }
                match helper_resp.and_then(|r| r.message) {
                    Some(h_msg) => detail_parts.push(format!("helper: {h_msg}")),
                    None if !backlight_dimmed => {
                        detail_parts.push("no helper backlight control available".to_owned());
                    }
                    None => {}
                }
                let detail = if detail_parts.is_empty() {
                    err
                } else {
                    crate::linux::privacy_curtain::format_wayland_unsupported_error(
                        &detail_parts.join(" | "),
                    )
                };
                return Err(detail);
            }

            let session_id = NEXT_PRIVACY_SESSION_ID.fetch_add(1, Ordering::Relaxed);
            let stop_flag = std::sync::Arc::new(AtomicBool::new(false));
            let thread_stop = std::sync::Arc::clone(&stop_flag);
            let worker = match std::thread::Builder::new()
                .name("kuku-linux-privacy-hb".into())
                .spawn(move || {
                    let mut emergency_triggered = false;
                    let mut consecutive_hb_failures: u32 = 0;
                    let mut layer2_lost = false;
                    let mut last_layer2_retry: Option<Instant> = None;
                    const LAYER2_RETRY_COOLDOWN: Duration = Duration::from_secs(15);
                    while !sleep_interruptible(
                        &thread_stop,
                        crate::linux::privacy_curtain::PRIVACY_HEARTBEAT_INTERVAL_MS,
                    ) {
                        let should_probe_helper = helper_engaged
                            && (!layer2_lost
                                || last_layer2_retry
                                    .is_none_or(|t| t.elapsed() >= LAYER2_RETRY_COOLDOWN));
                        if should_probe_helper {
                            match crate::linux::helper_ipc::helper_privacy_heartbeat() {
                                Some(hb) if hb.emergency_exited => {
                                    emergency_triggered = true;
                                    break;
                                }
                                Some(hb) if hb.ok => {
                                    if layer2_lost {
                                        tracing::info!(
                                            "Privacy helper Layer 2 heartbeat recovered; resuming normal heartbeat"
                                        );
                                    }
                                    layer2_lost = false;
                                    last_layer2_retry = None;
                                    consecutive_hb_failures = 0;
                                }
                                _ => {
                                    if layer2_lost {
                                        last_layer2_retry = Some(Instant::now());
                                        tracing::debug!(
                                            "Privacy helper Layer 2 still unavailable during cooldown re-probe; keeping Mutter Layer 1 active"
                                        );
                                    } else {
                                        consecutive_hb_failures += 1;
                                        if consecutive_hb_failures >= 2 {
                                            if !mutter_guard.has_saved() {
                                                tracing::warn!(
                                                    consecutive_hb_failures,
                                                    "Privacy helper heartbeat failed twice in Wayland backlight-only mode; exiting privacy curtain"
                                                );
                                                emergency_triggered = true;
                                                break;
                                            }
                                            layer2_lost = true;
                                            last_layer2_retry = Some(Instant::now());
                                            tracing::warn!(
                                                consecutive_hb_failures,
                                                "Privacy helper Layer 2 lost; keeping Mutter Layer 1 gamma curtain active and re-probing every 15s"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        if mutter_guard.has_saved()
                            && let Err(e) = mutter_guard.reassert_blackout()
                        {
                            tracing::debug!(error = %e, "Mutter gamma reassert transient error");
                        }
                    }

                    // Always restore Mutter gamma ramps before leaving thread.
                    mutter_guard.restore();
                    if emergency_triggered {
                        let _ = crate::linux::helper_ipc::helper_set_privacy_blackout(
                            false, false, false,
                        );
                        clear_linux_privacy_runtime_if_session_matches(session_id);
                        PRIVACY_EMERGENCY_EXITED.store(true, Ordering::Release);
                        super::set_blackout_cursor_cloak(false);
                        fire_privacy_emergency_exit_callback();
                    }
                }) {
                Ok(jh) => jh,
                Err(e) => {
                    // `mutter_guard` was moved into the closure and dropped, triggering `Drop::drop` restore.
                    if helper_engaged {
                        let _ = crate::linux::helper_ipc::helper_set_privacy_blackout(
                            false, false, false,
                        );
                    }
                    super::set_blackout_cursor_cloak(false);
                    return Err(format!("failed to spawn privacy heartbeat thread: {e}"));
                }
            };

            if let Ok(mut g) = LINUX_PRIVACY_RUNTIME
                .get_or_init(|| Mutex::new(None))
                .lock()
            {
                *g = Some(ActiveLinuxPrivacySession {
                    session_id,
                    is_wayland: true,
                    helper_engaged,
                    prelogin_guard: None,
                    dimmed_x11_outputs: Vec::new(),
                    stop_flag,
                    worker: Some(worker),
                });
            }
            return Ok(());
        }

        // X11 path: xrandr --brightness 0.0 + optional Root Helper evdev lock & heartbeat.
        if !has_x11_env() {
            super::set_blackout_cursor_cloak(false);
            return Ok(());
        }
        if list_monitors().is_empty() {
            super::set_blackout_cursor_cloak(false);
            return Ok(());
        }
        let dimmed = dim_x11_outputs();
        let helper_resp = crate::linux::helper_ipc::helper_set_privacy_blackout(true, true, true);
        let helper_engaged = helper_resp
            .as_ref()
            .is_some_and(|r| r.ok || r.input_locked || r.backlight_dimmed);

        let session_id = NEXT_PRIVACY_SESSION_ID.fetch_add(1, Ordering::Relaxed);
        let stop_flag = std::sync::Arc::new(AtomicBool::new(false));
        let worker = if helper_engaged {
            let thread_stop = std::sync::Arc::clone(&stop_flag);
            let outputs_for_escape = dimmed.clone();
            match std::thread::Builder::new()
                .name("kuku-linux-privacy-hb".into())
                .spawn(move || {
                    let mut emergency_triggered = false;
                    let mut consecutive_hb_failures: u32 = 0;
                    let mut layer2_lost = false;
                    while !sleep_interruptible(
                        &thread_stop,
                        crate::linux::privacy_curtain::PRIVACY_HEARTBEAT_INTERVAL_MS,
                    ) {
                        if !layer2_lost {
                            match crate::linux::helper_ipc::helper_privacy_heartbeat() {
                                Some(hb) if hb.emergency_exited => {
                                    emergency_triggered = true;
                                    break;
                                }
                                Some(hb) if hb.ok => {
                                    consecutive_hb_failures = 0;
                                }
                                _ => {
                                    consecutive_hb_failures += 1;
                                    if consecutive_hb_failures >= 2 {
                                        layer2_lost = true;
                                        tracing::warn!(
                                            consecutive_hb_failures,
                                            "Privacy helper Layer 2 lost on X11; keeping xrandr curtain active"
                                        );
                                    }
                                }
                            }
                        }
                    }
                    if emergency_triggered {
                        let _ = crate::linux::helper_ipc::helper_set_privacy_blackout(
                            false, false, false,
                        );
                        restore_x11_outputs(outputs_for_escape);
                        LINUX_X11_DIMMED_EVER.store(false, Ordering::Release);
                        clear_linux_privacy_runtime_if_session_matches(session_id);
                        PRIVACY_EMERGENCY_EXITED.store(true, Ordering::Release);
                        super::set_blackout_cursor_cloak(false);
                        fire_privacy_emergency_exit_callback();
                    }
                }) {
                Ok(jh) => Some(jh),
                Err(e) => {
                    let _ =
                        crate::linux::helper_ipc::helper_set_privacy_blackout(false, false, false);
                    restore_x11_outputs(dimmed);
                    LINUX_X11_DIMMED_EVER.store(false, Ordering::Release);
                    super::set_blackout_cursor_cloak(false);
                    return Err(format!("failed to spawn privacy heartbeat thread: {e}"));
                }
            }
        } else {
            None
        };

        if let Ok(mut g) = LINUX_PRIVACY_RUNTIME
            .get_or_init(|| Mutex::new(None))
            .lock()
        {
            *g = Some(ActiveLinuxPrivacySession {
                session_id,
                is_wayland: false,
                helper_engaged,
                prelogin_guard: None,
                dimmed_x11_outputs: dimmed,
                stop_flag,
                worker,
            });
        }
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = enabled;
        Ok(())
    }
}

// ============================================================================
// Unit Tests (Cross-Platform Pure Parsers, Swizzle, PPM & KeySym Coverage)
// ============================================================================

/// Triggers a rate-limited (4s cooldown) non-destructive wake nudge for DPMS-blanked
/// Linux displays on GDM pre-login or GNOME/Mutter lockscreen.
#[cfg(target_os = "linux")]
pub fn maybe_wake_linux_dpms_display(reason: &str) {
    static LAST_DPMS_WAKE_MS: AtomicU64 = AtomicU64::new(0);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let prev = LAST_DPMS_WAKE_MS.load(Ordering::Relaxed);
    if now_ms > 0 && now_ms.saturating_sub(prev) < 4_000 {
        return;
    }
    if LAST_DPMS_WAKE_MS
        .compare_exchange(prev, now_ms, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let reason_owned = reason.to_owned();
    let spawn_res = std::thread::Builder::new()
        .name("kuku-dpms-wake".to_owned())
        .spawn(move || {
            tracing::info!(
                reason = %reason_owned,
                "[video.linux] triggering DPMS display wake nudge"
            );
            match send_key_combo("wake_screen") {
                Ok(detail) => {
                    tracing::info!(
                        reason = %reason_owned,
                        detail = %detail,
                        "[video.linux] DPMS display wake nudge succeeded"
                    );
                }
                Err(err) => {
                    tracing::warn!(
                        reason = %reason_owned,
                        err = %err,
                        "[video.linux] DPMS display wake nudge failed"
                    );
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "video.linux",
                        &format!("DPMS wake nudge failed (reason={reason_owned}): {err}"),
                    );
                }
            }
            crate::linux::drm_capture::invalidate_drm_caches(None);
            invalidate_monitor_cache();
        });
    if let Err(err) = spawn_res {
        tracing::warn!(err = %err, "[video.linux] failed to spawn kuku-dpms-wake thread");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn can_inject_ascii_password_cleanly_checks_printable_ascii() {
        assert!(can_inject_ascii_password_cleanly("S3cur3! p@ss-Word_99"));
        assert!(!can_inject_ascii_password_cleanly(""));
        assert!(!can_inject_ascii_password_cleanly("pass\nword"));
        assert!(!can_inject_ascii_password_cleanly("密码123"));
        assert!(!can_inject_ascii_password_cleanly(&"a".repeat(1025)));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn niri_cache_probe_does_not_hold_mutex_or_publish_invalidated_result() {
        let cache = Mutex::new(NiriLayoutCache::default());
        let result = NiriLayoutCache::get_or_probe(&cache, || {
            // This callback stands in for a slow IPC read. An invalidator can
            // take the lock, and a second caller does not queue behind the IPC.
            cache
                .try_lock()
                .expect("probe must not hold cache lock")
                .invalidate();
            assert!(NiriLayoutCache::get_or_probe(&cache, || panic!("duplicate probe")).is_empty());
            parse_niri_outputs_json(br#"{"DP-1":{"logical":{"x":0,"y":0,"width":1280,"height":720}}}"#)
        });
        assert!(result.is_empty());
        let result = NiriLayoutCache::get_or_probe(&cache, || {
            parse_niri_outputs_json(br#"{"DP-2":{"logical":{"x":-50,"y":0,"width":1920,"height":1080}}}"#)
        });
        assert_eq!(result[0].origin_x, -50);
        assert_eq!(
            NiriLayoutCache::get_or_probe(&cache, || panic!("fresh snapshot should be reused"))[0].width,
            1920
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn niri_cache_failed_probe_retries_without_positive_ttl() {
        let cache = Mutex::new(NiriLayoutCache::default());
        assert!(NiriLayoutCache::get_or_probe(&cache, Vec::new).is_empty());
        {
            let mut state = cache.lock().unwrap();
            assert!(state.snapshot.is_none());
            let now = Instant::now();
            assert!(state.retry_after.unwrap() <= now + NIRI_PROBE_RETRY);
            state.retry_after = Some(now);
        }
        let found = NiriLayoutCache::get_or_probe(&cache, || {
            parse_niri_outputs_json(br#"{"DP-1":{"logical":{"x":0,"y":0,"width":1280,"height":720}}}"#)
        });
        assert_eq!(found[0].width, 1280);
    }

    #[test]
    fn parses_xrandr_multi_monitor_primary_first_and_skips_lid_closed_outputs() {
        let sample = "\
Screen 0: minimum 8 x 8, current 4480 x 1440, maximum 32767 x 32767
HDMI-0 connected 1920x1080+0+180 (normal left inverted right x axis y axis) 510mm x 287mm
   1920x1080     60.00*+  50.00
DP-0 connected primary 2560x1440+1920+0 (normal left inverted right x axis y axis) 597mm x 336mm
   2560x1440     59.95 + 143.97*  120.00
   1920x1080     60.00
eDP-1 connected (normal left inverted right x axis y axis)
VIRTUAL1 connected 1600x900+4480-120 (normal left inverted right x axis y axis) 0mm x 0mm
   KuKu_1600x900_90  89.98 *+
DP-2 disconnected (normal left inverted right x axis y axis)
";
        let mons = parse_xrandr_monitors(sample);
        assert_eq!(mons.len(), 3);

        // Primary DP-0 must be sorted first as `display-0`
        assert_eq!(mons[0].id, "display-0");
        assert!(mons[0].is_primary);
        assert!(!mons[0].is_virtual);
        assert_eq!((mons[0].width, mons[0].height), (2560, 1440));
        assert_eq!((mons[0].origin_x, mons[0].origin_y), (1920, 0));
        assert_eq!(mons[0].refresh_rate, 144);
        assert!(mons[0].name.contains("DP-0"));

        // Secondary HDMI-0 sorted next by `(origin_x=0, origin_y=180)`
        assert_eq!(mons[1].id, "display-1");
        assert!(!mons[1].is_primary);
        assert!(!mons[1].is_virtual);
        assert_eq!((mons[1].width, mons[1].height), (1920, 1080));
        assert_eq!((mons[1].origin_x, mons[1].origin_y), (0, 180));
        assert_eq!(mons[1].refresh_rate, 60);

        // Virtual output with negative Y offset and space-separated `*+` rate
        assert_eq!(mons[2].id, "display-2");
        assert!(mons[2].is_virtual);
        assert_eq!((mons[2].width, mons[2].height), (1600, 900));
        assert_eq!((mons[2].origin_x, mons[2].origin_y), (4480, -120));
        assert_eq!(mons[2].refresh_rate, 90);
    }

    #[test]
    fn vmware_primary_virtual1_is_protected_and_zero_crtc_recovers() {
        let vmware_healthy = "\
Screen 0: minimum 1 x 1, current 1920 x 1080, maximum 16384 x 16384
Virtual1 connected primary 1920x1080+0+0 (normal left inverted right x axis y axis) 0mm x 0mm
   1920x1080     60.00*+  60.00
Virtual2 disconnected (normal left inverted right x axis y axis)
";
        let mons = parse_xrandr_monitors(vmware_healthy);
        assert_eq!(mons.len(), 1);
        assert!(mons[0].is_primary);
        assert!(
            !mons[0].is_virtual,
            "VMware primary Virtual1 with standard mode must not be classified as virtual"
        );
        assert!(select_removable_linux_virtual_outputs(vmware_healthy, &[], None, None).is_empty());
        assert!(
            select_removable_linux_virtual_outputs(
                vmware_healthy,
                &["Virtual1".to_owned()],
                None,
                None
            )
            .is_empty()
        );
        assert!(select_x11_outputs_needing_crtc_recovery(vmware_healthy).is_empty());
        assert_eq!(
            select_x11_brightness_restore_outputs(vmware_healthy, &[]),
            vec!["Virtual1".to_owned()]
        );

        let vmware_blackscreen = "\
Screen 0: minimum 1 x 1, current 1920 x 1080, maximum 16384 x 16384
Virtual1 connected primary (normal left inverted right x axis y axis)
   1920x1080     60.00 +  60.00
";
        assert_eq!(
            select_x11_outputs_needing_crtc_recovery(vmware_blackscreen),
            vec!["Virtual1".to_owned()]
        );
        assert!(select_x11_brightness_restore_outputs(vmware_blackscreen, &[]).is_empty());
        assert!(
            select_x11_brightness_restore_outputs(vmware_blackscreen, &["Virtual1".to_owned()])
                .is_empty()
        );
        assert!(
            select_removable_linux_virtual_outputs(vmware_blackscreen, &[], None, None).is_empty()
        );

        let mixed_real_and_kuku = "\
DP-0 connected primary 2560x1440+0+0 (normal)
   2560x1440     144.00*+
VIRTUAL1 connected 1600x900+2560+0 (normal)
   KuKu_1600x900_90  89.98 *+
";
        assert_eq!(
            select_removable_linux_virtual_outputs(mixed_real_and_kuku, &[], None, None),
            vec!["VIRTUAL1".to_owned()]
        );
        assert_eq!(
            select_removable_linux_virtual_outputs(
                mixed_real_and_kuku,
                &[],
                Some("VIRTUAL1"),
                None
            ),
            vec!["VIRTUAL1".to_owned()]
        );
        assert!(
            select_removable_linux_virtual_outputs(
                mixed_real_and_kuku,
                &["DP-0".to_owned()],
                Some("DP-0"),
                None
            )
            .is_empty()
        );
    }

    #[test]
    fn niri_layout_maps_rotated_and_fractionally_scaled_outputs() {
        let raw = br#"{
          "eDP-1":{"logical":{"x":1200,"y":1067,"width":1706,"height":1066,"scale":1.5,"transform":"Normal"},"current_mode":0,"modes":[{"width":2560,"height":1600,"refresh_rate":165002}]},
          "HDMI-A-1":{"logical":{"x":1200,"y":0,"width":1706,"height":1066,"scale":1.5,"transform":"Normal"}},
          "DP-1":{"logical":{"x":0,"y":0,"width":1200,"height":1920,"scale":1.0,"transform":"90"},"current_mode":0,"modes":[{"width":1920,"height":1200,"refresh_rate":60002}]},
          "DP-2":{"logical":null},
          "DP-3":{"logical":{"x":2147483648,"y":0,"width":1,"height":1}}
        }"#;
        let out = parse_niri_outputs_json(raw);
        assert_eq!(out.len(), 3);
        assert_eq!((out[0].width, out[0].height), (1200, 1920));
        assert_eq!((out[2].origin_x, out[2].origin_y, out[2].width, out[2].height), (1200, 1067, 1706, 1066));
        assert_eq!(out[2].refresh_rate, 165);
        assert_eq!(out[2].native_id, fnv1a_str_id("eDP-1"));

        // Even a portal with only one captured output must normalize against all three.
        let mut capture = out[2].clone();
        capture.native_id = 4321; // PipeWire node id, not connector hash
        capture.name = "Display 1 · eDP-1 [Portal] (Primary)".into();
        let target = niri_uinput_target(&capture, &out).unwrap();
        let abs = map_monitor_point_to_uinput_abs(target, &out, 0, 0);
        assert_eq!(abs, (27071, 32798));
        assert_ne!(abs, map_monitor_point_to_uinput_abs(&capture, &[capture.clone()], 0, 0));
        assert_eq!(map_monitor_point_to_uinput_abs(target, &out, 65535, 65535), (65535, 65535));
    }

    #[test]
    fn niri_layout_retains_signed_origins_and_skips_invalid_output() {
        let raw = br#"{"Virtual-1":{"logical":{"x":-1280,"y":-720,"width":1280,"height":720}},
            "DP-2":{"logical":{"x":0,"y":0,"width":0,"height":1080}}}"#;
        let out = parse_niri_outputs_json(raw);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].origin_x, out[0].origin_y), (-1280, -720));
        assert!(out[0].is_virtual);
        assert!(parse_niri_outputs_json(b"not json").is_empty());
    }

    #[test]
    fn parses_drm_sysfs_fallback_monitors_deterministically() {
        let entries = vec![
            (
                "card0-HDMI-A-1".to_owned(),
                "connected\n".to_owned(),
                "1920x1080\n1280x720\n".to_owned(),
            ),
            (
                "card0-eDP-1".to_owned(),
                "connected\n".to_owned(),
                "2880x1800p120\n1920x1200\n".to_owned(),
            ),
            (
                "card0-DP-2".to_owned(),
                "disconnected\n".to_owned(),
                String::new(),
            ),
        ];
        let mons = parse_drm_sysfs_monitors(&entries);
        assert_eq!(mons.len(), 2);
        assert_eq!(mons[0].id, "display-0");
        assert!(mons[0].is_primary);
        assert_eq!((mons[0].width, mons[0].height, mons[0].refresh_rate), (2880, 1800, 120));
        assert_eq!(mons[0].origin_x, 0);

        assert_eq!(mons[1].id, "display-1");
        assert!(!mons[1].is_primary);
        assert_eq!((mons[1].width, mons[1].height, mons[1].refresh_rate), (1920, 1080, 60));
        assert_eq!(mons[1].origin_x, 2880);
    }

    #[test]
    fn parses_binary_ppm_p6_with_comments_into_rgba() {
        let mut ppm = b"P6\n# grim raw capture\n3 2\n# max channel value\n255\n".to_vec();
        ppm.extend_from_slice(&[
            255, 0, 128,   // (0,0)
            10, 20, 30,    // (1,0)
            40, 50, 60,    // (2,0)
            70, 80, 90,    // (0,1)
            100, 110, 120, // (1,1)
            200, 210, 220, // (2,1)
        ]);
        let (w, h, rgba) = parse_ppm_p6_to_rgba(&ppm).expect("valid PPM P6 must decode");
        assert_eq!((w, h), (3, 2));
        assert_eq!(rgba.len(), 3 * 2 * 4);
        assert_eq!(&rgba[0..4], &[255, 0, 128, 255]);
        assert_eq!(&rgba[4..8], &[10, 20, 30, 255]);
        assert_eq!(&rgba[20..24], &[200, 210, 220, 255]);

        assert!(parse_ppm_p6_to_rgba(b"P3\n2 2\n255\n").is_err());
        assert!(parse_ppm_p6_to_rgba(b"P6\n4 4\n255\nshort").is_err());
    }

    #[test]
    fn swizzles_strided_bgrx_rgbx_and_rgb565_ximages_cleanly() {
        // 2x2 BGRX with 16-byte padded stride (`width*4 = 8`, `stride = 16`)
        let mut padded_bgrx = vec![0u8; 2 * 16];
        // Row 0: pixel(0,0) = B:10, G:20, R:30; pixel(1,0) = B:40, G:50, R:60
        padded_bgrx[0..8].copy_from_slice(&[10, 20, 30, 0, 40, 50, 60, 128]);
        // Row 1 at offset 16: pixel(0,1) = B:70, G:80, R:90; pixel(1,1) = B:100, G:110, R:120
        padded_bgrx[16..24].copy_from_slice(&[70, 80, 90, 255, 100, 110, 120, 0]);

        let mut rgba = Vec::new();
        assert!(swizzle_bgra_to_rgba_into(
            &padded_bgrx,
            X11RasterFormat {
                width: 2,
                height: 2,
                stride: 16,
                bits_per_pixel: 32,
                red_mask: 0x00FF_0000,
                green_mask: 0x0000_FF00,
                blue_mask: 0x0000_00FF,
            },
            &mut rgba,
        ));
        assert_eq!(
            rgba,
            vec![
                30, 20, 10, 255, 60, 50, 40, 255, // row 0
                90, 80, 70, 255, 120, 110, 100, 255, // row 1
            ]
        );

        let h1 = hash_rgba_dirty_grid(&rgba, 2, 2);
        rgba[9] ^= 0x01;
        let h2 = hash_rgba_dirty_grid(&rgba, 2, 2);
        assert_ne!(h1, h2, "1-bit pixel delta must change dirty-grid hash");
    }

    #[test]
    fn hid_usage_and_cursor_tables_cover_full_keyboard_and_xfixes_shapes() {
        assert_eq!(hid_usage_to_x11_keysym(0x04), Some(0x0061)); // 'a'
        assert_eq!(hid_usage_to_x11_keysym(0x1D), Some(0x007A)); // 'z'
        assert_eq!(hid_usage_to_x11_keysym(0x28), Some(0xFF0D)); // Return
        assert_eq!(hid_usage_to_x11_keysym(0x3A), Some(0xFFBE)); // F1
        assert_eq!(hid_usage_to_x11_keysym(0x45), Some(0xFFC9)); // F12
        assert_eq!(hid_usage_to_x11_keysym(0x4F), Some(0xFF53)); // Right
        assert_eq!(hid_usage_to_x11_keysym(0x58), Some(0xFF8D)); // KP_Enter
        assert_eq!(hid_usage_to_x11_keysym(0xE0), Some(0xFFE3)); // Control_L
        assert_eq!(hid_usage_to_x11_keysym(0xE3), Some(0xFFEB)); // Super_L
        assert_eq!(hid_usage_to_x11_keysym(0xE7), Some(0xFFEC)); // Super_R

        assert_eq!(hid_usage_to_linux_evdev_keycode(0x04), Some(30)); // KEY_A
        assert_eq!(hid_usage_to_linux_evdev_keycode(0x28), Some(28)); // KEY_ENTER
        assert_eq!(hid_usage_to_linux_evdev_keycode(0xE3), Some(125)); // KEY_LEFTMETA

        assert_eq!(ascii_char_to_x11_keysym('A'), Some((b'a' as u32, true)));
        assert_eq!(ascii_char_to_x11_keysym('@'), Some((b'2' as u32, true)));
        assert_eq!(ascii_char_to_x11_keysym('/'), Some((0x002F, false)));

        assert_eq!(classify_xfixes_cursor_name("xterm"), Some(CursorShapeKind::Text));
        assert_eq!(classify_xfixes_cursor_name("hand2"), Some(CursorShapeKind::Pointer));
        assert_eq!(
            classify_xfixes_cursor_name("sb_h_double_arrow"),
            Some(CursorShapeKind::EwResize)
        );
        assert_eq!(classify_xfixes_cursor_name("watch"), Some(CursorShapeKind::Wait));
        assert_eq!(classify_xfixes_cursor_name("progress"), Some(CursorShapeKind::Progress));
        assert_eq!(classify_xfixes_cursor_name("crosshair"), Some(CursorShapeKind::Crosshair));

        assert_eq!(parse_loginctl_locked_hint("yes\n"), Some(true));
        assert_eq!(parse_loginctl_locked_hint("LockedHint=no\n"), Some(false));
    }

    #[test]
    fn uinput_kernel_abi_layouts_evdev_ascii_and_wayland_tiering_are_exact() {
        // Verify exact C `<linux/uinput.h>` struct sizes & `_IOW` ioctl numbers
        assert_eq!(std::mem::size_of::<uinput_abi::LinuxInputId>(), 8);
        assert_eq!(std::mem::size_of::<uinput_abi::LinuxUinputSetup>(), 92);
        assert_eq!(std::mem::size_of::<uinput_abi::LinuxInputAbsInfo>(), 24);
        assert_eq!(std::mem::size_of::<uinput_abi::LinuxUinputAbsSetup>(), 28);
        assert_eq!(uinput_abi::UI_DEV_CREATE, 0x5501);
        assert_eq!(uinput_abi::UI_DEV_DESTROY, 0x5502);
        assert_eq!(uinput_abi::UI_DEV_SETUP, 0x405c_5503);
        assert_eq!(uinput_abi::UI_ABS_SETUP, 0x401c_5504);
        assert_eq!(uinput_abi::UI_SET_EVBIT, 0x4004_5564);
        assert_eq!(uinput_abi::UI_SET_KEYBIT, 0x4004_5565);
        assert_eq!(uinput_abi::UI_SET_RELBIT, 0x4004_5566);
        assert_eq!(uinput_abi::UI_SET_ABSBIT, 0x4004_5567);
        assert_eq!((uinput_abi::EV_KEY, uinput_abi::EV_REL, uinput_abi::EV_ABS), (1, 2, 3));
        assert_eq!(
            (
                uinput_abi::REL_X,
                uinput_abi::REL_Y,
                uinput_abi::REL_HWHEEL,
                uinput_abi::REL_WHEEL,
                uinput_abi::ABS_X,
                uinput_abi::ABS_Y,
            ),
            (0, 1, 6, 8, 0, 1)
        );
        assert_eq!(
            [
                uinput_abi::BTN_LEFT,
                uinput_abi::BTN_RIGHT,
                uinput_abi::BTN_MIDDLE,
                uinput_abi::BTN_SIDE,
                uinput_abi::BTN_EXTRA,
                uinput_abi::BUS_USB,
            ],
            [0x110, 0x111, 0x112, 0x113, 0x114, 0x03]
        );

        let syn = uinput_abi::LinuxInputEvent::syn_report();
        assert_eq!((syn.kind, syn.code, syn.value), (0, 0, 0));

        // F13..F24 evdev codes must stay inside `1..=248`
        assert_eq!(hid_usage_to_linux_evdev_keycode(0x68), Some(183));
        assert_eq!(hid_usage_to_linux_evdev_keycode(0x73), Some(194));

        // ASCII -> evdev `(keycode, needs_shift)` mapping
        assert_eq!(ascii_char_to_linux_evdev('a'), Some((30, false)));
        assert_eq!(ascii_char_to_linux_evdev('A'), Some((30, true)));
        assert_eq!(ascii_char_to_linux_evdev('@'), Some((3, true)));
        assert_eq!(ascii_char_to_linux_evdev('_'), Some((12, true)));
        assert_eq!(ascii_char_to_linux_evdev('\n'), Some((28, false)));

        // Session tiering: Wayland (even with XWayland DISPLAY and unset XDG_SESSION_TYPE, e.g.
        // Hyprland launched from TTY/greetd) prefers Wayland `grim` + `/dev/uinput` Tier 1;
        // pure X11 (`XDG_SESSION_TYPE="x11"` without `WAYLAND_DISPLAY`) prefers `libXtst` Tier 1.
        assert!(should_prefer_uinput_first(Some("wayland"), true, true));
        assert!(should_prefer_uinput_first(Some("Wayland"), true, false));
        assert!(should_prefer_uinput_first(None, true, false));
        assert!(should_prefer_uinput_first(None, true, true));
        assert!(!should_prefer_uinput_first(Some("x11"), false, true));
        assert!(!should_prefer_uinput_first(None, false, true));

        let hypr_json = r#"[
            {"id":0,"name":"eDP-1","width":3200,"height":2000,"refreshRate":120.00,"x":0,"y":0,"scale":2.0,"transform":0,"focused":true,"disabled":false},
            {"id":1,"name":"DP-1","width":1920,"height":1080,"refreshRate":60.0,"x":1600,"y":0,"scale":1.0,"transform":1,"focused":false,"disabled":false}
        ]"#;
        let hypr_mons = parse_hyprctl_monitors_json(hypr_json);
        assert_eq!(hypr_mons.len(), 2);
        assert_eq!(hypr_mons[0].width, 1600);
        assert_eq!(hypr_mons[0].height, 1000);
        assert!(hypr_mons[0].is_primary);
        assert_eq!(hypr_mons[0].name, "Display 1 · eDP-1 (Primary)");
        assert_eq!(hypr_mons[1].width, 1080);
        assert_eq!(hypr_mons[1].height, 1920);
        assert_eq!(hypr_mons[1].origin_x, 1600);

        // Multi-monitor `EV_ABS` (`0..=65535`) global compositor coordinate mapping
        let m0 = DesktopMonitorInfo {
            id: "display-0".into(),
            name: "DP-1".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 120,
            is_primary: true,
            is_virtual: false,
            native_id: 1,
        };
        let m1 = DesktopMonitorInfo {
            id: "display-1".into(),
            name: "HDMI-1".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 1920,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: false,
            is_virtual: false,
            native_id: 2,
        };
        assert_eq!(
            map_monitor_point_to_uinput_abs(&m0, std::slice::from_ref(&m0), 32_768, 16_384),
            (32_768, 16_384)
        );
        let (right_x, right_y) =
            map_monitor_point_to_uinput_abs(&m1, &[m0, m1.clone()], 65_535, 65_535);
        assert_eq!((right_x, right_y), (65_535, 65_535));

        // Wayland & X11 hints prioritize Portal / libXtst / optional isolated Root DRM service (never input group exposure)
        assert!(format_linux_permission_hint(true, true, true, true, true).is_none());
        let wayland_screen_missing =
            format_linux_permission_hint(true, true, false, false, true).expect("missing wayland screen hint");
        assert!(wayland_screen_missing.contains("xdg-desktop-portal"));
        assert!(!wayland_screen_missing.contains("usermod -aG input"));
        let wayland_missing =
            format_linux_permission_hint(true, true, false, true, false).expect("missing input hint");
        assert!(wayland_missing.contains("RemoteDesktop") || wayland_missing.contains("xdg-desktop-portal"));
        assert!(wayland_missing.contains("Root DRM"));
        assert!(!wayland_missing.contains("usermod -aG input"));
        let x11_missing =
            format_linux_permission_hint(true, false, true, true, false).expect("missing x11 input hint");
        assert!(x11_missing.contains("libXtst"));
        assert!(x11_missing.contains("Root"));
        assert!(!x11_missing.contains("usermod -aG input"));
    }

    #[test]
    fn wayland_permission_hint_surfaces_last_portal_error_and_omits_when_granted() {
        let pure_with_err = format_linux_permission_hint_with_error(
            true,
            true,
            false,
            false,
            true,
            Some("PipeWire 动态库加载失败 (libpipewire-0.3.so.0: cannot open shared object file)"),
        )
        .expect("missing wayland screen hint with error");
        assert!(pure_with_err.contains("最近授权失败: PipeWire 动态库加载失败"));

        // Once screen capture is granted, the screen error must not appear even if input is missing.
        let pure_screen_ok_input_missing = format_linux_permission_hint_with_error(
            true,
            true,
            false,
            true,
            false,
            Some("stale error"),
        )
        .expect("missing wayland input hint");
        assert!(!pure_screen_ok_input_missing.contains("最近授权失败"));
        assert!(!pure_screen_ok_input_missing.contains("stale error"));

        // And when both screen and input are granted, hint is None.
        assert!(
            format_linux_permission_hint_with_error(
                true,
                true,
                false,
                true,
                true,
                Some("stale error"),
            )
            .is_none()
        );

        // Verify global LAST_WAYLAND_PORTAL_ERROR integration through `format_linux_permission_hint`.
        crate::linux::pipewire_capture::set_last_wayland_portal_error(Some(
            "PORTAL_START_DECLINED:2".to_owned(),
        ));
        let global_hint = format_linux_permission_hint(true, true, false, false, true)
            .expect("global hint with last portal error");
        assert!(global_hint.contains("最近授权失败: PORTAL_START_DECLINED:2"));
        assert!(format_linux_permission_hint(true, true, false, true, true).is_none());

        crate::linux::pipewire_capture::set_last_wayland_portal_error(None);
        let cleared_hint = format_linux_permission_hint(true, true, false, false, true)
            .expect("cleared hint");
        assert!(!cleared_hint.contains("最近授权失败"));
    }

    #[test]
    fn linux_wheel_horizontal_direction_drift_and_power_preflight_are_exact() {
        // KRP `dx < 0` = scroll RIGHT -> `sx > 0` (`Button 7` / `REL_HWHEEL > 0`)
        assert_eq!(compute_wheel_clicks(true, -2.0, 0.0), (2, 0));
        assert_eq!(compute_wheel_clicks(true, 2.0, -3.0), (-2, -3));
        // Line-unit bursts are capped to [-4, 4] per packet
        assert_eq!(compute_wheel_clicks(true, -9.0, 12.0), (4, 4));

        // Single Windows notch (115..138 pixel units) -> 1 discrete click with remainder carried
        let mut acc = (0.0, 0.0);
        assert_eq!(compute_wheel_clicks_with_acc(&mut acc, false, 0.0, 115.0), (0, 1));
        assert!((acc.1 - (-5.0)).abs() < 1e-4);

        let mut acc2 = (0.0, 0.0);
        assert_eq!(compute_wheel_clicks_with_acc(&mut acc2, false, 0.0, 138.0), (0, 1));
        assert!((acc2.1 - 18.0).abs() < 1e-4);

        // Fractional accumulation carries remainder across ticks without resetting to 0.0 on emit
        let mut frac = (0.0, 0.0);
        assert_eq!(compute_wheel_clicks_with_acc(&mut frac, false, 0.0, 40.0), (0, 0));
        assert_eq!(compute_wheel_clicks_with_acc(&mut frac, false, 0.0, 40.0), (0, 1));
        assert!((frac.1 - (-40.0)).abs() < 1e-4);
        assert_eq!(compute_wheel_clicks_with_acc(&mut frac, false, 0.0, 40.0), (0, 0));
        assert!(frac.1.abs() < 1e-4);

        // Carry-over remainder after 138.0 accumulates to an extra notch on the 4th 138.0 tick
        let mut notch_acc = (0.0, 0.0);
        let clicks: Vec<i32> = (0..4)
            .map(|_| compute_wheel_clicks_with_acc(&mut notch_acc, false, 0.0, 138.0).1)
            .collect();
        assert_eq!(clicks, vec![1, 1, 1, 2]);
        assert!((notch_acc.1 - (-48.0)).abs() < 1e-4);

        // Seed sub-step residual (`+20.0`), verify 120px divisor and horizontal negation
        let mut seeded = (0.0, 0.0);
        assert_eq!(compute_wheel_clicks_with_acc(&mut seeded, false, 0.0, 20.0), (0, 0));
        assert_eq!(compute_wheel_clicks_with_acc(&mut seeded, false, -64.0, -128.0), (1, -1));
        assert!((seeded.0 - (-56.0)).abs() < 1e-4);
        assert!((seeded.1 - 12.0).abs() < 1e-4);

        // Burst clamping caps pixel-mode discrete clicks per packet to [-4, 4]
        let mut burst = (0.0, 0.0);
        assert_eq!(
            compute_wheel_clicks_with_acc(&mut burst, false, -1200.0, 1200.0),
            (4, 4)
        );
        assert_eq!(
            compute_wheel_clicks_with_acc(&mut burst, false, 960.0, -960.0),
            (-4, -4)
        );

        // Linux `/sys/power/state` preflight
        assert!(validate_linux_sys_power_state("freeze mem disk\n", Some("[platform] shutdown reboot\n"), true).is_ok());
        assert!(validate_linux_sys_power_state("freeze mem\n", None, false).is_ok());
        assert!(
            validate_linux_sys_power_state("freeze mem\n", None, true)
                .unwrap_err()
                .starts_with("CAPABILITY_UNSUPPORTED:")
        );
        assert!(
            validate_linux_sys_power_state("freeze mem disk\n", Some("[disabled]\n"), true)
                .unwrap_err()
                .starts_with("CAPABILITY_UNSUPPORTED:")
        );

        #[cfg(target_os = "linux")]
        {
            assert_eq!(send_key_combo("ctrl_m").unwrap(), "sent ctrl+m");
            assert_eq!(send_key_combo("redo").unwrap(), "sent Ctrl+Y");
            assert!(send_key_combo("minimize_window").is_ok());
        }
        assert!(
            send_key_combo("bogus_nonexistent_chord")
                .unwrap_err()
                .starts_with("INVALID_ARGUMENT:")
        );
    }

    #[test]
    fn linux_clipboard_uri_parsing_and_encoding_handles_copy_cut_and_spaces() {
        let (cut, cut_paths) =
            parse_linux_clipboard_uris("cut\nfile:///home/user/secret.txt\n", true);
        assert!(cut);
        assert!(cut_paths.is_empty());

        let (is_cut, paths) = parse_linux_clipboard_uris(
            "copy\nfile:///home/user/My%20Doc%231.pdf\nfile://localhost/tmp/a%20b.png\n",
            true,
        );
        assert!(!is_cut);
        assert_eq!(
            paths,
            vec!["/home/user/My Doc#1.pdf", "/tmp/a b.png"]
        );

        assert_eq!(
            encode_file_uri("/home/user/My Doc#1.pdf"),
            "file:///home/user/My%20Doc%231.pdf"
        );
    }

    #[test]
    fn linux_wayland_data_control_and_passive_poll_classification_are_exact() {
        assert!(is_wayland_data_control_interface("zwlr_data_control_manager_v1"));
        assert!(is_wayland_data_control_interface("ext_data_control_manager_v1"));
        assert!(!is_wayland_data_control_interface("wl_data_device_manager"));
        assert!(!is_wayland_data_control_interface("zwp_primary_selection_device_manager_v1"));

        // X11 always supports passive polling
        assert!(classify_passive_clipboard_poll_support(false, false));
        assert!(classify_passive_clipboard_poll_support(false, true));
        // Wayland requires zwlr/ext_data_control_manager_v1
        assert!(!classify_passive_clipboard_poll_support(true, false));
        assert!(classify_passive_clipboard_poll_support(true, true));
    }

    #[test]
    fn linux_privacy_blackout_requires_real_layer_on_wayland_and_allows_x11_or_disable() {
        let err = check_linux_privacy_blackout_support(true, true, false, false).unwrap_err();
        assert!(err.starts_with("PRIVACY_BLACKOUT_WAYLAND_UNSUPPORTED:"));
        assert!(check_linux_privacy_blackout_support(true, true, true, false).is_ok());
        assert!(check_linux_privacy_blackout_support(true, true, false, true).is_ok());
        assert!(check_linux_privacy_blackout_support(true, true, true, true).is_ok());
        assert!(check_linux_privacy_blackout_support(false, true, false, false).is_ok());
        assert!(check_linux_privacy_blackout_support(true, false, false, false).is_ok());
        assert!(check_linux_privacy_blackout_support(false, false, false, false).is_ok());
    }

    #[test]
    fn linux_clipboard_uri_probe_reports_files_even_when_include_files_is_false() {
        let tmp = std::env::temp_dir().join(format!(
            "kuku-clip-uri-test-{}-{}.txt",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&tmp, b"hello").unwrap();
        let uri = encode_file_uri(&tmp.to_string_lossy());
        let raw = format!("copy\n{uri}\n");

        match classify_linux_uri_probe_outcome(false, &raw, true) {
            LinuxUriProbeOutcome::Files { fingerprint, files } => {
                assert!(fingerprint.starts_with("files:"));
                assert!(files.is_empty());
            }
            _ => panic!("expected Files outcome when include_files == false"),
        }

        match classify_linux_uri_probe_outcome(true, &raw, true) {
            LinuxUriProbeOutcome::Files { files, .. } => {
                assert_eq!(files.len(), 1);
            }
            _ => panic!("expected populated Files outcome when include_files == true"),
        }

        assert!(matches!(
            classify_linux_uri_probe_outcome(false, "cut\nfile:///tmp/a\n", true),
            LinuxUriProbeOutcome::Cut
        ));

        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn direct_root_drm_fallback_triggers_only_when_gui_root_capture_yields_no_frames() {
        assert!(should_use_direct_root_drm_fallback(false, false, false, false, true));
        assert!(!should_use_direct_root_drm_fallback(true, false, false, false, true));
        assert!(!should_use_direct_root_drm_fallback(false, true, false, false, true));
        assert!(!should_use_direct_root_drm_fallback(false, false, true, false, true));
        assert!(!should_use_direct_root_drm_fallback(false, false, false, true, true));
        assert!(!should_use_direct_root_drm_fallback(false, false, false, false, false));
    }

    #[test]
    fn capture_epoch_idle_teardown_guard_prevents_stale_stop() {
        assert!(should_run_idle_teardown(false, 3, 3));
        assert!(!should_run_idle_teardown(true, 3, 3));
        assert!(!should_run_idle_teardown(false, 4, 3));
        assert!(!should_run_idle_teardown(true, 4, 3));
    }

    #[test]
    fn slot_empty_forces_seed_emission_for_pipewire_and_drm_x11() {
        // PipeWire force_refresh
        assert!(!should_force_pipewire_refresh(false, true, false));
        assert!(should_force_pipewire_refresh(true, true, false));
        assert!(should_force_pipewire_refresh(false, false, false));
        assert!(should_force_pipewire_refresh(false, true, true));

        // DRM / Helper / X11 must_emit
        assert!(!should_emit_captured_frame(true, false, false, 42, 42));
        assert!(should_emit_captured_frame(false, false, false, 42, 42));
        assert!(should_emit_captured_frame(true, true, false, 42, 42));
        assert!(should_emit_captured_frame(true, false, true, 42, 42));
        assert!(should_emit_captured_frame(true, false, false, 99, 42));
    }

    #[test]
    fn drm_sysfs_dpms_fallback_uses_connected_disabled_when_all_blanked() {
        let enabled = vec![(
            "card0-DP-1".to_owned(),
            "connected\n".to_owned(),
            "2560x1440\n".to_owned(),
        )];
        let disabled = vec![(
            "card0-HDMI-A-1".to_owned(),
            "connected\n".to_owned(),
            "1920x1080\n".to_owned(),
        )];
        let active = select_drm_sysfs_entries_with_dpms_fallback(&enabled, &disabled);
        assert_eq!(active.len(), 1);
        assert!(active[0].name.contains("DP-1"));

        let blanked = select_drm_sysfs_entries_with_dpms_fallback(&[], &disabled);
        assert_eq!(blanked.len(), 1);
        assert!(blanked[0].name.contains("HDMI-A-1"));
        assert_eq!((blanked[0].width, blanked[0].height), (1920, 1080));

        let disc = vec![(
            "card0-DP-2".to_owned(),
            "disconnected\n".to_owned(),
            "1920x1080\n".to_owned(),
        )];
        assert!(select_drm_sysfs_entries_with_dpms_fallback(&[], &disc).is_empty());
    }

    #[test]
    fn drm_capture_capable_helper_handles_dpms_blanked_crtcs() {
        assert!(is_drm_capture_capable_even_if_dpms_off(0, 0, 1, true, true));
        assert!(is_drm_capture_capable_even_if_dpms_off(1, 0, 0, false, false));
        assert!(is_drm_capture_capable_even_if_dpms_off(0, 1, 0, false, false));
        assert!(!is_drm_capture_capable_even_if_dpms_off(0, 0, 0, true, true));
        assert!(!is_drm_capture_capable_even_if_dpms_off(0, 0, 1, false, true));
        assert!(!is_drm_capture_capable_even_if_dpms_off(0, 0, 1, true, false));
    }

    #[test]
    fn capture_wait_duration_applies_backoff_only_when_no_frame_produced() {
        let budget = Duration::from_millis(7); // ~144Hz
        // Frame produced: normal pacing
        assert_eq!(
            compute_capture_wait_duration(budget, Duration::from_millis(2), false),
            Some(Duration::from_millis(5))
        );
        assert_eq!(
            compute_capture_wait_duration(budget, Duration::from_millis(10), false),
            None
        );
        // No frame produced: sleep >= CAPTURE_NO_FRAME_BACKOFF_MS even when budget already expired
        assert_eq!(
            compute_capture_wait_duration(budget, Duration::from_millis(2), true),
            Some(Duration::from_millis(CAPTURE_NO_FRAME_BACKOFF_MS))
        );
        assert_eq!(
            compute_capture_wait_duration(budget, Duration::from_millis(10), true),
            Some(Duration::from_millis(CAPTURE_NO_FRAME_BACKOFF_MS))
        );
        // Longer budget remainder still honored
        assert_eq!(
            compute_capture_wait_duration(
                Duration::from_millis(100),
                Duration::from_millis(10),
                true,
            ),
            Some(Duration::from_millis(90))
        );
    }

    #[test]
    fn wl_paste_mime_list_parser_detects_text_uri_and_image_types() {
        let text_only = parse_wl_paste_mime_types(b"text/plain;charset=utf-8\nUTF8_STRING\n");
        assert_eq!(
            text_only,
            WlPasteOfferedMimes {
                has_gnome_copied_files: false,
                has_uri_list: false,
                has_text: true,
                has_image_png: false,
            }
        );

        let files_and_uri = parse_wl_paste_mime_types(
            b" X-SPECIAL/GNOME-COPIED-FILES \ntext/uri-list\n",
        );
        assert_eq!(
            files_and_uri,
            WlPasteOfferedMimes {
                has_gnome_copied_files: true,
                has_uri_list: true,
                has_text: false,
                has_image_png: false,
            }
        );

        let image_only = parse_wl_paste_mime_types(b"IMAGE/PNG\n");
        assert_eq!(
            image_only,
            WlPasteOfferedMimes {
                has_gnome_copied_files: false,
                has_uri_list: false,
                has_text: false,
                has_image_png: true,
            }
        );

        let string_alias = parse_wl_paste_mime_types(b"STRING\n");
        assert!(string_alias.has_text);
        assert!(!string_alias.has_image_png);
        assert!(!string_alias.has_uri_list);
        assert!(!string_alias.has_gnome_copied_files);

        assert_eq!(parse_wl_paste_mime_types(b""), WlPasteOfferedMimes::default());
        assert_eq!(
            parse_wl_paste_mime_types(b"application/octet-stream\n"),
            WlPasteOfferedMimes::default()
        );
        assert_eq!(
            parse_wl_paste_mime_types(b"text/plain-custom\ntext/plainish\n"),
            WlPasteOfferedMimes::default()
        );
        assert!(parse_wl_paste_mime_types(b"text/plain\n").has_text);
    }

    #[test]
    fn x11_raw_raster_hash_ignores_bgrx_padding_and_detects_rgb_changes() {
        let w = 8usize;
        let h = 4usize;
        let stride = w * 4 + 12;
        let fmt = X11RasterFormat {
            width: w,
            height: h,
            stride,
            bits_per_pixel: 32,
            red_mask: 0x00FF_0000,
            green_mask: 0x0000_FF00,
            blue_mask: 0x0000_00FF,
        };
        let mut a = vec![0u8; stride * h];
        let mut b = vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                let off = y * stride + x * 4;
                a[off..off + 4].copy_from_slice(&[10, 20, 30, 0x00]);
                b[off..off + 4].copy_from_slice(&[10, 20, 30, 0xFF]);
            }
            // Different stride tail padding bytes
            for p in 0..12 {
                a[y * stride + w * 4 + p] = 0xAA;
                b[y * stride + w * 4 + p] = 0x55;
            }
        }
        let ha = hash_x11_raw_raster_dirty(&a, fmt);
        let hb = hash_x11_raw_raster_dirty(&b, fmt);
        assert_eq!(ha, hb, "padding/alpha byte differences must not dirty frame");

        // Changing green channel (middle byte) must change hash
        b[stride + 4 + 1] = 21;
        let hc = hash_x11_raw_raster_dirty(&b, fmt);
        assert_ne!(ha, hc, "green channel change must dirty frame");

        // Changing red channel must change hash
        let mut d = a.clone();
        d[2 * stride + 2] = 31;
        assert_ne!(ha, hash_x11_raw_raster_dirty(&d, fmt));

        // 24-bpp path hashes row bytes directly and detects change
        let fmt24 = X11RasterFormat {
            width: 4,
            height: 2,
            stride: 16,
            bits_per_pixel: 24,
            red_mask: 0x00FF_0000,
            green_mask: 0x0000_FF00,
            blue_mask: 0x0000_00FF,
        };
        let mut r24_a = vec![0x11u8; 32];
        let mut r24_b = r24_a.clone();
        r24_b[12..16].fill(0x99); // stride tail ignored
        assert_eq!(
            hash_x11_raw_raster_dirty(&r24_a, fmt24),
            hash_x11_raw_raster_dirty(&r24_b, fmt24)
        );
        r24_a[5] = 0x22;
        assert_ne!(
            hash_x11_raw_raster_dirty(&r24_a, fmt24),
            hash_x11_raw_raster_dirty(&r24_b, fmt24)
        );

        // RGBX1010102 path preserves green bits from green_mask and ignores unused top 2 bits
        let fmt_10bit = X11RasterFormat {
            width: 2,
            height: 1,
            stride: 8,
            bits_per_pixel: 32,
            red_mask: 0x3FF0_0000,
            green_mask: 0x000F_FC00,
            blue_mask: 0x0000_03FF,
        };
        let p0: u32 = 0x0000_0000;
        let p0_pad: u32 = 0xC000_0000;
        let p0_green: u32 = 0x0000_0400;
        let mut r10_a = Vec::with_capacity(8);
        r10_a.extend_from_slice(&p0.to_ne_bytes());
        r10_a.extend_from_slice(&p0.to_ne_bytes());
        let mut r10_pad = Vec::with_capacity(8);
        r10_pad.extend_from_slice(&p0_pad.to_ne_bytes());
        r10_pad.extend_from_slice(&p0.to_ne_bytes());
        let mut r10_green = Vec::with_capacity(8);
        r10_green.extend_from_slice(&p0_green.to_ne_bytes());
        r10_green.extend_from_slice(&p0.to_ne_bytes());
        assert_eq!(
            hash_x11_raw_raster_dirty(&r10_a, fmt_10bit),
            hash_x11_raw_raster_dirty(&r10_pad, fmt_10bit),
            "unused top 2 bits in RGBX1010102 must not dirty frame"
        );
        assert_ne!(
            hash_x11_raw_raster_dirty(&r10_a, fmt_10bit),
            hash_x11_raw_raster_dirty(&r10_green, fmt_10bit),
            "green-only change in RGBX1010102 must dirty frame"
        );
    }

    #[test]
    fn still_capture_backoff_fps_steps_down_and_preserves_low_target() {
        assert_eq!(compute_still_capture_backoff_fps(60, 0), 60);
        assert_eq!(compute_still_capture_backoff_fps(60, 299), 60);
        assert_eq!(compute_still_capture_backoff_fps(60, 300), 30);
        assert_eq!(compute_still_capture_backoff_fps(60, 999), 30);
        assert_eq!(compute_still_capture_backoff_fps(60, 1_000), 15);
        assert_eq!(compute_still_capture_backoff_fps(60, 1_999), 15);
        assert_eq!(compute_still_capture_backoff_fps(60, 2_000), 8);
        assert_eq!(compute_still_capture_backoff_fps(60, 3_999), 8);
        assert_eq!(compute_still_capture_backoff_fps(60, 4_000), 4);
        assert_eq!(compute_still_capture_backoff_fps(60, 60_000), 4);

        // Preserves lower requested targets and clamps 0 -> 1
        assert_eq!(compute_still_capture_backoff_fps(12, 500), 12);
        assert_eq!(compute_still_capture_backoff_fps(12, 1_500), 12);
        assert_eq!(compute_still_capture_backoff_fps(12, 2_500), 8);
        assert_eq!(compute_still_capture_backoff_fps(3, 10_000), 3);
        assert_eq!(compute_still_capture_backoff_fps(0, 0), 1);
    }
}
