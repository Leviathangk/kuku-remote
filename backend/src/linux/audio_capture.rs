//! Zero-build-dep dynamic `dlopen` host system audio capture for Linux desktop hosts (`docs/35`).
//!
//! Tiered capture architecture with zero compile-time C dependencies and zero `DT_NEEDED` ELF
//! entries (preserving `debian:10` / `GLIBC <= 2.28` compatibility for `kuku-remote-backend` and
//! `kuku-remote-lite`):
//! - **Tier 1**: Native PipeWire (`dlopen("libpipewire-0.3.so.0")`) with
//!   `PW_KEY_STREAM_CAPTURE_SINK` (`stream.capture.sink = "true"`).
//! - **Tier 2**: PulseAudio (`dlopen("libpulse.so.0")`) async `pa_mainloop` capturing the resolved
//!   default sink's `.monitor` source with live hotplug subscription & echo suppression.
//! - **Headless / Pre-login**: Silent 0%-CPU degradation when no sound server is running; blocked
//!   entirely inside `--linux-prelogin-service` root daemon mode.
//!
//! Both tiers feed a shared `kuku_proto::ImaAdpcmStereoEncoder::new(24_000)` framer so packet `seq`
//! stays strictly monotonic across sink hotplugs, idle pauses, and Tier-1 -> Tier-2 fallback.

#[cfg(any(target_os = "linux", test))]
use std::collections::VecDeque;
#[cfg(any(target_os = "linux", test))]
use std::sync::Arc;

/// Target capture sample rate (matches Windows WASAPI loopback and macOS SCStream).
#[cfg(any(target_os = "linux", test))]
pub const LINUX_AUDIO_SAMPLE_RATE_HZ: u32 = 24_000;
/// Stereo interleaved `i16` sample count per 20ms frame (`480 frames * 2 channels`).
#[cfg(any(target_os = "linux", test))]
pub const LINUX_AUDIO_FRAME_SAMPLES: usize = 960;
/// Byte size of one 20ms stereo `s16le` frame (`960 * 2 bytes`).
#[cfg(any(target_os = "linux", test))]
pub const LINUX_AUDIO_FRAME_BYTES: usize = LINUX_AUDIO_FRAME_SAMPLES * 2;
/// Pure digital silence tail length in 20ms frames before gating stops emission (`10 * 20ms = 200ms`).
#[cfg(any(target_os = "linux", test))]
pub const LINUX_AUDIO_SILENCE_TAIL_FRAMES: u32 = 10;
/// Maximum queued encoded packets in the ring buffer (matches Windows/macOS).
#[cfg(any(target_os = "linux", test))]
pub const LINUX_AUDIO_RING_CAP: usize = 28;
/// Flush unpolled audio older than this when a new viewer attaches with `after_seq == 0`.
#[cfg(any(target_os = "linux", test))]
pub const LINUX_AUDIO_STALE_MS: u64 = 500;

// ============================================================================
// Pure Cross-Platform Policy, Sink Selection, Framing & Ring Helpers (`linux` + `test`)
// ============================================================================

/// Returns `true` when host audio capture must stay disabled (`--linux-prelogin-service` root
/// daemon or process shutdown).
#[cfg(any(target_os = "linux", test))]
pub fn should_block_linux_audio_capture(is_prelogin_service: bool, shutting_down: bool) -> bool {
    is_prelogin_service || shutting_down
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinuxSinkState {
    Running,
    Idle,
    Suspended,
    Other,
}

#[cfg(any(target_os = "linux", test))]
impl LinuxSinkState {
    #[cfg(target_os = "linux")]
    fn from_pa_state(raw: i32) -> Self {
        match raw {
            0 => Self::Running,
            1 => Self::Idle,
            2 => Self::Suspended,
            _ => Self::Other,
        }
    }

    fn priority_rank(self) -> u8 {
        match self {
            Self::Running => 3,
            Self::Idle => 2,
            Self::Suspended => 1,
            Self::Other => 0,
        }
    }
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxSinkCandidate {
    pub name: String,
    pub description: String,
    pub monitor_source_name: String,
    pub state: LinuxSinkState,
}

#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxMonitorSelection {
    pub sink_name: String,
    pub monitor_source: String,
    pub used_fallback: bool,
}

/// Excludes KuKu's own virtual mic sinks (`kuku_remote_mic`, `kuku_remote_vmic_sink`) and active
/// 3rd-party mirror cables to prevent echo/howling feedback loops with `#35` mic uplink.
#[cfg(any(target_os = "linux", test))]
pub fn is_excluded_linux_sink(name: &str, description: &str) -> bool {
    let trimmed = name.trim();
    let low_name = trimmed.to_ascii_lowercase();
    let low_desc = description.trim().to_ascii_lowercase();
    if trimmed.eq_ignore_ascii_case(crate::mic_uplink::KUKU_VMIC_LINUX_SINK_NAME)
        || low_name.contains("kuku_remote_mic")
        || low_desc.contains("kuku_remote_mic")
    {
        return true;
    }
    crate::mic_uplink::should_exclude_loopback_endpoint_name(trimmed)
        || crate::mic_uplink::should_exclude_loopback_endpoint_name(description)
}

/// Returns `true` when Tier-1 PipeWire (`stream.capture.sink=true`) must yield to Tier-2
/// PulseAudio because a `#35` virtual microphone mirror endpoint is active. PipeWire's generic
/// sink-capture stream cannot enumerate and exclude specific sinks, whereas PulseAudio explicitly
/// enforces `is_excluded_linux_sink`.
#[cfg(any(target_os = "linux", test))]
pub fn should_yield_pipewire_for_vmic_exclusion(active_mirror: Option<&str>) -> bool {
    active_mirror.is_some()
}

/// Outcome classification controlling whether Tier-1 PipeWire applies the 60s failure cooldown.
#[cfg(any(target_os = "linux", test))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipeWireFallbackAction {
    CleanIdleExit,
    YieldToPulseNoCooldown,
    FallbackToPulseWithCooldown,
}

/// Updates `pw_fallback_until_ms` without penalizing vmic-exclusion yields with a cooldown.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn decide_pw_fallback_until_ms(
    current_until_ms: u64,
    now_ms: u64,
    cooldown_ms: u64,
    action: PipeWireFallbackAction,
) -> u64 {
    match action {
        PipeWireFallbackAction::FallbackToPulseWithCooldown => now_ms.saturating_add(cooldown_ms),
        PipeWireFallbackAction::YieldToPulseNoCooldown
        | PipeWireFallbackAction::CleanIdleExit => current_until_ms,
    }
}

/// Tracks continuous time spent outside `PAUSED`/`STREAMING`. Resets whenever the stream is linked
/// so brief hotplug blips after startup do not trigger a false fallback timeout.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn update_pw_unlinked_timeout(
    unlinked_since_ms: &mut Option<u64>,
    is_linked: bool,
    now_ms: u64,
    timeout_ms: u64,
) -> bool {
    if is_linked {
        *unlinked_since_ms = None;
        return false;
    }
    let since = *unlinked_since_ms.get_or_insert(now_ms);
    now_ms.saturating_sub(since) > timeout_ms
}

/// Resolves the monitor source name corresponding to a sink.
#[cfg(any(target_os = "linux", test))]
pub fn monitor_source_for_sink(sink_name: &str, monitor_source_name: &str) -> Option<String> {
    let mon = monitor_source_name.trim();
    if !mon.is_empty() {
        return Some(mon.to_owned());
    }
    let sink = sink_name.trim();
    if sink.is_empty() {
        return None;
    }
    if sink.ends_with(".monitor") {
        Some(sink.to_owned())
    } else {
        Some(format!("{sink}.monitor"))
    }
}

/// Picks the best monitor source to capture from server info + sink list:
/// 1. Server `default_sink` if present in `sinks` and not excluded.
/// 2. Best non-excluded sink ranked by `Running > Idle > Suspended > Other` (server order ties).
/// 3. Synthesized `<default_sink>.monitor` if `sinks` is empty and `default_sink` is not excluded.
#[cfg(any(target_os = "linux", test))]
pub fn select_linux_capture_monitor_source(
    default_sink: Option<&str>,
    sinks: &[LinuxSinkCandidate],
) -> Option<LinuxMonitorSelection> {
    let def_trimmed = default_sink.map(str::trim).filter(|s| !s.is_empty());

    if let Some(def) = def_trimmed
        && let Some(found) = sinks.iter().find(|s| s.name.trim() == def)
        && !is_excluded_linux_sink(&found.name, &found.description)
        && let Some(monitor_source) =
            monitor_source_for_sink(&found.name, &found.monitor_source_name)
    {
        return Some(LinuxMonitorSelection {
            sink_name: found.name.trim().to_owned(),
            monitor_source,
            used_fallback: false,
        });
    }

    let mut best: Option<(u8, &LinuxSinkCandidate, String)> = None;
    for sink in sinks {
        if is_excluded_linux_sink(&sink.name, &sink.description) {
            continue;
        }
        let Some(monitor_source) = monitor_source_for_sink(&sink.name, &sink.monitor_source_name)
        else {
            continue;
        };
        let rank = sink.state.priority_rank();
        let replace = match &best {
            None => true,
            Some((best_rank, _, _)) => rank > *best_rank,
        };
        if replace {
            best = Some((rank, sink, monitor_source));
        }
    }
    if let Some((_, sink, monitor_source)) = best {
        return Some(LinuxMonitorSelection {
            sink_name: sink.name.trim().to_owned(),
            monitor_source,
            used_fallback: true,
        });
    }

    if sinks.is_empty()
        && let Some(def) = def_trimmed
        && !is_excluded_linux_sink(def, "")
        && let Some(monitor_source) = monitor_source_for_sink(def, "")
    {
        return Some(LinuxMonitorSelection {
            sink_name: def.to_owned(),
            monitor_source,
            used_fallback: false,
        });
    }

    None
}

#[cfg(any(target_os = "linux", test))]
fn should_notify_audio_wake_on_poll(
    was_stopped: bool,
    idle_parked: bool,
    elapsed_since_prev_poll_ms: u64,
    idle_timeout_ms: u64,
) -> bool {
    was_stopped || idle_parked || elapsed_since_prev_poll_ms > idle_timeout_ms
}

/// Stateful PCM `s16le` chunk-to-IMA-ADPCM framer preserving monotonic packet sequence numbers.
#[cfg(any(target_os = "linux", test))]
pub struct LinuxAudioFrameFramer {
    pending_byte: Option<u8>,
    accum: Vec<i16>,
    encoder: kuku_proto::ImaAdpcmStereoEncoder,
    silent_frame_streak: u32,
}

#[cfg(any(target_os = "linux", test))]
impl Default for LinuxAudioFrameFramer {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(target_os = "linux", test))]
impl LinuxAudioFrameFramer {
    pub fn new() -> Self {
        Self {
            pending_byte: None,
            accum: Vec::with_capacity(LINUX_AUDIO_FRAME_SAMPLES * 2),
            encoder: kuku_proto::ImaAdpcmStereoEncoder::new(LINUX_AUDIO_SAMPLE_RATE_HZ),
            silent_frame_streak: 0,
        }
    }

