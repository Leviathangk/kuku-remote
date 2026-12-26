//! Host virtual microphone injection & adaptive jitter-buffer pipeline (`docs/29`, Issue #35).
//!
//! Zero build-time C/cmake dependencies:
//! - Pure-Rust `ImaAdpcmMono` & `PCM16` decoding (`kuku_proto::decode_audio_uplink_frame_to_mono_i16`),
//!   plus optional runtime `dlopen`/`LoadLibraryA` `libopus` mono decoder when installed on the host.
//! - Adaptive `40–100 ms` jitter buffer with `10 ms` fade-to-zero after `> 120 ms` drought.
//! - Platform virtual mic backends:
//!   - **Linux**: `pactl` (`module-null-sink` + `module-remap-source`) + `pacat` pipe with RAII `Drop`
//!     cleanup (works on PipeWire `pipewire-pulse` and PulseAudio).
//!   - **Windows**: WASAPI render endpoint probe/bridge for `KuKu Virtual Mic` / `VB-Audio Virtual Cable`
//!     (`CABLE Input`) via `IAudioRenderClient`, plus loopback exclusion helper.
//!   - **macOS**: Honest CoreAudio HAL (`KuKuRemoteAudio` / `BlackHole`) probe & note (`SCStream`
//!     `excludesCurrentProcessAudio = YES` isolates downlink).
//!   - **Android / iOS**: Honest `supports_mic_uplink = false` on non-root mobile devices.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use kuku_proto::{
    AUDIO_CODEC_OPUS_MONO, AudioUplinkHeader, MicUplinkMode, decode_audio_uplink_frame_to_mono_i16,
};

pub const KUKU_VMIC_LINUX_SINK_NAME: &str = "kuku_remote_vmic_sink";
pub const KUKU_VMIC_LINUX_SOURCE_NAME: &str = "kuku_remote_vmic";
pub const KUKU_VMIC_DEFAULT_SAMPLE_RATE_HZ: u32 = 48_000;
pub const MIC_JITTER_MIN_TARGET_MS: u32 = 40;
pub const MIC_JITTER_MAX_TARGET_MS: u32 = 100;
pub const MIC_DROUGHT_FADE_THRESHOLD_MS: u64 = 120;
pub const MIC_FADE_OUT_MS: u32 = 10;

/// Snapshot of host-side virtual microphone uplink capability and live injection state.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MicUplinkHostStatus {
    pub supported: bool,
    pub backend_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    pub allow_mic_uplink: bool,
    pub active: bool,
    pub muted_by_host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controller_name: Option<String>,
    pub sample_rate_hz: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_reason: Option<String>,
}

static ACTIVE_MIRROR_ENDPOINT_NAME: Mutex<Option<String>> = Mutex::new(None);

fn set_active_mirror_endpoint_name(name: Option<String>) {
    if let Ok(mut g) = ACTIVE_MIRROR_ENDPOINT_NAME.lock() {
        *g = name;
    }
}

/// Returns the render endpoint name of the currently active virtual microphone sink, if any.
pub fn active_mirror_endpoint_name() -> Option<String> {
    ACTIVE_MIRROR_ENDPOINT_NAME
        .lock()
        .ok()
        .and_then(|g| g.clone())
}

/// Returns `true` when an audio render endpoint name is strictly owned by KuKu virtual mic.
pub fn is_kuku_owned_virtual_mic_endpoint_name(name: &str) -> bool {
    let low = name.trim().to_ascii_lowercase();
    low.contains("kuku virtual mic")
        || low.contains("kuku_remote_vmic")
        || low.contains("kukuremoteaudio")
}

/// Returns `true` when an audio render endpoint name corresponds to a KuKu / VB-Cable virtual mic
/// mirror sink (used for endpoint discovery / probing).
pub fn is_virtual_mic_mirror_endpoint_name(name: &str) -> bool {
    if is_kuku_owned_virtual_mic_endpoint_name(name) {
        return true;
    }
    let low = name.trim().to_ascii_lowercase();
    low.contains("cable input")
        || low.contains("vb-audio virtual cable")
        || low.contains("blackhole")
}

/// Returns `true` when desktop loopback capture MUST exclude this render endpoint (`docs/29` §6.1).
/// Strictly KuKu-owned endpoints are always excluded; 3rd-party virtual cables (`CABLE Input`,
/// `VB-Audio Virtual Cable`, `BlackHole`) are only excluded while `active_mirror_endpoint_name()`
/// matches them so idle 3rd-party cables do not silence the user's normal desktop audio.
pub fn should_exclude_loopback_endpoint_name(name: &str) -> bool {
    if is_kuku_owned_virtual_mic_endpoint_name(name) {
        return true;
    }
    let Some(active) = active_mirror_endpoint_name() else {
        return false;
    };
    let low = name.trim().to_ascii_lowercase();
    let active_low = active.trim().to_ascii_lowercase();
    if active_low.is_empty() {
        return false;
    }
    (low.contains("cable input")
        || low.contains("vb-audio virtual cable")
        || low.contains("blackhole"))
        && (low == active_low || low.contains(&active_low) || active_low.contains(&low))
}

/// Adaptive jitter buffer (`40–100 ms` target playout delay) with `10 ms` fade-to-zero after
/// `> 120 ms` frame drought to prevent pops/clicks and residual howling.
pub struct AdaptiveMicJitterBuffer {
    sample_rate_hz: u32,
    target_delay_ms: u32,
    packets: BTreeMap<u32, Vec<i16>>,
    next_seq: Option<u32>,
    last_packet_at: Option<Instant>,
    fade_gain: f32,
    last_sample: i16,
    max_packets: usize,
}

impl AdaptiveMicJitterBuffer {
    pub fn new(sample_rate_hz: u32) -> Self {
        Self {
            sample_rate_hz: sample_rate_hz.clamp(8_000, 48_000),
            target_delay_ms: 60,
            packets: BTreeMap::new(),
            next_seq: None,
            last_packet_at: None,
            fade_gain: 0.0,
            last_sample: 0,
            max_packets: 12,
        }
    }

    pub fn sample_rate_hz(&self) -> u32 {
        self.sample_rate_hz
    }

    pub fn target_delay_ms(&self) -> u32 {
        self.target_delay_ms
    }

    pub fn buffered_packets(&self) -> usize {
        self.packets.len()
    }

    pub fn clear(&mut self) {
        self.packets.clear();
        self.next_seq = None;
        self.last_packet_at = None;
        self.fade_gain = 0.0;
        self.last_sample = 0;
    }

    pub fn push(&mut self, seq: u32, pcm: Vec<i16>, now: Instant) {
        if pcm.is_empty() {
            return;
        }
        // Adapt target delay inside [40, 100] ms based on arrival gap jitter.
        // Ignore inter-packet gaps > 250 ms (DTX / speech pause restart).
        if let Some(prev) = self.last_packet_at {
            let gap_ms = now.saturating_duration_since(prev).as_millis() as u32;
            if gap_ms <= 250 {
                if gap_ms > 35 {
                    self.target_delay_ms =
                        (self.target_delay_ms + 10).min(MIC_JITTER_MAX_TARGET_MS);
                } else if gap_ms <= 24 && self.target_delay_ms > MIC_JITTER_MIN_TARGET_MS {
                    self.target_delay_ms -= 2;
                }
            }
        }
        self.last_packet_at = Some(now);
        self.fade_gain = 1.0;

        if let Some(expected) = self.next_seq
            && seq < expected
            && expected.wrapping_sub(seq) < 10_000
        {
            return;
        }
        self.packets.insert(seq, pcm);
        while self.packets.len() > self.max_packets {
            if let Some((&oldest_seq, _)) = self.packets.first_key_value() {
                self.packets.remove(&oldest_seq);
                self.next_seq = Some(oldest_seq.wrapping_add(1));
            }
        }
    }

