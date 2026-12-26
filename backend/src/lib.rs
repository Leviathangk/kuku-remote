//! `kuku-remote-app` (`KuKu远程`): 5-platform Tauri 2 client & Android 3-flavor application
//! (`docs/08-KUKU-REMOTE-ARCHITECTURE.md`).
//!
//! Architectural guarantees:
//! - **Zero hypervisor dependencies**: compiles on Windows, Linux, macOS, iOS, and Android without
//!   `kuku-qemu`, `kuku-image`, or `kuku-graphics`.
//! - **Compile-time flavor gating**: Cargo features `flavor-controller` (`com.kukuvm.remote`),
//!   `flavor-agent` (`com.kukuvm.remote.agent`), and `flavor-full` (`com.kukuvm.remote.full`)
//!   strip disabled roles at compile time.
//! - **100% shared domain logic**: reuses `kuku_core::InputDomainEvent` & `BUILTIN_PROFILES` for
//!   L3 keymap projection, `kuku_apk` for zero-external-binary `.apk`/`.apks` parsing, and
//!   `kuku_remote` for KRP v1 multi-host mesh streaming & native desktop shortcuts.

#[cfg(feature = "role-agent")]
pub mod agent_host;
#[cfg(feature = "cloud")]
pub mod app_sso;
pub mod autostart;
pub mod cloud_account;
pub mod desktop_host;
pub mod frame_ws;
pub mod keep_awake;
pub use keep_awake::KeepAwakeStatus;
#[cfg(any(target_os = "linux", test))]
mod appimage_host_libs;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod linux;
pub mod linux_service;
pub mod mic_uplink;
pub mod mobile_policy;
pub mod ops;
pub mod ota_rollback;
pub mod ota_updater;
pub mod pin_vault;
pub mod piv_auth;
pub mod plugin_host;
pub mod port_mapping;
#[cfg(feature = "cloud")]
pub mod qr_login;
pub mod ssh_fallback;
pub mod thread_guard;
pub mod totp_ops;
pub mod ui_port;
pub mod win_service;
pub mod win_vdd;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};

static GLOBAL_BACKEND_RT_HANDLE: OnceLock<tokio::runtime::Handle> = OnceLock::new();
static FALLBACK_BACKEND_RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();

#[cfg(test)]
pub(crate) static TEST_CLOUD_LEASE_LOCK: tokio::sync::Mutex<()> =
    tokio::sync::Mutex::const_new(());
static CLIPBOARD_FILE_SYNC_ENABLED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Returns whether explicit clipboard file-URL synchronization is enabled (default `false` so
/// macOS never triggers Desktop/Documents/Downloads TCC prompts unless the user opts in).
pub fn is_clipboard_file_sync_enabled() -> bool {
    CLIPBOARD_FILE_SYNC_ENABLED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Updates the process-wide opt-in toggle for clipboard file-URL synchronization.
pub fn set_clipboard_file_sync_enabled(enabled: bool) {
    CLIPBOARD_FILE_SYNC_ENABLED.store(enabled, std::sync::atomic::Ordering::Relaxed);
}

/// Registers the host application's Tokio runtime handle (Tauri async runtime or `cpui` runtime)
/// so synchronous or main-thread callbacks in `kuku-remote-backend` can spawn async tasks safely.
pub fn register_runtime_handle(handle: tokio::runtime::Handle) {
    kuku_remote::register_runtime_handle(handle.clone());
    let _ = GLOBAL_BACKEND_RT_HANDLE.set(handle);
}

/// Returns the active Tokio runtime handle without panicking when invoked from a non-Tokio thread
/// (such as OS main/UI threads, Tauri `.setup()`, or synchronous WebView command handlers).
pub fn runtime_handle() -> tokio::runtime::Handle {
    if let Ok(h) = tokio::runtime::Handle::try_current() {
        return h;
    }
    if let Some(h) = GLOBAL_BACKEND_RT_HANDLE.get() {
        return h.clone();
    }
    FALLBACK_BACKEND_RT
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_stack_size(8 * 1024 * 1024)
                .thread_name("kuku-backend-rt")
                .enable_all()
                .build()
                .expect("failed to build fallback kuku-remote-backend Tokio runtime")
        })
        .handle()
        .clone()
}

/// Spawns a background future onto the registered or active Tokio runtime without panicking when
/// called off-runtime.
pub fn spawn_bg<F>(fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    runtime_handle().spawn(fut)
}

use kuku_proto::{
    AndroidApkFlavor, DeviceMeshLease, EntitlementPolicy, RemoteAppLaunchUri,
    RemoteTargetSummary, TransportPathKind,
};
#[cfg(feature = "cloud")]
use kuku_remote::CloudMeshHandle;
use kuku_remote::{KrpRemoteClient, now_epoch_ms};
use serde::{Deserialize, Serialize};

pub use kuku_remote::{SavedHostBookmark, SavedHostEndpoint, SavedHostEndpointScope};

pub const AUTHORIZED_SESSION_LEASE_TTL_MS: u64 = 24 * 60 * 60 * 1000;

/// 24h in-memory session authorization lease recorded whenever a GUI or MCP connection succeeds.
/// Stores zero cleartext PINs in memory: any session PIN is immediately AEAD-sealed via
/// `kuku_remote::seal_pin` (`"enc:v1:..."`) and unsealed transiently on reconnect + zeroized.
#[derive(Debug, Clone)]
pub struct AuthorizedSessionLease {
    pub host_id: String,
    pub host_name: String,
    pub host_platform: String,
    pub direct_addr: Option<String>,
    pub mesh_node: Option<kuku_proto::MeshNodeSummary>,
    pub peer_code: Option<String>,
    pub host_identity_pubkey_hex: Option<String>,
    pub sealed_session_pin: Option<String>,
    pub expires_at_ms: u64,
}

fn default_trust_mode_str() -> String {
    "trusted".into()
}

