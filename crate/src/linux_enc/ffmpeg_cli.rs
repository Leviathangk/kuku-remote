//! Tier 4 Linux External `ffmpeg` CLI Pipe Encoder (migrated from `h264_vt.rs::linux_hw`).
//!
//! Serves as the final fallback on Linux when in-process `dlopen` encoders (NVENC / VA-API /
//! libavcodec) are unavailable or demoted, and as the sole hardware/CLI path on static `musl`
//! (`kuku-remote-agent`) builds where `dlopen` is excluded.

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxNvencProfile {
    ModernUll,
    LegacyLlhp,
    Minimal,
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxFfmpegCodec {
    H264Nvenc(LinuxNvencProfile),
    H264Vaapi,
    H264Qsv,
    Libx264,
    HevcNvenc(LinuxNvencProfile),
    HevcVaapi,
    HevcQsv,
    Av1Nvenc(LinuxNvencProfile),
    Av1Vaapi,
    Av1Qsv,
    Libsvtav1,
    Vp9Vaapi,
    Vp9Qsv,
    LibvpxVp9,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxFfmpegCodec {
    pub(crate) const fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::H264Nvenc(_) => "h264_nvenc",
            Self::H264Vaapi => "h264_vaapi",
            Self::H264Qsv => "h264_qsv",
            Self::Libx264 => "libx264",
            Self::HevcNvenc(_) => "hevc_nvenc",
            Self::HevcVaapi => "hevc_vaapi",
            Self::HevcQsv => "hevc_qsv",
            Self::Av1Nvenc(_) => "av1_nvenc",
            Self::Av1Vaapi => "av1_vaapi",
            Self::Av1Qsv => "av1_qsv",
            Self::Libsvtav1 => "libsvtav1",
            Self::Vp9Vaapi => "vp9_vaapi",
            Self::Vp9Qsv => "vp9_qsv",
            Self::LibvpxVp9 => "libvpx-vp9",
        }
    }

    pub(crate) const fn wire_codec(self) -> kuku_proto::VideoFrameCodec {
        match self {
            Self::H264Nvenc(_) | Self::H264Vaapi | Self::H264Qsv | Self::Libx264 => {
                kuku_proto::VideoFrameCodec::H264AnnexB
            }
            Self::HevcNvenc(_) | Self::HevcVaapi | Self::HevcQsv => {
                kuku_proto::VideoFrameCodec::HevcAnnexB
            }
            Self::Av1Nvenc(_) | Self::Av1Vaapi | Self::Av1Qsv | Self::Libsvtav1 => {
                kuku_proto::VideoFrameCodec::Av1
            }
            Self::Vp9Vaapi | Self::Vp9Qsv | Self::LibvpxVp9 => kuku_proto::VideoFrameCodec::Vp9,
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) const fn is_hevc(self) -> bool {
        matches!(self, Self::HevcNvenc(_) | Self::HevcVaapi | Self::HevcQsv)
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) const fn is_ivf(self) -> bool {
        matches!(
            self.wire_codec(),
            kuku_proto::VideoFrameCodec::Av1 | kuku_proto::VideoFrameCodec::Vp9
        )
    }

    pub(crate) const fn is_hardware_accelerated(self) -> bool {
        !matches!(self, Self::Libx264 | Self::Libsvtav1 | Self::LibvpxVp9)
    }

    pub(crate) const fn output_format(self) -> &'static str {
        match self.wire_codec() {
            kuku_proto::VideoFrameCodec::HevcAnnexB => "hevc",
            kuku_proto::VideoFrameCodec::Av1 | kuku_proto::VideoFrameCodec::Vp9 => "ivf",
            _ => "h264",
        }
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_H264_CODEC_ORDER: [LinuxFfmpegCodec; 6] = [
    LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::ModernUll),
    LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::LegacyLlhp),
    LinuxFfmpegCodec::H264Nvenc(LinuxNvencProfile::Minimal),
    LinuxFfmpegCodec::H264Vaapi,
    LinuxFfmpegCodec::H264Qsv,
    LinuxFfmpegCodec::Libx264,
];

#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_HEVC_CODEC_ORDER: [LinuxFfmpegCodec; 5] = [
    LinuxFfmpegCodec::HevcNvenc(LinuxNvencProfile::ModernUll),
    LinuxFfmpegCodec::HevcNvenc(LinuxNvencProfile::LegacyLlhp),
    LinuxFfmpegCodec::HevcNvenc(LinuxNvencProfile::Minimal),
    LinuxFfmpegCodec::HevcVaapi,
    LinuxFfmpegCodec::HevcQsv,
];

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const LINUX_AV1_CODEC_ORDER: [LinuxFfmpegCodec; 6] = [
    LinuxFfmpegCodec::Av1Nvenc(LinuxNvencProfile::ModernUll),
    LinuxFfmpegCodec::Av1Nvenc(LinuxNvencProfile::LegacyLlhp),
    LinuxFfmpegCodec::Av1Nvenc(LinuxNvencProfile::Minimal),
    LinuxFfmpegCodec::Av1Vaapi,
    LinuxFfmpegCodec::Av1Qsv,
    LinuxFfmpegCodec::Libsvtav1,
];

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) const LINUX_VP9_CODEC_ORDER: [LinuxFfmpegCodec; 3] = [
    LinuxFfmpegCodec::Vp9Vaapi,
    LinuxFfmpegCodec::Vp9Qsv,
    LinuxFfmpegCodec::LibvpxVp9,
];

#[cfg(any(target_os = "linux", test))]
pub(crate) const LINUX_CODEC_DEMOTION_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(300);

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug)]
pub(crate) struct DemotedLinuxCodecEntry {
    codec: LinuxFfmpegCodec,
    demoted_at: std::time::Instant,
}

#[cfg(target_os = "linux")]
static LINUX_CODEC_DEMOTIONS: std::sync::OnceLock<std::sync::Mutex<Vec<DemotedLinuxCodecEntry>>> =
    std::sync::OnceLock::new();