    /// Pops `frame_samples` mono `i16` samples for virtual microphone playout at `now`.
    /// When starved for `> 120 ms`, executes a smooth `10 ms` linear fade-to-zero (`docs/29` §6.2).
    pub fn pop_frame(&mut self, frame_samples: usize, now: Instant) -> Vec<i16> {
        let min_primed = ((self.target_delay_ms / 20).max(1) as usize).min(4);
        if self.next_seq.is_none() {
            if self.packets.len() >= min_primed
                && let Some((&first_seq, _)) = self.packets.first_key_value()
            {
                self.next_seq = Some(first_seq);
            } else {
                return vec![0i16; frame_samples];
            }
        }

        if let Some(expected) = self.next_seq
            && let Some(pcm) = self.packets.remove(&expected)
        {
            self.next_seq = Some(expected.wrapping_add(1));
            self.fade_gain = 1.0;
            self.last_sample = *pcm.last().unwrap_or(&0);
            if pcm.len() == frame_samples {
                return pcm;
            }
            let mut out = pcm;
            out.resize(frame_samples, 0);
            return out;
        }

        // Handle out-of-order / dropped packet gracefully if newer packet is waiting.
        let drought_ms = self
            .last_packet_at
            .map(|t| now.saturating_duration_since(t).as_millis() as u64)
            .unwrap_or(u64::MAX);
        if !self.packets.is_empty()
            && drought_ms < MIC_DROUGHT_FADE_THRESHOLD_MS
            && let Some((next_available, pcm)) = self.packets.pop_first()
        {
            self.next_seq = Some(next_available.wrapping_add(1));
            self.last_sample = *pcm.last().unwrap_or(&0);
            let mut out = pcm;
            out.resize(frame_samples, 0);
            return out;
        }

        // Drought > 120ms (or underrun): 10ms linear fade-to-zero to eliminate pops/clicks.
        if drought_ms >= MIC_DROUGHT_FADE_THRESHOLD_MS {
            let fade_samples = ((self.sample_rate_hz * MIC_FADE_OUT_MS) / 1000).max(1) as f32;
            let step = 1.0 / fade_samples;
            let mut out = vec![0i16; frame_samples];
            let start = f32::from(self.last_sample);
            for sample in &mut out {
                if self.fade_gain <= 0.0 {
                    self.fade_gain = 0.0;
                    break;
                }
                *sample = (start * self.fade_gain).clamp(-32768.0, 32767.0) as i16;
                self.fade_gain = (self.fade_gain - step).max(0.0);
            }
            if self.fade_gain == 0.0 {
                self.last_sample = 0;
                if self.packets.is_empty() {
                    self.next_seq = None;
                }
            }
            return out;
        }

        vec![0i16; frame_samples]
    }
}

/// Optional runtime `dlopen` / `LoadLibraryA` `libopus` mono decoder wrapper.
/// Zero build-time C/cmake dependencies; gracefully falls back to pure-Rust `ImaAdpcmMono` / `PCM16`
/// when `libopus` is absent from the target OS.
struct DynamicOpusDecoder {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    _lib_handle: usize,
    #[cfg(target_os = "windows")]
    _lib_handle: usize,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    decoder_ptr: *mut core::ffi::c_void,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    opus_decode_fn: unsafe extern "C" fn(
        *mut core::ffi::c_void,
        *const u8,
        i32,
        *mut i16,
        i32,
        i32,
    ) -> i32,
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    opus_destroy_fn: unsafe extern "C" fn(*mut core::ffi::c_void),
    sample_rate_hz: u32,
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
unsafe impl Send for DynamicOpusDecoder {}

impl DynamicOpusDecoder {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn try_load(sample_rate_hz: u32) -> Option<Self> {
        use core::ffi::{CStr, c_char, c_int, c_void};

        unsafe extern "C" {
            fn dlopen(filename: *const c_char, flag: c_int) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
            fn dlclose(handle: *mut c_void) -> c_int;
        }
        const RTLD_LAZY: c_int = 1;
        #[cfg(target_os = "linux")]
        const CANDIDATES: &[&CStr] = &[c"libopus.so.0", c"libopus.so"];
        #[cfg(target_os = "macos")]
        const CANDIDATES: &[&CStr] = &[
            c"libopus.0.dylib",
            c"/opt/homebrew/lib/libopus.0.dylib",
            c"/usr/local/lib/libopus.0.dylib",
        ];

        type OpusCreateFn = unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void;
        type OpusDecodeFn = unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, i32, i32) -> i32;
        type OpusDestroyFn = unsafe extern "C" fn(*mut c_void);

        let sr = match sample_rate_hz {
            8_000 | 12_000 | 16_000 | 24_000 | 48_000 => sample_rate_hz as i32,
            _ => 48_000,
        };
        for lib in CANDIDATES {
            let handle = unsafe { dlopen(lib.as_ptr(), RTLD_LAZY) };
            if handle.is_null() {
                continue;
            }
            let p_create = unsafe { dlsym(handle, c"opus_decoder_create".as_ptr()) };
            let p_decode = unsafe { dlsym(handle, c"opus_decode".as_ptr()) };
            let p_destroy = unsafe { dlsym(handle, c"opus_decoder_destroy".as_ptr()) };
            if p_create.is_null() || p_decode.is_null() || p_destroy.is_null() {
                unsafe {
                    let _ = dlclose(handle);
                }
                continue;
            }
            let create_fn: OpusCreateFn = unsafe { core::mem::transmute(p_create) };
            let decode_fn: OpusDecodeFn = unsafe { core::mem::transmute(p_decode) };
            let destroy_fn: OpusDestroyFn = unsafe { core::mem::transmute(p_destroy) };
            let mut err: c_int = 0;
            let dec = unsafe { create_fn(sr, 1, &mut err) };
            if dec.is_null() || err != 0 {
                unsafe {
                    let _ = dlclose(handle);
                }
                continue;
            }
            return Some(Self {
                _lib_handle: handle as usize,
                decoder_ptr: dec,
                opus_decode_fn: decode_fn,
                opus_destroy_fn: destroy_fn,
                sample_rate_hz: sr as u32,
            });
        }
        None
    }