fn default_idle_timeout_mins() -> u32 {
    30
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSessionView {
    pub signed_in: bool,
    pub email: Option<String>,
    pub display_name: Option<String>,
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_prefs_json: Option<String>,
    #[serde(default)]
    pub cloud_url: Option<String>,
    #[serde(default)]
    pub device_id: String,
    #[serde(skip_serializing, default)]
    pub access_token: Option<String>,
    #[serde(skip_serializing, default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub lease: Option<DeviceMeshLease>,
    pub policy: EntitlementPolicy,
    #[serde(default)]
    pub cloud_online: bool,
    #[serde(default)]
    pub cloud_error: Option<String>,
    #[serde(default = "default_trust_mode_str")]
    pub trust_mode: String,
    #[serde(default = "default_idle_timeout_mins")]
    pub temp_idle_timeout_mins: u32,
}

impl Default for AccountSessionView {
    fn default() -> Self {
        Self {
            signed_in: false,
            email: None,
            display_name: None,
            avatar: None,
            client_prefs_json: None,
            cloud_url: None,
            device_id: String::new(),
            access_token: None,
            refresh_token: None,
            lease: None,
            policy: EntitlementPolicy::pioneer_free(),
            cloud_online: false,
            cloud_error: None,
            trust_mode: "trusted".into(),
            temp_idle_timeout_mins: 30,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct BuildFlavorInfo {
    pub app_version: String,
    pub flavor: AndroidApkFlavor,
    pub application_id: String,
    pub supports_controller_ui: bool,
    pub supports_agent_target: bool,
    pub os_platform: String,
    #[serde(default)]
    pub cpu_arch: String,
    pub policy: EntitlementPolicy,
    #[serde(default)]
    pub is_community_build: bool,
    #[serde(default)]
    pub supports_cloud: bool,
    #[serde(default)]
    pub supports_trackpad_gestures: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConnectedHostView {
    pub host_id: String,
    pub host_name: String,
    pub host_platform: String,
    pub addr: String,
    pub connected: bool,
    pub transport_kind: TransportPathKind,
    pub rtt_ms: u32,
    pub policy: EntitlementPolicy,
    pub targets: Vec<RemoteTargetSummary>,
    #[serde(default)]
    pub host_app_version: Option<String>,
    #[serde(default)]
    pub supports_remote_ota: bool,
    #[serde(default)]
    pub is_lan: bool,
    pub direct_network: Option<kuku_remote::DirectNetwork>,
    #[serde(default)]
    pub effective_encryption_mode: kuku_proto::DirectCipherMode,
}

#[derive(Clone)]
pub struct HostHandoffGraceEntry {
    pub expires_at_ms: u64,
    pub handoff_token: String,
    pub preferred_endpoints: Vec<String>,
    pub monitor_id: String,
    pub prev_client: Option<Arc<KrpRemoteClient>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalPackagePreview {
    pub path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub sha256: String,
    pub is_split_bundle: bool,
    pub split_count: usize,
    pub package_name: String,
    pub app_label: String,
    pub version_name: String,
    pub native_abis: Vec<String>,
    pub arm64_compatible: bool,
    pub is_game: bool,
    pub recommended_orientation: String,
    pub icon_data_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteInstallOutcome {
    pub package_name: Option<String>,
    pub detail: String,
    pub instant_dedup_hit: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct BuiltinKeymapSummary {
    pub id: String,
    pub name: String,
    pub binding_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PendingControlApprovalView {
    pub request_id: String,
    pub client_name: String,
    pub client_platform: String,
    pub peer_addr: String,
    pub is_self_hosted: bool,
    pub expires_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ActiveControllerSessionView {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_device_id: Option<String>,
    pub client_name: String,
    pub client_platform: String,
    pub peer_addr: String,
    pub is_relay: bool,
    #[serde(default)]
    pub is_lan: bool,
    pub connected_at_ms: u64,
    pub last_activity_kind: String,
    #[serde(default)]
    pub last_activity_detail: Option<String>,
    pub last_activity_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentHostStatusView {
    pub supported: bool,
    #[serde(default)]
    pub host_id: String,
    #[serde(default)]
    pub host_name: String,
    pub listening: bool,
    pub shield_paused: bool,
    pub krp_port: u16,
    #[serde(default)]
    pub hosting_remembered: bool,
    #[serde(default)]
    pub remember_hosting_state: bool,
    #[serde(default)]
    pub launch_at_login: bool,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default)]
    pub silent_autostart: bool,
    #[serde(default)]
    pub headless_virtual_display: bool,
    #[serde(default)]
    pub linux_prefer_drm_capture: bool,
    #[serde(default = "default_linux_close_portal_on_idle_false")]
    pub linux_close_portal_on_idle: bool,
    #[serde(default)]
    pub active_controllers: Vec<ActiveControllerSessionView>,
    #[serde(default)]
    pub requires_pin: bool,
    #[serde(default)]
    pub has_static_pin: bool,
    #[serde(default)]
    pub has_custom_password: bool,
    #[serde(default)]
    pub dynamic_token_enabled: bool,
    #[serde(default)]
    pub dynamic_token: Option<String>,
    #[serde(default)]
    pub dynamic_token_expires_at_ms: u64,
    #[serde(default)]
    pub manual_approval_enabled: bool,
    #[serde(default)]
    pub require_verify_for_same_account: bool,
    #[serde(default)]
    pub self_hosted_security_enforced: bool,
    #[serde(default)]
    pub pending_approval: Option<PendingControlApprovalView>,
    #[serde(default)]
    pub restricted_settings_likely: bool,
    #[serde(default)]
    pub harmony_os_compat: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harmony_os_version: Option<String>,
    #[serde(default)]
    pub screen_capture_granted: bool,
    #[serde(default)]
    pub input_control_granted: bool,
    pub bound_account_user_id: Option<String>,
    pub blackout_enabled: bool,
    pub emergency_revoked_count: u64,
    pub last_disconnect_reason: Option<String>,
    pub input_events_received: u64,
    pub launched_packages: Vec<String>,
    #[serde(default)]
    pub allow_remote_terminal: bool,
    #[serde(default)]
    pub allow_guest_power_control: bool,
    #[serde(default)]
    pub filesystem_scope: String,
    #[serde(default)]
    pub all_files_access_granted: bool,
    #[serde(default)]
    pub mcp_allowed: bool,
    #[serde(default)]
    pub mcp_allow_terminal_exec: bool,
    #[serde(default)]
    pub mcp_allow_file_read: bool,
    #[serde(default)]
    pub mcp_allow_file_write: bool,
    #[serde(default)]
    pub mcp_allow_screen_capture: bool,
    #[serde(default)]
    pub mcp_allow_gui_input: bool,
    #[serde(default)]
    pub active_pty_sessions: u32,
    #[serde(default)]
    pub host_identity_pubkey_hex: Option<String>,
    #[serde(default)]
    pub trusted_controller_count: usize,
    #[serde(default)]
    pub lan_only_mode: bool,
    #[serde(default = "ui_pref_default_true")]
    pub lan_allow_overlay_mesh: bool,
    #[serde(default)]
    pub guard_banner_mode: String,
    #[serde(default)]
    pub mobile_guard_overlay_mode: String,
    #[serde(default = "ui_pref_default_true")]
    pub sensitive_app_privacy_shield: bool,
    #[serde(default)]
    pub allow_mic_uplink: bool,
    #[serde(default)]
    pub mic_uplink_supported: bool,
    #[serde(default)]
    pub mic_uplink_active: bool,
    #[serde(default)]
    pub mic_uplink_muted_by_host: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mic_uplink_controller_name: Option<String>,
    #[serde(default)]
    pub local_lan_ips: Vec<String>,
    #[serde(default)]
    pub allow_port_mapping: bool,
    #[serde(default)]
    pub port_mapping_scope: String,
    #[serde(default)]
    pub active_port_mapping_streams: u32,
    #[serde(default)]
    pub custom_p2p_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub external_wan_host: Option<String>,
    #[serde(default)]
    pub external_wan_port: u16,
    #[serde(default)]
    pub enable_local_upnp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upnp_mapped_addr: Option<String>,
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
    pub require_piv_hardware_controller: bool,
    #[serde(default)]
    pub agent_only_mode_enabled: bool,
    #[serde(default)]
    pub mobile_self_account_only: bool,
    #[serde(default)]
    pub mobile_antifraud_acked: bool,
    #[serde(default)]
    pub mobile_antifraud_required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_client_country: Option<String>,
    #[serde(default)]
    pub host_totp_enabled: bool,
    #[serde(default)]
    pub host_totp_mode: kuku_proto::HostTotpMode,
    #[serde(default)]
    pub host_totp_pending_setup: bool,
    #[serde(default)]
    pub host_totp_recovery_codes_remaining: usize,
    #[serde(default)]
    pub require_totp_for_trusted: bool,
    #[serde(default)]
    pub require_totp_even_with_piv: bool,
    #[serde(default)]
    pub require_totp_for_same_account: bool,
    #[serde(default = "ui_pref_default_true")]
    pub allow_host_hybrid_gfx: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HostTotpStatusView {
    pub enabled: bool,
    pub mode: kuku_proto::HostTotpMode,
    pub pending_setup: bool,
    pub recovery_codes_remaining: usize,
    pub require_totp_for_trusted: bool,
    pub require_totp_even_with_piv: bool,
    #[serde(default)]
    pub require_totp_for_same_account: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostTotpSetupView {
    pub secret_base32: String,
    pub otpauth_uri: String,
    pub digits: u8,
    pub period: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostTotpConfirmView {
    pub enabled: bool,
    pub mode: kuku_proto::HostTotpMode,
    pub recovery_codes: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostTotpRecoveryCodesView {
    pub recovery_codes: Vec<String>,
    pub recovery_codes_remaining: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct FrameWsTicketView {
    pub port: u16,
    pub ticket: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteTerminalAttachedView {
    pub summary: kuku_proto::RemoteTerminalSummary,
    pub term_num: u16,
    pub hydrate_mode: String,
    pub payload_base64: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteTerminalPollView {
    pub data_base64: String,
    pub latest_offset: Option<u64>,
    pub exit_code: Option<i32>,
    pub exit_reason: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteTerminalEnvView {
    pub target_id: String,
    pub ready: bool,
    pub mux_backend: String,
    pub mux_version: Option<String>,
    pub available_shells: Vec<String>,
    pub default_shell: String,
    pub user_logged_in: bool,
    pub screen_locked: bool,
    pub access_verified: bool,
    pub supports_local_co_view: bool,
    pub os_platform: String,
    pub hint: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteTerminalVerifyView {
    pub target_id: String,
    pub verified: bool,
    pub attempts_used: u8,
    pub max_attempts: u8,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageTabEntry {
    pub host_id: String,
    pub target_id: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageWindowTabsPayload {
    pub window_label: String,
    pub tabs: Vec<StageTabEntry>,
    pub active_index: usize,
    pub dedicated_slot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageWindowSummary {
    pub window_label: String,
    pub active_host_id: String,
    pub active_title: String,
    pub tabs: Vec<StageTabEntry>,
    pub dedicated_slot: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageTabDropProbeResult {
    pub target_window_label: Option<String>,
    pub target_window_title: Option<String>,
    pub insert_index: Option<usize>,
    pub can_detach: bool,
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize)]
pub struct StageWindowViewportRect {
    pub left_css: f64,
    pub top_css: f64,
    pub width_css: f64,
    pub height_css: f64,
    pub css_rot_deg: i32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageTabDropActionResult {
    pub action: String,
    pub target_window_label: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageTabMergeHoverEvent {
    pub active: bool,
    pub source_window_label: Option<String>,
    pub host_id: Option<String>,
    pub title: Option<String>,
    pub insert_index: Option<usize>,
}

#[derive(Clone, Debug)]
pub struct StandaloneWindowBinding {
    pub slot_key: String,
    pub host_id: String,
    pub target_id: String,
    pub tabs: Vec<StageTabEntry>,
    pub active_index: usize,
    pub dedicated_slot: bool,
    pub last_focused_seq: u64,
    pub building: bool,
}

impl StandaloneWindowBinding {
    pub fn sync_active_fields(&mut self) {
        if self.tabs.is_empty() {
            self.active_index = 0;
            self.host_id.clear();
            self.target_id.clear();
            if !self.slot_key.starts_with("standalone::") {
                self.slot_key.clear();
            }
            return;
        }
        if self.active_index >= self.tabs.len() {
            self.active_index = self.tabs.len() - 1;
        }
        let active = &self.tabs[self.active_index];
        self.host_id = active.host_id.clone();
        self.target_id = active.target_id.clone();
        if !self.slot_key.starts_with("standalone::") {
            self.slot_key = format!("vm::{}::{}", self.host_id, self.target_id);
        }
    }

    pub fn active_tab(&self) -> Option<&StageTabEntry> {
        if self.tabs.is_empty() {
            None
        } else {
            self.tabs.get(self.active_index.min(self.tabs.len() - 1))
        }
    }

    pub fn to_tabs_payload(&self, window_label: &str) -> StageWindowTabsPayload {
        let active_index = if self.tabs.is_empty() {
            0
        } else {
            self.active_index.min(self.tabs.len() - 1)
        };
        StageWindowTabsPayload {
            window_label: window_label.to_owned(),
            tabs: self.tabs.clone(),
            active_index,
            dedicated_slot: self.dedicated_slot,
        }
    }
}

#[cfg(not(mobile))]
#[derive(Clone, Debug)]
pub struct UntrackedWindowHost {
    pub host_id: String,
    pub target_ids: Vec<String>,
    pub other_viewing: bool,
}

#[cfg(any(not(mobile), test))]
#[derive(Clone, Debug)]
pub struct TransferredStageTabOutcome {
    pub removed_tab: StageTabEntry,
    pub src_emptied: bool,
    pub src_has_more_for_host: bool,
    pub src_payload: Option<(StageWindowTabsPayload, String, String)>,
    pub dst_payload: StageWindowTabsPayload,
    pub dst_title: String,
}

#[derive(Clone, Debug)]
pub struct RemovedStageTabOutcome {
    pub removed_tab: StageTabEntry,
    pub remaining_count: usize,
    pub remaining_has_same_host: bool,
    pub next_payload: Option<(StageWindowTabsPayload, String, String)>,
}

#[cfg(any(not(mobile), test))]
#[derive(Clone, Debug)]
pub struct MergedAllWindowsOutcome {
    pub sources: Vec<(String, Vec<String>)>,
    pub dst_payload: StageWindowTabsPayload,
    pub dst_title: String,
}

#[derive(Clone, Debug)]
pub struct WindowDisplaySlotBinding {
    pub slot: u16,
    pub bound_target: Arc<Mutex<Option<String>>>,
}

#[derive(Clone, Debug)]
pub struct SilentUpgradeBackoffState {
    pub failures: u32,
    pub next_allowed_at: std::time::Instant,
    pub last_udp_rebind_at: Option<std::time::Instant>,
    pub udp_rebind_failures: u32,
}

pub use kuku_remote::mobile_antifraud::{
    MobileAntiFraudQuizOptionView, MobileAntiFraudQuizSubmitView, MobileAntiFraudQuizView,
    MobileAntiFraudStepAdvanceView, MobileAntiFraudWarningView,
    MobileHostAntiFraudChallengeState, MobileHostAntiFraudChallengeView,
};

pub struct RemoteAppState {
    pub data_dir: PathBuf,
    pub device_id: String,
    pub device_pubkey_hex: String,
    pub clients: Arc<Mutex<HashMap<String, Arc<KrpRemoteClient>>>>,
    pub connect_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    pub silent_upgrade_backoff: Mutex<HashMap<String, SilentUpgradeBackoffState>>,
    pub standalone_windows: Mutex<HashMap<String, StandaloneWindowBinding>>,
    pub active_window_streams: Mutex<HashMap<String, String>>,
    pub window_display_slots: Mutex<HashMap<(String, String), WindowDisplaySlotBinding>>,
    pub created_virtual_displays: Mutex<HashMap<String, Vec<String>>>,
    pub device_route_overrides:
        RwLock<HashMap<String, kuku_remote::p2p_config::ConnectionRouteMode>>,
    pub last_net_reset_nic_hash: std::sync::atomic::AtomicU64,
    pub frame_ws_port: std::sync::atomic::AtomicU16,
    pub frame_ws_tickets: frame_ws::FrameWsTicketStore,
    pub ios_pip_gen: Arc<std::sync::atomic::AtomicU64>,
    pub mcp_http_port: std::sync::atomic::AtomicU16,
    pub mcp_engine: Mutex<Option<Arc<kuku_remote::McpAdapterEngine>>>,
    pub bookmarks: RwLock<Vec<SavedHostBookmark>>,
    pub discovered_lan_hosts: RwLock<HashMap<String, String>>,
    pub authorized_leases: RwLock<HashMap<String, AuthorizedSessionLease>>,
    pub pending_auth_sealed_pins: Mutex<HashMap<String, (String, u64)>>,
    pub handoff_grace: Mutex<HashMap<String, HostHandoffGraceEntry>>,
    pub recently_kicked_hosts: Mutex<HashMap<String, (std::time::Instant, String)>>,
    pub startup_handoff_armed: std::sync::atomic::AtomicBool,
    pub account: RwLock<AccountSessionView>,
    pub cloud: cloud_account::CloudRuntimeState,
    pub standby_sh_config: RwLock<Option<kuku_remote::StandbySelfHostedConfig>>,
    pub standby_sh_shutdown: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    pub standby_sh_telemetry: Arc<RwLock<kuku_remote::SelfHostedStandbyLiveState>>,
    pub self_hosted_relays: RwLock<Vec<kuku_proto::SelfHostedRelayNode>>,
    pub network_proxy: RwLock<kuku_remote::system_proxy::NetworkProxySettings>,
    pub ui_preferences: RwLock<UiPreferencesView>,
    pub stage_window_viewports: RwLock<HashMap<String, StageWindowViewportRect>>,
    pub pending_launch: Mutex<Option<RemoteAppLaunchUri>>,
    pub pending_packages: Mutex<Vec<String>>,
    pub mobile_host_antifraud_challenge: Mutex<Option<MobileHostAntiFraudChallengeState>>,
    pub port_mapping: Arc<port_mapping::PortMappingCoordinator>,
    pub piv: Arc<piv_auth::PivSessionController>,
    pub local_ssh_fallbacks: RwLock<BTreeMap<String, kuku_remote::DeviceSshFallbackConfig>>,
    pub cloud_ssh_fallbacks: RwLock<BTreeMap<String, kuku_remote::DeviceSshFallbackConfig>>,
    #[cfg(feature = "ssh-fallback")]
    pub ssh_sessions: Arc<kuku_remote::SshFallbackSessionManager>,
    pub ui_port: RwLock<Arc<dyn ui_port::UiPort>>,
    #[cfg(feature = "role-agent")]
    pub agent_backend: Arc<agent_host::LocalAgentHostBackend>,
}

impl RemoteAppState {
    pub fn ui_port(&self) -> Arc<dyn ui_port::UiPort> {
        self.ui_port
            .read()
            .map(|g| Arc::clone(&*g))
            .unwrap_or_else(|_| Arc::new(ui_port::NoopUiPort))
    }

    pub fn set_ui_port(&self, port: Arc<dyn ui_port::UiPort>) {
        if let Ok(mut g) = self.ui_port.write() {
            *g = port;
        }
    }

    pub fn set_device_route_override(
        &self,
        host_id: &str,
        mode: Option<kuku_remote::p2p_config::ConnectionRouteMode>,
    ) {
        let clean = host_id.trim();
        if clean.is_empty() {
            return;
        }
        if let Ok(mut g) = self.device_route_overrides.write() {
            match mode {
                Some(m) => {
                    g.insert(clean.to_owned(), m);
                }
                None => {
                    g.remove(clean);
                }
            }
        }
    }

    pub fn device_route_override(
        &self,
        host_id: &str,
    ) -> Option<kuku_remote::p2p_config::ConnectionRouteMode> {
        let clean = host_id.trim();
        if clean.is_empty() {
            return None;
        }
        self.device_route_overrides
            .read()
            .ok()
            .and_then(|g| g.get(clean).copied())
    }

    pub fn is_lan_only_mode(&self) -> bool {
        #[cfg(feature = "role-agent")]
        {
            self.agent_backend.is_lan_only_mode()
        }
        #[cfg(not(feature = "role-agent"))]
        {
            false
        }
    }

    pub fn is_lan_allow_overlay_mesh(&self) -> bool {
        #[cfg(feature = "role-agent")]
        {
            self.agent_backend.is_lan_allow_overlay_mesh()
        }
        #[cfg(not(feature = "role-agent"))]
        {
            true
        }
    }
    pub fn shutdown_cloud(&self) {
        self.cloud.shutdown();
    }

    #[cfg(feature = "cloud")]
    pub fn replace_cloud_handle(&self, next: Option<CloudMeshHandle>) {
        self.cloud.replace_handle(next);
    }

    pub fn connect_lock_for(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        if let Ok(mut g) = self.connect_locks.lock() {
            return Arc::clone(
                g.entry(key.to_owned())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            );
        }
        Arc::new(tokio::sync::Mutex::new(()))
    }

    pub fn record_window_stream(&self, window_label: &str, host_id: &str) {
        if let Ok(mut ws) = self.active_window_streams.lock() {
            ws.insert(window_label.to_owned(), host_id.to_owned());
        }
        if is_standalone_remote_window_label(window_label)
            && let Ok(mut wins) = self.standalone_windows.lock()
            && let Some(entry) = wins.get_mut(window_label)
            && entry.host_id.is_empty()
        {
            entry.host_id = host_id.to_owned();
        }
    }

    pub fn clear_window_stream(
        &self,
        window_label: &str,
        expected_host_id: Option<&str>,
    ) -> Option<String> {
        let mut ws = self.active_window_streams.lock().ok()?;
        if let Some(expected) = expected_host_id
            && ws.get(window_label).is_some_and(|cur| cur != expected)
        {
            return None;
        }
        ws.remove(window_label)
    }

    pub fn clear_all_streams_for_host(&self, host_id: &str) {
        if let Ok(mut ws) = self.active_window_streams.lock() {
            ws.retain(|_, h| h != host_id);
        }
        if let Ok(mut slots) = self.window_display_slots.lock() {
            slots.retain(|(_, h), _| h != host_id);
        }
    }

    pub fn record_created_virtual_display(&self, host_id: &str, target_id: &str) {
        let hid = host_id.trim();
        let tid = target_id.trim();
        if hid.is_empty() || tid.is_empty() {
            return;
        }
        if let Ok(mut map) = self.created_virtual_displays.lock() {
            let list = map.entry(hid.to_owned()).or_default();
            if !list.iter().any(|existing| existing == tid) {
                list.push(tid.to_owned());
            }
        }
    }

    pub fn untrack_created_virtual_display(&self, host_id: &str, target_id: &str) {
        let hid = host_id.trim();
        let tid = target_id.trim();
        if hid.is_empty() {
            return;
        }
        if let Ok(mut map) = self.created_virtual_displays.lock() {
            if tid.is_empty() || tid.eq_ignore_ascii_case("all") {
                map.remove(hid);
            } else if let Some(list) = map.get_mut(hid) {
                list.retain(|existing| existing != tid);
                if list.is_empty() {
                    map.remove(hid);
                }
            }
        }
    }

    pub fn take_created_virtual_displays_for_host(&self, host_id: &str) -> Vec<String> {
        let hid = host_id.trim();
        if hid.is_empty() {
            return Vec::new();
        }
        self.created_virtual_displays
            .lock()
            .ok()
            .and_then(|mut map| map.remove(hid))
            .unwrap_or_default()
    }

    pub fn take_created_virtual_display(&self, host_id: &str, target_id: &str) -> bool {
        let hid = host_id.trim();
        let tid = target_id.trim();
        if hid.is_empty() || tid.is_empty() {
            return false;
        }
        if let Ok(mut map) = self.created_virtual_displays.lock()
            && let Some(list) = map.get_mut(hid)
            && let Some(pos) = list.iter().position(|existing| existing == tid)
        {
            list.remove(pos);
            if list.is_empty() {
                map.remove(hid);
            }
            return true;
        }
        false
    }

    pub fn update_standalone_window_target(
        &self,
        window_label: &str,
        host_id: &str,
        target_id: &str,
    ) {
        let tid = target_id.trim();
        let hid = host_id.trim();
        if tid.is_empty() || !is_standalone_remote_window_label(window_label) {
            return;
        }
        if let Ok(mut wins) = self.standalone_windows.lock()
            && let Some(entry) = wins.get_mut(window_label)
        {
            if !entry.tabs.is_empty() {
                let mut updated_active = false;
                if let Some(active) = entry.tabs.get_mut(entry.active_index)
                    && (hid.is_empty() || active.host_id == hid)
                {
                    active.target_id = tid.to_owned();
                    updated_active = true;
                } else if !hid.is_empty()
                    && let Some(tab) = entry.tabs.iter_mut().find(|t| t.host_id == hid)
                {
                    tab.target_id = tid.to_owned();
                }
                if updated_active {
                    entry.sync_active_fields();
                }
                return;
            }
            if hid.is_empty() || entry.host_id.is_empty() || entry.host_id == hid {
                entry.target_id = tid.to_owned();
                if !entry.host_id.is_empty() && entry.slot_key.starts_with("vm::") {
                    entry.slot_key = format!("vm::{}::{}", entry.host_id, tid);
                }
            }
        }
    }

    pub fn is_live_window_label(&self, label: &str) -> bool {
        #[cfg(mobile)]
        {
            label == "main"
        }
        #[cfg(not(mobile))]
        {
            self.ui_port().has_window(label)
                || self
                    .standalone_windows
                    .lock()
                    .ok()
                    .is_some_and(|m| m.get(label).is_some_and(|e| e.building))
        }
    }

    /// Resolves or allocates a per-window display stream slot (`0` primary, `1..=15` secondary)
    /// for `(window_label, host_id)` and updates its live `bound_target` when `target_id` is provided.
    pub fn resolve_or_assign_window_display_slot(
        &self,
        window_label: &str,
        host_id: &str,
        target_id: Option<&str>,
        dedicated_slot: bool,
        client: Option<&KrpRemoteClient>,
    ) -> WindowDisplaySlotBinding {
        let clean_hid = host_id.trim();
        let clean_tid = target_id.map(str::trim).filter(|s| !s.is_empty());
        let Ok(mut map) = self.window_display_slots.lock() else {
            return WindowDisplaySlotBinding {
                slot: 0,
                bound_target: Arc::new(Mutex::new(clean_tid.map(str::to_owned))),
            };
        };
        map.retain(|(lbl, _), _| lbl == window_label || self.is_live_window_label(lbl));
        let key = (window_label.to_owned(), clean_hid.to_owned());
        if let Some(existing) = map.get(&key).cloned() {
            if let Some(tid) = clean_tid
                && let Ok(mut bt) = existing.bound_target.lock()
            {
                *bt = Some(tid.to_owned());
            }
            return existing;
        }

        let slot0_taken = map
            .iter()
            .any(|((lbl, hid), b)| hid == clean_hid && lbl != window_label && b.slot == 0);
        let slot = if !dedicated_slot && !slot0_taken {
            0
        } else {
            let used_slots: std::collections::HashSet<u16> = map
                .iter()
                .filter(|((_, hid), _)| hid == clean_hid)
                .map(|(_, b)| b.slot)
                .collect();
            client
                .zip(clean_tid)
                .map(|(c, tid)| c.allocate_or_get_target_slot(tid))
                .filter(|s| (1..=15).contains(s) && !used_slots.contains(s))
                .or_else(|| (1u16..=15).find(|s| !used_slots.contains(s)))
                .unwrap_or(1)
        };
        let bound_target = Arc::new(Mutex::new(clean_tid.map(str::to_owned)));
        let binding = WindowDisplaySlotBinding { slot, bound_target };
        map.insert(key, binding.clone());
        binding
    }

    /// Removes the display stream slot binding for `(window_label, host_id)` and returns
    /// `(removed_binding, any_other_live_window_holds_slot0)`.
    pub fn take_window_display_slot(
        &self,
        window_label: &str,
        host_id: &str,
    ) -> Option<(WindowDisplaySlotBinding, bool)> {
        let clean_hid = host_id.trim();
        let mut map = self.window_display_slots.lock().ok()?;
        map.retain(|(lbl, _), _| lbl == window_label || self.is_live_window_label(lbl));
        let removed = map.remove(&(window_label.to_owned(), clean_hid.to_owned()))?;
        let other_slot0 = map
            .iter()
            .any(|((lbl, hid), b)| hid == clean_hid && lbl != window_label && b.slot == 0);
        Some((removed, other_slot0))
    }

    /// Detaches and unsubscribes any per-window display stream slots owned by `window_label` when
    /// that window closes or hides to tray while other windows remain connected to the same host.
    pub fn detach_window_display_slots_async(&self, window_label: &str) {
        let detached: Vec<(String, WindowDisplaySlotBinding, bool)> = {
            let Ok(mut map) = self.window_display_slots.lock() else {
                return;
            };
            map.retain(|(lbl, _), _| lbl == window_label || self.is_live_window_label(lbl));
            let keys: Vec<(String, String)> = map
                .keys()
                .filter(|(lbl, _)| lbl == window_label)
                .cloned()
                .collect();
            let mut out = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(binding) = map.remove(&key) {
                    let other_slot0 = map
                        .iter()
                        .any(|((_, hid), b)| hid == &key.1 && b.slot == 0);
                    out.push((key.1, binding, other_slot0));
                }
            }
            out
        };
        for (hid, binding, other_slot0) in detached {
            let Some(cli) = self
                .clients
                .lock()
                .ok()
                .and_then(|m| m.get(&hid).cloned())
                .filter(|c| c.is_connected())
            else {
                continue;
            };
            if binding.slot >= 1 {
                if let Some(tid) = binding.bound_target.lock().ok().and_then(|g| g.clone()) {
                    let _ = cli.release_target_slot(&tid);
                }
                let slot = binding.slot;
                crate::spawn_bg(async move {
                    let _ = cli.unsubscribe_stream_slot(slot).await;
                });
            } else if !other_slot0 {
                crate::spawn_bg(async move {
                    let _ = cli.unsubscribe_stream().await;
                });
            }
        }
    }

    pub fn clear_silent_upgrade_backoff(&self, host_id: &str) {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut g) = self.silent_upgrade_backoff.lock() {
            g.remove(trimmed);
        }
    }

    pub fn record_handoff_grace(
        &self,
        host_id: &str,
        handoff_token: String,
        preferred_endpoints: Vec<String>,
        monitor_id: String,
        prev_client: Option<Arc<KrpRemoteClient>>,
        ttl_ms: u64,
    ) {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return;
        }
        let now_ms = now_epoch_ms();
        if let Ok(mut map) = self.handoff_grace.lock() {
            map.retain(|_, e| e.expires_at_ms > now_ms);
            let merged_prev = prev_client
                .or_else(|| map.get(trimmed).and_then(|existing| existing.prev_client.clone()));
            map.insert(
                trimmed.to_owned(),
                HostHandoffGraceEntry {
                    expires_at_ms: now_ms.saturating_add(ttl_ms),
                    handoff_token,
                    preferred_endpoints,
                    monitor_id,
                    prev_client: merged_prev,
                },
            );
        }
    }

    pub fn attach_prev_client_to_handoff_grace(
        &self,
        host_id: &str,
        prev_client: Arc<KrpRemoteClient>,
    ) {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return;
        }
        let now_ms = now_epoch_ms();
        if let Ok(mut map) = self.handoff_grace.lock() {
            map.retain(|_, e| e.expires_at_ms > now_ms);
            if let Some(entry) = map.get_mut(trimmed) {
                if entry.prev_client.is_none() {
                    entry.prev_client = Some(prev_client);
                }
            } else {
                map.insert(
                    trimmed.to_owned(),
                    HostHandoffGraceEntry {
                        expires_at_ms: now_ms.saturating_add(15_000),
                        handoff_token: String::new(),
                        preferred_endpoints: Vec::new(),
                        monitor_id: String::new(),
                        prev_client: Some(prev_client),
                    },
                );
            }
        }
    }

    pub fn lookup_handoff_grace(&self, host_id: &str) -> Option<HostHandoffGraceEntry> {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let now_ms = now_epoch_ms();
        let mut map = self.handoff_grace.lock().ok()?;
        map.retain(|_, e| e.expires_at_ms > now_ms);
        map.get(trimmed).cloned()
    }

    pub fn is_host_in_handoff_grace(&self, host_id: &str) -> bool {
        self.lookup_handoff_grace(host_id).is_some()
    }

    pub fn clear_handoff_grace(&self, host_id: &str) {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut map) = self.handoff_grace.lock() {
            map.remove(trimmed);
        }
    }

    pub fn clear_all_handoff_grace(&self) {
        if let Ok(mut map) = self.handoff_grace.lock() {
            map.clear();
        }
    }

    /// Periodic 7×24h hygiene pass evicting expired transient entries, disconnecting stale
    /// handoff clients, pruning uncontended connect locks, and capping backoff/cache maps.
    pub fn sweep_expired_transient_maps(&self) {
        let now_ms = now_epoch_ms();
        let now_inst = std::time::Instant::now();

        let mut evicted_clients: Vec<Arc<KrpRemoteClient>> = Vec::new();
        if let Ok(mut map) = self.handoff_grace.lock() {
            map.retain(|_, entry| {
                if entry.expires_at_ms > now_ms {
                    true
                } else {
                    if let Some(prev) = entry.prev_client.take() {
                        evicted_clients.push(prev);
                    }
                    false
                }
            });
        }
        for prev in evicted_clients {
            prev.disconnect();
        }

        if let Ok(mut locks) = self.connect_locks.lock() {
            locks.retain(|_, lock| Arc::strong_count(lock) > 1);
        }

        if let Ok(mut backoff) = self.silent_upgrade_backoff.lock() {
            let max_age = std::time::Duration::from_secs(30 * 60);
            backoff.retain(|_, st| {
                let last_touch = st
                    .last_udp_rebind_at
                    .map(|t| t.max(st.next_allowed_at))
                    .unwrap_or(st.next_allowed_at);
                now_inst.saturating_duration_since(last_touch) < max_age
                    || st.next_allowed_at > now_inst
            });
            const MAX_BACKOFF_ENTRIES: usize = 256;
            if backoff.len() > MAX_BACKOFF_ENTRIES {
                let mut by_age: Vec<(String, std::time::Instant)> = backoff
                    .iter()
                    .map(|(k, st)| (k.clone(), st.last_udp_rebind_at.unwrap_or(st.next_allowed_at)))
                    .collect();
                by_age.sort_by_key(|(_, ts)| *ts);
                let drop_n = backoff.len() - MAX_BACKOFF_ENTRIES;
                for (k, _) in by_age.into_iter().take(drop_n) {
                    backoff.remove(&k);
                }
            }
        }

        if let Ok(mut kicked) = self.recently_kicked_hosts.lock() {
            kicked.retain(|_, (ts, _)| now_inst.saturating_duration_since(*ts).as_millis() < 6_000);
        }

        if let Ok(mut staged) = self.pending_auth_sealed_pins.lock() {
            staged.retain(|_, (_, expires)| *expires > now_ms);
        }

        self.port_mapping.sweep_stale_caches();
    }

    pub fn record_recently_kicked_host(&self, host_id: &str, reason: &str) {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        if let Ok(mut map) = self.recently_kicked_hosts.lock() {
            map.retain(|_, (ts, _)| now.saturating_duration_since(*ts).as_millis() < 6_000);
            map.insert(trimmed.to_owned(), (now, reason.to_owned()));
        }
    }

    pub fn clear_recently_kicked_host(&self, host_id: &str) {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut map) = self.recently_kicked_hosts.lock() {
            map.remove(trimmed);
        }
    }

    pub fn active_kicked_host_reason(&self, host_id: &str) -> Option<String> {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let now = std::time::Instant::now();
        let mut map = self.recently_kicked_hosts.lock().ok()?;
        map.retain(|_, (ts, _)| now.saturating_duration_since(*ts).as_millis() < 5_500);
        map.get(trimmed).map(|(_, reason)| reason.clone())
    }

    /// Stages a user-submitted interactive auth PIN (immediately AEAD-sealed via `seal_pin`) for up
    /// to 2 minutes so the awaiting connection task can record it in `AuthorizedSessionLease`.
    pub fn stage_pending_auth_pin(
        &self,
        attempt_id: Option<&str>,
        host_id: Option<&str>,
        raw_pin: &str,
    ) {
        let trimmed = raw_pin.trim();
        if trimmed.is_empty() {
            return;
        }
        let Ok(sealed) = kuku_remote::seal_pin(&self.data_dir, trimmed) else {
            return;
        };
        if sealed.is_empty() {
            return;
        }
        let now_ms = now_epoch_ms();
        let exp = now_ms.saturating_add(120_000);
        if let Ok(mut map) = self.pending_auth_sealed_pins.lock() {
            map.retain(|_, (_, expires)| *expires > now_ms);
            if let Some(hid) = host_id.map(str::trim).filter(|s| !s.is_empty()) {
                map.insert(format!("host:{hid}"), (sealed.clone(), exp));
            }
            if let Some(aid) = attempt_id.map(str::trim).filter(|s| !s.is_empty()) {
                map.insert(format!("attempt:{aid}"), (sealed, exp));
            }
        }
    }

    pub fn take_staged_pending_sealed_pin(&self, host_id: &str) -> Option<String> {
        let trimmed = host_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let now_ms = now_epoch_ms();
        let mut map = self.pending_auth_sealed_pins.lock().ok()?;
        map.retain(|_, (_, expires)| *expires > now_ms);
        map.remove(&format!("host:{trimmed}")).map(|(s, _)| s)
    }

    /// Records or refreshes a 24h `AuthorizedSessionLease` for `client.host_id` with AEAD-sealed PIN.
    pub fn record_authorized_session_lease(
        &self,
        client: &KrpRemoteClient,
        direct_addr: Option<String>,
        mesh_node: Option<kuku_proto::MeshNodeSummary>,
        peer_code: Option<String>,
        raw_pin: Option<&str>,
    ) {
        let hid = client.host_id.trim();
        if hid.is_empty() {
            return;
        }
        let now_ms = now_epoch_ms();
        let fresh_sealed_pin = raw_pin
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|p| kuku_remote::seal_pin(&self.data_dir, p).ok())
            .filter(|s| !s.is_empty())
            .or_else(|| self.take_staged_pending_sealed_pin(hid));

        let clean_direct = direct_addr
            .or_else(|| {
                let a = client.addr.trim();
                if !a.is_empty()
                    && !a.starts_with("relay://")
                    && !a.starts_with("ws://")
                    && !a.starts_with("wss://")
                {
                    Some(a.to_owned())
                } else {
                    None
                }
            });
        let derived_code = peer_code.or_else(|| Some(kuku_proto::derive_peer_code(hid)));

        if let Ok(mut map) = self.authorized_leases.write() {
            map.retain(|_, l| l.expires_at_ms > now_ms);
            let prev = map.remove(hid);
            let merged_sealed = if client.trusted_device_enrolled {
                // Enrolled Ed25519 controller identity supersedes transient dynamic tokens; preserve
                // static sealed PIN only if explicitly provided or previously stored.
                fresh_sealed_pin.or_else(|| prev.as_ref().and_then(|p| p.sealed_session_pin.clone()))
            } else {
                fresh_sealed_pin.or_else(|| prev.as_ref().and_then(|p| p.sealed_session_pin.clone()))
            };
            let lease = AuthorizedSessionLease {
                host_id: hid.to_owned(),
                host_name: client.current_host_name(),
                host_platform: client.host_platform.clone(),
                direct_addr: clean_direct.or_else(|| prev.as_ref().and_then(|p| p.direct_addr.clone())),
                mesh_node: mesh_node.or_else(|| prev.as_ref().and_then(|p| p.mesh_node.clone())),
                peer_code: derived_code.or_else(|| prev.as_ref().and_then(|p| p.peer_code.clone())),
                host_identity_pubkey_hex: client
                    .host_identity_pubkey_hex
                    .clone()
                    .or_else(|| prev.as_ref().and_then(|p| p.host_identity_pubkey_hex.clone())),
                sealed_session_pin: merged_sealed,
                expires_at_ms: now_ms.saturating_add(AUTHORIZED_SESSION_LEASE_TTL_MS),
            };
            map.insert(hid.to_owned(), lease);
        }
    }

    pub fn lookup_authorized_session_lease(&self, host_ref: &str) -> Option<AuthorizedSessionLease> {
        let trimmed = host_ref.trim();
        if trimmed.is_empty() {
            return None;
        }
        let clean_digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
        let now_ms = now_epoch_ms();
        let mut map = self.authorized_leases.write().ok()?;
        map.retain(|_, l| l.expires_at_ms > now_ms);
        if let Some(exact) = map.get(trimmed) {
            return Some(exact.clone());
        }
        map.values()
            .find(|l| {
                l.direct_addr.as_deref() == Some(trimmed)
                    || (!clean_digits.is_empty()
                        && clean_digits.len() == 9
                        && l.peer_code.as_deref() == Some(clean_digits.as_str()))
            })
            .cloned()
    }

    pub fn unseal_lease_pin(&self, lease: &AuthorizedSessionLease) -> Option<String> {
        let sealed = lease.sealed_session_pin.as_deref()?;
        kuku_remote::open_pin(&self.data_dir, sealed)
            .ok()
            .map(|(plain, _)| plain)
            .filter(|s| !s.is_empty())
    }

    pub fn remove_authorized_session_lease(&self, host_id: &str) {
        if let Ok(mut map) = self.authorized_leases.write() {
            map.remove(host_id.trim());
        }
    }

    pub fn clear_authorized_session_leases(&self) {
        if let Ok(mut map) = self.authorized_leases.write() {
            map.clear();
        }
        if let Ok(mut staged) = self.pending_auth_sealed_pins.lock() {
            staged.clear();
        }
    }

    /// Returns `true` when active MCP sessions or E2EE port tunnels require keeping the underlying
    /// KRP socket alive even when a GUI window explicitly requests disconnection on close.
    pub fn should_preserve_client_for_background_services(
        &self,
        host_id: &str,
        client: &KrpRemoteClient,
    ) -> bool {
        if client.has_disruptive_live_workloads() || !client.list_local_port_forwards().is_empty() {
            return true;
        }
        self.mcp_engine
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .is_some_and(|eng| eng.has_active_bound_session(host_id))
    }

    /// Returns `true` when closing a GUI video window should only unsubscribe video (0% GPU capture)
    /// while keeping the underlying KRP socket alive per user preference, active MCP sessions, or E2EE port tunnels!
    pub fn should_preserve_client_on_window_close(
        &self,
        host_id: &str,
        client: &KrpRemoteClient,
    ) -> bool {
        let keep_conn = self
            .ui_preferences
            .read()
            .map(|g| g.keep_connection_on_stage_exit)
            .unwrap_or_else(|_| load_ui_preferences(&self.data_dir).keep_connection_on_stage_exit);
        if keep_conn {
            return true;
        }
        self.should_preserve_client_for_background_services(host_id, client)
    }

    pub fn has_any_other_window_viewing_host(
        &self,
        host_id: &str,
        excluding_label: Option<&str>,
    ) -> bool {
        #[cfg(mobile)]
        {
            let _ = (host_id, excluding_label);
            false
        }
        #[cfg(not(mobile))]
        {
            let ui = self.ui_port();
            if let Ok(mut wins) = self.standalone_windows.lock() {
                wins.retain(|lbl, e| e.building || ui.has_window(lbl));
                if wins.iter().any(|(lbl, e)| {
                    excluding_label != Some(lbl.as_str())
                        && (e.tabs.iter().any(|t| t.host_id == host_id) || e.host_id == host_id)
                }) {
                    return true;
                }
            }
            if excluding_label != Some("main") {
                let main_subscribed = self
                    .active_window_streams
                    .lock()
                    .ok()
                    .is_some_and(|ws| ws.get("main").is_some_and(|h| h == host_id));
                if main_subscribed && ui.is_window_visible("main") {
                    return true;
                }
            }
            false
        }
    }

    pub fn has_any_other_window_viewing_target(
        &self,
        host_id: &str,
        target_id: &str,
        excluding_label: Option<&str>,
    ) -> bool {
        #[cfg(mobile)]
        {
            let _ = (host_id, target_id, excluding_label);
            false
        }
        #[cfg(not(mobile))]
        {
            if target_id.trim().is_empty() {
                return false;
            }
            let ui = self.ui_port();
            if let Ok(mut wins) = self.standalone_windows.lock() {
                wins.retain(|lbl, e| e.building || ui.has_window(lbl));
                if wins.iter().any(|(lbl, e)| {
                    excluding_label != Some(lbl.as_str())
                        && (e
                            .tabs
                            .iter()
                            .any(|t| t.host_id == host_id && t.target_id == target_id)
                            || (e.host_id == host_id && e.target_id == target_id))
                }) {
                    return true;
                }
            }
            if excluding_label != Some("main") {
                let main_visible = ui.is_window_visible("main");
                if main_visible
                    && let Ok(slots) = self.window_display_slots.lock()
                    && let Some(binding) = slots.get(&("main".to_owned(), host_id.to_owned()))
                    && binding
                        .bound_target
                        .lock()
                        .ok()
                        .and_then(|g| g.clone())
                        .as_deref()
                        == Some(target_id)
                {
                    return true;
                }
            }
            false
        }
    }

    #[cfg(any(not(mobile), test))]
    pub fn transfer_window_display_slot(
        &self,
        src_label: &str,
        dst_label: &str,
        host_id: &str,
    ) {
        let clean_hid = host_id.trim();
        if clean_hid.is_empty() || src_label == dst_label {
            return;
        }
        let displaced = {
            let Ok(mut map) = self.window_display_slots.lock() else {
                return;
            };
            map.retain(|(lbl, _), _| {
                lbl == src_label || lbl == dst_label || self.is_live_window_label(lbl)
            });
            let Some(moved) = map.remove(&(src_label.to_owned(), clean_hid.to_owned())) else {
                return;
            };
            let dst_key = (dst_label.to_owned(), clean_hid.to_owned());
            if let std::collections::hash_map::Entry::Vacant(slot_entry) = map.entry(dst_key) {
                slot_entry.insert(moved);
                None
            } else {
                Some(moved)
            }
        };
        if let Some(binding) = displaced
            && binding.slot >= 1
            && let Some(cli) = self
                .clients
                .lock()
                .ok()
                .and_then(|m| m.get(clean_hid).cloned())
                .filter(|c| c.is_connected())
        {
            if let Some(tid) = binding.bound_target.lock().ok().and_then(|g| g.clone()) {
                let _ = cli.release_target_slot(&tid);
            }
            let slot = binding.slot;
            crate::spawn_bg(async move {
                let _ = cli.unsubscribe_stream_slot(slot).await;
            });
        }
    }

    pub fn find_stage_tab_index(
        tabs: &[StageTabEntry],
        host_id: &str,
        target_id: Option<&str>,
    ) -> Option<usize> {
        let tid = target_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(t) = tid
            && let Some(exact) = tabs
                .iter()
                .position(|tab| tab.host_id == host_id && tab.target_id == t)
        {
            return Some(exact);
        }
        tabs.iter().position(|tab| tab.host_id == host_id)
    }

    pub fn activate_stage_tab_in_state(
        &self,
        window_label: &str,
        host_id: &str,
        target_id: &str,
        focus_seq: u64,
    ) -> Result<(StageWindowTabsPayload, String, String), String> {
        let mut wins = self
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        let entry = wins
            .get_mut(window_label)
            .ok_or_else(|| format!("stage window '{window_label}' not found"))?;
        let tid = target_id.trim();
        let idx = Self::find_stage_tab_index(
            &entry.tabs,
            host_id,
            if tid.is_empty() { None } else { Some(tid) },
        )
        .ok_or_else(|| format!("tab for host '{host_id}' not found in '{window_label}'"))?;
        entry.active_index = idx;
        if !tid.is_empty() && entry.tabs[idx].target_id.is_empty() {
            entry.tabs[idx].target_id = tid.to_owned();
        }
        entry.sync_active_fields();
        if focus_seq > 0 {
            entry.last_focused_seq = focus_seq;
        }
        let payload = entry.to_tabs_payload(window_label);
        let active_title = entry
            .active_tab()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let active_host_id = entry.host_id.clone();
        Ok((payload, active_title, active_host_id))
    }

    pub fn add_stage_tab_in_state(
        &self,
        window_label: &str,
        host_id: &str,
        target_id: &str,
        title: Option<&str>,
        focus_seq: u64,
    ) -> Result<(StageWindowTabsPayload, String), String> {
        let mut wins = self
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        let entry = wins
            .get_mut(window_label)
            .ok_or_else(|| format!("stage window '{window_label}' not found"))?;
        let clean_tid = target_id.trim();
        let clean_title = title.map(str::trim).filter(|s| !s.is_empty());
        if let Some(existing_idx) = entry
            .tabs
            .iter()
            .position(|t| t.host_id == host_id && t.target_id == clean_tid)
        {
            if let Some(next_t) = clean_title {
                entry.tabs[existing_idx].title = next_t.to_owned();
            }
            entry.active_index = existing_idx;
        } else {
            entry.tabs.push(StageTabEntry {
                host_id: host_id.to_owned(),
                target_id: clean_tid.to_owned(),
                title: clean_title.unwrap_or(host_id).to_owned(),
            });
            entry.active_index = entry.tabs.len() - 1;
        }
        entry.sync_active_fields();
        if focus_seq > 0 {
            entry.last_focused_seq = focus_seq;
        }
        let payload = entry.to_tabs_payload(window_label);
        let active_title = entry
            .active_tab()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        Ok((payload, active_title))
    }

    pub fn update_stage_tab_target_in_state(
        &self,
        window_label: &str,
        host_id: &str,
        target_id: &str,
        title: Option<&str>,
    ) -> Result<(StageWindowTabsPayload, String), String> {
        let mut wins = self
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        let entry = wins
            .get_mut(window_label)
            .ok_or_else(|| format!("stage window '{window_label}' not found"))?;
        let clean_tid = target_id.trim();
        let clean_title = title.map(str::trim).filter(|s| !s.is_empty());
        if entry.tabs.is_empty() {
            entry.tabs.push(StageTabEntry {
                host_id: host_id.to_owned(),
                target_id: clean_tid.to_owned(),
                title: clean_title.unwrap_or(host_id).to_owned(),
            });
            entry.active_index = 0;
        } else {
            let idx = entry
                .active_tab()
                .is_some_and(|t| t.host_id == host_id)
                .then_some(entry.active_index)
                .or_else(|| entry.tabs.iter().position(|t| t.host_id == host_id))
                .ok_or_else(|| {
                    format!("tab for host '{host_id}' not found in '{window_label}'")
                })?;
            // Avoid duplicate `(host_id, target_id)` tabs in the same window (#66).
            if !clean_tid.is_empty()
                && let Some(dup_idx) = entry
                    .tabs
                    .iter()
                    .enumerate()
                    .position(|(i, t)| i != idx && t.host_id == host_id && t.target_id == clean_tid)
            {
                entry.active_index = dup_idx;
                if let Some(next_t) = clean_title {
                    entry.tabs[dup_idx].title = next_t.to_owned();
                }
            } else {
                if !clean_tid.is_empty() {
                    entry.tabs[idx].target_id = clean_tid.to_owned();
                }
                if let Some(next_t) = clean_title {
                    entry.tabs[idx].title = next_t.to_owned();
                }
            }
        }
        entry.sync_active_fields();
        let payload = entry.to_tabs_payload(window_label);
        let active_title = entry
            .active_tab()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        Ok((payload, active_title))
    }

    pub fn reorder_stage_tab_in_state(
        &self,
        window_label: &str,
        from_index: usize,
        to_index: usize,
    ) -> Result<(StageWindowTabsPayload, String), String> {
        let mut wins = self
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        let entry = wins
            .get_mut(window_label)
            .ok_or_else(|| format!("stage window '{window_label}' not found"))?;
        if from_index >= entry.tabs.len() {
            return Err(format!("from_index {from_index} out of bounds"));
        }
        if to_index >= entry.tabs.len() {
            return Err(format!("to_index {to_index} out of bounds"));
        }
        if from_index != to_index {
            let item = entry.tabs.remove(from_index);
            let dst = to_index.min(entry.tabs.len());
            entry.tabs.insert(dst, item);
            if entry.active_index == from_index {
                entry.active_index = dst;
            } else if from_index < entry.active_index && dst >= entry.active_index {
                entry.active_index -= 1;
            } else if from_index > entry.active_index && dst <= entry.active_index {
                entry.active_index += 1;
            }
            entry.sync_active_fields();
        }
        let payload = entry.to_tabs_payload(window_label);
        let active_title = entry
            .active_tab()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        Ok((payload, active_title))
    }

    pub fn remove_stage_tab_in_state(
        &self,
        window_label: &str,
        host_id: &str,
        target_id: Option<&str>,
    ) -> Result<Option<RemovedStageTabOutcome>, String> {
        let mut wins = self
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        let Some(entry) = wins.get_mut(window_label) else {
            return Ok(None);
        };
        let Some(idx) = Self::find_stage_tab_index(&entry.tabs, host_id, target_id) else {
            return Ok(None);
        };
        if entry.tabs.len() <= 1 {
            return Ok(Some(RemovedStageTabOutcome {
                removed_tab: entry.tabs[idx].clone(),
                remaining_count: 0,
                remaining_has_same_host: false,
                next_payload: None,
            }));
        }
        let removed_tab = entry.tabs.remove(idx);
        if idx < entry.active_index {
            entry.active_index -= 1;
        } else if idx == entry.active_index {
            entry.active_index = entry.active_index.min(entry.tabs.len() - 1);
        }
        entry.sync_active_fields();
        let remaining_has_same_host = entry
            .tabs
            .iter()
            .any(|t| t.host_id == removed_tab.host_id);
        let payload = entry.to_tabs_payload(window_label);
        let next_title = entry
            .active_tab()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        let next_host = entry.host_id.clone();
        Ok(Some(RemovedStageTabOutcome {
            removed_tab,
            remaining_count: entry.tabs.len(),
            remaining_has_same_host,
            next_payload: Some((payload, next_title, next_host)),
        }))
    }

    #[cfg(any(not(mobile), test))]
    pub fn transfer_stage_tab_in_state(
        &self,
        src_label: &str,
        host_id: &str,
        target_id: Option<&str>,
        dst_label: &str,
        insert_index: Option<usize>,
        focus_seq: u64,
    ) -> Result<Option<TransferredStageTabOutcome>, String> {
        if src_label == dst_label {
            return Ok(None);
        }
        let mut wins = self
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        let can_merge = wins.get(dst_label).is_some_and(|dst| {
            is_stage_remote_window_label(dst_label) && !dst.building && !dst.dedicated_slot
        });
        if !can_merge {
            return Ok(None);
        }
        let Some(src_entry) = wins.get_mut(src_label) else {
            return Ok(None);
        };
        let Some(src_idx) = Self::find_stage_tab_index(&src_entry.tabs, host_id, target_id) else {
            return Ok(None);
        };
        let removed_tab = src_entry.tabs.remove(src_idx);
        let src_emptied = src_entry.tabs.is_empty();
        let (src_has_more_for_host, src_payload) = if src_emptied {
            wins.remove(src_label);
            (false, None)
        } else {
            if src_idx < src_entry.active_index {
                src_entry.active_index -= 1;
            } else if src_idx == src_entry.active_index {
                src_entry.active_index = src_entry.active_index.min(src_entry.tabs.len() - 1);
            }
            src_entry.sync_active_fields();
            let has_more = src_entry
                .tabs
                .iter()
                .any(|t| t.host_id == removed_tab.host_id);
            let p = src_entry.to_tabs_payload(src_label);
            let t = src_entry
                .active_tab()
                .map(|tab| tab.title.clone())
                .unwrap_or_default();
            let h = src_entry.host_id.clone();
            (has_more, Some((p, t, h)))
        };

        let dst_entry = wins
            .get_mut(dst_label)
            .ok_or_else(|| format!("destination window '{dst_label}' disappeared"))?;
        if let Some(existing_idx) = dst_entry
            .tabs
            .iter()
            .position(|t| t.host_id == removed_tab.host_id)
        {
            if !removed_tab.target_id.trim().is_empty() {
                dst_entry.tabs[existing_idx].target_id = removed_tab.target_id.clone();
            }
            if !removed_tab.title.trim().is_empty() {
                dst_entry.tabs[existing_idx].title = removed_tab.title.clone();
            }
            if let Some(req_idx) = insert_index {
                let mut tab = dst_entry.tabs.remove(existing_idx);
                if tab.title.trim().is_empty() {
                    tab.title = removed_tab.title.clone();
                }
                let clamped = req_idx.min(dst_entry.tabs.len());
                dst_entry.tabs.insert(clamped, tab);
                dst_entry.active_index = clamped;
            } else {
                dst_entry.active_index = existing_idx;
            }
        } else {
            let clamped = insert_index
                .unwrap_or(dst_entry.tabs.len())
                .min(dst_entry.tabs.len());
            dst_entry.tabs.insert(clamped, removed_tab.clone());
            dst_entry.active_index = clamped;
        }
        dst_entry.sync_active_fields();
        if focus_seq > 0 {
            dst_entry.last_focused_seq = focus_seq;
        }
        let dst_payload = dst_entry.to_tabs_payload(dst_label);
        let dst_title = dst_entry
            .active_tab()
            .map(|t| t.title.clone())
            .unwrap_or_default();

        Ok(Some(TransferredStageTabOutcome {
            removed_tab,
            src_emptied,
            src_has_more_for_host,
            src_payload,
            dst_payload,
            dst_title,
        }))
    }

    #[cfg(any(not(mobile), test))]
    pub fn merge_all_stage_windows_in_state(
        &self,
        dst_label: &str,
        focus_seq: u64,
        is_live_fn: impl Fn(&str) -> bool,
    ) -> Result<MergedAllWindowsOutcome, String> {
        let mut wins = self
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        wins.retain(|lbl, e| e.building || is_live_fn(lbl));
        if !wins.get(dst_label).is_some_and(|dst| {
            is_stage_remote_window_label(dst_label) && !dst.building && !dst.dedicated_slot
        }) {
            return Err("current window is not a mergeable stage window".to_owned());
        }
        let mut src_labels: Vec<(String, u64)> = wins
            .iter()
            .filter(|(lbl, e)| {
                lbl.as_str() != dst_label
                    && is_stage_remote_window_label(lbl)
                    && !e.building
                    && !e.dedicated_slot
            })
            .map(|(lbl, e)| (lbl.clone(), e.last_focused_seq))
            .collect();
        src_labels.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut removed_entries = Vec::with_capacity(src_labels.len());
        for (src_lbl, _) in src_labels {
            if let Some(entry) = wins.remove(&src_lbl) {
                removed_entries.push((src_lbl, entry));
            }
        }
        let dst_entry = wins
            .get_mut(dst_label)
            .ok_or_else(|| format!("destination window '{dst_label}' disappeared"))?;
        let mut sources_out = Vec::with_capacity(removed_entries.len());
        for (src_lbl, src_entry) in removed_entries {
            let mut moved_hosts = Vec::new();
            for tab in src_entry.tabs {
                if !moved_hosts.iter().any(|h| h == &tab.host_id) {
                    moved_hosts.push(tab.host_id.clone());
                }
                if !dst_entry.tabs.iter().any(|t| t.host_id == tab.host_id) {
                    dst_entry.tabs.push(tab);
                }
            }
            sources_out.push((src_lbl, moved_hosts));
        }
        dst_entry.sync_active_fields();
        if focus_seq > 0 {
            dst_entry.last_focused_seq = focus_seq;
        }
        let dst_payload = dst_entry.to_tabs_payload(dst_label);
        let dst_title = dst_entry
            .active_tab()
            .map(|t| t.title.clone())
            .unwrap_or_default();
        Ok(MergedAllWindowsOutcome {
            sources: sources_out,
            dst_payload,
            dst_title,
        })
    }
}

fn load_or_init_device_id(data_dir: &Path) -> String {
    use std::io::Write;

    let f = data_dir.join("device-id.txt");
    if let Ok(s) = fs::read_to_string(&f) {
        let t = s.trim();
        if t.len() >= 8
            && t.len() <= 64
            && t.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return t.to_owned();
        }
    }
    let _ = fs::create_dir_all(data_dir);
    let fresh = format!("kcremote-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let tmp = data_dir.join("device-id.txt.tmp");
    let atomic_ok = fs::File::create(&tmp)
        .and_then(|mut file| {
            file.write_all(fresh.as_bytes())?;
            file.sync_all()?;
            fs::rename(&tmp, &f)
        })
        .is_ok();
    if !atomic_ok {
        let _ = fs::remove_file(&tmp);
        let _ = fs::write(&f, &fresh);
    }
    fresh
}

fn load_or_init_device_pubkey_hex(data_dir: &Path) -> String {
    if let Ok(kp) = kuku_remote::HostIdentityKeypair::load_or_generate(data_dir) {
        return kp.pubkey_hex();
    }
    kuku_remote::HostIdentityKeypair::generate_ephemeral().pubkey_hex()
}

impl Default for RemoteAppState {
    fn default() -> Self {
        Self::with_data_dir(resolve_remote_data_dir())
    }
}

impl RemoteAppState {
    pub fn with_data_dir(data_dir: PathBuf) -> Self {
        Self::with_data_dir_opts(data_dir, true)
    }

    /// Headless `--mcp` constructor: loads saved account/bookmarks without registering a duplicate
    /// controller-only Cloud Mesh node (`krp_port: 0, targets: []`) that would overwrite the GUI's
    /// live host presence.
    pub fn with_data_dir_headless_mcp(data_dir: PathBuf) -> Self {
        Self::with_data_dir_opts(data_dir, false)
    }

    fn with_data_dir_opts(data_dir: PathBuf, publish_cloud_mesh: bool) -> Self {
        let piv = Arc::new(piv_auth::PivSessionController::new_for_data_dir(&data_dir));
        let piv_locked_boot = piv.is_locked();
        let portable_mode = kuku_remote::portable::is_portable_mode();
        let ro_portable = kuku_remote::portable::is_read_only_portable();
        if !ro_portable && !piv_locked_boot {
            let _ = fs::create_dir_all(&data_dir);
        }
        if !portable_mode && !piv_locked_boot {
            kuku_remote::init_network_profile_cache(&data_dir);
        }
        let boot_proxy_settings = if portable_mode || piv_locked_boot {
            kuku_remote::system_proxy::NetworkProxySettings::default()
        } else {
            kuku_remote::vault::load_network_proxy_settings(&data_dir)
        };
        kuku_remote::system_proxy::set_user_proxy_override(boot_proxy_settings.clone());
        let (device_id, device_pubkey_hex) = if portable_mode || piv_locked_boot {
            (
                format!("kcremote-portable-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]),
                kuku_remote::HostIdentityKeypair::generate_ephemeral().pubkey_hex(),
            )
        } else {
            let _ = kuku_remote::init_global_controller_identity(&data_dir);
            kuku_remote::init_global_pinned_hosts(&data_dir);
            (
                load_or_init_device_id(&data_dir),
                load_or_init_device_pubkey_hex(&data_dir),
            )
        };
        kuku_remote::client::init_global_controller_device_id(&device_id);
        let bookmarks = if portable_mode || piv_locked_boot {
            Vec::new()
        } else {
            load_bookmarks(&data_dir)
        };
        let local_ssh_fallbacks = if portable_mode || piv_locked_boot {
            BTreeMap::new()
        } else {
            kuku_remote::load_local_ssh_fallbacks(&data_dir)
        };
        let mut account = if portable_mode || piv_locked_boot {
            AccountSessionView::default()
        } else {
            load_account(&data_dir)
        };

        #[cfg(feature = "role-agent")]
        let agent_backend = Arc::new(agent_host::LocalAgentHostBackend::new(
            device_id.clone(),
            if portable_mode || piv_locked_boot {
                detect_local_device_name()
            } else {
                resolve_local_device_name(&data_dir)
            },
            current_os_label().to_owned(),
            data_dir.join("staging"),
            account.lease.as_ref().map(|l| l.user_id.clone()),
        ));
        #[cfg(feature = "role-agent")]
        agent_host::register_desktop_host_backend(&agent_backend);
        #[cfg(feature = "role-agent")]
        let startup_handoff_armed = if portable_mode || piv_locked_boot {
            false
        } else {
            agent_backend.load_and_arm_startup_handoff()
        };
        #[cfg(not(feature = "role-agent"))]
        let startup_handoff_armed = false;

        let defer_controller_cloud_mesh = {
            #[cfg(all(feature = "role-agent", not(mobile)))]
            {
                startup_handoff_armed || agent_backend.should_auto_restore_hosting()
            }
            #[cfg(all(feature = "role-agent", mobile))]
            {
                startup_handoff_armed
            }
            #[cfg(not(feature = "role-agent"))]
            {
                false
            }
        };

        let mut ui_prefs_boot = load_ui_preferences(&data_dir);
        apply_ui_preferences_runtime(&ui_prefs_boot);
        let mut self_hosted_relays = if portable_mode || piv_locked_boot {
            Vec::new()
        } else {
            kuku_remote::load_self_hosted_relays(&data_dir)
        };
        let legacy_standby = if portable_mode || piv_locked_boot {
            None
        } else {
            kuku_remote::load_standby_self_hosted(&data_dir)
        };
        if let Some(legacy) = legacy_standby {
            if let Ok(clean_ws) = kuku_proto::normalize_private_node_ws_url(&legacy.ws_url) {
                let now_ms = kuku_remote::now_epoch_ms();
                let matched_id = if let Some(existing) = self_hosted_relays
                    .iter_mut()
                    .find(|n| n.ws_url.trim_end_matches('/') == clean_ws.trim_end_matches('/'))
                {
                    if existing
                        .access_token
                        .as_deref()
                        .is_none_or(|t| t.trim().is_empty())
                        && legacy
                            .access_token
                            .as_deref()
                            .is_some_and(|t| !t.trim().is_empty())
                    {
                        existing.access_token = legacy.access_token.clone();
                        existing.updated_at_ms = existing.updated_at_ms.max(now_ms);
                    }
                    existing.id.clone()
                } else {
                    let new_id = format!("sh-{}", uuid::Uuid::new_v4().simple());
                    self_hosted_relays.push(kuku_proto::SelfHostedRelayNode {
                        id: new_id.clone(),
                        name: "Self-Hosted Relay".to_owned(),
                        ws_url: clean_ws,
                        access_token: legacy.access_token.clone(),
                        server_pubkey_hex: legacy.server_pubkey_hex.clone(),
                        connection_mode: legacy.connection_mode.clone(),
                        link_mode: None,
                        updated_at_ms: now_ms,
                    });
                    new_id
                };
                let _ = kuku_remote::save_self_hosted_relays(&data_dir, &self_hosted_relays);
                if ui_prefs_boot.preferred_self_hosted_relay_id.is_none()
                    || ui_prefs_boot.preferred_self_hosted_relay_id.as_deref()
                        == Some("private-cloud")
                {
                    ui_prefs_boot.preferred_self_hosted_relay_id = Some(matched_id.clone());
                    let _ = save_ui_preferences_patch(
                        &data_dir,
                        &UiPreferencesPatch {
                            preferred_self_hosted_relay_id: Some(&matched_id),
                            ..Default::default()
                        },
                    );
                }
            }
            kuku_remote::clear_standby_self_hosted(&data_dir);
        }
        let standby_sh_config = if portable_mode || piv_locked_boot {
            None
        } else {
            crate::ops::resolve_preferred_self_hosted_relay_from_parts(
                &self_hosted_relays,
                None,
                ui_prefs_boot.preferred_self_hosted_relay_id.as_deref(),
                None,
            )
            .and_then(|n| crate::ops::relay_node_to_standby_cfg(&n, &device_id))
        };
        let _has_self_hosted = standby_sh_config.is_some() || !self_hosted_relays.is_empty();
        #[cfg(feature = "role-agent")]
        agent_backend.set_self_hosted_enforced(_has_self_hosted);
        let standby_sh_shutdown = None;

        let cloud = cloud_account::boot_cloud_runtime(
            &data_dir,
            &device_id,
            &device_pubkey_hex,
            portable_mode,
            piv_locked_boot,
            publish_cloud_mesh,
            defer_controller_cloud_mesh,
            &mut account,
            #[cfg(feature = "role-agent")]
            &agent_backend,
        );
        let clients: Arc<Mutex<HashMap<String, Arc<kuku_remote::KrpRemoteClient>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        #[cfg(feature = "role-agent")]
        {
            let clients_weak = Arc::downgrade(&clients);
            agent_backend.set_active_outbound_client_checker(Arc::new(move |target_id: &str| {
                let clean = target_id.trim();
                if clean.is_empty() {
                    return false;
                }
                let Some(clients_arc) = clients_weak.upgrade() else {
                    return false;
                };
                let Ok(map) = clients_arc.lock() else {
                    return false;
                };
                map.values()
                    .any(|c| c.is_connected() && c.host_id.eq_ignore_ascii_case(clean))
            }));
        }
        let port_mapping = Arc::new(port_mapping::PortMappingCoordinator::load_with_clients(
            &data_dir,
            Some(Arc::clone(&clients)),
        ));
        Self {
            data_dir,
            device_id,
            device_pubkey_hex,
            clients,
            connect_locks: Mutex::new(HashMap::new()),
            silent_upgrade_backoff: Mutex::new(HashMap::new()),
            standalone_windows: Mutex::new(HashMap::new()),
            active_window_streams: Mutex::new(HashMap::new()),
            window_display_slots: Mutex::new(HashMap::new()),
            created_virtual_displays: Mutex::new(HashMap::new()),
            device_route_overrides: RwLock::new(HashMap::new()),
            last_net_reset_nic_hash: std::sync::atomic::AtomicU64::new(
                crate::ops::compute_local_nic_hash_uncached(),
            ),
            frame_ws_port: std::sync::atomic::AtomicU16::new(0),
            frame_ws_tickets: frame_ws::FrameWsTicketStore::new(),
            ios_pip_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            mcp_http_port: std::sync::atomic::AtomicU16::new(0),
            mcp_engine: Mutex::new(None),
            bookmarks: RwLock::new(bookmarks),
            discovered_lan_hosts: RwLock::new(HashMap::new()),
            authorized_leases: RwLock::new(HashMap::new()),
            pending_auth_sealed_pins: Mutex::new(HashMap::new()),
            handoff_grace: Mutex::new(HashMap::new()),
            recently_kicked_hosts: Mutex::new(HashMap::new()),
            startup_handoff_armed: std::sync::atomic::AtomicBool::new(startup_handoff_armed),
            account: RwLock::new(account),
            cloud,
            standby_sh_config: RwLock::new(standby_sh_config),
            standby_sh_shutdown: Mutex::new(standby_sh_shutdown),
            standby_sh_telemetry: Arc::new(RwLock::new(
                kuku_remote::SelfHostedStandbyLiveState::default(),
            )),
            self_hosted_relays: RwLock::new(self_hosted_relays),
            network_proxy: RwLock::new(boot_proxy_settings),
            ui_preferences: RwLock::new(ui_prefs_boot),
            stage_window_viewports: RwLock::new(HashMap::new()),
            pending_launch: Mutex::new(None),
            pending_packages: Mutex::new(Vec::new()),
            mobile_host_antifraud_challenge: Mutex::new(None),
            port_mapping,
            piv,
            local_ssh_fallbacks: RwLock::new(local_ssh_fallbacks),
            cloud_ssh_fallbacks: RwLock::new(BTreeMap::new()),
            #[cfg(feature = "ssh-fallback")]
            ssh_sessions: Arc::new(kuku_remote::SshFallbackSessionManager::new()),
            ui_port: RwLock::new(Arc::new(ui_port::NoopUiPort)),
            #[cfg(feature = "role-agent")]
            agent_backend,
        }
    }
}

pub fn active_apk_flavor() -> AndroidApkFlavor {
    if cfg!(all(feature = "role-controller", feature = "role-agent")) {
        AndroidApkFlavor::Full
    } else if cfg!(feature = "role-agent") {
        AndroidApkFlavor::Agent
    } else {
        AndroidApkFlavor::Controller
    }
}

pub fn current_os_label() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "linux") {
        "linux"
    } else if cfg!(target_os = "ios") {
        "ios"
    } else if cfg!(target_os = "android") {
        "android"
    } else {
        "unknown"
    }
}

pub fn detect_local_device_name() -> String {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kuku_ios_get_device_name() -> *mut std::ffi::c_char;
            fn kuku_ios_free_str(ptr: *mut std::ffi::c_char);
        }
        let raw = unsafe { kuku_ios_get_device_name() };
        if !raw.is_null() {
            let name = unsafe { std::ffi::CStr::from_ptr(raw) }
                .to_string_lossy()
                .trim()
                .to_owned();
            unsafe { kuku_ios_free_str(raw) };
            if !name.is_empty() {
                return if name.contains('(') {
                    name
                } else {
                    format!("{name} (iOS)")
                };
            }
        }
    }
    #[cfg(target_os = "android")]
    {
        for prop in [
            "ro.product.marketname",
            "ro.config.marketing_name",
            "ro.product.model",
        ] {
            if let Ok(out) = std::process::Command::new("getprop").arg(prop).output() {
                let model = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !model.is_empty() && !model.eq_ignore_ascii_case("unknown") {
                    return if model.contains('(') {
                        model
                    } else {
                        format!("{model} (Android)")
                    };
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = std::process::Command::new("scutil")
            .args(["--get", "ComputerName"])
            .output()
        {
            let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
            if !name.is_empty() {
                return format!("{name} (macOS)");
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(name) = std::env::var("COMPUTERNAME") {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return format!("{trimmed} (Windows)");
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(raw_hn) = fs::read_to_string("/etc/hostname") {
            let hn = raw_hn.trim();
            if !hn.is_empty() {
                return format!("{hn} (Linux)");
            }
        }
    }
    let pretty_os = match current_os_label() {
        "windows" => "Windows",
        "macos" => "macOS",
        "linux" => "Linux",
        "ios" => "iOS",
        "android" => "Android",
        other => other,
    };
    if let Ok(name) = std::env::var("HOSTNAME") {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return if trimmed.contains('(') {
                trimmed.to_owned()
            } else {
                format!("{trimmed} ({pretty_os})")
            };
        }
    }
    format!("KuKu Remote ({pretty_os})")
}

pub fn sanitize_custom_device_name(raw: Option<&str>) -> Option<String> {
    let trimmed = raw?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let cleaned: String = trimmed
        .chars()
        .filter(|c| !c.is_control())
        .take(48)
        .collect::<String>()
        .trim()
        .to_owned();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

pub fn resolve_local_device_name(data_dir: &Path) -> String {
    let custom_file = data_dir.join("device-name.txt");
    if let Ok(raw) = fs::read_to_string(&custom_file)
        && let Some(custom) = sanitize_custom_device_name(Some(&raw)) {
            return custom;
        }
    detect_local_device_name()
}

pub fn persist_local_device_name(data_dir: &Path, custom: Option<&str>) -> String {
    let custom_file = data_dir.join("device-name.txt");
    match sanitize_custom_device_name(custom) {
        Some(clean) => {
            let _ = fs::write(&custom_file, &clean);
            clean
        }
        None => {
            let _ = fs::remove_file(&custom_file);
            detect_local_device_name()
        }
    }
}

pub fn resolve_remote_data_dir() -> PathBuf {
    kuku_remote::resolve_remote_data_dir()
}

pub fn load_bookmarks(data_dir: &Path) -> Vec<SavedHostBookmark> {
    if kuku_remote::portable::is_portable_mode() {
        return Vec::new();
    }
    kuku_remote::load_saved_host_bookmarks(data_dir)
}

pub fn save_bookmarks(data_dir: &Path, list: &[SavedHostBookmark]) {
    if kuku_remote::portable::is_portable_mode() {
        return;
    }
    if let Err(err) = kuku_remote::save_saved_host_bookmarks(data_dir, list) {
        tracing::warn!(error = %err, "failed to save host bookmarks");
    }
}

pub fn persist_bookmarks_in_state(state: &RemoteAppState) -> Result<(), String> {
    let list = state
        .bookmarks
        .read()
        .map(|g| g.clone())
        .map_err(|_| "bookmarks lock poisoned".to_owned())?;
    if kuku_remote::portable::is_portable_mode() {
        piv_auth::persist_portable_vault_if_writable(state)?;
    } else {
        kuku_remote::save_saved_host_bookmarks(&state.data_dir, &list)?;
    }
    Ok(())
}

pub fn load_account(data_dir: &Path) -> AccountSessionView {
    cloud_account::load_persisted_account(data_dir)
}

pub fn save_account(data_dir: &Path, acc: &AccountSessionView) {
    cloud_account::save_persisted_account(data_dir, acc);
    #[cfg(target_os = "windows")]
    if acc.signed_in && !desktop_host::is_process_elevated() {
        let dir = data_dir.to_path_buf();
        let _ = std::thread::Builder::new()
            .name("kuku-win-svc-sync-acct".into())
            .spawn(move || {
                let _ = win_service::request_sync_user_host_profile_via_service(&dir);
            });
    }
}

fn ui_pref_default_true() -> bool {
    true
}

fn default_linux_close_portal_on_idle_false() -> bool {
    false
}

fn ui_pref_default_boss_shortcut() -> String {
    if cfg!(target_os = "macos") {
        "Cmd+Alt+Q".to_owned()
    } else {
        "Ctrl+Alt+Q".to_owned()
    }
}

fn ui_pref_default_route_mode() -> String {
    "p2p_first".to_owned()
}

fn ui_pref_default_relay_transport_mode() -> String {
    "auto".to_owned()
}

fn ui_pref_default_direct_encryption_mode() -> String {
    "weak".to_owned()
}

fn ui_pref_default_host_min_direct_encryption_mode() -> String {
    "none".to_owned()
}

pub const DEFAULT_HYBRID_GFX_MAX_PATCH_KBPS: u32 = 12_000;

fn ui_pref_default_hybrid_max_patch_kbps() -> u32 {
    DEFAULT_HYBRID_GFX_MAX_PATCH_KBPS
}

fn sanitize_hybrid_max_patch_kbps(raw: u32) -> u32 {
    raw.clamp(512, 80_000)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UiPreferencesView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default)]
    pub prefer_official_relay_only: bool,
    #[serde(default)]
    pub keep_connection_on_stage_exit: bool,
    #[serde(default = "ui_pref_default_true")]
    pub mobile_auto_pip_on_background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_self_hosted_relay_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preferred_official_relay_id: Option<String>,
    #[serde(default)]
    pub relay_sync_enabled: bool,
    #[serde(default)]
    pub relay_sync_include_keys: bool,
    #[serde(default)]
    pub boss_key_enabled: bool,
    #[serde(default = "ui_pref_default_boss_shortcut")]
    pub boss_key_shortcut: String,
    #[serde(default = "ui_pref_default_true")]
    pub boss_key_mute_audio: bool,
    #[serde(default)]
    pub boss_key_hide_tray: bool,
    #[serde(default = "ui_pref_default_route_mode")]
    pub connection_route_mode: String,
    #[serde(default = "ui_pref_default_relay_transport_mode")]
    pub relay_transport_mode: String,
    #[serde(default)]
    pub relay_disable_dscp: bool,
    #[serde(default = "ui_pref_default_direct_encryption_mode")]
    pub direct_encryption_mode: String,
    #[serde(default)]
    pub allow_wan_p2p_unencrypted: bool,
    #[serde(default = "ui_pref_default_host_min_direct_encryption_mode")]
    pub host_min_direct_encryption_mode: String,
    #[serde(default)]
    pub lite_hide_to_tray: bool,
    #[serde(default)]
    pub hide_dock_when_in_tray: bool,
    #[serde(default)]
    pub clipboard_file_sync_enabled: bool,
    #[serde(default)]
    pub experimental_hybrid_gfx: bool,
    #[serde(default = "ui_pref_default_hybrid_max_patch_kbps")]
    pub hybrid_gfx_max_patch_kbps: u32,
    #[serde(default = "ui_pref_default_update_channel")]
    pub update_channel: String,
    #[serde(default = "ui_pref_default_update_prompt_mode")]
    pub update_prompt_mode: String,
    #[serde(default)]
    pub auto_update_enabled: bool,
}

fn ui_pref_default_update_channel() -> String {
    "stable".to_owned()
}

fn ui_pref_default_update_prompt_mode() -> String {
    "normal".to_owned()
}

pub fn sanitize_update_channel(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dev" | "develop" | "canary" => "dev".to_owned(),
        _ => "stable".to_owned(),
    }
}

pub fn sanitize_update_prompt_mode(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "quiet" | "silent" | "badge_only" => "quiet".to_owned(),
        _ => "normal".to_owned(),
    }
}

impl Default for UiPreferencesView {
    fn default() -> Self {
        Self {
            language: None,
            theme: None,
            prefer_official_relay_only: false,
            keep_connection_on_stage_exit: false,
            mobile_auto_pip_on_background: true,
            preferred_self_hosted_relay_id: None,
            preferred_official_relay_id: None,
            relay_sync_enabled: false,
            relay_sync_include_keys: false,
            boss_key_enabled: false,
            boss_key_shortcut: ui_pref_default_boss_shortcut(),
            boss_key_mute_audio: true,
            boss_key_hide_tray: false,
            connection_route_mode: ui_pref_default_route_mode(),
            relay_transport_mode: ui_pref_default_relay_transport_mode(),
            relay_disable_dscp: false,
            direct_encryption_mode: ui_pref_default_direct_encryption_mode(),
            allow_wan_p2p_unencrypted: false,
            host_min_direct_encryption_mode: ui_pref_default_host_min_direct_encryption_mode(),
            lite_hide_to_tray: false,
            hide_dock_when_in_tray: false,
            clipboard_file_sync_enabled: false,
            experimental_hybrid_gfx: false,
            hybrid_gfx_max_patch_kbps: DEFAULT_HYBRID_GFX_MAX_PATCH_KBPS,
            update_channel: ui_pref_default_update_channel(),
            update_prompt_mode: ui_pref_default_update_prompt_mode(),
            auto_update_enabled: false,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct UiPreferencesPatch<'a> {
    pub language: Option<&'a str>,
    pub theme: Option<&'a str>,
    pub prefer_official_relay_only: Option<bool>,
    pub keep_connection_on_stage_exit: Option<bool>,
    pub mobile_auto_pip_on_background: Option<bool>,
    pub preferred_self_hosted_relay_id: Option<&'a str>,
    pub preferred_official_relay_id: Option<&'a str>,
    pub relay_sync_enabled: Option<bool>,
    pub relay_sync_include_keys: Option<bool>,
    pub boss_key_enabled: Option<bool>,
    pub boss_key_shortcut: Option<&'a str>,
    pub boss_key_mute_audio: Option<bool>,
    pub boss_key_hide_tray: Option<bool>,
    pub connection_route_mode: Option<&'a str>,
    pub relay_transport_mode: Option<&'a str>,
    pub relay_disable_dscp: Option<bool>,
    pub direct_encryption_mode: Option<&'a str>,
    pub allow_wan_p2p_unencrypted: Option<bool>,
    pub host_min_direct_encryption_mode: Option<&'a str>,
    pub lite_hide_to_tray: Option<bool>,
    pub hide_dock_when_in_tray: Option<bool>,
    pub clipboard_file_sync_enabled: Option<bool>,
    pub experimental_hybrid_gfx: Option<bool>,
    pub hybrid_gfx_max_patch_kbps: Option<u32>,
    pub update_channel: Option<&'a str>,
    pub update_prompt_mode: Option<&'a str>,
    pub auto_update_enabled: Option<bool>,
}

pub fn sanitize_pref_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

fn sanitize_relay_pref_id(raw: &str) -> Option<Option<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("__auto__") {
        return Some(None);
    }
    if trimmed.len() > 128 {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':')
    {
        Some(Some(trimmed.to_owned()))
    } else {
        None
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PortablePublicUiPrefs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    theme: Option<String>,
}

pub fn persist_portable_public_ui_prefs(data_dir: &Path, prefs: &UiPreferencesView) {
    if !kuku_remote::portable::is_portable_mode() || kuku_remote::portable::is_read_only_portable()
    {
        return;
    }
    let public = PortablePublicUiPrefs {
        language: prefs.language.as_deref().and_then(sanitize_pref_token),
        theme: prefs.theme.as_deref().and_then(sanitize_pref_token),
    };
    if let Ok(json) = serde_json::to_vec_pretty(&public) {
        let _ = kuku_remote::portable::atomic_write_bytes_with_retry(
            &data_dir.join(kuku_remote::portable::PORTABLE_PREFS_PUBLIC_FILE),
            &json,
        );
    }
}

#[cfg(test)]
static UI_PREF_RUNTIME_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
std::thread_local! {
    static HOLDING_UI_PREF_RUNTIME_TEST_LOCK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
struct UiPrefRuntimeTestGuard {
    guard: Option<std::sync::MutexGuard<'static, ()>>,
}

#[cfg(test)]
impl Drop for UiPrefRuntimeTestGuard {
    fn drop(&mut self) {
        HOLDING_UI_PREF_RUNTIME_TEST_LOCK.with(|c| c.set(false));
        drop(self.guard.take());
    }
}

#[cfg(test)]
fn lock_ui_pref_runtime_for_test() -> UiPrefRuntimeTestGuard {
    let g = UI_PREF_RUNTIME_TEST_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    HOLDING_UI_PREF_RUNTIME_TEST_LOCK.with(|c| c.set(true));
    UiPrefRuntimeTestGuard { guard: Some(g) }
}

pub fn apply_ui_preferences_runtime(prefs: &UiPreferencesView) {
    #[cfg(test)]
    let _test_guard = (!HOLDING_UI_PREF_RUNTIME_TEST_LOCK.with(|c| c.get())).then(|| {
        UI_PREF_RUNTIME_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    });
    kuku_remote::set_prefer_official_relay_only(prefs.prefer_official_relay_only);
    kuku_remote::p2p_config::apply_transport_prefs(
        Some(&prefs.connection_route_mode),
        Some(&prefs.relay_transport_mode),
        Some(prefs.relay_disable_dscp),
    );
    kuku_remote::p2p_config::apply_direct_encryption_prefs(
        Some(&prefs.direct_encryption_mode),
        Some(prefs.allow_wan_p2p_unencrypted),
        Some(&prefs.host_min_direct_encryption_mode),
    );
    set_clipboard_file_sync_enabled(prefs.clipboard_file_sync_enabled);
}

pub fn apply_prefs_v2_to_ui_prefs(
    prefs: &mut UiPreferencesView,
    prefs_v2: &kuku_proto::SyncPrefsV2Payload,
) {
    let f = &prefs_v2.fields;
    if let Some(v) = f.get("language").and_then(|x| x.value.as_str()).and_then(sanitize_pref_token) {
        prefs.language = Some(v);
    }
    if let Some(v) = f.get("theme").and_then(|x| x.value.as_str()).and_then(sanitize_pref_token) {
        prefs.theme = Some(v);
    }
    if let Some(v) = f.get("prefer_official_relay_only").and_then(|x| x.value.as_bool()) {
        prefs.prefer_official_relay_only = v;
    }
    if let Some(v) = f.get("keep_connection_on_stage_exit").and_then(|x| x.value.as_bool()) {
        prefs.keep_connection_on_stage_exit = v;
    }
    if let Some(v) = f.get("mobile_auto_pip_on_background").and_then(|x| x.value.as_bool()) {
        prefs.mobile_auto_pip_on_background = v;
    }
    if let Some(field) = f.get("preferred_self_hosted_relay_id") {
        if field.value.is_null() {
            prefs.preferred_self_hosted_relay_id = None;
        } else if let Some(s) = field.value.as_str()
            && let Some(parsed) = sanitize_relay_pref_id(s)
        {
            prefs.preferred_self_hosted_relay_id = parsed;
        }
    }
    if let Some(field) = f.get("preferred_official_relay_id") {
        if field.value.is_null() {
            prefs.preferred_official_relay_id = None;
        } else if let Some(s) = field.value.as_str()
            && let Some(parsed) = sanitize_relay_pref_id(s)
        {
            prefs.preferred_official_relay_id = parsed;
        }
    }
    if let Some(v) = f.get("relay_sync_enabled").and_then(|x| x.value.as_bool()) {
        prefs.relay_sync_enabled = v;
    }
    if let Some(v) = f.get("relay_sync_include_keys").and_then(|x| x.value.as_bool()) {
        prefs.relay_sync_include_keys = v;
    }
    if let Some(v) = f.get("boss_key_enabled").and_then(|x| x.value.as_bool()) {
        prefs.boss_key_enabled = v;
    }
    if let Some(s) = f.get("boss_key_shortcut").and_then(|x| x.value.as_str()) {
        let trimmed = s.trim();
        if !trimmed.is_empty() && trimmed.len() <= 64 {
            prefs.boss_key_shortcut = trimmed.to_owned();
        }
    }
    if let Some(v) = f.get("boss_key_mute_audio").and_then(|x| x.value.as_bool()) {
        prefs.boss_key_mute_audio = v;
    }
    if let Some(v) = f.get("boss_key_hide_tray").and_then(|x| x.value.as_bool()) {
        prefs.boss_key_hide_tray = v;
    }
    if let Some(s) = f.get("connection_route_mode").and_then(|x| x.value.as_str()) {
        prefs.connection_route_mode = kuku_remote::p2p_config::ConnectionRouteMode::parse(s)
            .as_str()
            .to_owned();
    }
    if let Some(s) = f.get("relay_transport_mode").and_then(|x| x.value.as_str()) {
        prefs.relay_transport_mode = kuku_remote::p2p_config::RelayTransportMode::parse(s)
            .as_str()
            .to_owned();
    }
    if let Some(v) = f.get("relay_disable_dscp").and_then(|x| x.value.as_bool()) {
        prefs.relay_disable_dscp = v;
    }
    if let Some(s) = f.get("direct_encryption_mode").and_then(|x| x.value.as_str()) {
        prefs.direct_encryption_mode = kuku_proto::DirectCipherMode::parse_pref(s)
            .as_str()
            .to_owned();
    }
    if let Some(v) = f.get("allow_wan_p2p_unencrypted").and_then(|x| x.value.as_bool()) {
        prefs.allow_wan_p2p_unencrypted = v;
    }
    if let Some(s) = f.get("host_min_direct_encryption_mode").and_then(|x| x.value.as_str()) {
        prefs.host_min_direct_encryption_mode = kuku_proto::DirectCipherMode::parse_min_floor(s)
            .as_str()
            .to_owned();
    }
    if let Some(v) = f.get("lite_hide_to_tray").and_then(|x| x.value.as_bool()) {
        prefs.lite_hide_to_tray = v;
    }
    if let Some(v) = f.get("hide_dock_when_in_tray").and_then(|x| x.value.as_bool()) {
        prefs.hide_dock_when_in_tray = v;
    }
    if let Some(v) = f
        .get("clipboard_file_sync_enabled")
        .and_then(|x| x.value.as_bool())
    {
        prefs.clipboard_file_sync_enabled = v;
    }
    if let Some(v) = f
        .get("experimental_hybrid_gfx")
        .and_then(|x| x.value.as_bool())
    {
        prefs.experimental_hybrid_gfx = v;
    }
    if let Some(v) = f
        .get("hybrid_gfx_max_patch_kbps")
        .and_then(|x| x.value.as_u64())
    {
        prefs.hybrid_gfx_max_patch_kbps = sanitize_hybrid_max_patch_kbps(v.min(u32::MAX as u64) as u32);
    }
    if let Some(v) = f
        .get("auto_update_enabled")
        .and_then(|x| x.value.as_bool())
    {
        prefs.auto_update_enabled = v;
    }
    apply_ui_preferences_runtime(prefs);
}

pub fn apply_ui_preferences_patch(
    prefs: &mut UiPreferencesView,
    patch: &UiPreferencesPatch<'_>,
) {
    if let Some(lang) = patch.language.and_then(sanitize_pref_token) {
        prefs.language = Some(lang);
    }
    if let Some(th) = patch.theme.and_then(sanitize_pref_token) {
        prefs.theme = Some(th);
    }
    if let Some(flag) = patch.prefer_official_relay_only {
        prefs.prefer_official_relay_only = flag;
    }
    if let Some(keep_conn) = patch.keep_connection_on_stage_exit {
        prefs.keep_connection_on_stage_exit = keep_conn;
    }
    if let Some(auto_pip) = patch.mobile_auto_pip_on_background {
        prefs.mobile_auto_pip_on_background = auto_pip;
    }
    if let Some(next_relay_id) = patch
        .preferred_self_hosted_relay_id
        .and_then(sanitize_relay_pref_id)
    {
        prefs.preferred_self_hosted_relay_id = next_relay_id;
    }
    if let Some(next_official_id) = patch
        .preferred_official_relay_id
        .and_then(sanitize_relay_pref_id)
    {
        prefs.preferred_official_relay_id = next_official_id;
    }
    if let Some(sync_en) = patch.relay_sync_enabled {
        prefs.relay_sync_enabled = sync_en;
    }
    if let Some(sync_keys) = patch.relay_sync_include_keys {
        prefs.relay_sync_include_keys = sync_keys;
    }
    if let Some(bk_en) = patch.boss_key_enabled {
        prefs.boss_key_enabled = bk_en;
    }
    if let Some(bk_sc) = patch.boss_key_shortcut {
        let trimmed = bk_sc.trim();
        if !trimmed.is_empty() && trimmed.len() <= 64 {
            prefs.boss_key_shortcut = trimmed.to_owned();
        }
    }
    if let Some(bk_mute) = patch.boss_key_mute_audio {
        prefs.boss_key_mute_audio = bk_mute;
    }
    if let Some(bk_tray) = patch.boss_key_hide_tray {
        prefs.boss_key_hide_tray = bk_tray;
    }
    if let Some(route_mode) = patch.connection_route_mode {
        prefs.connection_route_mode =
            kuku_remote::p2p_config::ConnectionRouteMode::parse(route_mode)
                .as_str()
                .to_owned();
    }
    if let Some(relay_mode) = patch.relay_transport_mode {
        prefs.relay_transport_mode =
            kuku_remote::p2p_config::RelayTransportMode::parse(relay_mode)
                .as_str()
                .to_owned();
    }
    if let Some(disable_dscp) = patch.relay_disable_dscp {
        prefs.relay_disable_dscp = disable_dscp;
    }
    if let Some(direct_enc) = patch.direct_encryption_mode {
        prefs.direct_encryption_mode = kuku_proto::DirectCipherMode::parse_pref(direct_enc)
            .as_str()
            .to_owned();
    }
    if let Some(allow_wan) = patch.allow_wan_p2p_unencrypted {
        prefs.allow_wan_p2p_unencrypted = allow_wan;
    }
    if let Some(host_floor) = patch.host_min_direct_encryption_mode {
        prefs.host_min_direct_encryption_mode =
            kuku_proto::DirectCipherMode::parse_min_floor(host_floor)
                .as_str()
                .to_owned();
    }
    if let Some(hide_to_tray) = patch.lite_hide_to_tray {
        prefs.lite_hide_to_tray = hide_to_tray;
    }
    if let Some(hide_dock) = patch.hide_dock_when_in_tray {
        prefs.hide_dock_when_in_tray = hide_dock;
    }
    if let Some(clip_files) = patch.clipboard_file_sync_enabled {
        prefs.clipboard_file_sync_enabled = clip_files;
    }
    if let Some(exp_hybrid) = patch.experimental_hybrid_gfx {
        prefs.experimental_hybrid_gfx = exp_hybrid;
    }
    if let Some(max_kbps) = patch.hybrid_gfx_max_patch_kbps {
        prefs.hybrid_gfx_max_patch_kbps = sanitize_hybrid_max_patch_kbps(max_kbps);
    }
    if let Some(ch) = patch.update_channel {
        prefs.update_channel = sanitize_update_channel(ch);
    }
    if let Some(pm) = patch.update_prompt_mode {
        prefs.update_prompt_mode = sanitize_update_prompt_mode(pm);
    }
    if let Some(auto_upd) = patch.auto_update_enabled {
        prefs.auto_update_enabled = auto_upd;
    }
    apply_ui_preferences_runtime(prefs);
}

pub fn load_ui_preferences(data_dir: &Path) -> UiPreferencesView {
    if kuku_remote::portable::is_portable_mode() {
        let pub_prefs = fs::read_to_string(
            data_dir.join(kuku_remote::portable::PORTABLE_PREFS_PUBLIC_FILE),
        )
        .ok()
        .and_then(|s| serde_json::from_str::<PortablePublicUiPrefs>(&s).ok())
        .unwrap_or_default();
        return UiPreferencesView {
            language: pub_prefs.language.as_deref().and_then(sanitize_pref_token),
            theme: pub_prefs.theme.as_deref().and_then(sanitize_pref_token),
            ..UiPreferencesView::default()
        };
    }
    fs::read_to_string(data_dir.join("ui_preferences.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

pub fn save_ui_preferences_patch(data_dir: &Path, patch: &UiPreferencesPatch<'_>) -> UiPreferencesView {
    let mut prefs = load_ui_preferences(data_dir);
    apply_ui_preferences_patch(&mut prefs, patch);
    if kuku_remote::portable::is_read_only_portable() {
        return prefs;
    }
    if kuku_remote::portable::is_portable_mode() {
        persist_portable_public_ui_prefs(data_dir, &prefs);
        return prefs;
    }
    if let Ok(json) = serde_json::to_string_pretty(&prefs) {
        let tmp = data_dir.join("ui_preferences.json.tmp");
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, data_dir.join("ui_preferences.json"));
        }
    }
    prefs
}

#[allow(clippy::too_many_arguments)]
pub fn save_ui_preferences(
    data_dir: &Path,
    language: Option<&str>,
    theme: Option<&str>,
    prefer_official_relay_only: Option<bool>,
    keep_connection_on_stage_exit: Option<bool>,
    mobile_auto_pip_on_background: Option<bool>,
    preferred_self_hosted_relay_id: Option<&str>,
    relay_sync_enabled: Option<bool>,
    relay_sync_include_keys: Option<bool>,
) -> UiPreferencesView {
    save_ui_preferences_patch(
        data_dir,
        &UiPreferencesPatch {
            language,
            theme,
            prefer_official_relay_only,
            keep_connection_on_stage_exit,
            mobile_auto_pip_on_background,
            preferred_self_hosted_relay_id,
            relay_sync_enabled,
            relay_sync_include_keys,
            ..Default::default()
        },
    )
}

pub fn get_client(
    state: &RemoteAppState,
    host_id: &str,
) -> Result<Arc<KrpRemoteClient>, String> {
    let mut map = state
        .clients
        .lock()
        .map_err(|_| "clients lock poisoned".to_owned())?;
    let Some(client) = map.get(host_id).cloned() else {
        return Err(format!("host '{host_id}' is not connected"));
    };
    if !client.is_connected() {
        map.remove(host_id);
        return Err(format!("host '{host_id}' disconnected"));
    }
    Ok(client)
}

pub fn is_standalone_remote_window_label(label: &str) -> bool {
    label.starts_with("remote-") || label.starts_with("vm-")
}

#[cfg(any(not(mobile), test))]
pub fn is_stage_remote_window_label(label: &str) -> bool {
    label.starts_with("remote-vm-")
}

/// Handles shared headless service / UAC / OTA / VDD / loginwindow-agent / crash-watchdog
/// sub-invocations before any GUI toolkit initializes. Returns `Some(exit_code)` if the current
/// process was launched as a headless helper and should exit immediately.
pub fn run_early_headless_cli_if_needed() -> Option<i32> {
    kuku_proto::register_native_build_version(env!("KUKU_NATIVE_BUILD_VERSION"));
    kuku_proto::register_native_release_key(env!("KUKU_DERIVED_RELEASE_KEY"));

    #[cfg(target_os = "linux")]
    {
        if !std::env::args()
            .skip(1)
            .any(|a| a == "--linux-prelogin-service" || a == "--ota-boot-guard")
        {
            appimage_host_libs::maybe_reexec_appimage_with_host_system_libs();
        }
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let raw_args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(pos) = raw_args.iter().position(|a| a == "--ota-boot-guard") {
            let child_pid = raw_args
                .get(pos + 1)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            let dir_s = raw_args.get(pos + 2).map(String::as_str).unwrap_or("");
            if !dir_s.is_empty() {
                let code = ota_rollback::run_ota_boot_guard_blocking(child_pid, Path::new(dir_s));
                return Some(code);
            }
            return Some(0);
        }
    }

    #[cfg(target_os = "linux")]
    {
        let raw_args: Vec<String> = std::env::args().skip(1).collect();
        if raw_args.iter().any(|a| a == "--linux-prelogin-service") {
            linux_service::run_linux_prelogin_service();
            return Some(0);
        }
    }

    #[cfg(target_os = "windows")]
    {
        let raw_args: Vec<String> = std::env::args().skip(1).collect();
        if raw_args.iter().any(|a| a == "--windows-service") {
            win_service::run_windows_service_entry();
            return Some(0);
        }
        if let Some(pos) = raw_args.iter().position(|a| a == "--uac-desktop-worker") {
            let desk = raw_args
                .get(pos + 1)
                .map(String::as_str)
                .unwrap_or("Winlogon");
            let sup_pid = raw_args
                .get(pos + 2)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            win_service::run_windows_uac_desktop_worker(desk, sup_pid);
            return Some(0);
        }
        if raw_args.iter().any(|a| a == "--uac-helper") {
            win_service::run_windows_uac_helper();
            return Some(0);
        }
        if raw_args.iter().any(|a| a == "--ensure-windows-service") {
            win_service::ensure_windows_uac_service_installed_and_running(None);
            return Some(0);
        }
        if let Some(pos) = raw_args.iter().position(|a| a == "--apply-windows-core-ota") {
            if let (Some(staged_s), Some(target_s), Some(ver_s)) = (
                raw_args.get(pos + 1),
                raw_args.get(pos + 2),
                raw_args.get(pos + 3),
            ) {
                let old_ver = raw_args.get(pos + 4).map(String::as_str);
                let code = ota_updater::run_elevated_windows_core_ota_helper(
                    Path::new(staged_s),
                    Path::new(target_s),
                    ver_s,
                    old_ver,
                );
                return Some(code);
            }
            return Some(2);
        }
        if let Some(pos) = raw_args.iter().position(|a| a == "--install-windows-prelogin") {
            if let Some(dir) = raw_args.get(pos + 1) {
                let _ = win_service::apply_windows_prelogin_install_elevated(Path::new(dir));
            }
            return Some(0);
        }
        if raw_args.iter().any(|a| a == "--uninstall-windows-prelogin") {
            let _ = win_service::apply_windows_prelogin_uninstall_elevated();
            return Some(0);
        }
        if let Some(pos) = raw_args.iter().position(|a| a == "--provision-windows-vdd") {
            let dir_s = raw_args.get(pos + 1).map(String::as_str).unwrap_or("");
            let w = raw_args
                .get(pos + 2)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1920);
            let h = raw_args
                .get(pos + 3)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1080);
            let hz = raw_args
                .get(pos + 4)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(60);
            let count = raw_args
                .get(pos + 5)
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(1);
            let code = i32::from(
                win_vdd::handle_elevated_vdd_cli_provision(dir_s, w, h, hz, count).is_err(),
            );
            return Some(code);
        }
        if raw_args.iter().any(|a| a == "--loginwindow-agent") {
            win_service::run_headless_loginwindow_agent();
            return Some(0);
        }
    }

    ota_updater::cleanup_stale_old_executables();

    #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
    {
        let raw_args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(pos) = raw_args.iter().position(|a| a == "--crash-watchdog") {
            if let (Some(pid_s), Some(dir_s)) = (raw_args.get(pos + 1), raw_args.get(pos + 2))
                && let Ok(parent_pid) = pid_s.parse::<u32>()
            {
                kuku_proto::run_crash_watchdog_blocking(parent_pid, Path::new(dir_s));
            }
            return Some(0);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_bg_works_from_non_tokio_thread_without_panic() {
        let res = std::thread::spawn(|| {
            let (tx, rx) = std::sync::mpsc::channel();
            let _jh = crate::spawn_bg(async move {
                let _ = tx.send(42u32);
            });
            rx.recv_timeout(std::time::Duration::from_secs(5))
                .expect("spawn_bg task should complete off-runtime")
        })
        .join()
        .expect("bare OS thread must not panic in spawn_bg");
        assert_eq!(res, 42);
    }

    #[test]
    fn frame_ws_and_startup_helpers_do_not_panic_from_bare_os_thread() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-rt-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let dir_clone = dir.clone();

        std::thread::spawn(move || {
            let state = RemoteAppState::with_data_dir_headless_mcp(dir_clone.clone());

            let port = crate::frame_ws::spawn_frame_ws_server(
                Arc::clone(&state.clients),
                state.frame_ws_tickets.clone(),
            );
            assert_ne!(port, 0, "frame_ws should bind loopback port off-runtime");

            crate::ota_updater::spawn_background_ui_ota_prefetch(
                dir_clone,
                kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned(),
                "macos-aarch64",
            );

            state.detach_window_display_slots_async("main");
            let _ = crate::ops::expire_temporary_session(&state);
        })
        .join()
        .expect("startup/session helpers must not panic on bare OS thread");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn preferred_official_relay_id_persists_clears_and_deserializes_legacy_json() {
        let _guard = super::lock_ui_pref_runtime_for_test();
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-official-relay-pref-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);

        // Legacy JSON without `preferred_official_relay_id`
        let legacy = serde_json::json!({
            "language": "zh",
            "theme": "dark",
            "prefer_official_relay_only": false
        });
        fs::write(dir.join("ui_preferences.json"), legacy.to_string())
            .expect("write legacy ui_preferences.json");
        let loaded_legacy = load_ui_preferences(&dir);
        assert_eq!(loaded_legacy.preferred_official_relay_id, None);
        assert!(!loaded_legacy.lite_hide_to_tray);

        let saved_tray = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                lite_hide_to_tray: Some(true),
                ..Default::default()
            },
        );
        assert!(saved_tray.lite_hide_to_tray);
        assert!(load_ui_preferences(&dir).lite_hide_to_tray);

        // Save specific official relay node ID
        let saved = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                preferred_official_relay_id: Some("relay-hk-01"),
                ..Default::default()
            },
        );
        assert_eq!(
            saved.preferred_official_relay_id.as_deref(),
            Some("relay-hk-01")
        );
        assert_eq!(
            load_ui_preferences(&dir).preferred_official_relay_id.as_deref(),
            Some("relay-hk-01")
        );

        // Clear via empty string and `__auto__`
        let cleared_empty = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                preferred_official_relay_id: Some(""),
                ..Default::default()
            },
        );
        assert_eq!(cleared_empty.preferred_official_relay_id, None);

        let _ = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                preferred_official_relay_id: Some("relay-sg-02"),
                ..Default::default()
            },
        );
        let cleared_auto = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                preferred_official_relay_id: Some("__auto__"),
                ..Default::default()
            },
        );
        assert_eq!(cleared_auto.preferred_official_relay_id, None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hide_dock_when_in_tray_defaults_false_and_round_trips_via_patch_and_prefs_v2() {
        let _guard = super::lock_ui_pref_runtime_for_test();
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-hide-dock-pref-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);

        let default_prefs = UiPreferencesView::default();
        assert!(!default_prefs.hide_dock_when_in_tray);

        // Legacy JSON omitting `hide_dock_when_in_tray` defaults to `false`
        fs::write(
            dir.join("ui_preferences.json"),
            serde_json::json!({ "language": "zh" }).to_string(),
        )
        .expect("write legacy ui_preferences.json");
        let loaded_legacy = load_ui_preferences(&dir);
        assert!(!loaded_legacy.hide_dock_when_in_tray);

        // Persist `true` via patch and reload from disk
        let saved_on = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                hide_dock_when_in_tray: Some(true),
                ..Default::default()
            },
        );
        assert!(saved_on.hide_dock_when_in_tray);
        assert!(load_ui_preferences(&dir).hide_dock_when_in_tray);

        // Persist `false` via patch and verify PrefsV2 round-trip
        let saved_off = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                hide_dock_when_in_tray: Some(false),
                ..Default::default()
            },
        );
        assert!(!saved_off.hide_dock_when_in_tray);
        assert!(!load_ui_preferences(&dir).hide_dock_when_in_tray);

        let mut prefs_v2 = kuku_proto::SyncPrefsV2Payload::default();
        prefs_v2.fields.insert(
            "hide_dock_when_in_tray".to_owned(),
            kuku_proto::SyncPrefField {
                value: serde_json::json!(true),
                updated_at_ms: 100,
                rev: 1,
            },
        );
        let mut from_v2 = UiPreferencesView::default();
        apply_prefs_v2_to_ui_prefs(&mut from_v2, &prefs_v2);
        assert!(from_v2.hide_dock_when_in_tray);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clipboard_file_sync_enabled_defaults_false_and_toggles_runtime_flag() {
        let _guard = super::lock_ui_pref_runtime_for_test();
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-clip-file-sync-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);

        let default_prefs = UiPreferencesView::default();
        assert!(!default_prefs.clipboard_file_sync_enabled);
        apply_ui_preferences_runtime(&default_prefs);
        assert!(!is_clipboard_file_sync_enabled());

        // Legacy JSON omitting `clipboard_file_sync_enabled` defaults to `false`
        fs::write(
            dir.join("ui_preferences.json"),
            serde_json::json!({ "language": "en" }).to_string(),
        )
        .expect("write legacy ui_preferences.json");
        let loaded_legacy = load_ui_preferences(&dir);
        assert!(!loaded_legacy.clipboard_file_sync_enabled);

        let saved_on = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                clipboard_file_sync_enabled: Some(true),
                ..Default::default()
            },
        );
        assert!(saved_on.clipboard_file_sync_enabled);
        assert!(load_ui_preferences(&dir).clipboard_file_sync_enabled);
        assert!(is_clipboard_file_sync_enabled());

        let saved_off = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                clipboard_file_sync_enabled: Some(false),
                ..Default::default()
            },
        );
        assert!(!saved_off.clipboard_file_sync_enabled);
        assert!(!load_ui_preferences(&dir).clipboard_file_sync_enabled);
        assert!(!is_clipboard_file_sync_enabled());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn keep_connection_on_stage_exit_defaults_false_and_persists_explicit_toggle() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-keep-conn-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);

        assert!(!UiPreferencesView::default().keep_connection_on_stage_exit);

        fs::write(
            dir.join("ui_preferences.json"),
            serde_json::json!({ "language": "zh-CN" }).to_string(),
        )
        .expect("write legacy ui_preferences.json");
        assert!(!load_ui_preferences(&dir).keep_connection_on_stage_exit);

        let saved_on = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                keep_connection_on_stage_exit: Some(true),
                ..Default::default()
            },
        );
        assert!(saved_on.keep_connection_on_stage_exit);
        assert!(load_ui_preferences(&dir).keep_connection_on_stage_exit);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn add_stage_tab_supports_same_host_multi_display_and_deduplicates() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-stage-tab-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let state = RemoteAppState::with_data_dir(dir.clone());
        {
            let mut wins = state.standalone_windows.lock().unwrap();
            wins.insert(
                "remote-1".to_owned(),
                StandaloneWindowBinding {
                    slot_key: "remote-1".to_owned(),
                    host_id: "host-a".to_owned(),
                    target_id: "display-0".to_owned(),
                    tabs: vec![StageTabEntry {
                        host_id: "host-a".to_owned(),
                        target_id: "display-0".to_owned(),
                        title: "Host A · Display 1".to_owned(),
                    }],
                    active_index: 0,
                    building: false,
                    dedicated_slot: false,
                    last_focused_seq: 1,
                },
            );
        }

        // Add Display 2 of same host -> 2 tabs, active_index = 1
        let (p1, _) = state
            .add_stage_tab_in_state("remote-1", "host-a", "display-1", Some("Host A · Display 2"), 2)
            .expect("add display-1");
        assert_eq!(p1.tabs.len(), 2);
        assert_eq!(p1.active_index, 1);
        assert_eq!(p1.tabs[p1.active_index].target_id, "display-1");

        // Re-adding existing (host-a, display-0) activates tab 0 without duplicating
        let (p2, _) = state
            .add_stage_tab_in_state("remote-1", "host-a", "display-0", None, 3)
            .expect("focus existing display-0");
        assert_eq!(p2.tabs.len(), 2);
        assert_eq!(p2.active_index, 0);

        // Switching active tab 0 to display-1 (already open in tab 1) activates tab 1 instead of duplicating
        let (p3, _) = state
            .update_stage_tab_target_in_state("remote-1", "host-a", "display-1", None)
            .expect("switch to existing display-1");
        assert_eq!(p3.tabs.len(), 2);
        assert_eq!(p3.active_index, 1);

        // Removing Display 2 keeps Display 1 open with remaining_has_same_host == true
        let removed = state
            .remove_stage_tab_in_state("remote-1", "host-a", Some("display-1"))
            .expect("remove display-1")
            .expect("removed outcome");
        assert_eq!(removed.remaining_count, 1);
        assert!(removed.remaining_has_same_host);
        let (next_payload, next_title, next_host) =
            removed.next_payload.expect("next payload");
        assert_eq!(next_title, "Host A · Display 1");
        assert_eq!(next_host, "host-a");
        assert_eq!(next_payload.tabs.len(), 1);
        assert_eq!(next_payload.tabs[0].target_id, "display-0");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn hybrid_gfx_ui_prefs_default_off_persist_and_round_trip_prefs_v2() {
        let _guard = super::lock_ui_pref_runtime_for_test();
        let dir = std::env::temp_dir().join(format!(
            "kuku-backend-hybrid-gfx-pref-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);

        let defaults = UiPreferencesView::default();
        assert!(!defaults.experimental_hybrid_gfx);
        assert_eq!(defaults.hybrid_gfx_max_patch_kbps, DEFAULT_HYBRID_GFX_MAX_PATCH_KBPS);

        // Legacy JSON omitting KuKu-GFX fields must default experimental_hybrid_gfx to false.
        fs::write(
            dir.join("ui_preferences.json"),
            serde_json::json!({ "language": "zh" }).to_string(),
        )
        .expect("write legacy ui_preferences.json");
        let loaded_legacy = load_ui_preferences(&dir);
        assert!(!loaded_legacy.experimental_hybrid_gfx);
        assert_eq!(
            loaded_legacy.hybrid_gfx_max_patch_kbps,
            DEFAULT_HYBRID_GFX_MAX_PATCH_KBPS
        );

        let saved_on = save_ui_preferences_patch(
            &dir,
            &UiPreferencesPatch {
                experimental_hybrid_gfx: Some(true),
                hybrid_gfx_max_patch_kbps: Some(20_000),
                ..Default::default()
            },
        );
        assert!(saved_on.experimental_hybrid_gfx);
        assert_eq!(saved_on.hybrid_gfx_max_patch_kbps, 20_000);
        let reloaded = load_ui_preferences(&dir);
        assert!(reloaded.experimental_hybrid_gfx);
        assert_eq!(reloaded.hybrid_gfx_max_patch_kbps, 20_000);

        let mut prefs_v2 = kuku_proto::SyncPrefsV2Payload::default();
        prefs_v2.fields.insert(
            "experimental_hybrid_gfx".to_owned(),
            kuku_proto::SyncPrefField {
                value: serde_json::json!(true),
                updated_at_ms: 101,
                rev: 1,
            },
        );
        prefs_v2.fields.insert(
            "hybrid_gfx_max_patch_kbps".to_owned(),
            kuku_proto::SyncPrefField {
                value: serde_json::json!(8000),
                updated_at_ms: 102,
                rev: 2,
            },
        );
        let mut from_v2 = UiPreferencesView::default();
        apply_prefs_v2_to_ui_prefs(&mut from_v2, &prefs_v2);
        assert!(from_v2.experimental_hybrid_gfx);
        assert_eq!(from_v2.hybrid_gfx_max_patch_kbps, 8000);

        let _ = fs::remove_dir_all(&dir);
    }
}