#[cfg(any(target_os = "linux", test))]
pub(crate) fn prune_expired_linux_demotions(
    entries: &mut Vec<DemotedLinuxCodecEntry>,
    now: std::time::Instant,
) {
    entries.retain(|entry| {
        now.saturating_duration_since(entry.demoted_at) < LINUX_CODEC_DEMOTION_COOLDOWN
    });
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn record_linux_codec_demotion(
    entries: &mut Vec<DemotedLinuxCodecEntry>,
    codec: LinuxFfmpegCodec,
    now: std::time::Instant,
) -> bool {
    if !codec.is_hardware_accelerated() {
        return false;
    }
    prune_expired_linux_demotions(entries, now);
    if let Some(existing) = entries.iter_mut().find(|e| e.codec == codec) {
        existing.demoted_at = now;
    } else {
        entries.push(DemotedLinuxCodecEntry {
            codec,
            demoted_at: now,
        });
    }
    true
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn is_linux_codec_demoted_at(
    entries: &mut Vec<DemotedLinuxCodecEntry>,
    codec: LinuxFfmpegCodec,
    now: std::time::Instant,
) -> bool {
    if !codec.is_hardware_accelerated() {
        return false;
    }
    prune_expired_linux_demotions(entries, now);
    entries.iter().any(|e| e.codec == codec)
}

#[cfg(target_os = "linux")]
pub(crate) fn demote_linux_ffmpeg_codec(codec: LinuxFfmpegCodec, reason: &str) {
    if !codec.is_hardware_accelerated() {
        return;
    }
    let lock = LINUX_CODEC_DEMOTIONS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    if let Ok(mut guard) = lock.lock() {
        record_linux_codec_demotion(&mut guard, codec, std::time::Instant::now());
    }
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Warn,
        "video.encoder",
        &format!(
            "Linux ffmpeg hardware codec {codec:?} demoted for {}s: {reason}",
            LINUX_CODEC_DEMOTION_COOLDOWN.as_secs()
        ),
    );
}

#[cfg(target_os = "linux")]
pub(crate) fn is_linux_ffmpeg_codec_demoted(codec: LinuxFfmpegCodec) -> bool {
    if !codec.is_hardware_accelerated() {
        return false;
    }
    let lock = LINUX_CODEC_DEMOTIONS.get_or_init(|| std::sync::Mutex::new(Vec::new()));
    lock.lock()
        .map(|mut guard| is_linux_codec_demoted_at(&mut guard, codec, std::time::Instant::now()))
        .unwrap_or(false)
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LinuxChildAction {
    Keep,
    Restart { clear_queue: bool },
    FailEofBeforeOutput,
}

#[cfg(any(target_os = "linux", test))]
#[inline]
pub(crate) fn linux_bitrate_changed_significantly(prev_bps: u32, new_bps: u32) -> bool {
    let prev = u64::from(prev_bps.max(1));
    let new = u64::from(new_bps);
    new * 100 <= prev * 55 || new * 100 >= prev * 160
}

#[cfg(any(target_os = "linux", test))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn decide_linux_child_action(
    dst_w: u32,
    dst_h: u32,
    cur_w: u32,
    cur_h: u32,
    force_keyframe: bool,
    can_restart_for_keyframe: bool,
    emitted_from_child: u64,
    bitrate_changed_significantly: bool,
    has_stdin: bool,
    child_eof: bool,
) -> LinuxChildAction {
    if child_eof && emitted_from_child == 0 {
        return LinuxChildAction::FailEofBeforeOutput;
    }
    if dst_w != cur_w || dst_h != cur_h || !has_stdin || child_eof {
        return LinuxChildAction::Restart {
            clear_queue: force_keyframe || dst_w != cur_w || dst_h != cur_h,
        };
    }
    if emitted_from_child > 0
        && ((force_keyframe && can_restart_for_keyframe) || bitrate_changed_significantly)
    {
        return LinuxChildAction::Restart {
            clear_queue: force_keyframe,
        };
    }
    LinuxChildAction::Keep
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_submit_wait_budget(
    emitted_from_child: u64,
    frames_sent: u64,
    expect_idr: bool,
) -> std::time::Duration {
    if emitted_from_child == 0 && frames_sent == 1 {
        std::time::Duration::from_millis(400)
    } else if expect_idr {
        std::time::Duration::from_millis(120)
    } else {
        std::time::Duration::from_millis(15)
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn linux_no_output_failure_reason(
    no_output_elapsed: std::time::Duration,
    persistent_empty_streak: u32,
) -> Option<&'static str> {
    if no_output_elapsed >= std::time::Duration::from_millis(3500) {
        Some("zero output for >= 3.5s")
    } else if persistent_empty_streak >= 24 {
        Some("24 consecutive empty polls")
    } else {
        None
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn extract_drm_uevent_driver(uevent: &str) -> Option<&str> {
    for line in uevent.lines() {
        if let Some(rest) = line.trim().strip_prefix("DRIVER=") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn vaapi_driver_priority(driver: Option<&str>) -> Option<u8> {
    match driver.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some(
            "vgem" | "nvidia" | "nvidia-drm" | "simpledrm" | "bochs-drm" | "bochs" | "cirrus"
            | "mgag200" | "ast",
        ) => None,
        Some("amdgpu" | "i915" | "xe" | "radeon") => Some(0),
        _ => Some(1),
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn rank_vaapi_render_candidates(
    candidates: &[(u32, String, Option<String>)],
) -> Vec<String> {
    let mut ranked: Vec<(u8, u32, String)> = candidates
        .iter()
        .filter_map(|(idx, path, driver)| {
            vaapi_driver_priority(driver.as_deref()).map(|prio| (prio, *idx, path.clone()))
        })
        .collect();
    ranked.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    ranked.into_iter().map(|(_, _, p)| p).collect()
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn list_ranked_linux_vaapi_render_nodes_with(
    can_open_rw: impl Fn(&str) -> bool,
    read_uevent: impl Fn(u32) -> Option<String>,
) -> Vec<String> {
    let mut candidates = Vec::new();
    for idx in 128u32..=135 {
        let cand = format!("/dev/dri/renderD{idx}");
        if !can_open_rw(&cand) {
            continue;
        }
        let uevent = read_uevent(idx);
        let driver = uevent
            .as_deref()
            .and_then(extract_drm_uevent_driver)
            .map(str::to_owned);
        candidates.push((idx, cand, driver));
    }
    rank_vaapi_render_candidates(&candidates)
}

#[cfg(test)]
pub(crate) fn select_linux_vaapi_render_node_with(exists: impl Fn(&str) -> bool) -> Option<String> {
    list_ranked_linux_vaapi_render_nodes_with(exists, |_| None)
        .into_iter()
        .next()
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn list_ranked_linux_vaapi_render_nodes() -> Vec<String> {
    list_ranked_linux_vaapi_render_nodes_with(
        |p| {
            std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(p)
                .is_ok()
        },
        |idx| std::fs::read_to_string(format!("/sys/class/drm/renderD{idx}/device/uevent")).ok(),
    )
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_linux_vaapi_render_node() -> Option<String> {
    list_ranked_linux_vaapi_render_nodes().into_iter().next()
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn resolve_linux_ffmpeg_binary_with(
    path_env: Option<&std::ffi::OsStr>,
    is_executable_file: impl Fn(&std::path::Path) -> bool,
) -> std::path::PathBuf {
    if let Some(raw_path) = path_env {
        for dir in std::env::split_paths(raw_path) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let cand = dir.join("ffmpeg");
            if is_executable_file(&cand) {
                return cand;
            }
        }
    }
    for fixed in ["/usr/bin/ffmpeg", "/usr/local/bin/ffmpeg"] {
        let cand = std::path::Path::new(fixed);
        if is_executable_file(cand) {
            return cand.to_path_buf();
        }
    }
    std::path::PathBuf::from("ffmpeg")
}

#[cfg(target_os = "linux")]
pub(crate) fn resolve_linux_ffmpeg_binary() -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    resolve_linux_ffmpeg_binary_with(std::env::var_os("PATH").as_deref(), |p| {
        std::fs::metadata(p)
            .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    })
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn sanitize_linux_ffmpeg_ld_library_path(
    ld_library_path: Option<&str>,
    appdir: Option<&str>,
) -> Option<String> {
    let raw = ld_library_path?;
    let appdir_clean = appdir
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| !s.is_empty());
    let kept: Vec<&str> = raw
        .split(':')
        .map(str::trim)
        .filter(|entry| {
            if entry.is_empty() {
                return false;
            }
            let norm = entry.trim_end_matches('/');
            if let Some(app_prefix) = appdir_clean
                && (norm == app_prefix
                    || norm
                        .strip_prefix(app_prefix)
                        .is_some_and(|rest| rest.starts_with('/')))
            {
                return false;
            }
            !norm.contains("/.mount_")
        })
        .collect();
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(":"))
    }
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn read_stderr_tail_bounded(mut stderr: impl std::io::Read, max_bytes: usize) -> String {
    if max_bytes == 0 {
        return String::new();
    }
    let mut tail = Vec::with_capacity(max_bytes);
    let mut chunk = [0u8; 512];
    loop {
        match stderr.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                if n >= max_bytes {
                    tail.clear();
                    tail.extend_from_slice(&chunk[n - max_bytes..n]);
                } else {
                    let overflow = (tail.len() + n).saturating_sub(max_bytes);
                    if overflow > 0 {
                        tail.drain(..overflow);
                    }
                    tail.extend_from_slice(&chunk[..n]);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    String::from_utf8_lossy(&tail).trim().to_owned()
}

#[cfg(target_os = "linux")]
pub(crate) fn build_linux_ffmpeg_command(args: &[String]) -> std::process::Command {
    let bin = resolve_linux_ffmpeg_binary();
    let mut cmd = std::process::Command::new(bin);
    cmd.args(args);
    let ld_raw = std::env::var("LD_LIBRARY_PATH").ok();
    let appdir_raw = std::env::var("APPDIR").ok();
    match sanitize_linux_ffmpeg_ld_library_path(ld_raw.as_deref(), appdir_raw.as_deref()) {
        Some(clean_ld) => {
            cmd.env("LD_LIBRARY_PATH", clean_ld);
        }
        None => {
            cmd.env_remove("LD_LIBRARY_PATH");
        }
    }
    cmd
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn build_linux_ffmpeg_args_with_node(
    codec: LinuxFfmpegCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    vaapi_render_node: Option<&str>,
) -> Vec<String> {
    build_linux_ffmpeg_args_with_node_and_effort(
        codec,
        width,
        height,
        fps,
        bitrate_bps,
        vaapi_render_node,
        true,
    )
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn build_linux_ffmpeg_args_with_node_and_effort(
    codec: LinuxFfmpegCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
    vaapi_render_node: Option<&str>,
    high_compression: bool,
) -> Vec<String> {
    let fps = fps.clamp(5, 144);
    let bps = bitrate_bps.clamp(150_000, 100_000_000);
    let gop = fps.saturating_mul(60).clamp(300, 3600);
    let nvenc_bufsize = (bps / 2).max(150_000);
    let is_vaapi = matches!(
        codec,
        LinuxFfmpegCodec::H264Vaapi
            | LinuxFfmpegCodec::HevcVaapi
            | LinuxFfmpegCodec::Av1Vaapi
            | LinuxFfmpegCodec::Vp9Vaapi
    );

    // Do NOT pass `-fflags nobuffer` before rawvideo stdin: `avformat_find_stream_info`
    // discards frame #1, breaking 1-2 frame hardware probes (`rc=0, out=0B`).
    let mut args: Vec<String> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-flags".into(),
        "low_delay".into(),
    ];
    if is_vaapi {
        let render_dev = vaapi_render_node
            .map(str::to_owned)
            .or_else(resolve_linux_vaapi_render_node)
            .unwrap_or_else(|| "/dev/dri/renderD128".to_owned());
        args.push("-vaapi_device".into());
        args.push(render_dev);
    }
    args.extend([
        "-f".into(),
        "rawvideo".into(),
        "-pix_fmt".into(),
        "nv12".into(),
        "-s".into(),
        format!("{width}x{height}"),
        "-r".into(),
        fps.to_string(),
        "-i".into(),
        "pipe:0".into(),
    ]);
    if is_vaapi {
        args.push("-vf".into());
        args.push("format=nv12,hwupload".into());
    }
    args.push("-c:v".into());
    args.push(codec.ffmpeg_name().into());

    match codec {
        LinuxFfmpegCodec::H264Nvenc(profile) | LinuxFfmpegCodec::HevcNvenc(profile) => {
            match profile {
                LinuxNvencProfile::ModernUll => {
                    if high_compression {
                        let preset = if u64::from(width) * u64::from(height) <= 2560 * 1600
                            && fps <= 60
                        {
                            "p4"
                        } else {
                            "p3"
                        };
                        args.extend([
                            "-preset".into(),
                            preset.into(),
                            "-tune".into(),
                            "ull".into(),
                            "-rc".into(),
                            "cbr".into(),
                            "-multipass".into(),
                            "qres".into(),
                            "-spatial-aq".into(),
                            "1".into(),
                            "-aq-strength".into(),
                            "8".into(),
                            "-refs".into(),
                            "2".into(),
                            "-zerolatency".into(),
                            "1".into(),
                            "-bf".into(),
                            "0".into(),
                            "-forced-idr".into(),
                            "1".into(),
                            "-g".into(),
                            gop.to_string(),
                            "-b:v".into(),
                            bps.to_string(),
                            "-maxrate".into(),
                            bps.to_string(),
                            "-bufsize".into(),
                            nvenc_bufsize.to_string(),
                            "-aud".into(),
                            "1".into(),
                        ]);
                    } else {
                        args.extend([
                            "-preset".into(),
                            "p1".into(),
                            "-tune".into(),
                            "ull".into(),
                            "-rc".into(),
                            "cbr".into(),
                            "-multipass".into(),
                            "disabled".into(),
                            "-refs".into(),
                            "1".into(),
                            "-zerolatency".into(),
                            "1".into(),
                            "-bf".into(),
                            "0".into(),
                            "-forced-idr".into(),
                            "1".into(),
                            "-g".into(),
                            gop.to_string(),
                            "-b:v".into(),
                            bps.to_string(),
                            "-maxrate".into(),
                            bps.to_string(),
                            "-bufsize".into(),
                            nvenc_bufsize.to_string(),
                            "-aud".into(),
                            "1".into(),
                        ]);
                    }
                }
                LinuxNvencProfile::LegacyLlhp => {
                    args.extend([
                        "-preset".into(),
                        "llhp".into(),
                        "-rc".into(),
                        "cbr".into(),
                        "-zerolatency".into(),
                        "1".into(),
                        "-bf".into(),
                        "0".into(),
                        "-forced-idr".into(),
                        "1".into(),
                        "-g".into(),
                        gop.to_string(),
                        "-b:v".into(),
                        bps.to_string(),
                        "-maxrate".into(),
                        bps.to_string(),
                        "-bufsize".into(),
                        nvenc_bufsize.to_string(),
                        "-aud".into(),
                        "1".into(),
                    ]);
                }
                LinuxNvencProfile::Minimal => {
                    args.extend([
                        "-preset".into(),
                        "fast".into(),
                        "-bf".into(),
                        "0".into(),
                        "-g".into(),
                        gop.to_string(),
                        "-b:v".into(),
                        bps.to_string(),
                        "-maxrate".into(),
                        bps.to_string(),
                        "-bufsize".into(),
                        nvenc_bufsize.to_string(),
                    ]);
                }
            }
        }
        LinuxFfmpegCodec::H264Vaapi | LinuxFfmpegCodec::HevcVaapi => {
            args.extend([
                "-rc_mode".into(),
                "CBR".into(),
                "-bf".into(),
                "0".into(),
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                bps.to_string(),
                "-aud".into(),
                "1".into(),
            ]);
        }
        LinuxFfmpegCodec::H264Qsv | LinuxFfmpegCodec::HevcQsv => {
            args.extend(["-preset".into(), "veryfast".into()]);
            if matches!(codec, LinuxFfmpegCodec::H264Qsv) {
                args.extend(["-look_ahead".into(), "0".into()]);
            }
            args.extend([
                "-async_depth".into(),
                "1".into(),
                "-bf".into(),
                "0".into(),
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                bps.to_string(),
                "-aud".into(),
                "1".into(),
            ]);
        }
        LinuxFfmpegCodec::Libx264 => {
            let (preset, x264_params) = if high_compression {
                #[cfg(target_arch = "aarch64")]
                let pair = {
                    let p = if u64::from(width) * u64::from(height) <= 1280 * 720 && fps <= 30 {
                        "superfast"
                    } else {
                        "ultrafast"
                    };
                    (
                        p,
                        "aud=1:scenecut=0:repeat-headers=1:rc-lookahead=0:sync-lookahead=0:bframes=0:ref=1",
                    )
                };
                #[cfg(not(target_arch = "aarch64"))]
                let pair = {
                    let p = if u64::from(width) * u64::from(height) <= 1920 * 1080 && fps <= 60 {
                        "veryfast"
                    } else {
                        "superfast"
                    };
                    (
                        p,
                        "aud=1:scenecut=0:repeat-headers=1:rc-lookahead=0:sync-lookahead=0:bframes=0:aq-mode=2:ref=2",
                    )
                };
                pair
            } else {
                (
                    "ultrafast",
                    "aud=1:scenecut=0:repeat-headers=1:rc-lookahead=0:sync-lookahead=0:bframes=0:ref=1",
                )
            };
            args.extend([
                "-preset".into(),
                preset.into(),
                "-tune".into(),
                "zerolatency".into(),
                "-bf".into(),
                "0".into(),
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                bps.to_string(),
                "-x264-params".into(),
                x264_params.into(),
            ]);
        }
        LinuxFfmpegCodec::Av1Nvenc(profile) => {
            match profile {
                LinuxNvencProfile::ModernUll => {
                    if high_compression {
                        let preset = if u64::from(width) * u64::from(height) <= 2560 * 1600
                            && fps <= 60
                        {
                            "p4"
                        } else {
                            "p3"
                        };
                        args.extend([
                            "-preset".into(),
                            preset.into(),
                            "-tune".into(),
                            "ull".into(),
                            "-rc".into(),
                            "cbr".into(),
                            "-multipass".into(),
                            "qres".into(),
                            "-spatial-aq".into(),
                            "1".into(),
                            "-refs".into(),
                            "2".into(),
                            "-zerolatency".into(),
                            "1".into(),
                        ]);
                    } else {
                        args.extend([
                            "-preset".into(),
                            "p1".into(),
                            "-tune".into(),
                            "ull".into(),
                            "-rc".into(),
                            "cbr".into(),
                            "-multipass".into(),
                            "disabled".into(),
                            "-refs".into(),
                            "1".into(),
                            "-zerolatency".into(),
                            "1".into(),
                        ]);
                    }
                }
                LinuxNvencProfile::LegacyLlhp => {
                    args.extend([
                        "-preset".into(),
                        "llhp".into(),
                        "-rc".into(),
                        "cbr".into(),
                        "-zerolatency".into(),
                        "1".into(),
                    ]);
                }
                LinuxNvencProfile::Minimal => {
                    args.extend(["-preset".into(), "fast".into()]);
                }
            }
            args.extend([
                "-bf".into(),
                "0".into(),
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                nvenc_bufsize.to_string(),
            ]);
        }
        LinuxFfmpegCodec::Av1Vaapi | LinuxFfmpegCodec::Vp9Vaapi => {
            args.extend(["-rc_mode".into(), "CBR".into()]);
            if matches!(codec, LinuxFfmpegCodec::Av1Vaapi) {
                args.extend(["-bf".into(), "0".into()]);
            }
            args.extend([
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                bps.to_string(),
            ]);
        }
        LinuxFfmpegCodec::Av1Qsv | LinuxFfmpegCodec::Vp9Qsv => {
            args.extend([
                "-preset".into(),
                "veryfast".into(),
                "-async_depth".into(),
                "1".into(),
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                bps.to_string(),
            ]);
        }
        LinuxFfmpegCodec::Libsvtav1 => {
            args.extend([
                "-preset".into(),
                "10".into(),
                "-svtav1-params".into(),
                "rc=1:low-delay=1:lookahead=0:pred-struct=1".into(),
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                bps.to_string(),
            ]);
        }
        LinuxFfmpegCodec::LibvpxVp9 => {
            args.extend([
                "-deadline".into(),
                "realtime".into(),
                "-cpu-used".into(),
                "8".into(),
                "-lag-in-frames".into(),
                "0".into(),
                "-row-mt".into(),
                "1".into(),
                "-error-resilient".into(),
                "1".into(),
                "-g".into(),
                gop.to_string(),
                "-b:v".into(),
                bps.to_string(),
                "-maxrate".into(),
                bps.to_string(),
                "-bufsize".into(),
                bps.to_string(),
            ]);
        }
    }

    args.extend([
        "-f".into(),
        codec.output_format().into(),
        "-flush_packets".into(),
        "1".into(),
        "pipe:1".into(),
    ]);
    args
}

#[cfg(test)]
pub(crate) fn build_linux_ffmpeg_args(
    codec: LinuxFfmpegCodec,
    width: u32,
    height: u32,
    fps: u32,
    bitrate_bps: u32,
) -> Vec<String> {
    build_linux_ffmpeg_args_with_node(codec, width, height, fps, bitrate_bps, None)
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn find_annex_b_start_codes(raw: &[u8]) -> Vec<(usize, usize)> {
    let mut starts = Vec::new();
    let mut i = 0usize;
    let len = raw.len();
    while i + 3 <= len {
        if i + 4 <= len && raw[i..i + 4] == [0, 0, 0, 1] {
            starts.push((i, i + 4));
            i += 4;
        } else if raw[i..i + 3] == [0, 0, 1] {
            starts.push((i, i + 3));
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
}

#[cfg(test)]
pub(crate) fn annex_b_au_has_keyframe(raw: &[u8], is_hevc: bool) -> bool {
    let starts = find_annex_b_start_codes(raw);
    for (idx, &(_, nal_start)) in starts.iter().enumerate() {
        let nal_end = starts.get(idx + 1).map_or(raw.len(), |&(sc, _)| sc);
        if nal_start >= nal_end {
            continue;
        }
        if is_hevc {
            if nal_start + 1 >= nal_end {
                continue;
            }
            let nt = (raw[nal_start] >> 1) & 0x3f;
            if nt == 19 || nt == 20 {
                return true;
            }
        } else {
            let nt = raw[nal_start] & 0x1f;
            if nt == 5 || nt == 7 {
                return true;
            }
        }
    }
    false
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn drain_annex_b_aus_from_buf(
    acc: &mut Vec<u8>,
    is_hevc: bool,
    flush_vcl_tail: bool,
    eof: bool,
) -> Vec<(Vec<u8>, bool)> {
    let starts = find_annex_b_start_codes(acc);
    if starts.is_empty() {
        if eof || acc.len() > 4 * 1024 * 1024 {
            acc.clear();
        } else if acc.len() > 3 {
            let keep_from = acc.len() - 3;
            acc.drain(..keep_from);
        }
        return Vec::new();
    }

    let closed_count = if flush_vcl_tail || eof {
        starts.len()
    } else {
        starts.len().saturating_sub(1)
    };
    if closed_count == 0 {
        if starts[0].0 > 0 {
            acc.drain(..starts[0].0);
        }
        return Vec::new();
    }

    let mut out = Vec::new();
    let mut cur_au_start = starts[0].0;
    let mut cur_au_has_any = false;
    let mut cur_au_has_vcl = false;
    let mut cur_au_kf = false;
    let mut consumed_up_to = 0usize;

    for idx in 0..closed_count {
        let (sc_pos, nal_start) = starts[idx];
        let nal_end = starts.get(idx + 1).map_or(acc.len(), |&(next_sc, _)| next_sc);
        if nal_start >= nal_end {
            continue;
        }
        let (is_aud, is_param_or_sei, is_vcl, is_first_slice, is_kf_nal) = if is_hevc {
            if nal_start + 1 >= nal_end {
                continue;
            }
            let nt = (acc[nal_start] >> 1) & 0x3f;
            let vcl = nt <= 31;
            let first_slice = vcl && nal_start + 2 < nal_end && (acc[nal_start + 2] & 0x80) != 0;
            (
                nt == 35,
                matches!(nt, 32..=34 | 39),
                vcl,
                first_slice,
                nt == 19 || nt == 20,
            )
        } else {
            let nt = acc[nal_start] & 0x1f;
            let vcl = matches!(nt, 1..=5);
            let first_slice = vcl && nal_start + 1 < nal_end && (acc[nal_start + 1] & 0x80) != 0;
            (
                nt == 9,
                matches!(nt, 6..=8),
                vcl,
                first_slice,
                nt == 5 || nt == 7,
            )
        };

        let starts_new_au =
            cur_au_has_any && (is_aud || (cur_au_has_vcl && (is_param_or_sei || is_first_slice)));
        if starts_new_au {
            if cur_au_has_vcl && cur_au_start < sc_pos {
                out.push((acc[cur_au_start..sc_pos].to_vec(), cur_au_kf));
            }
            consumed_up_to = sc_pos;
            cur_au_start = sc_pos;
            cur_au_has_any = false;
            cur_au_has_vcl = false;
            cur_au_kf = false;
        }

        if !cur_au_has_any {
            cur_au_start = sc_pos;
            cur_au_has_any = true;
        }
        if is_vcl {
            cur_au_has_vcl = true;
        }
        if is_kf_nal {
            cur_au_kf = true;
        }
    }

    if (flush_vcl_tail || eof) && cur_au_has_any {
        if cur_au_has_vcl && cur_au_start < acc.len() {
            out.push((acc[cur_au_start..].to_vec(), cur_au_kf));
            consumed_up_to = acc.len();
        } else if eof {
            consumed_up_to = acc.len();
        }
    }

    if consumed_up_to > 0 {
        acc.drain(..consumed_up_to);
    } else if starts[0].0 > 0 {
        acc.drain(..starts[0].0);
    }
    out
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse_annex_b_aus(raw: &[u8], is_hevc: bool) -> Vec<(Vec<u8>, bool)> {
    let mut buf = raw.to_vec();
    drain_annex_b_aus_from_buf(&mut buf, is_hevc, true, true)
}

#[cfg(any(target_os = "linux", test))]
fn ivf_av1_has_seq_header(raw: &[u8]) -> bool {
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

#[cfg(any(target_os = "linux", test))]
fn ivf_vp9_is_keyframe(raw: &[u8]) -> bool {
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

/// Pure-Rust streaming reader for `IVF` (`DKIF` 32B header + `[frame_len: u32 LE][pts: u64 LE]`
/// frame packets) used by `ffmpeg -f ivf` output for exact 1-frame AV1 / VP9 access units.
#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct IvfStreamReader {
    header_skipped: bool,
    is_av1: bool,
    buf: Vec<u8>,
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
impl IvfStreamReader {
    pub(crate) fn new(is_av1: bool) -> Self {
        Self {
            header_skipped: false,
            is_av1,
            buf: Vec::with_capacity(64 * 1024),
        }
    }

    pub(crate) fn push_and_drain(&mut self, chunk: &[u8]) -> Vec<(Vec<u8>, bool)> {
        if !chunk.is_empty() {
            self.buf.extend_from_slice(chunk);
        }
        let mut out = Vec::new();
        if !self.header_skipped {
            if self.buf.len() < 32 {
                return out;
            }
            if &self.buf[0..4] == b"DKIF" {
                self.buf.drain(..32);
                self.header_skipped = true;
            } else if let Some(pos) = self.buf.windows(4).position(|w| w == b"DKIF") {
                if self.buf.len() - pos < 32 {
                    self.buf.drain(..pos);
                    return out;
                }
                self.buf.drain(..pos + 32);
                self.header_skipped = true;
            } else {
                if self.buf.len() > 64 * 1024 {
                    self.buf.clear();
                }
                return out;
            }
        }
        const MAX_IVF_FRAME_BYTES: usize = 16 * 1024 * 1024;
        loop {
            if self.buf.len() < 12 {
                break;
            }
            let frame_len =
                u32::from_le_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
            if frame_len > MAX_IVF_FRAME_BYTES {
                self.buf.clear();
                break;
            }
            let Some(packet_end) = 12usize.checked_add(frame_len) else {
                self.buf.clear();
                break;
            };
            if self.buf.len() < packet_end {
                break;
            }
            let frame = self.buf[12..packet_end].to_vec();
            self.buf.drain(..packet_end);
            if !frame.is_empty() {
                let is_kf = if self.is_av1 {
                    ivf_av1_has_seq_header(&frame)
                } else {
                    ivf_vp9_is_keyframe(&frame)
                };
                out.push((frame, is_kf));
            }
        }
        out
    }
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn parse_ivf_frames(raw: &[u8], is_av1: bool) -> Vec<(Vec<u8>, bool)> {
    let mut reader = IvfStreamReader::new(is_av1);
    reader.push_and_drain(raw)
}

#[cfg(target_os = "linux")]
pub(crate) mod imp {
    use super::super::{LinuxBackendKind, LinuxEncodeParams, LinuxVideoEncoderBackend};
    use super::LinuxFfmpegCodec;
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::process::{Child, ChildStdin, ChildStdout, Stdio};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};

    const OUTPUT_QUEUE_CAP: usize = 4;
    const PROBE_TIMEOUT: Duration = Duration::from_millis(4000);
    const PROBE_WIDTH: u32 = 256;
    const PROBE_HEIGHT: u32 = 144;
    const PROBE_STDERR_CAP: usize = 512;
    const KEYFRAME_RESTART_COOLDOWN: Duration = Duration::from_secs(3);
    const BITRATE_REINIT_DEBOUNCE: Duration = Duration::from_secs(5);

    fn probe_single_codec(
        codec: LinuxFfmpegCodec,
        vaapi_node: Option<&str>,
    ) -> Result<bool, std::io::Error> {
        let is_vaapi = matches!(
            codec,
            LinuxFfmpegCodec::H264Vaapi
                | LinuxFfmpegCodec::HevcVaapi
                | LinuxFfmpegCodec::Av1Vaapi
                | LinuxFfmpegCodec::Vp9Vaapi
        );
        if is_vaapi && vaapi_node.is_none() {
            return Ok(false);
        }
        let args = super::build_linux_ffmpeg_args_with_node(
            codec,
            PROBE_WIDTH,
            PROBE_HEIGHT,
            30,
            500_000,
            vaapi_node,
        );
        let mut child = super::build_linux_ffmpeg_command(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;

        let stdout_handle = child.stdout.take().map(|mut stdout| {
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let _ = stdout.read_to_end(&mut buf);
                buf
            })
        });
        let stderr_handle = child.stderr.take().map(|stderr| {
            std::thread::spawn(move || super::read_stderr_tail_bounded(stderr, PROBE_STDERR_CAP))
        });

        if let Some(mut stdin) = child.stdin.take() {
            let y_len = (PROBE_WIDTH as usize) * (PROBE_HEIGHT as usize);
            let mut nv12 = vec![0x80u8; y_len * 3 / 2];
            nv12[..y_len].fill(0x10);
            for _ in 0..2 {
                if stdin.write_all(&nv12).is_err() {
                    break;
                }
            }
            let _ = stdin.flush();
        }

        let deadline = Instant::now() + PROBE_TIMEOUT;
        let mut timed_out = false;
        let mut exit_code: Option<i32> = None;
        let exited_ok = loop {
            match child.try_wait() {
                Ok(Some(status)) => {
                    exit_code = status.code();
                    break status.success();
                }
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break false;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };

        let out_bytes = stdout_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        let stderr_tail = stderr_handle
            .and_then(|h| h.join().ok())
            .unwrap_or_default();
        if !exited_ok || out_bytes.is_empty() {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.encoder",
                &format!(
                    "Linux ffmpeg probe failed for {codec:?}: timed_out={timed_out} rc={exit_code:?} out={}B stderr={stderr_tail:?}",
                    out_bytes.len()
                ),
            );
            return Ok(false);
        }
        let aus = if codec.is_ivf() {
            super::parse_ivf_frames(
                &out_bytes,
                codec.wire_codec() == kuku_proto::VideoFrameCodec::Av1,
            )
        } else {
            super::parse_annex_b_aus(&out_bytes, codec.is_hevc())
        };
        if aus.is_empty() {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.encoder",
                &format!(
                    "Linux ffmpeg probe yielded no valid AUs for {codec:?}: out={}B stderr={stderr_tail:?}",
                    out_bytes.len()
                ),
            );
            return Ok(false);
        }
        Ok(true)
    }

    fn probe_codec_with_ranked_vaapi_nodes(
        codec: LinuxFfmpegCodec,
        ranked_nodes: &[String],
        preferred_node: &Option<String>,
    ) -> Result<(bool, Option<String>), std::io::Error> {
        if !matches!(
            codec,
            LinuxFfmpegCodec::H264Vaapi
                | LinuxFfmpegCodec::HevcVaapi
                | LinuxFfmpegCodec::Av1Vaapi
                | LinuxFfmpegCodec::Vp9Vaapi
        ) {
            return probe_single_codec(codec, None).map(|ok| (ok, None));
        }
        if let Some(node) = preferred_node
            && probe_single_codec(codec, Some(node.as_str()))?
        {
            return Ok((true, Some(node.clone())));
        }
        for node in ranked_nodes {
            if preferred_node.as_deref() == Some(node.as_str()) {
                continue;
            }
            if probe_single_codec(codec, Some(node.as_str()))? {
                return Ok((true, Some(node.clone())));
            }
        }
        Ok((false, None))
    }

    struct LinuxProbeCache {
        ffmpeg_missing: bool,
        ranked_vaapi_nodes: Option<Vec<String>>,
        preferred_vaapi_node: Option<String>,
        logged_initial_summary: bool,
        results: Vec<(LinuxFfmpegCodec, bool, Option<String>)>,
    }

    impl LinuxProbeCache {
        fn new() -> Self {
            Self {
                ffmpeg_missing: false,
                ranked_vaapi_nodes: None,
                preferred_vaapi_node: None,
                logged_initial_summary: false,
                results: Vec::new(),
            }
        }
    }

    fn probe_cached_codec(
        cache: &mut LinuxProbeCache,
        cand: LinuxFfmpegCodec,
    ) -> Option<(LinuxFfmpegCodec, Option<String>)> {
        if cache.ffmpeg_missing || super::is_linux_ffmpeg_codec_demoted(cand) {
            return None;
        }
        // Intel Quick Sync (*_qsv) is x86/x86_64-only; skip on ARM/other targets so
        // discovery does not spawn doomed ffmpeg subprocesses on Kylin/RPi hosts.
        #[cfg(not(any(target_arch = "x86", target_arch = "x86_64")))]
        if matches!(
            cand,
            LinuxFfmpegCodec::H264Qsv
                | LinuxFfmpegCodec::HevcQsv
                | LinuxFfmpegCodec::Av1Qsv
                | LinuxFfmpegCodec::Vp9Qsv
        ) {
            return None;
        }
        if let Some((_, works, node)) = cache.results.iter().find(|(c, _, _)| *c == cand) {
            return if *works {
                Some((cand, node.clone()))
            } else {
                None
            };
        }
        if cache.ranked_vaapi_nodes.is_none() {
            cache.ranked_vaapi_nodes = Some(super::list_ranked_linux_vaapi_render_nodes());
        }
        let ranked_nodes = cache.ranked_vaapi_nodes.as_deref().unwrap_or(&[]);
        match probe_codec_with_ranked_vaapi_nodes(cand, ranked_nodes, &cache.preferred_vaapi_node) {
            Ok((true, chosen_node)) => {
                if chosen_node.is_some() {
                    cache.preferred_vaapi_node = chosen_node.clone();
                }
                cache.results.push((cand, true, chosen_node.clone()));
                Some((cand, chosen_node))
            }
            Ok((false, _)) => {
                cache.results.push((cand, false, None));
                None
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                cache.ffmpeg_missing = true;
                None
            }
            Err(_) => {
                cache.results.push((cand, false, None));
                None
            }
        }
    }

    pub(crate) fn probe_available_codecs_excluding(
        already_found: &[kuku_proto::VideoFrameCodec],
    ) -> Vec<kuku_proto::VideoFrameCodec> {
        use kuku_proto::VideoFrameCodec;
        let mut out = Vec::new();
        for codec in [
            VideoFrameCodec::Av1,
            VideoFrameCodec::HevcAnnexB,
            VideoFrameCodec::Vp9,
            VideoFrameCodec::H264AnnexB,
        ] {
            if already_found.contains(&codec) {
                continue;
            }
            if select_linux_ffmpeg_encoder_for_wire_codec(codec).is_some() {
                out.push(codec);
            }
        }
        out
    }

    pub(crate) fn select_linux_ffmpeg_encoder_for_wire_codec(
        target_codec: kuku_proto::VideoFrameCodec,
    ) -> Option<(LinuxFfmpegCodec, Option<String>)> {
        let hw_only = target_codec != kuku_proto::VideoFrameCodec::H264AnnexB;
        let candidates: &[LinuxFfmpegCodec] = match target_codec {
            kuku_proto::VideoFrameCodec::Av1 => &super::LINUX_AV1_CODEC_ORDER,
            kuku_proto::VideoFrameCodec::Vp9 => &super::LINUX_VP9_CODEC_ORDER,
            kuku_proto::VideoFrameCodec::HevcAnnexB => &super::LINUX_HEVC_CODEC_ORDER,
            _ => &super::LINUX_H264_CODEC_ORDER,
        };
        let lock = probe_cache_lock();
        let mut cache = lock.lock().ok()?;
        if cache.ffmpeg_missing {
            return None;
        }
        for &cand in candidates {
            if hw_only && !cand.is_hardware_accelerated() {
                continue;
            }
            if let Some(hit) = probe_cached_codec(&mut cache, cand) {
                return Some(hit);
            }
        }
        None
    }

    fn probe_cache_lock() -> &'static Mutex<LinuxProbeCache> {
        static PROBE_CACHE: OnceLock<Mutex<LinuxProbeCache>> = OnceLock::new();
        PROBE_CACHE.get_or_init(|| Mutex::new(LinuxProbeCache::new()))
    }

    pub(crate) fn select_linux_ffmpeg_encoder(
        prefer_hevc: bool,
        hevc_only: bool,
    ) -> Option<(LinuxFfmpegCodec, Option<String>)> {
        let lock = probe_cache_lock();
        let mut cache = lock.lock().ok()?;
        if cache.ffmpeg_missing {
            return None;
        }

        let mut selected = None;
        if prefer_hevc {
            for cand in super::LINUX_HEVC_CODEC_ORDER {
                if let Some(hit) = probe_cached_codec(&mut cache, cand) {
                    selected = Some(hit);
                    break;
                }
            }
        }
        if selected.is_none() && !hevc_only {
            for cand in super::LINUX_H264_CODEC_ORDER {
                if let Some(hit) = probe_cached_codec(&mut cache, cand) {
                    selected = Some(hit);
                    break;
                }
            }
        }

        if !cache.logged_initial_summary {
            cache.logged_initial_summary = true;
            let picked = selected.as_ref().map(|(c, _)| *c);
            let vaapi_node = selected
                .as_ref()
                .and_then(|(_, n)| n.as_ref())
                .or(cache.preferred_vaapi_node.as_ref())
                .cloned();
            kuku_proto::record_diag(
                if picked.is_some() {
                    kuku_proto::DiagLevel::Info
                } else {
                    kuku_proto::DiagLevel::Warn
                },
                "video.encoder",
                &format!(
                    "Linux ffmpeg probe finished: selected={picked:?} prefer_hevc={prefer_hevc} vaapi_node={vaapi_node:?} (ffmpeg_missing={})",
                    cache.ffmpeg_missing
                ),
            );
        }

        selected
    }

    struct OutputQueueState {
        queue: VecDeque<(Vec<u8>, bool, u32, u32)>,
        eof: bool,
    }

    fn push_au_bounded(
        shared: &Arc<(Mutex<OutputQueueState>, Condvar)>,
        au: Vec<u8>,
        is_kf: bool,
        width: u32,
        height: u32,
    ) {
        if au.is_empty() {
            return;
        }
        if let Ok(mut st) = shared.0.lock() {
            if is_kf {
                st.queue.retain(|(_, k, _, _)| *k);
            }
            while st.queue.len() >= OUTPUT_QUEUE_CAP {
                if let Some(pos) = st.queue.iter().position(|(_, k, _, _)| !*k) {
                    st.queue.remove(pos);
                } else {
                    st.queue.pop_front();
                }
            }
            st.queue.push_back((au, is_kf, width, height));
            shared.1.notify_all();
        }
    }

    fn linux_fd_has_pending_read(stdout: &ChildStdout, timeout_ms: i32) -> bool {
        use std::os::unix::io::AsRawFd;
        let mut pfd = libc::pollfd {
            fd: stdout.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: valid single-element stack `pollfd` referencing an open `ChildStdout` fd.
        let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
        rc > 0 && (pfd.revents & libc::POLLIN) != 0
    }

    struct SpawnedFfmpegChild {
        child: Child,
        stdin: ChildStdin,
        reader_thread: JoinHandle<()>,
        stderr_thread: Option<JoinHandle<()>>,
        stderr_rx: Option<std::sync::mpsc::Receiver<String>>,
    }

    struct FfmpegSpawnSpec<'a> {
        codec: LinuxFfmpegCodec,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        vaapi_render_node: Option<&'a str>,
        high_compression: bool,
        stream_tag: &'static str,
        reason: &'static str,
    }

    fn spawn_ffmpeg_child(
        spec: FfmpegSpawnSpec<'_>,
        shared: &Arc<(Mutex<OutputQueueState>, Condvar)>,
    ) -> Result<SpawnedFfmpegChild, String> {
        let FfmpegSpawnSpec {
            codec,
            width,
            height,
            fps,
            bitrate_bps,
            vaapi_render_node,
            high_compression,
            stream_tag,
            reason,
        } = spec;
        let args = super::build_linux_ffmpeg_args_with_node_and_effort(
            codec,
            width,
            height,
            fps,
            bitrate_bps,
            vaapi_render_node,
            high_compression,
        );
        let mut child = super::build_linux_ffmpeg_command(&args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to spawn ffmpeg ({}): {e}", codec.ffmpeg_name()))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "ffmpeg stdin pipe unavailable".to_owned())?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| "ffmpeg stdout pipe unavailable".to_owned())?;
        let (stderr_tx, stderr_rx_opt) = match child.stderr.take() {
            Some(stderr) => {
                let (tx, rx) = std::sync::mpsc::sync_channel::<String>(1);
                let handle = std::thread::Builder::new()
                    .name("kuku-ffmpeg-err".into())
                    .spawn(move || {
                        let tail = super::read_stderr_tail_bounded(stderr, PROBE_STDERR_CAP);
                        if !tail.is_empty() {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "video.encoder",
                                &format!("Linux ffmpeg runtime stderr ({codec:?}): {tail}"),
                            );
                        }
                        let _ = tx.send(tail);
                    })
                    .ok();
                (handle, Some(rx))
            }
            None => (None, None),
        };
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.encoder",
            &format!(
                "Linux ffmpeg child spawned: tag={stream_tag} reason={reason} codec={codec:?} size={width}x{height} fps={fps} bps={bitrate_bps} vaapi_node={vaapi_render_node:?}"
            ),
        );

        if let Ok(mut st) = shared.0.lock() {
            st.eof = false;
        }

        let shared_rx = Arc::clone(shared);
        let is_hevc = codec.is_hevc();
        let is_ivf = codec.is_ivf();
        let is_av1 = codec.wire_codec() == kuku_proto::VideoFrameCodec::Av1;
        let reader_thread = std::thread::Builder::new()
            .name("kuku-ffmpeg-rx".into())
            .spawn(move || {
                let mut buf = [0u8; 64 * 1024];
                let mut acc = Vec::with_capacity(128 * 1024);
                let mut ivf_reader = super::IvfStreamReader::new(is_av1);
                loop {
                    match stdout.read(&mut buf) {
                        Ok(0) => {
                            if !is_ivf {
                                for (au, is_kf) in
                                    super::drain_annex_b_aus_from_buf(&mut acc, is_hevc, true, true)
                                {
                                    push_au_bounded(&shared_rx, au, is_kf, width, height);
                                }
                            }
                            if let Ok(mut st) = shared_rx.0.lock() {
                                st.eof = true;
                                shared_rx.1.notify_all();
                            }
                            break;
                        }
                        Ok(n) => {
                            if is_ivf {
                                for (au, is_kf) in ivf_reader.push_and_drain(&buf[..n]) {
                                    push_au_bounded(&shared_rx, au, is_kf, width, height);
                                }
                            } else {
                                acc.extend_from_slice(&buf[..n]);
                                for (au, is_kf) in super::drain_annex_b_aus_from_buf(
                                    &mut acc, is_hevc, false, false,
                                ) {
                                    push_au_bounded(&shared_rx, au, is_kf, width, height);
                                }
                                if !acc.is_empty() && !linux_fd_has_pending_read(&stdout, 1) {
                                    for (au, is_kf) in super::drain_annex_b_aus_from_buf(
                                        &mut acc, is_hevc, true, false,
                                    ) {
                                        push_au_bounded(&shared_rx, au, is_kf, width, height);
                                    }
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            if let Ok(mut st) = shared_rx.0.lock() {
                                st.eof = true;
                                shared_rx.1.notify_all();
                            }
                            break;
                        }
                    }
                }
            })
            .map_err(|e| format!("failed to spawn ffmpeg reader thread: {e}"))?;

        Ok(SpawnedFfmpegChild {
            child,
            stdin,
            reader_thread,
            stderr_thread: stderr_tx,
            stderr_rx: stderr_rx_opt,
        })
    }

    pub(crate) struct FfmpegCliEncoder {
        codec: LinuxFfmpegCodec,
        vaapi_render_node: Option<String>,
        stream_tag: &'static str,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        applied_bitrate_bps: u32,
        high_compression: bool,
        child: Option<Child>,
        stdin: Option<ChildStdin>,
        reader_thread: Option<JoinHandle<()>>,
        stderr_thread: Option<JoinHandle<()>>,
        stderr_rx: Option<std::sync::mpsc::Receiver<String>>,
        shared: Arc<(Mutex<OutputQueueState>, Condvar)>,
        nv12_scratch: Vec<u8>,
        frames_sent: u64,
        emitted_from_child: u64,
        empty_streak: u8,
        persistent_empty_streak: u32,
        no_output_since: Option<Instant>,
        last_restarted_at: Instant,
    }

    impl Drop for FfmpegCliEncoder {
        fn drop(&mut self) {
            let _ = self.shutdown_child_with_diag(true, false);
        }
    }

    impl FfmpegCliEncoder {
        pub(crate) fn new(params: &LinuxEncodeParams) -> Result<Self, String> {
            let (codec, vaapi_render_node) =
                select_linux_ffmpeg_encoder(params.prefer_hevc, false).ok_or_else(|| {
                    "No working ffmpeg H.264/HEVC encoder found on Linux".to_owned()
                })?;
            Self::spawn_with_selected(codec, vaapi_render_node, params)
        }

        pub(crate) fn new_for_wire_codec(params: &LinuxEncodeParams) -> Result<Self, String> {
            let (codec, vaapi_render_node) =
                select_linux_ffmpeg_encoder_for_wire_codec(params.target_codec).ok_or_else(|| {
                    format!(
                        "No working ffmpeg {:?} encoder found on Linux",
                        params.target_codec
                    )
                })?;
            Self::spawn_with_selected(codec, vaapi_render_node, params)
        }

        fn spawn_with_selected(
            codec: LinuxFfmpegCodec,
            vaapi_render_node: Option<String>,
            params: &LinuxEncodeParams,
        ) -> Result<Self, String> {

            let even_w = (params.width & !1).clamp(16, 4096);
            let even_h = (params.height & !1).clamp(16, 4096);
            let eff_fps = params.fps.clamp(5, 144);
            let eff_bps = params.bitrate_bps.clamp(150_000, 100_000_000);
            let shared = Arc::new((
                Mutex::new(OutputQueueState {
                    queue: VecDeque::with_capacity(OUTPUT_QUEUE_CAP),
                    eof: false,
                }),
                Condvar::new(),
            ));
            let spawned = spawn_ffmpeg_child(
                FfmpegSpawnSpec {
                    codec,
                    width: even_w,
                    height: even_h,
                    fps: eff_fps,
                    bitrate_bps: eff_bps,
                    vaapi_render_node: vaapi_render_node.as_deref(),
                    high_compression: params.high_compression,
                    stream_tag: params.stream_tag,
                    reason: "init",
                },
                &shared,
            )?;
            let nv12_len = (even_w as usize) * (even_h as usize) * 3 / 2;

            Ok(Self {
                codec,
                vaapi_render_node,
                stream_tag: params.stream_tag,
                width: even_w,
                height: even_h,
                fps: eff_fps,
                bitrate_bps: eff_bps,
                applied_bitrate_bps: eff_bps,
                high_compression: params.high_compression,
                child: Some(spawned.child),
                stdin: Some(spawned.stdin),
                reader_thread: Some(spawned.reader_thread),
                stderr_thread: spawned.stderr_thread,
                stderr_rx: spawned.stderr_rx,
                shared,
                nv12_scratch: vec![0u8; nv12_len],
                frames_sent: 0,
                emitted_from_child: 0,
                empty_streak: 0,
                persistent_empty_streak: 0,
                no_output_since: None,
                last_restarted_at: Instant::now(),
            })
        }

        fn record_emitted_au(&mut self) {
            self.empty_streak = 0;
            self.persistent_empty_streak = 0;
            self.no_output_since = None;
            self.emitted_from_child = self.emitted_from_child.saturating_add(1);
        }

        fn fail_runtime_encoder(&mut self, reason: &str) -> String {
            let (rc, stderr_tail) = self.shutdown_child_with_diag(true, true);
            let msg = format!(
                "Linux ffmpeg ({:?}) {reason} (rc={rc:?}, frames_sent={}, emitted={}, empty_streak={}, stderr={stderr_tail:?})",
                self.codec,
                self.frames_sent,
                self.emitted_from_child,
                self.persistent_empty_streak
            );
            if self.emitted_from_child == 0 {
                super::demote_linux_ffmpeg_codec(self.codec, &msg);
            }
            msg
        }

        fn submit_nv12_frame(
            &mut self,
            nv12_override: Option<&[u8]>,
            dst_w: u32,
            dst_h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            let elapsed_since_restart = self.last_restarted_at.elapsed();
            let can_restart_for_keyframe = elapsed_since_restart >= KEYFRAME_RESTART_COOLDOWN;
            let bitrate_changed_significantly = super::linux_bitrate_changed_significantly(
                self.applied_bitrate_bps,
                self.bitrate_bps,
            ) && elapsed_since_restart >= BITRATE_REINIT_DEBOUNCE;
            let child_eof = self
                .shared
                .0
                .lock()
                .map(|st| st.eof)
                .unwrap_or(self.stdin.is_none());

            match super::decide_linux_child_action(
                dst_w,
                dst_h,
                self.width,
                self.height,
                force_keyframe,
                can_restart_for_keyframe,
                self.emitted_from_child,
                bitrate_changed_significantly,
                self.stdin.is_some(),
                child_eof,
            ) {
                super::LinuxChildAction::FailEofBeforeOutput => {
                    return Err(
                        self.fail_runtime_encoder("child reached EOF before emitting any frame")
                    );
                }
                super::LinuxChildAction::Restart { clear_queue } => {
                    let restart_reason = if dst_w != self.width || dst_h != self.height {
                        "resize"
                    } else if child_eof || self.stdin.is_none() {
                        "eof"
                    } else if force_keyframe && can_restart_for_keyframe {
                        "force_kf"
                    } else {
                        "bitrate"
                    };
                    self.restart_child(dst_w, dst_h, clear_queue, restart_reason)?;
                }
                super::LinuxChildAction::Keep => {}
            }

            let write_res = {
                let payload = nv12_override.unwrap_or(&self.nv12_scratch);
                match self.stdin.as_mut() {
                    Some(stdin) => stdin.write_all(payload),
                    None => Err(std::io::Error::new(
                        std::io::ErrorKind::BrokenPipe,
                        "ffmpeg stdin closed",
                    )),
                }
            };
            if let Err(write_err) = write_res {
                if self.emitted_from_child == 0 {
                    return Err(self.fail_runtime_encoder(&format!(
                        "stdin write failed before emitting any frame: {write_err}"
                    )));
                }
                self.restart_child(dst_w, dst_h, true, "broken_pipe")?;
                let payload = nv12_override.unwrap_or(&self.nv12_scratch);
                let stdin = self
                    .stdin
                    .as_mut()
                    .ok_or_else(|| "ffmpeg stdin closed after restart".to_owned())?;
                if let Err(e) = stdin.write_all(payload) {
                    return Err(self.fail_runtime_encoder(&format!(
                        "stdin write failed after restart: {e}"
                    )));
                }
            }

            let expect_idr = self.frames_sent == 0;
            self.frames_sent = self.frames_sent.saturating_add(1);
            let wait_budget = super::linux_submit_wait_budget(
                self.emitted_from_child,
                self.frames_sent,
                expect_idr,
            );
            let no_output_start = *self.no_output_since.get_or_insert_with(Instant::now);

            let deadline = Instant::now() + wait_budget;
            let mut guard = self
                .shared
                .0
                .lock()
                .map_err(|_| "ffmpeg output queue lock poisoned".to_owned())?;
            let mut saw_eof = false;
            let mut popped_au = None;
            loop {
                if let Some(au) = guard.queue.pop_front() {
                    popped_au = Some(au);
                    break;
                }
                if guard.eof {
                    saw_eof = true;
                    break;
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    break;
                }
                let (next_guard, wait_res) = self
                    .shared
                    .1
                    .wait_timeout(guard, rem)
                    .map_err(|_| "ffmpeg output condvar poisoned".to_owned())?;
                guard = next_guard;
                if let Some(au) = guard.queue.pop_front() {
                    popped_au = Some(au);
                    break;
                }
                if guard.eof {
                    saw_eof = true;
                    break;
                }
                if wait_res.timed_out() {
                    break;
                }
            }
            drop(guard);

            if let Some(au) = popped_au {
                self.record_emitted_au();
                return Ok(au);
            }
            if saw_eof {
                return Err(self.fail_runtime_encoder("closed output before producing frame"));
            }

            self.empty_streak = self.empty_streak.saturating_add(1);
            self.persistent_empty_streak = self.persistent_empty_streak.saturating_add(1);
            if let Some(reason) = super::linux_no_output_failure_reason(
                no_output_start.elapsed(),
                self.persistent_empty_streak,
            ) {
                return Err(self.fail_runtime_encoder(reason));
            }
            Ok((Vec::new(), false, self.width, self.height))
        }

        fn shutdown_child_with_diag(
            &mut self,
            clear_queue: bool,
            error_path: bool,
        ) -> (Option<i32>, String) {
            drop(self.stdin.take());
            let mut exit_code = None;
            let mut exited_on_own = false;
            if let Some(mut child) = self.child.take() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        exit_code = status.code();
                        exited_on_own = true;
                    }
                    Ok(None) => {
                        let _ = child.kill();
                        if let Ok(status) = child.wait() {
                            exit_code = status.code();
                        }
                    }
                    Err(_) => {
                        let _ = child.kill();
                        if let Ok(status) = child.wait() {
                            exit_code = status.code();
                        }
                    }
                }
            }
            if let Some(h) = self.reader_thread.take() {
                let _ = h.join();
            }
            let stderr_tail = self
                .stderr_rx
                .take()
                .and_then(|rx| rx.recv_timeout(Duration::from_millis(200)).ok())
                .unwrap_or_default();
            if let Some(h) = self.stderr_thread.take()
                && !stderr_tail.is_empty()
            {
                let _ = h.join();
            }
            if clear_queue && let Ok(mut st) = self.shared.0.lock() {
                st.queue.clear();
            }
            if error_path || (exited_on_own && exit_code != Some(0)) || !stderr_tail.is_empty() {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "video.encoder",
                    &format!(
                        "Linux ffmpeg shutdown diag ({:?}): error_path={error_path} exited_on_own={exited_on_own} rc={exit_code:?} emitted={} stderr={stderr_tail:?}",
                        self.codec, self.emitted_from_child
                    ),
                );
            }
            (exit_code, stderr_tail)
        }

        fn restart_child(
            &mut self,
            width: u32,
            height: u32,
            clear_queue: bool,
            reason: &'static str,
        ) -> Result<(), String> {
            let _ = self.shutdown_child_with_diag(clear_queue, false);
            let spawned = spawn_ffmpeg_child(
                FfmpegSpawnSpec {
                    codec: self.codec,
                    width,
                    height,
                    fps: self.fps,
                    bitrate_bps: self.bitrate_bps,
                    vaapi_render_node: self.vaapi_render_node.as_deref(),
                    high_compression: self.high_compression,
                    stream_tag: self.stream_tag,
                    reason,
                },
                &self.shared,
            )?;
            self.width = width;
            self.height = height;
            self.applied_bitrate_bps = self.bitrate_bps;
            self.child = Some(spawned.child);
            self.stdin = Some(spawned.stdin);
            self.reader_thread = Some(spawned.reader_thread);
            self.stderr_thread = spawned.stderr_thread;
            self.stderr_rx = spawned.stderr_rx;
            self.frames_sent = 0;
            self.emitted_from_child = 0;
            self.empty_streak = 0;
            self.persistent_empty_streak = 0;
            self.no_output_since = None;
            self.last_restarted_at = Instant::now();
            Ok(())
        }
    }

    impl LinuxVideoEncoderBackend for FfmpegCliEncoder {
        fn backend_kind(&self) -> LinuxBackendKind {
            LinuxBackendKind::ExternalFfmpegCli
        }

        fn is_hevc(&self) -> bool {
            self.codec.is_hevc()
        }

        fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
            self.codec.wire_codec()
        }

        fn is_hardware_accelerated(&self) -> bool {
            self.codec.is_hardware_accelerated()
        }

        fn supports_zero_restart_reconfig(&self) -> bool {
            false
        }

        fn acquire_nv12_write_slot(&mut self, w: u32, h: u32) -> Option<&mut [u8]> {
            let even_w = (w & !1).clamp(16, 4096);
            let even_h = (h & !1).clamp(16, 4096);
            let needed = (even_w as usize) * (even_h as usize) * 3 / 2;
            if self.nv12_scratch.len() != needed {
                self.nv12_scratch.resize(needed, 0);
            }
            Some(&mut self.nv12_scratch)
        }

        fn encode_nv12_slot(
            &mut self,
            nv12: Option<&[u8]>,
            w: u32,
            h: u32,
            force_keyframe: bool,
        ) -> Result<(Vec<u8>, bool, u32, u32), String> {
            self.submit_nv12_frame(nv12, w, h, force_keyframe)
        }

        fn set_bitrate_live(&mut self, bitrate_bps: u32) -> Result<(), String> {
            self.bitrate_bps = bitrate_bps.clamp(150_000, 100_000_000);
            Ok(())
        }

        fn set_fps_live(&mut self, fps: u32) -> Result<(), String> {
            self.fps = fps.clamp(5, 144);
            Ok(())
        }

        fn set_qp_bounds_live(&mut self, _qp_min: u8, _qp_max: u8) -> Result<(), String> {
            Ok(())
        }

        fn reconfigure_dimensions(&mut self, width: u32, height: u32) -> Result<(), String> {
            let even_w = (width & !1).clamp(16, 4096);
            let even_h = (height & !1).clamp(16, 4096);
            if even_w != self.width || even_h != self.height {
                self.restart_child(even_w, even_h, true, "resize")?;
            }
            Ok(())
        }

        fn is_warming_up(&self) -> bool {
            self.emitted_from_child == 0
        }

        fn take_pending_output(&mut self) -> Option<(Vec<u8>, bool, u32, u32)> {
            let popped = self
                .shared
                .0
                .lock()
                .ok()
                .and_then(|mut st| st.queue.pop_front());
            if let Some(ref au) = popped
                && !au.0.is_empty()
            {
                self.record_emitted_au();
            }
            popped
        }

        fn poll_pending_outputs(&mut self) -> Result<Option<(Vec<u8>, bool, u32, u32)>, String> {
            if let Some(au) = self.take_pending_output() {
                return Ok(Some(au));
            }
            let eof = self
                .shared
                .0
                .lock()
                .map(|st| st.eof && st.queue.is_empty())
                .unwrap_or(false);
            if eof && self.frames_sent > 0 {
                let (rc, stderr_tail) = self.shutdown_child_with_diag(true, true);
                let msg = format!(
                    "ffmpeg encoder ({:?}) child exited unexpectedly (rc={rc:?}, emitted={}, stderr={stderr_tail:?})",
                    self.codec, self.emitted_from_child
                );
                if self.emitted_from_child == 0 {
                    super::demote_linux_ffmpeg_codec(self.codec, &msg);
                }
                return Err(msg);
            }
            Ok(None)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ivf_packet(frame: &[u8], pts: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(12 + frame.len());
        out.extend_from_slice(&(frame.len() as u32).to_le_bytes());
        out.extend_from_slice(&pts.to_le_bytes());
        out.extend_from_slice(frame);
        out
    }

    #[test]
    fn ivf_stream_reader_splits_av1_and_vp9_frames_across_chunk_boundaries() {
        let mut stream = Vec::new();
        stream.extend_from_slice(b"DKIF");
        stream.extend_from_slice(&[0u8; 28]); // rest of 32-byte header
        // AV1 frame 0: OBU_SEQUENCE_HEADER (type=1 -> 0x08 | has_size=0x02 => 0x0a), size=2, payload
        let av1_kf = vec![0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x01, 0xcc];
        // AV1 frame 1: OBU_FRAME (type=6 -> 0x30 | has_size=0x02 => 0x32), size=2, payload
        let av1_p = vec![0x32, 0x02, 0x11, 0x22];
        stream.extend_from_slice(&make_ivf_packet(&av1_kf, 0));
        stream.extend_from_slice(&make_ivf_packet(&av1_p, 1));

        let mut reader = IvfStreamReader::new(true);
        let mut parsed = Vec::new();
        // Feed 7 bytes at a time to exercise header & frame boundary splits.
        for chunk in stream.chunks(7) {
            parsed.extend(reader.push_and_drain(chunk));
        }
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0], (av1_kf, true));
        assert_eq!(parsed[1], (av1_p, false));

        // VP9 keyframes: frame_marker=0b10, profile=0, show_existing=0, frame_type=0 => 0x80
        let mut vp9_stream = Vec::new();
        vp9_stream.extend_from_slice(b"DKIF");
        vp9_stream.extend_from_slice(&[0u8; 28]);
        let vp9_kf = vec![0x80, 0x49, 0x83, 0x42];
        // VP9 inter frame: frame_marker=0b10, profile=0, show_existing=0, frame_type=1 => 0x84
        let vp9_p = vec![0x84, 0x00, 0x01];
        vp9_stream.extend_from_slice(&make_ivf_packet(&vp9_kf, 0));
        vp9_stream.extend_from_slice(&make_ivf_packet(&vp9_p, 1));
        let vp9_parsed = parse_ivf_frames(&vp9_stream, false);
        assert_eq!(vp9_parsed.len(), 2);
        assert_eq!(vp9_parsed[0], (vp9_kf, true));
        assert_eq!(vp9_parsed[1], (vp9_p, false));
    }

    #[test]
    fn ffmpeg_args_use_ivf_for_av1_and_vp9() {
        let av1_args = build_linux_ffmpeg_args(LinuxFfmpegCodec::Libsvtav1, 1280, 720, 30, 3_000_000);
        assert!(av1_args.windows(2).any(|w| w == ["-f", "ivf"]));
        assert!(av1_args.windows(2).any(|w| w == ["-preset", "10"]));
        assert!(!av1_args.iter().any(|a| a == "-aud"));

        let vp9_args = build_linux_ffmpeg_args(LinuxFfmpegCodec::LibvpxVp9, 1280, 720, 30, 3_000_000);
        assert!(vp9_args.windows(2).any(|w| w == ["-f", "ivf"]));
        assert!(vp9_args.windows(2).any(|w| w == ["-deadline", "realtime"]));
        assert!(vp9_args.windows(2).any(|w| w == ["-cpu-used", "8"]));
        assert!(vp9_args.windows(2).any(|w| w == ["-lag-in-frames", "0"]));
        assert!(!vp9_args.iter().any(|a| a == "-aud"));
    }
}