    #[cfg(target_os = "windows")]
    fn try_load(sample_rate_hz: u32) -> Option<Self> {
        use core::ffi::{c_char, c_int, c_void};

        unsafe extern "system" {
            fn LoadLibraryA(lp_lib_file_name: *const c_char) -> *mut c_void;
            fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *const c_void;
            fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        }
        type OpusCreateFn = unsafe extern "C" fn(i32, c_int, *mut c_int) -> *mut c_void;
        type OpusDecodeFn = unsafe extern "C" fn(*mut c_void, *const u8, i32, *mut i16, i32, i32) -> i32;
        type OpusDestroyFn = unsafe extern "C" fn(*mut c_void);

        let sr = match sample_rate_hz {
            8_000 | 12_000 | 16_000 | 24_000 | 48_000 => sample_rate_hz as i32,
            _ => 48_000,
        };
        for lib in [c"opus.dll", c"libopus-0.dll"] {
            let handle = unsafe { LoadLibraryA(lib.as_ptr()) };
            if handle.is_null() {
                continue;
            }
            let p_create = unsafe { GetProcAddress(handle, c"opus_decoder_create".as_ptr()) };
            let p_decode = unsafe { GetProcAddress(handle, c"opus_decode".as_ptr()) };
            let p_destroy = unsafe { GetProcAddress(handle, c"opus_decoder_destroy".as_ptr()) };
            if p_create.is_null() || p_decode.is_null() || p_destroy.is_null() {
                unsafe {
                    let _ = FreeLibrary(handle);
                }
                continue;
            }
            let create_fn: OpusCreateFn = unsafe { core::mem::transmute(p_create) };
            let decode_fn: OpusDecodeFn = unsafe { core::mem::transmute(p_decode) };
            let destroy_fn: OpusDestroyFn = unsafe { core::mem::transmute(p_destroy) };
            let mut err: c_int = 0;
            let dec = unsafe { create_fn(sr, 1, &mut err) };
            if dec.is_null() || err != 0 {
                unsafe {
                    let _ = FreeLibrary(handle);
                }
                continue;
            }
            return Some(Self {
                _lib_handle: handle as usize,
                decoder_ptr: dec,
                opus_decode_fn: decode_fn,
                opus_destroy_fn: destroy_fn,
                sample_rate_hz: sr as u32,
            });
        }
        None
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    fn try_load(_sample_rate_hz: u32) -> Option<Self> {
        None
    }

    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    fn decode(&mut self, payload: &[u8], expected_samples: usize) -> Option<Vec<i16>> {
        let max_frame = expected_samples.clamp(120, 5760);
        let mut out = vec![0i16; max_frame];
        let n = unsafe {
            (self.opus_decode_fn)(
                self.decoder_ptr,
                payload.as_ptr(),
                payload.len() as i32,
                out.as_mut_ptr(),
                max_frame as i32,
                0,
            )
        };
        if n <= 0 {
            return None;
        }
        out.truncate(n as usize);
        Some(out)
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    fn decode(&mut self, _payload: &[u8], _expected_samples: usize) -> Option<Vec<i16>> {
        None
    }
}

impl Drop for DynamicOpusDecoder {
    fn drop(&mut self) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        unsafe {
            unsafe extern "C" {
                fn dlclose(handle: *mut core::ffi::c_void) -> core::ffi::c_int;
            }
            (self.opus_destroy_fn)(self.decoder_ptr);
            let _ = dlclose(self._lib_handle as *mut core::ffi::c_void);
        }
        #[cfg(target_os = "windows")]
        unsafe {
            unsafe extern "system" {
                fn FreeLibrary(h_lib_module: *mut core::ffi::c_void) -> i32;
            }
            (self.opus_destroy_fn)(self.decoder_ptr);
            let _ = FreeLibrary(self._lib_handle as *mut core::ffi::c_void);
        }
    }
}

fn normalize_opus_sample_rate(sample_rate_hz: u32) -> u32 {
    match sample_rate_hz {
        8_000 | 12_000 | 16_000 | 24_000 | 48_000 => sample_rate_hz,
        _ => KUKU_VMIC_DEFAULT_SAMPLE_RATE_HZ,
    }
}

fn probe_opus_available() -> bool {
    DynamicOpusDecoder::try_load(KUKU_VMIC_DEFAULT_SAMPLE_RATE_HZ).is_some()
}

/// Platform probe result describing whether a host virtual microphone backend is ready.
#[derive(Debug, Clone)]
pub struct VirtualMicProbe {
    pub supported: bool,
    pub backend_kind: &'static str,
    pub device_name: Option<String>,
    pub unavailable_reason: Option<String>,
    pub codecs: Vec<String>,
    pub sample_rates: Vec<u32>,
}

/// Probes the local host OS for virtual microphone injection readiness (`docs/29` §5).
pub fn probe_virtual_mic_backend() -> VirtualMicProbe {
    let mut codecs = Vec::new();
    if probe_opus_available() {
        codecs.push("opus".to_owned());
    }
    codecs.push("ima_adpcm_mono".to_owned());

    #[cfg(target_os = "linux")]
    {
        let pactl_ok = std::process::Command::new("pactl")
            .arg("info")
            .output()
            .is_ok_and(|o| o.status.success());
        let pacat_ok = std::process::Command::new("pacat")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success());
        if pactl_ok && pacat_ok {
            return VirtualMicProbe {
                supported: true,
                backend_kind: "linux_pactl_remap",
                device_name: Some("KuKu Remote Virtual Mic".to_owned()),
                unavailable_reason: None,
                codecs,
                sample_rates: vec![48_000, 16_000],
            };
        }
        VirtualMicProbe {
            supported: false,
            backend_kind: "linux_pactl_remap",
            device_name: None,
            unavailable_reason: Some("pactl/pacat (PulseAudio or pipewire-pulse) not available".to_owned()),
            codecs: Vec::new(),
            sample_rates: Vec::new(),
        }
    }

    #[cfg(target_os = "windows")]
    {
        if let Some(dev_name) = win_probe_virtual_mic_render_endpoint() {
            return VirtualMicProbe {
                supported: true,
                backend_kind: "windows_wasapi_virtual_cable",
                device_name: Some(dev_name),
                unavailable_reason: None,
                codecs,
                sample_rates: vec![48_000, 16_000],
            };
        }
        VirtualMicProbe {
            supported: false,
            backend_kind: "windows_wasapi_virtual_cable",
            device_name: None,
            unavailable_reason: Some(
                "No KuKu Virtual Mic or VB-Audio Virtual Cable (CABLE Input) render endpoint found"
                    .to_owned(),
            ),
            codecs: Vec::new(),
            sample_rates: Vec::new(),
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(driver_name) = macos_probe_virtual_mic_hal() {
            return VirtualMicProbe {
                supported: false, // Full AudioServerPlugIn shared-memory IPC bridge lands with signed HAL driver
                backend_kind: "macos_coreaudio_hal",
                device_name: Some(driver_name),
                unavailable_reason: Some(
                    "CoreAudio virtual audio HAL detected; direct AudioServerPlugIn shared-memory writer pending"
                        .to_owned(),
                ),
                codecs: Vec::new(),
                sample_rates: Vec::new(),
            };
        }
        VirtualMicProbe {
            supported: false,
            backend_kind: "macos_coreaudio_hal",
            device_name: None,
            unavailable_reason: Some(
                "KuKuRemoteAudio.driver / BlackHole virtual audio HAL not installed in /Library/Audio/Plug-Ins/HAL"
                    .to_owned(),
            ),
            codecs: Vec::new(),
            sample_rates: Vec::new(),
        }
    }

    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        VirtualMicProbe {
            supported: false,
            backend_kind: "mobile_sandbox_unsupported",
            device_name: None,
            unavailable_reason: Some(
                "Non-root mobile OS sandbox forbids cross-app virtual microphone injection".to_owned(),
            ),
            codecs: Vec::new(),
            sample_rates: Vec::new(),
        }
    }

