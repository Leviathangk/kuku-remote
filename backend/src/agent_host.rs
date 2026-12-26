use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};

use kuku_proto::{
    CursorShapeSync, DEFAULT_DISCOVERY_UDP_PORT, KnownUserPaths, KrpInputPacket,
    LanDiscoveryBeacon, McpTargetCapabilities, PortMappingTargetCapabilities, RemoteAppEntry,
    RemoteFileEntry, RemoteNodeKind, RemoteSystemTelemetry, RemoteTargetSummary,
    TargetCapabilities, TerminalTargetCapabilities, VideoFrameCodec, account_hint_for_user,
};
use kuku_remote::{
    HostIdentityKeypair, PtySessionManager, RemoteHostBackend, collect_host_system_telemetry,
    detect_local_lan_ips, now_epoch_ms, spawn_krp_host_server, spawn_lan_discovery_responder,
};
use tokio::sync::watch;

use crate::{ActiveControllerSessionView, AgentHostStatusView, PendingControlApprovalView};
use crate::desktop_host::{self, DesktopInputState, DesktopMonitorInfo};

const DYNAMIC_TOKEN_TTL_MS: u64 = 5 * 60 * 1000;
const KICKED_RECONNECT_COOLDOWN_MS: u64 = 5_000;

pub use crate::mobile_policy::{
    is_mobile_platform, is_mobile_self_account_only_enforced,
    is_mobile_self_account_only_for_platform,
};
#[cfg(test)]
use crate::mobile_policy::{
    evaluate_mobile_self_account_only, expected_official_mobile_app_id,
    is_exact_official_mobile_runtime_package,
};

fn default_true() -> bool {
    true
}

fn default_linux_close_portal_on_idle_false() -> bool {
    false
}

fn default_port_mapping_scope() -> String {
    "routable".to_owned()
}

fn normalize_port_mapping_scope_lossy(raw: &str) -> String {
    match raw.trim() {
        "lan_private_only" => "lan_private_only".to_owned(),
        "loopback_only" => "loopback_only".to_owned(),
        "disabled" => "disabled".to_owned(),
        _ => "routable".to_owned(),
    }
}

pub const UNSIGNED_LAN_ANTIFRAUD_SCOPE: &str = "__local_unsigned_lan__";

pub fn default_guard_banner_mode() -> String {
    "lan_silent".to_owned()
}

pub fn normalize_guard_banner_mode(raw: &str) -> String {
    match raw.trim() {
        "always_show" => "always_show".to_owned(),
        "always_silent" => "always_silent".to_owned(),
        _ => "lan_silent".to_owned(),
    }
}

pub fn default_mobile_guard_overlay_mode() -> String {
    "expanded".to_owned()
}

pub fn normalize_mobile_guard_overlay_mode(raw: &str) -> String {
    match raw.trim() {
        "collapsed" => "collapsed".to_owned(),
        "keep_alive_mini" => "keep_alive_mini".to_owned(),
        _ => "expanded".to_owned(),
    }
}

fn collect_clean_local_lan_ips(allow_overlay: bool) -> Vec<String> {
    let mut out = Vec::new();
    for raw in detect_local_lan_ips(0) {
        let ip_opt = raw
            .parse::<std::net::SocketAddr>()
            .map(|sa| sa.ip())
            .ok()
            .or_else(|| raw.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok());
        if let Some(ip) = ip_opt
            && !ip.is_loopback()
            && !ip.is_unspecified()
            && kuku_remote::is_lan_only_allowed_ip_with_policy(ip, allow_overlay)
        {
            let s = ip.to_string();
            if !out.contains(&s) {
                out.push(s);
            }
        }
    }
    out
}

fn default_host_filesystem_scope() -> String {
    if cfg!(any(target_os = "android", target_os = "ios")) {
        "sandbox_shared".to_owned()
    } else {
        "full_filesystem".to_owned()
    }
}

fn normalize_host_filesystem_scope(raw: &str, os_platform: &str) -> String {
    match raw.trim() {
        "sandbox_shared" => "sandbox_shared".to_owned(),
        "user_home" => "user_home".to_owned(),
        "full_filesystem" => "full_filesystem".to_owned(),
        _ => {
            if matches!(os_platform, "android" | "ios")
                || cfg!(any(target_os = "android", target_os = "ios"))
            {
                "sandbox_shared".to_owned()
            } else {
                "full_filesystem".to_owned()
            }
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PersistedHostSecuritySettings {
    #[serde(default)]
    pub custom_device_name: Option<String>,
    #[serde(default)]
    pub security_pin: Option<String>,
    #[serde(default = "default_true")]
    pub dynamic_token_enabled: bool,
    #[serde(default = "default_true")]
    pub manual_approval_enabled: bool,
    #[serde(default)]
    pub require_verify_for_same_account: bool,
    #[serde(default)]
    pub hosting_remembered: bool,
    #[serde(default = "default_true")]
    pub remember_hosting_state: bool,
    #[serde(default = "default_true")]
    pub close_to_tray: bool,
    #[serde(default = "default_true")]
    pub silent_autostart: bool,
    #[serde(default = "default_true")]
    pub headless_virtual_display: bool,
    #[serde(default)]
    pub linux_prefer_drm_capture: bool,
    #[serde(default = "default_linux_close_portal_on_idle_false")]
    pub linux_close_portal_on_idle: bool,
    #[serde(default)]
    pub migrated_linux_portal_idle_keep_open: bool,
    #[serde(default = "default_true")]
    pub allow_remote_terminal: bool,
    #[serde(default)]
    pub allow_guest_power_control: bool,
    #[serde(default = "default_host_filesystem_scope")]
    pub filesystem_scope: String,
    #[serde(default)]
    pub filesystem_scope_explicit: bool,
    #[serde(default)]
    pub mcp_allowed: bool,
    #[serde(default = "default_true")]
    pub mcp_allow_terminal_exec: bool,
    #[serde(default = "default_true")]
    pub mcp_allow_file_read: bool,
    #[serde(default)]
    pub mcp_allow_file_write: bool,
    #[serde(default)]
    pub mcp_allow_screen_capture: bool,
    #[serde(default)]
    pub mcp_allow_gui_input: bool,
    #[serde(default)]
    pub lan_only_mode: bool,
    #[serde(default = "default_true")]
    pub lan_allow_overlay_mesh: bool,
    #[serde(default = "default_guard_banner_mode")]
    pub guard_banner_mode: String,
    #[serde(default = "default_mobile_guard_overlay_mode")]
    pub mobile_guard_overlay_mode: String,
    #[serde(default)]
    pub mobile_antifraud_acked_user_id: Option<String>,
    #[serde(default)]
    pub mobile_antifraud_acked_at_ms: u64,
    #[serde(default = "default_true")]
    pub allow_port_mapping: bool,
    #[serde(default = "default_port_mapping_scope")]
    pub port_mapping_scope: String,
    #[serde(default)]
    pub custom_p2p_port: u16,
    #[serde(default)]
    pub external_wan_host: Option<String>,
    #[serde(default)]
    pub external_wan_port: u16,
    #[serde(default = "default_true")]
    pub enable_local_upnp: bool,
    #[serde(default)]
    pub require_piv_hardware_controller: bool,
    #[serde(default)]
    pub wol_enabled: bool,
    #[serde(default)]
    pub wol_selected_macs: Vec<String>,
    #[serde(default)]
    pub wol_broadcast_addrs: Vec<String>,
    #[serde(default)]
    pub wol_bios_confirmed: bool,
    #[serde(default)]
    pub wol_verified_at_ms: u64,
    #[serde(default)]
    pub wol_verified_macs: Vec<String>,
    #[serde(default)]
    pub wol_verified_os_ready: bool,
    #[serde(default)]
    pub agent_only_mode_enabled: bool,
    #[serde(default = "default_true")]
    pub sensitive_app_privacy_shield: bool,
    /// Host security toggle controlling whether remote controllers may inject voice into the
    /// local virtual microphone (`docs/29` §2.1, defaults to `false`).
    #[serde(default)]
    pub allow_mic_uplink: bool,
    /// Per-host local Authenticator TOTP connection verification mode (`docs/32` §3).
    #[serde(default)]
    pub host_totp_mode: kuku_proto::HostTotpMode,
    /// When `true`, trusted Ed25519 controllers must still verify TOTP on every new connection.
    #[serde(default)]
    pub require_totp_for_trusted: bool,
    /// When `true`, PIV-authenticated controllers must still verify TOTP when host TOTP is enabled.
    #[serde(default)]
    pub require_totp_even_with_piv: bool,
    /// When `true`, same-account controllers must still verify TOTP on every new connection.
    #[serde(default)]
    pub require_totp_for_same_account: bool,
    /// Host policy toggle controlling whether controllers may enable experimental KuKu-GFX v1 (`docs/34` §2.1).
    #[serde(default = "default_true")]
    pub allow_host_hybrid_gfx: bool,
    /// Preferred Windows host video encoder backend & stable GPU adapter fingerprint (`docs/37` §4.2).
    #[serde(default)]
    pub video_encoder_preference: kuku_remote::win_enc::HostVideoEncoderPreference,
}

#[derive(Debug, Clone, Default)]
struct HostWolConfigState {
    enabled: bool,
    selected_macs: Vec<String>,
    broadcast_addrs: Vec<String>,
    bios_confirmed: bool,
    verified_at_ms: u64,
    verified_macs: Vec<String>,
    verified_os_ready: bool,
}

impl HostWolConfigState {
    fn from_persisted(sec: &PersistedHostSecuritySettings) -> Self {
        let selected_macs = kuku_proto::cloud::normalize_wol_mac_list(&sec.wol_selected_macs);
        let broadcast_addrs =
            kuku_proto::cloud::normalize_wol_broadcast_addrs(&sec.wol_broadcast_addrs);
        let verified_macs = kuku_proto::cloud::normalize_wol_mac_list(&sec.wol_verified_macs);
        let verified_ok = sec.wol_verified_at_ms > 0
            && sec.wol_verified_os_ready
            && !selected_macs.is_empty()
            && verified_macs == selected_macs;
        let active = sec.wol_enabled && sec.wol_bios_confirmed && verified_ok;
        Self {
            enabled: active,
            selected_macs,
            broadcast_addrs,
            bios_confirmed: sec.wol_bios_confirmed,
            verified_at_ms: if verified_ok { sec.wol_verified_at_ms } else { 0 },
            verified_macs: if verified_ok { verified_macs } else { Vec::new() },
            verified_os_ready: verified_ok,
        }
    }

    fn is_ready_to_enable(&self, macs: &[String], bios_confirmed: bool) -> Result<(), String> {
        if cfg!(any(target_os = "android", target_os = "ios")) {
            return Err(
                "Wake-on-LAN host mode is only supported on Windows, macOS, and Linux.".into(),
            );
        }
        if macs.is_empty() {
            return Err("wol_macs_required: select at least one physical network adapter".into());
        }
        if self.verified_at_ms == 0 || !self.verified_os_ready || self.verified_macs != macs {
            return Err(
                "wol_verification_required: run and pass the availability verification test for the selected network adapter(s) first"
                    .into(),
            );
        }
        if !bios_confirmed {
            return Err(
                "wol_bios_confirm_required: confirm BIOS/UEFI & AC power readiness first".into(),
            );
        }
        Ok(())
    }

    fn registration_tuple(&self) -> (bool, Vec<String>, Vec<String>) {
        if self.enabled
            && self.bios_confirmed
            && self.verified_at_ms > 0
            && self.verified_os_ready
            && !self.selected_macs.is_empty()
            && self.verified_macs == self.selected_macs
        {
            (
                true,
                self.selected_macs.clone(),
                self.broadcast_addrs.clone(),
            )
        } else {
            (false, Vec::new(), Vec::new())
        }
    }
}

impl Default for PersistedHostSecuritySettings {
    fn default() -> Self {
        Self {
            custom_device_name: None,
            security_pin: None,
            dynamic_token_enabled: true,
            manual_approval_enabled: true,
            require_verify_for_same_account: false,
            hosting_remembered: false,
            remember_hosting_state: true,
            close_to_tray: true,
            silent_autostart: true,
            headless_virtual_display: true,
            linux_prefer_drm_capture: false,
            linux_close_portal_on_idle: false,
            migrated_linux_portal_idle_keep_open: true,
            allow_remote_terminal: true,
            allow_guest_power_control: false,
            filesystem_scope: default_host_filesystem_scope(),
            filesystem_scope_explicit: false,
            mcp_allowed: false,
            mcp_allow_terminal_exec: true,
            mcp_allow_file_read: true,
            mcp_allow_file_write: false,
            mcp_allow_screen_capture: false,
            mcp_allow_gui_input: false,
            lan_only_mode: false,
            lan_allow_overlay_mesh: true,
            guard_banner_mode: default_guard_banner_mode(),
            mobile_guard_overlay_mode: default_mobile_guard_overlay_mode(),
            mobile_antifraud_acked_user_id: None,
            mobile_antifraud_acked_at_ms: 0,
            allow_port_mapping: true,
            port_mapping_scope: default_port_mapping_scope(),
            custom_p2p_port: 0,
            external_wan_host: None,
            external_wan_port: 0,
            enable_local_upnp: true,
            require_piv_hardware_controller: false,
            wol_enabled: false,
            wol_selected_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            wol_bios_confirmed: false,
            wol_verified_at_ms: 0,
            wol_verified_macs: Vec::new(),
            wol_verified_os_ready: false,
            agent_only_mode_enabled: false,
            sensitive_app_privacy_shield: true,
            allow_mic_uplink: false,
            host_totp_mode: kuku_proto::HostTotpMode::Off,
            require_totp_for_trusted: false,
            require_totp_even_with_piv: false,
            require_totp_for_same_account: false,
            allow_host_hybrid_gfx: true,
            video_encoder_preference: kuku_remote::win_enc::HostVideoEncoderPreference::default(),
        }
    }
}

#[derive(Debug, Clone)]
struct DynamicTokenState {
    current_token: String,
    expires_at_ms: u64,
    prev_token: Option<String>,
    prev_grace_until_ms: u64,
}

impl DynamicTokenState {
    fn generate_random_code() -> String {
        use rand::Rng;
        const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
        let mut rng = rand::rng();
        let mut out = String::with_capacity(8);
        for _ in 0..8 {
            let idx = rng.random_range(0..ALPHABET.len());
            out.push(ALPHABET[idx] as char);
        }
        out
    }

    fn new_fresh(now_ms: u64) -> Self {
        Self {
            current_token: Self::generate_random_code(),
            expires_at_ms: now_ms + DYNAMIC_TOKEN_TTL_MS,
            prev_token: None,
            prev_grace_until_ms: 0,
        }
    }

    fn ensure_current(&mut self, now_ms: u64) {
        if now_ms >= self.expires_at_ms || self.current_token.is_empty() {
            let old = std::mem::replace(&mut self.current_token, Self::generate_random_code());
            if !old.is_empty() {
                self.prev_token = Some(old);
                self.prev_grace_until_ms = now_ms + 15_000;
            }
            self.expires_at_ms = now_ms + DYNAMIC_TOKEN_TTL_MS;
        }
    }

    fn rotate_now(&mut self, now_ms: u64) {
        self.current_token = Self::generate_random_code();
        self.expires_at_ms = now_ms + DYNAMIC_TOKEN_TTL_MS;
        self.prev_token = None;
        self.prev_grace_until_ms = 0;
    }

    fn matches(&mut self, given: &str, now_ms: u64) -> bool {
        self.ensure_current(now_ms);
        let normalized: String = given
            .trim()
            .chars()
            .filter(|c| *c != '-' && !c.is_whitespace())
            .map(|c| c.to_ascii_uppercase())
            .collect();
        if normalized.is_empty() {
            return false;
        }
        if normalized == self.current_token {
            return true;
        }
        if now_ms <= self.prev_grace_until_ms
            && let Some(ref prev) = self.prev_token
                && &normalized == prev {
                    return true;
                }
        false
    }
}

struct PendingApprovalSlot {
    view: PendingControlApprovalView,
    tx: tokio::sync::oneshot::Sender<bool>,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn kuku_macos_preflight_screen_capture() -> i32;
}

#[cfg(target_os = "ios")]
#[allow(dead_code)]
unsafe extern "C" {
    fn kuku_ios_is_screen_capture_available() -> i32;
    fn kuku_ios_is_capturing() -> i32;
    fn kuku_ios_latest_capture_seq() -> u32;
    fn kuku_ios_start_screen_capture() -> i32;
    fn kuku_ios_stop_screen_capture();
    fn kuku_ios_request_keyframe();
    fn kuku_ios_set_video_stream_hints(bitrate_bps: u32, max_fps: u32, prefer_hevc: i32);
    fn kuku_ios_latest_video_seq() -> u32;
    fn kuku_ios_take_video_frame(
        after_seq: u32,
        out_w: *mut u32,
        out_h: *mut u32,
        out_seq: *mut u32,
        out_rotation_deg: *mut u16,
        out_is_keyframe: *mut u8,
        out_is_hevc: *mut u8,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> i32;
    fn kuku_ios_take_rgba_frame(
        after_seq: u32,
        out_w: *mut u32,
        out_h: *mut u32,
        out_seq: *mut u32,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> i32;
    fn kuku_ios_free_buf(ptr: *mut u8);
    fn kuku_ios_set_background_host_keepalive(enabled: i32);
}

#[derive(Debug, Clone)]
struct QueuedH264Unit {
    width: u32,
    height: u32,
    seq: u32,
    rotation_deg: u16,
    keyframe: bool,
    is_hevc: bool,
    annex_b: Arc<Vec<u8>>,
}

const HANDOFF_LEASE_TTL_MS: u64 = 15_000;
const HANDOFF_RESUME_FILE: &str = "handoff_resume.json";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SessionHandoffMeta {
    session_id: String,
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    controller_pubkey_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_user_id: Option<String>,
    #[serde(default)]
    monitor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stream_quality: Option<kuku_proto::StreamQualityPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_fps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_capture: Option<bool>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct ArmedHandoffLease {
    handoff_token: String,
    session_id: String,
    client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    controller_pubkey_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    account_user_id: Option<String>,
    #[serde(default)]
    monitor_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stream_quality: Option<kuku_proto::StreamQualityPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    max_fps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_capture: Option<bool>,
    issued_at_ms: u64,
    expires_at_ms: u64,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct HandoffResumePayload {
    new_version: String,
    issued_at_ms: u64,
    expires_at_ms: u64,
    leases: Vec<ArmedHandoffLease>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct SealedHandoffResumeFile {
    version: u32,
    sealed_payload: String,
}

fn constant_time_str_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Cross-platform `RemoteHostBackend` for `apps/kuku-remote` (`flavor-agent` & `flavor-full`).
///
/// Hosts a physical Android phone (for Android-to-Android direct mutual control and Apple
/// `macOS`/`iOS`-to-Android control) on KRP v1 with:
/// - Hardware `MediaCodec` H.264 Annex-B streaming (`latest_h264_frame`) + automatic RGBA fallback,
/// - Strict same-account binding (`bound_account_user_id`),
/// - Full Accessibility touch/nav/volume/wake/lock/clipboard/app-launch + shared storage files,
/// - Explicit anti-spy kill switch (`emergency_stop`) that immediately shuts down active KRP
///   listeners, drops blackout mode, and suppresses outbound frames/input until re-armed.
#[cfg(test)]
static LINUX_PORTAL_IDLE_TEST_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());
#[cfg(test)]
static HYBRID_GFX_POLICY_TEST_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());
#[cfg(test)]
static WIN_ENCODER_PREF_TEST_LOCK: std::sync::RwLock<()> = std::sync::RwLock::new(());

pub struct LocalAgentHostBackend {
    host_id: String,
    host_name: RwLock<String>,
    os_platform: String,
    host_data_dir: PathBuf,
    staging_dir: PathBuf,
    security_config_file: PathBuf,
    bound_user_id: RwLock<Option<String>>,
    security_pin: RwLock<Option<String>>,
    dynamic_token_enabled: AtomicBool,
    dynamic_token_state: Mutex<DynamicTokenState>,
    manual_approval_enabled: AtomicBool,
    require_verify_for_same_account: AtomicBool,
    agent_only_mode_enabled: AtomicBool,
    lan_only_mode: AtomicBool,
    lan_allow_overlay_mesh: AtomicBool,
    guard_banner_mode: RwLock<String>,
    mobile_guard_overlay_mode: RwLock<String>,
    sensitive_app_privacy_shield: AtomicBool,
    allow_mic_uplink: AtomicBool,
    allow_host_hybrid_gfx: AtomicBool,
    video_encoder_preference: RwLock<kuku_remote::win_enc::HostVideoEncoderPreference>,
    #[cfg(target_os = "macos")]
    #[allow(clippy::type_complexity)]
    lazy_idle_rgba_cache: Mutex<Option<(String, u32, u32, u32, Arc<Vec<u8>>)>>,
    mic_uplink: crate::mic_uplink::MicUplinkManager,
    mobile_antifraud_acked_user_id: RwLock<Option<String>>,
    mobile_antifraud_acked_at_ms: AtomicU64,
    self_hosted_enforced: AtomicBool,
    trusted_controllers: RwLock<kuku_remote::TrustedControllerVault>,
    pending_approvals: Mutex<Vec<PendingApprovalSlot>>,
    hosting_remembered: AtomicBool,
    remember_hosting_state: AtomicBool,
    close_to_tray: AtomicBool,
    silent_autostart: AtomicBool,
    headless_virtual_display: AtomicBool,
    linux_prefer_drm_capture: AtomicBool,
    linux_close_portal_on_idle: AtomicBool,
    allow_remote_terminal: AtomicBool,
    allow_guest_power_control: AtomicBool,
    filesystem_scope: RwLock<String>,
    filesystem_scope_explicit: AtomicBool,
    mcp_allowed: AtomicBool,
    mcp_allow_terminal_exec: AtomicBool,
    mcp_allow_file_read: AtomicBool,
    mcp_allow_file_write: AtomicBool,
    mcp_allow_screen_capture: AtomicBool,
    mcp_allow_gui_input: AtomicBool,
    allow_port_mapping: AtomicBool,
    port_mapping_scope: RwLock<String>,
    active_port_mapping_streams: AtomicU32,
    custom_p2p_port: AtomicU16,
    external_wan_host: RwLock<Option<String>>,
    external_wan_port: AtomicU16,
    enable_local_upnp: AtomicBool,
    require_piv_hardware_controller: AtomicBool,
    host_totp_vault: kuku_remote::HostTotpVault,
    host_totp_mode: RwLock<kuku_proto::HostTotpMode>,
    require_totp_for_trusted: AtomicBool,
    require_totp_even_with_piv: AtomicBool,
    require_totp_for_same_account: AtomicBool,
    wol_config: RwLock<HostWolConfigState>,
    targets_policy_epoch: AtomicU64,
    host_identity_key: Option<HostIdentityKeypair>,
    pty_mgr: PtySessionManager,
    held_hid_keys: Mutex<std::collections::BTreeSet<u16>>,
    last_desktop_input_ms: AtomicU64,
    session_kick_epoch: AtomicU64,
    kick_notify: Arc<tokio::sync::Notify>,
    last_kick_notice: RwLock<(String, String)>,
    kicked_client_cooldowns: Mutex<HashMap<String, u64>>,
    targeted_kicked_sessions: RwLock<HashMap<String, (String, String)>>,
    revoked_peer_devices: RwLock<HashMap<String, u64>>,
    active_controllers: RwLock<Vec<ActiveControllerSessionView>>,
    #[allow(clippy::type_complexity)]
    active_outbound_client_checker: RwLock<Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>>,
    session_virtual_displays: RwLock<HashMap<String, Vec<String>>>,
    session_lock_on_disconnect: Mutex<HashSet<String>>,
    #[cfg(test)]
    test_disconnect_lock_count: AtomicU64,
    controller_connect_gen: AtomicU64,
    safety_notice_session_max_rank: AtomicU8,
    last_guard_push_ms: AtomicU64,
    blackout_enabled: AtomicBool,
    shield_paused: AtomicBool,
    prefer_h264: AtomicBool,
    prefer_hevc: AtomicBool,
    target_max_height: AtomicU32,
    target_capture_fps: AtomicU32,
    battery_percent: AtomicU8,
    android_status_synced: AtomicBool,
    android_capturing: AtomicBool,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    android_h264_encoder_active: AtomicBool,
    android_a11y_granted: AtomicBool,
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    android_all_files_granted: AtomicBool,
    android_screen_off: AtomicBool,
    android_charging: AtomicBool,
    android_max_refresh_hz: AtomicU16,
    krp_port: AtomicU16,
    emergency_revoked_count: AtomicU64,
    input_events_received: AtomicU64,
    h264_keyframe_requests: AtomicU64,
    last_auto_idr_req_ms: AtomicU64,
    last_auto_wake_ms: AtomicU64,
    last_disconnect_reason: RwLock<Option<String>>,
    last_frame_seq: AtomicU32,
    video_dimensions: RwLock<(u32, u32)>,
    #[allow(clippy::type_complexity)]
    latest_frame: RwLock<(u32, u32, u32, u16, Arc<Vec<u8>>)>,
    h264_queue: Mutex<VecDeque<QueuedH264Unit>>,
    latest_idr_unit: Mutex<Option<QueuedH264Unit>>,
    frame_notify: Arc<tokio::sync::Notify>,
    identity_epoch: AtomicU64,
    identity_notify: Arc<tokio::sync::Notify>,
    audio_encoder: Mutex<kuku_proto::ImaAdpcmStereoEncoder>,
    audio_ring: Mutex<VecDeque<(u32, Arc<Vec<u8>>)>>,
    last_audio_push_ms: AtomicU64,
    apps_catalog: RwLock<Vec<RemoteAppEntry>>,
    clipboard: RwLock<String>,
    launched_packages: Mutex<Vec<String>>,
    installed_packages: Mutex<Vec<String>>,
    krp_shutdown_tx: Mutex<Option<watch::Sender<bool>>>,
    desktop_input_state: Mutex<DesktopInputState>,
    desktop_last_poll_ms: AtomicU64,
    #[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
    desktop_active_display: RwLock<Option<(String, u64, u32, u32)>>,
    ui_port: RwLock<Option<Arc<dyn crate::ui_port::UiPort>>>,
    self_weak: RwLock<Option<Weak<LocalAgentHostBackend>>>,
    cloud_base_url: RwLock<String>,
    session_handoff_meta: RwLock<HashMap<String, SessionHandoffMeta>>,
    handoff_epoch: AtomicU64,
    handoff_notify: Arc<tokio::sync::Notify>,
    pending_handoffs: RwLock<HashMap<String, kuku_proto::KrpRpcMessage>>,
    armed_handoff_tokens: Mutex<Vec<ArmedHandoffLease>>,
    #[cfg(target_os = "android")]
    active_touch_slots: Mutex<std::collections::HashMap<u32, i32>>,
    #[cfg(target_os = "android")]
    last_pointer_norm: Mutex<(f32, f32)>,
    #[cfg(target_os = "android")]
    last_mouse_right_down: AtomicBool,
    cached_desktop_caps: Mutex<(u64, bool, bool)>,
    cached_desktop_caps_epoch: AtomicU64,
    /// Serializes `set_privacy_blackout` calls with `kuku-privacy-restore` disconnect teardown.
    privacy_op_lock: Mutex<()>,
}

fn is_path_strictly_within_dir(candidate: &Path, root: &Path) -> bool {
    if candidate.as_os_str().is_empty() || root.as_os_str().is_empty() {
        return false;
    }
    let cand_norm = fs::canonicalize(candidate).unwrap_or_else(|_| candidate.to_path_buf());
    let root_norm = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    if cand_norm
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
        || root_norm
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    cand_norm == root_norm || cand_norm.starts_with(&root_norm)
}

fn can_persist_host_security(
    is_portable: bool,
    is_read_only: bool,
    portable_allow_host: bool,
    host_data_dir: &Path,
    portable_data_dir: &Path,
) -> bool {
    if is_read_only {
        return false;
    }
    if !is_portable {
        return true;
    }
    portable_allow_host && is_path_strictly_within_dir(host_data_dir, portable_data_dir)
}

fn load_persisted_host_security_and_pin(
    host_data_dir: &Path,
    security_config_file: &Path,
    os_platform: &str,
) -> (Option<PersistedHostSecuritySettings>, Option<String>) {
    let raw = match fs::read_to_string(security_config_file) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return (None, None),
        Err(err) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "host.security",
                &format!("failed to read {}: {err}", security_config_file.display()),
            );
            return (None, None);
        }
    };
    let mut saved_sec: PersistedHostSecuritySettings = match serde_json::from_str(&raw) {
        Ok(cfg) => cfg,
        Err(err) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "host.security",
                &format!("failed to parse {}: {err}", security_config_file.display()),
            );
            return (None, None);
        }
    };
    let norm = normalize_host_filesystem_scope(&saved_sec.filesystem_scope, os_platform);
    // Legacy versions had no UI toggle and silently persisted `user_home`;
    // upgrade un-explicit desktop configs once to `full_filesystem`.
    saved_sec.filesystem_scope = if !saved_sec.filesystem_scope_explicit
        && matches!(os_platform, "windows" | "macos" | "linux")
        && norm == "user_home"
    {
        "full_filesystem".to_owned()
    } else {
        norm
    };
    let mut sec_pin_needs_migration = false;
    if !saved_sec.migrated_linux_portal_idle_keep_open {
        // v0.1.9.015-019 defaulted `linux_close_portal_on_idle = true`, which breaks silent
        // Wayland reconnect on unsandboxed GNOME 46 `.deb` builds (#60). Migrate once back to
        // `false` (pause PipeWire streams on idle = 0% CPU + instant reconnect); subsequent
        // explicit user toggles to `true` persist because the flag is now `true`.
        saved_sec.linux_close_portal_on_idle = false;
        saved_sec.migrated_linux_portal_idle_keep_open = true;
        sec_pin_needs_migration = true;
    }
    let decrypted_pin = saved_sec
        .security_pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|raw| match crate::pin_vault::open_pin(host_data_dir, raw) {
            Ok((plain, was_cleartext)) => {
                if was_cleartext {
                    sec_pin_needs_migration = true;
                }
                if plain.is_empty() { None } else { Some(plain) }
            }
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    "failed to decrypt host_security.json security_pin; clearing unreadable entry"
                );
                None
            }
        });
    if sec_pin_needs_migration {
        if let Some(ref plain_pin) = decrypted_pin
            && let Ok(sealed) = crate::pin_vault::seal_pin(host_data_dir, plain_pin)
        {
            saved_sec.security_pin = Some(sealed);
        }
        let cfg_clone = saved_sec.clone();
        crate::pin_vault::with_migrate_lock(host_data_dir, || {
            if let Ok(json) = serde_json::to_string_pretty(&cfg_clone) {
                let _ = crate::pin_vault::atomic_write_string(security_config_file, &json);
            }
        });
    }
    (Some(saved_sec), decrypted_pin)
}

impl LocalAgentHostBackend {
    pub fn android_runtime_flags(&self) -> (bool, bool, bool, bool) {
        (
            self.android_capturing.load(Ordering::Relaxed),
            self.android_a11y_granted.load(Ordering::Relaxed),
            self.android_screen_off.load(Ordering::Relaxed),
            self.android_charging.load(Ordering::Relaxed),
        )
    }

    pub fn new(
        host_id: String,
        host_name: String,
        os_platform: String,
        staging_dir: PathBuf,
        initial_bound_user_id: Option<String>,
    ) -> Self {
        let portable_or_ro = kuku_remote::portable::is_portable_mode()
            || kuku_remote::portable::is_read_only_portable();
        if !portable_or_ro {
            let _ = fs::create_dir_all(&staging_dir);
        }
        let width = 360u32;
        let height = 640u32;
        let mut standby = vec![16u8; (width * height * 4) as usize];
        for px in standby.as_chunks_mut::<4>().0 {
            px[0] = 14;
            px[1] = 18;
            px[2] = 28;
            px[3] = 255;
        }

        let default_apps = vec![
            RemoteAppEntry {
                package_name: "com.kukuvm.remote.launcher".into(),
                label: "Agent Home".into(),
                version_name: "1.0.0".into(),
                is_game: false,
                recommended_orientation: "portrait".into(),
                icon_data_url: None,
            },
            RemoteAppEntry {
                package_name: "com.android.settings".into(),
                label: "System Settings".into(),
                version_name: "15".into(),
                is_game: false,
                recommended_orientation: "portrait".into(),
                icon_data_url: None,
            },
        ];

        let is_desktop = matches!(os_platform.as_str(), "macos" | "windows" | "linux");
        let uses_live_capture = is_desktop || os_platform == "ios";
        let global_tmp = std::env::temp_dir();
        let global_tmp_canon = fs::canonicalize(&global_tmp).unwrap_or_else(|_| global_tmp.clone());
        let host_data_dir = match staging_dir.parent() {
            Some(p) if !p.as_os_str().is_empty() => {
                let p_canon = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                if p == global_tmp || p_canon == global_tmp_canon {
                    staging_dir.clone()
                } else {
                    p.to_path_buf()
                }
            }
            _ => staging_dir.clone(),
        };
        let security_config_file = host_data_dir.join("host_security.json");
        let allow_sec_persist = can_persist_host_security(
            kuku_remote::portable::is_portable_mode(),
            kuku_remote::portable::is_read_only_portable(),
            kuku_remote::portable::portable_allow_host_mode(),
            &host_data_dir,
            &kuku_remote::portable::resolve_remote_data_dir(),
        );
        let (loaded_sec_opt, decrypted_pin) = if !allow_sec_persist {
            (None, None)
        } else {
            load_persisted_host_security_and_pin(
                &host_data_dir,
                &security_config_file,
                &os_platform,
            )
        };
        let initial_filesystem_scope = loaded_sec_opt
            .as_ref()
            .map(|s| s.filesystem_scope.clone())
            .unwrap_or_else(|| normalize_host_filesystem_scope("", &os_platform));
        let initial_filesystem_scope_explicit = loaded_sec_opt
            .as_ref()
            .is_some_and(|s| s.filesystem_scope_explicit);
        let saved_sec: PersistedHostSecuritySettings =
            loaded_sec_opt.unwrap_or_else(|| PersistedHostSecuritySettings {
                filesystem_scope: initial_filesystem_scope.clone(),
                ..PersistedHostSecuritySettings::default()
            });
        let host_identity_key = if portable_or_ro {
            Some(HostIdentityKeypair::generate_ephemeral())
        } else {
            HostIdentityKeypair::load_or_generate(&host_data_dir)
                .or_else(|_| Ok::<_, String>(HostIdentityKeypair::generate_ephemeral()))
                .ok()
        };
        let host_totp_vault = if portable_or_ro {
            kuku_remote::HostTotpVault::in_memory(&host_id)
        } else {
            kuku_remote::HostTotpVault::load_or_create(&host_data_dir, &host_id)
                .unwrap_or_else(|_| kuku_remote::HostTotpVault::in_memory(&host_id))
        };
        let initial_totp_mode = if host_totp_vault.is_enabled() {
            if saved_sec.host_totp_mode.is_enabled() {
                saved_sec.host_totp_mode
            } else {
                kuku_proto::HostTotpMode::TotpOnly
            }
        } else {
            kuku_proto::HostTotpMode::Off
        };
        let trusted_controllers = if portable_or_ro {
            kuku_remote::TrustedControllerVault::in_memory()
        } else {
            kuku_remote::TrustedControllerVault::load_or_create(&host_data_dir)
                .unwrap_or_else(|_| kuku_remote::TrustedControllerVault::in_memory())
        };
        let initial_dynamic_enabled = saved_sec.dynamic_token_enabled;
        let initial_host_name = saved_sec
            .custom_device_name
            .as_deref()
            .and_then(|s| crate::sanitize_custom_device_name(Some(s)))
            .unwrap_or(host_name);
        let now_ms = now_epoch_ms();
        let mux_dir = host_data_dir.join("kuku-mux");
        if matches!(os_platform.as_str(), "macos" | "windows" | "linux") {
            desktop_host::startup_recover_host_cursor_cloak();
        }
        crate::desktop_host::init_headless_virtual_display_enabled(
            saved_sec.headless_virtual_display,
        );
        crate::desktop_host::set_linux_prefer_drm_capture(saved_sec.linux_prefer_drm_capture);
        #[cfg(test)]
        let _portal_idle_read_guard = LINUX_PORTAL_IDLE_TEST_LOCK
            .read()
            .unwrap_or_else(|e| e.into_inner());
        crate::desktop_host::set_linux_close_portal_on_idle(saved_sec.linux_close_portal_on_idle);
        #[cfg(test)]
        drop(_portal_idle_read_guard);
        #[cfg(test)]
        let _hybrid_gfx_read_guard = HYBRID_GFX_POLICY_TEST_LOCK
            .read()
            .unwrap_or_else(|e| e.into_inner());
        kuku_remote::gfx_hybrid::set_host_allows_hybrid_gfx(saved_sec.allow_host_hybrid_gfx);
        #[cfg(test)]
        drop(_hybrid_gfx_read_guard);
        #[cfg(test)]
        let _win_enc_read_guard = WIN_ENCODER_PREF_TEST_LOCK
            .read()
            .unwrap_or_else(|e| e.into_inner());
        kuku_remote::win_enc::set_active_win_encoder_preference(
            saved_sec.video_encoder_preference.clone(),
        );
        #[cfg(test)]
        drop(_win_enc_read_guard);
        #[cfg(any(target_os = "windows", target_os = "macos"))]
        if !cfg!(test) {
            let boot_headless = saved_sec.headless_virtual_display;
            std::thread::Builder::new()
                .name("kuku-headless-vdd-boot".into())
                .spawn(move || {
                    if boot_headless {
                        let _ = crate::desktop_host::ensure_headless_virtual_display_if_needed();
                    }
                    crate::desktop_host::cleanup_orphaned_kuku_virtual_displays_on_startup();
                })
                .ok();
        }
        let sanitized_p2p_port = kuku_remote::p2p_config::sanitize_custom_p2p_port(saved_sec.custom_p2p_port);
        let sanitized_wan_host =
            kuku_remote::p2p_config::sanitize_external_wan_host(saved_sec.external_wan_host.as_deref());
        kuku_remote::p2p_config::apply_p2p_port_config(
            sanitized_p2p_port,
            sanitized_wan_host.as_deref(),
            saved_sec.external_wan_port,
            saved_sec.enable_local_upnp,
        );
        Self {
            host_id,
            host_name: RwLock::new(initial_host_name),
            os_platform,
            host_data_dir,
            staging_dir,
            security_config_file,
            bound_user_id: RwLock::new(initial_bound_user_id),
            security_pin: RwLock::new(decrypted_pin),
            dynamic_token_enabled: AtomicBool::new(initial_dynamic_enabled),
            dynamic_token_state: Mutex::new(DynamicTokenState::new_fresh(now_ms)),
            manual_approval_enabled: AtomicBool::new(saved_sec.manual_approval_enabled),
            require_verify_for_same_account: AtomicBool::new(saved_sec.require_verify_for_same_account),
            agent_only_mode_enabled: AtomicBool::new(saved_sec.agent_only_mode_enabled),
            lan_only_mode: AtomicBool::new(saved_sec.lan_only_mode),
            lan_allow_overlay_mesh: AtomicBool::new(saved_sec.lan_allow_overlay_mesh),
            guard_banner_mode: RwLock::new(normalize_guard_banner_mode(
                &saved_sec.guard_banner_mode,
            )),
            mobile_guard_overlay_mode: RwLock::new(normalize_mobile_guard_overlay_mode(
                &saved_sec.mobile_guard_overlay_mode,
            )),
            sensitive_app_privacy_shield: AtomicBool::new(saved_sec.sensitive_app_privacy_shield),
            allow_mic_uplink: AtomicBool::new(saved_sec.allow_mic_uplink),
            allow_host_hybrid_gfx: AtomicBool::new(saved_sec.allow_host_hybrid_gfx),
            video_encoder_preference: RwLock::new(saved_sec.video_encoder_preference.clone()),
            #[cfg(target_os = "macos")]
            lazy_idle_rgba_cache: Mutex::new(None),
            mic_uplink: crate::mic_uplink::MicUplinkManager::new(saved_sec.allow_mic_uplink),
            mobile_antifraud_acked_user_id: RwLock::new(
                saved_sec
                    .mobile_antifraud_acked_user_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned),
            ),
            mobile_antifraud_acked_at_ms: AtomicU64::new(saved_sec.mobile_antifraud_acked_at_ms),
            self_hosted_enforced: AtomicBool::new(false),
            trusted_controllers: RwLock::new(trusted_controllers),
            pending_approvals: Mutex::new(Vec::new()),
            hosting_remembered: AtomicBool::new(saved_sec.hosting_remembered),
            remember_hosting_state: AtomicBool::new(saved_sec.remember_hosting_state),
            close_to_tray: AtomicBool::new(saved_sec.close_to_tray),
            silent_autostart: AtomicBool::new(saved_sec.silent_autostart),
            headless_virtual_display: AtomicBool::new(saved_sec.headless_virtual_display),
            linux_prefer_drm_capture: AtomicBool::new(saved_sec.linux_prefer_drm_capture),
            linux_close_portal_on_idle: AtomicBool::new(saved_sec.linux_close_portal_on_idle),
            allow_remote_terminal: AtomicBool::new(saved_sec.allow_remote_terminal),
            allow_guest_power_control: AtomicBool::new(saved_sec.allow_guest_power_control),
            filesystem_scope: RwLock::new(initial_filesystem_scope),
            filesystem_scope_explicit: AtomicBool::new(initial_filesystem_scope_explicit),
            mcp_allowed: AtomicBool::new(saved_sec.mcp_allowed),
            require_piv_hardware_controller: AtomicBool::new(
                saved_sec.require_piv_hardware_controller,
            ),
            host_totp_vault,
            host_totp_mode: RwLock::new(initial_totp_mode),
            require_totp_for_trusted: AtomicBool::new(saved_sec.require_totp_for_trusted),
            require_totp_even_with_piv: AtomicBool::new(saved_sec.require_totp_even_with_piv),
            require_totp_for_same_account: AtomicBool::new(saved_sec.require_totp_for_same_account),
            mcp_allow_terminal_exec: AtomicBool::new(saved_sec.mcp_allow_terminal_exec),
            mcp_allow_file_read: AtomicBool::new(saved_sec.mcp_allow_file_read),
            mcp_allow_file_write: AtomicBool::new(saved_sec.mcp_allow_file_write),
            mcp_allow_screen_capture: AtomicBool::new(saved_sec.mcp_allow_screen_capture),
            mcp_allow_gui_input: AtomicBool::new(saved_sec.mcp_allow_gui_input),
            allow_port_mapping: AtomicBool::new(saved_sec.allow_port_mapping),
            port_mapping_scope: RwLock::new(normalize_port_mapping_scope_lossy(
                &saved_sec.port_mapping_scope,
            )),
            active_port_mapping_streams: AtomicU32::new(0),
            custom_p2p_port: AtomicU16::new(sanitized_p2p_port),
            external_wan_host: RwLock::new(sanitized_wan_host),
            external_wan_port: AtomicU16::new(saved_sec.external_wan_port),
            enable_local_upnp: AtomicBool::new(saved_sec.enable_local_upnp),
            wol_config: RwLock::new(HostWolConfigState::from_persisted(&saved_sec)),
            targets_policy_epoch: AtomicU64::new(0),
            host_identity_key,
            pty_mgr: PtySessionManager::with_mux_dir(mux_dir),
            held_hid_keys: Mutex::new(std::collections::BTreeSet::new()),
            last_desktop_input_ms: AtomicU64::new(0),
            session_kick_epoch: AtomicU64::new(0),
            kick_notify: Arc::new(tokio::sync::Notify::new()),
            last_kick_notice: RwLock::new((
                "kicked_by_host_user".to_owned(),
                "被控端用户已主动断开本次远程连接".to_owned(),
            )),
            kicked_client_cooldowns: Mutex::new(HashMap::new()),
            targeted_kicked_sessions: RwLock::new(HashMap::new()),
            revoked_peer_devices: RwLock::new(HashMap::new()),
            active_controllers: RwLock::new(Vec::new()),
            active_outbound_client_checker: RwLock::new(None),
            session_virtual_displays: RwLock::new(HashMap::new()),
            session_lock_on_disconnect: Mutex::new(HashSet::new()),
            #[cfg(test)]
            test_disconnect_lock_count: AtomicU64::new(0),
            controller_connect_gen: AtomicU64::new(0),
            safety_notice_session_max_rank: AtomicU8::new(0),
            last_guard_push_ms: AtomicU64::new(0),
            blackout_enabled: AtomicBool::new(false),
            // Local host mode is OFF by default until the user completes required OS permissions
            // and explicitly enables hosting in the Security Center.
            shield_paused: AtomicBool::new(true),
            prefer_h264: AtomicBool::new(true),
            prefer_hevc: AtomicBool::new(false),
            target_max_height: AtomicU32::new(0),
            target_capture_fps: AtomicU32::new(60),
            battery_percent: AtomicU8::new(u8::MAX),
            android_status_synced: AtomicBool::new(false),
            android_capturing: AtomicBool::new(false),
            android_h264_encoder_active: AtomicBool::new(false),
            android_a11y_granted: AtomicBool::new(false),
            android_all_files_granted: AtomicBool::new(false),
            android_screen_off: AtomicBool::new(false),
            android_charging: AtomicBool::new(false),
            android_max_refresh_hz: AtomicU16::new(120),
            krp_port: AtomicU16::new(0),
            emergency_revoked_count: AtomicU64::new(0),
            input_events_received: AtomicU64::new(0),
            h264_keyframe_requests: AtomicU64::new(0),
            last_auto_idr_req_ms: AtomicU64::new(0),
            last_auto_wake_ms: AtomicU64::new(0),
            last_disconnect_reason: RwLock::new(None),
            last_frame_seq: AtomicU32::new(if uses_live_capture { 0 } else { 1 }),
            video_dimensions: RwLock::new((0, 0)),
            latest_frame: RwLock::new((
                width,
                height,
                if uses_live_capture { 0 } else { 1 },
                0,
                Arc::new(standby),
            )),
            h264_queue: Mutex::new(VecDeque::with_capacity(64)),
            latest_idr_unit: Mutex::new(None),
            frame_notify: Arc::new(tokio::sync::Notify::new()),
            identity_epoch: AtomicU64::new(0),
            identity_notify: Arc::new(tokio::sync::Notify::new()),
            audio_encoder: Mutex::new(kuku_proto::ImaAdpcmStereoEncoder::new(24_000)),
            audio_ring: Mutex::new(VecDeque::with_capacity(32)),
            last_audio_push_ms: AtomicU64::new(0),
            apps_catalog: RwLock::new(default_apps),
            clipboard: RwLock::new(String::new()),
            launched_packages: Mutex::new(Vec::new()),
            installed_packages: Mutex::new(Vec::new()),
            krp_shutdown_tx: Mutex::new(None),
            desktop_input_state: Mutex::new(DesktopInputState::default()),
            desktop_last_poll_ms: AtomicU64::new(0),
            desktop_active_display: RwLock::new(None),
            ui_port: RwLock::new(None),
            self_weak: RwLock::new(None),
            cloud_base_url: RwLock::new(kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned()),
            session_handoff_meta: RwLock::new(HashMap::new()),
            handoff_epoch: AtomicU64::new(0),
            handoff_notify: Arc::new(tokio::sync::Notify::new()),
            pending_handoffs: RwLock::new(HashMap::new()),
            armed_handoff_tokens: Mutex::new(Vec::new()),
            #[cfg(target_os = "android")]
            active_touch_slots: Mutex::new(std::collections::HashMap::new()),
            #[cfg(target_os = "android")]
            last_pointer_norm: Mutex::new((0.5, 0.5)),
            #[cfg(target_os = "android")]
            last_mouse_right_down: AtomicBool::new(false),
            cached_desktop_caps: Mutex::new((0, false, false)),
            cached_desktop_caps_epoch: AtomicU64::new(0),
            privacy_op_lock: Mutex::new(()),
        }
    }

    pub fn refresh_capabilities(&self) -> (bool, bool) {
        if !self.is_desktop_host() {
            return (false, false);
        }
        let now = now_epoch_ms();
        let epoch = {
            if let Ok(g) = self.cached_desktop_caps.lock()
                && g.0 != 0
                && now.saturating_sub(g.0) < 2_000
            {
                return (g.1, g.2);
            }
            self.cached_desktop_caps_epoch.load(Ordering::Acquire)
        };
        let supports_hide = desktop_host::supports_host_cursor_cloak();
        let vdd_ready = desktop_host::is_virtual_display_ready();
        if let Ok(mut g) = self.cached_desktop_caps.lock()
            && self.cached_desktop_caps_epoch.load(Ordering::Acquire) == epoch
        {
            *g = (now.max(1), supports_hide, vdd_ready);
        }
        (supports_hide, vdd_ready)
    }

    fn invalidate_desktop_caps_cache(&self) {
        if let Ok(mut g) = self.cached_desktop_caps.lock() {
            self.cached_desktop_caps_epoch
                .fetch_add(1, Ordering::Release);
            g.0 = 0;
        }
    }

    fn is_desktop_host(&self) -> bool {
        matches!(self.os_platform.as_str(), "macos" | "windows" | "linux")
    }

    fn desktop_node_kind(&self) -> RemoteNodeKind {
        match self.os_platform.as_str() {
            "macos" => RemoteNodeKind::MacOsDesktop,
            "linux" => RemoteNodeKind::LinuxDesktop,
            _ => RemoteNodeKind::WindowsDesktop,
        }
    }

    pub fn current_mcp_capabilities(&self) -> McpTargetCapabilities {
        let (screen_ok, input_ok) = self.permission_grants();
        let missing_hint = build_missing_permissions_hint(&self.os_platform, screen_ok, input_ok);
        McpTargetCapabilities {
            mcp_allowed: self.mcp_allowed.load(Ordering::SeqCst),
            allow_terminal_exec: self.mcp_allow_terminal_exec.load(Ordering::SeqCst),
            allow_file_read: self.mcp_allow_file_read.load(Ordering::SeqCst),
            allow_file_write: self.mcp_allow_file_write.load(Ordering::SeqCst),
            allow_screen_capture: self.mcp_allow_screen_capture.load(Ordering::SeqCst) && screen_ok,
            allow_gui_input: self.mcp_allow_gui_input.load(Ordering::SeqCst) && input_ok,
            supports_input_ack: true,
            supports_a11y_tree: matches!(self.os_platform.as_str(), "macos" | "windows")
                && input_ok
                && self.mcp_allow_screen_capture.load(Ordering::SeqCst),
            supports_system_lock: matches!(self.os_platform.as_str(), "macos" | "windows" | "android"),
            supports_unlock_channel: false,
            supports_action_sequence: input_ok,
            missing_permissions_hint: missing_hint,
        }
    }

    /// 15-second held-input watchdog & disconnect cleanup (`docs/11` §8.4): releases any held
    /// HID keys or mouse buttons so a stalled client or human takeover never leaves Shift/Ctrl stuck,
    /// without firing stray synthetic keyboard events when nothing is held.
    pub fn release_all_held_desktop_inputs(&self) {
        self.release_all_held_desktop_inputs_with_force(false);
    }

    fn release_all_held_desktop_inputs_with_force(&self, force_modifiers: bool) {
        if !self.is_desktop_host() {
            return;
        }
        let keys_to_release: Vec<u16> = self
            .held_hid_keys
            .lock()
            .map(|mut set| {
                let v: Vec<u16> = set.iter().copied().collect();
                set.clear();
                v
            })
            .unwrap_or_default();
        let mut had_any_held = !keys_to_release.is_empty();
        if let Ok(mut st) = self.desktop_input_state.lock() {
            #[cfg(target_os = "windows")]
            let was_routed_via_uac = st.routed_via_uac_bridge;
            #[cfg(not(target_os = "windows"))]
            let was_routed_via_uac = false;
            if st.last_buttons != 0
                || st.multitouch_down
                || st.held_modifier_mask != 0
                || was_routed_via_uac
            {
                had_any_held = true;
            }
            st.multitouch_down = false;
            if let Some(mon) = self.resolve_desktop_monitor("display-0") {
                for usb_hid_usage in keys_to_release {
                    let _ = desktop_host::dispatch_input(
                        &mon,
                        &mut st,
                        &KrpInputPacket::HidKey {
                            usb_hid_usage,
                            pressed: false,
                            modifiers: 0,
                            lock_flags: 0,
                        },
                    );
                }
                if st.last_buttons != 0 {
                    let _ = desktop_host::dispatch_input(
                        &mon,
                        &mut st,
                        &KrpInputPacket::PointerMouse {
                            relative: true,
                            buttons: 0,
                            x_or_dx: 0,
                            y_or_dy: 0,
                        },
                    );
                }
                #[cfg(target_os = "windows")]
                if st.routed_via_uac_bridge {
                    let _ =
                        desktop_host::dispatch_input(&mon, &mut st, &KrpInputPacket::ReleaseAll);
                }
            } else {
                st.last_buttons = 0;
                #[cfg(target_os = "windows")]
                {
                    st.routed_via_uac_bridge = false;
                    st.uac_bridge_buttons = 0;
                    st.uac_bridge_mods = 0;
                }
            }
            st.held_modifier_mask = 0;
        }
        if had_any_held || force_modifiers {
            desktop_host::release_all_modifiers();
        }
        self.last_desktop_input_ms.store(0, Ordering::Relaxed);
    }

    fn resolve_desktop_monitor(&self, target_id: &str) -> Option<DesktopMonitorInfo> {
        let monitors = desktop_host::list_monitors();
        #[cfg(target_os = "windows")]
        if desktop_host::is_screen_off_virtual_takeover_active()
            && let Some(virt) = monitors.iter().find(|m| m.is_virtual)
        {
            let target_is_missing_or_physical = monitors
                .iter()
                .find(|m| m.id == target_id)
                .is_none_or(|m| !m.is_virtual);
            if target_is_missing_or_physical {
                return Some(virt.clone());
            }
        }
        if target_id == desktop_host::ALL_MONITORS_TARGET_ID
            && let Some(all_mon) = desktop_host::compute_virtual_desktop_bounds(&monitors)
        {
            return Some(all_mon);
        }
        monitors
            .iter()
            .find(|m| m.id == target_id)
            .cloned()
            .or_else(|| monitors.into_iter().next())
    }

    #[cfg(target_os = "android")]
    fn call_android_agent_plugin(
        &self,
        method: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        let Some(ui) = self.ui_port.read().ok().and_then(|g| g.clone()) else {
            return Err("ui port unavailable".to_owned());
        };
        ui.android_agent_call(method, payload)
    }

    pub fn attach_ui_port(self: &Arc<Self>, ui: Arc<dyn crate::ui_port::UiPort>) {
        if let Ok(mut w) = self.self_weak.write() {
            *w = Some(Arc::downgrade(self));
        }
        if let Ok(mut g) = self.ui_port.write() {
            *g = Some(Arc::clone(&ui));
        }
        #[cfg(target_os = "linux")]
        {
            let weak_self = Arc::downgrade(self);
            desktop_host::register_privacy_emergency_exit_callback(move || {
                if let Some(host) = weak_self.upgrade() {
                    host.blackout_enabled.store(false, Ordering::SeqCst);
                    if !host.host_mute_mic_uplink_now(Some("privacy_emergency_exit")) {
                        host.notify_guard_ui_changed();
                    }
                }
            });
        }
        #[cfg(target_os = "android")]
        {
            android_jni_bridge::register_android_backend(self);
            let backend = Arc::clone(self);
            crate::spawn_bg(async move {
                let mut last_rgba_seq = 0i64;
                let mut last_h264_seq = 0i64;
                let mut status_tick = 0u32;
                loop {
                    let jni_direct = android_jni_bridge::is_jni_video_active();
                    let want_h264 = backend.prefer_h264.load(Ordering::Relaxed);
                    let capturing = backend.android_capturing.load(Ordering::Relaxed);
                    let has_subscribers = backend.active_controller_count() > 0;
                    let has_pending_apr = backend.has_pending_approval();
                    let sleep_ms = if backend.is_shield_paused() {
                        250
                    } else if has_pending_apr {
                        80
                    } else if !capturing || !has_subscribers || jni_direct {
                        // Direct JNI (`KukuNativeBridge`) pushes both encoded video and RGBA
                        // fallback frames plus audio in real time; when idle/no subscriber there is
                        // no need to poll frames at all, so only wake once per second for status sync!
                        1_000
                    } else if want_h264 && backend.android_h264_encoder_active.load(Ordering::Relaxed) {
                        // Legacy plugin H.264 polling fallback before direct JNI activates.
                        66
                    } else {
                        // RGBA plugin polling fallback: cap <= ~8Hz (>=120ms) so Android Main UI Thread
                        // and `MAIN_PIPE` (`bounded(8)`) are never starved.
                        120
                    };
                    tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
                    if backend.is_shield_paused() {
                        continue;
                    }

                    status_tick = status_tick.wrapping_add(1);
                    if (has_pending_apr
                        || !capturing
                        || !has_subscribers
                        || jni_direct
                        || status_tick % 32 == 1)
                        && let Some(Ok(st)) = {
                            let b = Arc::clone(&backend);
                            tokio::task::spawn_blocking(move || {
                                b.call_android_agent_plugin("getAgentStatus", serde_json::json!({}))
                            })
                            .await
                            .ok()
                        }
                    {
                        if let Some(pct) = st.get("batteryPercent").and_then(|v| v.as_u64())
                            && pct <= 100
                        {
                            backend.battery_percent.store(pct as u8, Ordering::Relaxed);
                        }
                        if let Some(cap) = st.get("mediaProjectionActive").and_then(|v| v.as_bool())
                        {
                            let prev_cap =
                                backend.android_capturing.swap(cap, Ordering::Relaxed);
                            backend.android_status_synced.store(true, Ordering::Relaxed);
                            if prev_cap && !cap {
                                backend.clear_android_video_cache();
                            }
                        }
                        if let Some(a11y) =
                            st.get("accessibilityEnabled").and_then(|v| v.as_bool())
                        {
                            backend.android_a11y_granted.store(a11y, Ordering::Relaxed);
                            backend.android_status_synced.store(true, Ordering::Relaxed);
                        }
                        if let Some(all_files) =
                            st.get("allFilesAccessGranted").and_then(|v| v.as_bool())
                        {
                            backend
                                .android_all_files_granted
                                .store(all_files, Ordering::Relaxed);
                            backend.android_status_synced.store(true, Ordering::Relaxed);
                        }
                        if let Some(hz) = st.get("maxRefreshHz").and_then(|v| v.as_u64()) {
                            backend
                                .android_max_refresh_hz
                                .store((hz as u16).clamp(30, 120), Ordering::Relaxed);
                        }
                        if let Some(apr_id) = st
                            .get("pendingApprovalRequestId")
                            .and_then(|v| v.as_str())
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            && let Some(apr_ok) = st
                                .get("pendingApprovalAccepted")
                                .and_then(|v| v.as_bool())
                        {
                            let _ = backend.resolve_manual_approval(apr_id, apr_ok);
                        }
                        if let Some(reason) = st
                            .get("pendingDisconnectReason")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                        {
                            backend.handle_android_disconnect_reason(&*ui, reason);
                            continue;
                        }
                        if st
                            .get("pendingCaptureReauth")
                            .and_then(|v| v.as_bool())
                            == Some(true)
                        {
                            ui.emit_json("android-capture-reauth-requested", serde_json::Value::Null);
                        }
                    }

                    let capturing_now = backend.android_capturing.load(Ordering::Relaxed);
                    let has_subscribers_now = backend.active_controller_count() > 0;
                    if jni_direct || !capturing_now || !has_subscribers_now {
                        continue;
                    }

                    if want_h264 {
                        let mut h264_handled = false;
                        for _ in 0..4 {
                            let b = Arc::clone(&backend);
                            let since = last_h264_seq;
                            let Some(Ok(res)) = tokio::task::spawn_blocking(move || {
                                b.call_android_agent_plugin(
                                    "getLatestH264Frame",
                                    serde_json::json!({ "sinceSeq": since }),
                                )
                            })
                            .await
                            .ok() else {
                                break;
                            };
                            if let Some(arr) = res.get("audioPcmBase64").and_then(|v| v.as_array()) {
                                for item in arr {
                                    if let Some(raw_pcm) = item.as_str().and_then(decode_base64_bytes) {
                                        backend.push_audio_pcm24k_le(&raw_pcm);
                                    }
                                }
                            }
                            let h264_on = res
                                .get("h264Active")
                                .and_then(|v| v.as_bool())
                                .unwrap_or(false);
                            if !h264_on {
                                break;
                            }
                            h264_handled = true;
                            let seq = res.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
                            if seq <= last_h264_seq {
                                break;
                            }
                            if let (Some(w), Some(h), Some(b64)) = (
                                res.get("width").and_then(|v| v.as_u64()),
                                res.get("height").and_then(|v| v.as_u64()),
                                res.get("annexBBase64").and_then(|v| v.as_str()),
                            ) {
                                let is_key = res
                                    .get("keyframe")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                                let is_hevc = res
                                    .get("hevc")
                                    .and_then(|v| v.as_bool())
                                    .unwrap_or(false);
                                if let Some(annex_b) = decode_base64_bytes(b64) {
                                    last_h264_seq = seq;
                                    backend
                                        .android_h264_encoder_active
                                        .store(true, Ordering::Relaxed);
                                    backend.push_frame_video(
                                        w as u32,
                                        h as u32,
                                        0,
                                        is_key,
                                        is_hevc,
                                        Arc::new(annex_b),
                                    );
                                } else {
                                    break;
                                }
                            } else {
                                break;
                            }
                        }
                        if h264_handled {
                            continue;
                        }
                    }

                    let b = Arc::clone(&backend);
                    let since = last_rgba_seq;
                    let Some(Ok(res)) = tokio::task::spawn_blocking(move || {
                        b.call_android_agent_plugin(
                            "getLatestFrame",
                            serde_json::json!({ "sinceSeq": since }),
                        )
                    })
                    .await
                    .ok() else {
                        continue;
                    };
                    let seq = res.get("seq").and_then(|v| v.as_i64()).unwrap_or(0);
                    if seq > last_rgba_seq {
                        last_rgba_seq = seq;
                        if let (Some(w), Some(h), Some(b64)) = (
                            res.get("width").and_then(|v| v.as_u64()),
                            res.get("height").and_then(|v| v.as_u64()),
                            res.get("rgbaBase64").and_then(|v| v.as_str()),
                        )
                            && let Some(rgba) = decode_base64_bytes(b64) {
                                backend.push_frame_rgba(w as u32, h as u32, 0, Arc::new(rgba));
                            }
                    }
                }
            });
        }
        #[cfg(not(target_os = "android"))]
        {
            let _ = ui;
            let watchdog_backend = Arc::clone(self);
            crate::spawn_bg(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                    let now = now_epoch_ms();
                    #[cfg(target_os = "macos")]
                    {
                        if desktop_host::take_user_stopped_capture() {
                            watchdog_backend.handle_macos_user_stopped_capture();
                            continue;
                        }
                        let last = watchdog_backend.desktop_last_poll_ms.load(Ordering::Relaxed);
                        let poll_stale = last > 0 && now.saturating_sub(last) > 6_000;
                        let orphan_stream = watchdog_backend.active_controller_count() == 0
                            && desktop_host::has_any_active_capture_stream()
                            && (last == 0 || now.saturating_sub(last) > 2_000);
                        if poll_stale || orphan_stream {
                            desktop_host::stop_capture();
                            watchdog_backend.desktop_last_poll_ms.store(0, Ordering::Relaxed);
                            if let Ok(mut g) = watchdog_backend.desktop_active_display.write() {
                                *g = None;
                            }
                        }
                    }
                    #[cfg(target_os = "linux")]
                    {
                        let last = watchdog_backend.desktop_last_poll_ms.load(Ordering::Relaxed);
                        if last > 0 && now.saturating_sub(last) > 6_000 {
                            desktop_host::stop_capture();
                            watchdog_backend.desktop_last_poll_ms.store(0, Ordering::Relaxed);
                            if let Ok(mut g) = watchdog_backend.desktop_active_display.write() {
                                *g = None;
                            }
                        }
                    }
                    // 15s held-input watchdog (`docs/11` §8.4)
                    let last_in = watchdog_backend.last_desktop_input_ms.load(Ordering::Relaxed);
                    if last_in > 0 && now.saturating_sub(last_in) > 15_000 {
                        watchdog_backend.release_all_held_desktop_inputs();
                    }
                }
            });
        }
    }

    pub fn set_bound_user_id(&self, user_id: Option<String>) {
        if let Ok(mut g) = self.bound_user_id.write() {
            *g = user_id.filter(|s| !s.trim().is_empty());
        }
    }

    pub fn current_host_name(&self) -> String {
        self.host_name
            .read()
            .ok()
            .map(|g| g.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(crate::detect_local_device_name)
    }

    pub fn set_host_name(&self, next_name: String, is_custom: bool) {
        let trimmed = next_name.trim().to_owned();
        let changed = if let Ok(mut g) = self.host_name.write() {
            if *g == trimmed {
                false
            } else {
                *g = trimmed;
                true
            }
        } else {
            false
        };
        let pin = self.security_pin.read().ok().and_then(|g| g.clone());
        let custom_opt = if is_custom {
            Some(self.current_host_name())
        } else {
            None
        };
        self.persist_security_settings_with_name(pin, custom_opt);
        if changed {
            self.identity_epoch.fetch_add(1, Ordering::SeqCst);
            self.identity_notify.notify_waiters();
        }
        self.notify_guard_ui_changed();
    }

    fn persist_security_settings(&self) {
        let pin = self.security_pin.read().ok().and_then(|g| g.clone());
        let existing_custom: Option<String> = fs::read_to_string(&self.security_config_file)
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedHostSecuritySettings>(&raw).ok())
            .and_then(|s| s.custom_device_name);
        self.persist_security_settings_with_name(pin, existing_custom);
    }

    fn persist_security_settings_with_name(
        &self,
        pin: Option<String>,
        custom_device_name: Option<String>,
    ) {
        let host_data_dir = self
            .security_config_file
            .parent()
            .unwrap_or(&self.staging_dir);
        if !can_persist_host_security(
            kuku_remote::portable::is_portable_mode(),
            kuku_remote::portable::is_read_only_portable(),
            kuku_remote::portable::portable_allow_host_mode(),
            host_data_dir,
            &kuku_remote::portable::resolve_remote_data_dir(),
        ) {
            return;
        }
        let sealed_pin = pin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|raw| crate::pin_vault::seal_pin(host_data_dir, raw).ok());
        let wol_state = self
            .wol_config
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let cfg = PersistedHostSecuritySettings {
            custom_device_name,
            security_pin: sealed_pin,
            dynamic_token_enabled: self.dynamic_token_enabled.load(Ordering::SeqCst),
            manual_approval_enabled: self.manual_approval_enabled.load(Ordering::SeqCst),
            require_verify_for_same_account: self
                .require_verify_for_same_account
                .load(Ordering::SeqCst),
            hosting_remembered: self.hosting_remembered.load(Ordering::SeqCst),
            remember_hosting_state: self.remember_hosting_state.load(Ordering::SeqCst),
            close_to_tray: self.close_to_tray.load(Ordering::SeqCst),
            silent_autostart: self.silent_autostart.load(Ordering::SeqCst),
            headless_virtual_display: self.headless_virtual_display.load(Ordering::SeqCst),
            linux_prefer_drm_capture: self.linux_prefer_drm_capture.load(Ordering::SeqCst),
            linux_close_portal_on_idle: self.linux_close_portal_on_idle.load(Ordering::SeqCst),
            migrated_linux_portal_idle_keep_open: true,
            allow_remote_terminal: self.allow_remote_terminal.load(Ordering::SeqCst),
            allow_guest_power_control: self.allow_guest_power_control.load(Ordering::SeqCst),
            filesystem_scope: self.current_filesystem_scope(),
            filesystem_scope_explicit: self.filesystem_scope_explicit.load(Ordering::SeqCst),
            mcp_allowed: self.mcp_allowed.load(Ordering::SeqCst),
            mcp_allow_terminal_exec: self.mcp_allow_terminal_exec.load(Ordering::SeqCst),
            mcp_allow_file_read: self.mcp_allow_file_read.load(Ordering::SeqCst),
            mcp_allow_file_write: self.mcp_allow_file_write.load(Ordering::SeqCst),
            mcp_allow_screen_capture: self.mcp_allow_screen_capture.load(Ordering::SeqCst),
            mcp_allow_gui_input: self.mcp_allow_gui_input.load(Ordering::SeqCst),
            lan_only_mode: self.lan_only_mode.load(Ordering::SeqCst),
            lan_allow_overlay_mesh: self.lan_allow_overlay_mesh.load(Ordering::SeqCst),
            guard_banner_mode: self.current_guard_banner_mode(),
            mobile_guard_overlay_mode: self.current_mobile_guard_overlay_mode(),
            sensitive_app_privacy_shield: self.is_sensitive_app_privacy_shield_enabled(),
            allow_mic_uplink: self.is_mic_uplink_allowed(),
            allow_host_hybrid_gfx: self.allow_host_hybrid_gfx(),
            video_encoder_preference: self.video_encoder_preference(),
            host_totp_mode: self.current_host_totp_mode(),
            require_totp_for_trusted: self.require_totp_for_trusted.load(Ordering::SeqCst),
            require_totp_even_with_piv: self.require_totp_even_with_piv.load(Ordering::SeqCst),
            require_totp_for_same_account: self
                .require_totp_for_same_account
                .load(Ordering::SeqCst),
            mobile_antifraud_acked_user_id: self
                .mobile_antifraud_acked_user_id
                .read()
                .ok()
                .and_then(|g| g.clone()),
            mobile_antifraud_acked_at_ms: self
                .mobile_antifraud_acked_at_ms
                .load(Ordering::SeqCst),
            allow_port_mapping: self.allow_port_mapping.load(Ordering::SeqCst),
            port_mapping_scope: self.current_port_mapping_scope(),
            custom_p2p_port: self.custom_p2p_port.load(Ordering::SeqCst),
            external_wan_host: self
                .external_wan_host
                .read()
                .ok()
                .and_then(|g| g.clone()),
            external_wan_port: self.external_wan_port.load(Ordering::SeqCst),
            enable_local_upnp: self.enable_local_upnp.load(Ordering::SeqCst),
            require_piv_hardware_controller: self
                .require_piv_hardware_controller
                .load(Ordering::SeqCst),
            wol_enabled: wol_state.enabled,
            wol_selected_macs: wol_state.selected_macs,
            wol_broadcast_addrs: wol_state.broadcast_addrs,
            wol_bios_confirmed: wol_state.bios_confirmed,
            wol_verified_at_ms: wol_state.verified_at_ms,
            wol_verified_macs: wol_state.verified_macs,
            wol_verified_os_ready: wol_state.verified_os_ready,
            agent_only_mode_enabled: self.agent_only_mode_enabled.load(Ordering::SeqCst),
        };
        if let Ok(json) = serde_json::to_string_pretty(&cfg) {
            let write_res =
                crate::pin_vault::atomic_write_string(&self.security_config_file, &json);
            if let Err(err) = write_res {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "host.security",
                    &format!(
                        "failed to persist {}: {err}",
                        self.security_config_file.display()
                    ),
                );
            }
            #[cfg(target_os = "windows")]
            if !kuku_remote::portable::is_portable_mode()
                && !crate::desktop_host::is_process_elevated()
            {
                let dir = self.host_data_dir.clone();
                let _ = std::thread::Builder::new()
                    .name("kuku-win-svc-sync-sec".into())
                    .spawn(move || {
                        let _ = crate::win_service::request_sync_user_host_profile_via_service(&dir);
                    });
            }
        }
    }

    /// Reloads `host_security.json` and `trusted_controllers.json` from `self.host_data_dir`
    /// into the running host backend using the same load helpers as startup.
    pub fn reload_security_and_trust_from_disk(&self) {
        if !can_persist_host_security(
            kuku_remote::portable::is_portable_mode(),
            kuku_remote::portable::is_read_only_portable(),
            kuku_remote::portable::portable_allow_host_mode(),
            &self.host_data_dir,
            &kuku_remote::portable::resolve_remote_data_dir(),
        ) {
            return;
        }
        let (loaded_sec_opt, decrypted_pin) = load_persisted_host_security_and_pin(
            &self.host_data_dir,
            &self.security_config_file,
            &self.os_platform,
        );
        if let Some(saved_sec) = loaded_sec_opt {
            if let Ok(mut g) = self.security_pin.write() {
                *g = decrypted_pin;
            }
            if let Some(custom_name) = saved_sec
                .custom_device_name
                .as_deref()
                .and_then(|s| crate::sanitize_custom_device_name(Some(s)))
                && let Ok(mut g) = self.host_name.write()
                && *g != custom_name
            {
                *g = custom_name;
                self.identity_epoch.fetch_add(1, Ordering::SeqCst);
                self.identity_notify.notify_waiters();
            }
            self.dynamic_token_enabled
                .store(saved_sec.dynamic_token_enabled, Ordering::SeqCst);
            self.manual_approval_enabled
                .store(saved_sec.manual_approval_enabled, Ordering::SeqCst);
            self.require_verify_for_same_account
                .store(saved_sec.require_verify_for_same_account, Ordering::SeqCst);
            self.agent_only_mode_enabled
                .store(saved_sec.agent_only_mode_enabled, Ordering::SeqCst);
            self.lan_only_mode
                .store(saved_sec.lan_only_mode, Ordering::SeqCst);
            self.lan_allow_overlay_mesh
                .store(saved_sec.lan_allow_overlay_mesh, Ordering::SeqCst);
            if let Ok(mut g) = self.guard_banner_mode.write() {
                *g = normalize_guard_banner_mode(&saved_sec.guard_banner_mode);
            }
            if let Ok(mut g) = self.mobile_guard_overlay_mode.write() {
                *g = normalize_mobile_guard_overlay_mode(&saved_sec.mobile_guard_overlay_mode);
            }
            self.sensitive_app_privacy_shield
                .store(saved_sec.sensitive_app_privacy_shield, Ordering::SeqCst);
            self.allow_mic_uplink
                .store(saved_sec.allow_mic_uplink, Ordering::SeqCst);
            self.mic_uplink
                .set_allow_mic_uplink(saved_sec.allow_mic_uplink);
            self.allow_host_hybrid_gfx
                .store(saved_sec.allow_host_hybrid_gfx, Ordering::SeqCst);
            #[cfg(test)]
            let _hybrid_gfx_read_guard = HYBRID_GFX_POLICY_TEST_LOCK
                .read()
                .unwrap_or_else(|e| e.into_inner());
            kuku_remote::gfx_hybrid::set_host_allows_hybrid_gfx(saved_sec.allow_host_hybrid_gfx);
            #[cfg(test)]
            drop(_hybrid_gfx_read_guard);
            if let Ok(mut g) = self.video_encoder_preference.write() {
                *g = saved_sec.video_encoder_preference.clone();
            }
            #[cfg(test)]
            let _win_enc_read_guard = WIN_ENCODER_PREF_TEST_LOCK
                .read()
                .unwrap_or_else(|e| e.into_inner());
            kuku_remote::win_enc::set_active_win_encoder_preference(
                saved_sec.video_encoder_preference.clone(),
            );
            #[cfg(test)]
            drop(_win_enc_read_guard);
            if let Ok(mut g) = self.mobile_antifraud_acked_user_id.write() {
                *g = saved_sec
                    .mobile_antifraud_acked_user_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
            }
            self.mobile_antifraud_acked_at_ms
                .store(saved_sec.mobile_antifraud_acked_at_ms, Ordering::SeqCst);
            self.hosting_remembered
                .store(saved_sec.hosting_remembered, Ordering::SeqCst);
            self.remember_hosting_state
                .store(saved_sec.remember_hosting_state, Ordering::SeqCst);
            self.close_to_tray
                .store(saved_sec.close_to_tray, Ordering::SeqCst);
            self.silent_autostart
                .store(saved_sec.silent_autostart, Ordering::SeqCst);
            self.headless_virtual_display
                .store(saved_sec.headless_virtual_display, Ordering::SeqCst);
            crate::desktop_host::set_headless_virtual_display_enabled(
                saved_sec.headless_virtual_display,
            );
            self.linux_prefer_drm_capture
                .store(saved_sec.linux_prefer_drm_capture, Ordering::SeqCst);
            crate::desktop_host::set_linux_prefer_drm_capture(saved_sec.linux_prefer_drm_capture);
            self.linux_close_portal_on_idle
                .store(saved_sec.linux_close_portal_on_idle, Ordering::SeqCst);
            crate::desktop_host::set_linux_close_portal_on_idle(
                saved_sec.linux_close_portal_on_idle,
            );
            self.allow_remote_terminal
                .store(saved_sec.allow_remote_terminal, Ordering::SeqCst);
            self.allow_guest_power_control
                .store(saved_sec.allow_guest_power_control, Ordering::SeqCst);
            if let Ok(mut g) = self.filesystem_scope.write() {
                *g = saved_sec.filesystem_scope.clone();
            }
            self.filesystem_scope_explicit
                .store(saved_sec.filesystem_scope_explicit, Ordering::SeqCst);
            self.mcp_allowed
                .store(saved_sec.mcp_allowed, Ordering::SeqCst);
            self.mcp_allow_terminal_exec
                .store(saved_sec.mcp_allow_terminal_exec, Ordering::SeqCst);
            self.mcp_allow_file_read
                .store(saved_sec.mcp_allow_file_read, Ordering::SeqCst);
            self.mcp_allow_file_write
                .store(saved_sec.mcp_allow_file_write, Ordering::SeqCst);
            self.mcp_allow_screen_capture
                .store(saved_sec.mcp_allow_screen_capture, Ordering::SeqCst);
            self.mcp_allow_gui_input
                .store(saved_sec.mcp_allow_gui_input, Ordering::SeqCst);
            self.allow_port_mapping
                .store(saved_sec.allow_port_mapping, Ordering::SeqCst);
            if let Ok(mut g) = self.port_mapping_scope.write() {
                *g = normalize_port_mapping_scope_lossy(&saved_sec.port_mapping_scope);
            }
            let sanitized_p2p_port =
                kuku_remote::p2p_config::sanitize_custom_p2p_port(saved_sec.custom_p2p_port);
            let sanitized_wan_host = kuku_remote::p2p_config::sanitize_external_wan_host(
                saved_sec.external_wan_host.as_deref(),
            );
            self.custom_p2p_port
                .store(sanitized_p2p_port, Ordering::SeqCst);
            if let Ok(mut g) = self.external_wan_host.write() {
                *g = sanitized_wan_host.clone();
            }
            self.external_wan_port
                .store(saved_sec.external_wan_port, Ordering::SeqCst);
            self.enable_local_upnp
                .store(saved_sec.enable_local_upnp, Ordering::SeqCst);
            kuku_remote::p2p_config::apply_p2p_port_config(
                sanitized_p2p_port,
                sanitized_wan_host.as_deref(),
                saved_sec.external_wan_port,
                saved_sec.enable_local_upnp,
            );
            self.require_piv_hardware_controller
                .store(saved_sec.require_piv_hardware_controller, Ordering::SeqCst);
            let _ = self.host_totp_vault.reload();
            let reloaded_totp_mode = if self.host_totp_vault.is_enabled() {
                if saved_sec.host_totp_mode.is_enabled() {
                    saved_sec.host_totp_mode
                } else {
                    kuku_proto::HostTotpMode::TotpOnly
                }
            } else {
                kuku_proto::HostTotpMode::Off
            };
            if let Ok(mut g) = self.host_totp_mode.write() {
                *g = reloaded_totp_mode;
            }
            self.require_totp_for_trusted
                .store(saved_sec.require_totp_for_trusted, Ordering::SeqCst);
            self.require_totp_even_with_piv
                .store(saved_sec.require_totp_even_with_piv, Ordering::SeqCst);
            self.require_totp_for_same_account
                .store(saved_sec.require_totp_for_same_account, Ordering::SeqCst);
            if let Ok(mut g) = self.wol_config.write() {
                *g = HostWolConfigState::from_persisted(&saved_sec);
            }
            self.targets_policy_epoch.fetch_add(1, Ordering::Relaxed);
        }
        if let Ok(reloaded_vault) =
            kuku_remote::TrustedControllerVault::load_or_create(&self.host_data_dir)
            && let Ok(mut g) = self.trusted_controllers.write()
        {
            *g = reloaded_vault;
        }
        self.invalidate_desktop_caps_cache();
        self.notify_guard_ui_changed();
    }

    pub fn current_filesystem_scope(&self) -> String {
        self.filesystem_scope
            .read()
            .ok()
            .map(|g| normalize_host_filesystem_scope(&g, &self.os_platform))
            .unwrap_or_else(|| normalize_host_filesystem_scope("", &self.os_platform))
    }

    pub fn set_filesystem_scope(&self, next_scope: &str) {
        let normalized = normalize_host_filesystem_scope(next_scope, &self.os_platform);
        if let Ok(mut g) = self.filesystem_scope.write() {
            *g = normalized;
        }
        self.filesystem_scope_explicit.store(true, Ordering::SeqCst);
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    #[allow(clippy::too_many_arguments)]
    pub fn set_terminal_and_mcp_options(
        &self,
        allow_remote_terminal: Option<bool>,
        allow_guest_power_control: Option<bool>,
        mcp_allowed: Option<bool>,
        mcp_allow_terminal_exec: Option<bool>,
        mcp_allow_file_read: Option<bool>,
        mcp_allow_file_write: Option<bool>,
        mcp_allow_screen_capture: Option<bool>,
        mcp_allow_gui_input: Option<bool>,
        filesystem_scope: Option<&str>,
    ) {
        if let Some(v) = allow_remote_terminal {
            self.allow_remote_terminal.store(v, Ordering::SeqCst);
        }
        if let Some(v) = allow_guest_power_control {
            self.allow_guest_power_control.store(v, Ordering::SeqCst);
        }
        if let Some(v) = mcp_allowed {
            self.mcp_allowed.store(v, Ordering::SeqCst);
        }
        if let Some(v) = mcp_allow_terminal_exec {
            self.mcp_allow_terminal_exec.store(v, Ordering::SeqCst);
        }
        if let Some(v) = mcp_allow_file_read {
            self.mcp_allow_file_read.store(v, Ordering::SeqCst);
        }
        if let Some(v) = mcp_allow_file_write {
            self.mcp_allow_file_write.store(v, Ordering::SeqCst);
        }
        if let Some(v) = mcp_allow_screen_capture {
            self.mcp_allow_screen_capture.store(v, Ordering::SeqCst);
        }
        if let Some(v) = mcp_allow_gui_input {
            self.mcp_allow_gui_input.store(v, Ordering::SeqCst);
        }
        if let Some(sc) = filesystem_scope {
            let normalized = normalize_host_filesystem_scope(sc, &self.os_platform);
            if let Ok(mut g) = self.filesystem_scope.write() {
                *g = normalized;
            }
            self.filesystem_scope_explicit.store(true, Ordering::SeqCst);
        }
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn record_wol_verification(
        &self,
        verified_at_ms: u64,
        verified_macs: Vec<String>,
        broadcast_addrs: Vec<String>,
        os_ready: bool,
    ) {
        let norm_macs = kuku_proto::cloud::normalize_wol_mac_list(&verified_macs);
        let norm_bcasts = kuku_proto::cloud::normalize_wol_broadcast_addrs(&broadcast_addrs);
        if let Ok(mut g) = self.wol_config.write() {
            g.verified_at_ms = if os_ready && !norm_macs.is_empty() {
                verified_at_ms
            } else {
                0
            };
            g.verified_macs = if os_ready { norm_macs.clone() } else { Vec::new() };
            g.verified_os_ready = os_ready && !norm_macs.is_empty();
            if os_ready && !norm_macs.is_empty() {
                g.selected_macs = norm_macs;
            }
            if !norm_bcasts.is_empty() {
                g.broadcast_addrs = norm_bcasts;
            }
            if !g.verified_os_ready || g.selected_macs != g.verified_macs {
                g.enabled = false;
            }
        }
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn set_wol_config(
        &self,
        enabled: bool,
        selected_macs: Vec<String>,
        broadcast_addrs: Vec<String>,
        bios_confirmed: bool,
    ) -> Result<(), String> {
        let norm_macs = kuku_proto::cloud::normalize_wol_mac_list(&selected_macs);
        let norm_bcasts = kuku_proto::cloud::normalize_wol_broadcast_addrs(&broadcast_addrs);
        {
            let mut g = self
                .wol_config
                .write()
                .map_err(|_| "wol_config lock poisoned".to_owned())?;
            if enabled {
                g.is_ready_to_enable(&norm_macs, bios_confirmed)?;
            } else if g.verified_macs != norm_macs {
                g.verified_at_ms = 0;
                g.verified_macs.clear();
                g.verified_os_ready = false;
            }
            g.enabled = enabled;
            g.selected_macs = norm_macs;
            g.broadcast_addrs = norm_bcasts;
            g.bios_confirmed = bios_confirmed;
        }
        self.persist_security_settings();
        self.notify_guard_ui_changed();
        Ok(())
    }

    pub fn wol_registration_tuple(&self) -> (bool, Vec<String>, Vec<String>) {
        if self.os_platform == "android" || self.os_platform == "ios" {
            return (false, Vec::new(), Vec::new());
        }
        self.wol_config
            .read()
            .map(|g| g.registration_tuple())
            .unwrap_or((false, Vec::new(), Vec::new()))
    }

    fn current_port_mapping_scope(&self) -> String {
        self.port_mapping_scope
            .read()
            .ok()
            .map(|g| normalize_port_mapping_scope_lossy(&g))
            .unwrap_or_else(default_port_mapping_scope)
    }

    pub fn set_port_mapping_options(
        &self,
        allow_port_mapping: Option<bool>,
        port_mapping_scope: Option<String>,
    ) -> Result<AgentHostStatusView, String> {
        let validated_scope = match port_mapping_scope {
            Some(ref raw) => match raw.trim() {
                "routable" => Some("routable".to_owned()),
                "lan_private_only" => Some("lan_private_only".to_owned()),
                "loopback_only" => Some("loopback_only".to_owned()),
                "disabled" => Some("disabled".to_owned()),
                other => {
                    return Err(format!(
                        "INVALID_ARGUMENT: invalid port_mapping_scope '{other}'; expected 'routable', 'lan_private_only', 'loopback_only', or 'disabled'"
                    ));
                }
            },
            None => None,
        };

        let mut changed = false;
        if let Some(allow) = allow_port_mapping
            && self.allow_port_mapping.swap(allow, Ordering::SeqCst) != allow
        {
            changed = true;
        }
        if let Some(scope) = validated_scope
            && let Ok(mut g) = self.port_mapping_scope.write()
            && *g != scope
        {
            *g = scope;
            changed = true;
        }

        if changed {
            self.targets_policy_epoch.fetch_add(1, Ordering::SeqCst);
            self.record_local_audit(
                "host_port_mapping_options_updated",
                "local_ui",
                Some(&format!(
                    "allow_port_mapping={} port_mapping_scope={}",
                    self.allow_port_mapping.load(Ordering::SeqCst),
                    self.current_port_mapping_scope()
                )),
            );
        }
        self.persist_security_settings();
        self.notify_guard_ui_changed();
        Ok(self.status_view())
    }

    pub fn preferred_krp_port(&self) -> u16 {
        let p = self.custom_p2p_port.load(Ordering::SeqCst);
        if p >= 1024 {
            p
        } else {
            kuku_proto::DEFAULT_KRP_PORT
        }
    }

    pub fn set_p2p_port_settings(
        &self,
        custom_p2p_port: u16,
        external_wan_host: Option<String>,
        external_wan_port: u16,
        enable_local_upnp: bool,
    ) -> Result<bool, String> {
        if custom_p2p_port != 0 && custom_p2p_port < 1024 {
            return Err("INVALID_ARGUMENT: P2P 端口需为 0 (默认 17582) 或 1024–65535".to_owned());
        }
        let clean_host = kuku_remote::p2p_config::sanitize_external_wan_host(
            external_wan_host.as_deref(),
        );
        if external_wan_host
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            && clean_host.is_none()
        {
            return Err("INVALID_ARGUMENT: 公网映射地址/域名格式无效".to_owned());
        }
        let prev_pref = self.preferred_krp_port();
        let prev_upnp = self.enable_local_upnp.swap(enable_local_upnp, Ordering::SeqCst);
        self.custom_p2p_port.store(custom_p2p_port, Ordering::SeqCst);
        self.external_wan_port.store(external_wan_port, Ordering::SeqCst);
        if let Ok(mut g) = self.external_wan_host.write() {
            *g = clean_host.clone();
        }
        kuku_remote::p2p_config::apply_p2p_port_config(
            custom_p2p_port,
            clean_host.as_deref(),
            external_wan_port,
            enable_local_upnp,
        );
        if prev_upnp != enable_local_upnp {
            if !enable_local_upnp {
                kuku_remote::portmap::invalidate_portmap_cache();
            }
            kuku_remote::portmap::trigger_portmap_refresh_now();
        }
        self.persist_security_settings();
        self.notify_guard_ui_changed();
        Ok(self.preferred_krp_port() != prev_pref)
    }

    pub fn mark_hosting_remembered(&self, remembered: bool) {
        self.hosting_remembered.store(remembered, Ordering::SeqCst);
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn should_auto_restore_hosting(&self) -> bool {
        self.remember_hosting_state.load(Ordering::SeqCst)
            && self.hosting_remembered.load(Ordering::SeqCst)
    }

    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray.load(Ordering::SeqCst)
    }

    pub fn silent_autostart(&self) -> bool {
        self.silent_autostart.load(Ordering::SeqCst)
    }

    pub fn is_lan_only_mode(&self) -> bool {
        self.lan_only_mode.load(Ordering::SeqCst)
    }

    pub fn is_lan_allow_overlay_mesh(&self) -> bool {
        self.lan_allow_overlay_mesh.load(Ordering::SeqCst)
    }

    pub fn current_guard_banner_mode(&self) -> String {
        self.guard_banner_mode
            .read()
            .ok()
            .map(|g| normalize_guard_banner_mode(&g))
            .unwrap_or_else(default_guard_banner_mode)
    }

    pub fn current_mobile_guard_overlay_mode(&self) -> String {
        self.mobile_guard_overlay_mode
            .read()
            .ok()
            .map(|g| normalize_mobile_guard_overlay_mode(&g))
            .unwrap_or_else(default_mobile_guard_overlay_mode)
    }

    pub fn set_mobile_guard_overlay_mode(&self, mode: &str) {
        let normalized = normalize_mobile_guard_overlay_mode(mode);
        let mut changed = false;
        if let Ok(mut g) = self.mobile_guard_overlay_mode.write()
            && *g != normalized
        {
            *g = normalized;
            changed = true;
        }
        if changed {
            self.persist_security_settings();
            self.notify_guard_ui_changed();
        }
    }

    pub fn is_sensitive_app_privacy_shield_enabled(&self) -> bool {
        self.sensitive_app_privacy_shield.load(Ordering::SeqCst)
    }

    pub fn is_mic_uplink_allowed(&self) -> bool {
        self.allow_mic_uplink.load(Ordering::SeqCst)
    }

    pub fn allow_host_hybrid_gfx(&self) -> bool {
        self.allow_host_hybrid_gfx.load(Ordering::SeqCst)
    }

    pub fn set_allow_host_hybrid_gfx(&self, allow: bool) -> bool {
        let prev = self.allow_host_hybrid_gfx.swap(allow, Ordering::SeqCst);
        kuku_remote::gfx_hybrid::set_host_allows_hybrid_gfx(allow);
        if prev != allow {
            self.persist_security_settings();
            self.targets_policy_epoch.fetch_add(1, Ordering::Relaxed);
            self.invalidate_desktop_caps_cache();
        }
        self.notify_guard_ui_changed();
        allow
    }

    pub fn video_encoder_preference(&self) -> kuku_remote::win_enc::HostVideoEncoderPreference {
        self.video_encoder_preference
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_video_encoder_preference(
        &self,
        mut pref: kuku_remote::win_enc::HostVideoEncoderPreference,
    ) -> Result<kuku_remote::win_enc::HostVideoEncoderPreference, String> {
        pref.adapter_key = pref
            .adapter_key
            .take()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if let Ok(mut g) = self.video_encoder_preference.write() {
            *g = pref.clone();
        }
        self.persist_security_settings();
        kuku_remote::win_enc::set_active_win_encoder_preference(pref.clone());
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.encoder",
            &format!(
                "updated host video encoder preference: backend={:?} adapter_key={:?} fallback_on_failure={}",
                pref.backend, pref.adapter_key, pref.fallback_on_failure
            ),
        );
        self.notify_guard_ui_changed();
        Ok(pref)
    }

    pub fn set_allow_mic_uplink(&self, allow: bool) {
        let prev = self.allow_mic_uplink.swap(allow, Ordering::SeqCst);
        self.mic_uplink.set_allow_mic_uplink(allow);
        if prev != allow {
            self.persist_security_settings();
        }
        self.notify_guard_ui_changed();
    }

    pub fn host_mute_mic_uplink_now(&self, reason: Option<&str>) -> bool {
        let changed = self.mic_uplink.host_mute(reason);
        if changed {
            self.notify_guard_ui_changed();
        }
        changed
    }

    pub fn mic_uplink_status_snapshot(&self) -> crate::mic_uplink::MicUplinkHostStatus {
        self.mic_uplink.status_snapshot()
    }

    pub fn set_sensitive_app_privacy_shield(&self, enabled: bool) {
        let prev = self
            .sensitive_app_privacy_shield
            .swap(enabled, Ordering::SeqCst);
        if enabled {
            self.mic_uplink.host_mute(Some("privacy_shield"));
        }
        if prev != enabled {
            self.persist_security_settings();
        }
        #[cfg(target_os = "android")]
        {
            android_jni_bridge::try_set_privacy_shield_enabled_jni(enabled);
        }
        self.notify_guard_ui_changed();
    }

    pub fn record_mobile_antifraud_ack(&self, user_id: Option<&str>) {
        let clean_uid = user_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                is_mobile_self_account_only_for_platform(&self.os_platform, &self.host_data_dir)
                    .then(|| UNSIGNED_LAN_ANTIFRAUD_SCOPE.to_owned())
            });
        if let Ok(mut g) = self.mobile_antifraud_acked_user_id.write() {
            *g = clean_uid;
        }
        self.mobile_antifraud_acked_at_ms
            .store(now_epoch_ms().max(1), Ordering::SeqCst);
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn clear_mobile_antifraud_ack(&self) {
        if let Ok(mut g) = self.mobile_antifraud_acked_user_id.write() {
            *g = None;
        }
        self.mobile_antifraud_acked_at_ms.store(0, Ordering::SeqCst);
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn has_valid_mobile_antifraud_ack(
        &self,
        current_user_id: Option<&str>,
        self_account_only: bool,
    ) -> bool {
        if self.mobile_antifraud_acked_at_ms.load(Ordering::SeqCst) == 0 {
            return false;
        }
        let stored_uid = self
            .mobile_antifraud_acked_user_id
            .read()
            .ok()
            .and_then(|g| g.clone());
        let cur_uid = current_user_id
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if self_account_only {
            match (stored_uid.as_deref(), cur_uid) {
                (Some(a), Some(b)) => a != UNSIGNED_LAN_ANTIFRAUD_SCOPE && a == b,
                (Some(UNSIGNED_LAN_ANTIFRAUD_SCOPE), None) => true,
                _ => false,
            }
        } else {
            stored_uid.as_deref() == cur_uid
                || (cur_uid.is_none() && stored_uid.as_deref() == Some(UNSIGNED_LAN_ANTIFRAUD_SCOPE))
        }
    }

    /// Updates `lan_only_mode`, `lan_allow_overlay_mesh`, and/or `guard_banner_mode`, persists
    /// `host_security.json`, refreshes guard UI visibility, and returns
    /// `(prev_lan_only, next_lan_only, prev_allow_overlay, next_allow_overlay)`.
    pub fn set_lan_only_and_guard_banner_options_with_overlay(
        &self,
        lan_only_mode: Option<bool>,
        guard_banner_mode: Option<&str>,
        lan_allow_overlay_mesh: Option<bool>,
    ) -> (bool, bool, bool, bool) {
        let prev_lan_only = self.lan_only_mode.load(Ordering::SeqCst);
        let mut next_lan_only = prev_lan_only;
        let prev_allow_overlay = self.lan_allow_overlay_mesh.load(Ordering::SeqCst);
        let mut next_allow_overlay = prev_allow_overlay;
        let mut changed = false;
        if let Some(v) = lan_only_mode {
            next_lan_only = v;
            if prev_lan_only != v {
                self.lan_only_mode.store(v, Ordering::SeqCst);
                changed = true;
            }
        }
        if let Some(v) = lan_allow_overlay_mesh {
            next_allow_overlay = v;
            if prev_allow_overlay != v {
                self.lan_allow_overlay_mesh.store(v, Ordering::SeqCst);
                changed = true;
            }
        }
        if let Some(raw_mode) = guard_banner_mode {
            let normalized = normalize_guard_banner_mode(raw_mode);
            if let Ok(mut g) = self.guard_banner_mode.write()
                && *g != normalized
            {
                *g = normalized;
                changed = true;
            }
        }
        self.persist_security_settings();
        if changed {
            self.record_local_audit(
                "host_lan_guard_options_updated",
                "local_ui",
                Some(&format!(
                    "lan_only={} lan_allow_overlay={} guard_banner_mode={}",
                    next_lan_only,
                    next_allow_overlay,
                    self.current_guard_banner_mode()
                )),
            );
        }
        self.notify_guard_ui_changed();
        (
            prev_lan_only,
            next_lan_only,
            prev_allow_overlay,
            next_allow_overlay,
        )
    }

    /// Updates `lan_only_mode` and/or `guard_banner_mode`, persists `host_security.json`,
    /// refreshes guard UI visibility, and returns `(prev_lan_only, next_lan_only)`.
    pub fn set_lan_only_and_guard_banner_options(
        &self,
        lan_only_mode: Option<bool>,
        guard_banner_mode: Option<&str>,
    ) -> (bool, bool) {
        let (prev_lan, next_lan, _, _) = self.set_lan_only_and_guard_banner_options_with_overlay(
            lan_only_mode,
            guard_banner_mode,
            None,
        );
        (prev_lan, next_lan)
    }

    /// Immediately disconnects any currently active non-LAN (`!is_lan`) controller sessions and
    /// rejects any pending non-LAN manual approvals while keeping existing LAN sessions intact.
    pub fn disconnect_non_lan_controllers(&self, reason: &str) -> usize {
        let allow_overlay = self.is_lan_allow_overlay_mesh();
        let mut rejected_pending = false;
        if let Ok(mut pending) = self.pending_approvals.lock() {
            let mut idx = 0;
            while idx < pending.len() {
                if !kuku_remote::is_lan_only_allowed_peer_desc_with_policy(
                    &pending[idx].view.peer_addr,
                    allow_overlay,
                ) {
                    let slot = pending.remove(idx);
                    let _ = slot.tx.send(false);
                    rejected_pending = true;
                } else {
                    idx += 1;
                }
            }
        }

        let (removed_ids, became_empty) = if let Ok(mut list) = self.active_controllers.write() {
            let mut removed = Vec::new();
            list.retain(|s| {
                let is_lan = !s.is_relay
                    && (kuku_remote::is_lan_only_allowed_peer_desc_with_policy(
                        &s.peer_addr,
                        allow_overlay,
                    ) || (s.is_lan && !kuku_remote::is_overlay_peer_desc(&s.peer_addr)));
                if is_lan {
                    true
                } else {
                    removed.push(s.session_id.clone());
                    false
                }
            });
            (removed, list.is_empty())
        } else {
            (Vec::new(), false)
        };

        if removed_ids.is_empty() {
            if rejected_pending {
                self.notify_guard_ui_changed();
            }
            return 0;
        }

        if let Ok(mut tk) = self.targeted_kicked_sessions.write() {
            let msg = ("lan_only_policy".to_owned(), reason.to_owned());
            for sid in &removed_ids {
                tk.insert(sid.clone(), msg.clone());
            }
        }
        if became_empty {
            self.safety_notice_session_max_rank
                .store(0, Ordering::Release);
            kuku_remote::rotate_host_reconnect_secret_epoch();
        }
        let now_ms = now_epoch_ms();
        let expire_at = now_ms.saturating_add(KICKED_RECONNECT_COOLDOWN_MS);
        if let Ok(mut meta) = self.session_handoff_meta.write() {
            if let Ok(mut cd) = self.kicked_client_cooldowns.lock() {
                cd.retain(|_, &mut exp| exp > now_ms);
                for sid in &removed_ids {
                    if let Some(entry) = meta.remove(sid) {
                        let cid = entry.client_id.trim();
                        if !cid.is_empty() {
                            cd.insert(format!("cid:{cid}"), expire_at);
                        }
                        if let Some(pk) = entry
                            .controller_pubkey_hex
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            cd.insert(format!("pk:{}", pk.to_ascii_lowercase()), expire_at);
                        }
                    }
                }
            } else {
                for sid in &removed_ids {
                    meta.remove(sid);
                }
            }
        }
        if let Ok(mut pend) = self.pending_handoffs.write() {
            for sid in &removed_ids {
                pend.remove(sid);
            }
        }
        if let Ok(mut g) = self.last_disconnect_reason.write() {
            *g = Some(reason.to_owned());
        }
        self.kick_notify.notify_waiters();

        if became_empty {
            self.blackout_enabled.store(false, Ordering::SeqCst);
            self.mic_uplink.host_mute(Some("all_controllers_disconnected"));
            self.clear_queued_audio();
            #[cfg(target_os = "android")]
            {
                self.release_all_held_android_inputs();
                self.sync_android_blackout(false);
            }
            if self.is_desktop_host() {
                self.release_all_held_desktop_inputs_with_force(true);
                let _ = desktop_host::set_host_cursor_hidden("all", false);
                desktop_host::set_cursor_capture_enabled(false);
                let _ = desktop_host::set_privacy_blackout(false);
                desktop_host::restore_all_display_resolutions();
                desktop_host::stop_capture();
                self.clear_cached_desktop_frame();
                self.desktop_last_poll_ms.store(0, Ordering::Relaxed);
                if let Ok(mut g) = self.desktop_active_display.write() {
                    *g = None;
                }
            }
        }
        self.sync_desktop_power_keepawake();
        self.notify_guard_ui_changed();
        removed_ids.len()
    }

    pub fn set_host_preferences(
        &self,
        remember_hosting_state: Option<bool>,
        close_to_tray: Option<bool>,
        silent_autostart: Option<bool>,
    ) {
        if let Some(v) = remember_hosting_state {
            self.remember_hosting_state.store(v, Ordering::SeqCst);
            if !v {
                self.hosting_remembered.store(false, Ordering::SeqCst);
            } else if !self.is_shield_paused() && self.krp_port() > 0 {
                self.hosting_remembered.store(true, Ordering::SeqCst);
            }
        }
        if let Some(v) = close_to_tray {
            self.close_to_tray.store(v, Ordering::SeqCst);
        }
        if let Some(v) = silent_autostart {
            self.silent_autostart.store(v, Ordering::SeqCst);
        }
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn set_headless_virtual_display(&self, enabled: bool) {
        self.headless_virtual_display.store(enabled, Ordering::SeqCst);
        crate::desktop_host::set_headless_virtual_display_enabled(enabled);
        self.persist_security_settings();
        self.invalidate_desktop_caps_cache();
        self.notify_guard_ui_changed();
    }

    pub fn set_linux_prefer_drm_capture(&self, enabled: bool) {
        self.linux_prefer_drm_capture.store(enabled, Ordering::SeqCst);
        crate::desktop_host::set_linux_prefer_drm_capture(enabled);
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn is_linux_close_portal_on_idle(&self) -> bool {
        self.linux_close_portal_on_idle.load(Ordering::SeqCst)
    }

    pub fn set_linux_close_portal_on_idle(&self, enabled: bool) {
        self.linux_close_portal_on_idle
            .store(enabled, Ordering::SeqCst);
        crate::desktop_host::set_linux_close_portal_on_idle(enabled);
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    fn sync_desktop_power_keepawake(&self) {
        if self.is_desktop_host() {
            let listening = !self.is_shield_paused() && self.krp_port() > 0;
            let active_count = self.active_controller_count();
            desktop_host::sync_host_power_keepawake(listening, active_count);
        }
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn ensure_desktop_display_capture_started(
        &self,
        mon: &DesktopMonitorInfo,
        require_non_zero_seq: bool,
    ) {
        let (eff_w, eff_h) = mon.effective_pixel_resolution();
        let need_start = self
            .desktop_active_display
            .read()
            .ok()
            .is_none_or(|g| {
                g.as_ref().is_none_or(|(id, nid, w, h)| {
                    id != &mon.id || *nid != mon.native_id || *w != eff_w || *h != eff_h
                })
            })
            || (require_non_zero_seq
                && desktop_host::latest_capture_seq() == 0
                && desktop_host::latest_h264_seq() == 0);
        if need_start
            && desktop_host::ensure_capture_started(mon, mon.refresh_rate.clamp(30, 144))
            && let Ok(mut g) = self.desktop_active_display.write()
        {
            *g = Some((mon.id.clone(), mon.native_id, eff_w, eff_h));
        }
    }

    fn is_still_empty_for_gen(&self, gen_snapshot: u64) -> bool {
        self.controller_connect_gen.load(Ordering::Acquire) == gen_snapshot
            && self
                .active_controllers
                .read()
                .is_ok_and(|l| l.is_empty())
    }

    pub fn active_controller_count(&self) -> usize {
        self.active_controllers
            .read()
            .map(|g| g.len())
            .unwrap_or(0)
    }

    fn check_and_record_session_safety_notice(
        &self,
        notice: &kuku_remote::server::SessionSafetyNotice,
    ) -> bool {
        let active_count = self.active_controller_count();
        let incoming_rank = safety_notice_severity_rank(&notice.level);
        let prev_rank = self.safety_notice_session_max_rank.load(Ordering::Acquire);
        if !should_dispatch_session_safety_notice(
            active_count,
            prev_rank,
            incoming_rank,
            notice.require_ack,
        ) {
            return false;
        }
        if active_count == 0 {
            self.safety_notice_session_max_rank
                .store(incoming_rank, Ordering::Release);
        } else {
            self.safety_notice_session_max_rank
                .fetch_max(incoming_rank, Ordering::AcqRel);
        }
        true
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    fn format_activity_zh(kind: &str, detail: Option<&str>) -> String {
        let short_detail = detail
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                Path::new(s)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(s)
            });
        match kind {
            "mouse_click" => "鼠标点击操作中".to_owned(),
            "mouse_move" => "鼠标指针移动中".to_owned(),
            "mouse_scroll" => "鼠标滚轮浏览中".to_owned(),
            "keyboard_input" => "正在输入键盘按键".to_owned(),
            "shortcut_combo" => match short_detail {
                Some(d) => format!("触发系统快捷键 ({d})"),
                None => "触发系统快捷键".to_owned(),
            },
            "touch_control" => "正在触控屏幕".to_owned(),
            "system_nav" => "触发系统导航操作".to_owned(),
            "gamepad_input" => "手柄操控中".to_owned(),
            "clipboard_sync" => "正在同步系统剪贴板".to_owned(),
            "file_upload" => match short_detail {
                Some(d) => format!("正在发送文件: {d}"),
                None => "正在向本机发送文件".to_owned(),
            },
            "apk_install" => match short_detail {
                Some(d) => format!("正在安装应用: {d}"),
                None => "正在远程安装应用".to_owned(),
            },
            "file_download" => match short_detail {
                Some(d) => format!("正在读取文件: {d}"),
                None => "正在读取本机文件".to_owned(),
            },
            "launch_app" => match short_detail {
                Some(d) => format!("正在启动应用: {d}"),
                None => "正在启动本机应用".to_owned(),
            },
            "privacy_blackout" => "已开启防窥黑屏托管".to_owned(),
            "terminal_session" => "远程终端交互中".to_owned(),
            "mcp_command" => "AI MCP 指令执行中".to_owned(),
            "idle_connected" => "后台保活连接（未观看屏幕）".to_owned(),
            _ => "正在实时观看屏幕".to_owned(),
        }
    }

    pub fn notify_guard_ui_changed(&self) {
        if let Some(ui) = self.ui_port.read().ok().and_then(|g| g.clone()) {
            #[cfg(not(mobile))]
            ui.refresh_tray_and_guard();
            #[cfg(mobile)]
            ui.emit_json("agent-host-guard-updated", serde_json::Value::Null);
            #[cfg(target_os = "android")]
            self.sync_android_guard_overlay();
        }
    }

    #[cfg(target_os = "android")]
    fn sync_android_guard_overlay(&self) {
        let (count, peer_name, activity_text) = self
            .active_controllers
            .read()
            .ok()
            .map(|list| {
                let c = list.len();
                if let Some(first) = list.first() {
                    let act = Self::format_activity_zh(
                        &first.last_activity_kind,
                        first.last_activity_detail.as_deref(),
                    );
                    (c, first.client_name.clone(), act)
                } else {
                    (0, String::new(), String::new())
                }
            })
            .unwrap_or((0, String::new(), String::new()));

        let pending = self.current_pending_approval_view();
        let overlay_mode = self.current_mobile_guard_overlay_mode();
        let standby_active = !self.is_shield_paused()
            && self.krp_port() > 0
            && self.android_capturing.load(Ordering::Relaxed);
        let privacy_shield_enabled = self.is_sensitive_app_privacy_shield_enabled();
        let pending_request_id = pending.as_ref().map(|p| p.request_id.as_str()).unwrap_or("");
        let pending_client_name = pending.as_ref().map(|p| p.client_name.as_str()).unwrap_or("");
        let pending_client_platform = pending
            .as_ref()
            .map(|p| p.client_platform.as_str())
            .unwrap_or("");
        let pending_peer_addr = pending.as_ref().map(|p| p.peer_addr.as_str()).unwrap_or("");
        let pending_expires_at_ms = pending.as_ref().map(|p| p.expires_at_ms).unwrap_or(0);
        if android_jni_bridge::try_sync_remote_guard_state_jni(
            count.min(i32::MAX as usize) as i32,
            &peer_name,
            &activity_text,
            &overlay_mode,
            privacy_shield_enabled,
            standby_active,
            pending_request_id,
            pending_client_name,
            pending_client_platform,
            pending_expires_at_ms.min(i64::MAX as u64) as i64,
        ) {
            return;
        }
        if let Ok(resp) = self.call_android_agent_plugin(
            "syncRemoteGuardState",
            serde_json::json!({
                "activeCount": count,
                "controllerName": peer_name,
                "activityLabel": activity_text,
                "overlayMode": overlay_mode,
                "privacyShieldEnabled": privacy_shield_enabled,
                "standbyActive": standby_active,
                "pendingRequestId": pending_request_id,
                "pendingClientName": pending_client_name,
                "pendingClientPlatform": pending_client_platform,
                "pendingPeerAddr": pending_peer_addr,
                "pendingExpiresAtMs": pending_expires_at_ms,
            }),
        ) {
            if let Some(apr_id) = resp
                .get("pendingApprovalRequestId")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && let Some(apr_ok) = resp
                    .get("pendingApprovalAccepted")
                    .and_then(|v| v.as_bool())
            {
                let _ = self.resolve_manual_approval(apr_id, apr_ok);
            }
            if let Some(reason) = resp
                .get("pendingDisconnectReason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.trim().is_empty())
                && let Some(ui) = self.ui_port.read().ok().and_then(|g| g.clone())
            {
                self.handle_android_disconnect_reason(&*ui, reason);
            }
        }
    }

    pub fn set_security_pin(&self, pin: Option<String>) {
        let cleaned = pin.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        if let Ok(mut g) = self.security_pin.write() {
            *g = cleaned;
        }
        // Dynamic Security Code and Custom Password coexist independently:
        // setting or clearing `security_pin` NEVER alters `self.dynamic_token_enabled`.
        kuku_remote::clear_host_auth_brute_force_lockout(&self.host_id);
        kuku_remote::rotate_host_reconnect_secret_epoch();
        self.persist_security_settings();
        self.record_local_audit("security_pin_updated", "local_ui", None);
        self.notify_guard_ui_changed();
    }

    pub fn set_security_options(
        &self,
        dynamic_token_enabled: Option<bool>,
        manual_approval_enabled: Option<bool>,
        require_verify_for_same_account: Option<bool>,
    ) {
        if let Some(v) = dynamic_token_enabled {
            self.dynamic_token_enabled.store(v, Ordering::SeqCst);
            if v
                && let Ok(mut st) = self.dynamic_token_state.lock()
            {
                st.ensure_current(now_epoch_ms());
            }
        }
        if let Some(v) = manual_approval_enabled {
            self.manual_approval_enabled.store(v, Ordering::SeqCst);
        }
        if let Some(v) = require_verify_for_same_account {
            self.require_verify_for_same_account.store(v, Ordering::SeqCst);
        }
        kuku_remote::clear_host_auth_brute_force_lockout(&self.host_id);
        kuku_remote::rotate_host_reconnect_secret_epoch();
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn rotate_dynamic_token_now(&self) {
        if let Ok(mut st) = self.dynamic_token_state.lock() {
            st.rotate_now(now_epoch_ms());
        }
        self.dynamic_token_enabled.store(true, Ordering::SeqCst);
        kuku_remote::clear_host_auth_brute_force_lockout(&self.host_id);
        kuku_remote::rotate_host_reconnect_secret_epoch();
        self.persist_security_settings();
        self.notify_guard_ui_changed();
    }

    pub fn set_require_piv_hardware_controller(&self, required: bool) {
        self.require_piv_hardware_controller
            .store(required, Ordering::SeqCst);
        kuku_remote::clear_host_auth_brute_force_lockout(&self.host_id);
        kuku_remote::rotate_host_reconnect_secret_epoch();
        self.persist_security_settings();
        self.record_local_audit(
            if required {
                "require_piv_hardware_controller_enabled"
            } else {
                "require_piv_hardware_controller_disabled"
            },
            "local_ui",
            None,
        );
        self.notify_guard_ui_changed();
    }

    pub fn is_agent_only_mode_enabled(&self) -> bool {
        self.agent_only_mode_enabled.load(Ordering::SeqCst)
    }

    pub fn set_agent_only_mode(
        &self,
        enabled: bool,
        unlock_pin: Option<&str>,
    ) -> Result<(), String> {
        if !enabled
            && let Ok(guard) = self.security_pin.read()
            && let Some(ref expected) = *guard
        {
            let expected_trimmed = expected.trim();
            if !expected_trimmed.is_empty() {
                let given = unlock_pin.map(str::trim).unwrap_or("");
                if given.is_empty() {
                    return Err(
                        "AGENT_ONLY_UNLOCK_PIN_REQUIRED: 请输入本机连接密码以关闭纯被控模式"
                            .to_owned(),
                    );
                }
                if !constant_time_str_eq(given, expected_trimmed) {
                    return Err(
                        "AGENT_ONLY_UNLOCK_PIN_INVALID: 本机连接密码错误，无法关闭纯被控模式"
                            .to_owned(),
                    );
                }
            }
        }
        self.agent_only_mode_enabled.store(enabled, Ordering::SeqCst);
        self.persist_security_settings();
        self.record_local_audit(
            "agent_only_mode_updated",
            "local_ui",
            Some(if enabled { "enabled" } else { "disabled" }),
        );
        self.notify_guard_ui_changed();
        Ok(())
    }

    pub fn set_self_hosted_enforced(&self, enforced: bool) {
        self.self_hosted_enforced.store(enforced, Ordering::SeqCst);
    }

    pub fn has_static_pin(&self) -> bool {
        self.security_pin
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|p| !p.trim().is_empty()))
            .unwrap_or(false)
    }

    /// Independent Dynamic Security Code state: coexists freely alongside Custom Password (`security_pin`).
    pub fn effective_dynamic_token_enabled(&self) -> bool {
        self.dynamic_token_enabled.load(Ordering::SeqCst)
    }

    pub fn has_any_active_verification(&self) -> bool {
        self.has_static_pin()
            || self.effective_dynamic_token_enabled()
            || !self.is_shield_paused()
    }

    pub fn has_explicit_local_verification(&self) -> bool {
        self.has_static_pin()
            || self.effective_dynamic_token_enabled()
            || self.manual_approval_enabled.load(Ordering::SeqCst)
            || self.is_host_totp_enabled()
    }

    pub fn is_unsigned_mobile_lan_mode(&self) -> bool {
        is_mobile_self_account_only_for_platform(&self.os_platform, &self.host_data_dir)
            && self.bound_account_user_id().is_none()
    }

    pub fn has_pending_approval(&self) -> bool {
        self.current_pending_approval_view().is_some()
    }

    pub fn current_pending_approval_view(&self) -> Option<PendingControlApprovalView> {
        let now_ms = now_epoch_ms();
        let Ok(mut list) = self.pending_approvals.lock() else {
            return None;
        };
        list.retain(|s| s.view.expires_at_ms > now_ms && !s.tx.is_closed());
        list.first().map(|s| s.view.clone())
    }

    pub fn list_trusted_controllers(&self) -> Vec<kuku_proto::TrustedControllerEntry> {
        self.trusted_controllers
            .read()
            .map(|v| v.list_active(now_epoch_ms()))
            .unwrap_or_default()
    }

    pub fn revoke_trusted_controller(&self, id_or_pubkey: &str) -> bool {
        let removed = self
            .trusted_controllers
            .read()
            .is_ok_and(|v| v.revoke(id_or_pubkey, now_epoch_ms()));
        if removed {
            kuku_remote::rotate_host_reconnect_secret_epoch();
            self.record_local_audit(
                "trusted_controller_revoked",
                "local_ui",
                Some(&format!("target={}", id_or_pubkey.trim())),
            );
            self.notify_guard_ui_changed();
        }
        removed
    }

    pub fn clear_trusted_controllers(&self) -> usize {
        let count = self
            .trusted_controllers
            .read()
            .map(|v| v.clear_all(now_epoch_ms()))
            .unwrap_or(0);
        if count > 0 {
            kuku_remote::rotate_host_reconnect_secret_epoch();
            self.record_local_audit(
                "trusted_controllers_cleared",
                "local_ui",
                Some(&format!("count={count}")),
            );
            self.notify_guard_ui_changed();
        }
        count
    }

    pub fn list_security_audit_logs(&self, limit: usize) -> Vec<kuku_proto::SecurityAuditRecord> {
        kuku_remote::read_recent_security_audit_records(&self.host_data_dir, limit)
    }

    fn record_local_audit(&self, event: &str, session_id: &str, detail: Option<&str>) {
        kuku_remote::append_security_audit_record(&self.host_data_dir, event, session_id, detail);
    }

    pub fn resolve_manual_approval(&self, request_id: &str, approved: bool) -> bool {
        let mut taken: Option<PendingApprovalSlot> = None;
        if let Ok(mut list) = self.pending_approvals.lock() {
            let now_ms = now_epoch_ms();
            list.retain(|s| s.view.expires_at_ms > now_ms && !s.tx.is_closed());
            if let Some(pos) = list.iter().position(|s| s.view.request_id == request_id) {
                taken = Some(list.remove(pos));
            }
        }
        if let Some(slot) = taken {
            let _ = slot.tx.send(approved);
            self.notify_guard_ui_changed();
            return true;
        }
        false
    }

    pub fn expire_manual_approval(&self, request_id: &str) {
        let mut removed = false;
        if let Ok(mut list) = self.pending_approvals.lock() {
            let before = list.len();
            let now_ms = now_epoch_ms();
            list.retain(|s| {
                s.view.request_id != request_id
                    && s.view.expires_at_ms > now_ms
                    && !s.tx.is_closed()
            });
            removed = list.len() != before;
        }
        if removed {
            self.notify_guard_ui_changed();
        }
    }

    pub fn krp_port(&self) -> u16 {
        self.krp_port.load(Ordering::SeqCst)
    }

    pub fn is_shield_paused(&self) -> bool {
        self.shield_paused.load(Ordering::SeqCst)
    }

    fn clear_cached_desktop_frame(&self) {
        if let Ok(mut g) = self.latest_frame.write() {
            *g = (0, 0, 0, 0, Arc::new(Vec::new()));
        }
        self.last_frame_seq.store(0, Ordering::SeqCst);
    }

    pub fn push_frame_rgba(&self, width: u32, height: u32, rotation_deg: u16, rgba: Arc<Vec<u8>>) {
        if self.os_platform == "android"
            && self.h264_queue.lock().ok().is_some_and(|q| q.is_empty())
            && self.latest_idr_unit.lock().ok().is_some_and(|u| u.is_none())
        {
            self.android_h264_encoder_active
                .store(false, Ordering::Relaxed);
        }
        let next_seq = self.last_frame_seq.fetch_add(1, Ordering::SeqCst) + 1;
        if let Ok(mut vd) = self.video_dimensions.write() {
            *vd = (width, height);
        }
        if let Ok(mut g) = self.latest_frame.write() {
            *g = (width, height, next_seq, rotation_deg, rgba);
        }
        self.frame_notify.notify_waiters();
    }

    pub fn push_frame_h264(
        &self,
        width: u32,
        height: u32,
        rotation_deg: u16,
        keyframe: bool,
        annex_b: Arc<Vec<u8>>,
    ) {
        self.push_frame_video(width, height, rotation_deg, keyframe, false, annex_b);
    }

    pub fn push_audio_pcm16_interleaved(&self, samples: &[i16]) {
        if samples.len() < 2 || !samples.len().is_multiple_of(2) {
            return;
        }
        let encoded_pkt = {
            let Ok(mut enc) = self.audio_encoder.lock() else {
                return;
            };
            enc.encode_frame(samples)
        };
        if let Some(pkt) = encoded_pkt {
            let seq = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
            self.last_audio_push_ms
                .store(now_epoch_ms(), Ordering::Relaxed);
            if let Ok(mut q) = self.audio_ring.lock() {
                while q.len() >= 28 {
                    q.pop_front();
                }
                q.push_back((seq, Arc::new(pkt)));
            }
            self.frame_notify.notify_waiters();
        }
    }

    pub fn push_audio_pcm24k_le(&self, raw_pcm_bytes: &[u8]) {
        if raw_pcm_bytes.len() < 4 || !raw_pcm_bytes.len().is_multiple_of(4) {
            return;
        }
        let sample_len = raw_pcm_bytes.len() / 2;
        if sample_len <= 960 {
            let mut stack_samples = [0i16; 960];
            for (dst, &pair) in stack_samples[..sample_len]
                .iter_mut()
                .zip(raw_pcm_bytes.as_chunks::<2>().0.iter())
            {
                *dst = i16::from_le_bytes(pair);
            }
            self.push_audio_pcm16_interleaved(&stack_samples[..sample_len]);
        } else {
            let mut samples = Vec::with_capacity(sample_len);
            for &pair in raw_pcm_bytes.as_chunks::<2>().0 {
                samples.push(i16::from_le_bytes(pair));
            }
            self.push_audio_pcm16_interleaved(&samples);
        }
    }

    fn clear_queued_audio(&self) {
        self.last_audio_push_ms.store(0, Ordering::Relaxed);
        if let Ok(mut q) = self.audio_ring.lock() {
            q.clear();
        }
    }

    #[cfg(target_os = "android")]
    fn release_all_held_android_inputs(&self) {
        self.last_mouse_right_down.store(false, Ordering::SeqCst);
        let slots: Vec<u32> = self
            .active_touch_slots
            .lock()
            .ok()
            .map(|mut m| {
                let keys: Vec<u32> = m.keys().copied().collect();
                m.clear();
                keys
            })
            .unwrap_or_default();
        if slots.is_empty() {
            return;
        }
        for slot in slots {
            if matches!(
                android_jni_bridge::try_dispatch_touch_jni(slot as i32, 3, 0.5, 0.5),
                Some(true)
            ) {
                continue;
            }
            let _ = self.call_android_agent_plugin(
                "dispatchTouch",
                serde_json::json!({
                    "pointerId": slot as i32,
                    "phase": "cancel",
                    "normX": 0.5,
                    "normY": 0.5,
                }),
            );
        }
    }

    fn request_proactive_h264_keyframe_throttled(&self, min_interval_ms: u64) {
        let now = now_epoch_ms();
        let prev = self.last_auto_idr_req_ms.load(Ordering::Relaxed);
        if now.saturating_sub(prev) >= min_interval_ms
            && self
                .last_auto_idr_req_ms
                .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            self.request_h264_keyframe("");
        }
    }

    fn maybe_auto_wake_android_screen(&self) -> bool {
        if self.os_platform != "android" || !self.android_screen_off.load(Ordering::Relaxed) {
            return false;
        }
        let now_ms = now_epoch_ms();
        let prev_wake = self.last_auto_wake_ms.load(Ordering::Relaxed);
        if prev_wake > 0 && now_ms.saturating_sub(prev_wake) < 2_500 {
            return false;
        }
        if self
            .last_auto_wake_ms
            .compare_exchange(prev_wake, now_ms, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        #[cfg(target_os = "android")]
        {
            let woke_via_a11y = matches!(android_jni_bridge::try_perform_nav_jni(6), Some(true));
            if !woke_via_a11y {
                let _ = self.call_android_agent_plugin("wakeScreen", serde_json::json!({}));
            }
            if !android_jni_bridge::try_request_keyframe_jni() && !woke_via_a11y {
                let _ =
                    self.call_android_agent_plugin("requestH264Keyframe", serde_json::json!({}));
            }
        }
        true
    }

    pub fn push_frame_video(
        &self,
        width: u32,
        height: u32,
        rotation_deg: u16,
        keyframe: bool,
        is_hevc: bool,
        annex_b: Arc<Vec<u8>>,
    ) {
        let next_seq = self.last_frame_seq.fetch_add(1, Ordering::SeqCst) + 1;
        // Update `video_dimensions` without overwriting `latest_frame` dimensions so `latest_frame`
        // strictly preserves `rgba.len() == w * h * 4` for `ZlibRgb565` / `CaptureThumbnail` fallback!
        if let Ok(mut vd) = self.video_dimensions.write() {
            *vd = (width, height);
        }
        let unit = QueuedH264Unit {
            width,
            height,
            seq: next_seq,
            rotation_deg,
            keyframe,
            is_hevc,
            annex_b,
        };
        if keyframe {
            self.last_auto_idr_req_ms.store(0, Ordering::Relaxed);
            if let Ok(mut idr_slot) = self.latest_idr_unit.lock() {
                *idr_slot = Some(unit.clone());
            }
        }
        let mut need_proactive_idr = false;
        let mut clear_mismatched_idr = false;
        if let Ok(mut hq) = self.h264_queue.lock() {
            if keyframe {
                hq.clear();
                hq.push_back(unit);
            } else {
                let format_mismatch = hq.front().is_some_and(|first| {
                    first.width != width || first.height != height || first.is_hevc != is_hevc
                });
                if format_mismatch {
                    hq.clear();
                    clear_mismatched_idr = true;
                    need_proactive_idr = true;
                } else if hq.is_empty() {
                    // Never enqueue orphan P-frames without an anchor IDR; request a sync frame instead.
                    need_proactive_idr = true;
                } else {
                    // Proactively request a fresh IDR at 88 frames BEFORE hitting queue capacity,
                    // while keeping `hq[0]` (the anchor IDR) intact up to 128 frames so active
                    // controllers suffer zero P-frame drops and newly connecting controllers
                    // (`after_seq == 0`) NEVER lose their valid IDR anchor on a static screen!
                    if hq.len() == 88 || hq.len() >= 96 {
                        need_proactive_idr = true;
                    }
                    if hq.len() < 128 {
                        hq.push_back(unit);
                    }
                }
            }
        }
        if clear_mismatched_idr
            && let Ok(mut idr_slot) = self.latest_idr_unit.lock()
            && idr_slot.as_ref().is_some_and(|u| {
                u.width != width || u.height != height || u.is_hevc != is_hevc
            })
        {
            *idr_slot = None;
        }
        if need_proactive_idr {
            self.request_proactive_h264_keyframe_throttled(80);
        }
        self.frame_notify.notify_waiters();
    }

    /// Starts (or ensures active) the LAN KRP listener and UDP LAN discovery responder.
    /// Reuses the existing bound port when already listening so reconnects/settings refreshes
    /// never tear down `17582` and accidentally fall back to a random ephemeral port.
    pub fn start_lan_listener(self: &Arc<Self>, preferred_port: u16) -> u16 {
        if let Ok(mut w) = self.self_weak.write() {
            *w = Some(Arc::downgrade(self));
        }
        if preferred_port > 0 && !self.shield_paused.load(Ordering::SeqCst) {
            let existing_port = self.krp_port.load(Ordering::SeqCst);
            let has_active_listener = self
                .krp_shutdown_tx
                .lock()
                .ok()
                .is_some_and(|g| g.is_some());
            let has_custom = self.custom_p2p_port.load(Ordering::SeqCst) >= 1024;
            let matches_existing = existing_port == preferred_port
                || (!has_custom
                    && (preferred_port..=preferred_port.saturating_add(4)).contains(&existing_port));
            if existing_port > 0 && has_active_listener && matches_existing {
                #[cfg(target_os = "ios")]
                if self.os_platform == "ios" {
                    unsafe { kuku_ios_set_background_host_keepalive(1) };
                }
                self.sync_desktop_power_keepawake();
                return existing_port;
            }
        }

        self.stop_lan_listener();

        // Clear `shield_paused` BEFORE binding TCP 17582 so fast LAN reconnects arriving
        // immediately after bind never receive a spurious `agent_shield_paused` eviction.
        let prev_shield_paused = self.shield_paused.swap(false, Ordering::SeqCst);

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let backend_dyn: Arc<dyn RemoteHostBackend> = Arc::clone(self) as Arc<dyn RemoteHostBackend>;
        let port = if preferred_port == 0 {
            spawn_krp_host_server("0.0.0.0:0", Arc::clone(&backend_dyn), shutdown_rx.clone())
                .unwrap_or(0)
        } else {
            let mut bound = 0u16;
            for offset in 0..=3u16 {
                let candidate = preferred_port.saturating_add(offset);
                if let Ok(p) = spawn_krp_host_server(
                    &format!("0.0.0.0:{candidate}"),
                    Arc::clone(&backend_dyn),
                    shutdown_rx.clone(),
                ) {
                    bound = p;
                    break;
                }
            }
            if bound == 0 {
                bound = spawn_krp_host_server(
                    "0.0.0.0:0",
                    Arc::clone(&backend_dyn),
                    shutdown_rx.clone(),
                )
                .unwrap_or(0);
            }
            bound
        };

        if port > 0 {
            let beacon_self = Arc::clone(self);
            spawn_lan_discovery_responder(
                DEFAULT_DISCOVERY_UDP_PORT,
                Arc::new(move || {
                    let targets = beacon_self.list_targets();
                    let hint = beacon_self
                        .bound_account_user_id()
                        .map(|u| account_hint_for_user(&u));
                    let mut candidate_addrs = detect_local_lan_ips(port);
                    if beacon_self.is_lan_only_mode() && !beacon_self.is_lan_allow_overlay_mesh() {
                        candidate_addrs.retain(|a| {
                            kuku_remote::parse_endpoint_ip(a)
                                .is_some_and(|ip| kuku_remote::is_lan_only_allowed_ip_with_policy(ip, false))
                        });
                    }
                    candidate_addrs.truncate(8);
                    LanDiscoveryBeacon {
                        protocol_version: 1,
                        host_id: beacon_self.host_id.clone(),
                        host_name: beacon_self.current_host_name(),
                        platform: beacon_self.os_platform.clone(),
                        krp_port: port,
                        requires_pin: beacon_self.requires_pin(),
                        target_count: targets.len(),
                        running_count: if beacon_self.is_shield_paused() { 0 } else { targets.len() },
                        account_id_hint: hint,
                        candidate_addrs,
                    }
                }),
                shutdown_rx,
            );
        }

        if let Ok(mut g) = self.krp_shutdown_tx.lock() {
            *g = Some(shutdown_tx);
        }
        self.krp_port.store(port, Ordering::SeqCst);
        if port == 0 {
            self.shield_paused.store(prev_shield_paused, Ordering::SeqCst);
        } else {
            self.shield_paused.store(false, Ordering::SeqCst);
        }
        self.sync_desktop_power_keepawake();
        #[cfg(target_os = "ios")]
        if port > 0 && self.os_platform == "ios" {
            unsafe { kuku_ios_set_background_host_keepalive(1) };
        }
        port
    }

    pub fn stop_lan_listener(&self) {
        if let Ok(mut g) = self.krp_shutdown_tx.lock()
            && let Some(tx) = g.take() {
                let _ = tx.send(true);
            }
        self.krp_port.store(0, Ordering::SeqCst);
        if self.is_desktop_host() {
            let _ = desktop_host::set_host_cursor_hidden("all", false);
            desktop_host::set_cursor_capture_enabled(false);
            let _ = desktop_host::set_privacy_blackout(false);
            desktop_host::shutdown_linux_portal_session();
        }
        self.sync_desktop_power_keepawake();
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            unsafe { kuku_ios_set_background_host_keepalive(0) };
        }
    }

    /// Evicts all currently connected remote controllers immediately via `SessionKicked` (so the
    /// controller stops auto-retrying cleanly) while keeping LAN & Cloud standby online for
    /// instant manual reconnection at any time.
    /// Evicts active inbound sessions belonging to `revoked_device_id` / `revoked_pubkey_hex`,
    /// revokes their local `trusted_controllers.json` enrollment, rotates reconnect tickets, and
    /// records a revocation cutoff so stale 7-day `DeviceMeshLease` tokens cannot reconnect.
    pub fn revoke_peer_controller(
        &self,
        revoked_device_id: &str,
        revoked_pubkey_hex: Option<&str>,
        reason: &str,
        revoked_at_ms: u64,
    ) {
        let clean_did = revoked_device_id.trim();
        let clean_pk = revoked_pubkey_hex
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        if clean_did.is_empty() && clean_pk.is_none() {
            return;
        }
        let now_ms = now_epoch_ms();
        let cutoff_ms = if revoked_at_ms > 0 { revoked_at_ms } else { now_ms };

        let mut matched_sessions: Vec<String> = Vec::new();
        let mut matched_pubkeys: Vec<String> = Vec::new();
        let mut matched_cids: Vec<String> = Vec::new();
        if let Ok(meta) = self.session_handoff_meta.read() {
            for (sid, entry) in meta.iter() {
                let entry_cid = entry.client_id.trim();
                let entry_pk = entry
                    .controller_pubkey_hex
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase);
                let cid_hit = !clean_did.is_empty() && entry_cid == clean_did;
                let pk_hit = clean_pk
                    .as_ref()
                    .is_some_and(|pk| entry_pk.as_ref() == Some(pk));
                if cid_hit || pk_hit {
                    matched_sessions.push(sid.clone());
                    if !entry_cid.is_empty() && !matched_cids.iter().any(|c| c == entry_cid) {
                        matched_cids.push(entry_cid.to_owned());
                    }
                    if let Some(epk) = entry_pk
                        && !matched_pubkeys.iter().any(|p| p == &epk)
                    {
                        matched_pubkeys.push(epk);
                    }
                }
            }
        }
        if !clean_did.is_empty() && !matched_cids.iter().any(|c| c == clean_did) {
            matched_cids.push(clean_did.to_owned());
        }
        if let Some(ref pk) = clean_pk
            && !matched_pubkeys.iter().any(|p| p == pk)
        {
            matched_pubkeys.push(pk.clone());
        }

        if let Ok(mut rev) = self.revoked_peer_devices.write() {
            if rev.len() > 1024 {
                let prune_before = now_ms.saturating_sub(7 * 86_400_000);
                rev.retain(|_, &mut ts| ts > prune_before);
            }
            for cid in &matched_cids {
                let entry = rev.entry(format!("cid:{cid}")).or_insert(0);
                if cutoff_ms > *entry {
                    *entry = cutoff_ms;
                }
            }
            for pk in &matched_pubkeys {
                let entry = rev.entry(format!("pk:{pk}")).or_insert(0);
                if cutoff_ms > *entry {
                    *entry = cutoff_ms;
                }
            }
        }

        if let Ok(vault) = self.trusted_controllers.read() {
            for cid in &matched_cids {
                let _ = vault.revoke(cid, now_ms);
            }
            for pk in &matched_pubkeys {
                let _ = vault.revoke(pk, now_ms);
            }
        }
        kuku_remote::rotate_host_reconnect_secret_epoch();

        if !matched_sessions.is_empty() {
            let expire_at = now_ms.saturating_add(KICKED_RECONNECT_COOLDOWN_MS);
            if let Ok(mut cd) = self.kicked_client_cooldowns.lock() {
                cd.retain(|_, &mut exp| exp > now_ms);
                for cid in &matched_cids {
                    cd.insert(format!("cid:{cid}"), expire_at);
                }
                for pk in &matched_pubkeys {
                    cd.insert(format!("pk:{pk}"), expire_at);
                }
            }
            if let Ok(mut tk) = self.targeted_kicked_sessions.write() {
                let msg = (
                    "device_revoked_remotely".to_owned(),
                    "该控制端设备已被移出账号，远程控制已立即中断".to_owned(),
                );
                for sid in &matched_sessions {
                    tk.insert(sid.clone(), msg.clone());
                }
            }
            if let Ok(mut pend) = self.pending_handoffs.write() {
                for sid in &matched_sessions {
                    pend.remove(sid);
                }
            }
            if let Ok(mut armed) = self.armed_handoff_tokens.lock() {
                armed.retain(|a| {
                    !matched_cids.iter().any(|c| c == a.client_id.trim())
                        && !a
                            .controller_pubkey_hex
                            .as_deref()
                            .map(str::trim)
                            .map(str::to_ascii_lowercase)
                            .is_some_and(|pk| matched_pubkeys.iter().any(|m| m == &pk))
                });
            }
            self.kick_notify.notify_waiters();
        }

        self.record_local_audit(
            "peer_device_revoked",
            if clean_did.is_empty() {
                clean_pk.as_deref().unwrap_or("unknown")
            } else {
                clean_did
            },
            Some(&format!(
                "reason={reason} kicked_sessions={} revoked_pubkeys={}",
                matched_sessions.len(),
                matched_pubkeys.len()
            )),
        );
        self.notify_guard_ui_changed();
    }

    pub fn disconnect_active_controllers(&self, reason: &str) {
        kuku_remote::rotate_host_reconnect_secret_epoch();
        let now_ms = now_epoch_ms();
        let expire_at = now_ms.saturating_add(KICKED_RECONNECT_COOLDOWN_MS);
        if let Ok(meta) = self.session_handoff_meta.read()
            && let Ok(mut cd) = self.kicked_client_cooldowns.lock()
        {
            cd.retain(|_, &mut exp| exp > now_ms);
            for entry in meta.values() {
                let cid = entry.client_id.trim();
                if !cid.is_empty() {
                    cd.insert(format!("cid:{cid}"), expire_at);
                }
                if let Some(pk) = entry
                    .controller_pubkey_hex
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    cd.insert(format!("pk:{}", pk.to_ascii_lowercase()), expire_at);
                }
            }
        }
        if let Ok(mut notice) = self.last_kick_notice.write() {
            *notice = (
                "kicked_by_host_user".to_owned(),
                "被控端用户已主动断开本次远程连接".to_owned(),
            );
        }
        self.session_kick_epoch.fetch_add(1, Ordering::SeqCst);
        self.kick_notify.notify_waiters();
        self.blackout_enabled.store(false, Ordering::SeqCst);
        self.mic_uplink.host_mute(Some(reason));
        self.emergency_revoked_count.fetch_add(1, Ordering::SeqCst);
        if let Ok(mut g) = self.last_disconnect_reason.write() {
            *g = Some(reason.to_owned());
        }
        if let Ok(mut list) = self.active_controllers.write() {
            list.clear();
        }
        self.safety_notice_session_max_rank
            .store(0, Ordering::Release);
        if let Ok(mut meta) = self.session_handoff_meta.write() {
            meta.clear();
        }
        if let Ok(mut pend) = self.pending_handoffs.write() {
            pend.clear();
        }
        if let Ok(mut armed) = self.armed_handoff_tokens.lock() {
            armed.clear();
        }
        if let Ok(mut pending) = self.pending_approvals.lock() {
            pending.clear();
        }
        if let Ok(mut hq) = self.h264_queue.lock() {
            hq.clear();
        }
        if let Ok(mut idr) = self.latest_idr_unit.lock() {
            *idr = None;
        }
        self.clear_queued_audio();
        #[cfg(target_os = "android")]
        {
            self.release_all_held_android_inputs();
            self.sync_android_blackout(false);
        }
        if self.is_desktop_host() {
            self.release_all_held_desktop_inputs_with_force(true);
            let _ = desktop_host::set_host_cursor_hidden("all", false);
            desktop_host::set_cursor_capture_enabled(false);
            let _ = desktop_host::set_privacy_blackout(false);
            desktop_host::restore_all_display_resolutions();
            desktop_host::stop_capture();
            self.clear_cached_desktop_frame();
            self.desktop_last_poll_ms.store(0, Ordering::Relaxed);
            if let Ok(mut g) = self.desktop_active_display.write() {
                *g = None;
            }
        }
        self.sync_desktop_power_keepawake();
        self.notify_guard_ui_changed();
    }

    /// Emergency anti-spy kill switch (`notification button`, `Vol-Down x2`, or UI Panic Stop).
    pub fn emergency_stop(&self, reason: &str) {
        kuku_remote::rotate_host_reconnect_secret_epoch();
        if let Ok(mut cd) = self.kicked_client_cooldowns.lock() {
            cd.clear();
        }
        if let Ok(mut notice) = self.last_kick_notice.write() {
            *notice = (
                "kicked_by_host_user".to_owned(),
                "被控端用户已主动断开本次远程连接".to_owned(),
            );
        }
        self.session_kick_epoch.fetch_add(1, Ordering::SeqCst);
        self.kick_notify.notify_waiters();
        self.shield_paused.store(true, Ordering::SeqCst);
        self.blackout_enabled.store(false, Ordering::SeqCst);
        self.mic_uplink.host_mute(Some(reason));
        self.emergency_revoked_count.fetch_add(1, Ordering::SeqCst);
        self.pty_mgr.close_all_terminals(true);
        if let Ok(mut g) = self.last_disconnect_reason.write() {
            *g = Some(reason.to_owned());
        }
        if let Ok(mut list) = self.active_controllers.write() {
            list.clear();
        }
        self.safety_notice_session_max_rank
            .store(0, Ordering::Release);
        if let Ok(mut meta) = self.session_handoff_meta.write() {
            meta.clear();
        }
        if let Ok(mut pend) = self.pending_handoffs.write() {
            pend.clear();
        }
        if let Ok(mut armed) = self.armed_handoff_tokens.lock() {
            armed.clear();
        }
        let _ = fs::remove_file(self.host_data_dir.join(HANDOFF_RESUME_FILE));
        if let Ok(mut pending) = self.pending_approvals.lock() {
            pending.clear();
        }
        if let Ok(mut hq) = self.h264_queue.lock() {
            hq.clear();
        }
        if let Ok(mut idr) = self.latest_idr_unit.lock() {
            *idr = None;
        }
        self.clear_queued_audio();
        #[cfg(target_os = "android")]
        {
            self.release_all_held_android_inputs();
            self.sync_android_blackout(false);
        }
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            unsafe {
                kuku_ios_stop_screen_capture();
                kuku_ios_set_background_host_keepalive(0);
            }
        }
        if self.is_desktop_host() {
            self.release_all_held_desktop_inputs_with_force(true);
            let _ = desktop_host::set_host_cursor_hidden("all", false);
            desktop_host::set_cursor_capture_enabled(false);
            let _ = desktop_host::set_privacy_blackout(false);
            desktop_host::restore_all_display_resolutions();
            desktop_host::stop_capture();
            self.clear_cached_desktop_frame();
            self.desktop_last_poll_ms.store(0, Ordering::Relaxed);
            if let Ok(mut g) = self.desktop_active_display.write() {
                *g = None;
            }
        }
        self.stop_lan_listener();
        self.sync_desktop_power_keepawake();
        self.notify_guard_ui_changed();
    }

    /// Gracefully yields hosting during a pre-login -> user-session handover (or service shutdown)
    /// WITHOUT advancing `session_kick_epoch` or setting `shield_paused = true`.
    /// Connected controllers observe a normal transport drop and seamlessly auto-reconnect inside
    /// the open stage window instead of receiving a false `KICKED_BY_HOST_USER` / `AGENT_SHIELD_PAUSED`
    /// eviction that closes the window.
    pub fn yield_for_session_takeover(&self, reason: &str) {
        self.stop_lan_listener();
        self.blackout_enabled.store(false, Ordering::SeqCst);
        self.mic_uplink.host_mute(Some(reason));
        self.pty_mgr.close_all_terminals(true);
        if let Ok(mut list) = self.active_controllers.write() {
            list.clear();
        }
        self.safety_notice_session_max_rank
            .store(0, Ordering::Release);
        if let Ok(mut pending) = self.pending_approvals.lock() {
            pending.clear();
        }
        if let Ok(mut hq) = self.h264_queue.lock() {
            hq.clear();
        }
        if let Ok(mut idr) = self.latest_idr_unit.lock() {
            *idr = None;
        }
        self.clear_queued_audio();
        if self.is_desktop_host() {
            self.release_all_held_desktop_inputs_with_force(true);
            let _ = desktop_host::set_host_cursor_hidden("all", false);
            desktop_host::set_cursor_capture_enabled(false);
            let _ = desktop_host::set_privacy_blackout(false);
            desktop_host::restore_all_display_resolutions();
            desktop_host::stop_capture();
            self.clear_cached_desktop_frame();
            self.desktop_last_poll_ms.store(0, Ordering::Relaxed);
            if let Ok(mut g) = self.desktop_active_display.write() {
                *g = None;
            }
        }
        self.sync_desktop_power_keepawake();
        self.notify_guard_ui_changed();
    }

    pub fn handle_macos_user_stopped_capture(&self) {
        #[cfg(target_os = "macos")]
        {
            static IS_LOGINWINDOW_AGENT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let is_loginwindow =
                *IS_LOGINWINDOW_AGENT.get_or_init(|| std::env::args().any(|a| a == "--loginwindow-agent"));
            if is_loginwindow {
                // On macOS LoginWindow -> Aqua login handover, launchd tears down SCStream with
                // SCStreamErrorUserStopped; yield gracefully instead of emitting SessionKicked.
                self.yield_for_session_takeover("macos_loginwindow_handoff");
                return;
            }
        }
        self.disconnect_active_controllers("macos_user_stopped_screen_sharing");
    }

    pub fn is_host_totp_enabled(&self) -> bool {
        self.host_totp_vault.is_enabled()
    }

    pub fn current_host_totp_mode(&self) -> kuku_proto::HostTotpMode {
        if !self.host_totp_vault.is_enabled() {
            return kuku_proto::HostTotpMode::Off;
        }
        self.host_totp_mode
            .read()
            .map(|g| {
                if g.is_enabled() {
                    *g
                } else {
                    kuku_proto::HostTotpMode::TotpOnly
                }
            })
            .unwrap_or(kuku_proto::HostTotpMode::TotpOnly)
    }

    fn verify_local_static_pin_for_totp(&self, current_password: Option<&str>) -> Result<(), String> {
        if !self.has_static_pin() {
            return Ok(());
        }
        let supplied = current_password
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "HOST_PASSWORD_REQUIRED: 请先输入当前静态连接密码".to_owned())?;
        let matches = self
            .security_pin
            .read()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|expected| expected.trim() == supplied);
        if !matches {
            return Err("HOST_PASSWORD_INVALID: 当前静态连接密码不正确".to_owned());
        }
        Ok(())
    }

    pub fn host_totp_status(&self) -> crate::HostTotpStatusView {
        let snap = self.host_totp_vault.snapshot();
        crate::HostTotpStatusView {
            enabled: snap.enabled,
            mode: if snap.enabled {
                self.current_host_totp_mode()
            } else {
                kuku_proto::HostTotpMode::Off
            },
            pending_setup: snap.pending_setup,
            recovery_codes_remaining: snap.recovery_codes_remaining,
            require_totp_for_trusted: self.require_totp_for_trusted.load(Ordering::SeqCst),
            require_totp_even_with_piv: self.require_totp_even_with_piv.load(Ordering::SeqCst),
            require_totp_for_same_account: self
                .require_totp_for_same_account
                .load(Ordering::SeqCst),
        }
    }

    pub fn setup_host_totp(
        &self,
        current_password: Option<&str>,
    ) -> Result<crate::HostTotpSetupView, String> {
        self.verify_local_static_pin_for_totp(current_password)?;
        let label = self.current_host_name();
        let res = self.host_totp_vault.begin_setup(&label)?;
        Ok(crate::HostTotpSetupView {
            secret_base32: res.secret_base32,
            otpauth_uri: res.otpauth_uri,
            digits: res.digits,
            period: res.period,
        })
    }

    pub fn confirm_host_totp(
        &self,
        code: &str,
        mode: Option<kuku_proto::HostTotpMode>,
    ) -> Result<crate::HostTotpConfirmView, String> {
        let now = kuku_remote::now_unix_secs();
        let recovery_codes = self.host_totp_vault.confirm_setup(code, now)?;
        let chosen_mode = match mode {
            Some(m) if m.is_enabled() => m,
            _ => {
                if self.has_static_pin() {
                    kuku_proto::HostTotpMode::PasswordAndTotp
                } else {
                    kuku_proto::HostTotpMode::TotpOnly
                }
            }
        };
        if let Ok(mut g) = self.host_totp_mode.write() {
            *g = chosen_mode;
        }
        self.persist_security_settings();
        kuku_remote::rotate_host_reconnect_secret_epoch();
        self.record_local_audit(
            "host_totp_enabled",
            "local-settings",
            Some(&format!("mode={}", chosen_mode.as_str())),
        );
        self.notify_guard_ui_changed();
        Ok(crate::HostTotpConfirmView {
            enabled: true,
            mode: chosen_mode,
            recovery_codes,
        })
    }

    pub fn disable_host_totp(
        &self,
        current_password: Option<&str>,
        code: Option<&str>,
        recovery_code: Option<&str>,
    ) -> Result<crate::HostTotpStatusView, String> {
        if !self.host_totp_vault.is_enabled() {
            return Ok(self.host_totp_status());
        }
        self.verify_local_static_pin_for_totp(current_password)?;
        let now = kuku_remote::now_unix_secs();
        if !self
            .host_totp_vault
            .verify_raw_code_or_recovery(code, recovery_code, now)
        {
            return Err(
                "HOST_TOTP_INVALID_CODE: 请输入有效的 6 位动态验证码或未使用的应急恢复码"
                    .to_owned(),
            );
        }
        self.host_totp_vault.disable()?;
        if let Ok(mut g) = self.host_totp_mode.write() {
            *g = kuku_proto::HostTotpMode::Off;
        }
        self.persist_security_settings();
        kuku_remote::rotate_host_reconnect_secret_epoch();
        self.record_local_audit("host_totp_disabled", "local-settings", None);
        self.notify_guard_ui_changed();
        Ok(self.host_totp_status())
    }

    pub fn regenerate_host_totp_recovery(
        &self,
        code: &str,
    ) -> Result<crate::HostTotpRecoveryCodesView, String> {
        let now = kuku_remote::now_unix_secs();
        let recovery_codes = self.host_totp_vault.regenerate_recovery_codes(code, now)?;
        kuku_remote::rotate_host_reconnect_secret_epoch();
        self.record_local_audit("host_totp_recovery_regenerated", "local-settings", None);
        self.notify_guard_ui_changed();
        Ok(crate::HostTotpRecoveryCodesView {
            recovery_codes_remaining: recovery_codes.len(),
            recovery_codes,
        })
    }

    pub fn set_host_totp_policy(
        &self,
        mode: Option<kuku_proto::HostTotpMode>,
        require_totp_for_trusted: Option<bool>,
        require_totp_even_with_piv: Option<bool>,
        require_totp_for_same_account: Option<bool>,
    ) -> Result<crate::HostTotpStatusView, String> {
        let mut tightened = false;
        if let Some(next_mode) = mode {
            if !self.host_totp_vault.is_enabled() && next_mode.is_enabled() {
                return Err(
                    "HOST_TOTP_NOT_ENABLED: 请先完成本机验证器绑定后，再切换认证模式".to_owned(),
                );
            }
            if next_mode == kuku_proto::HostTotpMode::Off && self.host_totp_vault.is_enabled() {
                return Err(
                    "HOST_TOTP_DISABLE_REQUIRED: 请通过安全关闭验证流程停用本机验证器".to_owned(),
                );
            }
            if next_mode == kuku_proto::HostTotpMode::PasswordAndTotp && !self.has_static_pin() {
                return Err(
                    "HOST_PASSWORD_REQUIRED: 请先设置静态连接密码，再启用「密码 + 验证器」双因子模式"
                        .to_owned(),
                );
            }
            if let Ok(mut g) = self.host_totp_mode.write()
                && *g != next_mode
            {
                *g = next_mode;
                tightened = true;
            }
        }
        if let Some(req_trusted) = require_totp_for_trusted {
            let prev = self
                .require_totp_for_trusted
                .swap(req_trusted, Ordering::SeqCst);
            if req_trusted && !prev {
                tightened = true;
            }
        }
        if let Some(req_piv) = require_totp_even_with_piv {
            let prev = self
                .require_totp_even_with_piv
                .swap(req_piv, Ordering::SeqCst);
            if req_piv && !prev {
                tightened = true;
            }
        }
        if let Some(req_same_acc) = require_totp_for_same_account {
            let prev = self
                .require_totp_for_same_account
                .swap(req_same_acc, Ordering::SeqCst);
            if req_same_acc && !prev {
                tightened = true;
            }
        }
        self.persist_security_settings();
        if tightened {
            kuku_remote::rotate_host_reconnect_secret_epoch();
        }
        self.record_local_audit(
            "host_totp_policy_updated",
            "local-settings",
            Some(&format!(
                "mode={} trusted={} piv={} same_account={}",
                self.current_host_totp_mode().as_str(),
                self.require_totp_for_trusted.load(Ordering::SeqCst),
                self.require_totp_even_with_piv.load(Ordering::SeqCst),
                self.require_totp_for_same_account.load(Ordering::SeqCst)
            )),
        );
        self.notify_guard_ui_changed();
        Ok(self.host_totp_status())
    }

    pub fn requires_pin(&self) -> bool {
        self.has_static_pin()
            || self.effective_dynamic_token_enabled()
            || self.is_host_totp_enabled()
    }

    #[cfg(any(target_os = "android", test))]
    fn clear_android_video_cache(&self) {
        self.android_h264_encoder_active
            .store(false, Ordering::Relaxed);
        if let Ok(mut hq) = self.h264_queue.lock() {
            hq.clear();
        }
        if let Ok(mut idr) = self.latest_idr_unit.lock() {
            *idr = None;
        }
        if let Ok(mut vd) = self.video_dimensions.write() {
            *vd = (0, 0);
        }
    }

    #[cfg(any(target_os = "android", test))]
    fn should_stop_all_host_for_disconnect_reason(reason: &str) -> bool {
        reason == "notification_stop_button"
    }

    #[cfg(any(target_os = "android", test))]
    fn handle_android_disconnect_reason(&self, ui: &dyn crate::ui_port::UiPort, reason: &str) {
        let stop_all = Self::should_stop_all_host_for_disconnect_reason(reason);
        if reason == "media_projection_stopped" {
            self.android_capturing.store(false, Ordering::Relaxed);
            self.android_status_synced.store(true, Ordering::Relaxed);
            self.clear_android_video_cache();
            self.notify_guard_ui_changed();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "agent.host",
                "MediaProjection stopped by OS; disconnecting active sessions while preserving host standby",
            );
        } else if stop_all {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "agent.host",
                "notification_stop_button pressed; stopping all host sessions and standby",
            );
        }
        ui.stop_agent_sessions(stop_all, reason);
    }

    #[cfg(target_os = "android")]
    fn sync_android_blackout(&self, enabled: bool) {
        let _ = self.call_android_agent_plugin(
            "setBlackoutKeepAwake",
            serde_json::json!({ "enabled": enabled }),
        );
    }

    fn shared_storage_root(&self) -> PathBuf {
        #[cfg(target_os = "ios")]
        {
            if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
                let docs = home.join("Documents");
                let _ = fs::create_dir_all(&docs);
                if docs.is_dir() {
                    return docs;
                }
            }
        }
        #[cfg(target_os = "android")]
        {
            for candidate in ["/storage/emulated/0", "/sdcard"] {
                let p = PathBuf::from(candidate);
                if p.is_dir() && fs::read_dir(&p).is_ok() {
                    return p;
                }
            }
        }
        if self.is_desktop_host()
            && self.current_filesystem_scope() != "sandbox_shared"
            && let Some(home) = std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from)
                .filter(|p| p.is_dir())
            {
                return home;
            }
        let fallback = self.staging_dir.join("shared_files");
        let _ = fs::create_dir_all(&fallback);
        fallback
    }

    fn shared_files_carveout(&self, fallback_root: &Path) -> Option<PathBuf> {
        let cand = self.staging_dir.join("shared_files");
        (fallback_root == cand).then_some(cand)
    }

    fn resolve_agent_file_path(
        &self,
        raw_path: Option<&str>,
    ) -> Result<(PathBuf, String, Option<String>), String> {
        self.resolve_agent_file_path_inner(raw_path, false)
    }

    fn resolve_agent_file_path_inner(
        &self,
        raw_path: Option<&str>,
        for_leaf_delete: bool,
    ) -> Result<(PathBuf, String, Option<String>), String> {
        let scope = self.current_filesystem_scope();
        let fallback_root = self.shared_storage_root();
        let carveout = self.shared_files_carveout(&fallback_root);
        let env = build_live_host_path_env(&self.os_platform, &fallback_root);
        resolve_scoped_host_file_path_with_env(
            &env,
            &fallback_root,
            &scope,
            Some(&self.host_data_dir),
            carveout.as_deref(),
            for_leaf_delete,
            raw_path,
        )
    }

    #[cfg(target_os = "android")]
    fn query_android_plugin_status(&self) -> Option<serde_json::Value> {
        let st = self
            .call_android_agent_plugin("getAgentStatus", serde_json::json!({}))
            .ok()?;
        if let Some(cap) = st.get("mediaProjectionActive").and_then(|v| v.as_bool()) {
            let prev_cap = self.android_capturing.swap(cap, Ordering::Relaxed);
            self.android_status_synced.store(true, Ordering::Relaxed);
            if prev_cap && !cap {
                self.clear_android_video_cache();
            }
        }
        if let Some(a11y) = st.get("accessibilityEnabled").and_then(|v| v.as_bool()) {
            self.android_a11y_granted.store(a11y, Ordering::Relaxed);
            self.android_status_synced.store(true, Ordering::Relaxed);
        }
        if let Some(all_files) = st.get("allFilesAccessGranted").and_then(|v| v.as_bool()) {
            self.android_all_files_granted
                .store(all_files, Ordering::Relaxed);
            self.android_status_synced.store(true, Ordering::Relaxed);
        }
        if let Some(pct) = st.get("batteryPercent").and_then(|v| v.as_u64())
            && pct <= 100
        {
            self.battery_percent.store(pct as u8, Ordering::Relaxed);
        }
        if let Some(hz) = st.get("maxRefreshHz").and_then(|v| v.as_u64()) {
            self.android_max_refresh_hz
                .store((hz as u16).clamp(30, 120), Ordering::Relaxed);
        }
        if st
            .get("pendingCaptureReauth")
            .and_then(|v| v.as_bool())
            == Some(true)
            && let Some(ui) = self.ui_port.read().ok().and_then(|g| g.clone())
        {
            ui.emit_json("android-capture-reauth-requested", serde_json::Value::Null);
        }
        Some(st)
    }

    /// Returns `(screen_capture_granted, input_control_granted)` for the current runtime OS.
    pub fn permission_grants(&self) -> (bool, bool) {
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        {
            desktop_host::core_capture_input_permissions()
        }
        #[cfg(target_os = "android")]
        {
            if self.android_status_synced.load(Ordering::Relaxed) {
                return (
                    self.android_capturing.load(Ordering::Relaxed),
                    self.android_a11y_granted.load(Ordering::Relaxed),
                );
            }
            if let Some(st) = self.query_android_plugin_status() {
                let screen_ok = st
                    .get("mediaProjectionActive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let input_ok = st
                    .get("accessibilityEnabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                return (screen_ok, input_ok);
            }
            (false, false)
        }
        #[cfg(target_os = "ios")]
        {
            let screen_ok = unsafe { kuku_ios_is_capturing() != 0 };
            (screen_ok, true)
        }
        #[cfg(not(any(
            target_os = "macos",
            target_os = "windows",
            target_os = "linux",
            target_os = "android",
            target_os = "ios"
        )))]
        {
            (false, false)
        }
    }

    pub fn status_view(&self) -> AgentHostStatusView {
        let port = self.krp_port.load(Ordering::SeqCst);
        let paused = self.shield_paused.load(Ordering::SeqCst);
        #[cfg(target_os = "android")]
        let (
            (screen_capture_granted, input_control_granted),
            (restricted_settings_likely, harmony_os_compat, harmony_os_version),
            all_files_access_granted,
        ) = {
            if let Some(st) = self.query_android_plugin_status() {
                let screen_ok = st
                    .get("mediaProjectionActive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let input_ok = st
                    .get("accessibilityEnabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let all_files_ok = st
                    .get("allFilesAccessGranted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let restricted = st
                    .get("restrictedSettingsLikely")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let harmony = st
                    .get("harmonyOsCompat")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let harmony_ver = st
                    .get("harmonyOsVersion")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                (
                    (screen_ok, input_ok),
                    (restricted, harmony, harmony_ver),
                    all_files_ok,
                )
            } else if self.android_status_synced.load(Ordering::Relaxed) {
                (
                    (
                        self.android_capturing.load(Ordering::Relaxed),
                        self.android_a11y_granted.load(Ordering::Relaxed),
                    ),
                    (false, false, None),
                    self.android_all_files_granted.load(Ordering::Relaxed),
                )
            } else {
                (
                    (false, false),
                    (false, false, None),
                    false,
                )
            }
        };
        #[cfg(not(target_os = "android"))]
        let (screen_capture_granted, input_control_granted) = self.permission_grants();
        #[cfg(not(target_os = "android"))]
        let (restricted_settings_likely, harmony_os_compat, harmony_os_version): (
            bool,
            bool,
            Option<String>,
        ) = (false, false, None);
        #[cfg(not(target_os = "android"))]
        let all_files_access_granted = true;
        let now_ms = now_epoch_ms();
        let mobile_self_only =
            is_mobile_self_account_only_for_platform(&self.os_platform, &self.host_data_dir);
        let bound_uid = self.bound_account_user_id();
        let expose_local_auth = !mobile_self_only || bound_uid.is_none();
        let mobile_antifraud_acked =
            self.has_valid_mobile_antifraud_ack(bound_uid.as_deref(), mobile_self_only);
        let dyn_enabled = expose_local_auth && self.effective_dynamic_token_enabled();
        let (dynamic_token, dynamic_token_expires_at_ms) = if dyn_enabled {
            if let Ok(mut st) = self.dynamic_token_state.lock() {
                st.ensure_current(now_ms);
                let raw = st.current_token.clone();
                let formatted = if raw.len() == 8 {
                    format!("{}-{}", &raw[0..4], &raw[4..8])
                } else {
                    raw
                };
                (Some(formatted), st.expires_at_ms)
            } else {
                (None, 0)
            }
        } else {
            (None, 0)
        };
        let pending_approval = self.current_pending_approval_view();
        let has_custom_pwd = expose_local_auth && self.has_static_pin();
        let wol_state = self
            .wol_config
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mic_status = self.mic_uplink.status_snapshot();
        let totp_status = self.host_totp_status();

        AgentHostStatusView {
            supported: cfg!(any(
                target_os = "android",
                target_os = "ios",
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            )),
            host_id: self.host_id.clone(),
            host_name: self.current_host_name(),
            listening: !paused && port > 0,
            shield_paused: paused,
            krp_port: port,
            hosting_remembered: self.hosting_remembered.load(Ordering::SeqCst),
            remember_hosting_state: self.remember_hosting_state.load(Ordering::SeqCst),
            launch_at_login: crate::autostart::is_autostart_enabled(),
            close_to_tray: self.close_to_tray.load(Ordering::SeqCst),
            silent_autostart: self.silent_autostart.load(Ordering::SeqCst),
            headless_virtual_display: self.headless_virtual_display.load(Ordering::SeqCst),
            linux_prefer_drm_capture: self.linux_prefer_drm_capture.load(Ordering::SeqCst),
            linux_close_portal_on_idle: self.linux_close_portal_on_idle.load(Ordering::SeqCst),
            active_controllers: self.resolve_active_controller_views(),
            requires_pin: if !expose_local_auth {
                false
            } else {
                self.requires_pin()
            },
            has_static_pin: has_custom_pwd,
            has_custom_password: has_custom_pwd,
            dynamic_token_enabled: dyn_enabled,
            dynamic_token,
            dynamic_token_expires_at_ms,
            manual_approval_enabled: expose_local_auth
                && !paused
                && self.manual_approval_enabled.load(Ordering::SeqCst),
            require_verify_for_same_account: self
                .require_verify_for_same_account
                .load(Ordering::SeqCst),
            self_hosted_security_enforced: self.self_hosted_enforced.load(Ordering::SeqCst),
            pending_approval,
            restricted_settings_likely,
            harmony_os_compat,
            harmony_os_version,
            screen_capture_granted,
            input_control_granted,
            bound_account_user_id: self.bound_account_user_id(),
            blackout_enabled: self.blackout_enabled.load(Ordering::SeqCst),
            emergency_revoked_count: self.emergency_revoked_count.load(Ordering::SeqCst),
            last_disconnect_reason: self
                .last_disconnect_reason
                .read()
                .ok()
                .and_then(|g| g.clone()),
            input_events_received: self.input_events_received.load(Ordering::SeqCst),
            launched_packages: self
                .launched_packages
                .lock()
                .map(|g| g.clone())
                .unwrap_or_default(),
            allow_remote_terminal: self.allow_remote_terminal.load(Ordering::SeqCst),
            allow_guest_power_control: self.allow_guest_power_control.load(Ordering::SeqCst),
            filesystem_scope: self.current_filesystem_scope(),
            all_files_access_granted,
            mcp_allowed: self.mcp_allowed.load(Ordering::SeqCst),
            mcp_allow_terminal_exec: self.mcp_allow_terminal_exec.load(Ordering::SeqCst),
            mcp_allow_file_read: self.mcp_allow_file_read.load(Ordering::SeqCst),
            mcp_allow_file_write: self.mcp_allow_file_write.load(Ordering::SeqCst),
            mcp_allow_screen_capture: self.mcp_allow_screen_capture.load(Ordering::SeqCst),
            mcp_allow_gui_input: self.mcp_allow_gui_input.load(Ordering::SeqCst),
            active_pty_sessions: self.pty_mgr.active_count(),
            host_identity_pubkey_hex: self.host_identity_key.as_ref().map(|k| k.pubkey_hex()),
            trusted_controller_count: self
                .trusted_controllers
                .read()
                .map(|v| v.list_active(now_ms).len())
                .unwrap_or(0),
            lan_only_mode: self.is_lan_only_mode(),
            lan_allow_overlay_mesh: self.is_lan_allow_overlay_mesh(),
            guard_banner_mode: self.current_guard_banner_mode(),
            mobile_guard_overlay_mode: self.current_mobile_guard_overlay_mode(),
            sensitive_app_privacy_shield: self.is_sensitive_app_privacy_shield_enabled(),
            allow_mic_uplink: self.is_mic_uplink_allowed(),
            mic_uplink_supported: mic_status.supported,
            mic_uplink_active: mic_status.active,
            mic_uplink_muted_by_host: mic_status.muted_by_host,
            mic_uplink_controller_name: mic_status.controller_name,
            local_lan_ips: collect_clean_local_lan_ips(
                !self.is_lan_only_mode() || self.is_lan_allow_overlay_mesh(),
            ),
            allow_port_mapping: self.allow_port_mapping.load(Ordering::SeqCst),
            port_mapping_scope: self.current_port_mapping_scope(),
            active_port_mapping_streams: self.active_port_mapping_streams.load(Ordering::Relaxed),
            custom_p2p_port: self.custom_p2p_port.load(Ordering::SeqCst),
            external_wan_host: self
                .external_wan_host
                .read()
                .ok()
                .and_then(|g| g.clone()),
            external_wan_port: self.external_wan_port.load(Ordering::SeqCst),
            enable_local_upnp: self.enable_local_upnp.load(Ordering::SeqCst),
            upnp_mapped_addr: kuku_remote::portmap::active_portmap_summary(),
            wol_enabled: wol_state.enabled,
            wol_selected_macs: wol_state.selected_macs,
            wol_broadcast_addrs: wol_state.broadcast_addrs,
            wol_bios_confirmed: wol_state.bios_confirmed,
            wol_verified_at_ms: wol_state.verified_at_ms,
            wol_verified_macs: wol_state.verified_macs,
            wol_verified_os_ready: wol_state.verified_os_ready,
            require_piv_hardware_controller: self
                .require_piv_hardware_controller
                .load(Ordering::SeqCst),
            agent_only_mode_enabled: self.agent_only_mode_enabled.load(Ordering::SeqCst),
            mobile_self_account_only: mobile_self_only,
            mobile_antifraud_acked,
            mobile_antifraud_required: false,
            observed_client_country: None,
            host_totp_enabled: totp_status.enabled,
            host_totp_mode: totp_status.mode,
            host_totp_pending_setup: totp_status.pending_setup,
            host_totp_recovery_codes_remaining: totp_status.recovery_codes_remaining,
            require_totp_for_trusted: totp_status.require_totp_for_trusted,
            require_totp_even_with_piv: totp_status.require_totp_even_with_piv,
            require_totp_for_same_account: totp_status.require_totp_for_same_account,
            allow_host_hybrid_gfx: self.allow_host_hybrid_gfx(),
        }
    }

    /// Sets the active KuKu Cloud base URL used by in-session remote OTA checks/triggers.
    pub fn set_cloud_base_url(&self, url: &str) {
        let trimmed = url.trim().trim_end_matches('/');
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut g) = self.cloud_base_url.write() {
            *g = trimmed.to_owned();
        }
    }

    fn current_cloud_base_url(&self) -> String {
        self.cloud_base_url
            .read()
            .ok()
            .map(|g| g.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned())
    }

    /// Registers a weak callback checking whether this node currently has an active
    /// outbound remote-control connection targeting a given device ID.
    pub fn set_active_outbound_client_checker(
        &self,
        checker: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) {
        if let Ok(mut g) = self.active_outbound_client_checker.write() {
            *g = Some(checker);
        }
    }

    fn resolve_active_controller_views(&self) -> Vec<ActiveControllerSessionView> {
        let meta_map: HashMap<String, String> = self
            .session_handoff_meta
            .read()
            .ok()
            .map(|m| {
                m.iter()
                    .filter_map(|(sid, meta)| {
                        let cid = meta.client_id.trim();
                        if cid.is_empty() || cid == sid.as_str() {
                            None
                        } else {
                            Some((sid.clone(), cid.to_owned()))
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mut list = self
            .active_controllers
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        for item in &mut list {
            if item.client_device_id.is_none()
                && let Some(cid) = meta_map.get(&item.session_id)
            {
                item.client_device_id = Some(cid.clone());
            }
        }
        list
    }

    /// Returns the active incoming controller session matching `target_id_or_code`
    /// by case-insensitive exact device ID or 9-digit `derive_peer_code`.
    pub fn is_active_controller_device_id(
        &self,
        target_id_or_code: &str,
    ) -> Option<ActiveControllerSessionView> {
        let clean = target_id_or_code.trim();
        if clean.is_empty() {
            return None;
        }
        let norm_code = kuku_proto::normalize_peer_code(clean);
        let has_nine_digit_code =
            norm_code.len() == 9 && norm_code.chars().all(|c| c.is_ascii_digit());
        self.resolve_active_controller_views()
            .into_iter()
            .find(|sess| {
                let Some(cid) = sess
                    .client_device_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != sess.session_id)
                else {
                    return false;
                };
                cid.eq_ignore_ascii_case(clean)
                    || (has_nine_digit_code && kuku_proto::derive_peer_code(cid) == norm_code)
            })
    }

    /// Returns `true` when at least one remote controller session is currently active.
    pub fn has_active_controller_sessions(&self) -> bool {
        self.active_controllers
            .read()
            .map(|list| !list.is_empty())
            .unwrap_or(false)
            || self
                .session_handoff_meta
                .read()
                .map(|m| !m.is_empty())
                .unwrap_or(false)
    }

    /// Returns `true` when an unconsumed `handoff_resume.json` exists in `data_dir`.
    pub fn has_pending_startup_handoff_file(data_dir: &Path) -> bool {
        data_dir.join(HANDOFF_RESUME_FILE).is_file()
    }

    /// Snapshots active controller sessions, mints single-use 15s handoff tokens, seals
    /// `<data_dir>/handoff_resume.json` (`0600`), populates `pending_handoffs`, advances
    /// `handoff_epoch`, and wakes `handoff_notify` (`docs/18`).
    pub fn prepare_and_broadcast_handoff(
        &self,
        new_version: &str,
        estimated_handoff_ms: u32,
        preferred_endpoints: Vec<String>,
    ) -> Result<usize, String> {
        use rand::RngCore;

        let mut snapshot: Vec<SessionHandoffMeta> = self
            .session_handoff_meta
            .read()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        if let Ok(active_list) = self.active_controllers.read() {
            for ac in active_list.iter() {
                if !snapshot.iter().any(|s| s.session_id == ac.session_id) {
                    snapshot.push(SessionHandoffMeta {
                        session_id: ac.session_id.clone(),
                        client_id: ac.session_id.clone(),
                        controller_pubkey_hex: None,
                        account_user_id: None,
                        monitor_id: String::new(),
                        stream_quality: None,
                        max_fps: None,
                        cursor_capture: if self.is_desktop_host() {
                            Some(desktop_host::is_cursor_capture_enabled())
                        } else {
                            None
                        },
                    });
                }
            }
        }
        if snapshot.is_empty() {
            return Ok(0);
        }

        let issued_at_ms = now_epoch_ms();
        let expires_at_ms = issued_at_ms.saturating_add(HANDOFF_LEASE_TTL_MS);
        let clean_ver = new_version.trim().trim_start_matches(['v', 'V']).to_owned();

        let mut leases = Vec::with_capacity(snapshot.len());
        let mut pending_map = HashMap::with_capacity(snapshot.len());
        let mut rng = rand::rng();

        for meta in snapshot {
            let mut token_bytes = [0u8; 32];
            rng.fill_bytes(&mut token_bytes);
            let handoff_token = kuku_proto::hex_encode(&token_bytes);
            let lease = ArmedHandoffLease {
                handoff_token: handoff_token.clone(),
                session_id: meta.session_id.clone(),
                client_id: meta.client_id.clone(),
                controller_pubkey_hex: meta.controller_pubkey_hex.clone(),
                account_user_id: meta.account_user_id.clone(),
                monitor_id: meta.monitor_id.clone(),
                stream_quality: meta.stream_quality,
                max_fps: meta.max_fps,
                cursor_capture: meta.cursor_capture,
                issued_at_ms,
                expires_at_ms,
            };
            let msg = kuku_proto::KrpRpcMessage::HostUpdatingHandoff {
                new_version: clean_ver.clone(),
                estimated_handoff_ms,
                handoff_token,
                preferred_endpoints: preferred_endpoints.clone(),
                monitor_id: meta.monitor_id.clone(),
            };
            pending_map.insert(meta.session_id, msg);
            leases.push(lease);
        }

        let payload = HandoffResumePayload {
            new_version: clean_ver,
            issued_at_ms,
            expires_at_ms,
            leases: leases.clone(),
        };
        let payload_json = serde_json::to_string(&payload)
            .map_err(|e| format!("failed to serialize handoff payload: {e}"))?;
        let sealed_payload = crate::pin_vault::seal_pin(&self.host_data_dir, &payload_json)?;
        let wrapper = SealedHandoffResumeFile {
            version: 1,
            sealed_payload,
        };
        let wrapper_json = serde_json::to_string_pretty(&wrapper)
            .map_err(|e| format!("failed to serialize handoff wrapper: {e}"))?;
        let resume_path = self.host_data_dir.join(HANDOFF_RESUME_FILE);
        crate::pin_vault::atomic_write_string(&resume_path, &wrapper_json)?;

        if let Ok(mut armed) = self.armed_handoff_tokens.lock() {
            armed.retain(|l| l.expires_at_ms >= issued_at_ms);
            armed.extend(leases);
        }
        let notified = pending_map.len();
        if let Ok(mut pend) = self.pending_handoffs.write() {
            *pend = pending_map;
        }
        self.handoff_epoch.fetch_add(1, Ordering::SeqCst);
        self.handoff_notify.notify_waiters();
        self.on_security_event(
            "handoff_prepared",
            "host",
            Some(&format!("sessions={notified} ttl_ms={HANDOFF_LEASE_TTL_MS}")),
        );
        Ok(notified)
    }

    /// Reads and unseals `<data_dir>/handoff_resume.json`, deletes it immediately (`single-use`),
    /// validates the 15s TTL, arms valid leases in memory, and restores `cursor_capture` preference.
    pub fn load_and_arm_startup_handoff(&self) -> bool {
        let resume_path = self.host_data_dir.join(HANDOFF_RESUME_FILE);
        let Ok(raw) = fs::read_to_string(&resume_path) else {
            return false;
        };
        // Delete immediately before parsing/verifying so the handoff file is strictly single-use.
        let _ = fs::remove_file(&resume_path);

        let Ok(wrapper) = serde_json::from_str::<SealedHandoffResumeFile>(&raw) else {
            self.on_security_event("handoff_startup_rejected", "host", Some("invalid_json"));
            return false;
        };
        if wrapper.version != 1 {
            self.on_security_event("handoff_startup_rejected", "host", Some("unsupported_version"));
            return false;
        }
        let Ok((plain_json, was_cleartext)) =
            crate::pin_vault::open_pin(&self.host_data_dir, &wrapper.sealed_payload)
        else {
            self.on_security_event("handoff_startup_rejected", "host", Some("unseal_failed"));
            return false;
        };
        if was_cleartext {
            self.on_security_event("handoff_startup_rejected", "host", Some("unsealed_cleartext"));
            return false;
        }
        let Ok(payload) = serde_json::from_str::<HandoffResumePayload>(&plain_json) else {
            self.on_security_event("handoff_startup_rejected", "host", Some("corrupt_payload"));
            return false;
        };

        let now_ms = now_epoch_ms();
        let valid: Vec<ArmedHandoffLease> = payload
            .leases
            .into_iter()
            .filter(|l| {
                !l.handoff_token.trim().is_empty()
                    && now_ms <= l.expires_at_ms
                    && l.expires_at_ms.saturating_sub(l.issued_at_ms) <= HANDOFF_LEASE_TTL_MS + 5_000
            })
            .collect();
        if valid.is_empty() {
            self.on_security_event("handoff_startup_expired", "host", Some("all_leases_expired"));
            return false;
        }

        if let Some(cursor_cap) = valid.iter().rev().find_map(|l| l.cursor_capture)
            && self.is_desktop_host()
        {
            desktop_host::set_cursor_capture_enabled(cursor_cap);
        }
        if let Some(fps) = valid
            .iter()
            .rev()
            .find_map(|l| l.max_fps)
            .filter(|&f| f > 0)
        {
            let clamped = fps.clamp(12, 144);
            self.target_capture_fps.store(clamped, Ordering::Relaxed);
            if self.is_desktop_host() {
                desktop_host::set_capture_fps(clamped);
            }
        }

        let armed_count = valid.len();
        if let Ok(mut armed) = self.armed_handoff_tokens.lock() {
            armed.retain(|l| now_ms <= l.expires_at_ms);
            armed.extend(valid);
        }
        self.on_security_event(
            "handoff_startup_armed",
            "host",
            Some(&format!("leases={armed_count}")),
        );
        true
    }

    pub fn lan_addrs_if_listening(&self) -> Vec<String> {
        let port = self.krp_port.load(Ordering::SeqCst);
        if port == 0 || self.shield_paused.load(Ordering::SeqCst) {
            return Vec::new();
        }
        detect_local_lan_ips(port)
    }
}

fn probed_desktop_video_codecs() -> Vec<VideoFrameCodec> {
    let mut out = kuku_remote::h264_vt::VideoToolboxH264Encoder::probe_supported_wire_codecs();
    for fallback in [
        VideoFrameCodec::ZlibRgb565,
        VideoFrameCodec::ZlibRgba,
        VideoFrameCodec::RawRgba,
    ] {
        if !out.contains(&fallback) {
            out.push(fallback);
        }
    }
    out
}

impl RemoteHostBackend for LocalAgentHostBackend {
    fn host_identity(&self) -> (String, String, String) {
        (
            self.host_id.clone(),
            self.current_host_name(),
            self.os_platform.clone(),
        )
    }

    fn host_identity_keypair(&self) -> Option<&HostIdentityKeypair> {
        self.host_identity_key.as_ref()
    }

    fn export_diagnostic_logs_bundle(
        &self,
        include_crash_reports: bool,
    ) -> Result<kuku_remote::server::RemoteDiagLogsBundle, String> {
        let built = crate::ops::build_diagnostic_logs_zip_bytes(
            &self.host_data_dir,
            None,
            include_crash_reports,
        )?;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "diag.export",
            &format!(
                "exported remote host diag zip bytes={} crash_reports={include_crash_reports}",
                built.zip_bytes.len()
            ),
        );
        Ok(kuku_remote::server::RemoteDiagLogsBundle {
            file_name: built.file_name,
            zip_bytes: built.zip_bytes,
            entries_count: built.entries_count,
            host_version: built.host_version,
            host_os: built.host_os,
            host_arch: built.host_arch,
            total_lines: built.total_lines,
            warn_error_count: built.warn_error_count,
        })
    }

    fn pty_manager(&self) -> Option<&PtySessionManager> {
        if self.is_desktop_host() {
            Some(&self.pty_mgr)
        } else {
            None
        }
    }

    fn allows_remote_terminal(&self) -> bool {
        !self.is_shield_paused()
            && self.is_desktop_host()
            && self.allow_remote_terminal.load(Ordering::SeqCst)
    }

    fn allows_port_mapping(&self) -> bool {
        !self.is_shield_paused()
            && self.is_desktop_host()
            && self.allow_port_mapping.load(Ordering::SeqCst)
    }

    fn port_mapping_scope(&self) -> &'static str {
        if !self.allows_port_mapping() {
            return "disabled";
        }
        match self.current_port_mapping_scope().as_str() {
            "disabled" => "disabled",
            "loopback_only" => "loopback_only",
            "lan_private_only" => "lan_private_only",
            _ => "routable",
        }
    }

    fn port_mapping_blocked_local_ports(&self) -> Vec<u16> {
        let mut ports = vec![17580, 17581];
        let krp = self.krp_port.load(Ordering::Relaxed);
        if krp > 0 && !ports.contains(&krp) {
            ports.push(krp);
        }
        ports
    }

    fn on_port_mapping_streams_changed(&self, active_streams: u32) {
        self.active_port_mapping_streams
            .store(active_streams, Ordering::Relaxed);
        self.notify_guard_ui_changed();
    }

    fn on_session_safety_notice(&self, notice: kuku_remote::server::SessionSafetyNotice) {
        if !self.check_and_record_session_safety_notice(&notice) {
            tracing::debug!(
                code = %notice.code,
                level = %notice.level,
                require_ack = notice.require_ack,
                "suppressing duplicate in-session safety notice"
            );
            return;
        }
        tracing::warn!(
            code = %notice.code,
            level = %notice.level,
            require_ack = notice.require_ack,
            title = %notice.title,
            "received session safety notice for local user guard"
        );
        #[cfg(target_os = "android")]
        {
            android_jni_bridge::try_show_session_safety_notice_jni(
                &notice.level,
                &notice.title,
                &notice.body,
                notice.require_ack,
                notice.allow_dont_remind,
                &notice.peer_key,
            );
        }
    }

    fn query_host_lock_state(&self, _target_id: &str) -> (bool, bool) {
        if self.is_desktop_host() {
            desktop_host::query_session_lock_state()
        } else if self.os_platform == "android"
            && self.android_status_synced.load(Ordering::Relaxed)
        {
            (true, self.android_screen_off.load(Ordering::Relaxed))
        } else {
            (true, false)
        }
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    fn desktop_unlock(&self, password: Option<&str>) -> bool {
        if self.is_shield_paused() || !self.is_desktop_host() || self.active_controller_count() != 1
        {
            return false;
        }
        #[cfg(target_os = "windows")]
        {
            crate::win_service::try_desktop_unlock(password).unwrap_or(false)
        }
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            desktop_host::desktop_unlock_password_field(password)
        }
    }

    fn verify_terminal_lock_credential(
        &self,
        _target_id: &str,
        credential: &str,
        _unlock_desktop: bool,
    ) -> bool {
        let clean = credential.trim();
        if clean.is_empty() {
            return false;
        }
        if self.has_any_active_verification() && self.verify_pin_or_token(Some(clean)) {
            return true;
        }
        kuku_remote::verify_host_os_password_non_unlocking(None, credential)
    }

    fn open_local_terminal_co_view(&self, _target_id: &str, term_id: &str) -> Result<String, String> {
        if !self.is_desktop_host() {
            return Err("PLATFORM_CAP_UNSUPPORTED: local terminal co-viewing requires a desktop host".into());
        }
        self.pty_mgr.open_local_co_view(term_id)
    }

    fn check_mcp_permission(&self, mcp_origin: bool, scope: &str) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("AGENT_SHIELD_PAUSED: remote hosting is currently paused on the controlled host".into());
        }
        if !mcp_origin {
            return Ok(());
        }
        if !self.mcp_allowed.load(Ordering::SeqCst) {
            return Err(
                "MCP_SCOPE_DENIED: AI MCP control is disabled in Security Center on the controlled host".into(),
            );
        }
        let allowed = match scope {
            "terminal" | "terminal_exec" => self.mcp_allow_terminal_exec.load(Ordering::SeqCst),
            "file_read" => self.mcp_allow_file_read.load(Ordering::SeqCst),
            "file_write" => self.mcp_allow_file_write.load(Ordering::SeqCst),
            "screen_capture" => self.mcp_allow_screen_capture.load(Ordering::SeqCst),
            "gui_input" => self.mcp_allow_gui_input.load(Ordering::SeqCst),
            _ => false,
        };
        if !allowed {
            return Err(format!("MCP_SCOPE_DENIED: scope '{scope}' is not granted on the controlled host"));
        }
        Ok(())
    }

    fn system_telemetry(&self, _target_id: &str) -> Option<RemoteSystemTelemetry> {
        if self.is_shield_paused() {
            return None;
        }
        let (_, screen_locked) = self.query_host_lock_state("display-0");
        Some(collect_host_system_telemetry(self.pty_mgr.active_count(), screen_locked))
    }

    fn inspect_ui_tree(
        &self,
        target_id: &str,
        max_depth: u8,
        max_nodes: u16,
        clickable_only: bool,
    ) -> Result<(String, u32, u32, Vec<kuku_proto::UiNodeSummary>, bool), String> {
        if self.is_shield_paused() {
            return Err("AGENT_SHIELD_PAUSED: remote hosting is paused".into());
        }
        if !self.is_desktop_host() {
            return Err("CAPABILITY_UNSUPPORTED: semantic UI tree is disabled on mobile hosts for anti-spy security".into());
        }
        let mon = self
            .resolve_desktop_monitor(target_id)
            .ok_or_else(|| "CAPABILITY_UNSUPPORTED: no active desktop monitor available".to_owned())?;
        desktop_host::inspect_ui_tree(&mon, max_depth, max_nodes, clickable_only)
    }

    fn requires_pin(&self) -> bool {
        LocalAgentHostBackend::requires_pin(self)
    }

    fn wol_registration_config(&self) -> (bool, Vec<String>, Vec<String>) {
        self.wol_registration_tuple()
    }

    fn has_credential_auth(&self) -> bool {
        self.has_static_pin() || self.effective_dynamic_token_enabled()
    }

    fn allow_guest_power_control(&self) -> bool {
        !self.is_shield_paused()
            && self.is_desktop_host()
            && self.allow_guest_power_control.load(Ordering::SeqCst)
    }

    fn execute_host_power_control(
        &self,
        _target_id: &str,
        action: &str,
        same_account: bool,
    ) -> Result<String, String> {
        if self.is_shield_paused() {
            return Err("AGENT_SHIELD_PAUSED: remote hosting is paused".into());
        }
        if !self.is_desktop_host() {
            return Err(
                "CAPABILITY_UNSUPPORTED: remote OS power control is only supported on desktop hosts"
                    .into(),
            );
        }
        if !same_account && !self.allow_guest_power_control.load(Ordering::SeqCst) {
            return Err(
                "PERM_POWER_CONTROL_DENIED: guest sessions are not authorized for power control"
                    .into(),
            );
        }
        let clean = action.trim().to_ascii_lowercase();
        let is_reboot = match clean.as_str() {
            "reboot" | "restart" => true,
            "shutdown" | "poweroff" => false,
            _ => {
                return Err(format!(
                    "INVALID_ARGUMENT: unsupported power action '{action}'"
                ));
            }
        };
        let action_label = if is_reboot { "reboot" } else { "shutdown" };
        kuku_remote::append_security_audit_record(
            &self.host_data_dir,
            if is_reboot {
                "host_power_reboot"
            } else {
                "host_power_shutdown"
            },
            "rpc",
            Some(&format!("same_account={same_account}")),
        );
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "host.power",
            &format!("[host.power] scheduling remote host {action_label} (same_account={same_account})"),
        );
        let _ = std::thread::Builder::new()
            .name("kuku-host-power".into())
            .spawn(move || {
                if is_reboot {
                    mark_host_reboot_in_progress(25_000);
                }
                std::thread::sleep(std::time::Duration::from_millis(350));
                if !is_reboot {
                    notify_active_host_power_evict(
                        "host_power_shutdown",
                        "被控端正在关机，远程连接已自动断开",
                    );
                }
                // Notify Cloud immediately so the host transitions offline cleanly before poweroff
                // instead of leaving a ghost online presence until signaling ping timeout.
                kuku_remote::cloud::notify_host_power_suspending_and_wait(
                    std::time::Duration::from_millis(250),
                );
                let scheduled: bool = {
                    #[cfg(target_os = "windows")]
                    {
                        use std::os::windows::process::CommandExt;
                        let mut ok = false;
                        let flag = if is_reboot { "/r" } else { "/s" };
                        match std::process::Command::new("shutdown.exe")
                            .args([flag, "/t", "2", "/f"])
                            .creation_flags(0x0800_0000)
                            .output()
                        {
                            Ok(out) if out.status.success() => {
                                ok = true;
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Info,
                                    "host.power",
                                    &format!("[host.power] Windows shutdown.exe scheduled {action_label}"),
                                );
                            }
                            Ok(out) => {
                                let detail = String::from_utf8_lossy(&out.stderr)
                                    .trim()
                                    .to_owned();
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "host.power",
                                    &format!(
                                        "[host.power] Windows shutdown.exe failed (code={:?}, stderr={detail}); trying Win32 fallback",
                                        out.status.code()
                                    ),
                                );
                            }
                            Err(e) => {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "host.power",
                                    &format!("[host.power] failed to spawn shutdown.exe: {e}; trying Win32 fallback"),
                                );
                            }
                        }
                        if !ok {
                            ok = fallback_windows_system_power(is_reboot);
                        }
                        ok
                    }
                    #[cfg(target_os = "macos")]
                    {
                        let mut ok = false;
                        let script = if is_reboot {
                            "tell application \"System Events\" to restart"
                        } else {
                            "tell application \"System Events\" to shut down"
                        };
                        match std::process::Command::new("osascript")
                            .args(["-e", script])
                            .output()
                        {
                            Ok(out) if out.status.success() => {
                                ok = true;
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Info,
                                    "host.power",
                                    &format!("[host.power] macOS System Events initiated {action_label}"),
                                );
                            }
                            Ok(out) => {
                                let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "host.power",
                                    &format!(
                                        "[host.power] macOS osascript {action_label} failed (code={:?}, stderr={detail}); trying shutdown fallback",
                                        out.status.code()
                                    ),
                                );
                            }
                            Err(e) => {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "host.power",
                                    &format!("[host.power] macOS osascript spawn failed: {e}; trying shutdown fallback"),
                                );
                            }
                        }
                        if !ok {
                            let flag = if is_reboot { "-r" } else { "-h" };
                            match std::process::Command::new("shutdown")
                                .args([flag, "now"])
                                .output()
                            {
                                Ok(out) if out.status.success() => {
                                    ok = true;
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "host.power",
                                        &format!("[host.power] macOS shutdown {flag} now initiated"),
                                    );
                                }
                                Ok(out) => {
                                    let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "host.power",
                                        &format!(
                                            "[host.power] macOS shutdown {flag} now failed (code={:?}, stderr={detail})",
                                            out.status.code()
                                        ),
                                    );
                                }
                                Err(e) => {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "host.power",
                                        &format!("[host.power] macOS shutdown spawn failed: {e}"),
                                    );
                                }
                            }
                        }
                        ok
                    }
                    #[cfg(all(target_os = "linux", not(target_os = "android")))]
                    {
                        let mut ok = false;
                        let subcmd = if is_reboot { "reboot" } else { "poweroff" };
                        let dbus_method = if is_reboot {
                            "org.freedesktop.login1.Manager.Reboot"
                        } else {
                            "org.freedesktop.login1.Manager.PowerOff"
                        };
                        let shut_flag = if is_reboot { "-r" } else { "-h" };
                        let attempts: [(&str, &[&str]); 4] = [
                            ("systemctl", &[subcmd]),
                            ("loginctl", &[subcmd]),
                            (
                                "dbus-send",
                                &[
                                    "--system",
                                    "--print-reply",
                                    "--dest=org.freedesktop.login1",
                                    "/org/freedesktop/login1",
                                    dbus_method,
                                    "boolean:true",
                                ],
                            ),
                            ("shutdown", &[shut_flag, "now"]),
                        ];
                        for (bin, args) in attempts {
                            match std::process::Command::new(bin).args(args).output() {
                                Ok(out) if out.status.success() => {
                                    ok = true;
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "host.power",
                                        &format!("[host.power] Linux {action_label} initiated via {bin}"),
                                    );
                                    break;
                                }
                                Ok(out) => {
                                    let detail = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "host.power",
                                        &format!(
                                            "[host.power] Linux {bin} {subcmd} failed (code={:?}, stderr={detail})",
                                            out.status.code()
                                        ),
                                    );
                                }
                                Err(e) => {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "host.power",
                                        &format!("[host.power] Linux {bin} spawn failed: {e}"),
                                    );
                                }
                            }
                        }
                        ok
                    }
                    #[cfg(not(any(target_os = "windows", target_os = "macos", all(target_os = "linux", not(target_os = "android")))))]
                    {
                        false
                    }
                };
                if !scheduled {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.power",
                        &format!("[host.power] all {action_label} mechanisms failed; restoring signaling state"),
                    );
                    kuku_remote::cloud::set_host_power_suspended(false);
                }
            });
        Ok(if is_reboot {
            "scheduled remote host reboot".into()
        } else {
            "scheduled remote host shutdown".into()
        })
    }

    fn verify_pin(&self, pin: Option<&str>) -> bool {
        self.verify_pin_or_token(pin)
    }

    fn trusted_cloud_authority_pubkey(&self) -> Option<String> {
        kuku_remote::trusted_cloud_authority_pubkey()
    }

    fn requires_piv_hardware_controller(&self) -> bool {
        self.require_piv_hardware_controller.load(Ordering::SeqCst)
    }

    fn host_totp_mode(&self) -> kuku_proto::HostTotpMode {
        self.current_host_totp_mode()
    }

    fn requires_totp_for_trusted(&self) -> bool {
        self.require_totp_for_trusted.load(Ordering::SeqCst)
    }

    fn requires_totp_even_with_piv(&self) -> bool {
        self.require_totp_even_with_piv.load(Ordering::SeqCst)
    }

    fn requires_totp_for_same_account(&self) -> bool {
        self.require_totp_for_same_account.load(Ordering::SeqCst)
    }

    fn verify_host_totp_channel_bound(
        &self,
        transcript_id: &[u8; 32],
        proof: &str,
        allow_legacy_pin_proof: bool,
    ) -> bool {
        let now = kuku_remote::now_unix_secs();
        let ok = self
            .host_totp_vault
            .verify_channel_bound_proof(transcript_id, proof, allow_legacy_pin_proof, now);
        if ok {
            self.notify_guard_ui_changed();
        }
        ok
    }

    fn requires_verification_for(
        &self,
        verified_client_account_uid: Option<&str>,
        _is_self_hosted: bool,
        _is_lan: bool,
    ) -> bool {
        if let (Some(client_uid), Some(host_uid)) = (
            verified_client_account_uid.map(str::trim).filter(|s| !s.is_empty()),
            self.bound_account_user_id(),
        ) && !host_uid.starts_with("private:")
            && client_uid == host_uid
        {
            return false;
        }
        true
    }

    fn verify_trusted_controller(
        &self,
        pubkey_hex: &str,
    ) -> Option<kuku_proto::TrustedControllerEntry> {
        // When the user explicitly turns on strict per-session verification, bypass the saved
        // device whitelist so every connection must enter the PIN/token or pass manual approval.
        if self.require_verify_for_same_account.load(Ordering::SeqCst) {
            return None;
        }
        self.trusted_controllers
            .read()
            .ok()
            .and_then(|v| v.verify_and_touch(pubkey_hex, now_epoch_ms()))
    }

    fn enroll_trusted_controller(
        &self,
        controller_id: &str,
        pubkey_hex: &str,
        client_name: &str,
        client_platform: &str,
    ) -> Option<kuku_proto::TrustedControllerEntry> {
        if self.require_verify_for_same_account.load(Ordering::SeqCst) {
            return None;
        }
        let enrolled = self.trusted_controllers.read().ok().and_then(|v| {
            v.enroll(
                controller_id,
                pubkey_hex,
                client_name,
                client_platform,
                Vec::new(),
                now_epoch_ms(),
            )
        });
        if let Some(ref e) = enrolled {
            kuku_remote::append_security_audit_record(
                &self.host_data_dir,
                "trusted_controller_enrolled",
                controller_id,
                Some(&format!(
                    "client={} platform={} fp={} scopes={}",
                    e.display_name,
                    e.platform,
                    e.pubkey_fingerprint,
                    e.allowed_scopes.join(",")
                )),
            );
        }
        enrolled
    }

    fn check_controller_scope(
        &self,
        controller_pubkey_hex: Option<&str>,
        scope: &str,
    ) -> Result<(), String> {
        if scope == "terminal_exec" && !self.allows_remote_terminal() {
            return Err("TERMINAL_DISABLED: 被控端已关闭远程终端访问权限".into());
        }
        if let Some(pk) = controller_pubkey_hex
            && let Ok(vault) = self.trusted_controllers.read()
            && let Some(entry) = vault.verify_and_touch(pk, now_epoch_ms())
            && !entry.has_scope(scope)
        {
            return Err(format!(
                "SCOPE_DENIED: 当前主控设备未获授 [{scope}] 能力范围，请在被控端安全中心重新授权"
            ));
        }
        Ok(())
    }

    fn on_security_event(&self, event: &str, session_id: &str, detail: Option<&str>) {
        self.record_local_audit(event, session_id, detail);
    }

    fn verify_pin_or_token(&self, credential: Option<&str>) -> bool {
        let Some(given) = credential.map(str::trim).filter(|s| !s.is_empty()) else {
            return false;
        };
        if self.effective_dynamic_token_enabled()
            && let Ok(mut st) = self.dynamic_token_state.lock()
            && st.matches(given, now_epoch_ms())
        {
            return true;
        }
        if let Ok(guard) = self.security_pin.read()
            && let Some(ref expected) = *guard
            && !expected.trim().is_empty()
            && given == expected.trim()
        {
            return true;
        }
        false
    }

    fn verify_pin_channel_bound_kind(
        &self,
        transcript_id: &[u8; 32],
        proof: &str,
    ) -> Option<kuku_remote::server::PinAuthVerification> {
        use kuku_remote::server::PinAuthVerification;
        let clean = proof.trim();
        if clean.is_empty() {
            return Some(PinAuthVerification::Rejected);
        }
        if let Ok(guard) = self.security_pin.read()
            && let Some(ref expected) = *guard
            && !expected.trim().is_empty()
            && kuku_remote::verify_exact_pin_channel_binding(transcript_id, clean, expected)
        {
            return Some(PinAuthVerification::PermanentPassword);
        }
        if self.effective_dynamic_token_enabled()
            && let Ok(mut st) = self.dynamic_token_state.lock()
        {
            let now = now_epoch_ms();
            st.ensure_current(now);
            if kuku_remote::verify_dynamic_token_channel_binding(
                transcript_id,
                clean,
                &st.current_token,
            ) {
                return Some(PinAuthVerification::TemporaryDynamicToken);
            }
            if now <= st.prev_grace_until_ms
                && let Some(ref prev) = st.prev_token
                && kuku_remote::verify_dynamic_token_channel_binding(transcript_id, clean, prev)
            {
                return Some(PinAuthVerification::TemporaryDynamicToken);
            }
        }
        Some(PinAuthVerification::Rejected)
    }

    fn verify_pin_channel_bound(&self, transcript_id: &[u8; 32], proof: &str) -> Option<bool> {
        use kuku_remote::server::PinAuthVerification;
        self.verify_pin_channel_bound_kind(transcript_id, proof)
            .map(|kind| {
                matches!(
                    kind,
                    PinAuthVerification::PermanentPassword
                        | PinAuthVerification::TemporaryDynamicToken
                )
            })
    }

    fn allows_manual_approval(&self) -> bool {
        if self.enforces_same_account_controller_only()
            && !self.allows_unsigned_lan_mobile_hosting()
        {
            return false;
        }
        !self.is_shield_paused() && self.manual_approval_enabled.load(Ordering::SeqCst)
    }

    fn enforces_same_account_controller_only(&self) -> bool {
        is_mobile_self_account_only_for_platform(&self.os_platform, &self.host_data_dir)
    }

    fn allows_unsigned_lan_mobile_hosting(&self) -> bool {
        self.is_unsigned_mobile_lan_mode()
    }

    fn enqueue_manual_approval(
        &self,
        _client_id: &str,
        client_name: &str,
        client_platform: &str,
        peer_desc: &str,
    ) -> Option<(String, tokio::sync::oneshot::Receiver<bool>)> {
        if !self.allows_manual_approval() {
            return None;
        }
        let now_ms = now_epoch_ms();
        let req_id = format!("apr_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
        let is_self_hosted = peer_desc.to_ascii_lowercase().contains("selfhosted")
            || peer_desc.to_ascii_lowercase().contains("self-hosted");
        let view = PendingControlApprovalView {
            request_id: req_id.clone(),
            client_name: if client_name.trim().is_empty() {
                "KuKu Controller".into()
            } else {
                client_name.trim().to_owned()
            },
            client_platform: client_platform.to_owned(),
            peer_addr: peer_desc.to_owned(),
            is_self_hosted,
            expires_at_ms: now_ms + 30_000,
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        if let Ok(mut list) = self.pending_approvals.lock() {
            list.retain(|s| s.view.expires_at_ms > now_ms && !s.tx.is_closed());
            if list.len() >= 6 {
                list.remove(0);
            }
            list.push(PendingApprovalSlot {
                view: view.clone(),
                tx,
            });
        }
        if let Some(ui) = self.ui_port.read().ok().and_then(|g| g.clone()) {
            ui.emit_json(
                "incoming-control-approval",
                serde_json::to_value(&view).unwrap_or_default(),
            );
            if let Some(timer_weak) = self.self_weak.read().ok().and_then(|g| g.clone()) {
                let timer_req_id = req_id.clone();
                crate::spawn_bg(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(30_100)).await;
                    if let Some(this) = timer_weak.upgrade() {
                        this.expire_manual_approval(&timer_req_id);
                    }
                });
            }
        }
        self.notify_guard_ui_changed();
        Some((req_id, rx))
    }

    fn cancel_manual_approval(&self, request_id: &str) {
        self.expire_manual_approval(request_id);
    }

    fn set_cursor_capture(&self, _target_id: &str, capture_cursor: bool) {
        if self.is_desktop_host() {
            desktop_host::set_cursor_capture_enabled(capture_cursor);
        }
    }

    fn set_host_cursor_hidden(&self, target_id: &str, hidden: bool) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if !self.is_desktop_host() {
            return Err(
                "HIDE_CURSOR_DESKTOP_ONLY: physical host cursor cloaking is only supported on desktop hosts"
                    .into(),
            );
        }
        desktop_host::set_host_cursor_hidden(target_id, hidden)
    }

    fn mic_uplink_capabilities(&self) -> (bool, Vec<String>, Vec<u32>) {
        self.mic_uplink.capabilities()
    }

    fn set_mic_uplink(
        &self,
        session_id: &str,
        target_id: &str,
        enabled: bool,
        sample_rate_hz: u32,
        channels: u8,
        mode: kuku_proto::MicUplinkMode,
    ) -> Result<(bool, bool, Option<String>), String> {
        if enabled && self.is_shield_paused() {
            return Ok((false, true, Some("agent_shield_paused".into())));
        }
        let privacy_shield_active = self.blackout_enabled.load(Ordering::SeqCst)
            || self.query_host_lock_state(target_id).1;
        let controller_name = self
            .active_controllers
            .read()
            .ok()
            .and_then(|list| {
                list.iter()
                    .find(|c| c.session_id == session_id)
                    .map(|c| c.client_name.clone())
            })
            .unwrap_or_else(|| "Remote Controller".to_owned());
        let res = self.mic_uplink.set_mic_uplink(
            session_id,
            &controller_name,
            target_id,
            enabled,
            sample_rate_hz,
            channels,
            mode,
            privacy_shield_active,
        );
        self.notify_guard_ui_changed();
        res
    }

    fn ingest_mic_uplink_frame(&self, session_id: &str, target_id: &str, frame: &[u8]) {
        if self.is_shield_paused() || self.blackout_enabled.load(Ordering::SeqCst) {
            self.mic_uplink.host_mute(Some("privacy_shield"));
            self.notify_guard_ui_changed();
            return;
        }
        self.mic_uplink.ingest_frame(session_id, target_id, frame);
    }

    fn host_mute_mic_uplink(&self, reason: Option<&str>) {
        self.mic_uplink.host_mute(reason);
        self.notify_guard_ui_changed();
    }

    fn poll_mic_uplink_state_changed(
        &self,
        session_id: &str,
    ) -> Option<(String, bool, bool, Option<String>)> {
        self.mic_uplink.poll_state_changed(session_id)
    }

    fn sign_out_host_account(&self, caller_platform: &str) -> Result<(), String> {
        let caller = caller_platform.trim().to_ascii_lowercase();
        if !matches!(caller.as_str(), "android" | "ios") {
            return Err("仅手机端可远程退出其他设备账号，电脑端不可退出任何账号".into());
        }
        let Some(ui) = self.ui_port.read().ok().and_then(|g| g.clone()) else {
            return Err("host ui port unavailable".into());
        };
        if !ui.force_sign_out_state("signed_out_by_mobile") {
            return Err("host state unavailable".into());
        }
        ui.emit_json(
            "account-remotely-signed-out",
            serde_json::json!({ "by": caller }),
        );
        Ok(())
    }

    fn check_connection_allowed(&self) -> Result<(), (String, String)> {
        if self.is_shield_paused() {
            return Err((
                "agent_shield_paused".into(),
                "被控端当前未开启远程被控".into(),
            ));
        }
        Ok(())
    }

    fn is_lan_only_mode(&self) -> bool {
        LocalAgentHostBackend::is_lan_only_mode(self)
    }

    fn allow_overlay_lan_direct(&self) -> bool {
        LocalAgentHostBackend::is_lan_allow_overlay_mesh(self)
    }

    fn advertised_candidate_addrs(&self) -> Vec<String> {
        let port = self.krp_port.load(Ordering::SeqCst);
        if port == 0 || self.shield_paused.load(Ordering::SeqCst) {
            return Vec::new();
        }
        let mut addrs = detect_local_lan_ips(port);
        addrs.truncate(8);
        addrs
    }

    fn session_kick_epoch(&self) -> u64 {
        self.session_kick_epoch.load(Ordering::SeqCst)
    }

    fn session_kick_notify(&self) -> Option<&tokio::sync::Notify> {
        Some(&self.kick_notify)
    }

    fn session_kick_message(&self) -> (String, String) {
        self.last_kick_notice
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_else(|| {
                (
                    "kicked_by_host_user".into(),
                    "被控端用户已主动断开本次远程连接".into(),
                )
            })
    }

    fn session_kick_reason_for(&self, session_id: &str) -> Option<(String, String)> {
        self.targeted_kicked_sessions
            .read()
            .ok()
            .and_then(|m| m.get(session_id).cloned())
    }

    fn on_peer_device_revoked(
        &self,
        revoked_device_id: &str,
        revoked_pubkey_hex: Option<&str>,
        reason: &str,
        revoked_at_ms: u64,
    ) {
        self.revoke_peer_controller(revoked_device_id, revoked_pubkey_hex, reason, revoked_at_ms);
    }

    fn is_actively_controlling_device(&self, client_device_id: &str) -> bool {
        let clean = client_device_id.trim();
        if clean.is_empty() {
            return false;
        }
        let checker = self
            .active_outbound_client_checker
            .read()
            .ok()
            .and_then(|g| g.clone());
        checker.is_some_and(|f| f(clean))
    }

    fn is_peer_lease_revoked(
        &self,
        client_id: &str,
        controller_pubkey_hex: Option<&str>,
        lease_issued_at_ms: u64,
    ) -> bool {
        let clean_cid = client_id.trim();
        let clean_pk = controller_pubkey_hex
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let Ok(mut rev) = self.revoked_peer_devices.write() else {
            return false;
        };
        if rev.is_empty() {
            return false;
        }
        let cid_key = (!clean_cid.is_empty()).then(|| format!("cid:{clean_cid}"));
        let pk_key = clean_pk.map(|pk| format!("pk:{pk}"));
        let mut stale_keys: Vec<String> = Vec::new();
        let mut blocked = false;
        for key in cid_key.iter().chain(pk_key.iter()) {
            if let Some(&cut_ms) = rev.get(key) {
                if cut_ms >= lease_issued_at_ms {
                    blocked = true;
                } else {
                    stale_keys.push(key.clone());
                }
            }
        }
        if !blocked {
            for k in stale_keys {
                rev.remove(&k);
            }
        }
        blocked
    }

    fn check_client_connection_allowed(
        &self,
        client_id: &str,
        controller_pubkey_hex: Option<&str>,
        user_initiated: bool,
    ) -> Result<(), (String, String)> {
        let clean_cid = client_id.trim();
        let clean_pk = controller_pubkey_hex
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase);
        let Ok(mut cd) = self.kicked_client_cooldowns.lock() else {
            return Ok(());
        };
        if cd.is_empty() {
            return Ok(());
        }
        let now = now_epoch_ms();
        cd.retain(|_, &mut exp| exp > now);
        let cid_key = if clean_cid.is_empty() {
            None
        } else {
            Some(format!("cid:{clean_cid}"))
        };
        let pk_key = clean_pk.map(|pk| format!("pk:{pk}"));
        if user_initiated {
            if let Some(ref k) = cid_key {
                cd.remove(k);
            }
            if let Some(ref k) = pk_key {
                cd.remove(k);
            }
            return Ok(());
        }
        let blocked = cid_key.as_ref().is_some_and(|k| cd.contains_key(k))
            || pk_key.as_ref().is_some_and(|k| cd.contains_key(k));
        if blocked {
            return Err(self.session_kick_message());
        }
        Ok(())
    }

    fn list_display_modes(
        &self,
        target_id: &str,
    ) -> Result<kuku_proto::DisplayModesSnapshot, String> {
        if self.is_desktop_host() {
            let mon = self
                .resolve_desktop_monitor(target_id)
                .ok_or_else(|| "找不到指定的被控显示器".to_owned())?;
            if mon.id == desktop_host::ALL_MONITORS_TARGET_ID {
                let cur = (mon.width, mon.height);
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
            return desktop_host::list_monitor_display_modes(&mon);
        }
        let cur = self
            .list_targets()
            .into_iter()
            .find(|t| t.id == target_id)
            .map(|t| t.resolution)
            .unwrap_or((1080, 2400));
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

    fn set_display_resolution(
        &self,
        target_id: &str,
        width: u32,
        height: u32,
        hi_dpi: Option<bool>,
    ) -> Result<kuku_proto::AppliedDisplayResolution, String> {
        self.set_display_resolution_with_options(target_id, width, height, hi_dpi, false, None)
    }

    fn set_display_resolution_with_scope(
        &self,
        target_id: &str,
        width: u32,
        height: u32,
        hi_dpi: Option<bool>,
        permanent: bool,
    ) -> Result<kuku_proto::AppliedDisplayResolution, String> {
        self.set_display_resolution_with_options(
            target_id,
            width,
            height,
            hi_dpi,
            permanent,
            None,
        )
    }

    fn set_display_resolution_with_options(
        &self,
        target_id: &str,
        width: u32,
        height: u32,
        hi_dpi: Option<bool>,
        permanent: bool,
        scale_percent: Option<u32>,
    ) -> Result<kuku_proto::AppliedDisplayResolution, String> {
        if !self.is_desktop_host() {
            return Err("移动端被控设备不支持修改物理屏幕分辨率，请使用画质档位调节清晰度".into());
        }
        if target_id == desktop_host::ALL_MONITORS_TARGET_ID {
            return Err("合并全部显示器视图不支持单独修改物理分辨率，请切换至单个显示器后再调整".into());
        }
        let mon = self
            .resolve_desktop_monitor(target_id)
            .ok_or_else(|| "找不到指定的被控显示器".to_owned())?;
        let is_pure_hidpi_toggle = scale_percent.is_none()
            && (width == 0 || height == 0 || (width == mon.width && height == mon.height));
        let applied = desktop_host::set_monitor_display_resolution(
            &mon,
            width,
            height,
            hi_dpi,
            permanent,
            scale_percent,
        )?;
        // Force fresh capture pipeline re-sync at the newly applied resolution
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            desktop_host::stop_capture();
            self.clear_cached_desktop_frame();
            if let Ok(mut g) = self.desktop_active_display.write() {
                *g = None;
            }
        }
        #[cfg(target_os = "macos")]
        self.invalidate_desktop_caps_cache();
        desktop_host::wake_capture(self.target_capture_fps.load(Ordering::Relaxed));
        if is_pure_hidpi_toggle
            && applied.logical == (mon.width, mon.height)
            && let Some(explicit_hi) = hi_dpi
            && applied.hi_dpi != explicit_hi
        {
            return Err(
                "HIDPI_UNSUPPORTED: 当前被控桌面环境不支持动态切换 HiDPI 高清缩放".into(),
            );
        }
        Ok(applied)
    }

    fn create_virtual_display(
        &self,
        width: u32,
        height: u32,
        refresh_rate: u32,
        hi_dpi: bool,
        name: Option<&str>,
    ) -> Result<String, String> {
        self.create_virtual_display_with_scale(width, height, refresh_rate, hi_dpi, name, None)
    }

    fn create_virtual_display_with_scale(
        &self,
        width: u32,
        height: u32,
        refresh_rate: u32,
        hi_dpi: bool,
        name: Option<&str>,
        scale_percent: Option<u32>,
    ) -> Result<String, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if !self.is_desktop_host() {
            return Err("VIRTUAL_DISPLAY_DESKTOP_ONLY: virtual extended displays require a desktop host".into());
        }
        let is_landscape = width >= height;
        let (mut long_e, mut short_e) = if is_landscape {
            (width, height)
        } else {
            (height, width)
        };
        long_e = long_e.max(800);
        short_e = short_e.max(600);
        if long_e > 3840 {
            let scale = 3840.0 / (long_e as f64);
            long_e = 3840;
            short_e = ((short_e as f64) * scale).round() as u32;
        }
        if short_e > 2160 {
            let scale = 2160.0 / (short_e as f64);
            short_e = 2160;
            long_e = ((long_e as f64) * scale).round() as u32;
        }
        let (req_w, req_h) = if is_landscape {
            (long_e, short_e)
        } else {
            (short_e, long_e)
        };
        let clamped_w = (req_w.max(600) & !1).max(600);
        let clamped_h = (req_h.max(600) & !1).max(600);
        let created = desktop_host::create_virtual_display(
            clamped_w,
            clamped_h,
            refresh_rate.clamp(30, 144),
            hi_dpi,
            name,
            scale_percent,
        )?;
        self.invalidate_desktop_caps_cache();
        desktop_host::wake_capture(self.target_capture_fps.load(Ordering::Relaxed));
        self.notify_guard_ui_changed();
        Ok(created)
    }

    fn remove_virtual_display(&self, target_id: &str) -> Result<(), String> {
        if !self.is_desktop_host() {
            return Err("VIRTUAL_DISPLAY_NOT_FOUND: mobile host has no virtual display".into());
        }
        #[cfg(target_os = "windows")]
        {
            // Release DXGI/WGC duplication handles before disabling `Root\MttVDD` or detaching
            // GDI outputs so PnP teardown never stalls on an open swapchain handle.
            desktop_host::stop_capture();
        }
        #[cfg(target_os = "macos")]
        {
            let _ = target_id;
            // Positional display-{idx} IDs shift when a virtual display is torn down on macOS,
            // so always halt active SCStream/CGDisplayStream capture cleanly before destruction.
            desktop_host::stop_capture();
            self.clear_cached_desktop_frame();
            if let Ok(mut g) = self.desktop_active_display.write() {
                *g = None;
            }
        }
        #[cfg(target_os = "linux")]
        {
            let active_matches = self
                .desktop_active_display
                .read()
                .ok()
                .is_some_and(|g| {
                    target_id == "all"
                        || g.as_ref().is_some_and(|(id, _, _, _)| id == target_id)
                });
            if active_matches {
                desktop_host::stop_capture();
                self.clear_cached_desktop_frame();
                if let Ok(mut g) = self.desktop_active_display.write() {
                    *g = None;
                }
            }
        }
        desktop_host::remove_virtual_display(target_id)?;
        self.invalidate_desktop_caps_cache();
        desktop_host::wake_capture(self.target_capture_fps.load(Ordering::Relaxed));
        self.notify_guard_ui_changed();
        Ok(())
    }

    fn on_session_virtual_display_created(&self, session_id: &str, target_id: &str) {
        let tid = target_id.trim();
        if session_id.trim().is_empty() || tid.is_empty() {
            return;
        }
        if let Ok(mut map) = self.session_virtual_displays.write() {
            let entry = map.entry(session_id.to_owned()).or_default();
            if !entry.iter().any(|existing| existing == tid) {
                entry.push(tid.to_owned());
            }
        }
    }

    fn on_session_virtual_display_removed(&self, _session_id: &str, target_id: &str) {
        let tid = target_id.trim();
        if let Ok(mut map) = self.session_virtual_displays.write() {
            if tid.is_empty() || tid.eq_ignore_ascii_case("all") {
                map.clear();
            } else {
                for list in map.values_mut() {
                    list.retain(|existing| existing != tid);
                }
                map.retain(|_, list| !list.is_empty());
            }
        }
    }

    fn on_controller_connected(
        &self,
        session_id: &str,
        client_name: &str,
        client_platform: &str,
        peer_desc: &str,
        is_relay: bool,
    ) {
        self.controller_connect_gen.fetch_add(1, Ordering::AcqRel);
        #[cfg(target_os = "linux")]
        if self.is_desktop_host() {
            // Clear any stale negative screen-capture/DRM/monitor caches so a newly
            // awakened display or resumed session probes fresh immediately.
            desktop_host::platform::invalidate_negative_screen_capture_cache();
            desktop_host::platform::invalidate_monitor_cache();
            crate::linux::drm_capture::invalidate_drm_caches(None);
            if crate::linux_service::is_linux_prelogin_service_mode()
                || desktop_host::platform::is_session_locked_fast()
            {
                desktop_host::platform::maybe_wake_linux_dpms_display("controller_connected");
            }
        }
        let now = now_epoch_ms();
        let allow_overlay = self.is_lan_allow_overlay_mesh();
        let is_lan = !is_relay
            && (kuku_remote::is_endpoint_on_local_lan(peer_desc, false)
                || kuku_remote::is_lan_only_allowed_peer_desc_with_policy(
                    peer_desc,
                    allow_overlay,
                ));
        let initial_activity_kind = {
            let screen_capture_granted = if self.is_desktop_host() {
                desktop_host::permission_status().screen_capture_granted
            } else {
                true
            };
            initial_controller_activity_kind(self.is_desktop_host(), screen_capture_granted)
        };
        let entry = ActiveControllerSessionView {
            session_id: session_id.to_owned(),
            client_device_id: None,
            client_name: if client_name.trim().is_empty() {
                "KuKu Controller".into()
            } else {
                client_name.trim().to_owned()
            },
            client_platform: client_platform.to_owned(),
            peer_addr: peer_desc.to_owned(),
            is_relay,
            is_lan,
            connected_at_ms: now,
            last_activity_kind: initial_activity_kind.into(),
            last_activity_detail: None,
            last_activity_at_ms: now,
        };
        if let Ok(mut list) = self.active_controllers.write() {
            list.retain(|s| s.session_id != session_id);
            list.push(entry.clone());
        }
        self.sync_desktop_power_keepawake();
        kuku_remote::append_security_audit_record(
            &self.host_data_dir,
            "session_connected",
            session_id,
            Some(&format!(
                "client={} platform={} peer={} relay={is_relay}",
                entry.client_name, entry.client_platform, entry.peer_addr
            )),
        );
        self.last_guard_push_ms.store(now, Ordering::Relaxed);
        if self.os_platform == "android" && !self.is_shield_paused() {
            self.request_h264_keyframe("primary");
        }
        self.notify_guard_ui_changed();
    }

    fn on_controller_activity(
        &self,
        session_id: &str,
        activity_kind: &str,
        detail: Option<&str>,
    ) {
        let now = now_epoch_ms();
        let mut kind_changed = false;
        if let Ok(mut list) = self.active_controllers.write()
            && let Some(sess) = list.iter_mut().find(|s| s.session_id == session_id) {
                let next_detail = detail.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                if sess.last_activity_kind != activity_kind || sess.last_activity_detail != next_detail {
                    kind_changed = true;
                    sess.last_activity_kind = activity_kind.to_owned();
                    sess.last_activity_detail = next_detail;
                }
                sess.last_activity_at_ms = now;
            }
        let prev_push = self.last_guard_push_ms.load(Ordering::Relaxed);
        let min_gap_ms = if kind_changed { 450 } else { 5_000 };
        if now.saturating_sub(prev_push) >= min_gap_ms {
            self.last_guard_push_ms.store(now, Ordering::Relaxed);
            self.notify_guard_ui_changed();
        }
    }

    fn set_session_lock_on_disconnect(&self, session_id: &str, enabled: bool) {
        let sid = session_id.trim();
        if sid.is_empty() {
            return;
        }
        if let Ok(mut set) = self.session_lock_on_disconnect.lock() {
            if enabled {
                set.insert(sid.to_owned());
            } else {
                set.remove(sid);
            }
        }
    }

    fn supports_passive_clipboard_poll(&self) -> bool {
        if self.is_desktop_host() {
            desktop_host::supports_passive_clipboard_poll()
        } else {
            false
        }
    }

    fn on_controller_disconnected(&self, session_id: &str) {
        self.mic_uplink.on_controller_disconnected(session_id);
        let (became_empty, gen_snapshot) = if let Ok(mut list) = self.active_controllers.write() {
            list.retain(|s| s.session_id != session_id);
            let empty = list.is_empty();
            // Snapshot gen under the same write lock as retain() so on_controller_connected
            // (which bumps controller_connect_gen before acquiring write) is strictly ordered.
            let connect_gen = self.controller_connect_gen.load(Ordering::Acquire);
            (empty, connect_gen)
        } else {
            (false, self.controller_connect_gen.load(Ordering::Acquire))
        };
        let wants_lock = if let Ok(mut lock_set) = self.session_lock_on_disconnect.lock() {
            let had_session = lock_set.remove(session_id);
            if became_empty {
                lock_set.clear();
            }
            had_session
        } else {
            false
        };
        self.sync_desktop_power_keepawake();
        let owned_vds: Vec<String> = if let Ok(mut vd_map) = self.session_virtual_displays.write() {
            let removed = vd_map.remove(session_id).unwrap_or_default();
            if became_empty {
                vd_map.clear();
                removed
            } else {
                removed
                    .into_iter()
                    .filter(|vid| !vd_map.values().any(|others| others.iter().any(|o| o == vid)))
                    .collect()
            }
        } else {
            Vec::new()
        };
        if let Ok(mut meta) = self.session_handoff_meta.write() {
            meta.remove(session_id);
        }
        if let Ok(mut tk) = self.targeted_kicked_sessions.write() {
            tk.remove(session_id);
        }
        if let Ok(mut pend) = self.pending_handoffs.write() {
            pend.remove(session_id);
        }
        if became_empty && self.is_still_empty_for_gen(gen_snapshot) {
            self.safety_notice_session_max_rank
                .store(0, Ordering::Release);
            self.blackout_enabled.store(false, Ordering::SeqCst);
            self.mic_uplink.host_mute(Some("all_controllers_disconnected"));
            self.clear_queued_audio();
            #[cfg(target_os = "android")]
            {
                self.release_all_held_android_inputs();
                self.sync_android_blackout(false);
            }
            if self.is_desktop_host() {
                // Fast, non-blocking capture teardown first so a slow Mutter `SetCrtcGamma`
                // restore never stalls Tokio Drop long enough to wipe a 2s reconnect.
                if self.is_still_empty_for_gen(gen_snapshot) {
                    self.release_all_held_desktop_inputs_with_force(true);
                    let _ = desktop_host::set_host_cursor_hidden("all", false);
                    desktop_host::set_cursor_capture_enabled(false);
                    // Offload blocking privacy blackout restore (Mutter SetCrtcGamma D-Bus
                    // calls can stall 1.5-4.5s) onto a dedicated thread guarded by gen_snapshot.
                    let self_weak_privacy = self
                        .self_weak
                        .read()
                        .ok()
                        .and_then(|g| g.clone());
                    let restore_privacy = move || {
                        if let Some(b) = self_weak_privacy
                            .as_ref()
                            .and_then(std::sync::Weak::upgrade)
                        {
                            let _guard = b.privacy_op_lock.lock().unwrap_or_else(|p| p.into_inner());
                            if b.is_still_empty_for_gen(gen_snapshot) {
                                let _ = desktop_host::set_privacy_blackout(false);
                            }
                        } else {
                            let _ = desktop_host::set_privacy_blackout(false);
                        }
                    };
                    #[cfg(test)]
                    restore_privacy();
                    #[cfg(not(test))]
                    let _ = std::thread::Builder::new()
                        .name("kuku-privacy-restore".into())
                        .spawn(restore_privacy);
                }
                if self.is_still_empty_for_gen(gen_snapshot) {
                    desktop_host::pause_capture_on_disconnect();
                    self.clear_cached_desktop_frame();
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    if let Ok(mut g) = self.desktop_active_display.write() {
                        *g = None;
                    }
                    if wants_lock {
                        #[cfg(test)]
                        self.test_disconnect_lock_count
                            .fetch_add(1, Ordering::Relaxed);
                        #[cfg(all(
                            not(test),
                            any(target_os = "windows", target_os = "macos", target_os = "linux")
                        ))]
                        {
                            let _ = std::thread::Builder::new()
                                .name("kuku-disconnect-lock".into())
                                .spawn(|| {
                                    let _ = desktop_host::send_key_combo("lock_screen");
                                });
                        }
                    }
                }
            }
        }
        if self.is_desktop_host() && (became_empty || !owned_vds.is_empty()) {
            let self_arc = self
                .self_weak
                .read()
                .ok()
                .and_then(|g| g.as_ref().and_then(std::sync::Weak::upgrade));
            let run_cleanup = move || {
                if became_empty {
                    if !cfg!(test) {
                        std::thread::sleep(std::time::Duration::from_millis(2500));
                    }
                    let still_empty = self_arc
                        .as_ref()
                        .map(|b| b.is_still_empty_for_gen(gen_snapshot))
                        .unwrap_or(true);
                    if still_empty {
                        desktop_host::stop_capture();
                        #[cfg(target_os = "windows")]
                        desktop_host::restore_auto_virtual_display_if_active();
                        desktop_host::restore_all_display_resolutions();
                    }
                } else {
                    for vid in owned_vds {
                        let _ = desktop_host::remove_virtual_display(&vid);
                    }
                }
                if let Some(b) = self_arc {
                    b.invalidate_desktop_caps_cache();
                    b.notify_guard_ui_changed();
                }
            };
            if cfg!(test) {
                run_cleanup();
            } else {
                let _ = std::thread::Builder::new()
                    .name("kuku-host-disconnect-cleanup".into())
                    .spawn(run_cleanup);
            }
        }
        self.notify_guard_ui_changed();
    }

    fn bound_account_user_id(&self) -> Option<String> {
        self.bound_user_id.read().ok().and_then(|g| g.clone())
    }

    fn staging_dir(&self) -> PathBuf {
        self.staging_dir.clone()
    }

    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
        if self.is_desktop_host() {
            let monitors = desktop_host::list_monitors();
            let count = monitors.len().min(u8::MAX as usize).max(1) as u8;
            let kind = self.desktop_node_kind();
            let status = if self.is_shield_paused() {
                "stopped".to_owned()
            } else {
                "online".to_owned()
            };
            let term_caps = if self.allow_remote_terminal.load(Ordering::SeqCst) {
                let fs_scope = self.current_filesystem_scope();
                let mut tc = TerminalTargetCapabilities::for_node_kind(kind, &fs_scope);
                tc.known_paths = Some(detect_known_user_paths());
                tc.supports_tcp_tunnel = true;
                tc.tcp_tunnel_scope = "routable".to_owned();
                Some(tc)
            } else {
                None
            };
            let mcp_caps = Some(self.current_mcp_capabilities());
            let pm_scope = self.port_mapping_scope();
            let pm_caps = Some(PortMappingTargetCapabilities {
                supported: self.allows_port_mapping() && pm_scope != "disabled",
                scope: pm_scope.to_owned(),
                supports_probe: true,
                supports_socks5_via_tcp: true,
                max_concurrent_streams: 128,
                guest_blocked: false,
            });
        let (supports_mic_uplink, mic_uplink_codecs, mic_sample_rates) =
            self.mic_uplink.capabilities();
            let (supports_hide_cursor, vdd_ready) = self.refresh_capabilities();
            if monitors.is_empty() {
                let (screen_ok, _) = self.permission_grants();
                let mut caps = TargetCapabilities::for_desktop_host(kind, 1, 60);
                if kind == RemoteNodeKind::WindowsDesktop && desktop_host::supports_native_multitouch() {
                    caps.input.multitouch_slots = 10;
                }
                caps.media.codecs = probed_desktop_video_codecs();
                caps.media.supports_mic_uplink = supports_mic_uplink;
                caps.media.mic_uplink_codecs = mic_uplink_codecs.clone();
                caps.media.mic_sample_rates = mic_sample_rates.clone();
                let host_has_hw_video = caps.media.codecs.iter().any(|c| {
                    matches!(
                        c,
                        VideoFrameCodec::H264AnnexB
                            | VideoFrameCodec::HevcAnnexB
                            | VideoFrameCodec::Av1
                            | VideoFrameCodec::Vp9
                    )
                });
                caps.media.supports_hybrid_gfx_v1 = self.allow_host_hybrid_gfx() && host_has_hw_video;
                caps.media.supports_hybrid_gfx_batch_v2 = caps.media.supports_hybrid_gfx_v1;
                caps.media.supports_hybrid_gfx_history_cache = caps.media.supports_hybrid_gfx_v1;
                caps.media.supports_pure_tile_lite = self.allow_host_hybrid_gfx();
                if let Some(ref mut d) = caps.desktop {
                    d.supports_hide_host_cursor = supports_hide_cursor;
                    d.virtual_display_ready = Some(vdd_ready);
                    d.supports_multi_display_streams = true;
                }
                let (res, hz) = if kind == RemoteNodeKind::LinuxDesktop
                    && !screen_ok
                    && !desktop_host::linux_desktop_has_capture_capability()
                {
                    caps.media.codecs.clear();
                    caps.media.supports_yuv444 = false;
                    caps.media.supports_hybrid_gfx_v1 = false;
                    caps.media.supports_hybrid_gfx_batch_v2 = false;
                    caps.media.supports_hybrid_gfx_history_cache = false;
                    caps.media.supports_pure_tile_lite = false;
                    caps.media.max_refresh_rate = 0;
                    caps.input = kuku_proto::InputCapabilities {
                        multitouch_slots: 0,
                        hid_keyboard: false,
                        gamepad: false,
                        relative_mouse: false,
                        cursor_shape_sync: false,
                        trackpad_gestures: false,
                        ext: kuku_proto::KrpExtBag::new(),
                    };
                    ((0, 0), 0)
                } else {
                    ((1920, 1080), 60)
                };
                caps.terminal = term_caps;
                caps.mcp = mcp_caps;
                caps.port_mapping = pm_caps;
                return vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: format!("{} · Display 1", self.current_host_name()),
                    status,
                    resolution: res,
                    refresh_rate: hz,
                    android_api: None,
                    capabilities: caps,
                    battery_percent: None,
                }];
            }
            let all_mon_opt = if monitors.len() >= 2 {
                desktop_host::compute_virtual_desktop_bounds(&monitors)
            } else {
                None
            };
            let mut summaries: Vec<RemoteTargetSummary> = monitors
                .into_iter()
                .map(|m| {
                    let mut caps = TargetCapabilities::for_desktop_host(kind, count, m.refresh_rate);
                    if kind == RemoteNodeKind::WindowsDesktop
                        && desktop_host::supports_native_multitouch()
                    {
                        caps.input.multitouch_slots = 10;
                    }
                    caps.media.codecs = probed_desktop_video_codecs();
                    caps.media.supports_mic_uplink = supports_mic_uplink;
                    caps.media.mic_uplink_codecs = mic_uplink_codecs.clone();
                    caps.media.mic_sample_rates = mic_sample_rates.clone();
                    let host_has_hw_video = caps.media.codecs.iter().any(|c| {
                        matches!(
                            c,
                            VideoFrameCodec::H264AnnexB
                                | VideoFrameCodec::HevcAnnexB
                                | VideoFrameCodec::Av1
                                | VideoFrameCodec::Vp9
                        )
                    });
                    caps.media.supports_hybrid_gfx_v1 =
                        self.allow_host_hybrid_gfx() && host_has_hw_video;
                    caps.media.supports_hybrid_gfx_batch_v2 = caps.media.supports_hybrid_gfx_v1;
                    caps.media.supports_hybrid_gfx_history_cache =
                        caps.media.supports_hybrid_gfx_v1;
                    caps.media.supports_pure_tile_lite = self.allow_host_hybrid_gfx();
                    if let Some(ref mut d) = caps.desktop {
                        d.is_virtual = desktop_host::is_managed_virtual_monitor(&m);
                        d.supports_hide_host_cursor = supports_hide_cursor;
                        d.virtual_display_ready = Some(vdd_ready);
                        d.supports_multi_display_streams = true;
                    }
                    caps.terminal = term_caps.clone();
                    caps.mcp = mcp_caps.clone();
                    caps.port_mapping = pm_caps.clone();
                    let resolution = m.effective_pixel_resolution();
                    RemoteTargetSummary {
                        id: m.id,
                        name: m.name,
                        status: status.clone(),
                        resolution,
                        refresh_rate: m.refresh_rate,
                        android_api: None,
                        capabilities: caps,
                        battery_percent: None,
                    }
                })
                .collect();
            if summaries.len() >= 2
                && !summaries
                    .iter()
                    .any(|t| t.id == desktop_host::ALL_MONITORS_TARGET_ID)
                && let Some(all_mon) = all_mon_opt
            {
                let mut caps =
                    TargetCapabilities::for_desktop_host(kind, count, all_mon.refresh_rate);
                if kind == RemoteNodeKind::WindowsDesktop
                    && desktop_host::supports_native_multitouch()
                {
                    caps.input.multitouch_slots = 10;
                }
                caps.media.codecs = probed_desktop_video_codecs();
                caps.media.supports_mic_uplink = supports_mic_uplink;
                caps.media.mic_uplink_codecs = mic_uplink_codecs.clone();
                caps.media.mic_sample_rates = mic_sample_rates.clone();
                let host_has_hw_video = caps.media.codecs.iter().any(|c| {
                    matches!(
                        c,
                        VideoFrameCodec::H264AnnexB
                            | VideoFrameCodec::HevcAnnexB
                            | VideoFrameCodec::Av1
                            | VideoFrameCodec::Vp9
                    )
                });
                caps.media.supports_hybrid_gfx_v1 = self.allow_host_hybrid_gfx() && host_has_hw_video;
                caps.media.supports_hybrid_gfx_batch_v2 = caps.media.supports_hybrid_gfx_v1;
                caps.media.supports_hybrid_gfx_history_cache = caps.media.supports_hybrid_gfx_v1;
                caps.media.supports_pure_tile_lite = self.allow_host_hybrid_gfx();
                if let Some(ref mut d) = caps.desktop {
                    d.is_virtual = false;
                    d.supports_hide_host_cursor = supports_hide_cursor;
                    d.virtual_display_ready = Some(vdd_ready);
                    d.supports_multi_display_streams = true;
                }
                caps.terminal = term_caps;
                caps.mcp = mcp_caps;
                caps.port_mapping = pm_caps;
                let all_resolution = all_mon.effective_pixel_resolution();
                summaries.push(RemoteTargetSummary {
                    id: all_mon.id,
                    name: "全部显示器 (All Displays)".to_owned(),
                    status,
                    resolution: all_resolution,
                    refresh_rate: all_mon.refresh_rate,
                    android_api: None,
                    capabilities: caps,
                    battery_percent: None,
                });
            }
            return summaries;
        }
        if !cfg!(any(target_os = "android", target_os = "ios"))
            && !matches!(self.os_platform.as_str(), "android" | "ios")
        {
            return Vec::new();
        }
        let (vw, vh) = self
            .video_dimensions
            .read()
            .ok()
            .map(|g| *g)
            .unwrap_or((0, 0));
        let (w, h) = if vw > 0 && vh > 0 {
            (vw, vh)
        } else {
            self.latest_frame
                .read()
                .map(|g| (g.0, g.1))
                .unwrap_or((360, 640))
        };
        let bat = self.battery_percent.load(Ordering::Relaxed);
        let max_hz = if self.os_platform == "android" {
            u32::from(self.android_max_refresh_hz.load(Ordering::Relaxed).clamp(30, 120))
        } else {
            90
        };
        let mut caps = TargetCapabilities::for_physical_android_phone(max_hz);
        if self.os_platform == "android" {
            // Android hosts support idle-only hybrid tile convergence (250ms delay); iOS stays ClassicVideo (`docs/34` §3.2).
            caps.media.supports_hybrid_gfx_v1 = self.allow_host_hybrid_gfx();
            caps.media.supports_hybrid_gfx_batch_v2 = caps.media.supports_hybrid_gfx_v1;
            caps.media.supports_hybrid_gfx_history_cache = caps.media.supports_hybrid_gfx_v1;
            caps.media.supports_pure_tile_lite = false;
        }
        if self.os_platform == "android" && self.android_status_synced.load(Ordering::Relaxed) {
            caps.input.multitouch_slots = if self.android_a11y_granted.load(Ordering::Relaxed) {
                10
            } else {
                0
            };
        }
        caps.mcp = Some(self.current_mcp_capabilities());
        vec![RemoteTargetSummary {
            id: "primary".into(),
            name: self.current_host_name(),
            status: if self.is_shield_paused() {
                "stopped".into()
            } else {
                "online".into()
            },
            resolution: (w, h),
            refresh_rate: max_hz,
            android_api: Some(35),
            capabilities: caps,
            battery_percent: if bat <= 100 { Some(bat) } else { None },
        }]
    }

    fn start_target(&self, target_id: &str) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if self.is_desktop_host() {
            if !target_id.starts_with("display-")
                && target_id != "primary"
                && target_id != desktop_host::ALL_MONITORS_TARGET_ID
            {
                return Err(format!("unknown desktop display {target_id}"));
            }
            return Ok(());
        }
        if target_id != "primary" {
            return Err(format!("unknown agent target {target_id}"));
        }
        Ok(())
    }

    fn stop_target(&self, target_id: &str) -> Result<(), String> {
        if self.is_desktop_host() {
            if !target_id.starts_with("display-")
                && target_id != "primary"
                && target_id != desktop_host::ALL_MONITORS_TARGET_ID
            {
                return Err(format!("unknown desktop display {target_id}"));
            }
            desktop_host::stop_capture();
            self.clear_cached_desktop_frame();
            return Ok(());
        }
        if target_id != "primary" {
            return Err(format!("unknown agent target {target_id}"));
        }
        self.blackout_enabled.store(false, Ordering::SeqCst);
        Ok(())
    }

    fn clone_target(&self, _target_id: &str, _new_name: Option<&str>) -> Result<String, String> {
        Err("physical_device_clone_unsupported".into())
    }

    fn list_apps(&self, _target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        #[cfg(target_os = "android")]
        {
            if let Ok(res) = self.call_android_agent_plugin("listInstalledApps", serde_json::json!({}))
                && let Some(arr) = res.get("apps").and_then(|v| v.as_array())
            {
                            let mut parsed = Vec::with_capacity(arr.len());
                            for item in arr {
                                let Some(pkg) = item.get("packageName").and_then(|v| v.as_str()) else {
                                    continue;
                                };
                                parsed.push(RemoteAppEntry {
                                    package_name: pkg.to_owned(),
                                    label: item
                                        .get("label")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or(pkg)
                                        .to_owned(),
                                    version_name: item
                                        .get("versionName")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("1.0")
                                        .to_owned(),
                                    is_game: item
                                        .get("isGame")
                                        .and_then(|v| v.as_bool())
                                        .unwrap_or(false),
                                    recommended_orientation: item
                                        .get("recommendedOrientation")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("portrait")
                                        .to_owned(),
                                    icon_data_url: None,
                                });
                            }
                            if !parsed.is_empty() {
                                parsed.sort_by(|a, b| {
                                    b.is_game
                                        .cmp(&a.is_game)
                                        .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
                                });
                                if let Ok(mut cat) = self.apps_catalog.write() {
                                    *cat = parsed.clone();
                                }
                                return Ok(parsed);
                            }
                        }
        }
        Ok(self
            .apps_catalog
            .read()
            .map(|g| g.clone())
            .unwrap_or_default())
    }

    fn launch_app(
        &self,
        _target_id: &str,
        package_name: &str,
        _auto_start: bool,
        _orientation: Option<&str>,
    ) -> Result<String, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if let Ok(mut g) = self.launched_packages.lock() {
            g.push(package_name.to_owned());
        }
        #[cfg(target_os = "android")]
        {
            if let Ok(res) = self.call_android_agent_plugin(
                "launchApp",
                serde_json::json!({ "packageName": package_name }),
            ) {
                return Ok(res
                    .get("detail")
                    .and_then(|v| v.as_str())
                    .unwrap_or("launched")
                    .to_owned());
            }
        }
        Ok(format!("agent queued launch for {package_name}"))
    }

    fn install_staged_package(
        &self,
        target_id: &str,
        package_path: &Path,
        auto_launch: bool,
    ) -> Result<(Option<String>, String), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        let meta = kuku_apk::inspect_package_file(package_path).map_err(|e| e.to_string())?;
        if let Ok(mut g) = self.installed_packages.lock() {
            g.push(meta.package_name.clone());
        }
        if let Ok(mut catalog) = self.apps_catalog.write()
            && !catalog.iter().any(|a| a.package_name == meta.package_name) {
                catalog.push(RemoteAppEntry {
                    package_name: meta.package_name.clone(),
                    label: meta.app_label.clone(),
                    version_name: meta.version_name.clone(),
                    is_game: meta.is_game,
                    recommended_orientation: meta.recommended_orientation.clone(),
                    icon_data_url: None,
                });
            }
        #[cfg(target_os = "android")]
        {
            if self.ui_port.read().ok().and_then(|g| g.clone()).is_some() {
                let res = self.call_android_agent_plugin(
                    "installSplitPackages",
                    serde_json::json!({
                        "packageFiles": [package_path.to_string_lossy().to_string()]
                    }),
                )?;
                    let detail = res
                        .get("detail")
                        .and_then(|v| v.as_str())
                        .unwrap_or("PackageInstaller completed")
                        .to_owned();
                    if auto_launch {
                        let _ = self.launch_app(
                            target_id,
                            &meta.package_name,
                            true,
                            Some(&meta.recommended_orientation),
                        );
                    }
                    return Ok((Some(meta.package_name), detail));
                }
        }
        if auto_launch {
            let _ = self.launch_app(
                target_id,
                &meta.package_name,
                true,
                Some(&meta.recommended_orientation),
            );
        }
        Ok((
            Some(meta.package_name.clone()),
            format!("staged for PackageInstaller.Session: {}", package_path.display()),
        ))
    }

    fn list_remote_files(
        &self,
        _target_id: &str,
        path: Option<&str>,
    ) -> Result<(String, Option<String>, Vec<RemoteFileEntry>), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        let is_drives_virtual_path =
            path.is_some_and(|p| matches!(p.trim(), "@drives" | "/@drives"));
        if is_drives_virtual_path && self.current_filesystem_scope() != "full_filesystem" {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: @drives requires full_filesystem scope".into(),
            );
        }
        #[cfg(target_os = "windows")]
        if is_drives_virtual_path && self.is_desktop_host() {
            let mut entries = Vec::new();
            for letter in b'A'..=b'Z' {
                let drive_fs = format!("{}:\\", letter as char);
                if PathBuf::from(&drive_fs).is_dir() {
                    let label = format!("{}:", letter as char);
                    entries.push(RemoteFileEntry {
                        name: label.clone(),
                        path: format!("/{label}"),
                        is_dir: true,
                        size_bytes: 0,
                        modified_ms: 0,
                    });
                }
            }
            return Ok(("/@drives".into(), None, entries));
        }
        let effective_path = if is_drives_virtual_path {
            Some("/")
        } else {
            path
        };
        let (fs_dir, display_dir, parent) = self.resolve_agent_file_path(effective_path)?;
        let rd = fs::read_dir(&fs_dir)
            .map_err(|e| format!("unable to read {display_dir}: {e}"))?;
        let mut entries = Vec::new();
        for item in rd.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            if !self.is_desktop_host() && name.starts_with('.') {
                continue;
            }
            let Ok(meta) = item.metadata() else {
                continue;
            };
            let is_dir = meta.is_dir();
            let size_bytes = if is_dir { 0 } else { meta.len() };
            let modified_ms = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let child_path = if display_dir == "/" {
                format!("/{name}")
            } else {
                format!("{display_dir}/{name}")
            };
            entries.push(RemoteFileEntry {
                name,
                path: child_path,
                is_dir,
                size_bytes,
                modified_ms,
            });
        }
        entries.sort_by(|a, b| {
            b.is_dir
                .cmp(&a.is_dir)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok((display_dir, parent, entries))
    }

    fn create_remote_dir(&self, _target_id: &str, path: &str) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        let (fs_dir, display_dir, _) = self.resolve_agent_file_path(Some(path))?;
        if display_dir == "/" {
            return Err("cannot recreate root directory".into());
        }
        fs::create_dir_all(&fs_dir).map_err(|e| format!("unable to create directory: {e}"))?;
        #[cfg(target_os = "windows")]
        win_fs_security::apply_interactive_user_acl_to_created_path(&fs_dir, true);
        Ok(())
    }

    fn delete_remote_file(&self, _target_id: &str, path: &str) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        let (fs_path, display_path, _) = self.resolve_agent_file_path_inner(Some(path), true)?;
        if display_path == "/" {
            return Err("DELETE_PROTECTED_PATH: cannot delete root directory".into());
        }
        let shared_root = self.shared_storage_root();
        let carveout = self.shared_files_carveout(&shared_root);
        let env = build_live_host_path_env(&self.os_platform, &shared_root);
        ensure_safe_delete_target(
            &fs_path,
            &env.known,
            &shared_root,
            &self.host_data_dir,
            carveout.as_deref(),
        )?;
        let meta = fs::symlink_metadata(&fs_path).map_err(|e| format!("not found: {e}"))?;
        if meta.file_type().is_symlink() {
            fs::remove_file(&fs_path)
                .or_else(|_| fs::remove_dir(&fs_path))
                .map_err(|e| format!("unable to delete symlink: {e}"))
        } else if meta.is_dir() {
            fs::remove_dir_all(&fs_path).map_err(|e| format!("unable to delete folder: {e}"))
        } else {
            fs::remove_file(&fs_path).map_err(|e| format!("unable to delete file: {e}"))
        }
    }

    fn stat_remote_file(
        &self,
        _target_id: &str,
        path: &str,
    ) -> Result<Option<RemoteFileEntry>, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        let (fs_path, display_path, _) = self.resolve_agent_file_path(Some(path))?;
        let Ok(meta) = fs::metadata(&fs_path) else {
            return Ok(None);
        };
        let is_dir = meta.is_dir();
        let size_bytes = if is_dir { 0 } else { meta.len() };
        let modified_ms = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let name = fs_path
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&display_path)
            .to_owned();
        Ok(Some(RemoteFileEntry {
            name,
            path: display_path,
            is_dir,
            size_bytes,
            modified_ms,
        }))
    }

    fn push_staged_file(
        &self,
        target_id: &str,
        staged_path: &Path,
        original_name: &str,
    ) -> Result<String, String> {
        self.push_staged_file_to(target_id, staged_path, original_name, None)
    }

    fn push_staged_file_to(
        &self,
        _target_id: &str,
        staged_path: &Path,
        original_name: &str,
        dest_dir: Option<&str>,
    ) -> Result<String, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        let default_dest =
            if self.is_desktop_host() && self.current_filesystem_scope() != "sandbox_shared" {
                "@downloads/KuKuShare"
            } else {
                "/Download/KuKuShare"
            };
        let target_dir_str = dest_dir
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(default_dest);
        let (fs_dir, display_dir, _) = self.resolve_agent_file_path(Some(target_dir_str))?;
        let clean_name = Path::new(original_name)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty() && *s != "." && *s != "..")
            .unwrap_or("shared-file.bin");
        let _dest = atomic_stage_uploaded_file(staged_path, &fs_dir, clean_name)?;
        let joined = if display_dir == "/" {
            format!("/{clean_name}")
        } else {
            format!("{display_dir}/{clean_name}")
        };
        Ok(joined)
    }

    fn stage_remote_file_for_download(
        &self,
        _target_id: &str,
        remote_path: &str,
    ) -> Result<(PathBuf, String, bool), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        let (fs_path, display_path, _) = self.resolve_agent_file_path(Some(remote_path))?;
        if display_path == "/" || !fs_path.is_file() {
            return Err("target path is not a downloadable file".into());
        }
        let name = fs_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("download.bin")
            .to_owned();
        Ok((fs_path, name, false))
    }

    fn set_blackout_keepawake(&self, _target_id: &str, enabled: bool) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        #[cfg(target_os = "android")]
        if enabled {
            return Err(
                "CAPABILITY_UNSUPPORTED: Android 系统录屏无法排除本地黑屏遮罩，手机被控端暂不支持隐私防窥黑屏"
                    .into(),
            );
        }
        if self.is_desktop_host() {
            let rolled_back = {
                let _guard = self.privacy_op_lock.lock().unwrap_or_else(|p| p.into_inner());
                desktop_host::set_privacy_blackout(enabled)?;
                if enabled && self.active_controllers.read().is_ok_and(|l| l.is_empty()) {
                    // Disconnect raced while enabling privacy blackout; roll back cleanly
                    // under privacy_op_lock so the local curtain is never left stuck ON.
                    let _ = desktop_host::set_privacy_blackout(false);
                    self.blackout_enabled.store(false, Ordering::SeqCst);
                    true
                } else {
                    self.blackout_enabled.store(enabled, Ordering::SeqCst);
                    false
                }
            };
            if rolled_back {
                self.notify_guard_ui_changed();
                return Err("controller_disconnected".into());
            }
        } else {
            self.blackout_enabled.store(enabled, Ordering::SeqCst);
        }
        if enabled {
            self.mic_uplink.host_mute(Some("privacy_shield"));
        }
        #[cfg(target_os = "android")]
        self.sync_android_blackout(enabled);
        self.notify_guard_ui_changed();
        Ok(())
    }

    fn get_clipboard(&self, _target_id: &str) -> Result<String, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if self.is_desktop_host() {
            let txt = desktop_host::get_clipboard()?;
            if let Ok(mut g) = self.clipboard.write() {
                *g = txt.clone();
            }
            return Ok(txt);
        }
        #[cfg(target_os = "android")]
        {
            if let Ok(res) =
                self.call_android_agent_plugin("getSystemClipboard", serde_json::json!({}))
                && let Some(txt) = res.get("text").and_then(|v| v.as_str())
            {
                if let Ok(mut g) = self.clipboard.write() {
                    *g = txt.to_owned();
                }
                return Ok(txt.to_owned());
            }
        }
        #[cfg(target_os = "ios")]
        {
            unsafe extern "C" {
                fn kuku_ios_get_clipboard() -> *mut std::ffi::c_char;
                fn kuku_ios_free_str(ptr: *mut std::ffi::c_char);
            }
            let raw = unsafe { kuku_ios_get_clipboard() };
            if !raw.is_null() {
                let txt = unsafe { std::ffi::CStr::from_ptr(raw) }
                    .to_string_lossy()
                    .into_owned();
                unsafe { kuku_ios_free_str(raw) };
                if let Ok(mut g) = self.clipboard.write() {
                    *g = txt.clone();
                }
                return Ok(txt);
            }
        }
        Ok(self.clipboard.read().map(|g| g.clone()).unwrap_or_default())
    }

    fn set_clipboard(&self, _target_id: &str, text: &str) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if self.is_desktop_host() {
            desktop_host::set_clipboard(text)?;
            if let Ok(mut g) = self.clipboard.write() {
                *g = text.to_owned();
            }
            return Ok(());
        }
        if let Ok(mut g) = self.clipboard.write() {
            *g = text.to_owned();
        }
        #[cfg(target_os = "ios")]
        {
            unsafe extern "C" {
                fn kuku_ios_set_clipboard(utf8: *const std::ffi::c_char) -> i32;
            }
            if let Ok(cstr) = std::ffi::CString::new(text) {
                unsafe {
                    let _ = kuku_ios_set_clipboard(cstr.as_ptr());
                }
            }
        }
        #[cfg(target_os = "android")]
        {
            let _ = self.call_android_agent_plugin(
                "setSystemClipboard",
                serde_json::json!({ "text": text }),
            );
        }
        Ok(())
    }

    fn get_clipboard_bundle_with_meta(
        &self,
        target_id: &str,
    ) -> Option<(Option<String>, Vec<kuku_proto::ClipboardFileItem>, u64, u64)> {
        if self.is_shield_paused() {
            return None;
        }
        if self.is_desktop_host() {
            let bundle = match desktop_host::read_local_clipboard_bundle_ex(cfg!(test)) {
                Ok(b) => b,
                Err(err) => {
                    tracing::warn!(%err, "desktop host failed to read local clipboard bundle");
                    return None;
                }
            };
            if bundle.kind == "files" && !bundle.files.is_empty() {
                let mut items = Vec::with_capacity(bundle.files.len());
                for f in bundle.files {
                    if let Ok((_fs_path, display_path, _)) =
                        self.resolve_agent_file_path(Some(&f.local_path))
                    {
                        items.push(kuku_proto::ClipboardFileItem {
                            name: f.name,
                            remote_path: display_path,
                            size_bytes: f.size_bytes,
                            is_dir: f.is_dir,
                        });
                    }
                }
                if !items.is_empty() {
                    return Some((None, items, bundle.seq, bundle.updated_at_ms));
                }
                return Some((Some(String::new()), Vec::new(), bundle.seq, bundle.updated_at_ms));
            }
            if bundle.kind == "text" {
                if let Ok(mut g) = self.clipboard.write() {
                    *g = bundle.text.clone();
                }
                return Some((Some(bundle.text), Vec::new(), bundle.seq, bundle.updated_at_ms));
            }
            return Some((Some(String::new()), Vec::new(), bundle.seq, bundle.updated_at_ms));
        }
        #[cfg(target_os = "android")]
        {
            if let Ok(res) =
                self.call_android_agent_plugin("getSystemClipboard", serde_json::json!({}))
                && let Some(txt) = res.get("text").and_then(|v| v.as_str())
            {
                let seq = res.get("seq").and_then(|v| v.as_u64()).unwrap_or(0);
                let updated_at_ms = res
                    .get("updatedAtMs")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if let Ok(mut g) = self.clipboard.write() {
                    *g = txt.to_owned();
                }
                return Some((Some(txt.to_owned()), Vec::new(), seq, updated_at_ms));
            }
        }
        #[cfg(target_os = "ios")]
        {
            unsafe extern "C" {
                fn kuku_ios_get_clipboard_meta(
                    out_seq: *mut u64,
                    out_updated_at_ms: *mut u64,
                    out_has_strings: *mut i32,
                    out_is_cached: *mut i32,
                );
            }
            let mut seq = 0u64;
            let mut updated_at_ms = 0u64;
            let mut has_strings = 0i32;
            let mut is_cached = 0i32;
            unsafe {
                kuku_ios_get_clipboard_meta(
                    &mut seq,
                    &mut updated_at_ms,
                    &mut has_strings,
                    &mut is_cached,
                );
            }
            if has_strings == 0 {
                Some((Some(String::new()), Vec::new(), seq, updated_at_ms))
            } else {
                let txt = self.get_clipboard(target_id).unwrap_or_default();
                Some((Some(txt), Vec::new(), seq, updated_at_ms))
            }
        }
        #[cfg(not(target_os = "ios"))]
        {
            self.get_clipboard(target_id)
                .ok()
                .map(|txt| (Some(txt), Vec::new(), 0, 0))
        }
    }

    fn clipboard_change_seq(&self, _target_id: &str) -> Option<u64> {
        if self.is_shield_paused() || !self.is_desktop_host() {
            return None;
        }
        let seq = desktop_host::poll_clipboard_seq_probe();
        (seq != 0).then_some(seq)
    }

    fn get_clipboard_bundle(
        &self,
        target_id: &str,
    ) -> Option<(Option<String>, Vec<kuku_proto::ClipboardFileItem>, u64)> {
        self.get_clipboard_bundle_with_meta(target_id)
            .map(|(txt, files, seq, _)| (txt, files, seq))
    }

    fn get_clipboard_bundle_full(&self, target_id: &str) -> Option<kuku_remote::HostClipboardSnapshot> {
        self.get_clipboard_bundle_full_ex(target_id, false)
    }

    fn get_clipboard_bundle_full_ex(
        &self,
        target_id: &str,
        include_files: bool,
    ) -> Option<kuku_remote::HostClipboardSnapshot> {
        if self.is_shield_paused() {
            return None;
        }
        if self.is_desktop_host() {
            let allow_files = include_files && crate::is_clipboard_file_sync_enabled();
            let bundle = match desktop_host::read_local_clipboard_bundle_ex(allow_files) {
                Ok(b) => b,
                Err(err) => {
                    tracing::warn!(%err, "desktop host failed to read local clipboard bundle");
                    return None;
                }
            };
            if bundle.kind == "files" && !bundle.files.is_empty() {
                let mut items = Vec::with_capacity(bundle.files.len());
                for f in bundle.files {
                    if let Ok((_fs_path, display_path, _)) =
                        self.resolve_agent_file_path(Some(&f.local_path))
                    {
                        items.push(kuku_proto::ClipboardFileItem {
                            name: f.name,
                            remote_path: display_path,
                            size_bytes: f.size_bytes,
                            is_dir: f.is_dir,
                        });
                    }
                }
                return Some(kuku_remote::HostClipboardSnapshot {
                    text: items.is_empty().then(String::new),
                    files: items,
                    image_png: None,
                    seq: bundle.seq,
                    updated_at_ms: bundle.updated_at_ms,
                });
            }
            if bundle.kind == "text" {
                if let Ok(mut g) = self.clipboard.write() {
                    *g = bundle.text.clone();
                }
                return Some(kuku_remote::HostClipboardSnapshot {
                    text: Some(bundle.text),
                    files: Vec::new(),
                    image_png: None,
                    seq: bundle.seq,
                    updated_at_ms: bundle.updated_at_ms,
                });
            }
            if bundle.kind == "image"
                && let Some(ref b64) = bundle.image_png_base64
                && b64.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN
                && let Some(png_bytes) = kuku_remote::base64_decode(b64)
                && desktop_host::is_valid_png_bytes(&png_bytes)
            {
                return Some(kuku_remote::HostClipboardSnapshot {
                    text: Some(String::new()),
                    files: Vec::new(),
                    image_png: Some(png_bytes),
                    seq: bundle.seq,
                    updated_at_ms: bundle.updated_at_ms,
                });
            }
            return Some(kuku_remote::HostClipboardSnapshot {
                text: Some(String::new()),
                files: Vec::new(),
                image_png: None,
                seq: bundle.seq,
                updated_at_ms: bundle.updated_at_ms,
            });
        }
        let _ = include_files;
        self.get_clipboard_bundle_with_meta(target_id).map(
            |(text, files, seq, updated_at_ms)| kuku_remote::HostClipboardSnapshot {
                text,
                files,
                image_png: None,
                seq,
                updated_at_ms,
            },
        )
    }

    fn set_clipboard_image(&self, _target_id: &str, png_bytes: &[u8]) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if !self.is_desktop_host() {
            return Err("IMAGE_CLIPBOARD_UNSUPPORTED".into());
        }
        desktop_host::write_local_clipboard_image(png_bytes).map(|_| ())
    }

    fn stage_clipboard_files(
        &self,
        _target_id: &str,
        remote_paths: &[String],
    ) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if !self.is_desktop_host() {
            return Err(
                "FILE_CLIPBOARD_DESKTOP_ONLY: staging file clipboard is only supported on desktop hosts"
                    .into(),
            );
        }
        if remote_paths.is_empty() {
            return Err("NO_FILES_TO_STAGE: remote_paths cannot be empty".into());
        }
        let mut local_paths = Vec::with_capacity(remote_paths.len().min(64));
        for raw in remote_paths.iter().take(64) {
            let trimmed = raw.trim();
            if trimmed.is_empty()
                || trimmed.contains('\0')
                || trimmed.split(['/', '\\']).any(|seg| seg == "..")
            {
                return Err("INVALID_PATH: invalid or traversing path in stage_clipboard_files".into());
            }
            let (fs_path, _display, _) = self.resolve_agent_file_path(Some(trimmed))?;
            if !fs_path.exists() {
                return Err(format!("CLIPBOARD_FILE_NOT_FOUND: {trimmed}"));
            }
            local_paths.push(fs_path.to_string_lossy().into_owned());
        }
        desktop_host::write_local_clipboard_files(&local_paths)?;
        Ok(())
    }

    fn resolve_drop_target(
        &self,
        target_id: &str,
        norm_x: u16,
        norm_y: u16,
    ) -> Result<kuku_proto::ResolvedDropTarget, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if !self.is_desktop_host() {
            return Ok(kuku_proto::ResolvedDropTarget {
                target_kind: "fallback".into(),
                target_dir: None,
                display_label: String::new(),
                prefer_clipboard_paste: false,
            });
        }
        let Some(mon) = self.resolve_desktop_monitor(target_id) else {
            return Ok(kuku_proto::ResolvedDropTarget {
                target_kind: "fallback".into(),
                target_dir: None,
                display_label: String::new(),
                prefer_clipboard_paste: false,
            });
        };
        let hint = desktop_host::resolve_drop_target_at(&mon, norm_x, norm_y);
        if let Some(ref raw_dir) = hint.target_dir
            && let Ok((fs_path, display_dir, _)) = self.resolve_agent_file_path(Some(raw_dir))
            && fs_path.is_dir()
        {
            return Ok(kuku_proto::ResolvedDropTarget {
                target_kind: hint.target_kind,
                target_dir: Some(display_dir),
                display_label: hint.display_label,
                prefer_clipboard_paste: hint.prefer_clipboard_paste,
            });
        }
        Ok(kuku_proto::ResolvedDropTarget {
            target_kind: hint.target_kind,
            target_dir: None,
            display_label: hint.display_label,
            prefer_clipboard_paste: hint.prefer_clipboard_paste,
        })
    }

    fn inspect_active_file_drag(
        &self,
        _target_id: &str,
    ) -> Option<(Vec<kuku_proto::ClipboardFileItem>, u64)> {
        if self.is_shield_paused() || !self.is_desktop_host() {
            return None;
        }
        let bundle = desktop_host::inspect_active_file_drag();
        if bundle.kind != "files" || bundle.files.is_empty() {
            return None;
        }
        let mut items = Vec::with_capacity(bundle.files.len());
        for f in bundle.files {
            if let Ok((_fs_path, display_path, _)) =
                self.resolve_agent_file_path(Some(&f.local_path))
            {
                items.push(kuku_proto::ClipboardFileItem {
                    name: f.name,
                    remote_path: display_path,
                    size_bytes: f.size_bytes,
                    is_dir: f.is_dir,
                });
            }
        }
        if items.is_empty() {
            None
        } else {
            Some((items, bundle.seq))
        }
    }

    fn latest_frame_seq(&self, target_id: &str) -> Option<u32> {
        if self.is_shield_paused() {
            return None;
        }
        if self.is_desktop_host() {
            let now = now_epoch_ms();
            self.desktop_last_poll_ms.store(now, Ordering::Relaxed);
            let Some(mon) = self.resolve_desktop_monitor(target_id) else {
                #[cfg(target_os = "linux")]
                {
                    static LAST_NO_MON_WARN_MS: AtomicU64 = AtomicU64::new(0);
                    let prev = LAST_NO_MON_WARN_MS.load(Ordering::Relaxed);
                    if now.saturating_sub(prev) >= 5_000
                        && LAST_NO_MON_WARN_MS
                            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                    {
                        let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
                        let mons = desktop_host::list_monitors();
                        let portal_active =
                            crate::linux::pipewire_capture::is_portal_session_active();
                        let helper_ok = !prelogin
                            && crate::linux::helper_ipc::is_helper_connected_or_available();
                        tracing::warn!(
                            target_id,
                            prelogin,
                            monitor_count = mons.len(),
                            portal_active,
                            helper_ok,
                            prefer_drm = desktop_host::is_linux_prefer_drm_capture(),
                            "[video.linux] latest_frame_seq skipped: resolve_desktop_monitor returned None"
                        );
                    }
                }
                return None;
            };
            #[cfg(target_os = "macos")]
            {
                if desktop_host::take_user_stopped_capture() {
                    self.handle_macos_user_stopped_capture();
                    return None;
                }
                if unsafe { kuku_macos_preflight_screen_capture() == 0 } {
                    handle_macos_screen_capture_denied("latest_frame_seq");
                    return None;
                }
                if self.prefer_h264.load(Ordering::Relaxed) && desktop_host::latest_h264_seq() > 0 {
                    // Zero-copy SCStream -> VideoToolbox H.264 is active; avoid falling back to RGBA path.
                    return None;
                }
                self.ensure_desktop_display_capture_started(&mon, true);
                let seq = desktop_host::latest_capture_seq();
                return if seq > 0 { Some(seq) } else { None };
            }
            #[cfg(target_os = "linux")]
            {
                if !desktop_host::is_screen_capture_granted_fast() {
                    static LAST_PERM_WARN_MS: AtomicU64 = AtomicU64::new(0);
                    let prev = LAST_PERM_WARN_MS.load(Ordering::Relaxed);
                    if now.saturating_sub(prev) >= 5_000
                        && LAST_PERM_WARN_MS
                            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                    {
                        let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
                        let mons = desktop_host::list_monitors();
                        let portal_active =
                            crate::linux::pipewire_capture::is_portal_session_active();
                        let helper_ok = !prelogin
                            && crate::linux::helper_ipc::is_helper_connected_or_available();
                        tracing::warn!(
                            target_id,
                            prelogin,
                            monitor_count = mons.len(),
                            portal_active,
                            helper_ok,
                            prefer_drm = desktop_host::is_linux_prefer_drm_capture(),
                            "[video.linux] latest_frame_seq skipped: screen capture permission not granted"
                        );
                    }
                    return None;
                }
                desktop_host::register_frame_notify(&self.frame_notify);
                self.ensure_desktop_display_capture_started(&mon, true);
                let seq = desktop_host::latest_capture_seq();
                return if seq > 0 { Some(seq) } else { None };
            }
            #[cfg(target_os = "windows")]
            {
                let _ = now;
                desktop_host::register_frame_notify(&self.frame_notify);
                let fps = self.target_capture_fps.load(Ordering::Relaxed).clamp(15, 144);
                let seq = desktop_host::latest_capture_seq_for(&mon, fps);
                return if seq > 0 { Some(seq) } else { None };
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            {
                let _ = mon;
                return None;
            }
        }
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            let seq = unsafe { kuku_ios_latest_capture_seq() };
            return if seq > 0 { Some(seq) } else { None };
        }
        Some(self.last_frame_seq.load(Ordering::SeqCst))
    }

    fn lazy_idle_rgba_frame(&self, target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        #[cfg(target_os = "macos")]
        {
            if self.is_shield_paused() {
                return None;
            }
            if self.is_desktop_host() {
                let now = now_epoch_ms();
                self.desktop_last_poll_ms.store(now, Ordering::Relaxed);
                let mon = self.resolve_desktop_monitor(target_id)?;
                if desktop_host::take_user_stopped_capture() {
                    self.handle_macos_user_stopped_capture();
                    return None;
                }
                if unsafe { kuku_macos_preflight_screen_capture() == 0 } {
                    handle_macos_screen_capture_denied("lazy_idle_rgba_frame");
                    return None;
                }
                self.ensure_desktop_display_capture_started(&mon, true);
                let (since_seq, prev_meta, mut scratch_buf, fallback_arc) = self
                    .lazy_idle_rgba_cache
                    .lock()
                    .ok()
                    .map(|mut g| match g.take() {
                        Some((tid, w, h, seq, arc)) => {
                            let s = if tid == target_id { seq } else { 0 };
                            match Arc::try_unwrap(arc) {
                                Ok(buf) => (s, Some((tid, w, h, seq)), buf, None),
                                Err(shared) => {
                                    *g = Some((tid.clone(), w, h, seq, Arc::clone(&shared)));
                                    (s, Some((tid, w, h, seq)), Vec::new(), Some(shared))
                                }
                            }
                        }
                        None => (0, None, Vec::new(), None),
                    })
                    .unwrap_or((0, None, Vec::new(), None));
                if let Some((w, h, seq)) =
                    desktop_host::peek_lazy_idle_rgba_into(since_seq, &mut scratch_buf)
                {
                    let arc = Arc::new(scratch_buf);
                    if let Ok(mut g) = self.lazy_idle_rgba_cache.lock() {
                        *g = Some((target_id.to_owned(), w, h, seq, Arc::clone(&arc)));
                    }
                    return Some((w, h, seq, 0u16, arc));
                }
                if let Some((tid, w, h, seq)) = prev_meta {
                    let arc = fallback_arc.unwrap_or_else(|| Arc::new(scratch_buf));
                    if let Ok(mut g) = self.lazy_idle_rgba_cache.lock() {
                        *g = Some((tid.clone(), w, h, seq, Arc::clone(&arc)));
                    }
                    if tid == target_id {
                        return Some((w, h, seq, 0u16, arc));
                    }
                }
                return None;
            }
        }
        self.latest_rgba_frame(target_id)
    }

    fn latest_gpu_move_hint(&self, target_id: &str, seq: u32) -> Option<(i32, i32)> {
        #[cfg(target_os = "windows")]
        {
            if !self.is_desktop_host() || seq == 0 {
                return None;
            }
            let mon = self.resolve_desktop_monitor(target_id)?;
            desktop_host::latest_gpu_move_hint_for(&mon.id, seq)
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = (target_id, seq);
            None
        }
    }

    #[cfg(target_os = "windows")]
    fn set_gpu_direct_encode_hint(
        &self,
        target_id: &str,
        d3d11_device_ptr: usize,
        enabled: bool,
    ) {
        if !self.is_desktop_host() {
            return;
        }
        if let Some(mon) = self.resolve_desktop_monitor(target_id) {
            desktop_host::platform::set_gpu_direct_encode_hint(&mon.id, d3d11_device_ptr, enabled);
        }
    }

    #[cfg(target_os = "windows")]
    #[allow(clippy::type_complexity)]
    fn latest_d3d11_bgra_frame(
        &self,
        target_id: &str,
    ) -> Option<(u32, u32, u32, u16, kuku_remote::win_enc::SharedD3d11BgraTexture)> {
        if self.is_shield_paused() || !self.is_desktop_host() {
            return None;
        }
        let now = now_epoch_ms();
        self.desktop_last_poll_ms.store(now, Ordering::Relaxed);
        let mon = self.resolve_desktop_monitor(target_id)?;
        desktop_host::register_frame_notify(&self.frame_notify);
        let fps = self.target_capture_fps.load(Ordering::Relaxed).clamp(8, 144);
        let (w, h, seq, rot, gpu_tex) =
            desktop_host::platform::latest_captured_d3d11_bgra(&mon, fps)?;
        let prev_seq = self.last_frame_seq.swap(seq, Ordering::SeqCst);
        if seq != prev_seq
            && let Ok(mut vd) = self.video_dimensions.write()
        {
            *vd = (w, h);
        }
        Some((w, h, seq, rot, gpu_tex))
    }

    #[cfg(target_os = "windows")]
    #[allow(clippy::type_complexity)]
    fn thumbnail_rgba_frame(&self, target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        if !self.is_desktop_host() {
            return self.latest_rgba_frame(target_id);
        }
        if self.is_shield_paused() {
            return None;
        }
        let mon = self.resolve_desktop_monitor(target_id)?;
        let fps = self.target_capture_fps.load(Ordering::Relaxed).clamp(8, 144);
        desktop_host::platform::thumbnail_rgba_arc(&mon, fps)
    }

    #[cfg(target_os = "windows")]
    fn wake_thumbnail_capture(&self, target_id: &str) {
        // Desktop previews wake their own slot. A live wake also changes stream FPS.
        if !self.is_desktop_host() {
            self.wake_capture(target_id, 15);
        }
    }

    fn latest_rgba_frame(&self, target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
        if self.is_shield_paused() {
            return None;
        }
        if self.is_desktop_host() {
            let now = now_epoch_ms();
            self.desktop_last_poll_ms.store(now, Ordering::Relaxed);
            let Some(mon) = self.resolve_desktop_monitor(target_id) else {
                #[cfg(target_os = "linux")]
                {
                    static LAST_NO_MON_WARN_MS: AtomicU64 = AtomicU64::new(0);
                    let prev = LAST_NO_MON_WARN_MS.load(Ordering::Relaxed);
                    if now.saturating_sub(prev) >= 5_000
                        && LAST_NO_MON_WARN_MS
                            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                    {
                        let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
                        let mons = desktop_host::list_monitors();
                        let portal_active =
                            crate::linux::pipewire_capture::is_portal_session_active();
                        let helper_ok = !prelogin
                            && crate::linux::helper_ipc::is_helper_connected_or_available();
                        tracing::warn!(
                            target_id,
                            prelogin,
                            monitor_count = mons.len(),
                            portal_active,
                            helper_ok,
                            prefer_drm = desktop_host::is_linux_prefer_drm_capture(),
                            "[video.linux] latest_rgba_frame skipped: resolve_desktop_monitor returned None"
                        );
                    }
                }
                return None;
            };
            #[cfg(target_os = "macos")]
            {
                if desktop_host::take_user_stopped_capture() {
                    self.handle_macos_user_stopped_capture();
                    return None;
                }
                if unsafe { kuku_macos_preflight_screen_capture() == 0 } {
                    handle_macos_screen_capture_denied("latest_rgba_frame");
                    return None;
                }
                self.ensure_desktop_display_capture_started(&mon, true);
                let cur_seq = self.last_frame_seq.load(Ordering::SeqCst);
                if let Some((w, h, seq, rgba)) = desktop_host::take_captured_rgba(cur_seq) {
                    let frame = (w, h, seq, 0u16, Arc::new(rgba));
                    if let Ok(mut g) = self.latest_frame.write() {
                        *g = frame.clone();
                    }
                    self.last_frame_seq.store(seq, Ordering::SeqCst);
                    return Some(frame);
                }
                if cur_seq == 0 {
                    return None;
                }
                return self.latest_frame.read().ok().map(|g| g.clone());
            }
            #[cfg(target_os = "linux")]
            {
                if !desktop_host::is_screen_capture_granted_fast() {
                    static LAST_PERM_WARN_MS: AtomicU64 = AtomicU64::new(0);
                    let prev = LAST_PERM_WARN_MS.load(Ordering::Relaxed);
                    if now.saturating_sub(prev) >= 5_000
                        && LAST_PERM_WARN_MS
                            .compare_exchange(prev, now, Ordering::Relaxed, Ordering::Relaxed)
                            .is_ok()
                    {
                        let prelogin = crate::linux_service::is_linux_prelogin_service_mode();
                        let mons = desktop_host::list_monitors();
                        let portal_active =
                            crate::linux::pipewire_capture::is_portal_session_active();
                        let helper_ok = !prelogin
                            && crate::linux::helper_ipc::is_helper_connected_or_available();
                        tracing::warn!(
                            target_id,
                            prelogin,
                            monitor_count = mons.len(),
                            portal_active,
                            helper_ok,
                            prefer_drm = desktop_host::is_linux_prefer_drm_capture(),
                            "[video.linux] latest_rgba_frame skipped: screen capture permission not granted"
                        );
                    }
                    return None;
                }
                self.ensure_desktop_display_capture_started(&mon, true);
                desktop_host::register_frame_notify(&self.frame_notify);
                let (w, h, seq, rgba_arc) = desktop_host::latest_captured_rgba_arc()?;
                let prev_seq = self.last_frame_seq.swap(seq, Ordering::SeqCst);
                if seq != prev_seq
                    && let Ok(mut vd) = self.video_dimensions.write()
                {
                    *vd = (w, h);
                }
                return Some((w, h, seq, 0u16, rgba_arc));
            }
            #[cfg(target_os = "windows")]
            {
                let _ = now;
                desktop_host::register_frame_notify(&self.frame_notify);
                let fps = self.target_capture_fps.load(Ordering::Relaxed).clamp(8, 144);
                let (w, h, seq, rot, rgba_arc) =
                    desktop_host::latest_captured_rgba_arc(&mon, fps)?;
                let prev_seq = self.last_frame_seq.swap(seq, Ordering::SeqCst);
                if seq != prev_seq
                    && let Ok(mut vd) = self.video_dimensions.write()
                {
                    *vd = (w, h);
                }
                return Some((w, h, seq, rot, rgba_arc));
            }
            #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
            {
                let _ = mon;
                return None;
            }
        }
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            let cur_seq = self.last_frame_seq.load(Ordering::SeqCst);
            let short_cap = self.target_max_height.load(Ordering::Relaxed);
            let mut w = 0u32;
            let mut h = 0u32;
            let mut seq = 0u32;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len: usize = 0;
            let got = unsafe {
                kuku_ios_take_rgba_frame(cur_seq, &mut w, &mut h, &mut seq, &mut ptr, &mut len)
            };
            if got != 0 && !ptr.is_null() && len > 0 {
                let slice = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
                unsafe { kuku_ios_free_buf(ptr) };
                let (out_w, out_h, out_rgba) =
                    desktop_host::downscale_rgba_short_edge(w, h, &slice, short_cap)
                        .unwrap_or((w, h, slice));
                let frame = (out_w, out_h, seq, 0u16, Arc::new(out_rgba));
                if let Ok(mut g) = self.latest_frame.write() {
                    *g = frame.clone();
                }
                self.last_frame_seq.store(seq, Ordering::SeqCst);
                return Some(frame);
            }
            if cur_seq == 0 {
                return None;
            }
            return self.latest_frame.read().ok().map(|g| g.clone());
        }
        self.latest_frame.read().ok().map(|g| g.clone())
    }

    fn frame_notify(&self) -> Option<&tokio::sync::Notify> {
        #[cfg(any(target_os = "windows", target_os = "linux", target_os = "android"))]
        {
            Some(&self.frame_notify)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "android")))]
        {
            None
        }
    }

    fn latest_h264_frame(
        &self,
        target_id: &str,
        after_seq: u32,
    ) -> Option<(u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        self.latest_video_frame(target_id, after_seq)
            .map(|(_, w, h, seq, rot, is_key, bytes)| (w, h, seq, rot, is_key, bytes))
    }

    fn latest_video_frame_with_dirty_mask(
        &self,
        target_id: &str,
        after_seq: u32,
    ) -> Option<(
        kuku_proto::VideoFrameCodec,
        u32,
        u32,
        u32,
        u16,
        bool,
        Arc<Vec<u8>>,
        Option<(u8, Vec<u8>)>,
    )> {
        #[cfg(target_os = "macos")]
        if self.is_desktop_host() {
            if self.is_shield_paused() {
                return None;
            }
            if desktop_host::take_user_stopped_capture() {
                self.handle_macos_user_stopped_capture();
                return None;
            }
            if unsafe { kuku_macos_preflight_screen_capture() == 0 } {
                handle_macos_screen_capture_denied("latest_video_frame_with_dirty_mask");
                return None;
            }
            let now = now_epoch_ms();
            self.desktop_last_poll_ms.store(now, Ordering::Relaxed);
            let mon = self.resolve_desktop_monitor(target_id)?;
            self.ensure_desktop_display_capture_started(&mon, false);
            if let Some((is_hevc, w, h, seq, is_key, annex_b, dirty_opt)) =
                desktop_host::take_captured_video_with_dirty(after_seq)
            {
                let codec = if is_hevc {
                    kuku_proto::VideoFrameCodec::HevcAnnexB
                } else {
                    kuku_proto::VideoFrameCodec::H264AnnexB
                };
                return Some((codec, w, h, seq, 0, is_key, Arc::new(annex_b), dirty_opt));
            }
            return None;
        }
        self.latest_video_frame(target_id, after_seq)
            .map(|(c, w, h, s, r, k, b)| (c, w, h, s, r, k, b, None))
    }

    fn latest_video_frame(
        &self,
        target_id: &str,
        after_seq: u32,
    ) -> Option<(kuku_proto::VideoFrameCodec, u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
        if self.is_shield_paused() {
            return None;
        }
        #[cfg(target_os = "macos")]
        if self.is_desktop_host() {
            if desktop_host::take_user_stopped_capture() {
                self.handle_macos_user_stopped_capture();
                return None;
            }
            if unsafe { kuku_macos_preflight_screen_capture() == 0 } {
                handle_macos_screen_capture_denied("latest_video_frame");
                return None;
            }
            let now = now_epoch_ms();
            self.desktop_last_poll_ms.store(now, Ordering::Relaxed);
            let mon = self.resolve_desktop_monitor(target_id)?;
            self.ensure_desktop_display_capture_started(&mon, false);
            if let Some((is_hevc, w, h, seq, is_key, annex_b)) =
                desktop_host::take_captured_video(after_seq)
            {
                let codec = if is_hevc {
                    kuku_proto::VideoFrameCodec::HevcAnnexB
                } else {
                    kuku_proto::VideoFrameCodec::H264AnnexB
                };
                return Some((codec, w, h, seq, 0, is_key, Arc::new(annex_b)));
            }
            return None;
        }
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            let mut w = 0u32;
            let mut h = 0u32;
            let mut seq = 0u32;
            let mut rot = 0u16;
            let mut is_key = 0u8;
            let mut is_hevc = 0u8;
            let mut ptr: *mut u8 = std::ptr::null_mut();
            let mut len: usize = 0;
            let got = unsafe {
                kuku_ios_take_video_frame(
                    after_seq,
                    &mut w,
                    &mut h,
                    &mut seq,
                    &mut rot,
                    &mut is_key,
                    &mut is_hevc,
                    &mut ptr,
                    &mut len,
                )
            };
            if got != 0 && !ptr.is_null() && len > 0 {
                let slice = unsafe { std::slice::from_raw_parts(ptr, len) }.to_vec();
                unsafe { kuku_ios_free_buf(ptr) };
                if let Ok(mut dims) = self.video_dimensions.write() {
                    *dims = (w, h);
                }
                let codec = if is_hevc != 0 {
                    kuku_proto::VideoFrameCodec::HevcAnnexB
                } else {
                    kuku_proto::VideoFrameCodec::H264AnnexB
                };
                return Some((codec, w, h, seq, rot, is_key != 0, Arc::new(slice)));
            }
            return None;
        }
        if self.os_platform != "android" {
            return None;
        }
        let _ = target_id;
        if self.android_status_synced.load(Ordering::Relaxed)
            && !self.android_capturing.load(Ordering::Relaxed)
        {
            return None;
        }
        if after_seq == 0 && self.android_screen_off.load(Ordering::Relaxed) {
            self.maybe_auto_wake_android_screen();
        }
        // Non-destructive ring lookup so ≥2 simultaneous controllers never steal P-frames from each other,
        // backed by `latest_idr_unit` so a reconnecting controller (`after_seq == 0`) ALWAYS receives a
        // valid SPS/PPS+IDR anchor and triggers a static-screen IDR nudge if newer P-frames exist!
        let (chosen_opt, need_fresh_idr) = {
            let hq = self.h264_queue.lock().ok()?;
            if after_seq == 0 {
                let idr = hq
                    .iter()
                    .rev()
                    .find(|f| f.keyframe)
                    .cloned()
                    .or_else(|| self.latest_idr_unit.lock().ok().and_then(|g| g.clone()));
                let stale_or_missing = match &idr {
                    None => true,
                    Some(anchor) => hq.back().is_some_and(|tail| tail.seq > anchor.seq),
                };
                (idr, stale_or_missing)
            } else if hq.is_empty() {
                (None, false)
            } else {
                let next_unit = hq
                    .iter()
                    .rev()
                    .find(|f| f.seq > after_seq && f.keyframe)
                    .or_else(|| {
                        if hq.front().is_some_and(|f| f.keyframe) {
                            hq.iter().find(|f| f.seq > after_seq)
                        } else {
                            None
                        }
                    })
                    .cloned();
                (next_unit, false)
            }
        };
        if need_fresh_idr {
            if chosen_opt.is_some() {
                self.request_proactive_h264_keyframe_throttled(100);
            } else {
                self.request_h264_keyframe("");
            }
        }
        let chosen = chosen_opt?;
        let codec = if chosen.is_hevc {
            kuku_proto::VideoFrameCodec::HevcAnnexB
        } else {
            kuku_proto::VideoFrameCodec::H264AnnexB
        };
        Some((
            codec,
            chosen.width,
            chosen.height,
            chosen.seq,
            chosen.rotation_deg,
            chosen.keyframe,
            chosen.annex_b,
        ))
    }

    fn has_native_h264_ring(&self, target_id: &str) -> bool {
        #[cfg(target_os = "macos")]
        {
            should_report_macos_native_h264_ring_ready(
                self.is_desktop_host(),
                desktop_host::permission_status().screen_capture_granted,
                target_id == desktop_host::ALL_MONITORS_TARGET_ID,
                desktop_host::latest_h264_seq(),
            )
        }
        #[cfg(target_os = "ios")]
        {
            let _ = target_id;
            self.os_platform == "ios"
                && self.prefer_h264.load(Ordering::Relaxed)
                && unsafe { kuku_ios_latest_video_seq() > 0 }
        }
        #[cfg(target_os = "android")]
        {
            let _ = target_id;
            should_report_android_native_h264_ring_ready(
                self.android_capturing.load(Ordering::Relaxed),
                self.prefer_h264.load(Ordering::Relaxed),
                self.android_h264_encoder_active.load(Ordering::Relaxed),
                self.h264_queue.lock().ok().is_some_and(|q| !q.is_empty()),
                self.latest_idr_unit.lock().ok().is_some_and(|u| u.is_some()),
            )
        }
        #[cfg(not(any(target_os = "macos", target_os = "android", target_os = "ios")))]
        {
            let _ = target_id;
            false
        }
    }

    fn request_h264_keyframe(&self, _target_id: &str) {
        self.h264_keyframe_requests.fetch_add(1, Ordering::Relaxed);
        if self.android_screen_off.load(Ordering::Relaxed) {
            self.maybe_auto_wake_android_screen();
        }
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if self.is_desktop_host() {
            desktop_host::request_h264_keyframe();
        }
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            unsafe { kuku_ios_request_keyframe() };
        }
        #[cfg(target_os = "android")]
        {
            if android_jni_bridge::try_request_keyframe_jni() {
                return;
            }
            let _ = self.call_android_agent_plugin("requestH264Keyframe", serde_json::json!({}));
        }
    }

    fn set_h264_bitrate(&self, _target_id: &str, bitrate_bps: u32) {
        #[cfg(target_os = "macos")]
        if self.is_desktop_host() {
            desktop_host::set_h264_bitrate(bitrate_bps);
        }
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            let fps = self.target_capture_fps.load(Ordering::Relaxed).clamp(15, 120);
            let hevc = i32::from(self.prefer_hevc.load(Ordering::Relaxed));
            unsafe { kuku_ios_set_video_stream_hints(bitrate_bps, fps, hevc) };
        }
        #[cfg(target_os = "android")]
        {
            let clamped_bps = bitrate_bps.clamp(400_000, 50_000_000);
            if android_jni_bridge::try_update_bitrate_jni(clamped_bps as i32) {
                return;
            }
            let _ = self.call_android_agent_plugin(
                "setH264Bitrate",
                serde_json::json!({ "bitrateBps": clamped_bps }),
            );
        }
        #[cfg(not(any(target_os = "android", target_os = "macos", target_os = "ios")))]
        let _ = bitrate_bps;
    }

    fn set_h264_quality_bounds(
        &self,
        _target_id: &str,
        ratio: f32,
        h264_qp_min: u8,
        h264_qp_max: u8,
    ) {
        #[cfg(target_os = "macos")]
        if self.is_desktop_host() {
            desktop_host::set_h264_quality_bounds(ratio, h264_qp_min, h264_qp_max);
        }
        #[cfg(not(target_os = "macos"))]
        let _ = (ratio, h264_qp_min, h264_qp_max);
    }

    fn set_h264_fps(&self, _target_id: &str, fps: u32) {
        self.target_capture_fps
            .store(fps.clamp(8, 144), Ordering::Relaxed);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if self.is_desktop_host() {
            desktop_host::set_capture_fps(fps.clamp(8, 144));
        }
        #[cfg(target_os = "ios")]
        if self.os_platform == "ios" {
            let clamped = fps.clamp(15, 120);
            let hevc = i32::from(self.prefer_hevc.load(Ordering::Relaxed));
            unsafe { kuku_ios_set_video_stream_hints(6_000_000, clamped, hevc) };
        }
        #[cfg(target_os = "android")]
        {
            let clamped = fps.clamp(15, 120) as i32;
            if android_jni_bridge::try_update_stream_shape_jni(-1, clamped, -1) {
                return;
            }
            let _ = self.call_android_agent_plugin(
                "setStreamShape",
                serde_json::json!({ "fps": fps.clamp(15, 120) }),
            );
        }
        #[cfg(not(any(
            target_os = "android",
            target_os = "macos",
            target_os = "ios",
            target_os = "windows",
            target_os = "linux"
        )))]
        let _ = fps;
    }

    fn set_h264_max_height(&self, _target_id: &str, max_height_px: u32) {
        self.target_max_height.store(max_height_px, Ordering::Relaxed);
        #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
        if self.is_desktop_host() {
            desktop_host::set_max_height(max_height_px);
        }
        #[cfg(target_os = "android")]
        {
            // Pass `0` through as native unconstrained (`Original` up to `1600x3200` 2K+) instead of
            // clamping `0 -> 720`, while mapping explicit `720` / `1080` / `1440` / `2160` tiers cleanly.
            let mobile_short_edge = if max_height_px == 0 {
                0
            } else if max_height_px <= 720 {
                720
            } else if max_height_px <= 1080 {
                1080
            } else if max_height_px <= 1440 {
                1440
            } else {
                max_height_px.min(2160)
            };
            let edge = mobile_short_edge as i32;
            if android_jni_bridge::try_update_stream_shape_jni(edge, -1, -1) {
                return;
            }
            let _ = self.call_android_agent_plugin(
                "setStreamShape",
                serde_json::json!({ "maxShortEdge": mobile_short_edge }),
            );
        }
    }

    fn set_preferred_stream_h264(&self, _target_id: &str, prefer_h264: bool) {
        self.prefer_h264.store(prefer_h264, Ordering::Relaxed);
        #[cfg(target_os = "macos")]
        if self.is_desktop_host() {
            desktop_host::set_h264_mode(prefer_h264);
        }
        #[cfg(target_os = "android")]
        {
            if android_jni_bridge::try_set_capture_mode_jni(prefer_h264) {
                return;
            }
            let _ = self.call_android_agent_plugin(
                "setCaptureMode",
                serde_json::json!({ "h264": prefer_h264 }),
            );
        }
    }

    fn set_preferred_stream_hevc(&self, _target_id: &str, prefer_hevc: bool) {
        self.prefer_hevc.store(prefer_hevc, Ordering::Relaxed);
        #[cfg(target_os = "macos")]
        if self.is_desktop_host() {
            desktop_host::set_hevc_mode(prefer_hevc);
        }
        #[cfg(target_os = "android")]
        {
            if android_jni_bridge::try_update_stream_shape_jni(-1, -1, if prefer_hevc { 1 } else { 0 }) {
                return;
            }
            let _ = self.call_android_agent_plugin(
                "setStreamShape",
                serde_json::json!({ "hevc": prefer_hevc }),
            );
        }
    }

    fn targets_topology_epoch(&self) -> u64 {
        if self.is_desktop_host() {
            desktop_host::monitor_topology_epoch()
                .saturating_add(self.targets_policy_epoch.load(Ordering::Relaxed))
        } else {
            0
        }
    }

    fn host_identity_epoch(&self) -> u64 {
        self.identity_epoch.load(Ordering::SeqCst)
    }

    fn host_identity_notify(&self) -> Option<&tokio::sync::Notify> {
        Some(&self.identity_notify)
    }

    fn last_capture_tenths_ms(&self, target_id: &str) -> Option<u16> {
        #[cfg(target_os = "windows")]
        if self.is_desktop_host() {
            let mon = self.resolve_desktop_monitor(target_id)?;
            return desktop_host::last_capture_tenths_ms_for(&mon.id);
        }
        let _ = target_id;
        None
    }

    fn capture_rebind_epoch(&self, _target_id: &str) -> u32 {
        #[cfg(target_os = "windows")]
        if self.is_desktop_host() {
            return desktop_host::capture_rebind_epoch();
        }
        0
    }

    fn latest_cursor_shape(&self, target_id: &str) -> Option<CursorShapeSync> {
        if self.is_shield_paused() || !self.is_desktop_host() {
            return None;
        }
        Some(desktop_host::current_cursor_shape_for_target(target_id))
    }

    fn next_audio_frame(&self, _target_id: &str, after_seq: u32) -> Option<(u32, Arc<Vec<u8>>)> {
        if self.is_shield_paused() {
            return None;
        }
        #[cfg(target_os = "macos")]
        if self.is_desktop_host() && desktop_host::take_user_stopped_capture() {
            self.handle_macos_user_stopped_capture();
            return None;
        }
        if self.is_desktop_host() {
            return desktop_host::take_captured_audio(after_seq);
        }
        let mut q = self.audio_ring.lock().ok()?;
        if q.is_empty() {
            return None;
        }
        if after_seq == 0 {
            let last_ms = self.last_audio_push_ms.load(Ordering::Relaxed);
            if last_ms > 0 && now_epoch_ms().saturating_sub(last_ms) > 500 {
                q.clear();
                return None;
            }
            return q.back().cloned();
        }
        q.iter()
            .find(|(s, _)| s.wrapping_sub(after_seq) < 0x8000_0000 && *s != after_seq)
            .cloned()
    }

    fn send_key_combo(&self, _target_id: &str, combo: &str) -> Result<String, String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if matches!(
            combo.trim().to_ascii_lowercase().as_str(),
            "release_all_modifiers" | "release_all"
        ) {
            if self.is_desktop_host() {
                self.release_all_held_desktop_inputs_with_force(true);
            }
            #[cfg(target_os = "android")]
            self.release_all_held_android_inputs();
            return Ok("released all modifiers".into());
        }
        if self.is_desktop_host() {
            return desktop_host::send_key_combo(combo);
        }

        #[cfg(target_os = "android")]
        {
            use kuku_proto::ParsedKeyAction;
            let perform_android_nav = |act: &str, code: i32| -> Result<String, String> {
                if matches!(android_jni_bridge::try_perform_nav_jni(code), Some(true)) {
                    return Ok(format!("performed Android global action {act}"));
                }
                let ok = if code == 6 {
                    self.call_android_agent_plugin("wakeScreen", serde_json::json!({}))
                        .is_ok()
                } else {
                    self.call_android_agent_plugin(
                        "performGlobalNav",
                        serde_json::json!({ "action": act }),
                    )
                    .is_ok()
                };
                if ok {
                    return Ok(format!("performed Android global action {act}"));
                }
                Err(format!(
                    "CAPABILITY_UNSUPPORTED: Android AccessibilityService is not active for '{act}'"
                ))
            };

            match combo.trim().to_ascii_lowercase().as_str() {
                "back" => return perform_android_nav("back", 0),
                "recents" => return perform_android_nav("recents", 2),
                "notification_shade" => return perform_android_nav("notifications", 7),
                _ => {}
            }

            let parsed = kuku_proto::parse_key_chord(combo, &[])
                .map_err(|e| format!("INVALID_ARGUMENT: {e}"))?;
            match parsed {
                ParsedKeyAction::SystemMacro(sys) => match sys {
                    "lock_screen" => perform_android_nav("lock", 3),
                    "mission_control" | "app_expose" => perform_android_nav("recents", 2),
                    "show_desktop" | "start_menu" | "launchpad" => perform_android_nav("home", 1),
                    "notifications" => perform_android_nav("notifications", 7),
                    "wake_screen" => perform_android_nav("wake", 6),
                    "sleep" | "hibernate" => Err(format!(
                        "CAPABILITY_UNSUPPORTED: power state '{sys}' is not supported on Android hosts; use 'lock_screen'"
                    )),
                    other => Err(format!(
                        "CAPABILITY_UNSUPPORTED: desktop macro '{other}' is unavailable on Android Accessibility hosts"
                    )),
                },
                ParsedKeyAction::HidChord {
                    modifiers,
                    usb_hid_usage,
                    canonical,
                } => {
                    if modifiers == 0 && usb_hid_usage == 0x29 {
                        return perform_android_nav("back", 0);
                    }
                    if modifiers == 0 && usb_hid_usage == 0x4A {
                        return perform_android_nav("home", 1);
                    }
                    if (modifiers
                        & (kuku_proto::HID_MOD_LALT
                            | kuku_proto::HID_MOD_RALT
                            | kuku_proto::HID_MOD_LMETA
                            | kuku_proto::HID_MOD_RMETA))
                        != 0
                        && usb_hid_usage == 0x2B
                    {
                        return perform_android_nav("recents", 2);
                    }
                    if (modifiers & (kuku_proto::HID_MOD_LMETA | kuku_proto::HID_MOD_RMETA)) != 0
                        && usb_hid_usage == 0x07
                    {
                        return perform_android_nav("home", 1);
                    }
                    if (modifiers & (kuku_proto::HID_MOD_LMETA | kuku_proto::HID_MOD_RMETA)) != 0
                        && usb_hid_usage == 0x0F
                    {
                        return perform_android_nav("lock", 3);
                    }
                    let Some(android_kc) = hid_usage_to_android_keycode(usb_hid_usage) else {
                        return Err(format!(
                            "INVALID_ARGUMENT: key '{canonical}' (HID 0x{usb_hid_usage:02X}) has no Android keycode mapping"
                        ));
                    };
                    let meta_state = hid_modifiers_to_android_meta(modifiers);
                    if matches!(
                        android_jni_bridge::try_dispatch_key_jni(android_kc, meta_state),
                        Some(true)
                    ) {
                        return Ok(format!(
                            "dispatched Android key '{canonical}' (keyCode={android_kc})"
                        ));
                    }
                    if self
                        .call_android_agent_plugin(
                            "dispatchKeyEvent",
                            serde_json::json!({
                                "keyCode": android_kc,
                                "metaState": meta_state,
                            }),
                        )
                        .is_ok_and(|v| {
                            v.get("ok").and_then(|b| b.as_bool()).unwrap_or(false)
                        })
                    {
                        return Ok(format!(
                            "dispatched Android key '{canonical}' (keyCode={android_kc})"
                        ));
                    }
                    Err(format!(
                        "CAPABILITY_UNSUPPORTED: retail non-root Android AccessibilityService cannot synthesize hardware key '{canonical}' (keyCode={android_kc})"
                    ))
                }
            }
        }

        #[cfg(not(target_os = "android"))]
        {
            let parsed = kuku_proto::parse_key_chord(combo, &[])
                .map_err(|e| format!("INVALID_ARGUMENT: {e}"))?;
            let _ = parsed;
            Err(format!(
                "CAPABILITY_UNSUPPORTED: key combo '{combo}' is unavailable on this mobile host"
            ))
        }
    }

    fn wake_capture(&self, target_id: &str, moving_fps: u32) {
        if self.is_shield_paused() {
            return;
        }
        if self.is_desktop_host() {
            let fps = moving_fps.clamp(15, 144);
            #[cfg(target_os = "windows")]
            {
                if !desktop_host::wake_capture_for_target(target_id, fps) {
                    if let Some(mon) = self.resolve_desktop_monitor(target_id) {
                        let _ = desktop_host::ensure_capture_started(&mon, fps);
                    } else {
                        desktop_host::wake_capture(fps);
                    }
                }
            }
            #[cfg(not(target_os = "windows"))]
            {
                let _ = target_id;
                desktop_host::wake_capture(fps);
            }
        }
    }

    fn host_app_version(&self) -> Option<String> {
        Some(kuku_proto::app_display_version())
    }

    fn supports_remote_ota(&self) -> bool {
        #[cfg(target_os = "ios")]
        {
            false
        }
        #[cfg(not(target_os = "ios"))]
        {
            crate::ota_updater::split_ota_enabled() && !crate::ota_updater::is_community_build()
        }
    }

    fn update_controller_session_state(
        &self,
        session_id: &str,
        client_id: Option<&str>,
        controller_pubkey_hex: Option<&str>,
        account_user_id: Option<&str>,
        monitor_id: Option<&str>,
        stream_quality: Option<kuku_proto::StreamQualityPreset>,
        max_fps: Option<u32>,
        cursor_capture: Option<bool>,
    ) {
        let Ok(mut map) = self.session_handoff_meta.write() else {
            return;
        };
        let entry = map
            .entry(session_id.to_owned())
            .or_insert_with(|| SessionHandoffMeta {
                session_id: session_id.to_owned(),
                client_id: client_id
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(session_id)
                    .to_owned(),
                controller_pubkey_hex: None,
                account_user_id: None,
                monitor_id: String::new(),
                stream_quality: None,
                max_fps: None,
                cursor_capture: if self.is_desktop_host() {
                    Some(desktop_host::is_cursor_capture_enabled())
                } else {
                    None
                },
            });
        if let Some(cid) = client_id.map(str::trim).filter(|s| !s.is_empty()) {
            entry.client_id = cid.to_owned();
        }
        if let Some(pk) = controller_pubkey_hex.map(str::trim).filter(|s| !s.is_empty()) {
            entry.controller_pubkey_hex = Some(pk.to_ascii_lowercase());
        }
        if let Some(uid) = account_user_id.map(str::trim).filter(|s| !s.is_empty()) {
            entry.account_user_id = Some(uid.to_owned());
        }
        if let Some(mid) = monitor_id.map(str::trim).filter(|s| !s.is_empty()) {
            entry.monitor_id = mid.to_owned();
        }
        if let Some(q) = stream_quality {
            entry.stream_quality = Some(q);
        }
        if let Some(fps) = max_fps.filter(|&f| f > 0) {
            entry.max_fps = Some(fps);
        }
        if let Some(cc) = cursor_capture {
            entry.cursor_capture = Some(cc);
        }
    }

    fn handoff_epoch(&self) -> u64 {
        self.handoff_epoch.load(Ordering::SeqCst)
    }

    fn handoff_notify(&self) -> Option<&tokio::sync::Notify> {
        Some(&self.handoff_notify)
    }

    fn pending_handoff_for_session(&self, session_id: &str) -> Option<kuku_proto::KrpRpcMessage> {
        self.pending_handoffs
            .read()
            .ok()
            .and_then(|map| map.get(session_id).cloned())
    }

    fn verify_and_consume_handoff_token(
        &self,
        token: &str,
        controller_pubkey_hex: Option<&str>,
        client_id: &str,
    ) -> bool {
        let clean_tok = token.trim();
        let clean_cid = client_id.trim();
        if clean_tok.is_empty() {
            self.on_security_event("handoff_token_rejected", clean_cid, Some("empty_token"));
            return false;
        }
        let now_ms = now_epoch_ms();
        let (matched_lease, reject_reason) = {
            let Ok(mut armed) = self.armed_handoff_tokens.lock() else {
                return false;
            };
            armed.retain(|l| now_ms <= l.expires_at_ms);
            if let Some(idx) = armed
                .iter()
                .position(|l| constant_time_str_eq(&l.handoff_token, clean_tok))
            {
                let lease = &armed[idx];
                let has_expected_pubkey = lease
                    .controller_pubkey_hex
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty());
                let pubkey_ok = match lease.controller_pubkey_hex.as_deref() {
                    Some(expected_pk) if !expected_pk.trim().is_empty() => controller_pubkey_hex
                        .map(str::trim)
                        .is_some_and(|actual| {
                            constant_time_str_eq(
                                &actual.to_ascii_lowercase(),
                                &expected_pk.trim().to_ascii_lowercase(),
                            )
                        }),
                    _ => true,
                };
                let client_ok = if lease.client_id.trim().is_empty() {
                    true
                } else {
                    !clean_cid.is_empty() && constant_time_str_eq(clean_cid, lease.client_id.trim())
                };
                let has_binding = has_expected_pubkey || !lease.client_id.trim().is_empty();
                // When an Ed25519 controller pubkey is bound and matches cryptographically, tolerate
                // `client_id` differences between initial random UUIDs (`lan_only_mode`) and stable
                // `device_id` on reconnect; never burn a valid token on an identity mismatch.
                let identity_ok = has_binding && pubkey_ok && (has_expected_pubkey || client_ok);
                if identity_ok {
                    (Some(armed.remove(idx)), None)
                } else {
                    (None, Some("controller_identity_mismatch"))
                }
            } else {
                (None, Some("unknown_or_expired_token"))
            }
        };
        let Some(lease) = matched_lease else {
            self.on_security_event("handoff_token_rejected", clean_cid, reject_reason);
            return false;
        };

        self.on_security_event(
            "handoff_token_consumed",
            clean_cid,
            Some(&lease.session_id),
        );
        true
    }

    fn enqueue_check_remote_self_update(
        &self,
    ) -> Option<tokio::sync::oneshot::Receiver<Result<kuku_proto::KrpRpcMessage, (String, String)>>>
    {
        if !self.supports_remote_ota() {
            return None;
        }
        let (tx, rx) = tokio::sync::oneshot::channel();
        let data_dir = self.host_data_dir.clone();
        let cloud_base_url = self.current_cloud_base_url();
        crate::spawn_bg(async move {
            let res =
                crate::ota_updater::remote_check_host_self_update(&data_dir, &cloud_base_url)
                    .await;
            let _ = tx.send(res);
        });
        Some(rx)
    }

    fn enqueue_trigger_remote_self_update(
        &self,
        session_id: &str,
        target_version: Option<&str>,
        allow_restart: bool,
    ) -> Option<tokio::sync::oneshot::Receiver<Result<kuku_proto::KrpRpcMessage, (String, String)>>>
    {
        let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
        self.enqueue_trigger_remote_self_update_with_progress(
            session_id,
            target_version,
            allow_restart,
            tx,
        )
    }

    fn enqueue_trigger_remote_self_update_with_progress(
        &self,
        _session_id: &str,
        target_version: Option<&str>,
        allow_restart: bool,
        progress_tx: tokio::sync::mpsc::UnboundedSender<kuku_proto::KrpRpcMessage>,
    ) -> Option<tokio::sync::oneshot::Receiver<Result<kuku_proto::KrpRpcMessage, (String, String)>>>
    {
        if !self.supports_remote_ota() {
            return None;
        }
        let ui_opt = self.ui_port.read().ok().and_then(|g| g.clone());
        let agent_backend = self
            .self_weak
            .read()
            .ok()
            .and_then(|g| g.as_ref().and_then(|w| w.upgrade()))?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let data_dir = self.host_data_dir.clone();
        let cloud_base_url = self.current_cloud_base_url();
        let target_ver = target_version.map(str::to_owned);
        crate::spawn_bg(async move {
            let res = crate::ota_updater::remote_trigger_host_self_update(
                ui_opt,
                agent_backend,
                data_dir,
                cloud_base_url,
                target_ver,
                allow_restart,
                Some(progress_tx),
            )
            .await;
            let _ = tx.send(res);
        });
        Some(rx)
    }

    fn dispatch_input(&self, target_id: &str, packet: KrpInputPacket) -> Result<(), String> {
        if self.is_shield_paused() {
            return Err("agent_shield_paused".into());
        }
        if self.is_desktop_host() {
            if matches!(packet, KrpInputPacket::ReleaseAll) {
                self.release_all_held_desktop_inputs_with_force(true);
                self.input_events_received.fetch_add(1, Ordering::SeqCst);
                return Ok(());
            }
            self.last_desktop_input_ms.store(now_epoch_ms(), Ordering::Relaxed);
            // Exclude latching lock keys (`CapsLock=0x39`, `ScrollLock=0x47`, `NumLock=0x53`)
            // so `release_all_held_desktop_inputs()` never synthesizes stray lock-state flips!
            if let KrpInputPacket::HidKey { usb_hid_usage, pressed, .. } = &packet
                && !matches!(*usb_hid_usage, 0x39 | 0x47 | 0x53)
                && let Ok(mut keys) = self.held_hid_keys.lock() {
                    if *pressed {
                        keys.insert(*usb_hid_usage);
                    } else {
                        keys.remove(usb_hid_usage);
                    }
                }
            let resolved_mon = self.resolve_desktop_monitor(target_id);
            #[cfg(target_os = "linux")]
            let resolved_mon = resolved_mon.or_else(|| {
                if matches!(
                    packet,
                    KrpInputPacket::PointerMouse { .. }
                        | KrpInputPacket::HidKey { .. }
                        | KrpInputPacket::WheelScroll { .. }
                ) {
                    Some(desktop_host::DesktopMonitorInfo {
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
                    })
                } else {
                    None
                }
            });
            if let Some(mon) = resolved_mon
                && let Ok(mut st) = self.desktop_input_state.lock()
            {
                desktop_host::dispatch_input(&mon, &mut st, &packet)?;
            }
            self.input_events_received.fetch_add(1, Ordering::SeqCst);
            return Ok(());
        }
        #[cfg(target_os = "android")]
        {
            use kuku_proto::NavActionCode;
            let (w, h) = self
                .video_dimensions
                .read()
                .ok()
                .filter(|vd| vd.0 > 0 && vd.1 > 0)
                .map(|vd| (vd.0 as f32, vd.1 as f32))
                .or_else(|| {
                    self.latest_frame
                        .read()
                        .ok()
                        .map(|g| (g.0.max(1) as f32, g.1.max(1) as f32))
                })
                .unwrap_or((1080.0, 2400.0));

            let send_touch = |pointer_id: i32, phase: &str, nx: f32, ny: f32| {
                let code = match phase {
                    "down" => 0,
                    "move" => 1,
                    "up" => 2,
                    _ => 3,
                };
                let cnx = nx.clamp(0.0_f32, 1.0_f32);
                let cny = ny.clamp(0.0_f32, 1.0_f32);
                if matches!(
                    android_jni_bridge::try_dispatch_touch_jni(pointer_id, code, cnx, cny),
                    Some(true)
                ) {
                    return;
                }
                let _ = self.call_android_agent_plugin(
                    "dispatchTouch",
                    serde_json::json!({
                        "pointerId": pointer_id,
                        "phase": phase,
                        "normX": cnx,
                        "normY": cny,
                    }),
                );
            };

            let send_nav = |act: &str, code: i32| {
                if let Ok(mut m) = self.active_touch_slots.lock() {
                    m.clear();
                }
                if matches!(android_jni_bridge::try_perform_nav_jni(code), Some(true)) {
                    return;
                }
                let _ = self.call_android_agent_plugin(
                    "performGlobalNav",
                    serde_json::json!({ "action": act }),
                );
            };

            match &packet {
                KrpInputPacket::Multitouch { slots, normalized } => {
                    for slot in slots {
                        let phase = {
                            let mut guard = self.active_touch_slots.lock().ok();
                            if slot.tracking_id < 0 || slot.pressure == 0 {
                                if let Some(ref mut map) = guard
                                    && map.remove(&slot.slot).is_none()
                                {
                                    continue;
                                }
                                "up"
                            } else if let Some(ref mut map) = guard {
                                if map.get(&slot.slot) == Some(&slot.tracking_id) {
                                    "move"
                                } else {
                                    map.insert(slot.slot, slot.tracking_id);
                                    "down"
                                }
                            } else {
                                "down"
                            }
                        };
                        let nx = if *normalized {
                            (slot.x as f32) / 65535.0
                        } else {
                            (slot.x as f32) / w
                        };
                        let ny = if *normalized {
                            (slot.y as f32) / 65535.0
                        } else {
                            (slot.y as f32) / h
                        };
                        if phase == "down" && self.android_screen_off.load(Ordering::Relaxed) {
                            self.maybe_auto_wake_android_screen();
                        }
                        if slot.slot == 0
                            && phase != "up"
                            && let Ok(mut ptr) = self.last_pointer_norm.lock()
                        {
                            *ptr = (nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0));
                        }
                        send_touch(slot.slot as i32, phase, nx, ny);
                    }
                }
                KrpInputPacket::NavAction(nav) => {
                    if !matches!(nav, NavActionCode::LockScreen)
                        && self.android_screen_off.load(Ordering::Relaxed)
                    {
                        self.maybe_auto_wake_android_screen();
                    }
                    match nav {
                        NavActionCode::Home => send_nav("home", 1),
                        NavActionCode::Recents => send_nav("recents", 2),
                        NavActionCode::Back => send_nav("back", 0),
                        NavActionCode::LockScreen => send_nav("lock", 3),
                        NavActionCode::VolumeUp => {
                            if matches!(android_jni_bridge::try_perform_nav_jni(4), Some(true)) {
                                // Handled directly via AccessibilityService AudioManager JNI
                            } else {
                                let _ = self.call_android_agent_plugin(
                                    "adjustVolume",
                                    serde_json::json!({ "direction": 1 }),
                                );
                            }
                        }
                        NavActionCode::VolumeDown => {
                            if matches!(android_jni_bridge::try_perform_nav_jni(5), Some(true)) {
                                // Handled directly via AccessibilityService AudioManager JNI
                            } else {
                                let _ = self.call_android_agent_plugin(
                                    "adjustVolume",
                                    serde_json::json!({ "direction": -1 }),
                                );
                            }
                        }
                        NavActionCode::WakeScreen => {
                            if matches!(android_jni_bridge::try_perform_nav_jni(6), Some(true)) {
                                // Handled directly via AccessibilityService PowerManager JNI
                            } else {
                                let _ =
                                    self.call_android_agent_plugin("wakeScreen", serde_json::json!({}));
                            }
                        }
                        NavActionCode::RotateScreen => {}
                    }
                }
                KrpInputPacket::TextCommit(text) => {
                    if let Ok(mut g) = self.clipboard.write() {
                        *g = text.clone();
                    }
                    let _ = self.call_android_agent_plugin(
                        "setSystemClipboard",
                        serde_json::json!({ "text": text }),
                    );
                }
                KrpInputPacket::HidKey {
                    usb_hid_usage,
                    pressed,
                    ..
                } if *pressed => match *usb_hid_usage {
                    0x29 => {
                        if self.android_screen_off.load(Ordering::Relaxed) {
                            self.maybe_auto_wake_android_screen();
                        }
                        send_nav("back", 0);
                    }
                    0x4A => {
                        if self.android_screen_off.load(Ordering::Relaxed) {
                            self.maybe_auto_wake_android_screen();
                        }
                        send_nav("home", 1);
                    }
                    _ => {}
                },
                KrpInputPacket::PointerMouse {
                    relative,
                    buttons,
                    x_or_dx,
                    y_or_dy,
                } if !*relative => {
                    let nx = ((*x_or_dx).clamp(0, 65_535) as f32) / 65_535.0;
                    let ny = ((*y_or_dy).clamp(0, 65_535) as f32) / 65_535.0;
                    if let Ok(mut ptr) = self.last_pointer_norm.lock() {
                        *ptr = (nx, ny);
                    }
                    let prev_down = self
                        .active_touch_slots
                        .lock()
                        .ok()
                        .is_some_and(|m| m.contains_key(&0));
                    let right_down = (*buttons & 0x02) != 0;
                    let prev_right_down = self
                        .last_mouse_right_down
                        .swap(right_down, Ordering::SeqCst);
                    if right_down {
                        if !prev_right_down {
                            if self.android_screen_off.load(Ordering::Relaxed) {
                                self.maybe_auto_wake_android_screen();
                            }
                            send_nav("back", 0);
                        }
                    } else if (*buttons & 0x01) != 0 {
                        let phase = if prev_down { "move" } else { "down" };
                        if phase == "down" && self.android_screen_off.load(Ordering::Relaxed) {
                            self.maybe_auto_wake_android_screen();
                        }
                        if let Ok(mut m) = self.active_touch_slots.lock() {
                            m.insert(0, 99);
                        }
                        send_touch(0, phase, nx, ny);
                    } else if prev_down {
                        if let Ok(mut m) = self.active_touch_slots.lock() {
                            m.remove(&0);
                        }
                        send_touch(0, "up", nx, ny);
                    }
                }
                KrpInputPacket::WheelScroll {
                    line_units,
                    dx,
                    dy,
                    ..
                } => {
                    let unit_scale = if *line_units { 16.0_f32 } else { 1.0_f32 };
                    let delta_nx = ((dx * unit_scale) / 720.0).clamp(-0.45, 0.45);
                    let delta_ny = ((dy * unit_scale) / 960.0).clamp(-0.45, 0.45);
                    if delta_nx.abs() >= 0.001 || delta_ny.abs() >= 0.001 {
                        let (raw_ax, raw_ay) = self
                            .last_pointer_norm
                            .lock()
                            .map(|g| *g)
                            .unwrap_or((0.5, 0.5));
                        let anchor_x = raw_ax.clamp(0.15, 0.85);
                        let anchor_y = raw_ay.clamp(0.20, 0.80);
                        if !matches!(
                            android_jni_bridge::try_dispatch_wheel_jni(
                                anchor_x, anchor_y, delta_nx, delta_ny
                            ),
                            Some(true)
                        ) {
                            let _ = self.call_android_agent_plugin(
                                "dispatchWheelScroll",
                                serde_json::json!({
                                    "anchorNormX": anchor_x,
                                    "anchorNormY": anchor_y,
                                    "deltaNormX": delta_nx,
                                    "deltaNormY": delta_ny,
                                }),
                            );
                        }
                    }
                }
                KrpInputPacket::TrackpadGesture {
                    kind,
                    phase,
                    value,
                    ..
                } => {
                    use kuku_proto::{TrackpadGestureKind, TrackpadGesturePhase};
                    match kind {
                        TrackpadGestureKind::Magnify => {
                            let (raw_cx, raw_cy) = self
                                .last_pointer_norm
                                .lock()
                                .map(|g| *g)
                                .unwrap_or((0.5, 0.5));
                            let cx = raw_cx.clamp(0.26, 0.74);
                            let cy = raw_cy.clamp(0.26, 0.74);
                            if matches!(phase, TrackpadGesturePhase::MayBegin) {
                                // Wait for Began/Changed before touching down.
                            } else if matches!(phase, TrackpadGesturePhase::None) {
                                let r0 = 0.12_f32;
                                let r1 = (r0 * (1.0 + *value)).clamp(0.03, 0.24);
                                send_touch(5, "down", cx - r0, cy);
                                send_touch(6, "down", cx + r0, cy);
                                send_touch(5, "move", cx - r1, cy);
                                send_touch(6, "move", cx + r1, cy);
                                send_touch(5, "up", cx - r1, cy);
                                send_touch(6, "up", cx + r1, cy);
                            } else if matches!(
                                phase,
                                TrackpadGesturePhase::Ended | TrackpadGesturePhase::Cancelled
                            ) {
                                let prev_r = self
                                    .active_touch_slots
                                    .lock()
                                    .ok()
                                    .and_then(|mut m| {
                                        m.remove(&6);
                                        m.remove(&5)
                                    })
                                    .map(|v| (v as f32 / 10_000.0).clamp(0.03, 0.24));
                                if let Some(r) = prev_r {
                                    send_touch(5, "up", cx - r, cy);
                                    send_touch(6, "up", cx + r, cy);
                                }
                            } else {
                                let prev_val = self
                                    .active_touch_slots
                                    .lock()
                                    .ok()
                                    .and_then(|m| m.get(&5).copied());
                                let is_new = prev_val.is_none()
                                    || matches!(phase, TrackpadGesturePhase::Began);
                                let base_r = prev_val
                                    .filter(|_| !is_new)
                                    .map(|v| (v as f32 / 10_000.0).clamp(0.03, 0.24))
                                    .unwrap_or(0.12);
                                let next_r = (base_r * (1.0 + *value)).clamp(0.03, 0.24);
                                if let Ok(mut m) = self.active_touch_slots.lock() {
                                    m.insert(5, (next_r * 10_000.0).round() as i32);
                                    m.insert(6, 600);
                                }
                                if is_new {
                                    send_touch(5, "down", cx - base_r, cy);
                                    send_touch(6, "down", cx + base_r, cy);
                                    if (next_r - base_r).abs() >= 0.002 {
                                        send_touch(5, "move", cx - next_r, cy);
                                        send_touch(6, "move", cx + next_r, cy);
                                    }
                                } else {
                                    send_touch(5, "move", cx - next_r, cy);
                                    send_touch(6, "move", cx + next_r, cy);
                                }
                            }
                        }
                        TrackpadGestureKind::SwipeNav => {
                            if *value < -0.05 {
                                send_nav("back", 0);
                            }
                        }
                        TrackpadGestureKind::MissionControl | TrackpadGestureKind::AppExpose => {
                            send_nav("recents", 2);
                        }
                        TrackpadGestureKind::Launchpad | TrackpadGestureKind::ShowDesktop => {
                            send_nav("home", 1);
                        }
                        _ => {}
                    }
                }
                KrpInputPacket::Gamepad { buttons, lx, ly, .. } => {
                    if (*buttons & 0x0002) != 0 {
                        send_nav("back", 0);
                    } else if (*buttons & 0x1200) != 0 {
                        send_nav("home", 1);
                    }
                    let fx = (*lx as f32) / 32767.0;
                    let fy = (*ly as f32) / 32767.0;
                    let mag = (fx * fx + fy * fy).sqrt();
                    let prev_joy = self
                        .active_touch_slots
                        .lock()
                        .ok()
                        .is_some_and(|m| m.contains_key(&8));
                    if mag > 0.18 {
                        let nx = (0.20 + fx * 0.10).clamp(0.05, 0.45);
                        let ny = (0.76 + fy * 0.10).clamp(0.50, 0.95);
                        let phase = if prev_joy { "move" } else { "down" };
                        if let Ok(mut m) = self.active_touch_slots.lock() {
                            m.insert(8, 800);
                        }
                        send_touch(8, phase, nx, ny);
                    } else if prev_joy {
                        if let Ok(mut m) = self.active_touch_slots.lock() {
                            m.remove(&8);
                        }
                        send_touch(8, "up", 0.20, 0.76);
                    }
                }
                KrpInputPacket::ReleaseAll => {
                    self.last_mouse_right_down.store(false, Ordering::SeqCst);
                    let active_slots: Vec<u32> = self
                        .active_touch_slots
                        .lock()
                        .ok()
                        .map(|mut m| {
                            let keys: Vec<u32> = m.keys().copied().collect();
                            m.clear();
                            keys
                        })
                        .unwrap_or_default();
                    for slot in active_slots {
                        send_touch(slot as i32, "cancel", 0.5, 0.5);
                    }
                }
                _ => {}
            }
        }
        #[cfg(not(target_os = "android"))]
        let _ = packet;
        self.input_events_received.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

#[cfg(target_os = "android")]
fn decode_base64_bytes(input: &str) -> Option<Vec<u8>> {
    fn val(b: u8) -> Option<u8> {
        match b {
            b'A'..=b'Z' => Some(b - b'A'),
            b'a'..=b'z' => Some(b - b'a' + 26),
            b'0'..=b'9' => Some(b - b'0' + 52),
            b'+' | b'-' => Some(62),
            b'/' | b'_' => Some(63),
            _ => None,
        }
    }
    let clean: Vec<u8> = input
        .bytes()
        .filter(|&b| !b.is_ascii_whitespace() && b != b'=')
        .collect();
    let mut out = Vec::with_capacity((clean.len() * 3) / 4);
    let mut i = 0;
    while i + 1 < clean.len() {
        let a = val(clean[i])?;
        let b = val(clean[i + 1])?;
        out.push((a << 2) | (b >> 4));
        if i + 2 < clean.len() {
            let c = val(clean[i + 2])?;
            out.push((b << 4) | (c >> 2));
            if i + 3 < clean.len() {
                let d = val(clean[i + 3])?;
                out.push((c << 6) | d);
            }
        }
        i += 4;
    }
    Some(out)
}

static DESKTOP_HOST_BACKEND: std::sync::OnceLock<
    Mutex<Option<std::sync::Weak<LocalAgentHostBackend>>>,
> = std::sync::OnceLock::new();
static HOST_REBOOT_IN_PROGRESS_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

impl LocalAgentHostBackend {
    /// Gracefully notifies all active controllers with a power-state `SessionKicked`
    /// (`host_power_suspend` / `host_power_shutdown`) WITHOUT setting `shield_paused = true`
    /// or adding a kick cooldown, so reconnect immediately after wake works cleanly.
    /// Returns `true` if at least one active controller session was present.
    pub fn evict_sessions_for_host_power(&self, reason_code: &str, message: &str) -> bool {
        let had_active = self
            .active_controllers
            .read()
            .ok()
            .is_some_and(|l| !l.is_empty());
        if let Ok(mut notice) = self.last_kick_notice.write() {
            *notice = (reason_code.to_owned(), message.to_owned());
        }
        self.session_kick_epoch.fetch_add(1, Ordering::SeqCst);
        self.kick_notify.notify_waiters();
        if let Ok(mut g) = self.last_disconnect_reason.write() {
            *g = Some(reason_code.to_owned());
        }
        if let Ok(mut list) = self.active_controllers.write() {
            list.clear();
        }
        self.safety_notice_session_max_rank
            .store(0, Ordering::Release);
        if let Ok(mut meta) = self.session_handoff_meta.write() {
            meta.clear();
        }
        had_active
    }
}

pub(crate) fn safety_notice_severity_rank(level: &str) -> u8 {
    match level.trim().to_ascii_lowercase().as_str() {
        "critical" | "high" | "block" => 2,
        _ => 1,
    }
}

fn should_dispatch_session_safety_notice(
    active_session_count: usize,
    prev_rank: u8,
    incoming_rank: u8,
    require_ack: bool,
) -> bool {
    if active_session_count == 0 {
        return true;
    }
    !(incoming_rank <= prev_rank && (!require_ack || prev_rank >= 2))
}

pub fn register_desktop_host_backend(backend: &Arc<LocalAgentHostBackend>) {
    let cell = DESKTOP_HOST_BACKEND.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        *g = Some(Arc::downgrade(backend));
    }
}

pub fn mark_host_reboot_in_progress(duration_ms: u64) {
    let until = now_epoch_ms().saturating_add(duration_ms);
    HOST_REBOOT_IN_PROGRESS_UNTIL_MS.store(until, Ordering::Release);
}

pub fn is_host_reboot_in_progress() -> bool {
    now_epoch_ms() < HOST_REBOOT_IN_PROGRESS_UNTIL_MS.load(Ordering::Acquire)
}

pub fn notify_active_host_power_evict(reason_code: &str, message: &str) -> bool {
    let backend_opt = DESKTOP_HOST_BACKEND
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.as_ref().and_then(std::sync::Weak::upgrade));
    let Some(backend) = backend_opt else {
        return false;
    };
    let had_active = backend.evict_sessions_for_host_power(reason_code, message);
    if had_active && !cfg!(test) {
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    had_active
}

#[cfg(target_os = "android")]
mod android_jni_bridge {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex, OnceLock, Weak};

    use jni::objects::{GlobalRef, JByteArray, JClass, JShortArray, JValue};
    use jni::sys::{jboolean, jint, JNI_TRUE};
    use jni::{JNIEnv, JavaVM};

    use super::LocalAgentHostBackend;

    static ANDROID_BACKEND: OnceLock<Mutex<Weak<LocalAgentHostBackend>>> = OnceLock::new();
    static ANDROID_BRIDGE_JVM: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();
    static JNI_VIDEO_ACTIVE: AtomicBool = AtomicBool::new(false);

    pub fn register_android_backend(backend: &Arc<LocalAgentHostBackend>) {
        let cell = ANDROID_BACKEND.get_or_init(|| Mutex::new(Weak::new()));
        if let Ok(mut guard) = cell.lock() {
            *guard = Arc::downgrade(backend);
        }
    }

    fn current_backend() -> Option<Arc<LocalAgentHostBackend>> {
        ANDROID_BACKEND
            .get()?
            .lock()
            .ok()
            .and_then(|w| w.upgrade())
    }

    pub fn is_jni_video_active() -> bool {
        JNI_VIDEO_ACTIVE.load(Ordering::Relaxed)
    }

    fn with_bridge_env<T>(
        f: impl FnOnce(&mut JNIEnv<'_>, &JClass<'_>) -> jni::errors::Result<T>,
    ) -> Option<T> {
        let (jvm, cls_ref) = ANDROID_BRIDGE_JVM.get()?;
        let mut env = jvm.attach_current_thread_as_daemon().ok()?;
        let cls: &JClass<'_> = cls_ref.as_obj().into();
        let res = env.with_local_frame(16, |env| {
            let out = f(env, cls);
            if out.is_err() || env.exception_check().unwrap_or(false) {
                let _ = env.exception_clear();
            }
            out
        });
        match res {
            Ok(v) => Some(v),
            Err(_) => {
                if env.exception_check().unwrap_or(false) {
                    let _ = env.exception_clear();
                }
                None
            }
        }
    }

    pub fn try_dispatch_touch_jni(
        pointer_id: i32,
        action_code: i32,
        norm_x: f32,
        norm_y: f32,
    ) -> Option<bool> {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "dispatchTouchFromNative",
                "(IIFF)Z",
                &[
                    JValue::Int(pointer_id),
                    JValue::Int(action_code),
                    JValue::Float(norm_x),
                    JValue::Float(norm_y),
                ],
            )?
            .z()
        })
    }

    pub fn try_dispatch_wheel_jni(
        anchor_norm_x: f32,
        anchor_norm_y: f32,
        delta_norm_x: f32,
        delta_norm_y: f32,
    ) -> Option<bool> {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "dispatchWheelScrollFromNative",
                "(FFFF)Z",
                &[
                    JValue::Float(anchor_norm_x),
                    JValue::Float(anchor_norm_y),
                    JValue::Float(delta_norm_x),
                    JValue::Float(delta_norm_y),
                ],
            )?
            .z()
        })
    }

    pub fn try_perform_nav_jni(action_code: i32) -> Option<bool> {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "performGlobalNavFromNative",
                "(I)Z",
                &[JValue::Int(action_code)],
            )?
            .z()
        })
    }

    pub fn try_dispatch_key_jni(key_code: i32, meta_state: i32) -> Option<bool> {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "dispatchKeyFromNative",
                "(II)Z",
                &[JValue::Int(key_code), JValue::Int(meta_state)],
            )?
            .z()
        })
    }

    pub fn try_request_keyframe_jni() -> bool {
        with_bridge_env(|env, cls| {
            env.call_static_method(cls, "requestKeyframeFromNative", "()V", &[])?;
            Ok(())
        })
        .is_some()
    }

    pub fn try_update_bitrate_jni(bitrate_bps: i32) -> bool {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "updateBitrateFromNative",
                "(I)V",
                &[JValue::Int(bitrate_bps)],
            )?;
            Ok(())
        })
        .is_some()
    }

    pub fn try_update_stream_shape_jni(max_short_edge: i32, fps: i32, use_hevc_code: i32) -> bool {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "updateStreamShapeFromNative",
                "(III)V",
                &[
                    JValue::Int(max_short_edge),
                    JValue::Int(fps),
                    JValue::Int(use_hevc_code),
                ],
            )?;
            Ok(())
        })
        .is_some()
    }

    pub fn try_show_session_safety_notice_jni(
        level: &str,
        title: &str,
        body: &str,
        require_ack: bool,
        allow_dont_remind: bool,
        peer_key: &str,
    ) -> bool {
        with_bridge_env(|env, cls| {
            let j_level = env.new_string(level)?;
            let j_title = env.new_string(title)?;
            let j_body = env.new_string(body)?;
            let j_peer_key = env.new_string(peer_key)?;
            env.call_static_method(
                cls,
                "showSessionSafetyNoticeFromNative",
                "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZLjava/lang/String;)V",
                &[
                    JValue::Object(&j_level),
                    JValue::Object(&j_title),
                    JValue::Object(&j_body),
                    JValue::Bool(if require_ack { 1 } else { 0 }),
                    JValue::Bool(if allow_dont_remind { 1 } else { 0 }),
                    JValue::Object(&j_peer_key),
                ],
            )?;
            Ok(())
        })
        .is_some()
    }

    #[allow(dead_code)]
    pub fn try_clear_session_safety_notice_jni() -> bool {
        with_bridge_env(|env, cls| {
            env.call_static_method(cls, "clearSessionSafetyNoticeFromNative", "()V", &[])?;
            Ok(())
        })
        .is_some()
    }

    pub fn try_set_privacy_shield_enabled_jni(enabled: bool) -> bool {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "setPrivacyShieldEnabledFromNative",
                "(Z)V",
                &[JValue::Bool(if enabled { 1 } else { 0 })],
            )?;
            Ok(())
        })
        .is_some()
    }

    pub fn try_set_capture_mode_jni(use_h264: bool) -> bool {
        with_bridge_env(|env, cls| {
            env.call_static_method(
                cls,
                "setCaptureModeFromNative",
                "(Z)V",
                &[JValue::Bool(if use_h264 { 1 } else { 0 })],
            )?;
            Ok(())
        })
        .is_some()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn try_sync_remote_guard_state_jni(
        active_count: i32,
        controller_name: &str,
        activity_label: &str,
        overlay_mode: &str,
        privacy_shield_enabled: bool,
        standby_active: bool,
        pending_request_id: &str,
        pending_client_name: &str,
        pending_client_platform: &str,
        pending_expires_at_ms: i64,
    ) -> bool {
        with_bridge_env(|env, cls| {
            let j_controller_name = env.new_string(controller_name)?;
            let j_activity_label = env.new_string(activity_label)?;
            let j_overlay_mode = env.new_string(overlay_mode)?;
            let j_pending_request_id = env.new_string(pending_request_id)?;
            let j_pending_client_name = env.new_string(pending_client_name)?;
            let j_pending_client_platform = env.new_string(pending_client_platform)?;
            env.call_static_method(
                cls,
                "syncRemoteGuardStateFromNative",
                "(ILjava/lang/String;Ljava/lang/String;Ljava/lang/String;ZZLjava/lang/String;Ljava/lang/String;Ljava/lang/String;J)V",
                &[
                    JValue::Int(active_count),
                    JValue::Object(&j_controller_name),
                    JValue::Object(&j_activity_label),
                    JValue::Object(&j_overlay_mode),
                    JValue::Bool(if privacy_shield_enabled { 1 } else { 0 }),
                    JValue::Bool(if standby_active { 1 } else { 0 }),
                    JValue::Object(&j_pending_request_id),
                    JValue::Object(&j_pending_client_name),
                    JValue::Object(&j_pending_client_platform),
                    JValue::Long(pending_expires_at_ms),
                ],
            )?;
            Ok(())
        })
        .is_some()
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_kukuvm_remote_agent_KukuNativeBridge_nativeRegisterBridgeClass(
        env: JNIEnv<'_>,
        class: JClass<'_>,
    ) {
        if ANDROID_BRIDGE_JVM.get().is_some() {
            return;
        }
        if let (Ok(jvm), Ok(gref)) = (env.get_java_vm(), env.new_global_ref(class)) {
            let _ = ANDROID_BRIDGE_JVM.set((jvm, gref));
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_kukuvm_remote_agent_KukuNativeBridge_nativeOnEncodedFrame(
        env: JNIEnv<'_>,
        _class: JClass<'_>,
        width: jint,
        height: jint,
        rotation_deg: jint,
        is_keyframe: jboolean,
        is_hevc: jboolean,
        annex_b: JByteArray<'_>,
    ) {
        let Some(backend) = current_backend() else {
            return;
        };
        if backend.is_shield_paused() || width <= 0 || height <= 0 {
            return;
        }
        let Ok(bytes) = env.convert_byte_array(annex_b) else {
            return;
        };
        if bytes.is_empty() {
            return;
        }
        JNI_VIDEO_ACTIVE.store(true, Ordering::Relaxed);
        backend
            .android_h264_encoder_active
            .store(true, Ordering::Relaxed);
        backend.push_frame_video(
            width as u32,
            height as u32,
            (rotation_deg.max(0) as u16) % 360,
            is_keyframe == JNI_TRUE,
            is_hevc == JNI_TRUE,
            Arc::new(bytes),
        );
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_kukuvm_remote_agent_KukuNativeBridge_nativeOnRgbaFrame(
        env: JNIEnv<'_>,
        _class: JClass<'_>,
        width: jint,
        height: jint,
        rotation_deg: jint,
        rgba: JByteArray<'_>,
    ) {
        let Some(backend) = current_backend() else {
            return;
        };
        if backend.is_shield_paused() || width <= 0 || height <= 0 {
            return;
        }
        let Some(expected_len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return;
        };
        let Ok(bytes) = env.convert_byte_array(rgba) else {
            return;
        };
        if bytes.is_empty() || bytes.len() < expected_len {
            return;
        }
        JNI_VIDEO_ACTIVE.store(true, Ordering::Relaxed);
        backend.push_frame_rgba(
            width as u32,
            height as u32,
            (rotation_deg.max(0) as u16) % 360,
            Arc::new(bytes),
        );
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_kukuvm_remote_agent_KukuNativeBridge_nativePushAudioPcm16(
        env: JNIEnv<'_>,
        _class: JClass<'_>,
        samples: JShortArray<'_>,
    ) {
        let Some(backend) = current_backend() else {
            return;
        };
        if backend.is_shield_paused() || backend.active_controller_count() == 0 {
            return;
        }
        let Ok(len_i32) = env.get_array_length(&samples) else {
            return;
        };
        if !(2..=8_192).contains(&len_i32) {
            return;
        }
        let len = len_i32 as usize;
        if len <= 960 {
            let mut stack_buf = [0i16; 960];
            if env
                .get_short_array_region(&samples, 0, &mut stack_buf[..len])
                .is_ok()
            {
                backend.push_audio_pcm16_interleaved(&stack_buf[..len]);
            }
        } else {
            let mut heap_buf = vec![0i16; len];
            if env
                .get_short_array_region(&samples, 0, &mut heap_buf)
                .is_ok()
            {
                backend.push_audio_pcm16_interleaved(&heap_buf);
            }
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_kukuvm_remote_agent_KukuNativeBridge_nativeOnAudioPcm24k(
        env: JNIEnv<'_>,
        _class: JClass<'_>,
        pcm_bytes: JByteArray<'_>,
    ) {
        let Some(backend) = current_backend() else {
            return;
        };
        if backend.is_shield_paused() || backend.active_controller_count() == 0 {
            return;
        }
        let Ok(bytes) = env.convert_byte_array(pcm_bytes) else {
            return;
        };
        if !bytes.is_empty() {
            backend.push_audio_pcm24k_le(&bytes);
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_kukuvm_remote_agent_KukuNativeBridge_nativeOnAgentStatus(
        _env: JNIEnv<'_>,
        _class: JClass<'_>,
        capturing: jboolean,
        a11y_granted: jboolean,
        screen_off: jboolean,
        battery_percent: jint,
        charging: jboolean,
        max_refresh_hz: jint,
    ) {
        let Some(backend) = current_backend() else {
            return;
        };
        let cap_now = capturing == JNI_TRUE;
        let prev_cap = backend.android_capturing.swap(cap_now, Ordering::Relaxed);
        if prev_cap && !cap_now {
            backend.clear_android_video_cache();
        }
        backend
            .android_a11y_granted
            .store(a11y_granted == JNI_TRUE, Ordering::Relaxed);
        backend
            .android_screen_off
            .store(screen_off == JNI_TRUE, Ordering::Relaxed);
        backend
            .android_charging
            .store(charging == JNI_TRUE, Ordering::Relaxed);
        backend
            .android_max_refresh_hz
            .store(max_refresh_hz.clamp(30, 120) as u16, Ordering::Relaxed);
        backend
            .android_status_synced
            .store(true, Ordering::Relaxed);
        if (0..=100).contains(&battery_percent) {
            backend
                .battery_percent
                .store(battery_percent as u8, Ordering::Relaxed);
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_com_kukuvm_remote_agent_KukuNativeBridge_nativeSetH264Active(
        _env: JNIEnv<'_>,
        _class: JClass<'_>,
        active: jboolean,
    ) {
        let Some(backend) = current_backend() else {
            return;
        };
        let is_active = active == JNI_TRUE;
        backend
            .android_h264_encoder_active
            .store(is_active, Ordering::Relaxed);
        if !is_active {
            backend.clear_android_video_cache();
        }
    }
}

/// Maps USB HID Usage Page `0x07` key codes to Android `KeyEvent.KEYCODE_*` constants.
#[cfg(any(target_os = "android", test))]
fn hid_usage_to_android_keycode(usage: u16) -> Option<i32> {
    let kc = match usage {
        0x04..=0x1D => 29 + i32::from(usage - 0x04), // KEYCODE_A..=KEYCODE_Z
        0x1E..=0x26 => 8 + i32::from(usage - 0x1E),  // KEYCODE_1..=KEYCODE_9
        0x27 => 7,                                   // KEYCODE_0
        0x28 | 0x58 => 66,                           // KEYCODE_ENTER
        0x29 => 111,                                 // KEYCODE_ESCAPE
        0x2A => 67,                                  // KEYCODE_DEL (Backspace)
        0x2B => 61,                                  // KEYCODE_TAB
        0x2C => 62,                                  // KEYCODE_SPACE
        0x2D => 69,                                  // KEYCODE_MINUS
        0x2E => 70,                                  // KEYCODE_EQUALS
        0x2F => 71,                                  // KEYCODE_LEFT_BRACKET
        0x30 => 72,                                  // KEYCODE_RIGHT_BRACKET
        0x31 | 0x32 => 73,                           // KEYCODE_BACKSLASH
        0x33 => 74,                                  // KEYCODE_SEMICOLON
        0x34 => 75,                                  // KEYCODE_APOSTROPHE
        0x35 => 68,                                  // KEYCODE_GRAVE
        0x36 => 55,                                  // KEYCODE_COMMA
        0x37 => 56,                                  // KEYCODE_PERIOD
        0x38 => 76,                                  // KEYCODE_SLASH
        0x39 => 115,                                 // KEYCODE_CAPS_LOCK
        0x3A..=0x45 => 131 + i32::from(usage - 0x3A), // KEYCODE_F1..=KEYCODE_F12
        0x49 => 124,                                 // KEYCODE_INSERT
        0x4A => 122,                                 // KEYCODE_MOVE_HOME
        0x4B => 92,                                  // KEYCODE_PAGE_UP
        0x4C => 112,                                 // KEYCODE_FORWARD_DEL
        0x4D => 123,                                 // KEYCODE_MOVE_END
        0x4E => 93,                                  // KEYCODE_PAGE_DOWN
        0x4F => 22,                                  // KEYCODE_DPAD_RIGHT
        0x50 => 21,                                  // KEYCODE_DPAD_LEFT
        0x51 => 20,                                  // KEYCODE_DPAD_DOWN
        0x52 => 19,                                  // KEYCODE_DPAD_UP
        0xE0 => 113,                                 // KEYCODE_CTRL_LEFT
        0xE1 => 59,                                  // KEYCODE_SHIFT_LEFT
        0xE2 => 57,                                  // KEYCODE_ALT_LEFT
        0xE3 => 117,                                 // KEYCODE_META_LEFT
        0xE4 => 114,                                 // KEYCODE_CTRL_RIGHT
        0xE5 => 60,                                  // KEYCODE_SHIFT_RIGHT
        0xE6 => 58,                                  // KEYCODE_ALT_RIGHT
        0xE7 => 118,                                 // KEYCODE_META_RIGHT
        _ => return None,
    };
    Some(kc)
}

#[cfg(any(target_os = "android", test))]
fn hid_modifiers_to_android_meta(modifiers: u8) -> i32 {
    let mut meta = 0i32;
    if (modifiers & (kuku_proto::HID_MOD_LSHIFT | kuku_proto::HID_MOD_RSHIFT)) != 0 {
        meta |= 0x0000_0001; // META_SHIFT_ON
    }
    if (modifiers & (kuku_proto::HID_MOD_LALT | kuku_proto::HID_MOD_RALT)) != 0 {
        meta |= 0x0000_0002; // META_ALT_ON
    }
    if (modifiers & (kuku_proto::HID_MOD_LCTRL | kuku_proto::HID_MOD_RCTRL)) != 0 {
        meta |= 0x0000_1000; // META_CTRL_ON
    }
    if (modifiers & (kuku_proto::HID_MOD_LMETA | kuku_proto::HID_MOD_RMETA)) != 0 {
        meta |= 0x0001_0000; // META_META_ON
    }
    meta
}

#[cfg(target_os = "windows")]
mod win_fs_security {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use std::ptr;

    use kuku_proto::KnownUserPaths;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct WinGuid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    // {5E6C858F-0E22-4760-9AFE-EA3317B67173}
    const FOLDERID_PROFILE: WinGuid = WinGuid {
        data1: 0x5E6C_858F,
        data2: 0x0E22,
        data3: 0x4760,
        data4: [0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73],
    };
    // {B4BFCC3A-DB2C-424C-B029-7FE99A87C641}
    const FOLDERID_DESKTOP: WinGuid = WinGuid {
        data1: 0xB4BF_CC3A,
        data2: 0xDB2C,
        data3: 0x424C,
        data4: [0xB0, 0x29, 0x7F, 0xE9, 0x9A, 0x87, 0xC6, 0x41],
    };
    // {374DE290-123F-4565-9164-39C4925E467B}
    const FOLDERID_DOWNLOADS: WinGuid = WinGuid {
        data1: 0x374D_E290,
        data2: 0x123F,
        data3: 0x4565,
        data4: [0x91, 0x64, 0x39, 0xC4, 0x92, 0x5E, 0x46, 0x7B],
    };
    // {FDD39AD0-238F-46AF-ADB4-6C85480369C7}
    const FOLDERID_DOCUMENTS: WinGuid = WinGuid {
        data1: 0xFDD3_9AD0,
        data2: 0x238F,
        data3: 0x46AF,
        data4: [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7],
    };

    #[repr(C)]
    struct WinSidAndAttributes {
        sid: *mut c_void,
        attributes: u32,
    }

    #[repr(C)]
    struct WinTrusteeW {
        p_multiple_trustee: *mut c_void,
        multiple_trustee_operation: u32,
        trustee_form: u32,
        trustee_type: u32,
        ptstr_name: *mut u16,
    }

    #[repr(C)]
    struct WinExplicitAccessW {
        grf_access_permissions: u32,
        grf_access_mode: u32,
        grf_inheritance: u32,
        trustee: WinTrusteeW,
    }

    #[repr(C)]
    struct WtsSessionInfoW {
        session_id: u32,
        p_win_station_name: *mut u16,
        state: u32,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHGetKnownFolderPath(
            rfid: *const WinGuid,
            dw_flags: u32,
            h_token: *mut c_void,
            ppsz_path: *mut *mut u16,
        ) -> i32;
    }

    #[link(name = "ole32")]
    unsafe extern "system" {
        fn CoTaskMemFree(pv: *const c_void);
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn WTSGetActiveConsoleSessionId() -> u32;
        fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn GetProcAddress(
            h_module: *mut c_void,
            lp_proc_name: *const std::ffi::c_char,
        ) -> *const c_void;
        fn GetCurrentProcess() -> *mut c_void;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
        fn MoveFileExW(
            lp_existing_file_name: *const u16,
            lp_new_file_name: *const u16,
            dw_flags: u32,
        ) -> i32;
        fn GetFileAttributesW(lp_file_name: *const u16) -> u32;
        fn SetFileAttributesW(lp_file_name: *const u16, dw_file_attributes: u32) -> i32;
    }

    #[link(name = "wtsapi32")]
    unsafe extern "system" {
        fn WTSQueryUserToken(session_id: u32, ph_token: *mut *mut c_void) -> i32;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn OpenProcessToken(
            process_handle: *mut c_void,
            desired_access: u32,
            token_handle: *mut *mut c_void,
        ) -> i32;
        fn GetTokenInformation(
            token_handle: *mut c_void,
            token_information_class: u32,
            token_information: *mut c_void,
            token_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
        fn GetNamedSecurityInfoW(
            p_object_name: *const u16,
            object_type: u32,
            security_info: u32,
            ppsid_owner: *mut *mut c_void,
            ppsid_group: *mut *mut c_void,
            pp_dacl: *mut *mut c_void,
            pp_sacl: *mut *mut c_void,
            pp_security_descriptor: *mut *mut c_void,
        ) -> u32;
        fn SetNamedSecurityInfoW(
            p_object_name: *const u16,
            object_type: u32,
            security_info: u32,
            psid_owner: *mut c_void,
            psid_group: *mut c_void,
            p_dacl: *mut c_void,
            p_sacl: *mut c_void,
        ) -> u32;
        fn SetEntriesInAclW(
            c_count_of_explicit_entries: u32,
            p_list_of_explicit_entries: *const WinExplicitAccessW,
            old_acl: *mut c_void,
            new_acl: *mut *mut c_void,
        ) -> u32;
    }

    fn to_wide_z(p: &Path) -> Vec<u16> {
        let mut v: Vec<u16> = p.as_os_str().encode_wide().collect();
        v.push(0);
        v
    }

    fn strip_verbatim(raw: &str) -> String {
        raw.strip_prefix(r"\\?\")
            .unwrap_or(raw)
            .trim_end_matches(['\\', '/'])
            .to_owned()
    }

    /// Attempts to open the active interactive user's primary access token when running as `SYSTEM`,
    /// falling back to `WTSEnumerateSessionsW` (`WTSActive = 0`, `SessionId != 0`) for active RDP
    /// sessions where the physical console session has no logged-in user.
    fn try_open_active_console_user_token() -> Option<*mut c_void> {
        const WTS_ACTIVE: u32 = 0;
        type WtsEnumerateSessionsWFn = unsafe extern "system" fn(
            *mut c_void,
            u32,
            u32,
            *mut *mut WtsSessionInfoW,
            *mut u32,
        ) -> i32;
        type WtsFreeMemoryFn = unsafe extern "system" fn(*mut c_void);

        static WTS_ENUM_FNS: std::sync::OnceLock<
            Option<(WtsEnumerateSessionsWFn, WtsFreeMemoryFn)>,
        > = std::sync::OnceLock::new();

        unsafe {
            let sid = WTSGetActiveConsoleSessionId();
            if sid != 0xFFFF_FFFF {
                let mut h_tok: *mut c_void = ptr::null_mut();
                if WTSQueryUserToken(sid, &mut h_tok) != 0 && !h_tok.is_null() {
                    return Some(h_tok);
                }
            }

            let (wts_enum, wts_free) = (*WTS_ENUM_FNS.get_or_init(|| {
                let dll: Vec<u16> = "wtsapi32.dll\0".encode_utf16().collect();
                let mut hmod = GetModuleHandleW(dll.as_ptr());
                if hmod.is_null() {
                    hmod = LoadLibraryW(dll.as_ptr());
                }
                if hmod.is_null() {
                    return None;
                }
                let p_enum = GetProcAddress(hmod, c"WTSEnumerateSessionsW".as_ptr());
                let p_free = GetProcAddress(hmod, c"WTSFreeMemory".as_ptr());
                if p_enum.is_null() || p_free.is_null() {
                    None
                } else {
                    Some((
                        std::mem::transmute::<*const c_void, WtsEnumerateSessionsWFn>(p_enum),
                        std::mem::transmute::<*const c_void, WtsFreeMemoryFn>(p_free),
                    ))
                }
            }))?;

            let mut p_info: *mut WtsSessionInfoW = ptr::null_mut();
            let mut count: u32 = 0;
            if wts_enum(ptr::null_mut(), 0, 1, &mut p_info, &mut count) == 0 || p_info.is_null() {
                return None;
            }
            let mut found_tok: *mut c_void = ptr::null_mut();
            let sessions = std::slice::from_raw_parts(p_info, count as usize);
            for sess in sessions {
                let _ = sess.p_win_station_name;
                if sess.state == WTS_ACTIVE && sess.session_id != 0 {
                    let mut cand_tok: *mut c_void = ptr::null_mut();
                    if WTSQueryUserToken(sess.session_id, &mut cand_tok) != 0
                        && !cand_tok.is_null()
                    {
                        found_tok = cand_tok;
                        break;
                    }
                }
            }
            wts_free(p_info.cast());
            if !found_tok.is_null() {
                Some(found_tok)
            } else {
                None
            }
        }
    }

    fn query_known_folder(guid: &WinGuid, token: *mut c_void) -> Option<String> {
        unsafe {
            let mut pwstr: *mut u16 = ptr::null_mut();
            let hr = SHGetKnownFolderPath(guid, 0, token, &mut pwstr);
            let out = if hr == 0 && !pwstr.is_null() {
                let mut len = 0usize;
                while *pwstr.add(len) != 0 && len < 32_768 {
                    len += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(pwstr, len));
                let clean = strip_verbatim(&s);
                (!clean.is_empty()).then_some(clean)
            } else {
                None
            };
            if !pwstr.is_null() {
                CoTaskMemFree(pwstr.cast());
            }
            out
        }
    }

    pub fn detect_windows_known_user_paths() -> KnownUserPaths {
        let console_tok = try_open_active_console_user_token();
        let tok_ptr = console_tok.unwrap_or(ptr::null_mut());

        let env_profile = std::env::var("USERPROFILE")
            .ok()
            .map(|s| strip_verbatim(s.trim()))
            .filter(|s| !s.is_empty());
        let is_system_profile = env_profile
            .as_deref()
            .is_some_and(|p| p.to_ascii_lowercase().ends_with(r"\systemprofile"));

        let home = query_known_folder(&FOLDERID_PROFILE, tok_ptr)
            .or_else(|| (!is_system_profile).then_some(env_profile).flatten())
            .unwrap_or_else(|| r"C:\Users\Public".to_owned());

        let desktop = query_known_folder(&FOLDERID_DESKTOP, tok_ptr)
            .unwrap_or_else(|| format!(r"{home}\Desktop"));
        let downloads = query_known_folder(&FOLDERID_DOWNLOADS, tok_ptr)
            .unwrap_or_else(|| format!(r"{home}\Downloads"));
        let documents = query_known_folder(&FOLDERID_DOCUMENTS, tok_ptr)
            .or_else(|| Some(format!(r"{home}\Documents")));

        let user_temp_candidate = PathBuf::from(format!(r"{home}\AppData\Local\Temp"));
        let temp = if console_tok.is_some() && user_temp_candidate.is_dir() {
            strip_verbatim(&user_temp_candidate.to_string_lossy())
        } else {
            strip_verbatim(&std::env::temp_dir().to_string_lossy())
        };

        if let Some(h) = console_tok {
            unsafe {
                let _ = CloseHandle(h);
            }
        }

        KnownUserPaths {
            home,
            desktop,
            downloads,
            documents,
            temp,
        }
    }

    fn query_interactive_user_sid_buffer() -> Option<(Vec<u8>, *mut c_void)> {
        const TOKEN_QUERY: u32 = 0x0008;
        const TOKEN_USER_CLASS: u32 = 1;

        unsafe {
            let (h_tok, must_close) = if let Some(ct) = try_open_active_console_user_token() {
                (ct, true)
            } else {
                let mut pt: *mut c_void = ptr::null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut pt) == 0 || pt.is_null()
                {
                    return None;
                }
                (pt, true)
            };

            let mut needed: u32 = 0;
            let _ = GetTokenInformation(h_tok, TOKEN_USER_CLASS, ptr::null_mut(), 0, &mut needed);
            if needed == 0 || needed > 4096 {
                if must_close {
                    let _ = CloseHandle(h_tok);
                }
                return None;
            }
            let mut buf = vec![0u8; needed as usize];
            let ok = GetTokenInformation(
                h_tok,
                TOKEN_USER_CLASS,
                buf.as_mut_ptr().cast(),
                needed,
                &mut needed,
            ) != 0;
            if must_close {
                let _ = CloseHandle(h_tok);
            }
            if !ok {
                return None;
            }
            let sid_attr = &*(buf.as_ptr() as *const WinSidAndAttributes);
            if sid_attr.sid.is_null() {
                return None;
            }
            let sid_ptr = sid_attr.sid;
            Some((buf, sid_ptr))
        }
    }

    /// Grants the interactive desktop/RDP user `FILE_ALL_ACCESS` (`0x001F_01FF`) when running
    /// elevated or as a `SYSTEM` service without ever writing a wide-open NULL DACL on non-ACL
    /// filesystems (exFAT/FAT32/SMB) and without breaking existing parent DACL inheritance flags.
    pub fn apply_interactive_user_acl_to_created_path(target_path: &Path, is_dir: bool) {
        if !crate::desktop_host::is_process_elevated() {
            return;
        }
        const SE_FILE_OBJECT: u32 = 1;
        const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
        const UNPROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x2000_0000;
        const FILE_ALL_ACCESS: u32 = 0x001F_01FF;
        const GRANT_ACCESS: u32 = 1;
        const NO_INHERITANCE: u32 = 0;
        const SUB_CONTAINERS_AND_OBJECTS_INHERIT: u32 = 0x3;
        const TRUSTEE_IS_SID: u32 = 0;
        const TRUSTEE_IS_USER: u32 = 1;

        let target_w = to_wide_z(target_path);
        unsafe {
            let mut p_base_dacl: *mut c_void = ptr::null_mut();
            let mut p_sd: *mut c_void = ptr::null_mut();
            let rc = GetNamedSecurityInfoW(
                target_w.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                &mut p_base_dacl,
                ptr::null_mut(),
                &mut p_sd,
            );
            if rc != 0
                && let Some(parent) = target_path.parent()
            {
                let parent_w = to_wide_z(parent);
                let _ = GetNamedSecurityInfoW(
                    parent_w.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut p_base_dacl,
                    ptr::null_mut(),
                    &mut p_sd,
                );
            }

            let mut p_merged_dacl: *mut c_void = ptr::null_mut();
            let sid_holder = query_interactive_user_sid_buffer();
            if let Some((_buf, sid_ptr)) = sid_holder.as_ref() {
                let ea = WinExplicitAccessW {
                    grf_access_permissions: FILE_ALL_ACCESS,
                    grf_access_mode: GRANT_ACCESS,
                    grf_inheritance: if is_dir {
                        SUB_CONTAINERS_AND_OBJECTS_INHERIT
                    } else {
                        NO_INHERITANCE
                    },
                    trustee: WinTrusteeW {
                        p_multiple_trustee: ptr::null_mut(),
                        multiple_trustee_operation: 0,
                        trustee_form: TRUSTEE_IS_SID,
                        trustee_type: TRUSTEE_IS_USER,
                        ptstr_name: (*sid_ptr) as *mut u16,
                    },
                };
                if SetEntriesInAclW(1, &ea, p_base_dacl, &mut p_merged_dacl) != 0 {
                    p_merged_dacl = ptr::null_mut();
                }
            }

            let dacl_to_apply = if !p_merged_dacl.is_null() {
                p_merged_dacl
            } else {
                p_base_dacl
            };
            if !dacl_to_apply.is_null() {
                let sec_info = if p_base_dacl.is_null() {
                    DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION
                } else {
                    DACL_SECURITY_INFORMATION
                };
                let _ = SetNamedSecurityInfoW(
                    target_w.as_ptr(),
                    SE_FILE_OBJECT,
                    sec_info,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    dacl_to_apply,
                    ptr::null_mut(),
                );
            }

            if !p_merged_dacl.is_null() {
                let _ = LocalFree(p_merged_dacl);
            }
            if !p_sd.is_null() {
                let _ = LocalFree(p_sd);
            }
        }
    }

    pub fn atomic_replace_and_fix_ntfs_acl(part_path: &Path, dest: &Path) -> Result<(), String> {
        const MOVEFILE_REPLACE_EXISTING: u32 = 0x0000_0001;
        const MOVEFILE_WRITE_THROUGH: u32 = 0x0000_0008;
        const INVALID_FILE_ATTRIBUTES: u32 = 0xFFFF_FFFF;
        const FILE_ATTRIBUTE_READONLY: u32 = 0x0000_0001;

        let part_w = to_wide_z(part_path);
        let dest_w = to_wide_z(dest);
        unsafe {
            let attrs = GetFileAttributesW(dest_w.as_ptr());
            if attrs != INVALID_FILE_ATTRIBUTES && (attrs & FILE_ATTRIBUTE_READONLY) != 0 {
                let _ = SetFileAttributesW(dest_w.as_ptr(), attrs & !FILE_ATTRIBUTE_READONLY);
            }
            if MoveFileExW(
                part_w.as_ptr(),
                dest_w.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            ) == 0
            {
                let _ = std::fs::remove_file(dest);
                if let Err(e) = std::fs::rename(part_path, dest) {
                    let _ = std::fs::remove_file(part_path);
                    return Err(format!("unable to atomically finalize uploaded file: {e}"));
                }
            }
        }
        apply_interactive_user_acl_to_created_path(dest, false);
        Ok(())
    }
}

#[cfg(not(any(target_os = "windows", target_os = "android")))]
fn parse_xdg_user_dir_line(raw: &str, key: &str, home: &str) -> Option<String> {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') || !trimmed.starts_with(key) {
            continue;
        }
        let rest = trimmed[key.len()..].trim();
        let Some(eq_val) = rest.strip_prefix('=') else {
            continue;
        };
        let unquoted = eq_val.trim().trim_matches('"');
        if unquoted.is_empty() {
            continue;
        }
        let expanded = if let Some(tail) = unquoted.strip_prefix("$HOME") {
            format!("{home}{tail}")
        } else {
            unquoted.to_owned()
        };
        return Some(expanded);
    }
    None
}

/// Resolves real OS user directories (`SHGetKnownFolderPath` on Windows including console-user
/// token resolution under `SYSTEM`; XDG / `$HOME` on macOS & Linux) advertised in
/// `TerminalTargetCapabilities.known_paths`.
pub fn detect_known_user_paths() -> KnownUserPaths {
    #[cfg(target_os = "windows")]
    {
        win_fs_security::detect_windows_known_user_paths()
    }
    #[cfg(target_os = "android")]
    {
        let home = if Path::new("/storage/emulated/0").is_dir() {
            "/storage/emulated/0".to_owned()
        } else {
            "/sdcard".to_owned()
        };
        KnownUserPaths {
            desktop: home.clone(),
            downloads: format!("{home}/Download"),
            documents: Some(format!("{home}/Documents")),
            home,
            temp: std::env::temp_dir().to_string_lossy().into_owned(),
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    {
        let home = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(|v| v.to_string_lossy().trim_end_matches('/').to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| std::env::temp_dir().to_string_lossy().into_owned());
        let xdg_raw = std::fs::read_to_string(format!("{home}/.config/user-dirs.dirs")).ok();
        let resolve_xdg = |env_key: &str, fallback_sub: &str| -> String {
            if let Ok(v) = std::env::var(env_key) {
                let t = v.trim();
                if !t.is_empty() {
                    return t.to_owned();
                }
            }
            if let Some(ref content) = xdg_raw
                && let Some(parsed) = parse_xdg_user_dir_line(content, env_key, &home)
            {
                return parsed;
            }
            format!("{home}/{fallback_sub}")
        };
        KnownUserPaths {
            desktop: resolve_xdg("XDG_DESKTOP_DIR", "Desktop"),
            downloads: resolve_xdg("XDG_DOWNLOAD_DIR", "Downloads"),
            documents: Some(resolve_xdg("XDG_DOCUMENTS_DIR", "Documents")),
            home,
            temp: std::env::temp_dir().to_string_lossy().into_owned(),
        }
    }
}

/// Streams `staged_path` into a fresh `.kuku-upload-<uuid>.part` file created directly inside
/// `fs_dir` (so NTFS assigns `fs_dir`'s inheritable DACL instead of copying `Temp` ACLs), flushes
/// `sync_all()`, atomically renames onto `fs_dir/<clean_name>`, and enforces interactive user ACLs.
fn atomic_stage_uploaded_file(
    staged_path: &Path,
    fs_dir: &Path,
    clean_name: &str,
) -> Result<PathBuf, String> {
    let dir_existed = fs_dir.is_dir();
    fs::create_dir_all(fs_dir).map_err(|e| format!("unable to create destination dir: {e}"))?;
    #[cfg(target_os = "windows")]
    if !dir_existed {
        win_fs_security::apply_interactive_user_acl_to_created_path(fs_dir, true);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = dir_existed;

    let part_path = fs_dir.join(format!(
        ".kuku-upload-{}.part",
        uuid::Uuid::new_v4().simple()
    ));
    let mut src_f =
        fs::File::open(staged_path).map_err(|e| format!("unable to open staged upload: {e}"))?;
    let copy_res = (|| -> Result<(), String> {
        let mut part_f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part_path)
            .map_err(|e| format!("unable to create temporary .part file in destination: {e}"))?;
        std::io::copy(&mut src_f, &mut part_f)
            .map_err(|e| format!("unable to stream uploaded bytes: {e}"))?;
        part_f
            .flush()
            .and_then(|_| part_f.sync_all())
            .map_err(|e| format!("unable to sync uploaded file: {e}"))?;
        Ok(())
    })();
    if let Err(err) = copy_res {
        let _ = fs::remove_file(&part_path);
        return Err(err);
    }

    let dest = fs_dir.join(clean_name);
    #[cfg(target_os = "windows")]
    {
        win_fs_security::atomic_replace_and_fix_ntfs_acl(&part_path, &dest)?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        if let Err(e) = fs::rename(&part_path, &dest) {
            let _ = fs::remove_file(&part_path);
            return Err(format!("unable to atomically rename uploaded file: {e}"));
        }
    }
    Ok(dest)
}

#[derive(Debug, Clone)]
struct HostPathEnv {
    os_platform: String,
    known: KnownUserPaths,
    appdata: Option<String>,
    local_appdata: Option<String>,
}

fn build_live_host_path_env(os_platform: &str, fallback_root: &Path) -> HostPathEnv {
    let mut known = detect_known_user_paths();
    if known.home.is_empty() {
        known.home = fallback_root.to_string_lossy().into_owned();
    }
    HostPathEnv {
        os_platform: os_platform.to_owned(),
        appdata: std::env::var("APPDATA")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                (os_platform == "windows").then(|| format!(r"{}\AppData\Roaming", known.home))
            }),
        local_appdata: std::env::var("LOCALAPPDATA")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                (os_platform == "windows").then(|| format!(r"{}\AppData\Local", known.home))
            }),
        known,
    }
}

fn split_validated_segments(input: &str) -> Result<Vec<String>, String> {
    if input.contains('\0') {
        return Err("INVALID_PATH: NUL byte in path segment is forbidden".into());
    }
    let mut out = Vec::new();
    for seg in input.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("PATH_TRAVERSAL_FORBIDDEN: path traversal ('..') is forbidden".into());
        }
        if seg.contains(':') {
            return Err(
                "INVALID_PATH: ':' in path segment (NTFS ADS / drive escape) is forbidden".into(),
            );
        }
        out.push(seg.to_owned());
    }
    Ok(out)
}

fn split_win_drive_or_validated_segments(input: &str) -> Result<Vec<String>, String> {
    if input.contains('\0') {
        return Err("INVALID_PATH: NUL byte in path segment is forbidden".into());
    }
    let cand = if let Some(after_slash) = input.strip_prefix('/')
        && after_slash.len() >= 2
        && after_slash.as_bytes()[0].is_ascii_alphabetic()
        && after_slash.as_bytes()[1] == b':'
        && (after_slash.len() == 2 || matches!(after_slash.as_bytes()[2], b'/' | b'\\'))
    {
        after_slash
    } else {
        input
    };
    if cand.len() >= 2
        && cand.as_bytes()[0].is_ascii_alphabetic()
        && cand.as_bytes()[1] == b':'
        && (cand.len() == 2 || matches!(cand.as_bytes()[2], b'/' | b'\\'))
    {
        let mut out = vec![cand[..2].to_ascii_uppercase()];
        out.extend(split_validated_segments(&cand[2..])?);
        return Ok(out);
    }
    split_validated_segments(input)
}

fn normalize_host_path_key_and_depth(p: &Path, case_insensitive: bool) -> (String, usize) {
    let raw = p.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\")
        .or_else(|| raw.strip_prefix("//?/"))
        .unwrap_or(&raw);
    let unified = stripped.replace('\\', "/");
    let cand = if let Some(after_slash) = unified.strip_prefix('/')
        && after_slash.len() >= 2
        && after_slash.as_bytes()[0].is_ascii_alphabetic()
        && after_slash.as_bytes()[1] == b':'
        && (after_slash.len() == 2 || after_slash.as_bytes()[2] == b'/')
    {
        after_slash
    } else {
        unified.as_str()
    };
    let (drive, rest, has_unix_root) = if cand.len() >= 2
        && cand.as_bytes()[0].is_ascii_alphabetic()
        && cand.as_bytes()[1] == b':'
        && (cand.len() == 2 || cand.as_bytes()[2] == b'/')
    {
        (Some(cand[..2].to_ascii_lowercase()), &cand[2..], false)
    } else {
        (None, cand, cand.starts_with('/'))
    };
    let fold = case_insensitive || drive.is_some();
    let mut segs: Vec<String> = Vec::new();
    for seg in rest.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            segs.pop();
            continue;
        }
        segs.push(if fold {
            seg.to_ascii_lowercase()
        } else {
            seg.to_owned()
        });
    }
    let depth = segs.len();
    let key = if let Some(drv) = drive {
        if segs.is_empty() {
            drv
        } else {
            format!("{drv}/{}", segs.join("/"))
        }
    } else if has_unix_root {
        if segs.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", segs.join("/"))
        }
    } else {
        segs.join("/")
    };
    (key, depth)
}

fn host_path_key_eq_or_descendant(child_key: &str, root_key: &str) -> bool {
    if root_key.is_empty() {
        return false;
    }
    if child_key == root_key {
        return true;
    }
    if root_key == "/" {
        return child_key.starts_with('/');
    }
    child_key
        .strip_prefix(root_key)
        .is_some_and(|rest| rest.starts_with('/'))
}

fn host_canonical_non_following(p: &Path) -> Option<PathBuf> {
    let is_sym = fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);
    if !is_sym
        && let Ok(c) = fs::canonicalize(p)
    {
        return Some(c);
    }
    let parent = p.parent()?;
    let name = p.file_name()?;
    fs::canonicalize(parent).ok().map(|cp| cp.join(name))
}

fn host_path_touches_data_dir(
    target: &Path,
    host_data_dir: &Path,
    carveout: Option<&Path>,
    block_ancestors: bool,
) -> bool {
    let ci = cfg!(any(target_os = "windows", target_os = "macos"));
    let mut non_following_keys = vec![normalize_host_path_key_and_depth(target, ci).0];
    if let Some(cnf) = host_canonical_non_following(target) {
        non_following_keys.push(normalize_host_path_key_and_depth(&cnf, ci).0);
    }
    let followed_key = fs::canonicalize(target)
        .ok()
        .map(|cf| normalize_host_path_key_and_depth(&cf, ci).0);

    let mut data_keys = vec![normalize_host_path_key_and_depth(host_data_dir, ci).0];
    if let Ok(cd) = fs::canonicalize(host_data_dir) {
        data_keys.push(normalize_host_path_key_and_depth(&cd, ci).0);
    }

    let mut carve_keys = Vec::new();
    if let Some(cv) = carveout {
        carve_keys.push(normalize_host_path_key_and_depth(cv, ci).0);
        if let Ok(ccv) = fs::canonicalize(cv) {
            carve_keys.push(normalize_host_path_key_and_depth(&ccv, ci).0);
        }
    }

    for tk in &non_following_keys {
        if !carve_keys.is_empty()
            && carve_keys
                .iter()
                .any(|ck| host_path_key_eq_or_descendant(tk, ck))
        {
            continue;
        }
        for dk in &data_keys {
            if host_path_key_eq_or_descendant(tk, dk)
                || (block_ancestors && host_path_key_eq_or_descendant(dk, tk))
            {
                return true;
            }
        }
    }
    if let Some(ref fk) = followed_key
        && (carve_keys.is_empty()
            || !carve_keys
                .iter()
                .any(|ck| host_path_key_eq_or_descendant(fk, ck)))
    {
        for dk in &data_keys {
            if host_path_key_eq_or_descendant(fk, dk) {
                return true;
            }
        }
    }
    false
}

fn collect_user_home_allowed_roots(env: &HostPathEnv, ci: bool) -> Vec<PathBuf> {
    let mut allowed_roots: Vec<PathBuf> = Vec::with_capacity(4);
    let mut allowed_keys: Vec<String> = Vec::with_capacity(4);
    for cand in [
        Some(env.known.home.as_str()),
        Some(env.known.desktop.as_str()),
        Some(env.known.downloads.as_str()),
        env.known.documents.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let trimmed = cand.trim();
        if trimmed.is_empty() {
            continue;
        }
        let pb = PathBuf::from(trimmed);
        let (key, _) = normalize_host_path_key_and_depth(&pb, ci);
        if allowed_keys
            .iter()
            .any(|existing| host_path_key_eq_or_descendant(&key, existing))
        {
            continue;
        }
        allowed_keys.push(key);
        allowed_roots.push(pb);
    }
    allowed_roots
}

fn verify_canonical_ancestor_within_roots(
    fs_path: &Path,
    allowed_roots: &[PathBuf],
    host_data_dir: Option<&Path>,
    carveout: Option<&Path>,
) -> Result<(), String> {
    let mut cur_opt = Some(fs_path);
    let mut found_existing: Option<&Path> = None;
    while let Some(cur) = cur_opt {
        if !cur.as_os_str().is_empty() && fs::symlink_metadata(cur).is_ok() {
            found_existing = Some(cur);
            break;
        }
        cur_opt = cur.parent();
    }
    let cur = found_existing.ok_or_else(|| {
        "FILESYSTEM_SCOPE_DENIED: no existing ancestor directory found".to_owned()
    })?;
    let canon_cur = fs::canonicalize(cur).map_err(|e| {
        format!("FILESYSTEM_SCOPE_DENIED: canonicalization of ancestor failed: {e}")
    })?;
    let canon_prospective = match fs_path.strip_prefix(cur) {
        Ok(rel) if !rel.as_os_str().is_empty() => canon_cur.join(rel),
        _ => canon_cur.clone(),
    };

    if !allowed_roots.is_empty() {
        let canon_roots: Vec<PathBuf> = allowed_roots
            .iter()
            .filter_map(|r| fs::canonicalize(r).ok())
            .collect();
        if canon_roots.is_empty() {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: allowed filesystem_scope roots cannot be canonicalized"
                    .to_owned(),
            );
        }
        let ok = canon_roots
            .iter()
            .any(|cr| canon_cur.starts_with(cr) && canon_prospective.starts_with(cr));
        if !ok {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: canonical ancestor escapes allowed filesystem_scope"
                    .to_owned(),
            );
        }
    }

    if let Some(hdd) = host_data_dir
        && (host_path_touches_data_dir(fs_path, hdd, carveout, false)
            || host_path_touches_data_dir(&canon_cur, hdd, carveout, false)
            || host_path_touches_data_dir(&canon_prospective, hdd, carveout, false))
    {
        return Err(
            "FILESYSTEM_SCOPE_DENIED: access to host security data directory is forbidden"
                .to_owned(),
        );
    }
    Ok(())
}

fn ensure_safe_delete_target(
    fs_path: &Path,
    known: &KnownUserPaths,
    shared_storage_root: &Path,
    host_data_dir: &Path,
    carveout: Option<&Path>,
) -> Result<(), String> {
    if fs_path.as_os_str().is_empty() || fs_path.parent().is_none() {
        return Err("DELETE_PROTECTED_PATH: refusing to delete filesystem root".to_owned());
    }
    let ci = cfg!(any(target_os = "windows", target_os = "macos"));
    let (norm_key, depth) = normalize_host_path_key_and_depth(fs_path, ci);
    let (lower_key, _) = normalize_host_path_key_and_depth(fs_path, true);
    let normal_comp_count = fs_path
        .components()
        .filter(|c| matches!(c, std::path::Component::Normal(_)))
        .count();
    if depth < 2 || (!lower_key.contains(':') && normal_comp_count < 2) {
        return Err(format!(
            "DELETE_PROTECTED_PATH: refusing to delete top-level root path '{}'",
            fs_path.display()
        ));
    }

    const PROTECTED_SYSTEM_KEYS: &[&str] = &[
        "/",
        "/users",
        "/home",
        "/volumes",
        "/var",
        "/private/var",
        "/etc",
        "/private/etc",
        "/tmp",
        "/private/tmp",
        "/system",
        "/root",
        "c:",
        "c:/users",
        "c:/windows",
        "c:/program files",
        "c:/program files (x86)",
        "c:/programdata",
    ];
    let is_protected_sys_key = |k_lower: &str| -> bool {
        if PROTECTED_SYSTEM_KEYS.contains(&k_lower) {
            return true;
        }
        if k_lower.len() >= 2
            && k_lower.as_bytes()[0].is_ascii_alphabetic()
            && k_lower.as_bytes()[1] == b':'
        {
            let after_drv = &k_lower[2..];
            if matches!(
                after_drv,
                ""
                    | "/users"
                    | "/windows"
                    | "/program files"
                    | "/program files (x86)"
                    | "/programdata"
            ) {
                return true;
            }
        }
        false
    };
    if is_protected_sys_key(&lower_key) {
        return Err(format!(
            "DELETE_PROTECTED_PATH: refusing to delete protected system root '{}'",
            fs_path.display()
        ));
    }

    let mut cand_keys = vec![norm_key];
    if let Some(cnf) = host_canonical_non_following(fs_path) {
        let (ck, cdepth) = normalize_host_path_key_and_depth(&cnf, ci);
        let (clower, _) = normalize_host_path_key_and_depth(&cnf, true);
        if cdepth < 2 || is_protected_sys_key(&clower) {
            return Err(format!(
                "DELETE_PROTECTED_PATH: canonical target '{}' is a protected system root",
                cnf.display()
            ));
        }
        cand_keys.push(ck);
    }

    let mut protected_roots: Vec<PathBuf> = vec![
        PathBuf::from(&known.home),
        PathBuf::from(&known.desktop),
        PathBuf::from(&known.downloads),
        PathBuf::from(&known.temp),
        std::env::temp_dir(),
        shared_storage_root.to_path_buf(),
    ];
    if let Some(ref docs) = known.documents {
        protected_roots.push(PathBuf::from(docs));
    }
    if let Some(cv) = carveout {
        protected_roots.push(cv.to_path_buf());
    }
    for pr in &protected_roots {
        if pr.as_os_str().is_empty() {
            continue;
        }
        let (pk, _) = normalize_host_path_key_and_depth(pr, ci);
        if cand_keys.iter().any(|ck| ck == &pk) {
            return Err(format!(
                "DELETE_PROTECTED_PATH: refusing to delete protected user/app root '{}'",
                fs_path.display()
            ));
        }
        if let Ok(cpr) = fs::canonicalize(pr) {
            let (cpk, _) = normalize_host_path_key_and_depth(&cpr, ci);
            if cand_keys.iter().any(|ck| ck == &cpk) {
                return Err(format!(
                    "DELETE_PROTECTED_PATH: refusing to delete protected root '{}'",
                    fs_path.display()
                ));
            }
        }
    }

    if host_path_touches_data_dir(fs_path, host_data_dir, carveout, true) {
        return Err(
            "DELETE_PROTECTED_PATH: refusing to delete host_data_dir or its ancestors/contents"
                .to_owned(),
        );
    }
    Ok(())
}

fn is_temp_virtual_or_env_prefix(s: &str) -> bool {
    let at_cand = s.strip_prefix('/').unwrap_or(s);
    if let Some(after_at) = at_cand.strip_prefix('@') {
        let sp = after_at.find(['/', '\\']).unwrap_or(after_at.len());
        let tag = after_at[..sp].to_ascii_lowercase();
        if matches!(tag.as_str(), "temp" | "tmp") {
            return true;
        }
    }
    if let Some(after_pct) = s.strip_prefix('%')
        && let Some(end_pct) = after_pct.find('%')
    {
        let var = after_pct[..end_pct].to_ascii_uppercase();
        let rest = &after_pct[end_pct + 1..];
        if (rest.is_empty() || rest.starts_with(['/', '\\']))
            && matches!(var.as_str(), "TEMP" | "TMP")
        {
            return true;
        }
    }
    if let Some(after_dollar) = s.strip_prefix('$') {
        let parsed = if let Some(braced) = after_dollar.strip_prefix('{') {
            braced.find('}').map(|eb| (&braced[..eb], &braced[eb + 1..]))
        } else {
            let sp = after_dollar.find(['/', '\\']).unwrap_or(after_dollar.len());
            Some((&after_dollar[..sp], &after_dollar[sp..]))
        };
        if let Some((expr, rest)) = parsed
            && (rest.is_empty() || rest.starts_with(['/', '\\']))
        {
            let norm = expr
                .strip_prefix("env:")
                .or_else(|| expr.strip_prefix("ENV:"))
                .unwrap_or(expr)
                .to_ascii_uppercase();
            if matches!(norm.as_str(), "TEMP" | "TMP" | "TMPDIR") {
                return true;
            }
        }
    }
    false
}

fn expand_virtual_or_env_prefix(s: &str, env: &HostPathEnv) -> Option<(String, String)> {
    let docs_dir = || {
        env.known
            .documents
            .clone()
            .unwrap_or_else(|| format!("{}/Documents", env.known.home))
    };
    let appdata_dir = || {
        env.appdata
            .clone()
            .unwrap_or_else(|| format!(r"{}\AppData\Roaming", env.known.home))
    };
    let local_appdata_dir = || {
        env.local_appdata
            .clone()
            .unwrap_or_else(|| format!(r"{}\AppData\Local", env.known.home))
    };

    // 1. `@home`, `@desktop`, `@downloads`, `@documents`, `@temp` (with optional leading `/`)
    let at_candidate = s.strip_prefix('/').unwrap_or(s);
    if let Some(after_at) = at_candidate.strip_prefix('@') {
        let split_pos = after_at.find(['/', '\\']).unwrap_or(after_at.len());
        let tag = after_at[..split_pos].to_ascii_lowercase();
        let tail = after_at[split_pos..].trim_start_matches(['/', '\\']);
        let base = match tag.as_str() {
            "home" => Some(env.known.home.clone()),
            "desktop" => Some(env.known.desktop.clone()),
            "downloads" | "download" => Some(env.known.downloads.clone()),
            "documents" | "docs" => Some(docs_dir()),
            "temp" | "tmp" => Some(env.known.temp.clone()),
            _ => None,
        };
        if let Some(b) = base {
            return Some((b, tail.to_owned()));
        }
    }

    // 2. `~`, `~/...`, `~\...` (mapping `~/Desktop`, `~/Downloads`, `~/Documents` via `KnownUserPaths`)
    if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
        let tail = s[1..].trim_start_matches(['/', '\\']);
        if !tail.is_empty() {
            let split_pos = tail.find(['/', '\\']).unwrap_or(tail.len());
            let first = &tail[..split_pos];
            let rest = tail[split_pos..].trim_start_matches(['/', '\\']);
            if first.eq_ignore_ascii_case("desktop")
                && (env.os_platform == "windows" || first == "Desktop")
            {
                return Some((env.known.desktop.clone(), rest.to_owned()));
            }
            if first.eq_ignore_ascii_case("downloads")
                && (env.os_platform == "windows" || first == "Downloads")
            {
                return Some((env.known.downloads.clone(), rest.to_owned()));
            }
            if first.eq_ignore_ascii_case("documents")
                && (env.os_platform == "windows" || first == "Documents")
            {
                return Some((docs_dir(), rest.to_owned()));
            }
        }
        return Some((env.known.home.clone(), tail.to_owned()));
    }

    // 3. `%VAR%` Windows environment syntax (`%USERPROFILE%`, `%TEMP%`, `%TMP%`, `%APPDATA%`, `%LOCALAPPDATA%`)
    if let Some(after_pct) = s.strip_prefix('%')
        && let Some(end_pct) = after_pct.find('%')
    {
        let var_name = after_pct[..end_pct].to_ascii_uppercase();
        let rest_raw = &after_pct[end_pct + 1..];
        if rest_raw.is_empty() || rest_raw.starts_with(['/', '\\']) {
            let tail = rest_raw.trim_start_matches(['/', '\\']);
            let base = match var_name.as_str() {
                "USERPROFILE" | "HOME" => {
                    // Support redirected KnownFolders when `%USERPROFILE%\Downloads` or `\Desktop` is used
                    if env.os_platform == "windows" && !tail.is_empty() {
                        let sp = tail.find(['/', '\\']).unwrap_or(tail.len());
                        let first = &tail[..sp];
                        let sub_tail = tail[sp..].trim_start_matches(['/', '\\']);
                        if first.eq_ignore_ascii_case("desktop") {
                            return Some((env.known.desktop.clone(), sub_tail.to_owned()));
                        }
                        if first.eq_ignore_ascii_case("downloads") {
                            return Some((env.known.downloads.clone(), sub_tail.to_owned()));
                        }
                        if first.eq_ignore_ascii_case("documents") {
                            return Some((docs_dir(), sub_tail.to_owned()));
                        }
                    }
                    Some(env.known.home.clone())
                }
                "TEMP" | "TMP" => Some(env.known.temp.clone()),
                "APPDATA" => Some(appdata_dir()),
                "LOCALAPPDATA" => Some(local_appdata_dir()),
                _ => None,
            };
            if let Some(b) = base {
                return Some((b, tail.to_owned()));
            }
        }
    }

    // 4. `$HOME`, `${HOME}`, `$TMPDIR`, `$env:USERPROFILE`, `${env:USERPROFILE}`, `$env:TEMP`
    if let Some(after_dollar) = s.strip_prefix('$') {
        let (var_expr, rest_raw) = if let Some(braced) = after_dollar.strip_prefix('{') {
            let end_b = braced.find('}')?;
            (&braced[..end_b], &braced[end_b + 1..])
        } else {
            let sp = after_dollar.find(['/', '\\']).unwrap_or(after_dollar.len());
            (&after_dollar[..sp], &after_dollar[sp..])
        };
        if rest_raw.is_empty() || rest_raw.starts_with(['/', '\\']) {
            let tail = rest_raw.trim_start_matches(['/', '\\']);
            let norm = var_expr
                .strip_prefix("env:")
                .or_else(|| var_expr.strip_prefix("ENV:"))
                .unwrap_or(var_expr)
                .to_ascii_uppercase();
            let base = match norm.as_str() {
                "HOME" | "USERPROFILE" => Some(env.known.home.clone()),
                "TEMP" | "TMP" | "TMPDIR" => Some(env.known.temp.clone()),
                "APPDATA" => Some(appdata_dir()),
                "LOCALAPPDATA" => Some(local_appdata_dir()),
                _ => None,
            };
            if let Some(b) = base {
                return Some((b, tail.to_owned()));
            }
        }
    }

    None
}

fn is_win_drive_segment(seg: &str) -> bool {
    seg.len() == 2 && seg.as_bytes()[0].is_ascii_alphabetic() && seg.as_bytes()[1] == b':'
}

fn resolve_scoped_host_file_path_with_env(
    env: &HostPathEnv,
    fallback_root: &Path,
    scope: &str,
    host_data_dir: Option<&Path>,
    carveout: Option<&Path>,
    for_leaf_delete: bool,
    raw_path: Option<&str>,
) -> Result<(PathBuf, String, Option<String>), String> {
    let raw_untrimmed = raw_path.unwrap_or("");
    if raw_untrimmed.contains('\0') {
        return Err("INVALID_PATH: NUL byte in path is forbidden".into());
    }
    let mut trimmed = raw_untrimmed.trim();
    if let Some(stripped) = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
    {
        trimmed = stripped;
    }

    let effective_scope = normalize_host_filesystem_scope(scope, &env.os_platform);
    if matches!(trimmed, "@drives" | "/@drives") && effective_scope != "full_filesystem" {
        return Err("FILESYSTEM_SCOPE_DENIED: @drives requires full_filesystem scope".into());
    }

    // 1. Strict `sandbox_shared` confinement (mobile iOS/Android & sandboxed desktop hosts):
    // NEVER expand `@home`, `~`, `$HOME`, `%USERPROFILE%`, or `@temp` outside `fallback_root`!
    if effective_scope == "sandbox_shared" {
        if is_temp_virtual_or_env_prefix(trimmed)
            || trimmed == "~"
            || trimmed.starts_with("~/")
            || trimmed.starts_with("~\\")
            || trimmed.starts_with('$')
            || trimmed.starts_with('%')
        {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: virtual/env prefix outside sandbox_shared is forbidden"
                    .into(),
            );
        }
        let mut mapped_sub: Option<String> = None;
        let at_cand = trimmed.strip_prefix('/').unwrap_or(trimmed);
        if let Some(after_at) = at_cand.strip_prefix('@') {
            let sp = after_at.find(['/', '\\']).unwrap_or(after_at.len());
            let tag = after_at[..sp].to_ascii_lowercase();
            let tail = after_at[sp..].trim_start_matches(['/', '\\']);
            match tag.as_str() {
                "downloads" | "download" => {
                    mapped_sub = Some(if tail.is_empty() {
                        "Download".to_owned()
                    } else {
                        format!("Download/{tail}")
                    });
                }
                "documents" | "docs" => {
                    mapped_sub = Some(if tail.is_empty() {
                        "Documents".to_owned()
                    } else {
                        format!("Documents/{tail}")
                    });
                }
                _ => {
                    return Err(
                        "FILESYSTEM_SCOPE_DENIED: virtual prefix is outside sandbox_shared".into(),
                    );
                }
            }
        }

        let fb_str = fallback_root.to_string_lossy();
        let fb_trimmed = fb_str.trim_end_matches(['/', '\\']);
        let rel_source: &str = if let Some(ref sub) = mapped_sub {
            sub.as_str()
        } else if !fb_trimmed.is_empty()
            && let Some(after_fb) = trimmed.strip_prefix(fb_trimmed)
            && (after_fb.is_empty() || after_fb.starts_with(['/', '\\']))
        {
            after_fb
        } else if env.os_platform == "android"
            && let Some(after_em) = trimmed
                .strip_prefix("/storage/emulated/0")
                .or_else(|| trimmed.strip_prefix("/sdcard"))
            && (after_em.is_empty() || after_em.starts_with(['/', '\\']))
        {
            after_em
        } else {
            trimmed
        };

        let parts = split_validated_segments(rel_source)?;
        if mapped_sub.is_none()
            && rel_source == trimmed
            && trimmed.starts_with('/')
            && let Some(first) = parts.first()
        {
            const SANDBOX_FORBIDDEN_UNIX_ROOTS: &[&str] = &[
                "Users", "home", "root", "tmp", "private", "var", "opt", "etc", "Volumes", "usr",
                "srv", "mnt", "media", "run", "proc", "sys", "dev", "System", "Library", "data",
            ];
            if SANDBOX_FORBIDDEN_UNIX_ROOTS.contains(&first.as_str())
                && !fallback_root.join(first).exists()
            {
                return Err(
                    "FILESYSTEM_SCOPE_DENIED: system path outside sandbox_shared is forbidden"
                        .into(),
                );
            }
        }

        let mut fs_path = fallback_root.to_path_buf();
        for seg in &parts {
            fs_path.push(seg);
        }

        let allowed_roots = [fallback_root.to_path_buf()];
        let check_target = if for_leaf_delete
            && fs::symlink_metadata(&fs_path).is_ok_and(|m| m.file_type().is_symlink())
        {
            if let Some(hdd) = host_data_dir
                && host_path_touches_data_dir(&fs_path, hdd, carveout, false)
            {
                return Err(
                    "FILESYSTEM_SCOPE_DENIED: access to host security data directory is forbidden"
                        .into(),
                );
            }
            fs_path.parent().unwrap_or(&fs_path)
        } else {
            fs_path.as_path()
        };
        verify_canonical_ancestor_within_roots(check_target, &allowed_roots, host_data_dir, carveout)?;

        let display = if parts.is_empty() {
            "/".to_owned()
        } else {
            format!("/{}", parts.join("/"))
        };
        let parent = if parts.is_empty() {
            None
        } else if parts.len() == 1 {
            Some("/".to_owned())
        } else {
            Some(format!("/{}", parts[..parts.len() - 1].join("/")))
        };
        return Ok((fs_path, display, parent));
    }

    // 2. Strict `user_home` confinement: block `@temp`, `/tmp`, `@drives`, `UNIX_SYSTEM_ROOTS`,
    // other drives/users, parent-symlink escapes, and `host_data_dir`!
    if effective_scope == "user_home" {
        if is_temp_virtual_or_env_prefix(trimmed) {
            return Err("FILESYSTEM_SCOPE_DENIED: @temp is outside user_home scope".into());
        }
        let (fs_path, display, mut parent) =
            resolve_host_file_path_with_env(env, fallback_root, raw_path, false)?;
        let ci = matches!(env.os_platform.as_str(), "windows" | "macos")
            || cfg!(any(target_os = "windows", target_os = "macos"));
        let allowed_roots = collect_user_home_allowed_roots(env, ci);
        let (fs_key, _) = normalize_host_path_key_and_depth(&fs_path, ci);
        let syntactically_allowed = allowed_roots.iter().any(|r| {
            let (rk, _) = normalize_host_path_key_and_depth(r, ci);
            host_path_key_eq_or_descendant(&fs_key, &rk)
        });
        if !syntactically_allowed {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: path is outside user_home allowed directories".into(),
            );
        }
        if env.os_platform == "windows" {
            let clean_home = env.known.home.strip_prefix(r"\\?\").unwrap_or(&env.known.home);
            let (home_key, _) = normalize_host_path_key_and_depth(Path::new(clean_home), true);
            if fs_key == home_key {
                parent = None;
            }
        }

        let check_target = if for_leaf_delete
            && fs::symlink_metadata(&fs_path).is_ok_and(|m| m.file_type().is_symlink())
        {
            if let Some(hdd) = host_data_dir
                && host_path_touches_data_dir(&fs_path, hdd, carveout, false)
            {
                return Err(
                    "FILESYSTEM_SCOPE_DENIED: access to host security data directory is forbidden"
                        .into(),
                );
            }
            fs_path.parent().unwrap_or(&fs_path)
        } else {
            fs_path.as_path()
        };
        verify_canonical_ancestor_within_roots(check_target, &allowed_roots, host_data_dir, carveout)?;
        return Ok((fs_path, display, parent));
    }

    // 3. `full_filesystem`: full host paths allowed, while STILL strictly blocking `host_data_dir`!
    let (fs_path, display, parent) =
        resolve_host_file_path_with_env(env, fallback_root, raw_path, true)?;
    let check_target = if for_leaf_delete
        && fs::symlink_metadata(&fs_path).is_ok_and(|m| m.file_type().is_symlink())
    {
        if let Some(hdd) = host_data_dir
            && host_path_touches_data_dir(&fs_path, hdd, None, false)
        {
            return Err(
                "FILESYSTEM_SCOPE_DENIED: access to host security data directory is forbidden"
                    .into(),
            );
        }
        fs_path.parent().unwrap_or(&fs_path)
    } else {
        fs_path.as_path()
    };
    verify_canonical_ancestor_within_roots(check_target, &[], host_data_dir, None)?;
    Ok((fs_path, display, parent))
}

fn posix_display_and_parent(segs: &[String]) -> (String, Option<String>) {
    if segs.is_empty() {
        ("/".to_owned(), None)
    } else if segs.len() == 1 {
        (format!("/{}", segs[0]), Some("/".to_owned()))
    } else {
        (
            format!("/{}", segs.join("/")),
            Some(format!("/{}", segs[..segs.len() - 1].join("/"))),
        )
    }
}

fn resolve_host_file_path_with_env(
    env: &HostPathEnv,
    fallback_root: &Path,
    raw_path: Option<&str>,
    full_filesystem: bool,
) -> Result<(PathBuf, String, Option<String>), String> {
    let raw_untrimmed = raw_path.unwrap_or("");
    if raw_untrimmed.contains('\0') {
        return Err("INVALID_PATH: NUL byte in path is forbidden".into());
    }
    let mut trimmed = raw_untrimmed.trim();
    if let Some(stripped) = trimmed
        .strip_prefix(r"\\?\")
        .or_else(|| trimmed.strip_prefix("//?/"))
    {
        trimmed = stripped;
    }

    // 1. Windows Desktop Host (`C:\...`, `/C:/...`, `~`, `~/Desktop`, `%USERPROFILE%\Downloads`, `@desktop`)
    if env.os_platform == "windows" {
        let mut full_segs: Vec<String> = if let Some((base, rel)) =
            expand_virtual_or_env_prefix(trimmed, env)
        {
            let clean_base = base.strip_prefix(r"\\?\").unwrap_or(&base);
            let mut b = split_win_drive_or_validated_segments(clean_base)?;
            b.extend(split_validated_segments(&rel)?);
            b
        } else {
            let raw_segs = split_win_drive_or_validated_segments(trimmed)?;
            if raw_segs.is_empty() {
                let clean_home = env
                    .known
                    .home
                    .strip_prefix(r"\\?\")
                    .unwrap_or(&env.known.home);
                split_win_drive_or_validated_segments(clean_home)?
            } else if is_win_drive_segment(&raw_segs[0]) {
                raw_segs
            } else {
                // Relative or UI `/Desktop` / `/Downloads/KuKuShare` path: route KnownFolders so
                // redirected `E:\Users\Alice\Desktop` or `D:\Downloads` works automatically!
                let first_lower = raw_segs[0].to_ascii_lowercase();
                let (mapped_base, skip) = match first_lower.as_str() {
                    "desktop" => (env.known.desktop.as_str(), 1usize),
                    "downloads" => (env.known.downloads.as_str(), 1usize),
                    "documents" => (
                        env.known
                            .documents
                            .as_deref()
                            .unwrap_or(env.known.home.as_str()),
                        1usize,
                    ),
                    _ => (env.known.home.as_str(), 0usize),
                };
                let clean_base = mapped_base.strip_prefix(r"\\?\").unwrap_or(mapped_base);
                let mut b = split_win_drive_or_validated_segments(clean_base)?;
                b.extend_from_slice(&raw_segs[skip..]);
                b
            }
        };

        if full_segs.is_empty() || !is_win_drive_segment(&full_segs[0]) {
            full_segs.insert(0, "C:".to_owned());
        }
        let drive = full_segs[0].to_ascii_uppercase();
        let fs_str = if full_segs.len() == 1 {
            format!(r"{drive}\")
        } else {
            format!(r"{drive}\{}", full_segs[1..].join(r"\"))
        };
        let fs_path = PathBuf::from(fs_str);
        let display = if full_segs.len() == 1 {
            format!("/{drive}")
        } else {
            format!("/{}/{}", drive, full_segs[1..].join("/"))
        };
        let parent = if full_segs.len() == 1 {
            Some("/@drives".to_owned())
        } else if full_segs.len() == 2 {
            Some(format!("/{drive}"))
        } else {
            Some(format!(
                "/{}/{}",
                drive,
                full_segs[1..full_segs.len() - 1].join("/")
            ))
        };
        return Ok((fs_path, display, parent));
    }

    // 2. macOS & Linux Desktop Hosts (prevent `$HOME` double-prefixing on Unix absolute paths!)
    if matches!(env.os_platform.as_str(), "macos" | "linux") {
        let home_segs = split_validated_segments(&env.known.home)?;
        let home_fs = if home_segs.is_empty() {
            fallback_root.to_path_buf()
        } else {
            PathBuf::from(format!("/{}", home_segs.join("/")))
        };

        if full_filesystem && trimmed == "/" {
            return Ok((PathBuf::from("/"), "/".to_owned(), None));
        }

        if let Some((base, rel)) = expand_virtual_or_env_prefix(trimmed, env) {
            let mut abs_segs = split_validated_segments(&base)?;
            abs_segs.extend(split_validated_segments(&rel)?);
            let fs_path = if abs_segs.is_empty() {
                PathBuf::from("/")
            } else {
                PathBuf::from(format!("/{}", abs_segs.join("/")))
            };
            if full_filesystem {
                let (display, parent) = posix_display_and_parent(&abs_segs);
                return Ok((fs_path, display, parent));
            }
            if fs_path == home_fs {
                return Ok((fs_path, "/".to_owned(), None));
            }
            if let Ok(rel_to_home) = fs_path.strip_prefix(&home_fs) {
                let rel_parts: Vec<String> = rel_to_home
                    .iter()
                    .map(|c| c.to_string_lossy().into_owned())
                    .collect();
                let (display, parent) = posix_display_and_parent(&rel_parts);
                return Ok((fs_path, display, parent));
            }
            let (display, parent) = posix_display_and_parent(&abs_segs);
            return Ok((fs_path, display, parent));
        }

        let raw_segs = split_validated_segments(trimmed)?;
        if raw_segs.is_empty() {
            if full_filesystem {
                let (display, parent) = posix_display_and_parent(&home_segs);
                return Ok((home_fs, display, parent));
            }
            return Ok((home_fs, "/".to_owned(), None));
        }

        // Already prefixed with `$HOME` (e.g. `/Users/alice/Desktop/a.txt` or `/home/alice/foo`):
        // NEVER prepend `$HOME` a second time!
        if !home_segs.is_empty() && raw_segs.starts_with(&home_segs) {
            if full_filesystem {
                let fs_path = PathBuf::from(format!("/{}", raw_segs.join("/")));
                let (display, parent) = posix_display_and_parent(&raw_segs);
                return Ok((fs_path, display, parent));
            }
            let rel_parts = &raw_segs[home_segs.len()..];
            if rel_parts.is_empty() {
                return Ok((home_fs, "/".to_owned(), None));
            }
            let mut fs_path = home_fs;
            for seg in rel_parts {
                fs_path.push(seg);
            }
            let (display, parent) = posix_display_and_parent(rel_parts);
            return Ok((fs_path, display, parent));
        }

        // Explicit Unix root-hierarchy absolute path (`/tmp/...`, `/var/...`, `/Volumes/...`, `/opt/...`, `/etc/...`)
        const UNIX_SYSTEM_ROOTS: &[&str] = &[
            "Users", "home", "root", "tmp", "private", "var", "opt", "etc", "Volumes", "usr",
            "srv", "mnt", "media", "run", "nix", "snap", "Applications", "System", "Library",
            "bin", "sbin", "dev",
        ];
        let is_unix_root_abs = trimmed.starts_with('/')
            && (UNIX_SYSTEM_ROOTS.contains(&raw_segs[0].as_str())
                || (full_filesystem && Path::new("/").join(&raw_segs[0]).exists())
                || (!home_fs.join(&raw_segs[0]).exists()
                    && Path::new("/").join(&raw_segs[0]).exists()));
        if is_unix_root_abs {
            let fs_path = PathBuf::from(format!("/{}", raw_segs.join("/")));
            let (display, parent) = posix_display_and_parent(&raw_segs);
            return Ok((fs_path, display, parent));
        }

        // Home-relative path (`Desktop/a.txt` or File-Browser `/Desktop` / `/Downloads/KuKuShare`)
        let mut fs_path = home_fs;
        for seg in &raw_segs {
            fs_path.push(seg);
        }
        if full_filesystem {
            let mut full_segs = home_segs;
            full_segs.extend(raw_segs);
            let (display, parent) = posix_display_and_parent(&full_segs);
            return Ok((fs_path, display, parent));
        }
        let (display, parent) = posix_display_and_parent(&raw_segs);
        return Ok((fs_path, display, parent));
    }

    // 3. Mobile / Sandbox fallback (`android`, `ios`)
    if full_filesystem {
        let fb_segs = split_validated_segments(&fallback_root.to_string_lossy())?;
        if trimmed.is_empty() {
            let (display, parent) = posix_display_and_parent(&fb_segs);
            return Ok((fallback_root.to_path_buf(), display, parent));
        }
        if trimmed == "/" {
            return Ok((PathBuf::from("/"), "/".to_owned(), None));
        }
        if let Some((base, rel)) = expand_virtual_or_env_prefix(trimmed, env) {
            let mut abs_segs = split_validated_segments(&base)?;
            abs_segs.extend(split_validated_segments(&rel)?);
            let fs_path = if abs_segs.is_empty() {
                PathBuf::from("/")
            } else {
                PathBuf::from(format!("/{}", abs_segs.join("/")))
            };
            let (display, parent) = posix_display_and_parent(&abs_segs);
            return Ok((fs_path, display, parent));
        }
        let segs = split_validated_segments(trimmed)?;
        if segs.is_empty() {
            return Ok((PathBuf::from("/"), "/".to_owned(), None));
        }
        const ANDROID_ROOTS: &[&str] = &[
            "storage", "sdcard", "mnt", "data", "system", "vendor", "product", "apex", "proc",
            "sys", "dev", "etc", "tmp",
        ];
        if trimmed.starts_with('/')
            && (ANDROID_ROOTS.contains(&segs[0].as_str())
                || Path::new("/").join(&segs[0]).exists())
        {
            let fs_path = PathBuf::from(format!("/{}", segs.join("/")));
            let (display, parent) = posix_display_and_parent(&segs);
            return Ok((fs_path, display, parent));
        }
        let mut fs_path = fallback_root.to_path_buf();
        for seg in &segs {
            fs_path.push(seg);
        }
        let mut full_segs = fb_segs;
        full_segs.extend(segs);
        let (display, parent) = posix_display_and_parent(&full_segs);
        return Ok((fs_path, display, parent));
    }

    if let Some((base, rel)) = expand_virtual_or_env_prefix(trimmed, env) {
        let mut fs_path = PathBuf::from(base);
        let parts = split_validated_segments(&rel)?;
        for seg in &parts {
            fs_path.push(seg);
        }
        let (display, parent) = posix_display_and_parent(&parts);
        return Ok((fs_path, display, parent));
    }

    let rel_str = trimmed
        .strip_prefix("/storage/emulated/0")
        .or_else(|| trimmed.strip_prefix("/sdcard"))
        .unwrap_or(trimmed);
    let parts = split_validated_segments(rel_str)?;
    let mut fs_path = fallback_root.to_path_buf();
    for seg in &parts {
        fs_path.push(seg);
    }
    let (display, parent) = posix_display_and_parent(&parts);
    Ok((fs_path, display, parent))
}

fn initial_controller_activity_kind(
    is_desktop_host: bool,
    screen_capture_granted: bool,
) -> &'static str {
    if is_desktop_host && !screen_capture_granted {
        "terminal_only"
    } else {
        "stream_view"
    }
}

#[cfg(target_os = "macos")]
fn handle_macos_screen_capture_denied(path: &str) {
    desktop_host::request_screen_capture_tcc_once();
    if desktop_host::permission_status().screen_capture_granted {
        return;
    }
    static LAST_WARN_AT: std::sync::OnceLock<std::sync::Mutex<Option<std::time::Instant>>> =
        std::sync::OnceLock::new();
    let mu = LAST_WARN_AT.get_or_init(|| std::sync::Mutex::new(None));
    let should_emit = if let Ok(mut g) = mu.lock() {
        let now = std::time::Instant::now();
        if g.is_none_or(|prev| now.duration_since(prev) >= std::time::Duration::from_secs(30)) {
            *g = Some(now);
            true
        } else {
            false
        }
    } else {
        false
    };
    if should_emit {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "video.capture",
            &format!("macOS Screen Recording permission denied; video capture blocked ({path})"),
        );
    }
}

#[cfg(any(target_os = "macos", test))]
const fn should_report_macos_native_h264_ring_ready(
    is_desktop_host: bool,
    screen_capture_granted: bool,
    is_all_monitors: bool,
    latest_h264_seq: u32,
) -> bool {
    if !is_desktop_host || !screen_capture_granted {
        return false;
    }
    if is_all_monitors {
        latest_h264_seq > 0
    } else {
        true
    }
}

#[cfg(any(target_os = "android", test))]
const fn should_report_android_native_h264_ring_ready(
    android_capturing: bool,
    prefer_h264: bool,
    h264_encoder_active: bool,
    has_queued_h264: bool,
    has_latest_idr: bool,
) -> bool {
    android_capturing
        && ((prefer_h264 && h264_encoder_active) || has_queued_h264 || has_latest_idr)
}

fn build_missing_permissions_hint(
    os_platform: &str,
    screen_ok: bool,
    input_ok: bool,
) -> Option<String> {
    match os_platform {
        "macos" => match (!screen_ok, !input_ok) {
            (true, true) => Some(
                "macOS System Settings -> Privacy & Security: grant Screen Recording and Accessibility for GUI screen/input control (Remote Terminal & File Transfer remain available)".into(),
            ),
            (true, false) => Some(
                "macOS System Settings -> Privacy & Security: grant Screen Recording permission to capture and stream the display (Remote Terminal & File Transfer remain available)".into(),
            ),
            (false, true) => Some(
                "macOS System Settings -> Privacy & Security: grant Accessibility permission for remote mouse/keyboard control (Remote Terminal & File Transfer remain available)".into(),
            ),
            (false, false) => None,
        },
        "linux" if !screen_ok || !input_ok => {
            if crate::linux_service::is_linux_prelogin_service_mode() {
                let mut missing = Vec::new();
                if !screen_ok {
                    missing.push("pre-login Root DRM waiting for active display scanout / DPMS wake");
                }
                if !input_ok {
                    missing.push("pre-login /dev/uinput unavailable");
                }
                return Some(format!(
                    "Linux pre-login service: {} (Remote Terminal & File Transfer remain available)",
                    missing.join("; ")
                ));
            }
            let mut missing = Vec::new();
            if !screen_ok {
                missing.push("screen capture inactive (authorize Wayland xdg-desktop-portal PipeWire, use X11 libX11, or install the optional isolated systemd Root DRM service)");
            }
            if !input_ok {
                missing.push(
                    "GUI input unavailable (authorize Wayland xdg-desktop-portal RemoteDesktop, use X11 libXtst, or install the optional isolated systemd Root DRM service without adding user to input group)",
                );
            }
            Some(format!(
                "Linux desktop: {} (Remote Terminal & File Transfer remain available)",
                missing.join("; ")
            ))
        }
        "android" => match (!screen_ok, !input_ok) {
            (true, true) => Some(
                "Android: Screen Capture (MediaProjection) and Accessibility permission are inactive on the controlled phone. Open KuKu Remote (or tap its capture-restore notification) on the phone to re-authorize.".into(),
            ),
            (true, false) => Some(
                "Android: Screen Capture (MediaProjection) authorization was lost (common after screen lock on Android 14+/OEM ROMs). Tap the notification or open KuKu Remote on the phone to 1-tap re-authorize.".into(),
            ),
            (false, true) => Some(
                "Android: enable Accessibility permission for remote touch/input control on the controlled device".into(),
            ),
            (false, false) => None,
        },
        "ios" if !screen_ok => Some(
            "iOS Control Center -> Screen Recording: start KuKu Remote broadcast to stream screen frames".into(),
        ),
        _ if !screen_ok || !input_ok => {
            Some("OS screen capture or input permission not granted".into())
        }
        _ => None,
    }
}

/// Ensures all required OS permissions are granted before enabling local controlled host mode.
pub fn validate_host_permissions(
    os_platform: &str,
    screen_capture_granted: bool,
    input_control_granted: bool,
) -> Result<(), String> {
    let mut missing = Vec::new();
    match os_platform {
        "macos" => {
            if !screen_capture_granted {
                missing.push("屏幕录制权限");
            }
            if !input_control_granted {
                missing.push("辅助功能控键");
            }
        }
        "android" => {
            if !screen_capture_granted {
                missing.push("录屏权限");
            }
            if !input_control_granted {
                missing.push("无障碍触控");
            }
        }
        "ios" => {
            if !screen_capture_granted {
                missing.push("ReplayKit 屏幕共享权限");
            }
        }
        "linux" => {
            if !screen_capture_granted {
                missing.push("屏幕采集权限（Wayland xdg-desktop-portal PipeWire 授权、X11 libX11，或安装可选隔离系统级 Root DRM 守护服务）");
            }
            if !input_control_granted {
                missing.push(
                    "键鼠控制权限（Wayland xdg-desktop-portal RemoteDesktop 授权、X11 libxtst6，或安装可选隔离系统级 Root 守护服务，无需加入 input 组）",
                );
            }
        }
        _ => {}
    }
    if !missing.is_empty() {
        return Err(format!(
            "开启本机被控前请先完成授权：{}",
            missing.join("、")
        ));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
fn fallback_windows_system_power(is_reboot: bool) -> bool {
    use std::ffi::c_void;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, HANDLE};
    use windows::Win32::Security::{TOKEN_ADJUST_PRIVILEGES, TOKEN_QUERY};
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct WinPowerLuid {
        low_part: u32,
        high_part: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct WinPowerLuidAndAttributes {
        luid: WinPowerLuid,
        attributes: u32,
    }

    #[repr(C)]
    struct WinPowerTokenPrivileges {
        privilege_count: u32,
        privileges: [WinPowerLuidAndAttributes; 1],
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn LookupPrivilegeValueW(
            lp_system_name: *const u16,
            lp_name: *const u16,
            lp_luid: *mut WinPowerLuid,
        ) -> i32;
        fn AdjustTokenPrivileges(
            token_handle: *mut c_void,
            disable_all_privileges: i32,
            new_state: *const WinPowerTokenPrivileges,
            buffer_length: u32,
            previous_state: *mut c_void,
            return_length: *mut u32,
        ) -> i32;
        fn InitiateSystemShutdownExW(
            lp_machine_name: *const u16,
            lp_message: *const u16,
            dw_timeout: u32,
            b_force_apps_closed: i32,
            b_reboot_after_shutdown: i32,
            dw_reason: u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn ExitWindowsEx(u_flags: u32, dw_reason: u32) -> i32;
    }

    const SE_PRIVILEGE_ENABLED: u32 = 0x0000_0002;
    const SHTDN_REASON_FLAG_PLANNED: u32 = 0x8000_0000;
    const EWX_SHUTDOWN: u32 = 0x0000_0001;
    const EWX_REBOOT: u32 = 0x0000_0002;
    const EWX_POWEROFF: u32 = 0x0000_0008;
    const EWX_FORCEIFHUNG: u32 = 0x0000_0010;

    unsafe {
        let mut tok = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut tok,
        )
        .is_ok()
        {
            let priv_w: Vec<u16> = "SeShutdownPrivilege"
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let mut luid = WinPowerLuid::default();
            if LookupPrivilegeValueW(std::ptr::null(), priv_w.as_ptr(), &mut luid) != 0 {
                let tp = WinPowerTokenPrivileges {
                    privilege_count: 1,
                    privileges: [WinPowerLuidAndAttributes {
                        luid,
                        attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                let _ = AdjustTokenPrivileges(
                    tok.0,
                    0,
                    &tp,
                    std::mem::size_of::<WinPowerTokenPrivileges>() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                let priv_err = GetLastError().0;
                if priv_err != 0 {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.power",
                        &format!("[host.power] AdjustTokenPrivileges(SeShutdownPrivilege) error={priv_err}"),
                    );
                }
            }
            let _ = CloseHandle(tok);
        }

        if InitiateSystemShutdownExW(
            std::ptr::null(),
            std::ptr::null(),
            2,
            1,
            i32::from(is_reboot),
            SHTDN_REASON_FLAG_PLANNED,
        ) != 0
        {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "host.power",
                &format!(
                    "[host.power] InitiateSystemShutdownExW scheduled {}",
                    if is_reboot { "reboot" } else { "shutdown" }
                ),
            );
            return true;
        }
        let init_err = GetLastError().0;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "host.power",
            &format!("[host.power] InitiateSystemShutdownExW failed err={init_err}; trying ExitWindowsEx"),
        );

        let flags = if is_reboot {
            EWX_REBOOT | EWX_FORCEIFHUNG
        } else {
            EWX_SHUTDOWN | EWX_POWEROFF | EWX_FORCEIFHUNG
        };
        if ExitWindowsEx(flags, SHTDN_REASON_FLAG_PLANNED) != 0 {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "host.power",
                &format!(
                    "[host.power] ExitWindowsEx scheduled {}",
                    if is_reboot { "reboot" } else { "shutdown" }
                ),
            );
            return true;
        }
        let exit_err = GetLastError().0;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "host.power",
            &format!("[host.power] ExitWindowsEx failed err={exit_err}"),
        );
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuku_proto::{NavActionCode, VideoFrameCodec};
    use kuku_remote::KrpRemoteClient;
    #[cfg(feature = "cloud")]
    use kuku_remote::LIVE_H264_PACKET_MAGIC;

    use crate::TEST_CLOUD_LEASE_LOCK;

    fn temp_staging_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kuku-agent-host-test-{label}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[cfg(feature = "cloud")]
    fn install_signed_test_lease(user_id: &str, device_id: &str, os_platform: &str) {
        use ed25519_dalek::SigningKey;
        use kuku_proto::{CLOUD_LEASE_TTL_MS, DeviceMeshLease, EntitlementPolicy, hex_encode};

        let auth_secret = [42u8; 32];
        let auth_secret_hex = hex_encode(&auth_secret);
        let auth_pub_hex =
            hex_encode(&SigningKey::from_bytes(&auth_secret).verifying_key().to_bytes());
        kuku_remote::set_trusted_cloud_authority_pubkey(Some(&auth_pub_hex));

        let now_ms = now_epoch_ms();
        let mut lease = DeviceMeshLease {
            lease_id: format!("lease-{device_id}-{now_ms}"),
            user_id: user_id.to_owned(),
            email: "me@kukuvm.com".into(),
            device_id: device_id.to_owned(),
            node_kind: RemoteNodeKind::AndroidDevice,
            apk_flavor: None,
            display_name: "Test Controller".into(),
            os_platform: os_platform.to_owned(),
            public_key_hex: "00".repeat(32),
            policy: EntitlementPolicy::pioneer_free(),
            issued_at_ms: now_ms.saturating_sub(1_000),
            expires_at_ms: now_ms + CLOUD_LEASE_TTL_MS,
            signature_hex: String::new(),
        };
        lease.sign_with_secret_hex(&auth_secret_hex).unwrap();
        kuku_remote::set_active_cloud_lease(Some(lease));
    }

    #[test]
    fn physical_capabilities_reject_clone_and_root() {
        let backend = LocalAgentHostBackend::new(
            "agent-1".into(),
            "Test Phone".into(),
            "android".into(),
            temp_staging_dir("caps"),
            Some("user-own".into()),
        );
        let targets = backend.list_targets();
        assert_eq!(targets.len(), 1);
        let caps = &targets[0].capabilities;
        let android = caps.android.as_ref().expect("android caps");
        assert!(!android.supports_root_su);
        assert!(!android.supports_vm_lifecycle);
        assert!(!android.supports_amoled_blackout_keepawake);
        assert!(
            backend
                .clone_target("primary", None)
                .unwrap_err()
                .contains("clone_unsupported")
        );
    }

    #[test]
    fn desktop_host_exposes_display_targets_with_desktop_capabilities() {
        for (platform, expected_kind) in [
            ("macos", RemoteNodeKind::MacOsDesktop),
            ("windows", RemoteNodeKind::WindowsDesktop),
        ] {
            let backend = LocalAgentHostBackend::new(
                format!("desk-{platform}"),
                format!("My {platform} PC"),
                platform.into(),
                temp_staging_dir(platform),
                Some("owner-desktop".into()),
            );
            let targets = backend.list_targets();
            assert!(!targets.is_empty(), "{platform} host must expose at least one display");
            assert!(targets[0].id.starts_with("display-"));
            assert_eq!(targets[0].capabilities.node_kind, expected_kind);
            assert!(targets[0].capabilities.desktop.is_some());
            assert!(targets[0].capabilities.android.is_none());
            assert!(targets[0].capabilities.input.relative_mouse);
            assert!(targets[0].capabilities.input.hid_keyboard);
        }
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn android_host_streams_preencoded_h264_and_files_to_android_or_apple_controller() {
        let _lease_guard = TEST_CLOUD_LEASE_LOCK.lock().await;
        let backend = Arc::new(LocalAgentHostBackend::new(
            "android-phone-a".into(),
            "Xiaomi 15 Pro".into(),
            "android".into(),
            temp_staging_dir("h264-p2p"),
            Some("owner-42".into()),
        ));
        let port = backend.start_lan_listener(0);
        assert_ne!(port, 0);
        let st = backend.status_view();
        assert!(st.mobile_self_account_only);
        assert!(
            st.dynamic_token.is_none(),
            "official mobile hosts disable 5m dynamic tokens in favor of same-account DeviceMeshLease"
        );

        install_signed_test_lease("owner-42", "ctrl-ios-42", "ios");
        let cli = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "iPhone / Android Controller",
            "ios",
            None,
            None,
            Some("owner-42".into()),
        )
        .await
        .expect("same-account signed lease controller should connect to Android phone host");
        kuku_remote::set_active_cloud_lease(None);
        kuku_remote::set_trusted_cloud_authority_pubkey(None);

        // Push a synthetic hardware MediaCodec H.264 IDR access unit on the Android host
        let sample_idr = vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f, 0, 0, 0, 1, 0x65, 0x88, 0x99];
        backend.push_frame_h264(720, 1280, 0, true, Arc::new(sample_idr.clone()));

        cli.subscribe_stream_with_codecs(
            "primary",
            60,
            vec![VideoFrameCodec::H264AnnexB, VideoFrameCodec::ZlibRgb565],
        )
        .await
        .expect("subscribe with H264AnnexB");

        let mut received_pkt = Vec::new();
        for _ in 0..30 {
            let (pkt, _, _) = cli.frames.encode_next_h264_packet(0);
            if !pkt.is_empty() {
                received_pkt = pkt;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(received_pkt.len() == 20 + sample_idr.len());
        assert_eq!(
            u32::from_le_bytes([received_pkt[0], received_pkt[1], received_pkt[2], received_pkt[3]]),
            LIVE_H264_PACKET_MAGIC
        );
        assert_eq!(&received_pkt[20..], sample_idr.as_slice());

        // Verify remote file directory creation & listing work on the Android phone host
        cli.create_dir("primary", "/Docs").await.expect("create_dir");
        let listing = cli.list_files("primary", Some("/")).await.expect("list_files");
        assert!(listing.entries.iter().any(|e| e.name == "Docs" && e.is_dir));
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn krp_hello_enforces_same_account_and_emergency_stop_clears_blackout() {
        let _lease_guard = TEST_CLOUD_LEASE_LOCK.lock().await;
        kuku_remote::set_active_cloud_lease(None);
        let backend = Arc::new(LocalAgentHostBackend::new(
            "agent-2".into(),
            "Test Phone 2".into(),
            "android".into(),
            temp_staging_dir("krp"),
            Some("owner-123".into()),
        ));
        let port = backend.start_lan_listener(0);
        assert_ne!(port, 0);
        assert!(backend.status_view().mobile_self_account_only);

        // Cross-account caller on an official mobile host is immediately rejected without opening manual approval.
        let err = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "intruder",
            "macos",
            None,
            None,
            Some("other-999".into()),
        )
        .await
        .err()
        .expect("cross-account controller on mobile host must fail");
        assert!(
            err.contains("mobile_self_account_only"),
            "unexpected error: {err}"
        );
        assert!(backend.current_pending_approval_view().is_none());

        // Zero Server-Trust: forged same-account caller WITHOUT a signed Cloud DeviceMeshLease
        // is also rejected immediately on official mobile builds without opening manual approval.
        let unenrolled_err = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "forged-same-account",
            "macos",
            None,
            None,
            Some("owner-123".into()),
        )
        .await
        .err()
        .expect("unenrolled same-account caller without signed lease must not connect");
        assert!(
            unenrolled_err.contains("mobile_self_account_only"),
            "unexpected error: {unenrolled_err}"
        );
        assert!(backend.current_pending_approval_view().is_none());

        install_signed_test_lease("owner-123", "ctrl-mac-123", "macos");
        let ok_cli = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "owner-ctrl",
            "macos",
            None,
            None,
            Some("owner-123".into()),
        )
        .await
        .expect("same-account controller with signed DeviceMeshLease should connect");
        kuku_remote::set_active_cloud_lease(None);
        kuku_remote::set_trusted_cloud_authority_pubkey(None);
        assert_eq!(ok_cli.host_id, "agent-2");

        backend
            .set_blackout_keepawake("primary", true)
            .expect("blackout enables");
        assert!(backend.status_view().blackout_enabled);
        assert!(backend.latest_frame_seq("primary").is_some());

        ok_cli
            .set_clipboard("primary", "Phone-Clip-Sync")
            .await
            .expect("set_clipboard must succeed");
        assert_eq!(
            ok_cli.get_clipboard("primary").await.unwrap(),
            "Phone-Clip-Sync"
        );

        backend.emergency_stop("vol_down_double_press");
        let st = backend.status_view();
        assert!(st.shield_paused);
        assert!(!st.listening);
        assert!(!st.blackout_enabled);
        assert_eq!(st.emergency_revoked_count, 1);
        assert_eq!(
            st.last_disconnect_reason.as_deref(),
            Some("vol_down_double_press")
        );
        assert!(backend.latest_frame_seq("primary").is_none());
        assert!(
            backend
                .dispatch_input("primary", KrpInputPacket::NavAction(NavActionCode::Home))
                .is_err()
        );
    }

    #[test]
    fn yield_for_session_takeover_does_not_kick_or_pause_shield() {
        let scratch = std::env::temp_dir().join(format!("kuku-takeover-{}", std::process::id()));
        let backend = LocalAgentHostBackend::new(
            "desk-takeover".into(),
            "My Win".into(),
            "windows".into(),
            scratch.clone(),
            None,
        );
        backend.shield_paused.store(false, Ordering::SeqCst);
        backend.krp_port.store(17582, Ordering::SeqCst);
        backend.blackout_enabled.store(true, Ordering::SeqCst);
        if let Ok(mut list) = backend.active_controllers.write() {
            list.push(ActiveControllerSessionView {
                session_id: "sess-1".into(),
                client_device_id: None,
                client_name: "Controller".into(),
                client_platform: "windows".into(),
                peer_addr: "127.0.0.1:50000".into(),
                is_relay: false,
                is_lan: true,
                connected_at_ms: 1,
                last_activity_kind: "connected".into(),
                last_activity_detail: None,
                last_activity_at_ms: 1,
            });
        }

        backend.yield_for_session_takeover("user_session_takeover");

        assert_eq!(backend.session_kick_epoch.load(Ordering::SeqCst), 0);
        assert!(!backend.shield_paused.load(Ordering::SeqCst));
        assert_eq!(backend.emergency_revoked_count.load(Ordering::SeqCst), 0);
        assert_eq!(backend.krp_port.load(Ordering::SeqCst), 0);
        assert!(!backend.blackout_enabled.load(Ordering::SeqCst));
        assert!(backend.active_controllers.read().unwrap().is_empty());
        let _ = fs::remove_dir_all(&scratch);
    }

    #[test]
    fn local_agent_host_starts_paused_by_default_and_blocks_remote_start() {
        let backend = LocalAgentHostBackend::new(
            "desk-default-off".into(),
            "My Mac".into(),
            "macos".into(),
            temp_staging_dir("default-off"),
            Some("owner-1".into()),
        );
        let st = backend.status_view();
        assert!(st.shield_paused, "local host mode must be paused by default");
        assert!(!st.listening, "local host mode must not listen by default");
        assert_eq!(st.krp_port, 0);
        assert!(backend.start_target("display-0").is_err());
        assert!(backend.latest_frame_seq("display-0").is_none());
        assert!(
            backend
                .dispatch_input("display-0", KrpInputPacket::NavAction(NavActionCode::Back))
                .is_err()
        );
    }

    #[test]
    fn validate_host_permissions_requires_both_grants_before_enabling() {
        let err_both_mac = validate_host_permissions("macos", false, false).unwrap_err();
        assert!(err_both_mac.contains("屏幕录制权限"));
        assert!(err_both_mac.contains("辅助功能控键"));

        let err_screen_mac = validate_host_permissions("macos", false, true).unwrap_err();
        assert!(err_screen_mac.contains("屏幕录制权限"));
        assert!(!err_screen_mac.contains("辅助功能控键"));

        let err_input_mac = validate_host_permissions("macos", true, false).unwrap_err();
        assert!(!err_input_mac.contains("屏幕录制权限"));
        assert!(err_input_mac.contains("辅助功能控键"));

        assert!(validate_host_permissions("macos", true, true).is_ok());

        let err_android = validate_host_permissions("android", false, true).unwrap_err();
        assert!(err_android.contains("录屏权限"));
        assert!(validate_host_permissions("android", true, true).is_ok());

        assert!(validate_host_permissions("windows", true, true).is_ok());
    }

    #[tokio::test]
    async fn host_remembers_enabled_state_tracks_live_controller_activity_and_enforces_kick_cooldown() {
        kuku_remote::with_controller_identity_scope(
            kuku_remote::ControllerIdentityKeypair::generate_ephemeral(),
            async move {
                let root_dir = temp_staging_dir("persist-and-guard");
                let staging = root_dir.join("staging");
                let _ = fs::create_dir_all(&staging);
                let backend = Arc::new(LocalAgentHostBackend::new(
                    "desk-persist-1".into(),
                    "Studio Mac".into(),
                    "macos".into(),
                    staging.clone(),
                    Some("owner-guard".into()),
                ));
                assert!(!backend.should_auto_restore_hosting());

                let port = backend.start_lan_listener(0);
                assert_ne!(port, 0);
                backend.mark_hosting_remembered(true);
                assert!(backend.should_auto_restore_hosting());

                // Reloading from the same data directory must remember `hosting_remembered = true`
                let reloaded = LocalAgentHostBackend::new(
                    "desk-persist-1".into(),
                    "Studio Mac".into(),
                    "macos".into(),
                    staging.clone(),
                    Some("owner-guard".into()),
                );
                assert!(reloaded.should_auto_restore_hosting());
                assert!(reloaded.close_to_tray());
                assert!(reloaded.silent_autostart());

                // Set a permanent custom password so initial connect enrolls Ed25519 key in trusted vault
                // (5-minute dynamic token stays single-session only under 1A policy).
                backend.set_security_pin(Some("GuardPass99".into()));
                let cli = KrpRemoteClient::connect_with_account(
                    &format!("127.0.0.1:{port}"),
                    "Xiaomi 15 Pro",
                    "android",
                    Some("GuardPass99".into()),
                    None,
                    Some("owner-guard".into()),
                )
                .await
                .expect("controller should connect");
                assert_eq!(backend.list_trusted_controllers().len(), 1);

                let st_connected = backend.status_view();
                assert_eq!(st_connected.active_controllers.len(), 1);
                assert_eq!(st_connected.active_controllers[0].client_name, "Xiaomi 15 Pro");
                assert_eq!(st_connected.active_controllers[0].client_platform, "android");

                let mut ctrl_rx = cli.subscribe_control_events();
                cli.set_clipboard("display-0", "GuardTest").await.expect("clipboard sync");
                let st_clip = backend.status_view();
                assert_eq!(st_clip.active_controllers[0].last_activity_kind, "clipboard_sync");

                // Host user clicks Disconnect: active session receives `SessionKicked` (including on
                // `control_events_tx`), background auto-reconnect is blocked by the 5s post-kick
                // cooldown with `kicked_by_host_user`, and manual reconnect succeeds immediately!
                backend.disconnect_active_controllers("guard_banner_disconnect");
                assert_eq!(backend.status_view().active_controllers.len(), 0);
                assert!(backend.should_auto_restore_hosting(), "disconnecting session must keep remembered standby");
                assert_eq!(backend.krp_port(), port, "LAN listener must stay bound without port churn");

                for _ in 0..40 {
                    if !cli.is_connected() && cli.was_kicked_by_host() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
                assert!(cli.was_kicked_by_host(), "evicted session must receive explicit SessionKicked notice");
                assert!(!cli.is_connected(), "evicted session must disconnect cleanly");
                let kicked_evt = tokio::time::timeout(
                    std::time::Duration::from_millis(250),
                    ctrl_rx.recv(),
                )
                .await
                .expect("control_events_tx must deliver SessionKicked without timing out")
                .expect("control_events_tx recv ok");
                assert!(
                    matches!(kicked_evt, kuku_proto::KrpRpcMessage::SessionKicked { .. }),
                    "expected SessionKicked control event, got {kicked_evt:?}"
                );

                let auto_reconn_res = kuku_remote::with_auto_reconnect_connect(
                    true,
                    KrpRemoteClient::connect_with_account(
                        &format!("127.0.0.1:{port}"),
                        "Xiaomi 15 Pro",
                        "android",
                        None,
                        None,
                        Some("owner-guard".into()),
                    ),
                )
                .await;
                let auto_err = match auto_reconn_res {
                    Ok(unexpected) => {
                        unexpected.disconnect();
                        panic!("auto-reconnect right after host click Disconnect must be rejected");
                    }
                    Err(err) => err,
                };
                assert!(
                    auto_err.contains("kicked_by_host_user"),
                    "auto-reconnect must fail with kicked_by_host_user so controller halts loop, got: {auto_err}"
                );

                let cli_reconn = KrpRemoteClient::connect_with_account(
                    &format!("127.0.0.1:{port}"),
                    "Xiaomi 15 Pro",
                    "android",
                    None,
                    None,
                    Some("owner-guard".into()),
                )
                .await
                .expect("fresh manual reconnect right after host disconnect must succeed immediately");
                assert!(cli_reconn.is_connected());
                cli_reconn.disconnect();
            },
        )
        .await;
    }

    #[test]
    fn ios_backend_initializes_live_capture_seq_at_zero() {
        let root_dir = temp_staging_dir("ios-seq-zero");
        let staging = root_dir.join("staging");
        let _ = fs::create_dir_all(&staging);
        let backend = LocalAgentHostBackend::new(
            "ios-host-1".into(),
            "iPhone (iOS 14.8)".into(),
            "ios".into(),
            staging,
            None,
        );
        assert_eq!(
            backend.last_frame_seq.load(Ordering::SeqCst),
            0,
            "iOS host must start last_frame_seq at 0 so static first frame seq=1 is never dropped and 360x640 standby is never treated as live"
        );
        assert_eq!(backend.latest_frame.read().unwrap().2, 0);
        let _ = fs::remove_dir_all(&root_dir);
    }

    #[tokio::test]
    async fn signed_lease_same_account_zero_prompt_and_coexisting_credentials() {
        let _lease_guard = TEST_CLOUD_LEASE_LOCK.lock().await;
        let root_dir = temp_staging_dir("coexisting-cred-and-lease");
        let staging = root_dir.join("staging");
        let _ = fs::create_dir_all(&staging);
        let backend = Arc::new(LocalAgentHostBackend::new(
            "desk-excl-1".into(),
            "Workstation".into(),
            "windows".into(),
            staging,
            Some("user-same-77".into()),
        ));
        backend.set_self_hosted_enforced(true);
        let port = backend.start_lan_listener(0);
        assert_ne!(port, 0);

        #[cfg(feature = "cloud")]
        {
            backend.set_security_options(None, None, Some(true));
            use ed25519_dalek::SigningKey;
            use kuku_proto::{CLOUD_LEASE_TTL_MS, DeviceMeshLease, EntitlementPolicy, hex_encode};

            // 1. Signed Cloud `DeviceMeshLease` under the same account ALWAYS connects with ZERO prompt
            // across Official, LAN, AND Self-Hosted (`requires_verification_for(..., is_self_hosted=true) == false`)!
            assert!(
                !backend.requires_verification_for(Some("user-same-77"), true, false),
                "same-account signed lease must bypass verification even on self-hosted relays"
            );
            let auth_secret = [42u8; 32];
            let auth_secret_hex = hex_encode(&auth_secret);
            let auth_pub_hex =
                hex_encode(&SigningKey::from_bytes(&auth_secret).verifying_key().to_bytes());
            kuku_remote::set_trusted_cloud_authority_pubkey(Some(&auth_pub_hex));

            let now_ms = now_epoch_ms();
            let mut lease = DeviceMeshLease {
                lease_id: "lease-same-1".into(),
                user_id: "user-same-77".into(),
                email: "me@kukuvm.com".into(),
                device_id: "ctrl-phone-1".into(),
                node_kind: RemoteNodeKind::AndroidDevice,
                apk_flavor: None,
                display_name: "My Android".into(),
                os_platform: "android".into(),
                public_key_hex: "00".repeat(32),
                policy: EntitlementPolicy::pioneer_free(),
                issued_at_ms: now_ms.saturating_sub(1_000),
                expires_at_ms: now_ms + CLOUD_LEASE_TTL_MS,
                signature_hex: String::new(),
            };
            lease.sign_with_secret_hex(&auth_secret_hex).unwrap();
            kuku_remote::set_active_cloud_lease(Some(lease));

            // Even when caller passes `private:...` (self-hosted peer room scope), active signed lease upgrades to zero-prompt!
            let cli_same = KrpRemoteClient::connect_with_account(
                &format!("127.0.0.1:{port}"),
                "My Android",
                "android",
                None,
                None,
                Some("private:room-123".into()),
            )
            .await
            .expect(
                "signed same-account lease must connect with zero prompt on official and self-hosted",
            );
            assert!(backend.current_pending_approval_view().is_none());
            cli_same.disconnect();
            kuku_remote::set_active_cloud_lease(None);
            backend.set_security_options(None, None, Some(false));
            backend.clear_trusted_controllers();
            kuku_remote::rotate_host_reconnect_secret_epoch();
        }

        // 2. Simultaneous Coexisting Credentials:
        // Setting a Custom Password (`KuKu#8899`) MUST keep 5-minute Dynamic Security Code enabled,
        // and BOTH credentials MUST be accepted simultaneously!
        let active_dyn = backend.status_view().dynamic_token.expect("initial dynamic token");
        backend.set_security_pin(Some("KuKu#8899".into()));
        let st_both = backend.status_view();
        assert!(st_both.has_static_pin);
        assert!(st_both.has_custom_password);
        assert!(
            st_both.dynamic_token_enabled,
            "setting custom password must not turn off dynamic security code"
        );
        assert!(st_both.dynamic_token.is_some());

        let cli_dyn_both = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "Partner PC",
            "macos",
            Some(active_dyn),
            None,
            Some("partner-user-99".into()),
        )
        .await
        .expect("dynamic security code must work while custom password is also set");
        cli_dyn_both.disconnect();
        backend.clear_trusted_controllers();
        kuku_remote::rotate_host_reconnect_secret_epoch();

        let cli_pwd_both = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "Partner PC",
            "macos",
            Some("KuKu#8899".into()),
            None,
            Some("partner-user-99".into()),
        )
        .await
        .expect("custom password must fall through and succeed while dynamic token is enabled");
        cli_pwd_both.disconnect();
        backend.clear_trusted_controllers();
        kuku_remote::rotate_host_reconnect_secret_epoch();

        // 3. Simultaneous `AuthPending` + `SubmitAuth` race:
        // Wrong PIN returns non-fatal error while keeping `pending_approval` alive; right PIN completes
        // `Welcome` and cancels the host's top-right `pending_approval` immediately!
        let submit_driver = tokio::spawn({
            let backend_obs = Arc::clone(&backend);
            async move {
                for _ in 0..80 {
                    if backend_obs.current_pending_approval_view().is_some() {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                let bad = kuku_remote::submit_pending_auth(
                    None,
                    Some("desk-excl-1"),
                    "wrong-pin-1",
                    Some(true),
                )
                .await;
                assert!(bad.is_err(), "wrong SubmitAuth credential must return non-fatal Err");
                assert!(
                    backend_obs.current_pending_approval_view().is_some(),
                    "host manual approval must remain active after 1 wrong PIN"
                );
                kuku_remote::submit_pending_auth(
                    None,
                    Some("desk-excl-1"),
                    "KuKu#8899",
                    Some(true),
                )
                .await
                .expect("valid SubmitAuth credential must succeed");
            }
        });
        let cli_interactive = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "Interactive Partner",
            "macos",
            None,
            None,
            Some("partner-user-99".into()),
        )
        .await
        .expect("interactive SubmitAuth must complete handshake");
        submit_driver.await.unwrap();
        assert!(
            backend.current_pending_approval_view().is_none(),
            "valid SubmitAuth must immediately cancel host pending_approval"
        );
        cli_interactive.disconnect();
        backend.clear_trusted_controllers();
        kuku_remote::rotate_host_reconnect_secret_epoch();

        // 4. Independent toggling: disabling Dynamic Security Code (`false`) while clearing custom password
        // leaves `dynamic_token_enabled == false` without forced re-enabling!
        backend.set_security_options(Some(false), None, None);
        backend.set_security_pin(None);
        let st_manual_only = backend.status_view();
        assert!(!st_manual_only.dynamic_token_enabled);
        assert!(!st_manual_only.has_custom_password);
        assert!(st_manual_only.manual_approval_enabled);
    }

    #[test]
    fn android_static_screen_reconnect_preserves_anchor_idr_across_long_p_frame_runs() {
        let backend = Arc::new(LocalAgentHostBackend::new(
            "android-static-idr".into(),
            "Android 15 120Hz".into(),
            "android".into(),
            temp_staging_dir("static-idr"),
            Some("owner-idr".into()),
        ));
        let _port = backend.start_lan_listener(0);

        let targets = backend.list_targets();
        assert_eq!(targets[0].refresh_rate, 120);
        assert_eq!(targets[0].capabilities.media.max_refresh_rate, 120);
        backend.set_h264_fps("primary", 120);

        // Orphan P-frames before any initial IDR must NOT poison `h264_queue` or leak to `after_seq > 0`
        let orphan_p = vec![0, 0, 0, 1, 0x41, 0x9a, 0x01];
        backend.push_frame_h264(720, 1600, 0, false, Arc::new(orphan_p));
        assert!(
            backend.latest_video_frame("primary", 0).is_none(),
            "orphan P-frame must not masquerade as an initial frame"
        );
        assert!(
            backend.latest_video_frame("primary", 1).is_none(),
            "orphan P-frame must not be served without an anchor IDR"
        );
        assert!(backend.h264_keyframe_requests.load(Ordering::Relaxed) >= 1);

        // Push initial SPS+PPS+IDR followed by 140 P-frames (exceeding 96-frame threshold) and stop
        // to simulate an Android static screen after Controller 1 disconnects!
        let initial_idr = vec![0, 0, 0, 1, 0x67, 0x42, 0, 0x1f, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0, 1, 0x65, 0x88];
        backend.push_frame_h264(720, 1600, 0, true, Arc::new(initial_idr.clone()));
        let reqs_before_burst = backend.h264_keyframe_requests.load(Ordering::Relaxed);
        let p_slice = vec![0, 0, 0, 1, 0x41, 0x9a, 0x22, 0x33];
        for _ in 0..140 {
            backend.push_frame_h264(720, 1600, 0, false, Arc::new(p_slice.clone()));
        }
        assert!(
            backend.h264_keyframe_requests.load(Ordering::Relaxed) > reqs_before_burst,
            "proactive IDR request must fire before P-frame queue overflows"
        );

        // Reconnecting controller (`after_seq == 0`) on a 100% static screen MUST still receive the
        // valid SPS+PPS+IDR anchor immediately instead of `None`!
        let (codec, w, h, idr_seq, _rot, is_key, payload) = backend
            .latest_video_frame("primary", 0)
            .expect("after_seq == 0 must always return valid anchor IDR on static screen");
        assert_eq!(codec, VideoFrameCodec::H264AnnexB);
        assert_eq!((w, h), (720, 1600));
        assert!(is_key);
        assert_eq!(payload.as_slice(), initial_idr.as_slice());
        assert!(idr_seq > 0);
    }

    #[test]
    fn android_pcm16_audio_ring_encodes_ima_adpcm_and_flushes_on_disconnect() {
        let backend = Arc::new(LocalAgentHostBackend::new(
            "android-audio-host".into(),
            "Android 15 Audio".into(),
            "android".into(),
            temp_staging_dir("audio-ring"),
            Some("owner-audio".into()),
        ));
        let _port = backend.start_lan_listener(0);

        // Digital silence beyond tail is gated out; non-silent stereo 24kHz 20ms frame (`960` i16) encodes cleanly.
        let mut tone_20ms = [0i16; 960];
        for (idx, sample) in tone_20ms.iter_mut().enumerate() {
            let phase = (idx / 2) % 32;
            *sample = if phase < 16 { 4_200 } else { -4_200 };
        }
        backend.push_audio_pcm16_interleaved(&tone_20ms);
        let (seq1, pkt1) = backend
            .next_audio_frame("primary", 0)
            .expect("fresh encoded IMA-ADPCM packet must be available");
        assert!(seq1 >= 1);
        let (hdr, decoded) =
            kuku_proto::decode_audio_frame_to_interleaved_i16(&pkt1).expect("valid KRP audio frame");
        assert_eq!(hdr.sample_rate_hz, 24_000);
        assert_eq!(hdr.channels, 2);
        assert_eq!(decoded.len(), 960);

        // Second packet advances sequence monotonically
        backend.push_audio_pcm16_interleaved(&tone_20ms);
        let (seq2, _) = backend
            .next_audio_frame("primary", seq1)
            .expect("next audio packet after seq1");
        assert_eq!(seq2, seq1 + 1);

        // Stale initial seed (>500ms old) must be flushed on `after_seq == 0`
        backend
            .last_audio_push_ms
            .store(now_epoch_ms().saturating_sub(1_200), Ordering::Relaxed);
        assert!(
            backend.next_audio_frame("primary", 0).is_none(),
            "stale pre-silence audio must not replay on new session attach"
        );

        // Disconnect / emergency stop immediately clears queued audio
        backend.push_audio_pcm16_interleaved(&tone_20ms);
        assert!(backend.next_audio_frame("primary", 0).is_some());
        backend.disconnect_active_controllers("test_disconnect");
        assert!(backend.next_audio_frame("primary", 0).is_none());

        // Linux permission validator surfaces Portal + optional isolated Root service hint without recommending input-group exposure
        let linux_err = validate_host_permissions("linux", true, false).unwrap_err();
        assert!(linux_err.contains("Portal") || linux_err.contains("xdg-desktop-portal"));
        assert!(linux_err.contains("Root"));
        assert!(!linux_err.contains("usermod -aG input"));
    }

    #[test]
    fn universal_path_resolver_expands_windows_known_folders_env_vars_and_prevents_unix_double_prefix() {
        let win_env = HostPathEnv {
            os_platform: "windows".into(),
            known: KnownUserPaths {
                home: r"C:\Users\Alice".into(),
                // Simulate Windows redirected Desktop (`E:\Users\Alice\Desktop`) & Downloads (`D:\Downloads`)
                desktop: r"E:\Users\Alice\Desktop".into(),
                downloads: r"D:\Downloads".into(),
                documents: Some(r"E:\Users\Alice\Documents".into()),
                temp: r"C:\Users\Alice\AppData\Local\Temp".into(),
            },
            appdata: Some(r"C:\Users\Alice\AppData\Roaming".into()),
            local_appdata: Some(r"C:\Users\Alice\AppData\Local".into()),
        };
        let dummy_root = PathBuf::from("/tmp");

        // `~` -> `C:\Users\Alice`
        let (p_home, d_home, _) =
            resolve_host_file_path_with_env(&win_env, &dummy_root, Some("~"), true).unwrap();
        assert_eq!(p_home, PathBuf::from(r"C:\Users\Alice"));
        assert_eq!(d_home, "/C:/Users/Alice");

        // `~/Desktop/report.xlsx`, `/Desktop/report.xlsx`, `@desktop/report.xlsx` -> redirected `E:\Users\Alice\Desktop\report.xlsx`
        for alias in [
            "~/Desktop/report.xlsx",
            r"~\Desktop\report.xlsx",
            "/Desktop/report.xlsx",
            "@desktop/report.xlsx",
            r"%USERPROFILE%\Desktop\report.xlsx",
        ] {
            let (p, disp, parent) =
                resolve_host_file_path_with_env(&win_env, &dummy_root, Some(alias), true).unwrap();
            assert_eq!(p, PathBuf::from(r"E:\Users\Alice\Desktop\report.xlsx"), "alias={alias}");
            assert_eq!(disp, "/E:/Users/Alice/Desktop/report.xlsx");
            assert_eq!(parent.as_deref(), Some("/E:/Users/Alice/Desktop"));
        }

        // `%USERPROFILE%\Downloads\pkg.zip`, `/C:/Users/...`, `\\?\C:\Users\...`, `$env:TEMP\a.log`
        let (p_dl, _, _) = resolve_host_file_path_with_env(
            &win_env,
            &dummy_root,
            Some(r"%USERPROFILE%\Downloads\pkg.zip"),
            true,
        )
        .unwrap();
        assert_eq!(p_dl, PathBuf::from(r"D:\Downloads\pkg.zip"));

        let (p_slash_c, d_slash_c, _) = resolve_host_file_path_with_env(
            &win_env,
            &dummy_root,
            Some("/C:/Users/Alice/work/main.rs"),
            true,
        )
        .unwrap();
        assert_eq!(p_slash_c, PathBuf::from(r"C:\Users\Alice\work\main.rs"));
        assert_eq!(d_slash_c, "/C:/Users/Alice/work/main.rs");

        let (p_verbatim, _, _) = resolve_host_file_path_with_env(
            &win_env,
            &dummy_root,
            Some(r"\\?\C:\Users\Alice\notes.txt"),
            true,
        )
        .unwrap();
        assert_eq!(p_verbatim, PathBuf::from(r"C:\Users\Alice\notes.txt"));

        let (p_pstemp, _, _) = resolve_host_file_path_with_env(
            &win_env,
            &dummy_root,
            Some(r"$env:TEMP\diag.json"),
            true,
        )
        .unwrap();
        assert_eq!(
            p_pstemp,
            PathBuf::from(r"C:\Users\Alice\AppData\Local\Temp\diag.json")
        );

        // macOS `$HOME` no-double-prefix + `/tmp` + `~` + `$HOME` + `@downloads`
        let mac_env = HostPathEnv {
            os_platform: "macos".into(),
            known: KnownUserPaths {
                home: "/Users/alice".into(),
                desktop: "/Users/alice/Desktop".into(),
                downloads: "/Users/alice/Downloads".into(),
                documents: Some("/Users/alice/Documents".into()),
                temp: "/tmp".into(),
            },
            appdata: None,
            local_appdata: None,
        };
        for mac_case in [
            "/Users/alice/Desktop/a.txt",
            "~/Desktop/a.txt",
            "$HOME/Desktop/a.txt",
            "${HOME}/Desktop/a.txt",
            "@desktop/a.txt",
            "/Desktop/a.txt",
        ] {
            let (p_mac, d_mac, _) =
                resolve_host_file_path_with_env(&mac_env, &dummy_root, Some(mac_case), false)
                    .unwrap();
            assert_eq!(
                p_mac,
                PathBuf::from("/Users/alice/Desktop/a.txt"),
                "macOS path must never double-prefix $HOME for '{mac_case}'"
            );
            assert_eq!(d_mac, "/Desktop/a.txt");

            let (p_mac_full, d_mac_full, parent_mac_full) =
                resolve_host_file_path_with_env(&mac_env, &dummy_root, Some(mac_case), true)
                    .unwrap();
            assert_eq!(p_mac_full, PathBuf::from("/Users/alice/Desktop/a.txt"));
            assert_eq!(d_mac_full, "/Users/alice/Desktop/a.txt");
            assert_eq!(parent_mac_full.as_deref(), Some("/Users/alice/Desktop"));
        }
        // Under `full_filesystem`, macOS starts at `/Users/alice` with parent `/Users`, and `/` resolves to root
        let (p_mac_init, d_mac_init, parent_mac_init) =
            resolve_host_file_path_with_env(&mac_env, &dummy_root, None, true).unwrap();
        assert_eq!(p_mac_init, PathBuf::from("/Users/alice"));
        assert_eq!(d_mac_init, "/Users/alice");
        assert_eq!(parent_mac_init.as_deref(), Some("/Users"));

        let (p_mac_root, d_mac_root, parent_mac_root) =
            resolve_host_file_path_with_env(&mac_env, &dummy_root, Some("/"), true).unwrap();
        assert_eq!(p_mac_root, PathBuf::from("/"));
        assert_eq!(d_mac_root, "/");
        assert_eq!(parent_mac_root, None);

        let (p_mac_apps, d_mac_apps, parent_mac_apps) =
            resolve_host_file_path_with_env(&mac_env, &dummy_root, Some("/Applications"), true)
                .unwrap();
        assert_eq!(p_mac_apps, PathBuf::from("/Applications"));
        assert_eq!(d_mac_apps, "/Applications");
        assert_eq!(parent_mac_apps.as_deref(), Some("/"));

        let (p_tmp, d_tmp, _) =
            resolve_host_file_path_with_env(&mac_env, &dummy_root, Some("/tmp/probe.txt"), true)
                .unwrap();
        assert_eq!(p_tmp, PathBuf::from("/tmp/probe.txt"));
        assert_eq!(d_tmp, "/tmp/probe.txt");

        // Android `full_filesystem` exposes `/storage/emulated/0` with parent `/storage/emulated` and `/` root
        let android_env = HostPathEnv {
            os_platform: "android".into(),
            known: KnownUserPaths {
                home: "/storage/emulated/0".into(),
                desktop: "/storage/emulated/0/Download".into(),
                downloads: "/storage/emulated/0/Download".into(),
                documents: Some("/storage/emulated/0/Documents".into()),
                temp: "/data/local/tmp".into(),
            },
            appdata: None,
            local_appdata: None,
        };
        let android_fb = PathBuf::from("/storage/emulated/0");
        let (p_and_init, d_and_init, parent_and_init) =
            resolve_host_file_path_with_env(&android_env, &android_fb, None, true).unwrap();
        assert_eq!(p_and_init, PathBuf::from("/storage/emulated/0"));
        assert_eq!(d_and_init, "/storage/emulated/0");
        assert_eq!(parent_and_init.as_deref(), Some("/storage/emulated"));
        let (p_and_root, d_and_root, parent_and_root) =
            resolve_host_file_path_with_env(&android_env, &android_fb, Some("/"), true).unwrap();
        assert_eq!(p_and_root, PathBuf::from("/"));
        assert_eq!(d_and_root, "/");
        assert_eq!(parent_and_root, None);

        // Traversal `..`, NUL bytes, and NTFS ADS `:` segments must always fail
        assert!(
            resolve_host_file_path_with_env(&win_env, &dummy_root, Some(r"C:\Users\..\Windows"), true)
                .is_err()
        );
        assert!(
            resolve_host_file_path_with_env(&mac_env, &dummy_root, Some("/Users/alice/../etc/passwd"), true)
                .is_err()
        );
        assert!(
            resolve_host_file_path_with_env(&win_env, &dummy_root, Some(r"C:\Users\Alice\secret.txt:zone"), true)
                .is_err()
        );
        assert!(
            resolve_host_file_path_with_env(&mac_env, &dummy_root, Some("Desktop/secret.txt:zone"), true)
                .is_err()
        );
        assert!(
            resolve_host_file_path_with_env(&mac_env, &dummy_root, Some("Desktop/bad\0file.txt"), true)
                .is_err()
        );

        // Android HID keycode & modifier meta-state helper coverage
        assert_eq!(hid_usage_to_android_keycode(0x28), Some(66));
        assert_eq!(hid_usage_to_android_keycode(0x29), Some(111));
        assert_ne!(hid_modifiers_to_android_meta(kuku_proto::HID_MOD_LCTRL), 0);
    }

    #[test]
    fn atomic_part_upload_stat_remote_file_known_paths_and_clipboard_error_propagation_work() {
        let staging = temp_staging_dir("atomic-upload-stat");
        let backend = LocalAgentHostBackend::new(
            "desk-upload-1".into(),
            "Studio Host".into(),
            std::env::consts::OS.into(),
            staging.clone(),
            Some("owner-up".into()),
        );
        // Runtime TCP tunnel gate fail-closes while shield is paused, then opens when active
        assert_eq!(backend.tcp_tunnel_scope(), "disabled");
        backend.shield_paused.store(false, Ordering::SeqCst);
        assert_eq!(backend.tcp_tunnel_scope(), "routable");

        // 1. `list_targets` advertises real `filesystem_scope`, `known_paths`, and `supports_tcp_tunnel`
        let targets = backend.list_targets();
        assert!(!targets.is_empty());
        let term = targets[0]
            .capabilities
            .terminal
            .as_ref()
            .expect("desktop target must advertise terminal capabilities");
        assert_eq!(term.filesystem_scope, "full_filesystem");
        assert!(term.supports_tcp_tunnel);
        assert_eq!(term.tcp_tunnel_scope, "routable");
        let kp = term
            .known_paths
            .as_ref()
            .expect("terminal capabilities must populate known_paths");
        assert!(!kp.home.is_empty());
        assert!(!kp.desktop.is_empty());
        assert!(!kp.downloads.is_empty());

        // 2. Under explicit `user_home`, `@temp` is strictly denied; switching to `full_filesystem`
        // advertises `"full_filesystem"` in `list_targets` and permits `@temp` atomic `.part` upload!
        let src_file = staging.join("staged_payload.bin");
        let payload = b"KuKu atomic .part NTFS-safe upload payload 1234567890";
        fs::write(&src_file, payload).unwrap();

        let sub_name = format!("kuku-atomic-{}", uuid::Uuid::new_v4().simple());
        let remote_dir = format!("@temp/{sub_name}");
        backend.set_filesystem_scope("user_home");
        assert_eq!(
            backend.list_targets()[0]
                .capabilities
                .terminal
                .as_ref()
                .unwrap()
                .filesystem_scope,
            "user_home"
        );
        assert!(
            backend
                .push_staged_file_to("display-0", &src_file, "archive.tar.gz", Some(&remote_dir))
                .is_err(),
            "user_home scope must block @temp escape"
        );
        backend.set_filesystem_scope("full_filesystem");
        assert_eq!(
            backend.list_targets()[0]
                .capabilities
                .terminal
                .as_ref()
                .unwrap()
                .filesystem_scope,
            "full_filesystem"
        );
        let uploaded_display = backend
            .push_staged_file_to("display-0", &src_file, "archive.tar.gz", Some(&remote_dir))
            .expect("atomic upload must succeed under full_filesystem");
        assert!(uploaded_display.ends_with("/archive.tar.gz"));

        let dest_dir_fs = std::env::temp_dir().join(&sub_name);
        let dest_file_fs = dest_dir_fs.join("archive.tar.gz");
        assert_eq!(fs::read(&dest_file_fs).unwrap(), payload);
        let leftover_parts: Vec<_> = fs::read_dir(&dest_dir_fs)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(
            leftover_parts.is_empty(),
            "atomic upload must leave zero .part files in destination"
        );

        // Overwriting an existing destination file atomically replaces contents
        let payload_v2 = b"Updated v2 payload!";
        fs::write(&src_file, payload_v2).unwrap();
        backend
            .push_staged_file_to("display-0", &src_file, "archive.tar.gz", Some(&remote_dir))
            .expect("atomic overwrite must succeed");
        assert_eq!(fs::read(&dest_file_fs).unwrap(), payload_v2);

        // 3. `stat_remote_file` returns exact metadata for existing file and `Ok(None)` when absent
        let stat_hit = backend
            .stat_remote_file("display-0", &format!("{remote_dir}/archive.tar.gz"))
            .expect("stat_remote_file ok")
            .expect("uploaded file must exist");
        assert_eq!(stat_hit.name, "archive.tar.gz");
        assert!(!stat_hit.is_dir);
        assert_eq!(stat_hit.size_bytes, payload_v2.len() as u64);

        let stat_miss = backend
            .stat_remote_file("display-0", &format!("{remote_dir}/missing.nope"))
            .expect("stat missing file must not error");
        assert!(stat_miss.is_none());

        let _ = fs::remove_dir_all(&dest_dir_fs);

        // 4. Desktop clipboard errors are propagated rather than silently discarded
        desktop_host::set_test_clipboard_forced_error(Some("OpenClipboard locked by rdpclip".into()));
        let set_err = backend.set_clipboard("display-0", "hello");
        let get_err = backend.get_clipboard("display-0");
        desktop_host::set_test_clipboard_forced_error(None);
        assert!(set_err.is_err(), "set_clipboard must propagate desktop_host errors");
        assert!(get_err.is_err(), "get_clipboard must propagate desktop_host errors");
    }

    fn create_test_dir_symlink_or_junction(target: &Path, link: &Path) {
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(target, link).expect("unix dir symlink");
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_dir(target, link).is_err() {
                let status = std::process::Command::new("cmd")
                    .args(["/C", "mklink", "/J"])
                    .arg(link)
                    .arg(target)
                    .status()
                    .expect("mklink /J");
                assert!(status.success(), "mklink /J failed");
            }
        }
    }

    #[test]
    fn ensure_safe_delete_target_blocks_protected_roots_and_unlinks_symlink_without_wiping_target() {
        let workspace = std::env::temp_dir().join(format!(
            "kuku-catastrophe-guard-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let fake_home = workspace.join("home");
        let fake_desktop = fake_home.join("Desktop");
        let fake_downloads = fake_home.join("Downloads");
        let fake_docs = fake_home.join("Documents");
        let shared_root = workspace.join("shared_sandbox");
        let host_data_dir = fake_home.join(".kuku_host_data");
        let staging_dir = host_data_dir.join("staging");
        for d in [
            &fake_desktop,
            &fake_downloads,
            &fake_docs,
            &shared_root,
            &staging_dir,
        ] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(host_data_dir.join("host_ed25519.key"), b"secret-ed25519").unwrap();
        fs::write(host_data_dir.join("host_security.json"), b"{}").unwrap();
        fs::write(host_data_dir.join(".host_pin_master.key"), b"pin-master").unwrap();

        let known = KnownUserPaths {
            home: fake_home.to_string_lossy().into_owned(),
            desktop: fake_desktop.to_string_lossy().into_owned(),
            downloads: fake_downloads.to_string_lossy().into_owned(),
            documents: Some(fake_docs.to_string_lossy().into_owned()),
            temp: std::env::temp_dir().to_string_lossy().into_owned(),
        };

        // 1. System/drive roots, user KnownFolders, shared_storage_root, and host_data_dir (equal,
        //    ancestor, and inside) MUST ALL be rejected by `ensure_safe_delete_target`!
        for forbidden in [
            PathBuf::from("/"),
            PathBuf::from("/Users"),
            PathBuf::from("/home"),
            PathBuf::from("/Volumes"),
            PathBuf::from("/var"),
            PathBuf::from("/etc"),
            PathBuf::from("/tmp"),
            PathBuf::from("/private/tmp"),
            PathBuf::from("/System"),
            PathBuf::from(r"C:\"),
            PathBuf::from(r"C:\Users"),
            PathBuf::from(r"C:\Windows"),
            PathBuf::from(r"C:\Program Files"),
            PathBuf::from(r"C:\Program Files (x86)"),
            PathBuf::from(r"C:\ProgramData"),
            fake_home.clone(),
            fake_desktop.clone(),
            fake_downloads.clone(),
            fake_docs.clone(),
            std::env::temp_dir(),
            shared_root.clone(),
            workspace.clone(), // ancestor of `host_data_dir`
            host_data_dir.clone(),
            host_data_dir.join("host_ed25519.key"),
            host_data_dir.join("host_security.json"),
            host_data_dir.join(".host_pin_master.key"),
        ] {
            assert!(
                ensure_safe_delete_target(&forbidden, &known, &shared_root, &host_data_dir, None)
                    .is_err(),
                "ensure_safe_delete_target MUST block deleting '{}'",
                forbidden.display()
            );
        }

        // Normal user file inside `Desktop` is permitted by `ensure_safe_delete_target`
        let disposable_file = fake_desktop.join("disposable.txt");
        fs::write(&disposable_file, b"ok").unwrap();
        assert!(
            ensure_safe_delete_target(&disposable_file, &known, &shared_root, &host_data_dir, None)
                .is_ok()
        );

        // 2. End-to-end `delete_remote_file` on a directory symlink/junction MUST unlink ONLY the
        //    symlink itself and NEVER run `remove_dir_all` on its target directory!
        let backend = LocalAgentHostBackend::new(
            "desk-del-sym".into(),
            "Safe Delete Host".into(),
            std::env::consts::OS.into(),
            staging_dir.clone(),
            Some("owner-del".into()),
        );
        backend.shield_paused.store(false, Ordering::SeqCst);
        backend.set_filesystem_scope("sandbox_shared");

        let sb_files = staging_dir.join("shared_files");
        fs::create_dir_all(&sb_files).unwrap();
        let target_dir = workspace.join("precious_target_dir");
        fs::create_dir_all(&target_dir).unwrap();
        let precious_file = target_dir.join("do_not_delete_me.txt");
        fs::write(&precious_file, b"important-user-data").unwrap();

        let dir_link = sb_files.join("shortcut_to_precious");
        create_test_dir_symlink_or_junction(&target_dir, &dir_link);
        assert!(fs::symlink_metadata(&dir_link).unwrap().file_type().is_symlink());

        // Attempting to delete `host_ed25519.key` even under `full_filesystem` must be rejected
        backend.set_filesystem_scope("full_filesystem");
        assert!(
            backend
                .delete_remote_file(
                    "display-0",
                    &host_data_dir.join("host_ed25519.key").to_string_lossy()
                )
                .is_err()
        );

        // Deleting the symlink itself under `sandbox_shared` removes only `shortcut_to_precious`
        backend.set_filesystem_scope("sandbox_shared");
        backend
            .delete_remote_file("display-0", "/shortcut_to_precious")
            .expect("deleting symlink entry itself must succeed");
        assert!(
            fs::symlink_metadata(&dir_link).is_err(),
            "symlink entry itself must be removed"
        );
        assert!(
            target_dir.is_dir() && precious_file.is_file(),
            "target directory and its files MUST survive symlink deletion intact"
        );
        assert_eq!(fs::read(&precious_file).unwrap(), b"important-user-data");

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn sandbox_shared_and_user_home_block_virtual_prefix_parent_symlink_escapes_and_host_data_dir() {
        let workspace = std::env::temp_dir().join(format!(
            "kuku-scope-confinement-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let fake_home = workspace.join("home");
        let fake_desktop = fake_home.join("Desktop");
        let fake_downloads = fake_home.join("Downloads");
        let fake_docs = fake_home.join("Documents");
        let fake_temp = workspace.join("outside_temp");
        let sandbox_root = workspace.join("sandbox_shared_root");
        let outside_secret = workspace.join("outside_secret");
        let host_data_dir = fake_home.join(".kuku_host_data");

        for d in [
            &fake_desktop,
            &fake_downloads,
            &fake_docs,
            &fake_temp,
            &sandbox_root,
            &outside_secret,
            &host_data_dir,
        ] {
            fs::create_dir_all(d).unwrap();
        }
        fs::write(outside_secret.join("top_secret.txt"), b"classified").unwrap();
        fs::write(host_data_dir.join("host_ed25519.key"), b"ed25519-priv").unwrap();
        fs::write(host_data_dir.join("host_security.json"), b"{}").unwrap();
        fs::write(host_data_dir.join(".host_pin_master.key"), b"pin-key").unwrap();

        // Create parent symlinks inside BOTH `sandbox_root` and `fake_home` pointing to `outside_secret`,
        // plus a symlink inside `fake_desktop` pointing to `host_data_dir`!
        create_test_dir_symlink_or_junction(&outside_secret, &sandbox_root.join("parent_escape"));
        create_test_dir_symlink_or_junction(&outside_secret, &fake_home.join("parent_escape"));
        create_test_dir_symlink_or_junction(&host_data_dir, &fake_desktop.join("sneaky_data_link"));

        let os_plat = if cfg!(windows) {
            "windows"
        } else if cfg!(target_os = "macos") {
            "macos"
        } else {
            "linux"
        };
        let env = HostPathEnv {
            os_platform: os_plat.into(),
            known: KnownUserPaths {
                home: fake_home.to_string_lossy().into_owned(),
                desktop: fake_desktop.to_string_lossy().into_owned(),
                downloads: fake_downloads.to_string_lossy().into_owned(),
                documents: Some(fake_docs.to_string_lossy().into_owned()),
                temp: fake_temp.to_string_lossy().into_owned(),
            },
            appdata: None,
            local_appdata: None,
        };

        // (1) `sandbox_shared`: blocks `@home`, `~`, `$HOME`, `%USERPROFILE%`, `@temp`, `$TMPDIR`,
        //     `%TEMP%`, `@drives`, parent-symlink escapes (even for non-existent child directories!),
        //     and `host_data_dir`, while allowing safe paths under `sandbox_root`.
        let (ok_sb, ok_sb_disp, _) = resolve_scoped_host_file_path_with_env(
            &env,
            &sandbox_root,
            "sandbox_shared",
            Some(&host_data_dir),
            None,
            false,
            Some("/Projects/readme.md"),
        )
        .expect("normal sandbox_shared child path must succeed");
        assert_eq!(ok_sb, sandbox_root.join("Projects").join("readme.md"));
        assert_eq!(ok_sb_disp, "/Projects/readme.md");

        for bad_sb in [
            "@home",
            "@home/notes.txt",
            "~",
            "~/Desktop/a.txt",
            "$HOME/Desktop/a.txt",
            "%USERPROFILE%\\Desktop\\a.txt",
            "@temp",
            "@temp/escape.bin",
            "$TMPDIR/escape.bin",
            "%TEMP%\\escape.bin",
            "@drives",
            "/parent_escape/top_secret.txt",
            "/parent_escape/nonexistent_subdir/create_escape.txt",
            "secret.txt:zone",
        ] {
            assert!(
                resolve_scoped_host_file_path_with_env(
                    &env,
                    &sandbox_root,
                    "sandbox_shared",
                    Some(&host_data_dir),
                    None,
                    false,
                    Some(bad_sb),
                )
                .is_err(),
                "sandbox_shared MUST reject '{bad_sb}'"
            );
        }

        // (2) `user_home`: allows `@home` / `@desktop` / `@downloads` / `@documents`, but strictly
        //     blocks `@temp`, `$TMPDIR`, `%TEMP%`, `/tmp`, `@drives`, `outside_secret`,
        //     parent-symlink escapes, and `host_data_dir` (direct or via symlink!).
        let (ok_uh, _, _) = resolve_scoped_host_file_path_with_env(
            &env,
            &sandbox_root,
            "user_home",
            Some(&host_data_dir),
            None,
            false,
            Some("@desktop/notes.md"),
        )
        .expect("user_home @desktop path must succeed");
        assert_eq!(ok_uh, fake_desktop.join("notes.md"));

        let direct_key_path = host_data_dir.join("host_ed25519.key").to_string_lossy().into_owned();
        let outside_file_path = outside_secret.join("top_secret.txt").to_string_lossy().into_owned();
        let sys_tmp_probe = if cfg!(windows) {
            r"C:\Windows\Temp\probe.txt"
        } else {
            "/tmp/probe.txt"
        };
        for bad_uh in [
            "@temp",
            "@temp/probe.txt",
            "$TMPDIR/probe.txt",
            "%TEMP%\\probe.txt",
            "@drives",
            sys_tmp_probe,
            "~/parent_escape/top_secret.txt",
            "~/parent_escape/brand_new_dir/upload.bin",
            "~/.kuku_host_data",
            "~/.kuku_host_data/host_ed25519.key",
            "~/.kuku_host_data/host_security.json",
            "~/.kuku_host_data/.host_pin_master.key",
            "@desktop/sneaky_data_link/host_ed25519.key",
            direct_key_path.as_str(),
            outside_file_path.as_str(),
        ] {
            assert!(
                resolve_scoped_host_file_path_with_env(
                    &env,
                    &sandbox_root,
                    "user_home",
                    Some(&host_data_dir),
                    None,
                    false,
                    Some(bad_uh),
                )
                .is_err(),
                "user_home MUST reject '{bad_uh}'"
            );
        }

        // (3) Even `full_filesystem` MUST still block `host_data_dir` (direct and via symlink)!
        for bad_ff in [
            direct_key_path.as_str(),
            "~/.kuku_host_data/host_security.json",
            "~/.kuku_host_data/.host_pin_master.key",
            "@desktop/sneaky_data_link/host_ed25519.key",
        ] {
            assert!(
                resolve_scoped_host_file_path_with_env(
                    &env,
                    &sandbox_root,
                    "full_filesystem",
                    Some(&host_data_dir),
                    None,
                    false,
                    Some(bad_ff),
                )
                .is_err(),
                "full_filesystem MUST reject host_data_dir path '{bad_ff}'"
            );
        }

        let _ = fs::remove_dir_all(&workspace);
    }

    #[test]
    fn handoff_sealing_ttl_and_single_use_verification() {
        let data_dir =
            std::env::temp_dir().join(format!("kuku-handoff-test-{}", uuid::Uuid::new_v4()));
        let staging_dir = data_dir.join("staging");
        fs::create_dir_all(&staging_dir).unwrap();

        let backend = LocalAgentHostBackend::new(
            "host-handoff-1".into(),
            "Test Host".into(),
            "macos".into(),
            staging_dir.clone(),
            None,
        );
        backend.set_cloud_base_url("https://api.kukuvm.com");
        assert!(!backend.has_active_controller_sessions());

        backend.on_controller_connected("sess-1", "Phone", "ios", "127.0.0.1", false);
        backend.update_controller_session_state(
            "sess-1",
            Some("ctrl-client-1"),
            Some("aabbccdd"),
            Some("uid-1"),
            Some("display-0"),
            Some(kuku_proto::StreamQualityPreset::Ultra),
            Some(90),
            Some(true),
        );
        assert!(backend.has_active_controller_sessions());

        let initial_ep = backend.handoff_epoch();
        let count = backend
            .prepare_and_broadcast_handoff(
                "0.1.8.0072",
                1200,
                vec!["127.0.0.1:17582".into()],
            )
            .expect("prepare handoff");
        assert_eq!(count, 1);
        assert_eq!(backend.handoff_epoch(), initial_ep + 1);
        assert!(LocalAgentHostBackend::has_pending_startup_handoff_file(&data_dir));

        let raw_file = fs::read_to_string(data_dir.join(HANDOFF_RESUME_FILE)).unwrap();
        assert!(
            raw_file.contains("enc:v1:"),
            "handoff_resume.json must be AEAD-sealed at rest"
        );
        assert!(
            !raw_file.contains("ctrl-client-1"),
            "handoff_resume.json must not leak plaintext controller metadata"
        );

        let token = match backend.pending_handoff_for_session("sess-1") {
            Some(kuku_proto::KrpRpcMessage::HostUpdatingHandoff {
                new_version,
                handoff_token,
                monitor_id,
                ..
            }) => {
                assert_eq!(new_version, "0.1.8.0072");
                assert_eq!(monitor_id, "display-0");
                assert_eq!(handoff_token.len(), 64);
                handoff_token
            }
            other => panic!("expected HostUpdatingHandoff, got {other:?}"),
        };

        // Simulate fresh relaunched process loading & arming the sealed file (single-use file delete!)
        let restarted = LocalAgentHostBackend::new(
            "host-handoff-1".into(),
            "Test Host".into(),
            "macos".into(),
            staging_dir,
            None,
        );
        assert!(restarted.load_and_arm_startup_handoff());
        assert!(
            !LocalAgentHostBackend::has_pending_startup_handoff_file(&data_dir),
            "handoff_resume.json must be deleted immediately on startup load"
        );
        assert!(desktop_host::is_cursor_capture_enabled());

        // Wrong pubkey or client_id consumes/rejects
        assert!(!restarted.verify_and_consume_handoff_token(
            "0000000000000000000000000000000000000000000000000000000000000000",
            Some("aabbccdd"),
            "ctrl-client-1"
        ));
        // Exact match succeeds once, then replay fails
        assert!(restarted.verify_and_consume_handoff_token(
            &token,
            Some("AABBCCDD"),
            "ctrl-client-1"
        ));
        assert!(
            !restarted.verify_and_consume_handoff_token(&token, Some("aabbccdd"), "ctrl-client-1"),
            "handoff token must be strictly single-use"
        );

        // Reset shared cursor capture state so parallel desktop_host tests stay deterministic.
        desktop_host::set_cursor_capture_enabled(false);
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn host_cursor_cloak_file_clipboard_bundle_and_capabilities_enforce_security() {
        let staging_dir = std::env::temp_dir().join(format!(
            "kuku-clip-cloak-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let portable_or_ro = kuku_remote::portable::is_portable_mode()
            || kuku_remote::portable::is_read_only_portable();
        if !portable_or_ro {
            let _ = fs::create_dir_all(&staging_dir);
        }
        let backend = LocalAgentHostBackend::new(
            "host-clip-1".into(),
            "Clip Host".into(),
            if cfg!(target_os = "windows") {
                "windows"
            } else if cfg!(target_os = "linux") {
                "linux"
            } else {
                "macos"
            }
            .into(),
            staging_dir.clone(),
            None,
        );
        // Shielded host must deny cursor cloak & stage_clipboard_files & return None for bundle
        assert_eq!(
            backend.set_host_cursor_hidden("display-0", true).unwrap_err(),
            "agent_shield_paused"
        );
        assert!(backend.get_clipboard_bundle("display-0").is_none());
        assert_eq!(
            backend
                .stage_clipboard_files("display-0", &["@downloads/KuKuClipboard/a.txt".into()])
                .unwrap_err(),
            "agent_shield_paused"
        );

        backend.shield_paused.store(false, Ordering::SeqCst);
        backend.set_host_cursor_hidden("display-0", true).unwrap();
        backend.set_host_cursor_hidden("display-0", false).unwrap();

        // Path traversal and missing files must be rejected
        assert!(
            backend
                .stage_clipboard_files("display-0", &["../secret.txt".into()])
                .is_err()
        );
        assert!(
            backend
                .stage_clipboard_files(
                    "display-0",
                    &["@downloads/KuKuClipboard/nonexistent-file-12345.bin".into()]
                )
                .is_err()
        );

        // Stage a real file inside `sandbox_shared` / `user_home` and verify bundle readback
        backend.set_filesystem_scope("sandbox_shared");
        let clip_dir = staging_dir.join("shared_files").join("Download").join("KuKuClipboard");
        fs::create_dir_all(&clip_dir).unwrap();
        let sample = clip_dir.join("demo.txt");
        fs::write(&sample, b"hello clipboard file").unwrap();

        backend
            .stage_clipboard_files("display-0", &["@downloads/KuKuClipboard/demo.txt".into()])
            .expect("stage_clipboard_files should succeed for existing staged file");

        let (text_opt, files, seq) = backend
            .get_clipboard_bundle("display-0")
            .expect("get_clipboard_bundle must succeed");
        assert!(text_opt.is_none());
        assert!(seq >= 1);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "demo.txt");
        assert_eq!(files[0].size_bytes, 20);
        assert!(!files[0].is_dir);

        // Capabilities must populate supports_hide_host_cursor & virtual_display_ready
        let targets = backend.list_targets();
        assert!(!targets.is_empty());
        let dcaps = targets[0].capabilities.desktop.as_ref().unwrap();
        assert!(dcaps.virtual_display_ready.is_some());
        assert!(dcaps.supports_multi_display_streams);
        if cfg!(any(target_os = "macos", target_os = "windows")) {
            assert!(dcaps.supports_hide_host_cursor);
        }

        let _ = fs::remove_dir_all(&staging_dir);
    }

    #[test]
    fn lan_only_mode_and_guard_banner_mode_persist_and_evict_only_non_lan_sessions() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-agent-lan-only-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let staging = dir.join("staging");
        fs::create_dir_all(&staging).unwrap();

        let legacy_parsed: PersistedHostSecuritySettings =
            serde_json::from_str("{}").expect("legacy empty JSON must deserialize");
        assert!(!legacy_parsed.lan_only_mode);
        assert_eq!(legacy_parsed.guard_banner_mode, "lan_silent");

        let backend = LocalAgentHostBackend::new(
            "host-lan-only-test".into(),
            "LAN Host".into(),
            "macos".into(),
            staging.clone(),
            None,
        );
        assert!(!backend.is_lan_only_mode());
        assert_eq!(backend.current_guard_banner_mode(), "lan_silent");

        // Connect physical LAN, WAN, Relay, and cross-subnet EasyTier virtual-LAN controllers
        backend.on_controller_connected(
            "sess-lan-1",
            "Office Laptop",
            "macos",
            "192.168.1.23:54321",
            false,
        );
        backend.on_controller_connected(
            "sess-wan-2",
            "Remote Phone",
            "ios",
            "203.0.113.45:61100",
            false,
        );
        backend.on_controller_connected(
            "sess-relay-3",
            "Relay Tablet",
            "android",
            "192.168.1.99:50000",
            true,
        );
        backend.on_controller_connected(
            "sess-easytier-4",
            "Home Win PC",
            "windows",
            "192.168.0.88:54322",
            false,
        );

        let before = backend.status_view();
        assert_eq!(before.active_controllers.len(), 4);
        assert!(
            before
                .active_controllers
                .iter()
                .find(|c| c.session_id == "sess-lan-1")
                .unwrap()
                .is_lan
        );
        assert!(
            before
                .active_controllers
                .iter()
                .find(|c| c.session_id == "sess-easytier-4")
                .unwrap()
                .is_lan
        );
        assert!(
            !before
                .active_controllers
                .iter()
                .find(|c| c.session_id == "sess-wan-2")
                .unwrap()
                .is_lan
        );
        assert!(
            !before
                .active_controllers
                .iter()
                .find(|c| c.session_id == "sess-relay-3")
                .unwrap()
                .is_lan
        );

        let (prev_lan, next_lan) =
            backend.set_lan_only_and_guard_banner_options(Some(true), Some("unknown_invalid"));
        assert!(!prev_lan && next_lan);
        assert!(RemoteHostBackend::is_lan_only_mode(&backend));
        assert_eq!(backend.current_guard_banner_mode(), "lan_silent");

        let evicted = backend.disconnect_non_lan_controllers("lan_only_mode_enabled");
        assert_eq!(evicted, 2);

        let after = backend.status_view();
        assert!(after.lan_only_mode);
        assert_eq!(after.guard_banner_mode, "lan_silent");
        assert_eq!(after.active_controllers.len(), 2);
        assert!(
            after
                .active_controllers
                .iter()
                .any(|c| c.session_id == "sess-lan-1" && c.is_lan)
        );
        assert!(
            after
                .active_controllers
                .iter()
                .any(|c| c.session_id == "sess-easytier-4" && c.is_lan)
        );

        // Reload from disk to verify persistence
        let reloaded = LocalAgentHostBackend::new(
            "host-lan-only-test".into(),
            "LAN Host".into(),
            "macos".into(),
            staging,
            None,
        );
        assert!(reloaded.is_lan_only_mode());
        assert_eq!(reloaded.current_guard_banner_mode(), "lan_silent");
        let (_, _) =
            reloaded.set_lan_only_and_guard_banner_options(Some(false), Some("always_silent"));
        assert!(!reloaded.is_lan_only_mode());
        assert_eq!(reloaded.current_guard_banner_mode(), "always_silent");
        assert!(reloaded.is_lan_allow_overlay_mesh());

        // Toggling lan_allow_overlay_mesh=false under lan_only_mode evicts overlay peers while keeping physical LAN.
        reloaded.on_controller_connected(
            "sess-lan-stay",
            "LAN Laptop",
            "macos",
            "192.168.1.24:54321",
            false,
        );
        reloaded.on_controller_connected(
            "sess-ts-evict",
            "Tailscale Peer",
            "linux",
            "100.64.5.6:54321",
            false,
        );
        let (_, next_lan2, prev_ov, next_ov) = reloaded
            .set_lan_only_and_guard_banner_options_with_overlay(Some(true), None, Some(false));
        assert!(next_lan2 && prev_ov && !next_ov);
        assert!(!RemoteHostBackend::allow_overlay_lan_direct(&reloaded));
        let evicted_ov = reloaded.disconnect_non_lan_controllers("lan_overlay_disabled");
        assert_eq!(evicted_ov, 1);
        let after_ov = reloaded.status_view();
        assert!(!after_ov.lan_allow_overlay_mesh);
        assert_eq!(after_ov.active_controllers.len(), 1);
        assert_eq!(after_ov.active_controllers[0].session_id, "sess-lan-stay");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_virtual_display_ownership_tracks_create_remove_and_disconnect() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-agent-vd-owner-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let staging = dir.join("staging");
        fs::create_dir_all(&staging).unwrap();

        let backend = LocalAgentHostBackend::new(
            "host-vd-owner".into(),
            "VD Owner Host".into(),
            "macos".into(),
            staging,
            None,
        );
        backend.on_controller_connected("sess-1", "Controller A", "macos", "192.168.1.10:5000", false);
        backend.on_controller_connected("sess-2", "Controller B", "windows", "192.168.1.11:5001", false);

        backend.on_session_virtual_display_created("sess-1", "display-1");
        backend.on_session_virtual_display_created("sess-1", "display-1");
        backend.on_session_virtual_display_created("sess-2", "display-2");
        {
            let map = backend.session_virtual_displays.read().unwrap();
            assert_eq!(map.get("sess-1").unwrap(), &vec!["display-1".to_owned()]);
            assert_eq!(map.get("sess-2").unwrap(), &vec!["display-2".to_owned()]);
        }

        // Disconnecting sess-1 removes sess-1 ownership while preserving sess-2
        backend.on_controller_disconnected("sess-1");
        {
            let map = backend.session_virtual_displays.read().unwrap();
            assert!(!map.contains_key("sess-1"));
            assert_eq!(map.get("sess-2").unwrap(), &vec!["display-2".to_owned()]);
        }

        // Explicit removal clears remaining ownership
        backend.on_session_virtual_display_removed("sess-2", "display-2");
        assert!(backend.session_virtual_displays.read().unwrap().is_empty());

        backend.on_controller_disconnected("sess-2");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn screen_capture_permission_gate_controls_h264_ring_readiness_and_target_summary_hints() {
        assert!(!should_report_macos_native_h264_ring_ready(true, false, false, 10));
        assert!(!should_report_macos_native_h264_ring_ready(true, false, true, 10));
        assert!(!should_report_macos_native_h264_ring_ready(false, true, false, 10));
        assert!(should_report_macos_native_h264_ring_ready(true, true, false, 0));
        assert!(!should_report_macos_native_h264_ring_ready(true, true, true, 0));
        assert!(should_report_macos_native_h264_ring_ready(true, true, true, 1));

        assert!(
            build_missing_permissions_hint("macos", false, true)
                .unwrap()
                .contains("Screen Recording")
        );
        assert!(
            build_missing_permissions_hint("macos", true, false)
                .unwrap()
                .contains("Accessibility")
        );
        assert!(build_missing_permissions_hint("macos", true, true).is_none());
        assert!(
            build_missing_permissions_hint("android", false, true)
                .unwrap()
                .contains("MediaProjection")
        );
        assert!(build_missing_permissions_hint("ios", false, true).is_some());

        let staging = temp_staging_dir("perm-hints");
        let backend = LocalAgentHostBackend::new(
            "macos-perm-test".into(),
            "Mac Perm Test".into(),
            "macos".into(),
            staging.clone(),
            Some("owner-perm".into()),
        );
        let (screen_ok, input_ok) = backend.permission_grants();
        let targets = backend.list_targets();
        let mcp = targets[0]
            .capabilities
            .mcp
            .as_ref()
            .expect("target summary must expose mcp permission status");
        assert_eq!(
            mcp.missing_permissions_hint,
            build_missing_permissions_hint("macos", screen_ok, input_ok)
        );
        if !screen_ok {
            assert!(!mcp.allow_screen_capture);
            assert!(!backend.has_native_h264_ring(&targets[0].id));
        }
        let _ = fs::remove_dir_all(&staging);
    }

    #[test]
    fn peer_device_revoked_kicks_only_target_revokes_trust_and_blocks_stale_lease() {
        let staging = temp_staging_dir("peer-revoked");
        let backend = LocalAgentHostBackend::new(
            "host-peer-revoke".into(),
            "Peer Revoke Host".into(),
            "windows".into(),
            staging.clone(),
            Some("user-1".into()),
        );
        let pk_web = "aa".repeat(32);
        let pk_mob = "bb".repeat(32);

        assert!(
            backend
                .enroll_trusted_controller("web-1", &pk_web, "KuKu Web", "web")
                .is_some()
        );
        assert!(
            backend
                .enroll_trusted_controller("mob-1", &pk_mob, "KuKu Mobile", "android")
                .is_some()
        );
        backend.update_controller_session_state(
            "sess-web",
            Some("web-1"),
            Some(&pk_web),
            Some("user-1"),
            None,
            None,
            None,
            None,
        );
        backend.update_controller_session_state(
            "sess-mob",
            Some("mob-1"),
            Some(&pk_mob),
            Some("user-1"),
            None,
            None,
            None,
            None,
        );

        let revoked_at = now_epoch_ms();
        backend.on_peer_device_revoked("web-1", Some(&pk_web), "signed_out_remotely", revoked_at);

        let web_kick = backend.session_kick_reason_for("sess-web");
        assert!(
            matches!(web_kick, Some((ref code, _)) if code == "device_revoked_remotely"),
            "revoked controller session must be marked for targeted SessionKicked"
        );
        assert!(
            backend.session_kick_reason_for("sess-mob").is_none(),
            "non-revoked peer session must remain untouched"
        );

        let trusted = backend.list_trusted_controllers();
        assert_eq!(trusted.len(), 1);
        assert_eq!(trusted[0].pubkey_hex, pk_mob);

        assert!(
            backend.is_peer_lease_revoked("web-1", Some(&pk_web), revoked_at.saturating_sub(1_000)),
            "stale DeviceMeshLease issued before revocation must be rejected"
        );
        assert!(
            !backend.is_peer_lease_revoked("web-1", Some(&pk_web), revoked_at.saturating_add(1_000)),
            "fresh DeviceMeshLease issued after re-login must be accepted and clear tombstone"
        );
        assert!(
            !backend.is_peer_lease_revoked("web-1", Some(&pk_web), revoked_at.saturating_sub(1_000)),
            "tombstone should have been cleared once newer lease succeeded"
        );

        let _ = fs::remove_dir_all(&staging);
    }

    #[test]
    fn wol_host_config_enforces_verification_and_bios_gate() {
        let staging = temp_staging_dir("wol-gate");
        let backend = LocalAgentHostBackend::new(
            "host-wol-gate".into(),
            "WoL Gate Host".into(),
            "windows".into(),
            staging.clone(),
            Some("user-1".into()),
        );

        assert_eq!(backend.wol_registration_tuple(), (false, vec![], vec![]));
        assert!(!backend.status_view().wol_enabled);

        let mac = "AA:BB:CC:DD:EE:01".to_owned();
        let err_unverified = backend
            .set_wol_config(true, vec![mac.clone()], vec!["192.168.1.255".into()], true)
            .unwrap_err();
        assert!(err_unverified.contains("wol_verification_required"));

        backend.record_wol_verification(
            1_700_000_000_000,
            vec![mac.clone()],
            vec!["192.168.1.255".into()],
            true,
        );

        let err_bios = backend
            .set_wol_config(true, vec![mac.clone()], vec!["192.168.1.255".into()], false)
            .unwrap_err();
        assert!(err_bios.contains("wol_bios_confirm_required"));

        let err_mismatch = backend
            .set_wol_config(true, vec!["AA:BB:CC:DD:EE:02".into()], vec![], true)
            .unwrap_err();
        assert!(err_mismatch.contains("wol_verification_required"));

        backend
            .set_wol_config(true, vec![mac.clone()], vec!["192.168.1.255".into()], true)
            .expect("verified + bios_confirmed must succeed");
        assert_eq!(
            backend.wol_registration_tuple(),
            (true, vec![mac.clone()], vec!["192.168.1.255".to_owned()])
        );
        assert!(backend.status_view().wol_enabled);

        let reloaded = LocalAgentHostBackend::new(
            "host-wol-gate".into(),
            "WoL Gate Host".into(),
            "windows".into(),
            staging.clone(),
            Some("user-1".into()),
        );
        assert_eq!(
            reloaded.wol_registration_tuple(),
            (true, vec![mac.clone()], vec!["192.168.1.255".to_owned()])
        );

        reloaded
            .set_wol_config(false, vec![mac.clone()], vec!["192.168.1.255".into()], true)
            .unwrap();
        assert_eq!(reloaded.wol_registration_tuple(), (false, vec![], vec![]));

        // Switching verified NIC from MAC A to MAC B must overwrite selected_macs in status_view
        // and require explicit re-enable with BIOS confirmation for MAC B.
        let mac_b = "AA:BB:CC:DD:EE:02".to_owned();
        reloaded.record_wol_verification(
            1_700_000_000_500,
            vec![mac_b.clone()],
            vec!["192.168.2.255".into()],
            true,
        );
        let switched_view = reloaded.status_view();
        assert_eq!(switched_view.wol_selected_macs, vec![mac_b.clone()]);
        assert_eq!(switched_view.wol_verified_macs, vec![mac_b.clone()]);
        assert!(!switched_view.wol_enabled);

        reloaded
            .set_wol_config(true, vec![mac_b.clone()], vec!["192.168.2.255".into()], true)
            .unwrap();
        assert_eq!(
            reloaded.wol_registration_tuple(),
            (true, vec![mac_b], vec!["192.168.2.255".to_owned()])
        );

        let _ = fs::remove_dir_all(&staging);
    }

    #[test]
    fn media_projection_stopped_disconnects_sessions_without_killing_host_standby() {
        struct RecordingUiPort {
            calls: Mutex<Vec<(bool, String)>>,
        }
        impl crate::ui_port::UiPort for RecordingUiPort {
            fn emit_json(&self, _event: &str, _payload: serde_json::Value) {}
            fn request_exit(&self, _code: i32) {}
            fn stop_agent_sessions(&self, stop_all: bool, reason: &str) {
                if let Ok(mut g) = self.calls.lock() {
                    g.push((stop_all, reason.to_owned()));
                }
            }
        }

        assert!(LocalAgentHostBackend::should_stop_all_host_for_disconnect_reason(
            "notification_stop_button"
        ));
        assert!(!LocalAgentHostBackend::should_stop_all_host_for_disconnect_reason(
            "media_projection_stopped"
        ));
        assert!(!LocalAgentHostBackend::should_stop_all_host_for_disconnect_reason(
            "vol_down_double_press"
        ));

        let staging = temp_staging_dir("mp-stop-retain");
        let backend = LocalAgentHostBackend::new(
            "android-mp-1".into(),
            "Test Phone".into(),
            "android".into(),
            staging.clone(),
            Some("owner-mp".into()),
        );
        backend.mark_hosting_remembered(true);
        backend.android_capturing.store(true, Ordering::Relaxed);
        let ui = RecordingUiPort {
            calls: Mutex::new(Vec::new()),
        };

        backend.handle_android_disconnect_reason(&ui, "media_projection_stopped");
        assert!(!backend.android_capturing.load(Ordering::Relaxed));
        assert!(backend.hosting_remembered.load(Ordering::SeqCst));
        let recorded = ui.calls.lock().unwrap().clone();
        assert_eq!(recorded, vec![(false, "media_projection_stopped".to_owned())]);

        backend.handle_android_disconnect_reason(&ui, "notification_stop_button");
        let recorded = ui.calls.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                (false, "media_projection_stopped".to_owned()),
                (true, "notification_stop_button".to_owned()),
            ]
        );
        let _ = fs::remove_dir_all(&staging);
    }

    #[test]
    fn user_home_allowed_roots_deduplicates_nested_known_dirs_and_preserves_external_ones() {
        let nested_env = HostPathEnv {
            os_platform: "macos".into(),
            known: KnownUserPaths {
                home: "/Users/tester".into(),
                desktop: "/Users/tester/Desktop".into(),
                downloads: "/Users/tester/Downloads".into(),
                documents: Some("/Users/tester/Documents".into()),
                temp: "/tmp".into(),
            },
            appdata: None,
            local_appdata: None,
        };
        let nested_roots = collect_user_home_allowed_roots(&nested_env, true);
        assert_eq!(nested_roots, vec![PathBuf::from("/Users/tester")]);

        let external_env = HostPathEnv {
            os_platform: "windows".into(),
            known: KnownUserPaths {
                home: r"C:\Users\tester".into(),
                desktop: r"D:\Redirected\Desktop".into(),
                downloads: r"C:\Users\tester\Downloads".into(),
                documents: Some(r"E:\Docs".into()),
                temp: r"C:\Users\tester\AppData\Local\Temp".into(),
            },
            appdata: None,
            local_appdata: None,
        };
        let external_roots = collect_user_home_allowed_roots(&external_env, true);
        assert_eq!(
            external_roots,
            vec![
                PathBuf::from(r"C:\Users\tester"),
                PathBuf::from(r"D:\Redirected\Desktop"),
                PathBuf::from(r"E:\Docs"),
            ]
        );
    }

    #[test]
    fn verify_pin_kind_manual_approval_and_agent_only_mode_enforced() {
        use kuku_remote::server::PinAuthVerification;

        let dir = std::env::temp_dir().join(format!(
            "kuku-agent-sec-modes-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let staging = dir.join("staging");
        fs::create_dir_all(&staging).unwrap();

        let backend = LocalAgentHostBackend::new(
            "host-sec-modes-1".into(),
            "Sec Host".into(),
            "macos".into(),
            staging.clone(),
            None,
        );

        // 1. verify_pin_channel_bound_kind differentiates PermanentPassword, TemporaryDynamicToken, Rejected
        backend.set_security_pin(Some("Perm#5678".into()));
        let dyn_tok = backend
            .status_view()
            .dynamic_token
            .expect("dynamic token enabled by default");
        let tid = [0x3Au8; 32];
        let perm_proof = kuku_remote::e2ee::compute_pin_channel_binding(&tid, "Perm#5678");
        let dyn_proof = kuku_remote::e2ee::compute_pin_channel_binding(&tid, &dyn_tok);
        let bad_proof = kuku_remote::e2ee::compute_pin_channel_binding(&tid, "Wrong#0000");

        assert_eq!(
            backend.verify_pin_channel_bound_kind(&tid, &perm_proof),
            Some(PinAuthVerification::PermanentPassword)
        );
        assert_eq!(
            backend.verify_pin_channel_bound_kind(&tid, &dyn_proof),
            Some(PinAuthVerification::TemporaryDynamicToken)
        );
        assert_eq!(
            backend.verify_pin_channel_bound_kind(&tid, &bad_proof),
            Some(PinAuthVerification::Rejected)
        );
        assert_eq!(
            backend.verify_pin_channel_bound_kind(&tid, "   "),
            Some(PinAuthVerification::Rejected)
        );

        // 2. manual_approval_enabled is honored in allows_manual_approval(), enqueue_manual_approval(), and status_view()
        backend.shield_paused.store(false, Ordering::SeqCst);
        assert!(backend.allows_manual_approval());
        assert!(backend.status_view().manual_approval_enabled);

        backend.set_security_options(None, Some(false), None);
        assert!(!backend.allows_manual_approval());
        assert!(!backend.status_view().manual_approval_enabled);
        assert!(
            backend
                .enqueue_manual_approval("c1", "Ctrl", "macos", "127.0.0.1")
                .is_none()
        );

        backend.set_security_options(None, Some(true), None);
        assert!(backend.allows_manual_approval());
        assert!(backend.status_view().manual_approval_enabled);

        // 3. agent_only_mode_enabled defaults false, persists across reload, and requires security_pin to unlock
        assert!(!backend.is_agent_only_mode_enabled());
        assert!(!backend.status_view().agent_only_mode_enabled);

        backend.set_agent_only_mode(true, None).unwrap();
        assert!(backend.is_agent_only_mode_enabled());
        assert!(backend.status_view().agent_only_mode_enabled);

        let reloaded = LocalAgentHostBackend::new(
            "host-sec-modes-1".into(),
            "Sec Host".into(),
            "macos".into(),
            staging.clone(),
            None,
        );
        assert!(reloaded.is_agent_only_mode_enabled());
        assert!(reloaded.status_view().agent_only_mode_enabled);

        let req_err = reloaded
            .set_agent_only_mode(false, None)
            .expect_err("missing unlock_pin must fail when custom password is set");
        assert!(req_err.contains("AGENT_ONLY_UNLOCK_PIN_REQUIRED"));

        let inv_err = reloaded
            .set_agent_only_mode(false, Some("Wrong#0000"))
            .expect_err("wrong unlock_pin must fail");
        assert!(inv_err.contains("AGENT_ONLY_UNLOCK_PIN_INVALID"));
        assert!(reloaded.is_agent_only_mode_enabled());

        reloaded.set_agent_only_mode(false, Some("Perm#5678")).unwrap();
        assert!(!reloaded.is_agent_only_mode_enabled());
        assert!(!reloaded.status_view().agent_only_mode_enabled);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mobile_self_account_only_policy_and_custom_package_isolation() {
        // Desktop OS never activates mobile self-account-only lock.
        assert!(!evaluate_mobile_self_account_only(
            "macos",
            false,
            "",
            Some("com.kukuvm.remote"),
        ));
        assert!(!evaluate_mobile_self_account_only(
            "windows",
            false,
            "",
            None,
        ));
        // Locked mobile builds ALWAYS enforce self-account-only regardless of package id.
        assert!(evaluate_mobile_self_account_only(
            "android",
            false,
            "org.example.custom",
            Some("org.example.custom.full"),
        ));
        // Official com.kukuvm package ID NEVER unlocks even if compile-time unlocked flag is set
        // (anti-.so-transplant defense).
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "org.example.custom",
            Some("com.kukuvm.remote.full"),
        ));
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "com.kukuvm.custom",
            Some("com.kukuvm.custom.full"),
        ));
        // Missing/mismatched runtime package stays locked fail-closed.
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "org.example.custom",
            None,
        ));
        assert!(evaluate_mobile_self_account_only(
            "android",
            true,
            "org.example.custom",
            Some("org.other.app"),
        ));
        // Only matching custom non-com.kukuvm package ID unlocks self-compiled LAN/self-hosted host.
        assert!(!evaluate_mobile_self_account_only(
            "android",
            true,
            "org.example.custom",
            Some("org.example.custom.full"),
        ));
        assert!(!evaluate_mobile_self_account_only(
            "ios",
            true,
            "org.example.custom",
            Some("org.example.custom"),
        ));
        assert_eq!(
            expected_official_mobile_app_id("android", kuku_proto::AndroidApkFlavor::Full),
            Some("com.kukuvm.remote.full")
        );
        assert_eq!(
            expected_official_mobile_app_id("android", kuku_proto::AndroidApkFlavor::Agent),
            Some("com.kukuvm.remote.agent")
        );
        assert_eq!(
            expected_official_mobile_app_id("android", kuku_proto::AndroidApkFlavor::Controller),
            Some("com.kukuvm.remote")
        );
        assert_eq!(
            expected_official_mobile_app_id("windows", kuku_proto::AndroidApkFlavor::Full),
            None
        );
        assert_eq!(
            expected_official_mobile_app_id("ios", kuku_proto::AndroidApkFlavor::Controller),
            None
        );

        let base = std::env::temp_dir().join(format!(
            "kuku-pkg-check-{}",
            kuku_remote::now_epoch_ms()
        ));
        let off_dir = base.join("com.kukuvm.remote.full");
        let oss_dir = base.join("com.kukuvm.remote.oss");
        let alt_dir = base.join("org.example.myremote");
        let resigned_ios_dir = base.join("com.kukuvm.remote.AB12CD34EF");
        let _ = std::fs::create_dir_all(&off_dir);
        let _ = std::fs::create_dir_all(&oss_dir);
        let _ = std::fs::create_dir_all(&alt_dir);
        let _ = std::fs::create_dir_all(&resigned_ios_dir);
        assert!(is_exact_official_mobile_runtime_package(
            "android",
            kuku_proto::AndroidApkFlavor::Full,
            &off_dir
        ));
        assert!(!is_exact_official_mobile_runtime_package(
            "android",
            kuku_proto::AndroidApkFlavor::Full,
            &oss_dir
        ));
        assert!(!is_exact_official_mobile_runtime_package(
            "android",
            kuku_proto::AndroidApkFlavor::Full,
            &alt_dir
        ));
        assert!(is_exact_official_mobile_runtime_package(
            "ios",
            kuku_proto::AndroidApkFlavor::Controller,
            &resigned_ios_dir
        ));
        assert!(is_exact_official_mobile_runtime_package(
            "ios",
            kuku_proto::AndroidApkFlavor::Controller,
            &alt_dir
        ));
        assert!(is_exact_official_mobile_runtime_package(
            "windows",
            kuku_proto::AndroidApkFlavor::Full,
            &alt_dir
        ));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_unexplicit_user_home_upgrades_to_full_filesystem_while_explicit_choice_persists() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-fs-scope-migrate-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let staging = dir.join("staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(
            dir.join("host_security.json"),
            r#"{"filesystem_scope":"user_home"}"#,
        )
        .unwrap();

        let upgraded = LocalAgentHostBackend::new(
            "host-migrate".into(),
            "Migrate Host".into(),
            "macos".into(),
            staging.clone(),
            None,
        );
        assert_eq!(upgraded.current_filesystem_scope(), "full_filesystem");

        upgraded.set_filesystem_scope("user_home");
        assert_eq!(upgraded.current_filesystem_scope(), "user_home");

        let reloaded = LocalAgentHostBackend::new(
            "host-migrate".into(),
            "Migrate Host".into(),
            "macos".into(),
            staging,
            None,
        );
        assert_eq!(reloaded.current_filesystem_scope(), "user_home");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mobile_guard_overlay_mode_and_antifraud_ack_persist_and_enforce_owner_scope() {
        assert_eq!(normalize_mobile_guard_overlay_mode("expanded"), "expanded");
        assert_eq!(
            normalize_mobile_guard_overlay_mode("collapsed"),
            "collapsed"
        );
        assert_eq!(
            normalize_mobile_guard_overlay_mode("keep_alive_mini"),
            "keep_alive_mini"
        );
        assert_eq!(normalize_mobile_guard_overlay_mode("unknown"), "expanded");

        let staging = temp_staging_dir("mobile-guard-ack-persist");
        let backend = LocalAgentHostBackend::new(
            "android-guard-1".into(),
            "Guard Phone".into(),
            "android".into(),
            staging.clone(),
            Some("usr-owner-1".into()),
        );
        assert_eq!(backend.current_mobile_guard_overlay_mode(), "expanded");
        assert!(!backend.has_valid_mobile_antifraud_ack(Some("usr-owner-1"), true));
        assert!(!backend.has_valid_mobile_antifraud_ack(None, false));

        backend.set_mobile_guard_overlay_mode("keep_alive_mini");
        backend.record_mobile_antifraud_ack(Some("usr-owner-1"));

        let view = backend.status_view();
        assert_eq!(view.mobile_guard_overlay_mode, "keep_alive_mini");
        assert!(backend.has_valid_mobile_antifraud_ack(Some("usr-owner-1"), true));
        assert!(backend.has_valid_mobile_antifraud_ack(Some("usr-owner-1"), false));
        assert!(!backend.has_valid_mobile_antifraud_ack(Some("usr-other-2"), true));
        assert!(!backend.has_valid_mobile_antifraud_ack(None, true));
        assert!(!backend.has_valid_mobile_antifraud_ack(None, false));

        let reloaded = LocalAgentHostBackend::new(
            "android-guard-1".into(),
            "Guard Phone".into(),
            "android".into(),
            staging.clone(),
            Some("usr-owner-1".into()),
        );
        assert_eq!(
            reloaded.current_mobile_guard_overlay_mode(),
            "keep_alive_mini"
        );
        assert!(reloaded.has_valid_mobile_antifraud_ack(Some("usr-owner-1"), true));

        reloaded.clear_mobile_antifraud_ack();
        assert!(!reloaded.has_valid_mobile_antifraud_ack(Some("usr-owner-1"), true));
        assert!(!reloaded.has_valid_mobile_antifraud_ack(None, false));

        // Unsigned mobile LAN ack persists under the dedicated sentinel so restarting unsigned
        // LAN hosting remembers the quiz, while signing into any official account must re-ack.
        reloaded.record_mobile_antifraud_ack(None);
        assert!(reloaded.has_valid_mobile_antifraud_ack(None, true));
        assert!(!reloaded.has_valid_mobile_antifraud_ack(Some("usr-owner-1"), true));
        assert!(reloaded.has_valid_mobile_antifraud_ack(None, false));

        // Unsigned Android host allows physical-LAN mode and exposes local auth; signing in
        // immediately restores strict same-account-only mode.
        let unsigned = LocalAgentHostBackend::new(
            "android-lan-unsigned-1".into(),
            "LAN Phone".into(),
            "android".into(),
            staging.clone(),
            None,
        );
        assert!(unsigned.is_unsigned_mobile_lan_mode());
        assert!(unsigned.allows_unsigned_lan_mobile_hosting());
        assert!(unsigned.status_view().mobile_self_account_only);
        assert!(unsigned.status_view().dynamic_token.is_some());
        unsigned.shield_paused.store(false, Ordering::SeqCst);
        assert!(unsigned.allows_manual_approval());
        unsigned.set_bound_user_id(Some("usr-owner-1".into()));
        assert!(!unsigned.is_unsigned_mobile_lan_mode());
        assert!(!unsigned.allows_unsigned_lan_mobile_hosting());
        assert!(unsigned.status_view().dynamic_token.is_none());
        assert!(!unsigned.allows_manual_approval());

        let _ = fs::remove_dir_all(&staging);
    }

    #[test]
    fn media_projection_stopped_clears_stale_video_cache_and_h264_ready() {
        struct NoopUiPort;
        impl crate::ui_port::UiPort for NoopUiPort {
            fn emit_json(&self, _event: &str, _payload: serde_json::Value) {}
            fn request_exit(&self, _code: i32) {}
            fn stop_agent_sessions(&self, _stop_all: bool, _reason: &str) {}
        }

        let staging = temp_staging_dir("mp-stop-clear-video");
        let backend = LocalAgentHostBackend::new(
            "android-mp-video-1".into(),
            "Test Phone".into(),
            "android".into(),
            staging.clone(),
            Some("owner-mp".into()),
        );
        backend.shield_paused.store(false, Ordering::SeqCst);
        backend.android_capturing.store(true, Ordering::Relaxed);
        backend
            .android_h264_encoder_active
            .store(true, Ordering::Relaxed);
        backend.push_frame_video(
            1080,
            2400,
            0,
            true,
            false,
            Arc::new(vec![0, 0, 0, 1, 0x67, 0x64]),
        );

        assert!(backend.latest_video_frame("display-0", 0).is_some());
        assert!(should_report_android_native_h264_ring_ready(
            true, true, true, true, true
        ));

        backend.handle_android_disconnect_reason(&NoopUiPort, "media_projection_stopped");
        assert!(!backend.android_capturing.load(Ordering::Relaxed));
        assert!(backend.h264_queue.lock().unwrap().is_empty());
        assert!(backend.latest_idr_unit.lock().unwrap().is_none());
        assert!(backend.latest_video_frame("display-0", 0).is_none());
        assert!(!should_report_android_native_h264_ring_ready(
            backend.android_capturing.load(Ordering::Relaxed),
            true,
            true,
            true,
            true,
        ));

        let _ = fs::remove_dir_all(&staging);
    }

    #[test]
    fn android_rgba_fallback_reports_ring_not_ready_when_encoder_inactive_and_queues_empty() {
        assert!(!should_report_android_native_h264_ring_ready(
            true, true, false, false, false
        ));
        assert!(should_report_android_native_h264_ring_ready(
            true, true, true, false, false
        ));
        assert!(should_report_android_native_h264_ring_ready(
            true, true, false, true, false
        ));
        assert!(should_report_android_native_h264_ring_ready(
            true, true, false, false, true
        ));
    }

    #[test]
    fn android_auto_wake_throttles_across_video_and_keyframe_requests() {
        let staging = temp_staging_dir("android-auto-wake-throttle");
        let backend = LocalAgentHostBackend::new(
            "android-wake-1".into(),
            "MIUI Host".into(),
            "android".into(),
            staging.clone(),
            Some("owner-wake".into()),
        );
        backend.shield_paused.store(false, Ordering::SeqCst);
        backend.android_capturing.store(true, Ordering::Relaxed);

        // Screen ON -> no auto-wake triggered
        backend.android_screen_off.store(false, Ordering::Relaxed);
        assert!(!backend.maybe_auto_wake_android_screen());
        assert_eq!(backend.last_auto_wake_ms.load(Ordering::Relaxed), 0);

        // Screen OFF -> request_h264_keyframe triggers auto-wake once, then throttles for 2,500ms
        backend.android_screen_off.store(true, Ordering::Relaxed);
        backend.request_h264_keyframe("display-0");
        let first_wake_ms = backend.last_auto_wake_ms.load(Ordering::Relaxed);
        assert!(first_wake_ms > 0);
        assert!(!backend.maybe_auto_wake_android_screen());
        assert_eq!(
            backend.last_auto_wake_ms.load(Ordering::Relaxed),
            first_wake_ms
        );

        // Rewinding last_auto_wake_ms by >= 2,500ms allows latest_video_frame(after_seq == 0) to wake again
        backend
            .last_auto_wake_ms
            .store(first_wake_ms.saturating_sub(2_600), Ordering::Relaxed);
        let _ = backend.latest_video_frame("display-0", 0);
        assert!(backend.last_auto_wake_ms.load(Ordering::Relaxed) >= first_wake_ms);

        let _ = fs::remove_dir_all(&staging);
    }

    #[test]
    fn session_lock_on_disconnect_triggers_only_for_last_controller() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-lock-on-disconnect-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let staging = dir.join("staging");
        fs::create_dir_all(&staging).unwrap();

        let backend = LocalAgentHostBackend::new(
            "host-lock-disc".into(),
            "Lock Disconnect Host".into(),
            "macos".into(),
            staging,
            None,
        );
        backend.on_controller_connected("sess-1", "Ctrl 1", "macos", "127.0.0.1:5000", false);
        backend.on_controller_connected("sess-2", "Ctrl 2", "windows", "127.0.0.1:5001", false);
        backend.set_session_lock_on_disconnect("sess-1", true);
        backend.set_session_lock_on_disconnect("sess-2", true);

        // Non-last controller disconnect must NOT trigger lock
        backend.on_controller_disconnected("sess-1");
        assert_eq!(backend.test_disconnect_lock_count.load(Ordering::Relaxed), 0);

        // Last controller disconnect DOES trigger lock
        backend.on_controller_disconnected("sess-2");
        assert_eq!(backend.test_disconnect_lock_count.load(Ordering::Relaxed), 1);

        // Disabled lock_on_disconnect must NOT trigger lock on last disconnect
        backend.on_controller_connected("sess-3", "Ctrl 3", "linux", "127.0.0.1:5002", false);
        backend.set_session_lock_on_disconnect("sess-3", true);
        backend.set_session_lock_on_disconnect("sess-3", false);
        backend.on_controller_disconnected("sess-3");
        assert_eq!(backend.test_disconnect_lock_count.load(Ordering::Relaxed), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn reload_security_and_trust_from_disk_refreshes_vault_and_settings() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-reload-sec-trust-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let staging = dir.join("staging");
        fs::create_dir_all(&staging).unwrap();

        let backend = LocalAgentHostBackend::new(
            "host-reload-1".into(),
            "Reload Host".into(),
            "linux".into(),
            staging,
            None,
        );
        assert!(!backend.is_lan_only_mode());
        assert!(backend.list_trusted_controllers().is_empty());

        let sec = PersistedHostSecuritySettings {
            lan_only_mode: true,
            manual_approval_enabled: false,
            ..PersistedHostSecuritySettings::default()
        };
        fs::write(
            dir.join("host_security.json"),
            serde_json::to_string_pretty(&sec).unwrap(),
        )
        .unwrap();

        let sk = ed25519_dalek::SigningKey::from_bytes(&[7u8; 32]);
        let pk_hex = kuku_proto::hex_encode(sk.verifying_key().as_bytes());
        let disk_vault = kuku_remote::TrustedControllerVault::load_or_create(&dir).unwrap();
        disk_vault
            .enroll(
                "ctrl-disk-1",
                &pk_hex,
                "Disk Controller",
                "macos",
                Vec::new(),
                kuku_remote::now_epoch_ms(),
            )
            .unwrap();

        backend.reload_security_and_trust_from_disk();
        assert!(backend.is_lan_only_mode());
        assert!(!backend.manual_approval_enabled.load(Ordering::SeqCst));
        assert_eq!(backend.list_trusted_controllers().len(), 1);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_close_portal_on_idle_defaults_false_migrates_legacy_once_and_reloads() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-close-portal-idle-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let staging = dir.join("staging");
        fs::create_dir_all(&staging).unwrap();

        let legacy: PersistedHostSecuritySettings =
            serde_json::from_str("{}").expect("legacy JSON without linux_close_portal_on_idle");
        assert!(!legacy.linux_close_portal_on_idle);
        assert!(!legacy.migrated_linux_portal_idle_keep_open);

        let legacy_status: AgentHostStatusView = serde_json::from_str(
            r#"{"supported":true,"listening":false,"shield_paused":true,"krp_port":0,"bound_account_user_id":null,"blackout_enabled":false,"emergency_revoked_count":0,"last_disconnect_reason":null,"input_events_received":0,"launched_packages":[]}"#,
        )
        .expect("legacy AgentHostStatusView JSON without linux_close_portal_on_idle");
        assert!(!legacy_status.linux_close_portal_on_idle);

        // Pre-seed a v0.1.9.015-019 config that persisted `linux_close_portal_on_idle: true`
        // without the migration flag -> must migrate once back to `false`.
        fs::write(
            dir.join("host_security.json"),
            r#"{"linux_close_portal_on_idle":true}"#,
        )
        .unwrap();

        let backend = LocalAgentHostBackend::new(
            "host-portal-idle-1".into(),
            "Portal Idle Host".into(),
            "linux".into(),
            staging,
            None,
        );
        assert!(!backend.is_linux_close_portal_on_idle());
        assert!(!backend.status_view().linux_close_portal_on_idle);

        let migrated: PersistedHostSecuritySettings =
            serde_json::from_str(&fs::read_to_string(dir.join("host_security.json")).unwrap())
                .unwrap();
        assert!(!migrated.linux_close_portal_on_idle);
        assert!(migrated.migrated_linux_portal_idle_keep_open);

        // Acquire write guard after `new()` (which takes a read guard in tests) to avoid
        // same-thread RwLock deadlock while asserting the process-global atomic.
        let _portal_idle_write_guard = LINUX_PORTAL_IDLE_TEST_LOCK
            .write()
            .unwrap_or_else(|e| e.into_inner());
        backend.reload_security_and_trust_from_disk();
        assert!(!crate::desktop_host::is_linux_close_portal_on_idle());

        // After migration flag is set, an explicit user opt-in to `true` persists cleanly.
        let sec = PersistedHostSecuritySettings {
            linux_close_portal_on_idle: true,
            migrated_linux_portal_idle_keep_open: true,
            ..PersistedHostSecuritySettings::default()
        };
        fs::write(
            dir.join("host_security.json"),
            serde_json::to_string_pretty(&sec).unwrap(),
        )
        .unwrap();

        backend.reload_security_and_trust_from_disk();
        assert!(backend.is_linux_close_portal_on_idle());
        assert!(backend.status_view().linux_close_portal_on_idle);
        assert!(crate::desktop_host::is_linux_close_portal_on_idle());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_totp_backend_lifecycle_requires_password_and_updates_status() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-agent-host-totp-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let backend = LocalAgentHostBackend::new(
            "totp-desk-1".to_owned(),
            "TotpDesk".to_owned(),
            "macos".to_owned(),
            dir.clone(),
            None,
        );
        backend.set_security_pin(Some("Strong#1234".to_owned()));

        // Setup requires current static password when configured.
        assert!(backend.setup_host_totp(None).is_err());
        assert!(backend.setup_host_totp(Some("wrong")).is_err());
        let setup = backend.setup_host_totp(Some("Strong#1234")).unwrap();
        assert!(backend.status_view().host_totp_pending_setup);

        let secret = kuku_remote::base32_decode_nopad(&setup.secret_base32).unwrap();
        let step = kuku_remote::now_unix_secs() / 30;
        let confirm = backend
            .confirm_host_totp(
                &kuku_remote::compute_totp_for_step(&secret, step - 1),
                Some(kuku_proto::HostTotpMode::PasswordAndTotp),
            )
            .unwrap();
        assert!(confirm.enabled);
        assert_eq!(confirm.mode, kuku_proto::HostTotpMode::PasswordAndTotp);
        assert_eq!(confirm.recovery_codes.len(), 6);

        let st = backend.status_view();
        assert!(st.host_totp_enabled);
        assert_eq!(st.host_totp_mode, kuku_proto::HostTotpMode::PasswordAndTotp);
        assert_eq!(st.host_totp_recovery_codes_remaining, 6);
        assert!(!st.require_totp_for_trusted);
        assert!(!st.require_totp_for_same_account);

        // Policy update toggles require_totp_for_trusted, require_totp_even_with_piv, require_totp_for_same_account.
        let p = backend
            .set_host_totp_policy(None, Some(true), Some(true), Some(true))
            .unwrap();
        assert!(p.require_totp_for_trusted);
        assert!(p.require_totp_even_with_piv);
        assert!(p.require_totp_for_same_account);
        assert!(backend.requires_totp_for_same_account());

        // Reload preserves require_totp_for_same_account.
        backend.reload_security_and_trust_from_disk();
        assert!(backend.host_totp_status().require_totp_for_same_account);
        assert!(backend.requires_totp_for_same_account());

        // Disable requires static password + valid TOTP/recovery code.
        assert!(
            backend
                .disable_host_totp(None, Some(&kuku_remote::compute_totp_for_step(&secret, step)), None)
                .is_err()
        );
        let disabled = backend
            .disable_host_totp(
                Some("Strong#1234"),
                None,
                Some(&confirm.recovery_codes[0]),
            )
            .unwrap();
        assert!(!disabled.enabled);
        assert_eq!(disabled.mode, kuku_proto::HostTotpMode::Off);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hybrid_gfx_host_policy_defaults_true_and_persists_to_disk() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-agent-hybrid-gfx-policy-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);

        // Legacy host_security.json omitting allow_host_hybrid_gfx defaults to true.
        let legacy: PersistedHostSecuritySettings =
            serde_json::from_str("{}").expect("deserialize legacy security settings");
        assert!(legacy.allow_host_hybrid_gfx);

        let backend = LocalAgentHostBackend::new(
            "host-gfx-test".into(),
            "GFX Host".into(),
            "windows".into(),
            dir.join("staging"),
            None,
        );
        assert!(backend.allow_host_hybrid_gfx());
        assert!(backend.status_view().allow_host_hybrid_gfx);

        let _hybrid_gfx_write_guard = HYBRID_GFX_POLICY_TEST_LOCK
            .write()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!backend.set_allow_host_hybrid_gfx(false));
        assert!(!backend.allow_host_hybrid_gfx());
        assert!(!backend.status_view().allow_host_hybrid_gfx);
        assert!(!kuku_remote::gfx_hybrid::host_allows_hybrid_gfx());
        drop(_hybrid_gfx_write_guard);

        let reloaded = LocalAgentHostBackend::new(
            "host-gfx-test".into(),
            "GFX Host".into(),
            "windows".into(),
            dir.join("staging"),
            None,
        );
        assert!(!reloaded.allow_host_hybrid_gfx());
        assert!(!reloaded.status_view().allow_host_hybrid_gfx);

        // Restore global flag so parallel unit tests see default `true`.
        assert!(reloaded.set_allow_host_hybrid_gfx(true));
        assert!(kuku_remote::gfx_hybrid::host_allows_hybrid_gfx());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_video_encoder_preference_persists_and_syncs_runtime() {
        use kuku_remote::win_enc::{HostVideoEncoderBackendPref, HostVideoEncoderPreference};

        let dir = std::env::temp_dir().join(format!(
            "kuku-win-enc-pref-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);

        // Legacy host_security.json omitting video_encoder_preference defaults safely.
        let legacy: PersistedHostSecuritySettings =
            serde_json::from_str("{}").expect("deserialize legacy security settings");
        assert_eq!(legacy.video_encoder_preference, HostVideoEncoderPreference::default());
        assert_eq!(
            legacy.video_encoder_preference.backend,
            HostVideoEncoderBackendPref::Auto
        );
        assert!(legacy.video_encoder_preference.fallback_on_failure);

        let backend = LocalAgentHostBackend::new(
            "host-enc-test".into(),
            "Enc Host".into(),
            "windows".into(),
            dir.join("staging"),
            None,
        );
        let custom = HostVideoEncoderPreference {
            backend: HostVideoEncoderBackendPref::Nvenc,
            adapter_key: Some("  10de:1bb3:11d810de#0  ".into()),
            fallback_on_failure: false,
        };
        let _win_enc_write_guard = WIN_ENCODER_PREF_TEST_LOCK
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let saved = backend
            .set_video_encoder_preference(custom)
            .expect("save pref");
        assert_eq!(saved.adapter_key.as_deref(), Some("10de:1bb3:11d810de#0"));
        assert_eq!(kuku_remote::win_enc::active_win_encoder_preference(), saved);
        drop(_win_enc_write_guard);

        let reloaded = LocalAgentHostBackend::new(
            "host-enc-test".into(),
            "Enc Host".into(),
            "windows".into(),
            dir.join("staging"),
            None,
        );
        assert_eq!(reloaded.video_encoder_preference(), saved);

        let _win_enc_write_guard = WIN_ENCODER_PREF_TEST_LOCK
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let restored = reloaded
            .set_video_encoder_preference(HostVideoEncoderPreference::default())
            .expect("restore pref");
        assert_eq!(
            kuku_remote::win_enc::active_win_encoder_preference(),
            restored
        );
        drop(_win_enc_write_guard);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn enable_local_upnp_defaults_to_true_and_preserves_explicit_opt_out() {
        assert!(PersistedHostSecuritySettings::default().enable_local_upnp);

        let unset: PersistedHostSecuritySettings =
            serde_json::from_str("{}").expect("deserialize unset security settings");
        assert!(unset.enable_local_upnp);

        let opted_out: PersistedHostSecuritySettings =
            serde_json::from_str(r#"{"enable_local_upnp": false}"#)
                .expect("deserialize explicit upnp opt-out");
        assert!(!opted_out.enable_local_upnp);
    }

    #[test]
    fn evict_sessions_for_host_power_updates_kick_notice_without_pausing_shield() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-power-evict-test-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let backend = LocalAgentHostBackend::new(
            "host-power-test".into(),
            "Power Host".into(),
            "windows".into(),
            dir.join("staging"),
            None,
        );
        let prev_epoch = backend.session_kick_epoch();
        let prev_paused = backend.is_shield_paused();
        let _ = backend.evict_sessions_for_host_power(
            "host_power_suspend",
            "被控端已进入休眠，远程连接已自动断开",
        );
        assert_eq!(backend.session_kick_epoch(), prev_epoch + 1);
        assert_eq!(
            backend.session_kick_message(),
            (
                "host_power_suspend".to_owned(),
                "被控端已进入休眠，远程连接已自动断开".to_owned()
            )
        );
        assert_eq!(backend.is_shield_paused(), prev_paused);
        assert!(backend.kicked_client_cooldowns.lock().unwrap().is_empty());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_reboot_in_progress_guard_arms_and_expires() {
        HOST_REBOOT_IN_PROGRESS_UNTIL_MS.store(0, Ordering::Release);
        assert!(!is_host_reboot_in_progress());
        mark_host_reboot_in_progress(5_000);
        assert!(is_host_reboot_in_progress());
        HOST_REBOOT_IN_PROGRESS_UNTIL_MS.store(0, Ordering::Release);
        assert!(!is_host_reboot_in_progress());
    }

    #[test]
    fn portable_host_security_persistence_is_strictly_scoped_to_data_dir() {
        let base = std::env::temp_dir().join(format!(
            "kuku-portable-sec-guard-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        let portable_dir = base.join("portable-data");
        let nested_dir = portable_dir.join("host-sub");
        let outside_dir = base.join("outside-host");
        let _ = fs::create_dir_all(&nested_dir);
        let _ = fs::create_dir_all(&outside_dir);

        // Non-portable, non-read-only always persists.
        assert!(can_persist_host_security(false, false, false, &outside_dir, &portable_dir));
        // Read-only portable never persists.
        assert!(!can_persist_host_security(true, true, true, &portable_dir, &portable_dir));
        assert!(!can_persist_host_security(false, true, true, &portable_dir, &portable_dir));
        // Portable with portable_allow_host_mode = false never persists.
        assert!(!can_persist_host_security(true, false, false, &portable_dir, &portable_dir));
        // Portable with portable_allow_host_mode = true allows only portable_dir itself or its descendants.
        assert!(can_persist_host_security(true, false, true, &portable_dir, &portable_dir));
        assert!(can_persist_host_security(true, false, true, &nested_dir, &portable_dir));
        // Rejects paths outside portable_dir or using parent traversal.
        assert!(!can_persist_host_security(true, false, true, &outside_dir, &portable_dir));
        let traversal = portable_dir.join("..").join("nonexistent-escape");
        assert!(!can_persist_host_security(true, false, true, &traversal, &portable_dir));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn is_still_empty_for_gen_rejects_fast_reconnect() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-agent-host-gen-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let backend = LocalAgentHostBackend::new(
            "host-gen-test".into(),
            "Gen Host".into(),
            "linux".into(),
            dir.join("staging"),
            None,
        );
        let gen0 = backend.controller_connect_gen.load(Ordering::Acquire);
        assert!(backend.is_still_empty_for_gen(gen0));

        // Simulate a new controller reconnecting before disconnect teardown finishes.
        backend
            .controller_connect_gen
            .fetch_add(1, Ordering::AcqRel);
        assert!(!backend.is_still_empty_for_gen(gen0));

        let gen1 = backend.controller_connect_gen.load(Ordering::Acquire);
        assert!(backend.is_still_empty_for_gen(gen1));

        // Even on matching generation, a non-empty active_controllers list must block teardown.
        backend
            .active_controllers
            .write()
            .unwrap()
            .push(ActiveControllerSessionView {
                session_id: "sess-2".into(),
                client_device_id: None,
                client_name: "Controller 2".into(),
                client_platform: "linux".into(),
                peer_addr: "127.0.0.1:0".into(),
                is_relay: false,
                is_lan: true,
                connected_at_ms: 0,
                last_activity_kind: "stream_view".into(),
                last_activity_detail: None,
                last_activity_at_ms: 0,
            });
        assert!(!backend.is_still_empty_for_gen(gen1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn handoff_token_tolerates_lan_client_id_mismatch_when_pubkey_matches_and_does_not_burn_on_wrong_pubkey() {
        let dir = std::env::temp_dir().join(format!("kuku-handoff-tok-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        let backend = LocalAgentHostBackend::new(
            "host-tok-test".into(),
            "TestHost".into(),
            "linux".into(),
            dir.join("staging"),
            None,
        );
        let tok = "tok_test_abc123";
        let now = now_epoch_ms();
        {
            let mut armed = backend.armed_handoff_tokens.lock().unwrap();
            armed.push(ArmedHandoffLease {
                handoff_token: tok.to_owned(),
                session_id: "sess-1".to_owned(),
                client_id: "random-uuid-session-1".to_owned(),
                controller_pubkey_hex: Some("aa".repeat(32)),
                account_user_id: None,
                monitor_id: String::new(),
                stream_quality: None,
                max_fps: None,
                cursor_capture: None,
                issued_at_ms: now,
                expires_at_ms: now + 60_000,
            });
        }
        // Wrong pubkey must fail AND must NOT burn the token.
        let wrong_pk = "bb".repeat(32);
        let upper_pk = "AA".repeat(32);
        let lower_pk = "aa".repeat(32);
        assert!(!backend.verify_and_consume_handoff_token(
            tok,
            Some(wrong_pk.as_str()),
            "stable-device-id",
        ));
        assert_eq!(backend.armed_handoff_tokens.lock().unwrap().len(), 1);
        // Matching Ed25519 pubkey succeeds even when client_id switched from random UUID -> device_id.
        assert!(backend.verify_and_consume_handoff_token(
            tok,
            Some(upper_pk.as_str()),
            "stable-device-id",
        ));
        // Consumed after valid use (single-use replay rejected).
        assert_eq!(backend.armed_handoff_tokens.lock().unwrap().len(), 0);
        assert!(!backend.verify_and_consume_handoff_token(
            tok,
            Some(lower_pk.as_str()),
            "stable-device-id",
        ));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn initial_controller_activity_kind_uses_terminal_only_when_desktop_screen_capture_ungranted() {
        assert_eq!(initial_controller_activity_kind(true, false), "terminal_only");
        assert_eq!(initial_controller_activity_kind(true, true), "stream_view");
        assert_eq!(initial_controller_activity_kind(false, false), "stream_view");
        assert_eq!(initial_controller_activity_kind(false, true), "stream_view");
    }

    #[test]
    fn safety_notice_severity_rank_and_dispatch_decision_matrix() {
        assert_eq!(safety_notice_severity_rank("critical"), 2);
        assert_eq!(safety_notice_severity_rank("HIGH"), 2);
        assert_eq!(safety_notice_severity_rank(" block "), 2);
        assert_eq!(safety_notice_severity_rank("warning"), 1);
        assert_eq!(safety_notice_severity_rank("info"), 1);
        assert_eq!(safety_notice_severity_rank(""), 1);

        // Pre-connect (active_session_count == 0) always dispatches.
        assert!(should_dispatch_session_safety_notice(0, 0, 1, false));
        assert!(should_dispatch_session_safety_notice(0, 2, 1, false));

        // Active session: same/lower rank suppressed unless non-critical escalates to require_ack.
        assert!(should_dispatch_session_safety_notice(1, 0, 1, false));
        assert!(!should_dispatch_session_safety_notice(1, 1, 1, false));
        assert!(should_dispatch_session_safety_notice(1, 1, 1, true));
        assert!(should_dispatch_session_safety_notice(1, 1, 2, true));
        assert!(!should_dispatch_session_safety_notice(1, 2, 2, true));
        assert!(!should_dispatch_session_safety_notice(1, 2, 1, false));
        assert!(!should_dispatch_session_safety_notice(1, 2, 1, true));
    }

    #[test]
    fn session_safety_notice_dedup_lifecycle_across_connect_escalation_and_disconnect() {
        use kuku_remote::server::{RemoteHostBackend, SessionSafetyNotice};

        let dir = std::env::temp_dir().join(format!(
            "kuku-safety-notice-dedup-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let backend = LocalAgentHostBackend::new(
            "host-safety-test".into(),
            "Safety Host".into(),
            "android".into(),
            dir.join("staging"),
            None,
        );

        let warn_notice = SessionSafetyNotice {
            level: "warning".into(),
            code: "risk_warn".into(),
            title: "安全提醒".into(),
            body: "请确认对方身份".into(),
            require_ack: false,
            allow_dont_remind: false,
            peer_key: String::new(),
        };
        let high_notice = SessionSafetyNotice {
            level: "high".into(),
            code: "cross_border_mobile_control".into(),
            title: "高风险远控提醒".into(),
            body: "检测到高风险跨区控制".into(),
            require_ack: true,
            allow_dont_remind: true,
            peer_key: "u1:ctrl-1".into(),
        };

        // 1. Pre-connect RelayOpen delivers warning while active_controllers == 0:
        //    dispatched and records rank = 1.
        assert!(backend.check_and_record_session_safety_notice(&warn_notice));
        assert_eq!(
            backend.safety_notice_session_max_rank.load(Ordering::Acquire),
            1
        );

        // 2. 100ms later, KRP Hello completes -> on_controller_connected does NOT reset rank.
        backend.on_controller_connected("sess-1", "Controller A", "windows", "1.2.3.4:443", true);
        assert_eq!(backend.active_controller_count(), 1);
        assert_eq!(
            backend.safety_notice_session_max_rank.load(Ordering::Acquire),
            1
        );

        // 3. Background PunchHoleOffer repeats warning 30s / 5m later -> suppressed!
        assert!(!backend.check_and_record_session_safety_notice(&warn_notice));

        // 4. Severity escalates warning (1) -> high (2) -> dispatched and latches rank = 2.
        assert!(backend.check_and_record_session_safety_notice(&high_notice));
        assert_eq!(
            backend.safety_notice_session_max_rank.load(Ordering::Acquire),
            2
        );

        // 5. Subsequent high (2, require_ack=true) or warning (1) repeats in same session -> suppressed!
        assert!(!backend.check_and_record_session_safety_notice(&high_notice));
        assert!(!backend.check_and_record_session_safety_notice(&warn_notice));

        // 6. Second concurrent controller connects; first disconnects -> still 1 active, rank stays 2.
        backend.on_controller_connected("sess-2", "Controller B", "macos", "1.2.3.5:443", true);
        backend.on_controller_disconnected("sess-1");
        assert_eq!(backend.active_controller_count(), 1);
        assert_eq!(
            backend.safety_notice_session_max_rank.load(Ordering::Acquire),
            2
        );
        assert!(!backend.check_and_record_session_safety_notice(&high_notice));

        // 7. Last controller disconnects -> resets rank to 0 so the next separate session reminds again.
        backend.on_controller_disconnected("sess-2");
        assert_eq!(backend.active_controller_count(), 0);
        assert_eq!(
            backend.safety_notice_session_max_rank.load(Ordering::Acquire),
            0
        );
        assert!(backend.check_and_record_session_safety_notice(&high_notice));
        assert_eq!(
            backend.safety_notice_session_max_rank.load(Ordering::Acquire),
            2
        );

        // 8. Emergency disconnect also resets rank to 0.
        backend.on_controller_connected("sess-3", "Controller C", "android", "1.2.3.6:443", true);
        assert!(!backend.check_and_record_session_safety_notice(&high_notice));
        backend.disconnect_active_controllers("user_disconnect");
        assert_eq!(
            backend.safety_notice_session_max_rank.load(Ordering::Acquire),
            0
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn host_security_json_backward_compat_defaults_and_wol_readiness_gates() {
        let minimal: PersistedHostSecuritySettings = serde_json::from_str("{}").unwrap();
        assert!(minimal.dynamic_token_enabled);
        assert!(minimal.manual_approval_enabled);
        assert!(!minimal.require_verify_for_same_account);
        assert!(!minimal.allow_guest_power_control);
        assert!(!minimal.mcp_allowed);
        assert!(!minimal.allow_mic_uplink);
        assert_eq!(minimal.host_totp_mode, kuku_proto::HostTotpMode::Off);
        assert!(!minimal.require_totp_for_trusted);
        assert!(!minimal.require_totp_even_with_piv);
        assert!(!minimal.require_totp_for_same_account);
        assert!(minimal.allow_host_hybrid_gfx);
        assert!(minimal.sensitive_app_privacy_shield);
        assert_eq!(
            minimal.video_encoder_preference,
            kuku_remote::win_enc::HostVideoEncoderPreference::default()
        );

        assert_eq!(
            normalize_host_filesystem_scope("user_home", "windows"),
            "user_home"
        );
        assert_eq!(
            normalize_host_filesystem_scope("sandbox_shared", "macos"),
            "sandbox_shared"
        );
        assert_eq!(
            normalize_host_filesystem_scope("unknown_value", "android"),
            "sandbox_shared"
        );
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        assert_eq!(
            normalize_host_filesystem_scope("", "linux"),
            "full_filesystem"
        );

        let mut custom = PersistedHostSecuritySettings {
            filesystem_scope: "user_home".to_owned(),
            filesystem_scope_explicit: true,
            allow_mic_uplink: true,
            host_totp_mode: kuku_proto::HostTotpMode::PasswordAndTotp,
            require_totp_for_trusted: true,
            allow_host_hybrid_gfx: false,
            video_encoder_preference: kuku_remote::win_enc::HostVideoEncoderPreference {
                backend: kuku_remote::win_enc::HostVideoEncoderBackendPref::Nvenc,
                adapter_key: Some("10de:2684:00000000#0".to_owned()),
                fallback_on_failure: true,
            },
            wol_enabled: true,
            wol_selected_macs: vec!["aa-bb-cc-dd-ee-01".to_owned()],
            wol_broadcast_addrs: vec!["192.168.1.255".to_owned()],
            wol_bios_confirmed: true,
            wol_verified_at_ms: 1_700_000_000_000,
            wol_verified_macs: vec!["AA:BB:CC:DD:EE:01".to_owned()],
            wol_verified_os_ready: true,
            ..PersistedHostSecuritySettings::default()
        };
        let encoded = serde_json::to_string(&custom).unwrap();
        let decoded: PersistedHostSecuritySettings = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded.filesystem_scope, "user_home");
        assert!(decoded.filesystem_scope_explicit);
        assert!(decoded.allow_mic_uplink);
        assert_eq!(decoded.host_totp_mode, kuku_proto::HostTotpMode::PasswordAndTotp);
        assert!(decoded.require_totp_for_trusted);
        assert!(!decoded.allow_host_hybrid_gfx);
        assert_eq!(
            decoded.video_encoder_preference.adapter_key.as_deref(),
            Some("10de:2684:00000000#0")
        );

        let wol_ready = HostWolConfigState::from_persisted(&decoded);
        assert_eq!(
            wol_ready.registration_tuple(),
            (
                true,
                vec!["AA:BB:CC:DD:EE:01".to_owned()],
                vec!["192.168.1.255".to_owned()],
            )
        );

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            assert!(
                wol_ready
                    .is_ready_to_enable(&[], true)
                    .unwrap_err()
                    .contains("wol_macs_required")
            );
            assert!(
                wol_ready
                    .is_ready_to_enable(&["AA:BB:CC:DD:EE:99".to_owned()], true)
                    .unwrap_err()
                    .contains("wol_verification_required")
            );
            assert!(
                wol_ready
                    .is_ready_to_enable(&["AA:BB:CC:DD:EE:01".to_owned()], false)
                    .unwrap_err()
                    .contains("wol_bios_confirm_required")
            );
            assert!(
                wol_ready
                    .is_ready_to_enable(&["AA:BB:CC:DD:EE:01".to_owned()], true)
                    .is_ok()
            );
        }

        // Changing selected MACs without re-verifying must disarm WoL registration.
        custom.wol_selected_macs = vec!["AA:BB:CC:DD:EE:02".to_owned()];
        let wol_mismatch = HostWolConfigState::from_persisted(&custom);
        assert!(!wol_mismatch.enabled);
        assert_eq!(wol_mismatch.registration_tuple(), (false, Vec::new(), Vec::new()));
    }
}