    /// Accepts arbitrarily aligned `s16le` interleaved stereo PCM bytes and emits encoded frames.
    pub fn push_pcm_s16le_bytes(&mut self, bytes: &[u8], out: &mut Vec<(u32, Arc<Vec<u8>>)>) {
        if bytes.is_empty() {
            return;
        }
        let mut rest = bytes;
        if let Some(lead) = self.pending_byte.take() {
            self.accum.push(i16::from_le_bytes([lead, rest[0]]));
            rest = &rest[1..];
        }
        let (pairs, rem) = rest.as_chunks::<2>();
        for &pair in pairs {
            self.accum.push(i16::from_le_bytes(pair));
        }
        if let Some(&last) = rem.first() {
            self.pending_byte = Some(last);
        }

        while self.accum.len() >= LINUX_AUDIO_FRAME_SAMPLES {
            let frame = &self.accum[..LINUX_AUDIO_FRAME_SAMPLES];
            let is_digital_silence = frame.iter().all(|&s| s.unsigned_abs() <= 20);
            if is_digital_silence {
                self.silent_frame_streak = self.silent_frame_streak.saturating_add(1);
            } else {
                self.silent_frame_streak = 0;
            }
            // Gate pure digital silence after a 200ms (10 x 20ms) tail so idle desktops stop
            // encoding and sending 50 silent ADPCM packets/sec (matches Windows WASAPI loopback).
            if self.silent_frame_streak <= LINUX_AUDIO_SILENCE_TAIL_FRAMES
                && let Some(pkt) = self.encoder.encode_frame(frame)
            {
                let seq = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
                out.push((seq, Arc::new(pkt)));
            }
            self.accum.drain(..LINUX_AUDIO_FRAME_SAMPLES);
        }
    }

    /// Clears partial sample buffers on sink rebind/idle/fallback while keeping `encoder` alive so
    /// the 32-bit packet `seq` header stays strictly monotonic across hotplugs and pauses.
    pub fn reset_buffers_for_rebind(&mut self) {
        self.pending_byte = None;
        self.accum.clear();
        self.silent_frame_streak = 0;
    }
}

/// Bounded sequence-indexed ring buffer for encoded `OP_AUDIO_FRAME` packets.
#[cfg(any(target_os = "linux", test))]
pub struct LinuxAudioRing {
    queue: VecDeque<(u32, Arc<Vec<u8>>)>,
    last_push_ms: u64,
}

#[cfg(any(target_os = "linux", test))]
impl Default for LinuxAudioRing {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(target_os = "linux", test))]
impl LinuxAudioRing {
    pub fn new() -> Self {
        Self {
            queue: VecDeque::with_capacity(LINUX_AUDIO_RING_CAP + 4),
            last_push_ms: 0,
        }
    }

    pub fn push(&mut self, seq: u32, pkt: Arc<Vec<u8>>, now_ms: u64) {
        self.last_push_ms = now_ms;
        while self.queue.len() >= LINUX_AUDIO_RING_CAP {
            self.queue.pop_front();
        }
        self.queue.push_back((seq, pkt));
    }

    pub fn take(&mut self, after_seq: u32, now_ms: u64) -> Option<(u32, Arc<Vec<u8>>)> {
        if self.queue.is_empty() {
            return None;
        }
        if after_seq == 0 {
            if self.last_push_ms > 0
                && now_ms.saturating_sub(self.last_push_ms) > LINUX_AUDIO_STALE_MS
            {
                self.queue.clear();
                return None;
            }
            return self.queue.back().cloned();
        }
        self.queue
            .iter()
            .find(|(s, _)| s.wrapping_sub(after_seq) < 0x8000_0000 && *s != after_seq)
            .cloned()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
        self.last_push_ms = 0;
    }
}

// ============================================================================
// Linux Runtime Tier-1 PipeWire + Tier-2 PulseAudio Capture Engine
// ============================================================================

#[cfg(target_os = "linux")]
mod runtime {
    use super::*;
    use crate::linux::pipewire_dl::{
        PW_DIRECTION_INPUT, PW_ID_ANY, PW_STREAM_FLAG_AUTOCONNECT, PW_STREAM_FLAG_MAP_BUFFERS,
        PW_STREAM_STATE_ERROR, PW_STREAM_STATE_PAUSED, PW_STREAM_STATE_STREAMING,
        PW_STREAM_STATE_UNCONNECTED, PipeWireLib, PwStreamEvents, SPA_AUDIO_FORMAT_S16_LE,
        SPA_PARAM_FORMAT, SpaHook, SpaPod, build_enum_audio_format_pod,
        parse_negotiated_audio_format_ptr,
    };
    use crate::linux::sys_dl::{load_sym, open_any};
    use std::ffi::{CStr, CString, c_char, c_int, c_uint, c_void};
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU8, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    const AUDIO_IDLE_TIMEOUT_MS: u64 = 4_000;
    const HOTPLUG_DEBOUNCE_MS: u64 = 80;
    const WARN_RATE_LIMIT_MS: u64 = 30_000;
    const RETRY_NO_SINK_MS: u64 = 1_000;
    const PW_START_TIMEOUT_MS: u64 = 2_000;
    const PW_FALLBACK_COOLDOWN_MS: u64 = 60_000;
    const MAINLOOP_POLL_TIMEOUT_US: c_int = 20_000;
    const MAX_DRAIN_ITERS_PER_TICK: usize = 16;
    const PA_MAX_CHANNELS: usize = 32;

    const BACKEND_MODE_AUTO: u8 = 0;
    const BACKEND_MODE_FORCE_PULSE: u8 = 1;
    #[cfg(test)]
    const BACKEND_MODE_FORCE_PIPEWIRE: u8 = 2;

    const PA_SAMPLE_S16LE: c_int = 3;
    const PA_CONTEXT_NOAUTOSPAWN: c_uint = 0x1;
    const PA_CONTEXT_READY: c_int = 4;
    const PA_CONTEXT_FAILED: c_int = 5;
    const PA_CONTEXT_TERMINATED: c_int = 6;

    const PA_STREAM_READY: c_int = 2;
    const PA_STREAM_FAILED: c_int = 3;
    const PA_STREAM_TERMINATED: c_int = 4;
    const PA_STREAM_ADJUST_LATENCY: c_uint = 0x2000;
    const PA_STREAM_DONT_INHIBIT_AUTO_SUSPEND: c_uint = 0x8000;

    const PA_SUBSCRIPTION_MASK_SINK: c_uint = 0x1;
    const PA_SUBSCRIPTION_MASK_SERVER: c_uint = 0x80;
    const PA_SUBSCRIPTION_EVENT_FACILITY_MASK: c_uint = 0xF;
    const PA_SUBSCRIPTION_EVENT_SINK: c_uint = 0x0;
    const PA_SUBSCRIPTION_EVENT_SERVER: c_uint = 0x7;