    #[cfg(not(any(
        target_os = "linux",
        target_os = "windows",
        target_os = "macos",
        target_os = "android",
        target_os = "ios"
    )))]
    {
        let _ = codecs;
        VirtualMicProbe {
            supported: false,
            backend_kind: "unsupported",
            device_name: None,
            unavailable_reason: Some("Virtual microphone backend unsupported on this OS".to_owned()),
            codecs: Vec::new(),
            sample_rates: Vec::new(),
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_probe_virtual_mic_hal() -> Option<String> {
    let hal_dir = std::path::Path::new("/Library/Audio/Plug-Ins/HAL");
    let entries = std::fs::read_dir(hal_dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let low = name.to_ascii_lowercase();
        if low.contains("kukuremoteaudio") || low.contains("blackhole") {
            return Some(name);
        }
    }
    None
}

#[cfg(target_os = "windows")]
struct ComGuard {
    should_uninit: bool,
}

#[cfg(target_os = "windows")]
impl ComGuard {
    unsafe fn init_mta() -> Self {
        use windows::Win32::Foundation::{S_FALSE, S_OK};
        use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        Self {
            should_uninit: hr == S_OK || hr == S_FALSE,
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn win_probe_virtual_mic_render_endpoint() -> Option<String> {
    // Isolate COM MTA + WASAPI enumeration on a short-lived worker thread so startup probes
    // inside `RemoteAppState::with_data_dir` can never alter the Tauri main UI thread apartment.
    std::thread::Builder::new()
        .name("kuku-wasapi-mic-probe".into())
        .spawn(win_probe_virtual_mic_render_endpoint_on_worker)
        .ok()
        .and_then(|handle| handle.join().ok())
        .flatten()
}

#[cfg(target_os = "windows")]
fn win_probe_virtual_mic_render_endpoint_on_worker() -> Option<String> {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        DEVICE_STATE_ACTIVE, IMMDeviceEnumerator, MMDeviceEnumerator, eRender,
    };
    use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
    use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;

    unsafe {
        let _com = ComGuard::init_mta();
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let collection = enumerator
            .EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
            .ok()?;
        let count = collection.GetCount().ok()?;
        for idx in 0..count {
            let Ok(dev) = collection.Item(idx) else {
                continue;
            };
            let Ok(store) = dev.OpenPropertyStore(STGM_READ) else {
                continue;
            };
            let Ok(pv) = store.GetValue(&PKEY_Device_FriendlyName) else {
                continue;
            };
            let Ok(pw) = PropVariantToStringAlloc(&pv) else {
                continue;
            };
            let name = pw.to_string().unwrap_or_default();
            windows::Win32::System::Com::CoTaskMemFree(Some(pw.0.cast_const().cast()));
            if is_virtual_mic_mirror_endpoint_name(&name) {
                return Some(name);
            }
        }
    }
    None
}

trait VirtualMicSink: Send {
    fn write_mono_i16(&mut self, samples: &[i16]);
}

#[cfg(target_os = "linux")]
struct LinuxPactlVirtualMicSink {
    sink_module_id: Option<String>,
    source_module_id: Option<String>,
    pacat_child: Option<std::process::Child>,
    pacat_stdin: Option<std::process::ChildStdin>,
}

#[cfg(target_os = "linux")]
fn unload_stale_linux_vmic_modules() {
    let Ok(out) = std::process::Command::new("pactl")
        .args(["list", "short", "modules"])
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut source_ids = Vec::new();
    let mut sink_ids = Vec::new();
    for line in text.lines() {
        let mut cols = line.split_whitespace();
        let Some(id) = cols.next() else {
            continue;
        };
        if !id.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        if line.contains(KUKU_VMIC_LINUX_SOURCE_NAME) {
            if line.contains("module-remap-source") {
                source_ids.push(id.to_owned());
            } else {
                sink_ids.push(id.to_owned());
            }
        }
    }
    for id in source_ids.into_iter().chain(sink_ids) {
        let _ = std::process::Command::new("pactl")
            .args(["unload-module", &id])
            .status();
    }
}

#[cfg(target_os = "linux")]
impl LinuxPactlVirtualMicSink {
    fn start(sample_rate_hz: u32) -> Result<Self, String> {
        unload_stale_linux_vmic_modules();
        let sr = if sample_rate_hz == 16_000 { 16_000 } else { 48_000 };
        let sink_out = std::process::Command::new("pactl")
            .args([
                "load-module",
                "module-null-sink",
                &format!("sink_name={KUKU_VMIC_LINUX_SINK_NAME}"),
                &format!("rate={sr}"),
                "channels=1",
                "sink_properties=device.description=KuKu_Remote_Virtual_Mic_Sink",
            ])
            .output()
            .map_err(|e| format!("pactl null-sink failed: {e}"))?;
        if !sink_out.status.success() {
            return Err(format!(
                "pactl module-null-sink exited non-zero: {}",
                String::from_utf8_lossy(&sink_out.stderr).trim()
            ));
        }
        let sink_id = String::from_utf8_lossy(&sink_out.stdout).trim().to_owned();

        let src_out = std::process::Command::new("pactl")
            .args([
                "load-module",
                "module-remap-source",
                &format!("master={KUKU_VMIC_LINUX_SINK_NAME}.monitor"),
                &format!("source_name={KUKU_VMIC_LINUX_SOURCE_NAME}"),
                &format!("rate={sr}"),
                "channels=1",
                "source_properties=device.description=KuKu_Remote_Virtual_Mic",
            ])
            .output();
        let source_id = match src_out {
            Ok(o) if o.status.success() => Some(String::from_utf8_lossy(&o.stdout).trim().to_owned()),
            Ok(o) => {
                let _ = std::process::Command::new("pactl")
                    .args(["unload-module", &sink_id])
                    .status();
                return Err(format!(
                    "pactl module-remap-source exited non-zero: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ));
            }
            Err(e) => {
                let _ = std::process::Command::new("pactl")
                    .args(["unload-module", &sink_id])
                    .status();
                return Err(format!("pactl remap-source failed: {e}"));
            }
        };

        let mut child = std::process::Command::new("pacat")
            .args([
                "--playback",
                "--format=s16le",
                &format!("--rate={sr}"),
                "--channels=1",
                "--latency-msec=40",
                &format!("--device={KUKU_VMIC_LINUX_SINK_NAME}"),
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| {
                if let Some(ref sid) = source_id {
                    let _ = std::process::Command::new("pactl")
                        .args(["unload-module", sid])
                        .status();
                }
                let _ = std::process::Command::new("pactl")
                    .args(["unload-module", &sink_id])
                    .status();
                format!("pacat spawn failed: {e}")
            })?;
        let stdin = child.stdin.take();
        Ok(Self {
            sink_module_id: Some(sink_id),
            source_module_id: source_id,
            pacat_child: Some(child),
            pacat_stdin: stdin,
        })
    }
}

#[cfg(target_os = "linux")]
impl VirtualMicSink for LinuxPactlVirtualMicSink {
    fn write_mono_i16(&mut self, samples: &[i16]) {
        use std::io::Write;
        if let Some(ref mut stdin) = self.pacat_stdin {
            let mut bytes = Vec::with_capacity(samples.len() * 2);
            for &s in samples {
                bytes.extend_from_slice(&s.to_le_bytes());
            }
            if let Err(err) = stdin.write_all(&bytes) {
                tracing::warn!(%err, "Linux pacat virtual mic pipe closed; stopping writes");
                self.pacat_stdin = None;
            }
        }
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxPactlVirtualMicSink {
    fn drop(&mut self) {
        self.pacat_stdin.take();
        if let Some(mut child) = self.pacat_child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
        if let Some(id) = self.source_module_id.take() {
            let _ = std::process::Command::new("pactl")
                .args(["unload-module", &id])
                .status();
        }
        if let Some(id) = self.sink_module_id.take() {
            let _ = std::process::Command::new("pactl")
                .args(["unload-module", &id])
                .status();
        }
    }
}

#[cfg(target_os = "windows")]
struct WindowsWasapiVirtualMicSink {
    tx: Option<std::sync::mpsc::SyncSender<Vec<i16>>>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

#[cfg(target_os = "windows")]
impl WindowsWasapiVirtualMicSink {
    fn start(sample_rate_hz: u32) -> Result<Self, String> {
        let dev_name = win_probe_virtual_mic_render_endpoint()
            .ok_or_else(|| "virtual_mic_device_missing".to_owned())?;
        let sr = if sample_rate_hz == 16_000 { 16_000 } else { 48_000 };
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<i16>>(16);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);

        let handle = std::thread::Builder::new()
            .name("kuku-vmic-wasapi-render".into())
            .spawn(move || {
                use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
                use windows::Win32::Media::Audio::{
                    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
                    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, DEVICE_STATE_ACTIVE, IAudioClient,
                    IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator, WAVE_FORMAT_PCM,
                    WAVEFORMATEX, eRender,
                };
                use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance, STGM_READ};
                use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;

                unsafe {
                    let _com = ComGuard::init_mta();
                    let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
                        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
                    else {
                        let _ = ready_tx.send(Err("wasapi_mmdevice_enumerator_failed".to_owned()));
                        return;
                    };
                    let Ok(collection) = enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE)
                    else {
                        let _ = ready_tx.send(Err("wasapi_enum_endpoints_failed".to_owned()));
                        return;
                    };
                    let count = collection.GetCount().unwrap_or(0);
                    let mut target_dev = None;
                    for idx in 0..count {
                        let Ok(dev) = collection.Item(idx) else {
                            continue;
                        };
                        let Ok(store) = dev.OpenPropertyStore(STGM_READ) else {
                            continue;
                        };
                        let Ok(pv) = store.GetValue(&PKEY_Device_FriendlyName) else {
                            continue;
                        };
                        let Ok(pw) = PropVariantToStringAlloc(&pv) else {
                            continue;
                        };
                        let name = pw.to_string().unwrap_or_default();
                        windows::Win32::System::Com::CoTaskMemFree(Some(pw.0.cast_const().cast()));
                        if name == dev_name {
                            target_dev = Some(dev);
                            break;
                        }
                    }
                    let Some(dev) = target_dev else {
                        let _ = ready_tx.send(Err("virtual_mic_device_missing".to_owned()));
                        return;
                    };
                    let Ok(client): Result<IAudioClient, _> = dev.Activate(CLSCTX_ALL, None) else {
                        let _ = ready_tx.send(Err("wasapi_activate_audio_client_failed".to_owned()));
                        return;
                    };
                    let wfx = WAVEFORMATEX {
                        wFormatTag: WAVE_FORMAT_PCM as u16,
                        nChannels: 1,
                        nSamplesPerSec: sr,
                        nAvgBytesPerSec: sr * 2,
                        nBlockAlign: 2,
                        wBitsPerSample: 16,
                        cbSize: 0,
                    };
                    let flags =
                        AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
                    if client
                        .Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 600_000, 0, &wfx, None)
                        .is_err()
                    {
                        let _ = ready_tx.send(Err("wasapi_client_initialize_failed".to_owned()));
                        return;
                    }
                    let buf_frames = client.GetBufferSize().unwrap_or(sr / 16);
                    let Ok(render): Result<IAudioRenderClient, _> = client.GetService() else {
                        let _ = ready_tx.send(Err("wasapi_get_render_client_failed".to_owned()));
                        return;
                    };
                    if client.Start().is_err() {
                        let _ = ready_tx.send(Err("wasapi_client_start_failed".to_owned()));
                        return;
                    }
                    let _ = ready_tx.send(Ok(()));
                    let mut pending = VecDeque::<i16>::with_capacity(sr as usize / 10);
                    while !stop_flag.load(Ordering::Acquire) {
                        match rx.recv_timeout(std::time::Duration::from_millis(10)) {
                            Ok(pcm) => {
                                if pending.len() < sr as usize / 4 {
                                    pending.extend(pcm);
                                }
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                        }
                        let padding = client.GetCurrentPadding().unwrap_or(buf_frames);
                        let avail = buf_frames.saturating_sub(padding) as usize;
                        if avail == 0 {
                            continue;
                        }
                        let frames = if !pending.is_empty() {
                            avail.min(pending.len())
                        } else if padding == 0 {
                            ((sr / 100) as usize).min(avail)
                        } else {
                            0
                        };
                        if frames == 0 {
                            continue;
                        }
                        if let Ok(ptr) = render.GetBuffer(frames as u32) {
                            let dst = std::slice::from_raw_parts_mut(ptr.cast::<i16>(), frames);
                            for slot in dst.iter_mut() {
                                *slot = pending.pop_front().unwrap_or(0);
                            }
                            let _ = render.ReleaseBuffer(frames as u32, 0);
                        }
                    }
                    let _ = client.Stop();
                }
            })
            .map_err(|e| format!("failed to spawn WASAPI render thread: {e}"))?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(())) => Ok(Self {
                tx: Some(tx),
                stop,
                handle: Some(handle),
            }),
            Ok(Err(err)) => {
                stop.store(true, Ordering::Release);
                drop(tx);
                let _ = handle.join();
                Err(err)
            }
            Err(_) => {
                stop.store(true, Ordering::Release);
                drop(tx);
                let _ = handle.join();
                Err("wasapi_render_init_timeout".to_owned())
            }
        }
    }
}

#[cfg(target_os = "windows")]
impl VirtualMicSink for WindowsWasapiVirtualMicSink {
    fn write_mono_i16(&mut self, samples: &[i16]) {
        if let Some(ref tx) = self.tx {
            let _ = tx.try_send(samples.to_vec());
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsWasapiVirtualMicSink {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.tx.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
struct NoopVirtualMicSink {
    written: usize,
}

#[cfg(test)]
impl VirtualMicSink for NoopVirtualMicSink {
    fn write_mono_i16(&mut self, samples: &[i16]) {
        self.written = self.written.saturating_add(samples.len());
    }
}

struct PlayoutWorker {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl PlayoutWorker {
    fn spawn(
        sample_rate_hz: u32,
        jitter: Arc<Mutex<AdaptiveMicJitterBuffer>>,
        mut sink: Box<dyn VirtualMicSink>,
    ) -> Result<Self, String> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop);
        let frame_samples = (sample_rate_hz / 50).max(160) as usize;
        let period = std::time::Duration::from_millis(20);
        let handle = std::thread::Builder::new()
            .name("kuku-vmic-playout".into())
            .spawn(move || {
                let mut next_tick = Instant::now() + period;
                while !stop_flag.load(Ordering::Acquire) {
                    let frame = {
                        let Ok(mut jb) = jitter.lock() else {
                            break;
                        };
                        jb.pop_frame(frame_samples, Instant::now())
                    };
                    sink.write_mono_i16(&frame);
                    let now = Instant::now();
                    if next_tick > now {
                        let mut remaining = next_tick - now;
                        while remaining > std::time::Duration::from_millis(5) {
                            if stop_flag.load(Ordering::Acquire) {
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            let cur = Instant::now();
                            if next_tick <= cur {
                                remaining = std::time::Duration::ZERO;
                                break;
                            }
                            remaining = next_tick - cur;
                        }
                        if !remaining.is_zero() && !stop_flag.load(Ordering::Acquire) {
                            std::thread::sleep(remaining);
                        }
                        next_tick += period;
                    } else {
                        next_tick = now + period;
                    }
                }
                drop(sink);
            })
            .map_err(|e| format!("failed to spawn mic playout thread: {e}"))?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }

    fn stop_and_join(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for PlayoutWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

type MicUplinkEventItem = (String, bool, bool, Option<String>);

struct MicUplinkInner {
    allow_mic_uplink: bool,
    active: bool,
    muted_by_host: bool,
    controller_session_id: Option<String>,
    controller_name: Option<String>,
    target_id: Option<String>,
    sample_rate_hz: u32,
    mode: MicUplinkMode,
    last_reason: Option<String>,
    jitter: Arc<Mutex<AdaptiveMicJitterBuffer>>,
    opus_decoder: Option<DynamicOpusDecoder>,
    opus_load_failed_rate: Option<u32>,
    playout_worker: Option<PlayoutWorker>,
    owned_active_mirror_name: Option<String>,
    pending_events: HashMap<String, VecDeque<MicUplinkEventItem>>,
    probe: VirtualMicProbe,
}

/// Thread-safe host virtual microphone uplink controller (`docs/29`).
pub struct MicUplinkManager {
    inner: Mutex<MicUplinkInner>,
    has_pending_events: AtomicBool,
}

impl Default for MicUplinkManager {
    fn default() -> Self {
        Self::new(false)
    }
}

impl Drop for MicUplinkManager {
    fn drop(&mut self) {
        let (worker, mirror_name) = if let Ok(g) = self.inner.get_mut() {
            (g.playout_worker.take(), g.owned_active_mirror_name.take())
        } else {
            (None, None)
        };
        if let Some(w) = worker {
            w.stop_and_join();
        }
        if mirror_name.is_some() {
            set_active_mirror_endpoint_name(None);
        }
    }
}

impl MicUplinkManager {
    pub fn new(allow_mic_uplink: bool) -> Self {
        let probe = probe_virtual_mic_backend();
        Self {
            inner: Mutex::new(MicUplinkInner {
                allow_mic_uplink,
                active: false,
                muted_by_host: false,
                controller_session_id: None,
                controller_name: None,
                target_id: None,
                sample_rate_hz: KUKU_VMIC_DEFAULT_SAMPLE_RATE_HZ,
                mode: MicUplinkMode::Continuous,
                last_reason: None,
                jitter: Arc::new(Mutex::new(AdaptiveMicJitterBuffer::new(
                    KUKU_VMIC_DEFAULT_SAMPLE_RATE_HZ,
                ))),
                opus_decoder: None,
                opus_load_failed_rate: None,
                playout_worker: None,
                owned_active_mirror_name: None,
                pending_events: HashMap::new(),
                probe,
            }),
            has_pending_events: AtomicBool::new(false),
        }
    }

    pub fn capabilities(&self) -> (bool, Vec<String>, Vec<u32>) {
        let Ok(g) = self.inner.lock() else {
            return (false, Vec::new(), Vec::new());
        };
        if g.probe.supported {
            (true, g.probe.codecs.clone(), g.probe.sample_rates.clone())
        } else {
            (false, Vec::new(), Vec::new())
        }
    }

    pub fn status_snapshot(&self) -> MicUplinkHostStatus {
        let Ok(g) = self.inner.lock() else {
            return MicUplinkHostStatus::default();
        };
        MicUplinkHostStatus {
            supported: g.probe.supported,
            backend_kind: g.probe.backend_kind.to_owned(),
            device_name: g.probe.device_name.clone(),
            unavailable_reason: g.probe.unavailable_reason.clone(),
            allow_mic_uplink: g.allow_mic_uplink,
            active: g.active,
            muted_by_host: g.muted_by_host,
            controller_session_id: g.controller_session_id.clone(),
            controller_name: g.controller_name.clone(),
            sample_rate_hz: g.sample_rate_hz,
            last_reason: g.last_reason.clone(),
        }
    }

    pub fn set_allow_mic_uplink(&self, allow: bool) {
        let stopped_worker = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            g.allow_mic_uplink = allow;
            if !allow && g.active {
                self.force_stop_locked(&mut g, true, Some("host_policy_disabled".to_owned()))
            } else {
                None
            }
        };
        if let Some(worker) = stopped_worker {
            worker.stop_and_join();
        }
    }

    /// Mutes/cuts any active mic uplink session. Returns `true` only if host mic state changed.
    pub fn host_mute(&self, reason: Option<&str>) -> bool {
        let (changed, stopped_worker) = {
            let Ok(mut g) = self.inner.lock() else {
                return false;
            };
            let why = reason
                .map(str::to_owned)
                .or_else(|| Some("muted_by_host".to_owned()));
            if g.active || g.controller_session_id.is_some() {
                let w = self.force_stop_locked(&mut g, true, why);
                (true, w)
            } else {
                let changed = !g.muted_by_host || g.last_reason != why;
                g.muted_by_host = true;
                g.last_reason = why;
                (changed, None)
            }
        };
        if let Some(worker) = stopped_worker {
            worker.stop_and_join();
        }
        changed
    }

    pub fn on_controller_disconnected(&self, session_id: &str) {
        let stopped_worker = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            g.pending_events.remove(session_id);
            if g.pending_events.is_empty() {
                self.has_pending_events.store(false, Ordering::Release);
            }
            if g.controller_session_id.as_deref() == Some(session_id) {
                self.force_stop_locked(&mut g, false, Some("controller_disconnected".to_owned()))
            } else {
                None
            }
        };
        if let Some(worker) = stopped_worker {
            worker.stop_and_join();
        }
    }

    pub fn poll_state_changed(
        &self,
        session_id: &str,
    ) -> Option<(String, bool, bool, Option<String>)> {
        if !self.has_pending_events.load(Ordering::Acquire) {
            return None;
        }
        let Ok(mut g) = self.inner.lock() else {
            return None;
        };
        let q = g.pending_events.get_mut(session_id)?;
        let ev = q.pop_front();
        if q.is_empty() {
            g.pending_events.remove(session_id);
        }
        if g.pending_events.is_empty() {
            self.has_pending_events.store(false, Ordering::Release);
        }
        ev
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_mic_uplink(
        &self,
        session_id: &str,
        controller_name: &str,
        target_id: &str,
        enabled: bool,
        sample_rate_hz: u32,
        channels: u8,
        mode: MicUplinkMode,
        privacy_shield_active: bool,
    ) -> Result<(bool, bool, Option<String>), String> {
        if !enabled {
            let stopped_worker = {
                let Ok(mut g) = self.inner.lock() else {
                    return Err("mic_uplink_lock_poisoned".to_owned());
                };
                if g.controller_session_id.as_deref() == Some(session_id) || !g.active {
                    self.force_stop_locked(&mut g, false, Some("controller_muted".to_owned()))
                } else {
                    None
                }
            };
            if let Some(worker) = stopped_worker {
                worker.stop_and_join();
            }
            return Ok((false, false, Some("controller_muted".to_owned())));
        }

        let sr = if sample_rate_hz == 16_000 { 16_000 } else { 48_000 };
        let (need_new_sink, prev_worker, device_name) = {
            let Ok(mut g) = self.inner.lock() else {
                return Err("mic_uplink_lock_poisoned".to_owned());
            };
            if channels != 1 {
                return Ok((false, true, Some("mono_required".to_owned())));
            }
            if !g.allow_mic_uplink {
                return Ok((false, true, Some("host_policy_disabled".to_owned())));
            }
            if privacy_shield_active {
                return Ok((false, true, Some("privacy_shield".to_owned())));
            }
            if !g.probe.supported {
                return Ok((
                    false,
                    true,
                    g.probe
                        .unavailable_reason
                        .clone()
                        .or_else(|| Some("unsupported".to_owned())),
                ));
            }
            let takeover_worker = if g.controller_session_id.as_deref() != Some(session_id) && g.active
            {
                self.force_stop_locked(
                    &mut g,
                    true,
                    Some("taken_over_by_another_controller".to_owned()),
                )
            } else {
                None
            };
            let need_new = g.playout_worker.is_none() || g.sample_rate_hz != sr;
            let old_worker = if need_new {
                takeover_worker.or_else(|| g.playout_worker.take())
            } else {
                takeover_worker
            };
            (need_new, old_worker, g.probe.device_name.clone())
        };

        // Stop any replaced sink/worker outside the lock before opening a new platform sink.
        if let Some(worker) = prev_worker {
            worker.stop_and_join();
        }

        let new_worker_bundle = if need_new_sink {
            // Open platform sink and spawn paced 20 ms playout thread outside `self.inner` lock.
            let sink = Self::open_platform_sink(sr)?;
            let new_jitter = Arc::new(Mutex::new(AdaptiveMicJitterBuffer::new(sr)));
            let worker = PlayoutWorker::spawn(sr, Arc::clone(&new_jitter), sink)?;
            Some((worker, new_jitter))
        } else {
            None
        };

        let (discarded_worker, commit_res) = {
            let Ok(mut g) = self.inner.lock() else {
                return Err("mic_uplink_lock_poisoned".to_owned());
            };
            if !g.allow_mic_uplink {
                let w = new_worker_bundle.map(|(w, _)| w);
                (w, Ok((false, true, Some("host_policy_disabled".to_owned()))))
            } else if !g.probe.supported {
                let w = new_worker_bundle.map(|(w, _)| w);
                (
                    w,
                    Ok((
                        false,
                        true,
                        g.probe
                            .unavailable_reason
                            .clone()
                            .or_else(|| Some("unsupported".to_owned())),
                    )),
                )
            } else {
                let mut old_worker = None;
                if let Some((worker, new_jitter)) = new_worker_bundle {
                    old_worker = g.playout_worker.replace(worker);
                    g.jitter = new_jitter;
                    g.opus_decoder = None;
                    g.opus_load_failed_rate = None;
                    let mirror_name = device_name.or_else(|| g.probe.device_name.clone());
                    set_active_mirror_endpoint_name(mirror_name.clone());
                    g.owned_active_mirror_name = mirror_name;
                } else if let Ok(mut jb) = g.jitter.lock() {
                    jb.clear();
                }
                g.active = true;
                g.muted_by_host = false;
                g.controller_session_id = Some(session_id.to_owned());
                g.controller_name = Some(controller_name.to_owned());
                g.target_id = Some(target_id.to_owned());
                g.sample_rate_hz = sr;
                g.mode = mode;
                g.last_reason = None;
                (old_worker, Ok((true, false, None)))
            }
        };
        if let Some(worker) = discarded_worker {
            worker.stop_and_join();
        }
        commit_res
    }

    pub fn ingest_frame(&self, session_id: &str, _target_id: &str, frame: &[u8]) {
        let Ok(hdr) = AudioUplinkHeader::decode(frame) else {
            return;
        };
        let payload = &frame[kuku_proto::AUDIO_UPLINK_HEADER_LEN
            ..kuku_proto::AUDIO_UPLINK_HEADER_LEN + usize::from(hdr.payload_len)];

        let (jitter_arc, pcm) = {
            let Ok(mut g) = self.inner.lock() else {
                return;
            };
            if !g.active
                || !g.allow_mic_uplink
                || g.controller_session_id.as_deref() != Some(session_id)
            {
                return;
            }
            let decoded = if hdr.codec == AUDIO_CODEC_OPUS_MONO {
                let expected = usize::from(hdr.samples_per_channel);
                let norm_sr = normalize_opus_sample_rate(hdr.sample_rate_hz);
                if g.opus_decoder
                    .as_ref()
                    .is_none_or(|d| d.sample_rate_hz != norm_sr)
                    && g.opus_load_failed_rate != Some(norm_sr)
                {
                    match DynamicOpusDecoder::try_load(norm_sr) {
                        Some(dec) => {
                            g.opus_decoder = Some(dec);
                            g.opus_load_failed_rate = None;
                        }
                        None => {
                            g.opus_decoder = None;
                            g.opus_load_failed_rate = Some(norm_sr);
                        }
                    }
                }
                match g.opus_decoder.as_mut().and_then(|d| d.decode(payload, expected)) {
                    Some(p) => p,
                    None => return,
                }
            } else {
                match decode_audio_uplink_frame_to_mono_i16(frame) {
                    Ok((_, p)) => p,
                    Err(_) => return,
                }
            };
            (Arc::clone(&g.jitter), decoded)
        };

        if let Ok(mut jb) = jitter_arc.lock() {
            jb.push(hdr.seq, pcm, Instant::now());
        }
    }

    fn force_stop_locked(
        &self,
        g: &mut MicUplinkInner,
        muted_by_host: bool,
        reason: Option<String>,
    ) -> Option<PlayoutWorker> {
        let prev_sid = g.controller_session_id.take();
        let prev_tid = g.target_id.take().unwrap_or_else(|| "primary".to_owned());
        g.controller_name = None;
        g.active = false;
        g.muted_by_host = muted_by_host;
        g.last_reason = reason.clone();
        if let Ok(mut jb) = g.jitter.lock() {
            jb.clear();
        }
        let worker = g.playout_worker.take();
        if g.owned_active_mirror_name.take().is_some() {
            set_active_mirror_endpoint_name(None);
        }
        if let Some(sid) = prev_sid {
            g.pending_events
                .entry(sid)
                .or_default()
                .push_back((prev_tid, false, muted_by_host, reason));
            self.has_pending_events.store(true, Ordering::Release);
        }
        worker
    }

    #[cfg(target_os = "linux")]
    fn open_platform_sink(sample_rate_hz: u32) -> Result<Box<dyn VirtualMicSink>, String> {
        LinuxPactlVirtualMicSink::start(sample_rate_hz).map(|s| Box::new(s) as Box<dyn VirtualMicSink>)
    }

    #[cfg(target_os = "windows")]
    fn open_platform_sink(sample_rate_hz: u32) -> Result<Box<dyn VirtualMicSink>, String> {
        WindowsWasapiVirtualMicSink::start(sample_rate_hz)
            .map(|s| Box::new(s) as Box<dyn VirtualMicSink>)
    }

    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    fn open_platform_sink(_sample_rate_hz: u32) -> Result<Box<dyn VirtualMicSink>, String> {
        Err("virtual_mic_backend_unavailable".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuku_proto::ImaAdpcmMonoEncoder;
    use std::time::Duration;

    #[test]
    fn virtual_mic_mirror_endpoint_detection_blocks_feedback_loops() {
        assert!(is_virtual_mic_mirror_endpoint_name("KuKu Virtual Mic"));
        assert!(is_virtual_mic_mirror_endpoint_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(is_virtual_mic_mirror_endpoint_name("BlackHole 2ch"));
        assert!(is_virtual_mic_mirror_endpoint_name("kuku_remote_vmic_sink"));
        assert!(!is_virtual_mic_mirror_endpoint_name("Speakers (Realtek High Definition Audio)"));
        assert!(!is_virtual_mic_mirror_endpoint_name("MacBook Pro Speakers"));

        // KuKu-owned endpoints are always excluded; 3rd-party cables only when active.
        set_active_mirror_endpoint_name(None);
        assert!(should_exclude_loopback_endpoint_name("KuKu Virtual Mic"));
        assert!(should_exclude_loopback_endpoint_name("kuku_remote_vmic_sink"));
        assert!(!should_exclude_loopback_endpoint_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!should_exclude_loopback_endpoint_name("BlackHole 2ch"));

        set_active_mirror_endpoint_name(Some("CABLE Input (VB-Audio Virtual Cable)".to_owned()));
        assert!(should_exclude_loopback_endpoint_name("CABLE Input (VB-Audio Virtual Cable)"));
        assert!(!should_exclude_loopback_endpoint_name("BlackHole 2ch"));
        set_active_mirror_endpoint_name(None);
    }

    #[test]
    fn jitter_buffer_orders_packets_ignores_dtx_gap_and_fades_to_zero_after_drought() {
        let mut jb = AdaptiveMicJitterBuffer::new(16_000);
        let t0 = Instant::now();
        let initial_delay = jb.target_delay_ms();
        // Push packets 1, 2, 3 (320 samples = 20ms each) out of order
        jb.push(2, vec![12_000i16; 320], t0);
        jb.push(1, vec![10_000i16; 320], t0 + Duration::from_millis(20));
        jb.push(3, vec![14_000i16; 320], t0 + Duration::from_millis(40));

        let f1 = jb.pop_frame(320, t0 + Duration::from_millis(40));
        assert_eq!(f1[0], 10_000);
        let f2 = jb.pop_frame(320, t0 + Duration::from_millis(60));
        assert_eq!(f2[0], 12_000);
        let f3 = jb.pop_frame(320, t0 + Duration::from_millis(80));
        assert_eq!(f3[0], 14_000);

        // After > 120ms drought, fade-to-zero must smoothly decay from 14000 toward 0
        let faded = jb.pop_frame(320, t0 + Duration::from_millis(250));
        assert!(faded[0] > 0 && faded[0] <= 14_000);
        assert_eq!(*faded.last().unwrap(), 0);
        assert!(jb.next_seq.is_none());

        // DTX restart gap > 250ms must NOT bump target_delay_ms
        let delay_before_dtx = jb.target_delay_ms();
        jb.push(4, vec![5_000i16; 320], t0 + Duration::from_millis(900));
        assert_eq!(jb.target_delay_ms(), delay_before_dtx);
        assert!(initial_delay >= MIC_JITTER_MIN_TARGET_MS);
    }

    #[test]
    fn manager_enforces_host_policy_privacy_shield_and_emits_cutoff_event() {
        let mgr = MicUplinkManager::new(false);
        let denied = mgr
            .set_mic_uplink(
                "sess-1",
                "Alice Mac",
                "display-0",
                true,
                16_000,
                1,
                MicUplinkMode::Continuous,
                false,
            )
            .unwrap();
        assert_eq!(denied, (false, true, Some("host_policy_disabled".to_owned())));

        // Enable policy + inject fake sink worker to test active ingestion & privacy-shield cutoff
        mgr.set_allow_mic_uplink(true);
        {
            let mut g = mgr.inner.lock().unwrap();
            let jitter = Arc::new(Mutex::new(AdaptiveMicJitterBuffer::new(16_000)));
            let worker = PlayoutWorker::spawn(
                16_000,
                Arc::clone(&jitter),
                Box::new(NoopVirtualMicSink { written: 0 }),
            )
            .expect("spawn noop playout worker");
            g.probe.supported = true;
            g.active = true;
            g.sample_rate_hz = 16_000;
            g.controller_session_id = Some("sess-1".to_owned());
            g.controller_name = Some("Alice Mac".to_owned());
            g.target_id = Some("display-0".to_owned());
            g.jitter = jitter;
            g.playout_worker = Some(worker);
        }

        let mut enc = ImaAdpcmMonoEncoder::new(16_000);
        let wave: Vec<i16> = (0..320).map(|i| ((i % 16) * 800) as i16).collect();
        let pkt = enc.encode_frame(&wave).unwrap();
        mgr.ingest_frame("sess-1", "display-0", &pkt);

        // Host privacy shield forces immediate mute & emits MicUplinkStateChanged payload
        assert!(mgr.host_mute(Some("privacy_shield")));
        // Second identical mute call must report no state transition
        assert!(!mgr.host_mute(Some("privacy_shield")));
        let st = mgr.status_snapshot();
        assert!(!st.active);
        assert!(st.muted_by_host);
        assert_eq!(st.last_reason.as_deref(), Some("privacy_shield"));

        let ev = mgr
            .poll_state_changed("sess-1")
            .expect("cutoff event must be queued");
        assert_eq!(ev.0, "display-0");
        assert!(!ev.1);
        assert!(ev.2);
        assert_eq!(ev.3.as_deref(), Some("privacy_shield"));
        assert!(mgr.poll_state_changed("sess-1").is_none());
    }

    #[test]
    fn ingest_frame_enforces_session_binding_policy_cutoff_and_survives_monitor_switch() {
        let mgr = MicUplinkManager::new(true);
        let jitter = Arc::new(Mutex::new(AdaptiveMicJitterBuffer::new(16_000)));
        {
            let mut g = mgr.inner.lock().unwrap();
            g.probe.supported = true;
            g.active = true;
            g.sample_rate_hz = 16_000;
            g.controller_session_id = Some("sess-owner".to_owned());
            g.target_id = Some("display-0".to_owned());
            g.jitter = Arc::clone(&jitter);
        }

        let mut enc = ImaAdpcmMonoEncoder::new(16_000);
        let wave: Vec<i16> = (0..320).map(|i| ((i % 12) * 900) as i16).collect();
        let pkt = enc.encode_frame(&wave).unwrap();

        // Wrong session and truncated packet must be dropped.
        mgr.ingest_frame("sess-intruder", "display-0", &pkt);
        mgr.ingest_frame("sess-owner", "display-0", &pkt[..8]);
        assert_eq!(jitter.lock().unwrap().buffered_packets(), 0);

        // Authorized session succeeds even across monitor target switches ("display-1").
        mgr.ingest_frame("sess-owner", "display-1", &pkt);
        assert_eq!(jitter.lock().unwrap().buffered_packets(), 1);

        // Once muted/stopped by host, further frames from the same session are dropped.
        assert!(mgr.host_mute(Some("user_stopped")));
        let pkt2 = enc.encode_frame(&wave).unwrap();
        mgr.ingest_frame("sess-owner", "display-0", &pkt2);
        assert_eq!(jitter.lock().unwrap().buffered_packets(), 0);
    }
}