    static LINUX_AUDIO_RING: OnceLock<Mutex<LinuxAudioRing>> = OnceLock::new();
    static LINUX_AUDIO_WAKE: OnceLock<(Mutex<bool>, Condvar)> = OnceLock::new();
    static LINUX_AUDIO_LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);
    static LINUX_AUDIO_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
    static LINUX_AUDIO_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);
    static LINUX_AUDIO_IDLE_PARKED: AtomicBool = AtomicBool::new(false);
    static LINUX_AUDIO_SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);
    static LINUX_AUDIO_ACTIVE_WORKERS: AtomicUsize = AtomicUsize::new(0);
    static LINUX_AUDIO_LAST_WARN_MS: AtomicU64 = AtomicU64::new(0);
    static LINUX_AUDIO_BACKEND_MODE: AtomicU8 = AtomicU8::new(BACKEND_MODE_AUTO);
    #[cfg(test)]
    static LINUX_AUDIO_LAST_BACKEND_TAG: AtomicU8 = AtomicU8::new(0); // 1 = pipewire, 2 = pulse

    fn monotonic_ms() -> u64 {
        static EPOCH: OnceLock<Instant> = OnceLock::new();
        EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    fn audio_ring() -> &'static Mutex<LinuxAudioRing> {
        LINUX_AUDIO_RING.get_or_init(|| Mutex::new(LinuxAudioRing::new()))
    }

    fn audio_wake() -> &'static (Mutex<bool>, Condvar) {
        LINUX_AUDIO_WAKE.get_or_init(|| (Mutex::new(false), Condvar::new()))
    }

    fn notify_audio_wake() {
        let (lock, cv) = audio_wake();
        if let Ok(mut g) = lock.lock() {
            *g = true;
        }
        cv.notify_all();
    }

    fn sleep_audio_interruptible(dur: Duration) -> bool {
        if LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire) {
            return true;
        }
        let (lock, cv) = audio_wake();
        if let Ok(mut g) = lock.lock() {
            if LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire) {
                return true;
            }
            if *g {
                *g = false;
                return false;
            }
            let (mut g, _) = cv.wait_timeout(g, dur).unwrap_or_else(|e| e.into_inner());
            *g = false;
        } else {
            std::thread::sleep(dur);
        }
        LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire)
    }

    fn record_diag_warn_throttled(msg: &str) {
        if cfg!(test) {
            return;
        }
        let now = monotonic_ms();
        let prev = LINUX_AUDIO_LAST_WARN_MS.load(Ordering::Relaxed);
        if prev == 0 || now.saturating_sub(prev) >= WARN_RATE_LIMIT_MS {
            LINUX_AUDIO_LAST_WARN_MS.store(now, Ordering::Relaxed);
            kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "audio.linux", msg);
        }
    }

    fn record_diag_info(msg: &str) {
        if cfg!(test) {
            return;
        }
        kuku_proto::record_diag(kuku_proto::DiagLevel::Info, "audio.linux", msg);
    }

    struct WorkerActiveGuard;
    impl Drop for WorkerActiveGuard {
        fn drop(&mut self) {
            LINUX_AUDIO_ACTIVE_WORKERS.fetch_sub(1, Ordering::AcqRel);
            LINUX_AUDIO_WORKER_STARTED.store(false, Ordering::Release);
        }
    }

    // ------------------------------------------------------------------------
    // Tier 1: Native PipeWire (`dlopen("libpipewire-0.3.so.0")`)
    // ------------------------------------------------------------------------

    enum PipeWireSessionOutcome {
        CleanIdleExit,
        YieldToPulseForVmicExclusion,
        FallbackToPulse,
    }

    struct PwAudioIngress {
        framer: Option<LinuxAudioFrameFramer>,
        encoded_batch: Vec<(u32, Arc<Vec<u8>>)>,
    }

    struct PwAudioStreamCtx {
        lib: &'static PipeWireLib,
        stream: *mut c_void,
        state: AtomicI32,
        failed: AtomicBool,
        logged_connected: AtomicBool,
        ingress: Mutex<PwAudioIngress>,
    }

    unsafe impl Send for PwAudioStreamCtx {}
    unsafe impl Sync for PwAudioStreamCtx {}

    unsafe extern "C" fn on_pw_audio_state_changed(
        data: *mut c_void,
        _old: i32,
        state: i32,
        err: *const c_char,
    ) {
        let _ = std::panic::catch_unwind(|| {
            if data.is_null() {
                return;
            }
            let ctx = unsafe { &*(data as *const PwAudioStreamCtx) };
            ctx.state.store(state, Ordering::Release);
            if state == PW_STREAM_STATE_ERROR {
                let err_txt = if err.is_null() {
                    "unknown PipeWire stream error".to_owned()
                } else {
                    unsafe { CStr::from_ptr(err) }
                        .to_string_lossy()
                        .into_owned()
                };
                record_diag_warn_throttled(&format!(
                    "PipeWire audio stream error ({err_txt}); falling back to PulseAudio"
                ));
                ctx.failed.store(true, Ordering::Release);
                notify_audio_wake();
            } else if (state == PW_STREAM_STATE_PAUSED || state == PW_STREAM_STATE_STREAMING)
                && !ctx.logged_connected.swap(true, Ordering::AcqRel)
            {
                record_diag_info(
                    "Linux PipeWire native sink loopback capture started (stream.capture.sink=true, s16le 2ch 24000Hz)",
                );
            }
        });
    }

    unsafe extern "C" fn on_pw_audio_param_changed(
        data: *mut c_void,
        id: u32,
        param: *const SpaPod,
    ) {
        let _ = std::panic::catch_unwind(|| {
            if data.is_null() || id != SPA_PARAM_FORMAT || param.is_null() {
                return;
            }
            let ctx = unsafe { &*(data as *const PwAudioStreamCtx) };
            let Some(fmt) = (unsafe { parse_negotiated_audio_format_ptr(param) }) else {
                return;
            };
            if fmt.spa_format != SPA_AUDIO_FORMAT_S16_LE
                || fmt.rate != LINUX_AUDIO_SAMPLE_RATE_HZ
                || fmt.channels != 2
            {
                record_diag_warn_throttled(&format!(
                    "PipeWire negotiated unexpected audio format (fmt=0x{:x} rate={} ch={}); falling back to PulseAudio",
                    fmt.spa_format, fmt.rate, fmt.channels
                ));
                ctx.failed.store(true, Ordering::Release);
                notify_audio_wake();
            }
        });
    }

    unsafe extern "C" fn on_pw_audio_process(data: *mut c_void) {
        let _ = std::panic::catch_unwind(|| {
            if data.is_null() {
                return;
            }
            let ctx = unsafe { &*(data as *const PwAudioStreamCtx) };
            if ctx.failed.load(Ordering::Acquire) || ctx.stream.is_null() {
                return;
            }
            let buf = unsafe { (ctx.lib.pw_stream_dequeue_buffer)(ctx.stream) };
            if buf.is_null() {
                return;
            }
            let mut emitted_any = false;
            unsafe {
                let spa_buf = (*buf).buffer;
                if !spa_buf.is_null() && (*spa_buf).n_datas > 0 && !(*spa_buf).datas.is_null() {
                    let d = &*(*spa_buf).datas;
                    if !d.data.is_null() && !d.chunk.is_null() && d.maxsize > 0 {
                        let chunk = &*d.chunk;
                        const SPA_CHUNK_FLAG_CORRUPTED: i32 = 1;
                        let offset = chunk.offset as usize;
                        let size = chunk.size as usize;
                        let maxsize = d.maxsize as usize;
                        if (chunk.flags & SPA_CHUNK_FLAG_CORRUPTED) == 0
                            && size > 0
                            && let Some(end) = offset.checked_add(size)
                            && end <= maxsize
                        {
                            let bytes =
                                std::slice::from_raw_parts(d.data.cast::<u8>().add(offset), size);
                            if let Ok(mut ing) = ctx.ingress.lock() {
                                ing.encoded_batch.clear();
                                let PwAudioIngress {
                                    framer: Some(framer),
                                    encoded_batch,
                                } = &mut *ing
                                else {
                                    let _ = (ctx.lib.pw_stream_queue_buffer)(ctx.stream, buf);
                                    return;
                                };
                                framer.push_pcm_s16le_bytes(bytes, encoded_batch);
                                if !encoded_batch.is_empty() {
                                    let now_ms = monotonic_ms();
                                    if let Ok(mut ring) = audio_ring().lock() {
                                        for (seq, pkt) in encoded_batch.drain(..) {
                                            ring.push(seq, pkt, now_ms);
                                        }
                                    }
                                    emitted_any = true;
                                }
                            }
                        }
                    }
                }
                let _ = (ctx.lib.pw_stream_queue_buffer)(ctx.stream, buf);
            }
            if emitted_any {
                crate::desktop_host::platform::notify_audio_frame_waiters();
            }
        });
    }

    static PW_AUDIO_STREAM_EVENTS: PwStreamEvents = PwStreamEvents {
        version: 2,
        destroy: None,
        state_changed: Some(on_pw_audio_state_changed),
        control_info: None,
        io_changed: None,
        param_changed: Some(on_pw_audio_param_changed),
        add_buffer: None,
        remove_buffer: None,
        process: Some(on_pw_audio_process),
        drained: None,
        command: None,
        trigger_done: None,
    };

    struct PwAudioSessionGuard {
        lib: &'static PipeWireLib,
        pw_loop: *mut c_void,
        pw_context: *mut c_void,
        pw_core: *mut c_void,
        stream: *mut c_void,
        hook: *mut SpaHook,
        ctx: Option<Arc<PwAudioStreamCtx>>,
    }

    impl Drop for PwAudioSessionGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.pw_loop.is_null() {
                    (self.lib.pw_thread_loop_lock)(self.pw_loop);
                    if !self.stream.is_null() {
                        let _ = (self.lib.pw_stream_disconnect)(self.stream);
                        (self.lib.pw_stream_destroy)(self.stream);
                        self.stream = ptr::null_mut();
                    }
                    if !self.hook.is_null() {
                        drop(Box::from_raw(self.hook));
                        self.hook = ptr::null_mut();
                    }
                    drop(self.ctx.take());
                    if !self.pw_core.is_null() {
                        let _ = (self.lib.pw_core_disconnect)(self.pw_core);
                        self.pw_core = ptr::null_mut();
                    }
                    (self.lib.pw_thread_loop_unlock)(self.pw_loop);
                    (self.lib.pw_thread_loop_stop)(self.pw_loop);
                    if !self.pw_context.is_null() {
                        (self.lib.pw_context_destroy)(self.pw_context);
                        self.pw_context = ptr::null_mut();
                    }
                    (self.lib.pw_thread_loop_destroy)(self.pw_loop);
                    self.pw_loop = ptr::null_mut();
                } else {
                    if !self.pw_context.is_null() {
                        (self.lib.pw_context_destroy)(self.pw_context);
                        self.pw_context = ptr::null_mut();
                    }
                    if !self.hook.is_null() {
                        drop(Box::from_raw(self.hook));
                        self.hook = ptr::null_mut();
                    }
                    drop(self.ctx.take());
                }
            }
        }
    }

    fn run_pipewire_session(
        lib: &'static PipeWireLib,
        framer: &mut Option<LinuxAudioFrameFramer>,
    ) -> PipeWireSessionOutcome {
        let Some(connect_fn) = lib.pw_context_connect else {
            return PipeWireSessionOutcome::FallbackToPulse;
        };

        let pw_loop = unsafe { (lib.pw_thread_loop_new)(c"kuku-pw-audio".as_ptr(), ptr::null()) };
        if pw_loop.is_null() {
            record_diag_warn_throttled(
                "pw_thread_loop_new returned null; falling back to PulseAudio",
            );
            return PipeWireSessionOutcome::FallbackToPulse;
        }
        let main_loop = unsafe { (lib.pw_thread_loop_get_loop)(pw_loop) };
        let pw_context = unsafe { (lib.pw_context_new)(main_loop, ptr::null_mut(), 0) };
        if pw_context.is_null() {
            unsafe { (lib.pw_thread_loop_destroy)(pw_loop) };
            return PipeWireSessionOutcome::FallbackToPulse;
        }
        if unsafe { (lib.pw_thread_loop_start)(pw_loop) } < 0 {
            unsafe {
                (lib.pw_context_destroy)(pw_context);
                (lib.pw_thread_loop_destroy)(pw_loop);
            }
            return PipeWireSessionOutcome::FallbackToPulse;
        }

        let mut session = PwAudioSessionGuard {
            lib,
            pw_loop,
            pw_context,
            pw_core: ptr::null_mut(),
            stream: ptr::null_mut(),
            hook: ptr::null_mut(),
            ctx: None,
        };

        unsafe { (lib.pw_thread_loop_lock)(pw_loop) };
        let pw_core = unsafe { connect_fn(pw_context, ptr::null_mut(), 0) };
        if pw_core.is_null() {
            unsafe { (lib.pw_thread_loop_unlock)(pw_loop) };
            return PipeWireSessionOutcome::FallbackToPulse;
        }
        session.pw_core = pw_core;

        let props = unsafe {
            (lib.pw_properties_new)(
                c"media.type".as_ptr(),
                c"Audio".as_ptr(),
                c"media.category".as_ptr(),
                c"Capture".as_ptr(),
                c"media.role".as_ptr(),
                c"Screen".as_ptr(),
                c"stream.capture.sink".as_ptr(),
                c"true".as_ptr(),
                c"node.name".as_ptr(),
                c"kuku-remote-audio-capture".as_ptr(),
                c"node.latency".as_ptr(),
                c"480/24000".as_ptr(),
                ptr::null::<c_char>(),
            )
        };
        if props.is_null() {
            record_diag_warn_throttled(
                "pw_properties_new returned null; falling back to PulseAudio",
            );
            unsafe { (lib.pw_thread_loop_unlock)(pw_loop) };
            return PipeWireSessionOutcome::FallbackToPulse;
        }
        let stream =
            unsafe { (lib.pw_stream_new)(pw_core, c"KuKu Remote Audio Capture".as_ptr(), props) };
        if stream.is_null() {
            unsafe { (lib.pw_thread_loop_unlock)(pw_loop) };
            return PipeWireSessionOutcome::FallbackToPulse;
        }

        let hook_ptr = Box::into_raw(Box::new(SpaHook::default()));
        let ctx = Arc::new(PwAudioStreamCtx {
            lib,
            stream,
            state: AtomicI32::new(PW_STREAM_STATE_UNCONNECTED),
            failed: AtomicBool::new(false),
            logged_connected: AtomicBool::new(false),
            ingress: Mutex::new(PwAudioIngress {
                framer: framer.take(),
                encoded_batch: Vec::with_capacity(8),
            }),
        });
        let ctx_ptr = Arc::as_ptr(&ctx).cast_mut().cast::<c_void>();
        session.stream = stream;
        session.hook = hook_ptr;
        session.ctx = Some(ctx);
        unsafe {
            (lib.pw_stream_add_listener)(stream, hook_ptr, &PW_AUDIO_STREAM_EVENTS, ctx_ptr);
        }

        let audio_pod = build_enum_audio_format_pod(LINUX_AUDIO_SAMPLE_RATE_HZ, 2);
        let mut params = [audio_pod.as_pod_ptr()];
        let flags = PW_STREAM_FLAG_AUTOCONNECT | PW_STREAM_FLAG_MAP_BUFFERS;
        let rc = unsafe {
            (lib.pw_stream_connect)(
                stream,
                PW_DIRECTION_INPUT,
                PW_ID_ANY,
                flags,
                params.as_mut_ptr(),
                params.len() as u32,
            )
        };
        unsafe { (lib.pw_thread_loop_unlock)(pw_loop) };

        if rc < 0 {
            record_diag_warn_throttled(&format!(
                "pw_stream_connect failed rc={rc}; falling back to PulseAudio"
            ));
            if let Some(ref c) = session.ctx {
                let mut ing = c.ingress.lock().unwrap_or_else(|e| e.into_inner());
                *framer = ing.framer.take();
            }
            return PipeWireSessionOutcome::FallbackToPulse;
        }

        #[cfg(test)]
        LINUX_AUDIO_LAST_BACKEND_TAG.store(1, Ordering::Release);

        let mut unlinked_since_ms: Option<u64> = None;
        let outcome = loop {
            if LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire)
                || LINUX_AUDIO_STOP_REQUESTED.load(Ordering::Acquire)
            {
                break PipeWireSessionOutcome::CleanIdleExit;
            }
            if should_yield_pipewire_for_vmic_exclusion(
                crate::mic_uplink::active_mirror_endpoint_name().as_deref(),
            ) {
                record_diag_info(
                    "yielding Linux PipeWire capture to PulseAudio while virtual mic uplink is active",
                );
                break PipeWireSessionOutcome::YieldToPulseForVmicExclusion;
            }
            let now_ms = monotonic_ms();
            if now_ms.saturating_sub(LINUX_AUDIO_LAST_POLL_MS.load(Ordering::Relaxed))
                > AUDIO_IDLE_TIMEOUT_MS
            {
                break PipeWireSessionOutcome::CleanIdleExit;
            }
            let is_linked = if let Some(ref c) = session.ctx {
                if c.failed.load(Ordering::Acquire) {
                    break PipeWireSessionOutcome::FallbackToPulse;
                }
                let st = c.state.load(Ordering::Acquire);
                let linked = st == PW_STREAM_STATE_PAUSED || st == PW_STREAM_STATE_STREAMING;
                if update_pw_unlinked_timeout(
                    &mut unlinked_since_ms,
                    linked,
                    now_ms,
                    PW_START_TIMEOUT_MS,
                ) {
                    record_diag_warn_throttled(
                        "PipeWire audio stream failed to link within timeout; falling back to PulseAudio",
                    );
                    break PipeWireSessionOutcome::FallbackToPulse;
                }
                linked
            } else {
                false
            };
            let poll_sleep = if is_linked {
                Duration::from_millis(100)
            } else {
                Duration::from_millis(20)
            };
            if sleep_audio_interruptible(poll_sleep) {
                break PipeWireSessionOutcome::CleanIdleExit;
            }
        };

        // Tear down stream under lock FIRST so `on_pw_audio_process` can no longer touch `ingress`,
        // then reclaim the stateful `LinuxAudioFrameFramer` to preserve monotonic `seq`.
        unsafe {
            (session.lib.pw_thread_loop_lock)(session.pw_loop);
            if !session.stream.is_null() {
                let _ = (session.lib.pw_stream_disconnect)(session.stream);
                (session.lib.pw_stream_destroy)(session.stream);
                session.stream = ptr::null_mut();
            }
            if !session.hook.is_null() {
                drop(Box::from_raw(session.hook));
                session.hook = ptr::null_mut();
            }
            (session.lib.pw_thread_loop_unlock)(session.pw_loop);
        }
        if let Some(c) = session.ctx.take() {
            let mut ing = c.ingress.lock().unwrap_or_else(|e| e.into_inner());
            *framer = ing.framer.take();
        }
        outcome
    }

    // ------------------------------------------------------------------------
    // Tier 2: PulseAudio (`dlopen("libpulse.so.0")`) Fallback
    // ------------------------------------------------------------------------

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct PaSampleSpec {
        pub(crate) format: c_int,
        pub(crate) rate: u32,
        pub(crate) channels: u8,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct PaBufferAttr {
        pub(crate) maxlength: u32,
        pub(crate) tlength: u32,
        pub(crate) prebuf: u32,
        pub(crate) minreq: u32,
        pub(crate) fragsize: u32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct PaChannelMap {
        pub(crate) channels: u8,
        pub(crate) map: [c_int; PA_MAX_CHANNELS],
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub(crate) struct PaCvolume {
        pub(crate) channels: u8,
        pub(crate) values: [u32; PA_MAX_CHANNELS],
    }

    #[repr(C)]
    pub(crate) struct PaServerInfoPrefix {
        pub(crate) user_name: *const c_char,
        pub(crate) host_name: *const c_char,
        pub(crate) server_version: *const c_char,
        pub(crate) server_name: *const c_char,
        pub(crate) sample_spec: PaSampleSpec,
        pub(crate) default_sink_name: *const c_char,
        pub(crate) default_source_name: *const c_char,
    }

    #[repr(C)]
    pub(crate) struct PaSinkInfoPrefix {
        pub(crate) name: *const c_char,
        pub(crate) index: u32,
        pub(crate) description: *const c_char,
        pub(crate) sample_spec: PaSampleSpec,
        pub(crate) channel_map: PaChannelMap,
        pub(crate) owner_module: u32,
        pub(crate) volume: PaCvolume,
        pub(crate) mute: c_int,
        pub(crate) monitor_source: u32,
        pub(crate) monitor_source_name: *const c_char,
        pub(crate) latency: u64,
        pub(crate) driver: *const c_char,
        pub(crate) flags: u32,
        pub(crate) proplist: *mut c_void,
        pub(crate) configured_latency: u64,
        pub(crate) base_volume: u32,
        pub(crate) state: c_int,
    }

    type ContextNotifyCb = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type ContextSubscribeCb = unsafe extern "C" fn(*mut c_void, c_uint, u32, *mut c_void);
    type ContextSuccessCb = unsafe extern "C" fn(*mut c_void, c_int, *mut c_void);
    type ServerInfoCb = unsafe extern "C" fn(*mut c_void, *const PaServerInfoPrefix, *mut c_void);
    type SinkInfoCb =
        unsafe extern "C" fn(*mut c_void, *const PaSinkInfoPrefix, c_int, *mut c_void);
    type StreamNotifyCb = unsafe extern "C" fn(*mut c_void, *mut c_void);
    type StreamRequestCb = unsafe extern "C" fn(*mut c_void, usize, *mut c_void);

    struct PulseAudioApi {
        _lib: *mut c_void,
        mainloop_new: unsafe extern "C" fn() -> *mut c_void,
        mainloop_free: unsafe extern "C" fn(*mut c_void),
        mainloop_get_api: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        mainloop_prepare: unsafe extern "C" fn(*mut c_void, c_int) -> c_int,
        mainloop_poll: unsafe extern "C" fn(*mut c_void) -> c_int,
        mainloop_dispatch: unsafe extern "C" fn(*mut c_void) -> c_int,

        context_new: unsafe extern "C" fn(*mut c_void, *const c_char) -> *mut c_void,
        context_unref: unsafe extern "C" fn(*mut c_void),
        context_connect:
            unsafe extern "C" fn(*mut c_void, *const c_char, c_uint, *const c_void) -> c_int,
        context_disconnect: unsafe extern "C" fn(*mut c_void),
        context_get_state: unsafe extern "C" fn(*const c_void) -> c_int,
        context_set_state_callback:
            unsafe extern "C" fn(*mut c_void, Option<ContextNotifyCb>, *mut c_void),
        context_set_subscribe_callback:
            unsafe extern "C" fn(*mut c_void, Option<ContextSubscribeCb>, *mut c_void),
        context_subscribe: unsafe extern "C" fn(
            *mut c_void,
            c_uint,
            Option<ContextSuccessCb>,
            *mut c_void,
        ) -> *mut c_void,
        context_get_server_info:
            unsafe extern "C" fn(*mut c_void, ServerInfoCb, *mut c_void) -> *mut c_void,
        context_get_sink_info_list:
            unsafe extern "C" fn(*mut c_void, SinkInfoCb, *mut c_void) -> *mut c_void,

        operation_unref: unsafe extern "C" fn(*mut c_void),

        stream_new: unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *const PaSampleSpec,
            *const c_void,
        ) -> *mut c_void,
        stream_unref: unsafe extern "C" fn(*mut c_void),
        stream_connect_record:
            unsafe extern "C" fn(*mut c_void, *const c_char, *const PaBufferAttr, c_uint) -> c_int,
        stream_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
        stream_get_state: unsafe extern "C" fn(*const c_void) -> c_int,
        stream_set_state_callback:
            unsafe extern "C" fn(*mut c_void, Option<StreamNotifyCb>, *mut c_void),
        stream_set_read_callback:
            unsafe extern "C" fn(*mut c_void, Option<StreamRequestCb>, *mut c_void),
        stream_peek: unsafe extern "C" fn(*mut c_void, *mut *const c_void, *mut usize) -> c_int,
        stream_drop: unsafe extern "C" fn(*mut c_void) -> c_int,
    }

    unsafe impl Send for PulseAudioApi {}
    unsafe impl Sync for PulseAudioApi {}

    impl PulseAudioApi {
        fn load() -> Option<Self> {
            unsafe {
                let lib = open_any(&[c"libpulse.so.0", c"libpulse.so"]);
                if lib.is_null() {
                    return None;
                }
                Some(Self {
                    _lib: lib,
                    mainloop_new: load_sym(lib, c"pa_mainloop_new")?,
                    mainloop_free: load_sym(lib, c"pa_mainloop_free")?,
                    mainloop_get_api: load_sym(lib, c"pa_mainloop_get_api")?,
                    mainloop_prepare: load_sym(lib, c"pa_mainloop_prepare")?,
                    mainloop_poll: load_sym(lib, c"pa_mainloop_poll")?,
                    mainloop_dispatch: load_sym(lib, c"pa_mainloop_dispatch")?,
                    context_new: load_sym(lib, c"pa_context_new")?,
                    context_unref: load_sym(lib, c"pa_context_unref")?,
                    context_connect: load_sym(lib, c"pa_context_connect")?,
                    context_disconnect: load_sym(lib, c"pa_context_disconnect")?,
                    context_get_state: load_sym(lib, c"pa_context_get_state")?,
                    context_set_state_callback: load_sym(lib, c"pa_context_set_state_callback")?,
                    context_set_subscribe_callback: load_sym(
                        lib,
                        c"pa_context_set_subscribe_callback",
                    )?,
                    context_subscribe: load_sym(lib, c"pa_context_subscribe")?,
                    context_get_server_info: load_sym(lib, c"pa_context_get_server_info")?,
                    context_get_sink_info_list: load_sym(lib, c"pa_context_get_sink_info_list")?,
                    operation_unref: load_sym(lib, c"pa_operation_unref")?,
                    stream_new: load_sym(lib, c"pa_stream_new")?,
                    stream_unref: load_sym(lib, c"pa_stream_unref")?,
                    stream_connect_record: load_sym(lib, c"pa_stream_connect_record")?,
                    stream_disconnect: load_sym(lib, c"pa_stream_disconnect")?,
                    stream_get_state: load_sym(lib, c"pa_stream_get_state")?,
                    stream_set_state_callback: load_sym(lib, c"pa_stream_set_state_callback")?,
                    stream_set_read_callback: load_sym(lib, c"pa_stream_set_read_callback")?,
                    stream_peek: load_sym(lib, c"pa_stream_peek")?,
                    stream_drop: load_sym(lib, c"pa_stream_drop")?,
                })
            }
        }
    }

    static PA_API: OnceLock<Option<PulseAudioApi>> = OnceLock::new();

    unsafe fn c_str_to_string(ptr: *const c_char) -> String {
        if ptr.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .into_owned()
        }
    }

    struct SessionCallbackState {
        ctx_ready: bool,
        ctx_failed: bool,
        refresh_requested: bool,
        refresh_after_ms: u64,
        topology_events: u64,
        refresh_in_flight: bool,
        server_info_done: bool,
        sinks_done: bool,
        default_sink: Option<String>,
        sinks: Vec<LinuxSinkCandidate>,
        current_stream: *mut c_void,
        stream_failed: bool,
        stream_ready: bool,
        stream_readable: bool,
    }

    impl SessionCallbackState {
        fn new() -> Self {
            Self {
                ctx_ready: false,
                ctx_failed: false,
                refresh_requested: false,
                refresh_after_ms: 0,
                topology_events: 0,
                refresh_in_flight: false,
                server_info_done: false,
                sinks_done: false,
                default_sink: None,
                sinks: Vec::new(),
                current_stream: ptr::null_mut(),
                stream_failed: false,
                stream_ready: false,
                stream_readable: false,
            }
        }
    }

    unsafe extern "C" fn on_context_state(ctx: *mut c_void, userdata: *mut c_void) {
        let _ = std::panic::catch_unwind(|| {
            if userdata.is_null() {
                return;
            }
            let Some(api) = PA_API.get().and_then(Option::as_ref) else {
                return;
            };
            let state = unsafe { (api.context_get_state)(ctx) };
            let st = unsafe { &mut *(userdata as *mut SessionCallbackState) };
            match state {
                PA_CONTEXT_READY => st.ctx_ready = true,
                PA_CONTEXT_FAILED | PA_CONTEXT_TERMINATED => st.ctx_failed = true,
                _ => {}
            }
        });
    }

    unsafe extern "C" fn on_context_subscribe(
        _ctx: *mut c_void,
        event_type: c_uint,
        _idx: u32,
        userdata: *mut c_void,
    ) {
        let _ = std::panic::catch_unwind(|| {
            if userdata.is_null() {
                return;
            }
            let facility = event_type & PA_SUBSCRIPTION_EVENT_FACILITY_MASK;
            if facility == PA_SUBSCRIPTION_EVENT_SERVER || facility == PA_SUBSCRIPTION_EVENT_SINK {
                let st = unsafe { &mut *(userdata as *mut SessionCallbackState) };
                st.topology_events = st.topology_events.wrapping_add(1);
                st.refresh_requested = true;
                st.refresh_after_ms = monotonic_ms().saturating_add(HOTPLUG_DEBOUNCE_MS);
            }
        });
    }

    unsafe extern "C" fn on_server_info(
        _ctx: *mut c_void,
        info: *const PaServerInfoPrefix,
        userdata: *mut c_void,
    ) {
        let _ = std::panic::catch_unwind(|| {
            if userdata.is_null() {
                return;
            }
            let st = unsafe { &mut *(userdata as *mut SessionCallbackState) };
            if !info.is_null() {
                let def = unsafe { c_str_to_string((*info).default_sink_name) };
                let trimmed = def.trim();
                st.default_sink = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_owned())
                };
            } else {
                st.default_sink = None;
            }
            st.server_info_done = true;
        });
    }

    unsafe extern "C" fn on_sink_info(
        _ctx: *mut c_void,
        info: *const PaSinkInfoPrefix,
        eol: c_int,
        userdata: *mut c_void,
    ) {
        let _ = std::panic::catch_unwind(|| {
            if userdata.is_null() {
                return;
            }
            let st = unsafe { &mut *(userdata as *mut SessionCallbackState) };
            if eol != 0 {
                st.sinks_done = true;
                return;
            }
            if info.is_null() {
                return;
            }
            let raw = unsafe { &*info };
            let name = unsafe { c_str_to_string(raw.name) };
            let description = unsafe { c_str_to_string(raw.description) };
            let monitor_source_name = unsafe { c_str_to_string(raw.monitor_source_name) };
            st.sinks.push(LinuxSinkCandidate {
                name,
                description,
                monitor_source_name,
                state: LinuxSinkState::from_pa_state(raw.state),
            });
        });
    }

    unsafe extern "C" fn on_stream_state(stream: *mut c_void, userdata: *mut c_void) {
        let _ = std::panic::catch_unwind(|| {
            if userdata.is_null() {
                return;
            }
            let Some(api) = PA_API.get().and_then(Option::as_ref) else {
                return;
            };
            let is_current = {
                let st = unsafe { &*(userdata as *const SessionCallbackState) };
                !st.current_stream.is_null() && stream == st.current_stream
            };
            if !is_current {
                return;
            }
            let state = unsafe { (api.stream_get_state)(stream) };
            let st = unsafe { &mut *(userdata as *mut SessionCallbackState) };
            if st.current_stream.is_null() || stream != st.current_stream {
                return;
            }
            match state {
                PA_STREAM_READY => st.stream_ready = true,
                PA_STREAM_FAILED | PA_STREAM_TERMINATED => {
                    st.stream_ready = false;
                    st.stream_failed = true;
                }
                _ => {}
            }
        });
    }

    unsafe extern "C" fn on_stream_read(
        stream: *mut c_void,
        nbytes: usize,
        userdata: *mut c_void,
    ) {
        let _ = std::panic::catch_unwind(|| {
            if userdata.is_null() || nbytes == 0 {
                return;
            }
            let st = unsafe { &mut *(userdata as *mut SessionCallbackState) };
            if st.current_stream.is_null() || stream != st.current_stream {
                return;
            }
            st.stream_readable = true;
        });
    }

    struct PulseSessionGuard<'a> {
        api: &'a PulseAudioApi,
        stream: *mut c_void,
        ctx: *mut c_void,
        ml: *mut c_void,
        cb_state: *mut SessionCallbackState,
    }

    impl PulseSessionGuard<'_> {
        fn close_stream(&mut self) {
            if !self.cb_state.is_null() {
                let st = unsafe { &mut *self.cb_state };
                st.current_stream = ptr::null_mut();
                st.stream_ready = false;
                st.stream_failed = false;
                st.stream_readable = false;
            }
            if !self.stream.is_null() {
                let stream = self.stream;
                self.stream = ptr::null_mut();
                unsafe {
                    (self.api.stream_set_state_callback)(stream, None, ptr::null_mut());
                    (self.api.stream_set_read_callback)(stream, None, ptr::null_mut());
                    let _ = (self.api.stream_disconnect)(stream);
                    (self.api.stream_unref)(stream);
                }
            }
        }
    }

    impl Drop for PulseSessionGuard<'_> {
        fn drop(&mut self) {
            self.close_stream();
            if !self.ctx.is_null() {
                let ctx = self.ctx;
                self.ctx = ptr::null_mut();
                unsafe {
                    (self.api.context_set_state_callback)(ctx, None, ptr::null_mut());
                    (self.api.context_set_subscribe_callback)(ctx, None, ptr::null_mut());
                    (self.api.context_disconnect)(ctx);
                    (self.api.context_unref)(ctx);
                }
            }
            if !self.ml.is_null() {
                let ml = self.ml;
                self.ml = ptr::null_mut();
                unsafe {
                    (self.api.mainloop_free)(ml);
                }
            }
            if !self.cb_state.is_null() {
                let cb_state = self.cb_state;
                self.cb_state = ptr::null_mut();
                unsafe {
                    drop(Box::from_raw(cb_state));
                }
            }
        }
    }

    fn start_topology_refresh(session: &mut PulseSessionGuard<'_>) {
        let ud = session.cb_state.cast::<c_void>();
        {
            let st = unsafe { &mut *session.cb_state };
            st.refresh_requested = false;
            st.refresh_in_flight = true;
            st.server_info_done = false;
            st.sinks_done = false;
            st.default_sink = None;
            st.sinks.clear();
        }
        let op_srv =
            unsafe { (session.api.context_get_server_info)(session.ctx, on_server_info, ud) };
        if !op_srv.is_null() {
            unsafe { (session.api.operation_unref)(op_srv) };
        } else {
            unsafe { &mut *session.cb_state }.server_info_done = true;
        }
        let op_sinks =
            unsafe { (session.api.context_get_sink_info_list)(session.ctx, on_sink_info, ud) };
        if !op_sinks.is_null() {
            unsafe { (session.api.operation_unref)(op_sinks) };
        } else {
            unsafe { &mut *session.cb_state }.sinks_done = true;
        }
    }

    fn open_monitor_stream(
        session: &mut PulseSessionGuard<'_>,
        monitor_source: &str,
    ) -> Result<(), String> {
        let spec = PaSampleSpec {
            format: PA_SAMPLE_S16LE,
            rate: LINUX_AUDIO_SAMPLE_RATE_HZ,
            channels: 2,
        };
        let dev_c = CString::new(monitor_source)
            .map_err(|_| "invalid monitor source name containing NUL".to_owned())?;
        let attr = PaBufferAttr {
            maxlength: u32::MAX,
            tlength: u32::MAX,
            prebuf: u32::MAX,
            minreq: u32::MAX,
            fragsize: LINUX_AUDIO_FRAME_BYTES as u32,
        };
        let ud = session.cb_state.cast::<c_void>();
        let stream = unsafe {
            (session.api.stream_new)(
                session.ctx,
                c"KuKu Remote Audio Capture".as_ptr(),
                &spec,
                ptr::null(),
            )
        };
        if stream.is_null() {
            return Err("pa_stream_new returned null".to_owned());
        }
        {
            let st = unsafe { &mut *session.cb_state };
            st.current_stream = stream;
            st.stream_failed = false;
            st.stream_ready = false;
            st.stream_readable = false;
        }
        unsafe {
            (session.api.stream_set_state_callback)(stream, Some(on_stream_state), ud);
            (session.api.stream_set_read_callback)(stream, Some(on_stream_read), ud);
        }
        let flags = PA_STREAM_ADJUST_LATENCY | PA_STREAM_DONT_INHIBIT_AUTO_SUSPEND;
        let rc =
            unsafe { (session.api.stream_connect_record)(stream, dev_c.as_ptr(), &attr, flags) };
        if rc < 0 {
            {
                let st = unsafe { &mut *session.cb_state };
                st.current_stream = ptr::null_mut();
                st.stream_failed = false;
                st.stream_ready = false;
                st.stream_readable = false;
            }
            unsafe {
                (session.api.stream_set_state_callback)(stream, None, ptr::null_mut());
                (session.api.stream_set_read_callback)(stream, None, ptr::null_mut());
                let _ = (session.api.stream_disconnect)(stream);
                (session.api.stream_unref)(stream);
            }
            return Err(format!(
                "pa_stream_connect_record({monitor_source}) failed rc={rc}"
            ));
        }
        session.stream = stream;
        Ok(())
    }

    fn drain_stream(
        session: &mut PulseSessionGuard<'_>,
        framer: &mut LinuxAudioFrameFramer,
        encoded_batch: &mut Vec<(u32, Arc<Vec<u8>>)>,
    ) {
        let ready = {
            let st = unsafe { &mut *session.cb_state };
            st.stream_readable = false;
            st.stream_ready
        };
        if session.stream.is_null() || !ready {
            return;
        }
        encoded_batch.clear();
        for _ in 0..MAX_DRAIN_ITERS_PER_TICK {
            let mut data_ptr: *const c_void = ptr::null();
            let mut nbytes: usize = 0;
            let rc =
                unsafe { (session.api.stream_peek)(session.stream, &mut data_ptr, &mut nbytes) };
            if rc < 0 || nbytes == 0 {
                break;
            }
            if data_ptr.is_null() {
                let _ = unsafe { (session.api.stream_drop)(session.stream) };
                continue;
            }
            let slice = unsafe { std::slice::from_raw_parts(data_ptr.cast::<u8>(), nbytes) };
            framer.push_pcm_s16le_bytes(slice, encoded_batch);
            let _ = unsafe { (session.api.stream_drop)(session.stream) };
        }
        if !encoded_batch.is_empty() {
            let now_ms = monotonic_ms();
            if let Ok(mut ring) = audio_ring().lock() {
                for (seq, pkt) in encoded_batch.drain(..) {
                    ring.push(seq, pkt, now_ms);
                }
            }
            crate::desktop_host::platform::notify_audio_frame_waiters();
        }
    }

    fn run_pulse_session(
        api: &PulseAudioApi,
        framer: &mut LinuxAudioFrameFramer,
        encoded_batch: &mut Vec<(u32, Arc<Vec<u8>>)>,
        logged_first_bind: &mut bool,
    ) -> bool {
        let ml = unsafe { (api.mainloop_new)() };
        if ml.is_null() {
            record_diag_warn_throttled("pa_mainloop_new returned null");
            return false;
        }
        let ml_api = unsafe { (api.mainloop_get_api)(ml) };
        let ctx = unsafe { (api.context_new)(ml_api, c"KuKu Remote".as_ptr()) };
        if ctx.is_null() {
            unsafe { (api.mainloop_free)(ml) };
            record_diag_warn_throttled("pa_context_new returned null");
            return false;
        }
        let cb_state = Box::into_raw(Box::new(SessionCallbackState::new()));
        let mut session = PulseSessionGuard {
            api,
            stream: ptr::null_mut(),
            ctx,
            ml,
            cb_state,
        };
        let ud = session.cb_state.cast::<c_void>();
        unsafe {
            (api.context_set_state_callback)(ctx, Some(on_context_state), ud);
            (api.context_set_subscribe_callback)(ctx, Some(on_context_subscribe), ud);
            if (api.context_connect)(ctx, ptr::null(), PA_CONTEXT_NOAUTOSPAWN, ptr::null()) < 0 {
                record_diag_warn_throttled("pa_context_connect failed (no sound server?)");
                return false;
            }
        }

        let mut subscribed = false;
        let mut active_monitor: Option<String> = None;
        let mut active_sink: Option<String> = None;
        let mut next_retry_ms: u64 = 0;
        let mut stream_fail_streak: u8 = 0;
        let mut last_topology_events: u64 = 0;

        #[cfg(test)]
        LINUX_AUDIO_LAST_BACKEND_TAG.store(2, Ordering::Release);

        loop {
            if LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire)
                || LINUX_AUDIO_STOP_REQUESTED.load(Ordering::Acquire)
            {
                return true;
            }
            let now_ms = monotonic_ms();
            if now_ms.saturating_sub(LINUX_AUDIO_LAST_POLL_MS.load(Ordering::Relaxed))
                > AUDIO_IDLE_TIMEOUT_MS
            {
                return true;
            }

            if unsafe { (api.mainloop_prepare)(session.ml, MAINLOOP_POLL_TIMEOUT_US) } < 0 {
                return false;
            }
            if unsafe { (api.mainloop_poll)(session.ml) } < 0 {
                return false;
            }
            if unsafe { (api.mainloop_dispatch)(session.ml) } < 0 {
                return false;
            }

            let (ctx_failed, ctx_ready) = {
                let st = unsafe { &*session.cb_state };
                (st.ctx_failed, st.ctx_ready)
            };
            if ctx_failed {
                record_diag_warn_throttled("PulseAudio/PipeWire context disconnected; will retry");
                return false;
            }

            if ctx_ready && !subscribed {
                subscribed = true;
                let mask = PA_SUBSCRIPTION_MASK_SERVER | PA_SUBSCRIPTION_MASK_SINK;
                let op =
                    unsafe { (api.context_subscribe)(session.ctx, mask, None, ptr::null_mut()) };
                if !op.is_null() {
                    unsafe { (api.operation_unref)(op) };
                }
                start_topology_refresh(&mut session);
            }

            let now_after = monotonic_ms();
            let should_refresh = {
                let st = unsafe { &*session.cb_state };
                subscribed
                    && !st.refresh_in_flight
                    && ((st.refresh_requested && now_after >= st.refresh_after_ms)
                        || (active_monitor.is_none()
                            && next_retry_ms > 0
                            && now_after >= next_retry_ms))
            };
            if should_refresh {
                next_retry_ms = 0;
                start_topology_refresh(&mut session);
            }

            let refresh_result = {
                let st = unsafe { &mut *session.cb_state };
                if st.refresh_in_flight && st.server_info_done && st.sinks_done {
                    st.refresh_in_flight = false;
                    let selection = select_linux_capture_monitor_source(
                        st.default_sink.as_deref(),
                        &st.sinks,
                    );
                    Some((selection, st.stream_failed))
                } else {
                    None
                }
            };
            if let Some((selection, stream_failed_now)) = refresh_result {
                match selection {
                    Some(sel) => {
                        let same_source = active_monitor.as_deref()
                            == Some(sel.monitor_source.as_str())
                            && !session.stream.is_null()
                            && !stream_failed_now;
                        if !same_source {
                            let prev_sink = active_sink.clone();
                            session.close_stream();
                            framer.reset_buffers_for_rebind();
                            match open_monitor_stream(&mut session, &sel.monitor_source) {
                                Ok(()) => {
                                    if let Some(prev) = prev_sink {
                                        record_diag_info(&format!(
                                            "default output route changed; rebound Linux audio capture ({prev} -> {}, monitor={}, fallback={})",
                                            sel.sink_name, sel.monitor_source, sel.used_fallback
                                        ));
                                    } else if !*logged_first_bind {
                                        *logged_first_bind = true;
                                        record_diag_info(&format!(
                                            "Linux PulseAudio loopback capture started (sink={}, monitor={}, fallback={})",
                                            sel.sink_name, sel.monitor_source, sel.used_fallback
                                        ));
                                    }
                                    active_monitor = Some(sel.monitor_source);
                                    active_sink = Some(sel.sink_name);
                                }
                                Err(err) => {
                                    record_diag_warn_throttled(&err);
                                    active_monitor = None;
                                    active_sink = None;
                                    next_retry_ms = now_after.saturating_add(RETRY_NO_SINK_MS);
                                }
                            }
                        }
                    }
                    None => {
                        if !session.stream.is_null() {
                            session.close_stream();
                            framer.reset_buffers_for_rebind();
                        }
                        active_monitor = None;
                        active_sink = None;
                        record_diag_warn_throttled(
                            "no non-excluded Linux audio sink monitor available; waiting for device",
                        );
                        next_retry_ms = now_after.saturating_add(RETRY_NO_SINK_MS);
                    }
                }
            }

            let (topology_events, stream_ready, stream_failed, stream_readable) = {
                let st = unsafe { &*session.cb_state };
                (
                    st.topology_events,
                    st.stream_ready,
                    st.stream_failed,
                    st.stream_readable,
                )
            };
            if topology_events != last_topology_events {
                last_topology_events = topology_events;
                stream_fail_streak = 0;
            }
            if stream_ready {
                stream_fail_streak = 0;
            }

            if stream_failed {
                session.close_stream();
                framer.reset_buffers_for_rebind();
                active_monitor = None;
                active_sink = None;
                stream_fail_streak = stream_fail_streak.saturating_add(1);
                let retry_delay_ms = match stream_fail_streak {
                    1 => 200,
                    2 => 500,
                    _ => 1_000,
                };
                let st = unsafe { &mut *session.cb_state };
                st.refresh_requested = true;
                st.refresh_after_ms = now_after.saturating_add(retry_delay_ms);
            }

            if stream_readable {
                drain_stream(&mut session, framer, encoded_batch);
            }
        }
    }

    // ------------------------------------------------------------------------
    // Shared Worker Supervisor (Tier-1 PipeWire -> Tier-2 PulseAudio Fallback)
    // ------------------------------------------------------------------------

    fn linux_audio_worker_loop() {
        let _guard = WorkerActiveGuard;
        if crate::linux_service::is_linux_prelogin_service_mode() {
            return;
        }
        let mut framer_slot = Some(LinuxAudioFrameFramer::new());
        let mut encoded_batch: Vec<(u32, Arc<Vec<u8>>)> = Vec::with_capacity(8);
        let mut open_fail_streak: u8 = 0;
        let mut logged_first_pulse_bind = false;
        let mut pw_fallback_until_ms: u64 = 0;

        loop {
            if should_block_linux_audio_capture(
                crate::linux_service::is_linux_prelogin_service_mode(),
                LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire),
            ) {
                break;
            }
            let now_ms = monotonic_ms();
            let idle = LINUX_AUDIO_STOP_REQUESTED.load(Ordering::Acquire)
                || now_ms.saturating_sub(LINUX_AUDIO_LAST_POLL_MS.load(Ordering::Relaxed))
                    > AUDIO_IDLE_TIMEOUT_MS;
            if idle {
                if let Some(f) = framer_slot.as_mut() {
                    f.reset_buffers_for_rebind();
                }
                open_fail_streak = 0;
                LINUX_AUDIO_IDLE_PARKED.store(true, Ordering::SeqCst);
                let recheck_now = monotonic_ms();
                let still_idle = LINUX_AUDIO_STOP_REQUESTED.load(Ordering::SeqCst)
                    || recheck_now.saturating_sub(LINUX_AUDIO_LAST_POLL_MS.load(Ordering::SeqCst))
                        > AUDIO_IDLE_TIMEOUT_MS;
                if !still_idle {
                    LINUX_AUDIO_IDLE_PARKED.store(false, Ordering::Release);
                    continue;
                }
                let exit = sleep_audio_interruptible(Duration::from_millis(250));
                LINUX_AUDIO_IDLE_PARKED.store(false, Ordering::Release);
                if exit {
                    break;
                }
                continue;
            }

            let mode = LINUX_AUDIO_BACKEND_MODE.load(Ordering::Acquire);
            let yield_for_vmic = should_yield_pipewire_for_vmic_exclusion(
                crate::mic_uplink::active_mirror_endpoint_name().as_deref(),
            );
            let try_pipewire = mode != BACKEND_MODE_FORCE_PULSE
                && !yield_for_vmic
                && (mode != BACKEND_MODE_AUTO || now_ms >= pw_fallback_until_ms);

            if try_pipewire && let Some(pw) = PipeWireLib::load() {
                match run_pipewire_session(pw, &mut framer_slot) {
                    PipeWireSessionOutcome::CleanIdleExit => {
                        if let Some(f) = framer_slot.as_mut() {
                            f.reset_buffers_for_rebind();
                        }
                        pw_fallback_until_ms = decide_pw_fallback_until_ms(
                            pw_fallback_until_ms,
                            monotonic_ms(),
                            PW_FALLBACK_COOLDOWN_MS,
                            PipeWireFallbackAction::CleanIdleExit,
                        );
                        open_fail_streak = 0;
                        continue;
                    }
                    PipeWireSessionOutcome::YieldToPulseForVmicExclusion => {
                        if let Some(f) = framer_slot.as_mut() {
                            f.reset_buffers_for_rebind();
                        }
                        pw_fallback_until_ms = decide_pw_fallback_until_ms(
                            pw_fallback_until_ms,
                            monotonic_ms(),
                            PW_FALLBACK_COOLDOWN_MS,
                            PipeWireFallbackAction::YieldToPulseNoCooldown,
                        );
                    }
                    PipeWireSessionOutcome::FallbackToPulse => {
                        if let Some(f) = framer_slot.as_mut() {
                            f.reset_buffers_for_rebind();
                        }
                        pw_fallback_until_ms = decide_pw_fallback_until_ms(
                            pw_fallback_until_ms,
                            monotonic_ms(),
                            PW_FALLBACK_COOLDOWN_MS,
                            PipeWireFallbackAction::FallbackToPulseWithCooldown,
                        );
                        #[cfg(test)]
                        if mode == BACKEND_MODE_FORCE_PIPEWIRE {
                            if sleep_audio_interruptible(Duration::from_millis(200)) {
                                break;
                            }
                            continue;
                        }
                    }
                }
            }

            let Some(pa) = PA_API.get_or_init(PulseAudioApi::load).as_ref() else {
                record_diag_warn_throttled(
                    "neither PipeWire nor PulseAudio available; Linux system audio capture degraded silently",
                );
                if sleep_audio_interruptible(Duration::from_millis(2_000)) {
                    break;
                }
                continue;
            };

            let framer = framer_slot.get_or_insert_with(LinuxAudioFrameFramer::new);
            let clean_exit =
                run_pulse_session(pa, framer, &mut encoded_batch, &mut logged_first_pulse_bind);
            framer.reset_buffers_for_rebind();
            if clean_exit {
                open_fail_streak = 0;
                continue;
            }

            open_fail_streak = open_fail_streak.saturating_add(1);
            let backoff_ms = match open_fail_streak {
                1 => 40,
                2 => 120,
                3 => 450,
                _ => 2_000,
            };
            if sleep_audio_interruptible(Duration::from_millis(backoff_ms)) {
                break;
            }
        }
    }

    fn ensure_worker_started(needs_wake: bool) {
        if should_block_linux_audio_capture(
            crate::linux_service::is_linux_prelogin_service_mode(),
            LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire),
        ) {
            return;
        }
        if LINUX_AUDIO_WORKER_STARTED
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            if needs_wake {
                notify_audio_wake();
            }
            return;
        }
        LINUX_AUDIO_ACTIVE_WORKERS.fetch_add(1, Ordering::AcqRel);
        if std::thread::Builder::new()
            .name("kuku-linux-audio".into())
            .spawn(linux_audio_worker_loop)
            .is_err()
        {
            LINUX_AUDIO_ACTIVE_WORKERS.fetch_sub(1, Ordering::AcqRel);
            LINUX_AUDIO_WORKER_STARTED.store(false, Ordering::Release);
        }
    }

    pub fn take_captured_audio(after_seq: u32) -> Option<(u32, Arc<Vec<u8>>)> {
        if should_block_linux_audio_capture(
            crate::linux_service::is_linux_prelogin_service_mode(),
            LINUX_AUDIO_SHUTTING_DOWN.load(Ordering::Acquire),
        ) {
            return None;
        }
        let now_ms = monotonic_ms();
        let was_stopped = LINUX_AUDIO_STOP_REQUESTED.swap(false, Ordering::SeqCst);
        let prev_poll_ms = LINUX_AUDIO_LAST_POLL_MS.fetch_max(now_ms, Ordering::SeqCst);
        let needs_wake = should_notify_audio_wake_on_poll(
            was_stopped,
            LINUX_AUDIO_IDLE_PARKED.load(Ordering::SeqCst),
            now_ms.saturating_sub(prev_poll_ms),
            AUDIO_IDLE_TIMEOUT_MS,
        );
        ensure_worker_started(needs_wake);
        let mut ring = audio_ring().lock().ok()?;
        ring.take(after_seq, now_ms)
    }

    pub fn on_capture_stopped() {
        LINUX_AUDIO_STOP_REQUESTED.store(true, Ordering::SeqCst);
        if let Ok(mut ring) = audio_ring().lock() {
            ring.clear();
        }
        notify_audio_wake();
    }

    pub fn shutdown_for_process_exit() {
        LINUX_AUDIO_SHUTTING_DOWN.store(true, Ordering::Release);
        LINUX_AUDIO_STOP_REQUESTED.store(true, Ordering::Release);
        if let Ok(mut ring) = audio_ring().lock() {
            ring.clear();
        }
        notify_audio_wake();
        let deadline = Instant::now() + Duration::from_millis(400);
        while LINUX_AUDIO_ACTIVE_WORKERS.load(Ordering::Acquire) > 0 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(all(test, target_pointer_width = "64"))]
    pub(super) fn verify_pulse_abi_layout() {
        assert_eq!(std::mem::size_of::<PaSampleSpec>(), 12);
        assert_eq!(std::mem::size_of::<PaBufferAttr>(), 20);
        assert_eq!(std::mem::size_of::<PaChannelMap>(), 132);
        assert_eq!(std::mem::size_of::<PaCvolume>(), 132);
        assert_eq!(std::mem::offset_of!(PaServerInfoPrefix, user_name), 0);
        assert_eq!(std::mem::offset_of!(PaServerInfoPrefix, host_name), 8);
        assert_eq!(std::mem::offset_of!(PaServerInfoPrefix, server_version), 16);
        assert_eq!(std::mem::offset_of!(PaServerInfoPrefix, server_name), 24);
        assert_eq!(std::mem::offset_of!(PaServerInfoPrefix, sample_spec), 32);
        assert_eq!(
            std::mem::offset_of!(PaServerInfoPrefix, default_sink_name),
            48
        );
        assert_eq!(
            std::mem::offset_of!(PaServerInfoPrefix, default_source_name),
            56
        );
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, name), 0);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, index), 8);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, description), 16);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, sample_spec), 24);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, channel_map), 36);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, owner_module), 168);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, volume), 172);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, mute), 304);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, monitor_source), 308);
        assert_eq!(
            std::mem::offset_of!(PaSinkInfoPrefix, monitor_source_name),
            312
        );
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, latency), 320);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, driver), 328);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, flags), 336);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, proplist), 344);
        assert_eq!(
            std::mem::offset_of!(PaSinkInfoPrefix, configured_latency),
            352
        );
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, base_volume), 360);
        assert_eq!(std::mem::offset_of!(PaSinkInfoPrefix, state), 364);
    }

    #[cfg(test)]
    pub(super) fn set_backend_mode_for_test(mode: u8) {
        LINUX_AUDIO_BACKEND_MODE.store(mode, Ordering::Release);
    }

    #[cfg(test)]
    pub(super) const TEST_MODE_PIPEWIRE: u8 = BACKEND_MODE_FORCE_PIPEWIRE;
    #[cfg(test)]
    pub(super) const TEST_MODE_PULSE: u8 = BACKEND_MODE_FORCE_PULSE;

    #[cfg(test)]
    pub(super) fn last_backend_tag() -> u8 {
        LINUX_AUDIO_LAST_BACKEND_TAG.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn active_workers() -> usize {
        LINUX_AUDIO_ACTIVE_WORKERS.load(Ordering::Acquire)
    }

    #[cfg(test)]
    pub(super) fn reset_shutting_down_for_test() {
        LINUX_AUDIO_SHUTTING_DOWN.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
pub use runtime::{on_capture_stopped, shutdown_for_process_exit, take_captured_audio};

// ============================================================================
// Unit Tests (`linux` + cross-platform pure helpers)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn sink(name: &str, desc: &str, monitor: &str, state: LinuxSinkState) -> LinuxSinkCandidate {
        LinuxSinkCandidate {
            name: name.to_owned(),
            description: desc.to_owned(),
            monitor_source_name: monitor.to_owned(),
            state,
        }
    }

    #[test]
    fn prelogin_service_and_shutdown_block_capture() {
        assert!(should_block_linux_audio_capture(true, false));
        assert!(should_block_linux_audio_capture(false, true));
        assert!(should_block_linux_audio_capture(true, true));
        assert!(!should_block_linux_audio_capture(false, false));
    }

    #[test]
    fn pipewire_yields_for_vmic_exclusion_without_cooldown() {
        assert!(!should_yield_pipewire_for_vmic_exclusion(None));
        assert!(should_yield_pipewire_for_vmic_exclusion(Some(
            "KuKu Remote Virtual Mic"
        )));
        assert!(should_yield_pipewire_for_vmic_exclusion(Some(
            "kuku_remote_vmic_sink"
        )));

        assert_eq!(
            decide_pw_fallback_until_ms(
                0,
                10_000,
                60_000,
                PipeWireFallbackAction::YieldToPulseNoCooldown
            ),
            0
        );
        assert_eq!(
            decide_pw_fallback_until_ms(
                12_345,
                15_000,
                60_000,
                PipeWireFallbackAction::YieldToPulseNoCooldown
            ),
            12_345
        );
        assert_eq!(
            decide_pw_fallback_until_ms(
                0,
                10_000,
                60_000,
                PipeWireFallbackAction::CleanIdleExit
            ),
            0
        );
        assert_eq!(
            decide_pw_fallback_until_ms(
                0,
                10_000,
                60_000,
                PipeWireFallbackAction::FallbackToPulseWithCooldown
            ),
            70_000
        );
    }

    #[test]
    fn pipewire_unlinked_timeout_survives_brief_hotplug_blip() {
        let mut unlinked_since = None;

        // Initial startup stays within timeout and resets once linked.
        assert!(!update_pw_unlinked_timeout(
            &mut unlinked_since,
            false,
            1_000,
            2_000
        ));
        assert_eq!(unlinked_since, Some(1_000));
        assert!(!update_pw_unlinked_timeout(
            &mut unlinked_since,
            true,
            1_500,
            2_000
        ));
        assert_eq!(unlinked_since, None);

        // Brief hotplug unlink well after 2s uptime does NOT falsely time out.
        assert!(!update_pw_unlinked_timeout(
            &mut unlinked_since,
            false,
            10_000,
            2_000
        ));
        assert!(!update_pw_unlinked_timeout(
            &mut unlinked_since,
            false,
            11_900,
            2_000
        ));
        assert!(!update_pw_unlinked_timeout(
            &mut unlinked_since,
            true,
            11_950,
            2_000
        ));
        assert_eq!(unlinked_since, None);

        // Sustained unlink beyond timeout triggers fallback.
        assert!(!update_pw_unlinked_timeout(
            &mut unlinked_since,
            false,
            20_000,
            2_000
        ));
        assert!(!update_pw_unlinked_timeout(
            &mut unlinked_since,
            false,
            22_000,
            2_000
        ));
        assert!(update_pw_unlinked_timeout(
            &mut unlinked_since,
            false,
            22_001,
            2_000
        ));
    }

    #[test]
    fn select_monitor_prefers_default_sink_excludes_vmics_and_falls_back_by_state() {
        let sinks = vec![
            sink(
                "alsa_output.hdmi",
                "HDMI",
                "alsa_output.hdmi.monitor",
                LinuxSinkState::Suspended,
            ),
            sink(
                "alsa_output.iec958",
                "Built-in IEC958",
                "alsa_output.iec958.monitor",
                LinuxSinkState::Idle,
            ),
            sink(
                "alsa_output.usb",
                "USB Headset",
                "alsa_output.usb.monitor",
                LinuxSinkState::Running,
            ),
        ];

        let sel = select_linux_capture_monitor_source(Some("alsa_output.hdmi"), &sinks).unwrap();
        assert_eq!(sel.sink_name, "alsa_output.hdmi");
        assert_eq!(sel.monitor_source, "alsa_output.hdmi.monitor");
        assert!(!sel.used_fallback);

        // Missing/stale default sink falls back to Running > Idle > Suspended.
        let sel_fb = select_linux_capture_monitor_source(Some("missing_sink"), &sinks).unwrap();
        assert_eq!(sel_fb.sink_name, "alsa_output.usb");
        assert_eq!(sel_fb.monitor_source, "alsa_output.usb.monitor");
        assert!(sel_fb.used_fallback);

        // KuKu virtual mic sinks (`kuku_remote_vmic_sink` & `kuku_remote_mic`) must always be
        // excluded to avoid echo feedback loops with `#35` mic uplink.
        assert!(is_excluded_linux_sink("kuku_remote_mic", ""));
        assert!(is_excluded_linux_sink(
            crate::mic_uplink::KUKU_VMIC_LINUX_SINK_NAME,
            ""
        ));
        let vmic_only = vec![
            sink(
                crate::mic_uplink::KUKU_VMIC_LINUX_SINK_NAME,
                "KuKu Remote Virtual Mic Sink",
                "kuku_remote_vmic_sink.monitor",
                LinuxSinkState::Running,
            ),
            sink(
                "kuku_remote_mic_sink",
                "KuKu Mic",
                "kuku_remote_mic_sink.monitor",
                LinuxSinkState::Running,
            ),
        ];
        assert!(
            select_linux_capture_monitor_source(
                Some(crate::mic_uplink::KUKU_VMIC_LINUX_SINK_NAME),
                &vmic_only
            )
            .is_none()
        );

        // Empty sink list synthesizes `<default_sink>.monitor` unless excluded.
        let synth = select_linux_capture_monitor_source(Some("my_sink"), &[]).unwrap();
        assert_eq!(synth.monitor_source, "my_sink.monitor");
        assert!(!synth.used_fallback);
        assert!(select_linux_capture_monitor_source(Some("kuku_remote_mic"), &[]).is_none());
    }

    #[test]
    fn framer_handles_odd_byte_splits_silence_gate_and_monotonic_rebind() {
        let mut framer = LinuxAudioFrameFramer::new();
        let mut out = Vec::new();

        // Build one 20ms stereo 24kHz tone frame (`960` i16 samples = `1920` bytes).
        let mut tone_bytes = Vec::with_capacity(LINUX_AUDIO_FRAME_BYTES);
        for idx in 0..LINUX_AUDIO_FRAME_SAMPLES {
            let s: i16 = if ((idx / 2) % 32) < 16 { 4_200 } else { -4_200 };
            tone_bytes.extend_from_slice(&s.to_le_bytes());
        }

        // Feed split across an odd byte boundary.
        framer.push_pcm_s16le_bytes(&tone_bytes[..333], &mut out);
        assert!(out.is_empty());
        framer.push_pcm_s16le_bytes(&tone_bytes[333..], &mut out);
        assert_eq!(out.len(), 1);
        let (seq1, ref pkt1) = out[0];
        let (hdr, decoded) =
            kuku_proto::decode_audio_frame_to_interleaved_i16(pkt1).expect("valid KRP audio frame");
        assert_eq!(hdr.sample_rate_hz, LINUX_AUDIO_SAMPLE_RATE_HZ);
        assert_eq!(hdr.channels, 2);
        assert_eq!(decoded.len(), LINUX_AUDIO_FRAME_SAMPLES);
        let rms = (decoded
            .iter()
            .map(|&s| (s as f64) * (s as f64))
            .sum::<f64>()
            / decoded.len() as f64)
            .sqrt();
        assert!(rms > 2_000.0, "unexpectedly low RMS={rms}");

        // `ImaAdpcmStereoEncoder` gates silence after an 8-frame (160ms) reverb-decay hangover
        // (outer framer also gates after 10 frames / 200ms to skip encoder calls during sustained silence).
        let silence = vec![0u8; LINUX_AUDIO_FRAME_BYTES];
        out.clear();
        for _ in 0..15 {
            framer.push_pcm_s16le_bytes(&silence, &mut out);
        }
        assert_eq!(out.len(), 8);
        let last_tail_seq = out.last().unwrap().0;
        out.clear();
        for _ in 0..10 {
            framer.push_pcm_s16le_bytes(&silence, &mut out);
        }
        assert!(out.is_empty());

        // Rebind clears partial bytes but preserves strictly monotonic sequence numbers.
        out.clear();
        framer.push_pcm_s16le_bytes(&[0x12], &mut out);
        framer.reset_buffers_for_rebind();
        framer.push_pcm_s16le_bytes(&tone_bytes, &mut out);
        assert_eq!(out.len(), 1);
        let seq_after_rebind = out[0].0;
        assert!(seq_after_rebind > last_tail_seq && seq_after_rebind > seq1);
    }

    #[test]
    fn ring_enforces_stale_flush_capacity_and_wrapping_lookup() {
        let mut ring = LinuxAudioRing::new();
        for i in 1u32..=35 {
            ring.push(i, Arc::new(vec![i as u8]), 1_000);
        }
        assert_eq!(ring.take(0, 1_100).unwrap().0, 35);
        assert_eq!(ring.take(1, 1_100).unwrap().0, 8);
        assert_eq!(ring.take(34, 1_100).unwrap().0, 35);
        assert!(ring.take(35, 1_100).is_none());

        assert!(ring.take(0, 1_600).is_none());
        assert!(ring.take(1, 1_600).is_none());

        ring.push(u32::MAX, Arc::new(vec![1]), 2_000);
        ring.push(0, Arc::new(vec![2]), 2_000);
        ring.push(1, Arc::new(vec![3]), 2_000);
        assert_eq!(ring.take(u32::MAX - 1, 2_050).unwrap().0, u32::MAX);
        assert_eq!(ring.take(u32::MAX, 2_050).unwrap().0, 0);
        assert_eq!(ring.take(0, 2_050).unwrap().0, 1);

        ring.clear();
        assert!(ring.take(0, 2_050).is_none());
    }

    #[cfg(all(target_os = "linux", target_pointer_width = "64"))]
    #[test]
    fn pulse_abi_struct_layout_matches_system_headers() {
        runtime::verify_pulse_abi_layout();
    }

    #[cfg(target_os = "linux")]
    fn run_live_capture_harness(backend_mode: u8, expected_tag: u8) {
        use std::io::Write;
        use std::process::{Command, Stdio};
        use std::time::{Duration, Instant};

        fn rms_of_pcm(samples: &[i16]) -> f64 {
            if samples.is_empty() {
                return 0.0;
            }
            (samples
                .iter()
                .map(|&s| (s as f64) * (s as f64))
                .sum::<f64>()
                / samples.len() as f64)
                .sqrt()
        }

        fn play_tone_on_sink(sink_name: &str, freq_hz: f64, duration_ms: u64) {
            let sr = 48_000usize;
            let total_frames = sr * duration_ms as usize / 1000;
            let mut pcm = Vec::with_capacity(total_frames * 4);
            for i in 0..total_frames {
                let t = i as f64 / sr as f64;
                let s = ((2.0 * std::f64::consts::PI * freq_hz * t).sin() * 14_000.0) as i16;
                pcm.extend_from_slice(&s.to_le_bytes());
                pcm.extend_from_slice(&s.to_le_bytes());
            }
            let mut child = Command::new("pacat")
                .args([
                    "--playback",
                    "--format=s16le",
                    "--rate=48000",
                    "--channels=2",
                    &format!("--device={sink_name}"),
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn pacat");
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(&pcm);
            }
            let _ = child.wait();
        }

        runtime::set_backend_mode_for_test(backend_mode);
        let orig_default = String::from_utf8_lossy(
            &Command::new("pactl")
                .arg("get-default-sink")
                .output()
                .expect("pactl get-default-sink")
                .stdout,
        )
        .trim()
        .to_owned();
        assert!(!orig_default.is_empty(), "expected an active default sink");

        let mod_a_out = Command::new("pactl")
            .args([
                "load-module",
                "module-null-sink",
                "sink_name=kuku_live_test_sink_a",
                "sink_properties=device.description=KuKu_Live_Test_Sink_A",
            ])
            .output()
            .expect("load sink A");
        assert!(mod_a_out.status.success());
        let mod_a = String::from_utf8_lossy(&mod_a_out.stdout).trim().to_owned();

        let mod_b_out = Command::new("pactl")
            .args([
                "load-module",
                "module-null-sink",
                "sink_name=kuku_live_test_sink_b",
                "sink_properties=device.description=KuKu_Live_Test_Sink_B",
            ])
            .output()
            .expect("load sink B");
        assert!(mod_b_out.status.success());
        let mod_b = String::from_utf8_lossy(&mod_b_out.stdout).trim().to_owned();

        struct CleanupGuard {
            orig_default: String,
            mod_a: String,
            mod_b: String,
        }
        impl Drop for CleanupGuard {
            fn drop(&mut self) {
                shutdown_for_process_exit();
                runtime::reset_shutting_down_for_test();
                let _ = Command::new("pactl")
                    .args(["set-default-sink", &self.orig_default])
                    .status();
                let _ = Command::new("pactl")
                    .args(["unload-module", &self.mod_b])
                    .status();
                let _ = Command::new("pactl")
                    .args(["unload-module", &self.mod_a])
                    .status();
            }
        }
        let _cleanup = CleanupGuard {
            orig_default,
            mod_a,
            mod_b,
        };

        let _ = Command::new("pactl")
            .args(["set-default-sink", "kuku_live_test_sink_a"])
            .status();
        let _ = take_captured_audio(0);
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(
            runtime::last_backend_tag(),
            expected_tag,
            "unexpected capture backend selected"
        );

        let player_a =
            std::thread::spawn(|| play_tone_on_sink("kuku_live_test_sink_a", 440.0, 900));
        let mut last_seq = 0u32;
        let mut tone_a_pkts = 0usize;
        let mut max_rms_a = 0.0f64;
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_millis(1_300) {
            while let Some((seq, pkt)) = take_captured_audio(last_seq) {
                assert!(seq > last_seq, "non-monotonic seq: {seq} <= {last_seq}");
                last_seq = seq;
                let (hdr, pcm) = kuku_proto::decode_audio_frame_to_interleaved_i16(&pkt)
                    .expect("valid KRP audio frame");
                assert_eq!(hdr.sample_rate_hz, 24_000);
                assert_eq!(hdr.channels, 2);
                let rms = rms_of_pcm(&pcm);
                if rms > max_rms_a {
                    max_rms_a = rms;
                }
                tone_a_pkts += 1;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = player_a.join();
        assert!(
            tone_a_pkts >= 15 && max_rms_a > 1_000.0,
            "sink A capture failed (tag={expected_tag}): pkts={tone_a_pkts} max_rms={max_rms_a}"
        );

        std::thread::sleep(Duration::from_millis(450));
        while let Some((seq, _)) = take_captured_audio(last_seq) {
            last_seq = seq;
        }
        let quiet_start = Instant::now();
        let mut quiet_pkts = 0usize;
        while quiet_start.elapsed() < Duration::from_millis(500) {
            if let Some((seq, _)) = take_captured_audio(last_seq) {
                last_seq = seq;
                quiet_pkts += 1;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert_eq!(quiet_pkts, 0, "expected silence gate to stop emission");

        let _ = Command::new("pactl")
            .args(["set-default-sink", "kuku_live_test_sink_b"])
            .status();
        std::thread::sleep(Duration::from_millis(350));
        let player_b =
            std::thread::spawn(|| play_tone_on_sink("kuku_live_test_sink_b", 880.0, 900));
        let mut tone_b_pkts = 0usize;
        let mut max_rms_b = 0.0f64;
        let t1 = Instant::now();
        while t1.elapsed() < Duration::from_millis(1_300) {
            while let Some((seq, pkt)) = take_captured_audio(last_seq) {
                assert!(
                    seq > last_seq,
                    "non-monotonic seq after hotplug: {seq} <= {last_seq}"
                );
                last_seq = seq;
                let (_, pcm) = kuku_proto::decode_audio_frame_to_interleaved_i16(&pkt)
                    .expect("valid KRP audio frame");
                let rms = rms_of_pcm(&pcm);
                if rms > max_rms_b {
                    max_rms_b = rms;
                }
                tone_b_pkts += 1;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = player_b.join();
        assert!(
            tone_b_pkts >= 15 && max_rms_b > 1_000.0,
            "sink B hotplug capture failed (tag={expected_tag}): pkts={tone_b_pkts} max_rms={max_rms_b}"
        );

        shutdown_for_process_exit();
        assert_eq!(runtime::active_workers(), 0);
    }

    #[test]
    fn should_notify_audio_wake_on_poll_avoids_active_wake_storm() {
        const IDLE_TIMEOUT_MS: u64 = 4_000;
        assert!(!should_notify_audio_wake_on_poll(
            false,
            false,
            0,
            IDLE_TIMEOUT_MS
        ));
        assert!(!should_notify_audio_wake_on_poll(
            false,
            false,
            5,
            IDLE_TIMEOUT_MS
        ));
        assert!(!should_notify_audio_wake_on_poll(
            false,
            false,
            IDLE_TIMEOUT_MS,
            IDLE_TIMEOUT_MS
        ));
        assert!(should_notify_audio_wake_on_poll(
            true,
            false,
            5,
            IDLE_TIMEOUT_MS
        ));
        assert!(should_notify_audio_wake_on_poll(
            false,
            true,
            5,
            IDLE_TIMEOUT_MS
        ));
        assert!(should_notify_audio_wake_on_poll(
            false,
            false,
            IDLE_TIMEOUT_MS + 1,
            IDLE_TIMEOUT_MS
        ));
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires live PipeWire session with pactl/pacat"]
    fn live_tier1_pipewire_capture_tone_silence_and_hotplug() {
        run_live_capture_harness(runtime::TEST_MODE_PIPEWIRE, 1);
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires live PulseAudio/pipewire-pulse session with pactl/pacat"]
    fn live_tier2_pulse_capture_tone_silence_and_hotplug() {
        run_live_capture_harness(runtime::TEST_MODE_PULSE, 2);
    }
}
