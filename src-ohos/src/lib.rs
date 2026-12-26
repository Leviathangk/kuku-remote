//! `kuku-remote-ohos`: HarmonyOS NEXT (`aarch64-unknown-linux-ohos` / `x86_64-unknown-linux-ohos`)
//! native Node-API runtime for **KuKu远程** (`docs/12-HARMONYOS-REMOTE-ARCHITECTURE.md`).
//!
//! Architectural guarantees:
//! - **Zero external N-API crate dependencies**: links directly against OpenHarmony's system
//!   `libace_napi.z.so` under `#[cfg(target_env = "ohos")]` while compiling cleanly as a pure Rust
//!   `rlib` + `cdylib` on macOS/Linux/Windows for `cargo test --workspace --locked`.
//! - **Zero hypervisor coupling**: depends exclusively on `kuku-core`, `kuku-proto`, `kuku-apk`,
//!   and `kuku-remote` (never `kuku-qemu`, `kuku-image`, `kuku-graphics`, or `tauri`).
//! - **100% Controller & Security IPC Parity**: implements every `invoke(...)` command called by
//!   `kuku-remote/src/api/remote.ts`, plus bidirectional host event forwarding (`kuku:ohos-event`)
//!   and C ABI hooks (`kuku_ohos_*`) for the OpenHarmony C++ NDK H2/H3/H4 media & input modules.

pub mod agent_backend;
pub mod mcp_host;
#[cfg(feature = "cloud")]
pub mod qr_auth;

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use agent_backend::{
    OhosAgentHostBackend, OhosDisplayTarget, OhosInputInjectFn, OhosRequestKeyframeFn,
};
use kuku_core::{BUILTIN_PROFILES, InputDomainEvent, TouchSlotCommand, builtin_profile};
#[cfg(feature = "cloud")]
use kuku_proto::{
    CloudLoginRequest, CloudLoginResponse, CloudRegisterRequest, DEFAULT_OFFICIAL_CLOUD_URL,
    DeviceTrustMode, MeshDeviceRegistration,
};
use kuku_proto::{
    AndroidApkFlavor, DEFAULT_DISCOVERY_UDP_PORT, DEFAULT_KRP_PORT, DeviceMeshLease,
    EntitlementPolicy, KrpRpcMessage, KrpRpcRequest, MeshNodeSummary, NavActionCode,
    RemoteAppEntry, RemoteAppLaunchUri, RemoteFileEntry, RemoteFilesListing, RemoteNodeKind,
    RemoteTargetSummary, SelfHostedRelayNode, TransportPathKind, VideoFrameAck, VideoFrameCodec,
    account_hint_for_user,
};
use kuku_remote::frame_ws::{ClientsMap, FrameWsTicketStore, spawn_frame_ws_server_on_handle};
use kuku_remote::shortcut::RemoteShortcutRequest;
#[cfg(feature = "cloud")]
use kuku_remote::{
    AppUpdateCheckView, CloudClient, CloudMeshHandle, PersistedCloudSession, clear_cloud_session,
    init_cloud_authority_cache_dir, is_mobile_mesh_target, load_cloud_session,
    probe_direct_p2p_only_with_self_hosted, save_cloud_session, set_active_cloud_lease,
    smart_connect_mesh_node, smart_connect_mesh_node_with_fallback_consent, spawn_cloud_mesh_agent,
};
#[cfg(not(feature = "cloud"))]
use kuku_remote::{probe_direct_p2p_local, smart_connect_local_peer};
#[cfg(feature = "cloud")]
use kuku_remote::SELF_HOSTED_FALLBACK_CONSENT_PREFIX;
use kuku_remote::{
    DiscoveredPeer, KrpRemoteClient, OFFICIAL_RELAY_OVERRIDE_ID, PrivateNodeAnnounceMeta,
    RemoteHostBackend, SelfHostedRelayProbeResult, SelfHostedStandbyLiveState,
    StandbySelfHostedConfig, base64_decode, base64_encode, cancel_pending_auth, clear_standby_self_hosted, connect_self_hosted_room_relay_only,
    decode_relay_bundle_code, detect_local_lan_ips, encode_relay_bundle_code,
    init_global_controller_identity, init_global_pinned_hosts, init_network_profile_cache,
    invalidate_local_lan_ip_cache, invalidate_udp_preflight_cache, is_sealed_secret_at_rest, load_relay_sync_passphrase,
    load_self_hosted_relays, load_standby_self_hosted, normalize_relay_connection_mode,
    normalize_relay_link_mode, normalize_self_hosted_relay_node, now_epoch_ms, open_secret_at_rest,
    probe_self_hosted_node, remove_global_pinned_host_key, reset_network_transports,
    save_relay_sync_passphrase, save_self_hosted_relays, scan_lan_peers, seal_secret_at_rest,
    set_auth_pending_notifier, set_prefer_official_relay_only,
    smart_connect_self_hosted_peer_with_mode, spawn_private_node_standby_worker_with_telemetry,
    submit_pending_auth, zeroize_bytes, zeroize_string,
};
use mcp_host::{OhosMcpState, read_mcp_audit_recent};
#[cfg(feature = "cloud")]
use qr_auth::ActiveOhosQrChallenge;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const BOOKMARKS_FILE: &str = "saved_hosts.json";
const ACCOUNT_FILE: &str = "account.json";
const DEVICE_KEY_FILE: &str = "ohos_device_ed25519.json";
const DEVICE_NAME_FILE: &str = "device-name.txt";
const UI_PREFS_FILE: &str = "ui_preferences.json";
const MAX_BUFFERED_HOST_EVENTS: usize = 64;

/// Per-`host_id` exponential backoff ladder (`8s -> 20s -> 45s -> 120s -> 300s`) preventing
/// background silent-upgrade STUN/Cloud/UDP probe storms (`docs/12` + desktop `commands.rs` parity).
pub const SILENT_UPGRADE_BACKOFF_SECS: [u64; 5] = [8, 20, 45, 120, 300];
const UDP_REBIND_THROTTLE_INTERVAL: Duration = Duration::from_secs(12);

#[derive(Debug, Clone)]
struct SilentUpgradeBackoffState {
    failures: u32,
    next_allowed_at: Instant,
    last_udp_rebind_at: Option<Instant>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostEventEnvelope {
    pub event: String,
    pub payload: Value,
}

type HostEventListenerFn = Arc<dyn Fn(&HostEventEnvelope) + Send + Sync>;

/// Thread-safe host event dispatcher bridging Rust background notifications (`remote-auth-pending`,
/// `remote-host-kicked-by-peer`, `incoming-control-approval`, `kuku-ui-preferences-updated`, etc.)
/// into ArkTS (`kukuCore.onEvent`) -> `ArkWeb` `CustomEvent("kuku:ohos-event")`.
#[derive(Default)]
pub struct OhosEventSink {
    queue: Mutex<VecDeque<HostEventEnvelope>>,
    listener: RwLock<Option<HostEventListenerFn>>,
}

impl OhosEventSink {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_listener(&self, cb: Option<HostEventListenerFn>) {
        if let Ok(mut g) = self.listener.write() {
            *g = cb.clone();
        }
        if let Some(ref listener) = cb {
            let drained = self.drain();
            for env in &drained {
                listener(env);
            }
        }
    }

    pub fn emit(&self, event: &str, payload: Value) {
        let env = HostEventEnvelope {
            event: event.to_owned(),
            payload,
        };
        if let Ok(g) = self.listener.read()
            && let Some(ref cb) = *g
        {
            cb(&env);
            return;
        }
        if let Ok(mut q) = self.queue.lock() {
            if q.len() >= MAX_BUFFERED_HOST_EVENTS {
                q.pop_front();
            }
            q.push_back(env);
        }
    }

    pub fn drain(&self) -> Vec<HostEventEnvelope> {
        let Ok(mut q) = self.queue.lock() else {
            return Vec::new();
        };
        q.drain(..).collect()
    }
}

fn ui_pref_default_true() -> bool {
    true
}

fn ui_pref_default_direct_encryption_mode() -> String {
    "weak".to_owned()
}

fn ui_pref_default_host_min_direct_encryption_mode() -> String {
    "none".to_owned()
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
    #[serde(default)]
    pub relay_sync_enabled: bool,
    #[serde(default)]
    pub relay_sync_include_keys: bool,
    #[serde(default = "ui_pref_default_direct_encryption_mode")]
    pub direct_encryption_mode: String,
    #[serde(default)]
    pub allow_wan_p2p_unencrypted: bool,
    #[serde(default = "ui_pref_default_host_min_direct_encryption_mode")]
    pub host_min_direct_encryption_mode: String,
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
            relay_sync_enabled: false,
            relay_sync_include_keys: false,
            direct_encryption_mode: ui_pref_default_direct_encryption_mode(),
            allow_wan_p2p_unencrypted: false,
            host_min_direct_encryption_mode: ui_pref_default_host_min_direct_encryption_mode(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedHostBookmark {
    pub host_id: String,
    pub host_name: String,
    pub addr: String,
    #[serde(default)]
    pub security_pin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_identity_pubkey_hex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedDeviceKey {
    device_id: String,
    secret_hex: String,
    pubkey_hex: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OhosHostMetadata {
    pub files_dir: PathBuf,
    /// HarmonyOS `deviceInfo.deviceType`: `"phone"` | `"tablet"` | `"2in1"`.
    pub device_type: String,
    pub device_name: String,
    pub os_full_name: String,
}

impl Default for OhosHostMetadata {
    fn default() -> Self {
        let fallback_dir = std::env::temp_dir().join("kuku-remote-ohos");
        Self {
            files_dir: fallback_dir,
            device_type: "phone".to_owned(),
            device_name: "HarmonyOS Device".to_owned(),
            os_full_name: "HarmonyOS NEXT".to_owned(),
        }
    }
}

fn default_trust_mode_str() -> String {
    "trusted".to_owned()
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
    pub user_id: Option<String>,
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
            user_id: None,
            access_token: None,
            refresh_token: None,
            lease: None,
            policy: EntitlementPolicy::pioneer_free(),
            cloud_online: false,
            cloud_error: None,
            trust_mode: "trusted".to_owned(),
            temp_idle_timeout_mins: 30,
        }
    }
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
    pub is_lan: bool,
    pub direct_network: Option<kuku_remote::DirectNetwork>,
    #[serde(default)]
    pub effective_encryption_mode: kuku_proto::DirectCipherMode,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct PrivateCloudStatusView {
    pub enabled: bool,
    pub ws_url: String,
    pub has_key: bool,
    pub peer_code: String,
    pub device_id: String,
    #[serde(default)]
    pub relay_node_id: Option<String>,
    #[serde(default)]
    pub node_name: Option<String>,
    #[serde(default)]
    pub connection_state: String,
    #[serde(default)]
    pub last_error: Option<String>,
    #[serde(default)]
    pub server_version: Option<String>,
    #[serde(default)]
    pub server_pubkey_hex: Option<String>,
    #[serde(default)]
    pub pubkey_pinned: bool,
    #[serde(default)]
    pub rtt_ms: Option<u32>,
    #[serde(default)]
    pub mobile_controller_only: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteSessionLiveMeta {
    pub cursor_css: String,
    pub cursor_visible: bool,
    pub clipboard_seq: u64,
    pub clipboard_text: Option<String>,
    pub live_rtt_ms: u32,
    pub udp_active: bool,
    pub transport_kind: TransportPathKind,
    pub addr: String,
    #[serde(default)]
    pub is_lan: bool,
    pub direct_network: Option<kuku_remote::DirectNetwork>,
    pub effective_encryption_mode: kuku_proto::DirectCipherMode,
    pub local_nic_hash: u64,
    pub capture_ms: f32,
    pub encode_ms: f32,
    pub pacer_ms: f32,
    pub decode_ms: f32,
    pub fec_active: bool,
    pub fec_recovered: u64,
    pub quality_tier: u8,
    pub session_state: String,
    #[serde(default)]
    pub targets_hash: u64,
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

pub struct OhosRemoteRuntime {
    rt: tokio::runtime::Runtime,
    meta: RwLock<OhosHostMetadata>,
    device_id: RwLock<String>,
    device_pubkey_hex: RwLock<String>,
    pub(crate) clients: ClientsMap,
    connect_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    silent_upgrade_backoff: Mutex<HashMap<String, SilentUpgradeBackoffState>>,
    last_net_reset_nic_hash: AtomicU64,
    #[cfg(feature = "cloud")]
    last_feedback_rev: AtomicU64,
    frame_ws_port: AtomicU16,
    frame_ws_tickets: FrameWsTicketStore,
    pub(crate) bookmarks: RwLock<Vec<SavedHostBookmark>>,
    account: RwLock<AccountSessionView>,
    #[cfg(feature = "cloud")]
    cloud_handle: Mutex<Option<CloudMeshHandle>>,
    #[cfg(feature = "cloud")]
    pub(crate) qr_challenge: Arc<Mutex<Option<ActiveOhosQrChallenge>>>,
    standby_sh_config: RwLock<Option<StandbySelfHostedConfig>>,
    standby_sh_telemetry: Arc<RwLock<SelfHostedStandbyLiveState>>,
    standby_sh_shutdown: Mutex<Option<tokio::sync::watch::Sender<bool>>>,
    pending_launch: Mutex<Option<RemoteAppLaunchUri>>,
    pending_packages: Mutex<Vec<String>>,
    staged_uploads: Mutex<HashMap<String, PathBuf>>,
    pointer_locked: AtomicBool,
    #[cfg(feature = "cloud")]
    #[allow(clippy::type_complexity)]
    cached_update_check: RwLock<Option<(String, String, AppUpdateCheckView, Instant)>>,
    pub(crate) events: Arc<OhosEventSink>,
    pub(crate) agent_backend: Arc<OhosAgentHostBackend>,
    pub(crate) mobile_host_antifraud_challenge:
        Mutex<Option<kuku_remote::mobile_antifraud::MobileHostAntiFraudChallengeState>>,
    mcp_state: OnceLock<OhosMcpState>,
}

static GLOBAL_RUNTIME: OnceLock<Arc<OhosRemoteRuntime>> = OnceLock::new();

pub fn global_ohos_runtime() -> Arc<OhosRemoteRuntime> {
    GLOBAL_RUNTIME
        .get_or_init(|| {
            let rt = OhosRemoteRuntime::new(OhosHostMetadata::default())
                .expect("failed to initialize Tokio runtime for HarmonyOS");
            let events_for_auth = Arc::clone(&rt.events);
            set_auth_pending_notifier(Arc::new(move |notice| {
                if let Ok(val) = serde_json::to_value(&notice) {
                    events_for_auth.emit("remote-auth-pending", val);
                }
            }));
            rt
        })
        .clone()
}

/// Computes the IEEE-754 53-bit exact FNV-1a topology digest over `targets` (`!==` safe in JS).
pub fn compute_targets_topology_hash(targets: &[RemoteTargetSummary]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = FNV_OFFSET ^ (targets.len() as u64);
    let mut mix = |v: u64| {
        h ^= v;
        h = h.wrapping_mul(FNV_PRIME);
    };
    for t in targets {
        for &b in t.id.as_bytes() {
            mix(u64::from(b));
        }
        for &b in t.status.as_bytes() {
            mix(u64::from(b));
        }
        mix(u64::from(t.resolution.0));
        mix(u64::from(t.resolution.1));
        mix(u64::from(t.refresh_rate));
    }
    (h & 0x001F_FFFF_FFFF_FFFF).max(1)
}

fn nic_hash_cache() -> &'static Mutex<Option<(Instant, u64)>> {
    static CACHE: OnceLock<Mutex<Option<(Instant, u64)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn compute_local_nic_hash_uncached() -> u64 {
    use std::hash::{Hash, Hasher};
    invalidate_local_lan_ip_cache();
    let mut ips = detect_local_lan_ips(0);
    ips.sort();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ips.hash(&mut h);
    let val = h.finish().max(1);
    if let Ok(mut g) = nic_hash_cache().lock() {
        *g = Some((Instant::now(), val));
    }
    val
}

fn compute_local_nic_hash_cached() -> u64 {
    if let Ok(g) = nic_hash_cache().lock()
        && let Some((at, val)) = *g
        && at.elapsed() < Duration::from_millis(1500)
        && val != 0
    {
        return val;
    }
    compute_local_nic_hash_uncached()
}

fn is_private_lan_endpoint_str(addr: &str) -> bool {
    let trimmed = addr.trim();
    if trimmed.starts_with("ws://") || trimmed.starts_with("wss://") {
        return false;
    }
    let Ok(sa) = trimmed.parse::<std::net::SocketAddr>() else {
        return false;
    };
    match sa.ip() {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || (kuku_remote::ws::is_private_lan_ip(&std::net::IpAddr::V4(v4))
                    && !kuku_remote::discovery::is_cgnat_or_sdwan_ipv4(v4))
        }
        std::net::IpAddr::V6(v6) => v6.is_loopback(),
    }
}

fn format_host_port(raw_addr: &str, default_port: u16) -> String {
    let trimmed = raw_addr.trim();
    if trimmed.parse::<std::net::SocketAddr>().is_ok() {
        return trimmed.to_owned();
    }
    if trimmed.starts_with('[') {
        return if trimmed.ends_with(']') {
            format!("{trimmed}:{default_port}")
        } else {
            trimmed.to_owned()
        };
    }
    if trimmed.parse::<std::net::Ipv6Addr>().is_ok() {
        return format!("[{trimmed}]:{default_port}");
    }
    if trimmed.contains(':') {
        trimmed.to_owned()
    } else {
        format!("{trimmed}:{default_port}")
    }
}

fn sanitize_custom_device_name(raw: Option<&str>) -> Option<String> {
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
    (!cleaned.is_empty()).then_some(cleaned)
}

fn resolve_device_name(dir: &Path, fallback_hardware_name: &str) -> String {
    if let Ok(raw) = fs::read_to_string(dir.join(DEVICE_NAME_FILE))
        && let Some(custom) = sanitize_custom_device_name(Some(&raw))
    {
        return custom;
    }
    let trimmed = fallback_hardware_name.trim();
    if trimmed.is_empty() {
        "HarmonyOS Device".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn persist_device_name(dir: &Path, custom: Option<&str>, fallback_hardware_name: &str) -> String {
    let custom_file = dir.join(DEVICE_NAME_FILE);
    match sanitize_custom_device_name(custom) {
        Some(clean) => {
            let _ = fs::create_dir_all(dir);
            let _ = fs::write(&custom_file, &clean);
            clean
        }
        None => {
            let _ = fs::remove_file(&custom_file);
            let trimmed = fallback_hardware_name.trim();
            if trimmed.is_empty() {
                "HarmonyOS Device".to_owned()
            } else {
                trimmed.to_owned()
            }
        }
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn load_or_create_device_identity(dir: &Path) -> (String, String) {
    let _ = fs::create_dir_all(dir);
    let path = dir.join(DEVICE_KEY_FILE);
    if let Ok(raw) = fs::read_to_string(&path)
        && let Ok(parsed) = serde_json::from_str::<PersistedDeviceKey>(&raw)
        && !parsed.device_id.is_empty()
        && parsed.pubkey_hex.len() == 64
    {
        return (parsed.device_id, parsed.pubkey_hex);
    }
    let mut secret = [0u8; 32];
    rand::RngCore::fill_bytes(&mut rand::rng(), &mut secret);
    let signing = ed25519_dalek::SigningKey::from_bytes(&secret);
    let pubkey_hex = hex_encode(signing.verifying_key().as_bytes());
    let device_id = format!("ohos-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
    let rec = PersistedDeviceKey {
        device_id: device_id.clone(),
        secret_hex: hex_encode(&secret),
        pubkey_hex: pubkey_hex.clone(),
    };
    if let Ok(json_str) = serde_json::to_string_pretty(&rec) {
        let _ = fs::write(&path, json_str);
    }
    zeroize_bytes(&mut secret);
    (device_id, pubkey_hex)
}

pub(crate) fn load_or_create_ohos_pin_key(dir: &Path) -> Result<[u8; 32], String> {
    use rand::RngCore;
    let _ = fs::create_dir_all(dir);
    let key_path = dir.join(".host_pin_master.key");
    if let Ok(raw) = fs::read(&key_path)
        && raw.len() == 32
    {
        let mut key = [0u8; 32];
        key.copy_from_slice(&raw);
        return Ok(key);
    }
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    let _ = fs::write(&key_path, key);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
    }
    Ok(key)
}

pub(crate) fn load_bookmarks(dir: &Path) -> Vec<SavedHostBookmark> {
    let mut list: Vec<SavedHostBookmark> = fs::read_to_string(dir.join(BOOKMARKS_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let mut needs_migration = false;
    let key_opt = load_or_create_ohos_pin_key(dir).ok();
    for bm in &mut list {
        if let Some(raw_pin) = bm.security_pin.as_deref() {
            let trimmed = raw_pin.trim();
            if trimmed.is_empty() {
                bm.security_pin = None;
                continue;
            }
            if is_sealed_secret_at_rest(trimmed) {
                if let Some(ref key) = key_opt
                    && let Ok(plain) = open_secret_at_rest(key, trimmed)
                {
                    bm.security_pin = if plain.is_empty() { None } else { Some(plain) };
                } else {
                    bm.security_pin = None;
                }
            } else {
                needs_migration = true;
            }
        }
    }
    if let Some(mut key) = key_opt {
        zeroize_bytes(&mut key);
    }
    if needs_migration {
        save_bookmarks(dir, &list);
    }
    list
}

pub(crate) fn save_bookmarks(dir: &Path, list: &[SavedHostBookmark]) {
    let _ = fs::create_dir_all(dir);
    let key_opt = load_or_create_ohos_pin_key(dir).ok();
    let sealed_list: Vec<SavedHostBookmark> = list
        .iter()
        .cloned()
        .map(|mut bm| {
            if let Some(raw_pin) = bm.security_pin.as_deref() {
                let trimmed = raw_pin.trim();
                if trimmed.is_empty() {
                    bm.security_pin = None;
                } else if let Some(ref key) = key_opt
                    && let Ok(sealed) = seal_secret_at_rest(key, trimmed)
                {
                    bm.security_pin = Some(sealed);
                }
            }
            bm
        })
        .collect();
    if let Some(mut key) = key_opt {
        zeroize_bytes(&mut key);
    }
    if let Ok(s) = serde_json::to_string_pretty(&sealed_list) {
        let tmp = dir.join(".saved_hosts.json.tmp");
        if fs::write(&tmp, &s).is_ok() {
            let _ = fs::rename(&tmp, dir.join(BOOKMARKS_FILE));
        } else {
            let _ = fs::write(dir.join(BOOKMARKS_FILE), s);
        }
    }
}

#[cfg(feature = "cloud")]
fn load_account_metadata(dir: &Path) -> AccountSessionView {
    #[cfg(feature = "cloud")]
    init_cloud_authority_cache_dir(dir);
    let acc: AccountSessionView = fs::read_to_string(dir.join(ACCOUNT_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    #[cfg(feature = "cloud")]
    set_active_cloud_lease(acc.lease.clone());
    acc
}

fn save_account_metadata(dir: &Path, acc: &AccountSessionView) {
    let _ = fs::create_dir_all(dir);
    #[cfg(feature = "cloud")]
    {
        init_cloud_authority_cache_dir(dir);
        set_active_cloud_lease(acc.lease.clone());
    }
    if let Ok(raw) = serde_json::to_string_pretty(acc) {
        let _ = fs::write(dir.join(ACCOUNT_FILE), raw);
    }
}

fn load_ui_preferences(dir: &Path) -> UiPreferencesView {
    fs::read_to_string(dir.join(UI_PREFS_FILE))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

#[allow(clippy::too_many_arguments)]
fn save_ui_preferences(
    dir: &Path,
    language: Option<&str>,
    theme: Option<&str>,
    prefer_official_relay_only: Option<bool>,
    keep_connection_on_stage_exit: Option<bool>,
    mobile_auto_pip_on_background: Option<bool>,
    preferred_self_hosted_relay_id: Option<&str>,
    relay_sync_enabled: Option<bool>,
    relay_sync_include_keys: Option<bool>,
    direct_encryption_mode: Option<&str>,
    allow_wan_p2p_unencrypted: Option<bool>,
    host_min_direct_encryption_mode: Option<&str>,
) -> UiPreferencesView {
    let mut cur = load_ui_preferences(dir);
    if let Some(lang) = language.map(str::trim).filter(|s| !s.is_empty()) {
        cur.language = Some(lang.to_owned());
    }
    if let Some(th) = theme.map(str::trim).filter(|s| !s.is_empty()) {
        cur.theme = Some(th.to_owned());
    }
    if let Some(flag) = prefer_official_relay_only {
        cur.prefer_official_relay_only = flag;
        set_prefer_official_relay_only(flag);
    }
    if let Some(keep_conn) = keep_connection_on_stage_exit {
        cur.keep_connection_on_stage_exit = keep_conn;
    }
    if let Some(auto_pip) = mobile_auto_pip_on_background {
        cur.mobile_auto_pip_on_background = auto_pip;
    }
    if let Some(raw_relay_id) = preferred_self_hosted_relay_id {
        let trimmed = raw_relay_id.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("__auto__") {
            cur.preferred_self_hosted_relay_id = None;
        } else if trimmed.len() <= 128
            && trimmed
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == ':')
        {
            cur.preferred_self_hosted_relay_id = Some(trimmed.to_owned());
        }
    }
    if let Some(sync_en) = relay_sync_enabled {
        cur.relay_sync_enabled = sync_en;
    }
    if let Some(sync_keys) = relay_sync_include_keys {
        cur.relay_sync_include_keys = sync_keys;
    }
    if let Some(direct_enc) = direct_encryption_mode {
        cur.direct_encryption_mode = kuku_proto::DirectCipherMode::parse_pref(direct_enc)
            .as_str()
            .to_owned();
    }
    if let Some(allow_wan) = allow_wan_p2p_unencrypted {
        cur.allow_wan_p2p_unencrypted = allow_wan;
    }
    if let Some(host_floor) = host_min_direct_encryption_mode {
        cur.host_min_direct_encryption_mode =
            kuku_proto::DirectCipherMode::parse_min_floor(host_floor)
                .as_str()
                .to_owned();
    }
    kuku_remote::p2p_config::apply_direct_encryption_prefs(
        Some(&cur.direct_encryption_mode),
        Some(cur.allow_wan_p2p_unencrypted),
        Some(&cur.host_min_direct_encryption_mode),
    );
    let _ = fs::create_dir_all(dir);
    if let Ok(s) = serde_json::to_string_pretty(&cur) {
        let _ = fs::write(dir.join(UI_PREFS_FILE), s);
    }
    cur
}

fn ohos_relay_node_to_standby_cfg(
    device_id: &str,
    node: &SelfHostedRelayNode,
) -> Option<StandbySelfHostedConfig> {
    let clean_ws = kuku_proto::normalize_private_node_ws_url(&node.ws_url).ok()?;
    let clean_key =
        kuku_proto::validate_self_hosted_access_key(node.access_token.as_deref()).ok()?;
    Some(StandbySelfHostedConfig {
        ws_url: clean_ws,
        room_id: kuku_proto::derive_peer_code(device_id),
        access_token: Some(clean_key),
        relay_node_id: Some(node.id.clone()),
        server_pubkey_hex: node.server_pubkey_hex.clone(),
        connection_mode: node.connection_mode.clone(),
    })
}

fn ohos_migrate_legacy_standby_into_relays(dir: &Path) {
    let Some(legacy) = load_standby_self_hosted(dir) else {
        return;
    };
    if let Ok(clean_ws) = kuku_proto::normalize_private_node_ws_url(&legacy.ws_url) {
        let now_ms = now_epoch_ms();
        let mut list = load_self_hosted_relays(dir);
        let existing_id = list
            .iter()
            .find(|n| {
                kuku_proto::normalize_private_node_ws_url(&n.ws_url)
                    .ok()
                    .as_deref()
                    == Some(clean_ws.as_str())
            })
            .map(|n| n.id.clone());
        let target_id = if let Some(eid) = existing_id {
            if let Some(entry) = list.iter_mut().find(|n| n.id == eid)
                && entry
                    .access_token
                    .as_deref()
                    .is_none_or(|t| t.trim().is_empty())
                && legacy
                    .access_token
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty())
            {
                entry.access_token = legacy.access_token.clone();
                entry.updated_at_ms = now_ms;
                let _ = save_self_hosted_relays(dir, &list);
            }
            eid
        } else {
            let new_id = format!("sh-migrated-{}", &uuid::Uuid::new_v4().simple().to_string()[..8]);
            list.push(SelfHostedRelayNode {
                id: new_id.clone(),
                name: clean_ws.clone(),
                ws_url: clean_ws,
                access_token: legacy.access_token.clone(),
                server_pubkey_hex: legacy.server_pubkey_hex.clone(),
                connection_mode: legacy.connection_mode.clone(),
                link_mode: None,
                updated_at_ms: now_ms,
            });
            let _ = save_self_hosted_relays(dir, &list);
            new_id
        };
        let prefs = load_ui_preferences(dir);
        let pref_empty = prefs
            .preferred_self_hosted_relay_id
            .as_deref()
            .map(str::trim)
            .is_none_or(|s| s.is_empty() || s == "private-cloud");
        if pref_empty {
            let _ = save_ui_preferences(
                dir,
                None,
                None,
                None,
                None,
                None,
                Some(&target_id),
                None,
                None,
                None,
                None,
                None,
            );
        }
    }
    clear_standby_self_hosted(dir);
}

fn ohos_upsert_self_hosted_relay_nodes(
    list: &mut Vec<SelfHostedRelayNode>,
    incoming: Vec<SelfHostedRelayNode>,
    now_ms: u64,
) {
    for mut item in incoming {
        if item.updated_at_ms == 0 {
            item.updated_at_ms = now_ms;
        }
        if let Some(existing) = list
            .iter_mut()
            .find(|e| e.id == item.id || e.ws_url == item.ws_url)
        {
            if !item.name.trim().is_empty() && item.name != item.ws_url {
                existing.name = item.name;
            } else if existing.name.trim().is_empty() {
                existing.name = item.ws_url.clone();
            }
            existing.ws_url = item.ws_url;
            if item.access_token.is_some() {
                existing.access_token = item.access_token;
            }
            if item.server_pubkey_hex.is_some() {
                existing.server_pubkey_hex = item.server_pubkey_hex;
            }
            if item.connection_mode.is_some() {
                existing.connection_mode = item.connection_mode;
            }
            if item.link_mode.is_some() {
                existing.link_mode = item.link_mode;
            }
            existing.updated_at_ms = now_ms.max(item.updated_at_ms);
        } else {
            list.push(item);
        }
    }
}

fn to_connected_host_view(cli: &Arc<KrpRemoteClient>) -> ConnectedHostView {
    let direct_network = cli.direct_network();
    ConnectedHostView {
        host_id: cli.host_id.clone(),
        host_name: cli.current_host_name(),
        host_platform: cli.host_platform.clone(),
        addr: cli.addr.clone(),
        connected: cli.is_connected(),
        transport_kind: cli.transport_kind,
        rtt_ms: cli.live_rtt_ms().max(cli.handshake_rtt_ms),
        policy: cli.cached_policy(),
        targets: cli.cached_targets(),
        is_lan: direct_network.is_some_and(kuku_remote::DirectNetwork::is_lan),
        direct_network,
        effective_encryption_mode: cli.effective_encryption_mode,
    }
}

fn hydrate_account_from_disk(dir: &Path, device_id: &str) -> AccountSessionView {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = dir;
        AccountSessionView {
            device_id: device_id.to_owned(),
            ..AccountSessionView::default()
        }
    }
    #[cfg(feature = "cloud")]
    {
        let mut account = load_account_metadata(dir);
        account.device_id = device_id.to_owned();
        if account.trust_mode == "temporary" {
            clear_cloud_session(dir);
            account = AccountSessionView {
                device_id: device_id.to_owned(),
                ..AccountSessionView::default()
            };
            save_account_metadata(dir, &account);
        }
        if let Some(saved) = load_cloud_session(dir) {
            let refresh_opt = Some(saved.refresh_token.clone()).filter(|s| !s.is_empty());
            if saved.lease.is_valid_at(now_epoch_ms()) {
                account.signed_in = true;
                account.user_id = Some(saved.lease.user_id.clone());
                account.email = Some(saved.lease.email.clone());
                if account
                    .display_name
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
                {
                    account.display_name = Some(saved.lease.display_name.clone());
                }
                account.cloud_url = Some(saved.cloud_base_url);
                account.access_token = Some(saved.access_token);
                account.refresh_token = refresh_opt;
                account.policy = saved.lease.policy.clone();
                account.lease = Some(saved.lease);
                set_active_cloud_lease(account.lease.clone());
            } else if refresh_opt.is_some() {
                account.signed_in = false;
                account.email = Some(saved.lease.email);
                account.cloud_url = Some(saved.cloud_base_url);
                account.refresh_token = refresh_opt;
            }
        }
        account
    }
}

fn resolve_local_browse_dir(path: Option<&str>, files_dir: &Path) -> PathBuf {
    let docs = files_dir.join("Documents");
    let downloads = files_dir.join("Downloads");
    let _ = fs::create_dir_all(&docs);
    let _ = fs::create_dir_all(&downloads);
    match path.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("@home") => docs,
        Some("@downloads") => downloads,
        Some("@desktop") => docs,
        Some(raw) => PathBuf::from(raw),
    }
}

#[cfg(feature = "cloud")]
type OhosMeshHostTuple = (
    u16,
    Vec<String>,
    Vec<RemoteTargetSummary>,
    Option<Arc<dyn RemoteHostBackend>>,
);

impl OhosRemoteRuntime {
    pub fn new(meta: OhosHostMetadata) -> Result<Arc<Self>, String> {
        kuku_proto::register_native_build_version(env!("KUKU_NATIVE_BUILD_VERSION"));
        kuku_proto::register_native_release_key(env!("KUKU_DERIVED_RELEASE_KEY"));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .map_err(|e| format!("tokio init error: {e}"))?;
        let _ = fs::create_dir_all(&meta.files_dir);
        let ui_prefs_boot = load_ui_preferences(&meta.files_dir);
        kuku_remote::p2p_config::apply_direct_encryption_prefs(
            Some(&ui_prefs_boot.direct_encryption_mode),
            Some(ui_prefs_boot.allow_wan_p2p_unencrypted),
            Some(&ui_prefs_boot.host_min_direct_encryption_mode),
        );
        init_network_profile_cache(&meta.files_dir);
        let _ = init_global_controller_identity(&meta.files_dir);
        init_global_pinned_hosts(&meta.files_dir);
        kuku_proto::init_diagnostic_logger(
            "kuku-remote",
            &kuku_proto::app_display_version(),
            &meta.files_dir,
        );

        let (device_id, pubkey_hex) = load_or_create_device_identity(&meta.files_dir);
        kuku_remote::client::init_global_controller_device_id(&device_id);
        let effective_name = resolve_device_name(&meta.files_dir, &meta.device_name);
        let bookmarks = load_bookmarks(&meta.files_dir);
        let account = hydrate_account_from_disk(&meta.files_dir, &device_id);
        ohos_migrate_legacy_standby_into_relays(&meta.files_dir);
        let is_mobile_enforced = !meta.device_type.trim().eq_ignore_ascii_case("2in1")
            && option_env!("KUKU_COMMUNITY_MOBILE_HOST_UNLOCKED") != Some("1");
        let standby_sh_config = if is_mobile_enforced {
            None
        } else {
            let list = load_self_hosted_relays(&meta.files_dir);
            let prefs = load_ui_preferences(&meta.files_dir);
            list.iter()
                .find(|n| {
                    prefs
                        .preferred_self_hosted_relay_id
                        .as_deref()
                        .is_some_and(|p| p.trim() == n.id)
                })
                .or_else(|| {
                    (prefs.preferred_self_hosted_relay_id.as_deref().map(str::trim)
                        != Some(OFFICIAL_RELAY_OVERRIDE_ID))
                    .then(|| {
                        list.iter()
                            .find(|n| {
                                n.access_token
                                    .as_deref()
                                    .is_some_and(|t| !t.trim().is_empty())
                            })
                            .or_else(|| list.first())
                    })
                    .flatten()
                })
                .and_then(|n| ohos_relay_node_to_standby_cfg(&device_id, n))
        };
        let has_sh = standby_sh_config.is_some();

        let events = Arc::new(OhosEventSink::new());
        let agent_backend = Arc::new(OhosAgentHostBackend::new(
            meta.files_dir.clone(),
            device_id.clone(),
            effective_name.clone(),
            meta.device_type.clone(),
            meta.os_full_name.clone(),
            Arc::clone(&events),
        ));
        agent_backend.set_self_hosted_enforced(has_sh);
        agent_backend.set_bound_user_id(account.user_id.clone());

        let clients: ClientsMap = Arc::new(Mutex::new(HashMap::new()));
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
        let tickets = FrameWsTicketStore::new();
        let ws_port =
            spawn_frame_ws_server_on_handle(rt.handle(), Arc::clone(&clients), tickets.clone());

        let mut meta_init = meta;
        meta_init.device_name = effective_name;

        let runtime = Arc::new(Self {
            rt,
            meta: RwLock::new(meta_init),
            device_id: RwLock::new(device_id),
            device_pubkey_hex: RwLock::new(pubkey_hex),
            clients,
            connect_locks: Mutex::new(HashMap::new()),
            silent_upgrade_backoff: Mutex::new(HashMap::new()),
            last_net_reset_nic_hash: AtomicU64::new(compute_local_nic_hash_uncached()),
            #[cfg(feature = "cloud")]
            last_feedback_rev: AtomicU64::new(0),
            frame_ws_port: AtomicU16::new(ws_port),
            frame_ws_tickets: tickets,
            bookmarks: RwLock::new(bookmarks),
            account: RwLock::new(account),
            #[cfg(feature = "cloud")]
            cloud_handle: Mutex::new(None),
            #[cfg(feature = "cloud")]
            qr_challenge: Arc::new(Mutex::new(None)),
            standby_sh_config: RwLock::new(standby_sh_config),
            standby_sh_telemetry: Arc::new(RwLock::new(SelfHostedStandbyLiveState::default())),
            standby_sh_shutdown: Mutex::new(None),
            pending_launch: Mutex::new(None),
            pending_packages: Mutex::new(Vec::new()),
            staged_uploads: Mutex::new(HashMap::new()),
            pointer_locked: AtomicBool::new(false),
            #[cfg(feature = "cloud")]
            cached_update_check: RwLock::new(None),
            events,
            agent_backend,
            mobile_host_antifraud_challenge: Mutex::new(None),
            mcp_state: OnceLock::new(),
        });
        let _ = runtime
            .mcp_state
            .set(OhosMcpState::new(Arc::downgrade(&runtime)));
        runtime.respawn_cloud_mesh_if_signed_in();
        #[cfg(feature = "cloud")]
        {
            let boot_cloud_url = runtime.active_cloud_url();
            runtime.rt.handle().spawn(async move {
                let _ = kuku_remote::refresh_network_profile_from_cloud(&boot_cloud_url).await;
            });
        }
        Ok(runtime)
    }

    fn mcp(&self) -> &OhosMcpState {
        self.mcp_state
            .get()
            .expect("OhosMcpState initialized in OhosRemoteRuntime::new")
    }

    pub fn tokio_handle(&self) -> &tokio::runtime::Handle {
        self.rt.handle()
    }

    pub fn events(&self) -> &Arc<OhosEventSink> {
        &self.events
    }

    pub fn agent_backend(&self) -> &Arc<OhosAgentHostBackend> {
        &self.agent_backend
    }

    pub fn ensure_frame_ws_port(&self) -> u16 {
        let cur = self.frame_ws_port.load(Ordering::SeqCst);
        if cur != 0 {
            return cur;
        }
        let port = spawn_frame_ws_server_on_handle(
            self.rt.handle(),
            Arc::clone(&self.clients),
            self.frame_ws_tickets.clone(),
        );
        if port != 0 {
            self.frame_ws_port.store(port, Ordering::SeqCst);
        }
        port
    }

    pub(crate) fn connect_lock_for(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        if let Ok(mut g) = self.connect_locks.lock() {
            return Arc::clone(
                g.entry(key.to_owned())
                    .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
            );
        }
        Arc::new(tokio::sync::Mutex::new(()))
    }

    /// Computes exponential backoff duration (`8s -> 20s -> 45s -> 120s -> 300s`) for consecutive
    /// failed silent direct-upgrade probes (`failures >= 1`).
    pub fn silent_upgrade_backoff_duration(failures: u32) -> Duration {
        let idx = (failures.saturating_sub(1) as usize).min(SILENT_UPGRADE_BACKOFF_SECS.len() - 1);
        Duration::from_secs(SILENT_UPGRADE_BACKOFF_SECS[idx])
    }

    pub(crate) fn reset_silent_upgrade_backoff(&self, host_id: &str) {
        if let Ok(mut map) = self.silent_upgrade_backoff.lock() {
            map.remove(host_id);
        }
    }

    pub(crate) fn reset_all_silent_upgrade_backoffs(&self) {
        if let Ok(mut map) = self.silent_upgrade_backoff.lock() {
            map.clear();
        }
    }

    pub(crate) fn is_silent_upgrade_probe_allowed(&self, host_id: &str, now: Instant) -> bool {
        let Ok(map) = self.silent_upgrade_backoff.lock() else {
            return true;
        };
        map.get(host_id)
            .is_none_or(|st| st.failures == 0 || now >= st.next_allowed_at)
    }

    pub(crate) fn record_silent_upgrade_failure(&self, host_id: &str, now: Instant) -> Duration {
        let Ok(mut map) = self.silent_upgrade_backoff.lock() else {
            return Self::silent_upgrade_backoff_duration(1);
        };
        let entry = map
            .entry(host_id.to_owned())
            .or_insert_with(|| SilentUpgradeBackoffState {
                failures: 0,
                next_allowed_at: now,
                last_udp_rebind_at: None,
            });
        entry.failures = entry.failures.saturating_add(1);
        let delay = Self::silent_upgrade_backoff_duration(entry.failures);
        entry.next_allowed_at = now + delay;
        delay
    }

    pub(crate) fn try_throttled_udp_rebind(
        &self,
        host_id: &str,
        client: &KrpRemoteClient,
        force_immediate: bool,
    ) -> bool {
        let now = Instant::now();
        let allowed = if force_immediate {
            true
        } else if let Ok(map) = self.silent_upgrade_backoff.lock() {
            map.get(host_id)
                .and_then(|st| st.last_udp_rebind_at)
                .is_none_or(|t| now.saturating_duration_since(t) >= UDP_REBIND_THROTTLE_INTERVAL)
        } else {
            true
        };
        if !allowed {
            return false;
        }
        if let Ok(mut map) = self.silent_upgrade_backoff.lock() {
            let entry =
                map.entry(host_id.to_owned())
                    .or_insert_with(|| SilentUpgradeBackoffState {
                        failures: 0,
                        next_allowed_at: now,
                        last_udp_rebind_at: None,
                    });
            entry.last_udp_rebind_at = Some(now);
        }
        let _ = client.rebind_udp_fast_path();
        true
    }

    /// Replaces any existing live `KrpRemoteClient` for `new_client.host_id` after cloning active
    /// stream subscriptions, quality presets, and pre-warming the first keyframe (`0ms` black screen)
    /// BEFORE swapping into `self.clients` and disconnecting the superseded session!
    async fn hot_swap_connected_client(&self, new_client: &Arc<KrpRemoteClient>) {
        let existing_opt = self
            .clients
            .lock()
            .ok()
            .and_then(|map| map.get(&new_client.host_id).cloned())
            .filter(|c| !Arc::ptr_eq(c, new_client) && c.is_connected());
        if let Some(ref existing) = existing_opt {
            new_client.clone_stream_state_from(existing).await;
        }
        self.reset_silent_upgrade_backoff(&new_client.host_id);
        let prev_opt = self
            .clients
            .lock()
            .ok()
            .and_then(|mut map| map.insert(new_client.host_id.clone(), Arc::clone(new_client)));
        if let Some(prev) = prev_opt
            && !Arc::ptr_eq(&prev, new_client)
        {
            prev.disconnect();
        }
    }

    #[cfg(feature = "cloud")]
    pub(crate) fn active_cloud_url(&self) -> String {
        self.account
            .read()
            .ok()
            .and_then(|a| a.cloud_url.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned())
    }

    #[cfg(feature = "cloud")]
    fn official_update_cloud_url(&self) -> String {
        let raw = self.active_cloud_url();
        let clean = raw.trim().trim_end_matches('/').to_ascii_lowercase();
        if matches!(
            clean.as_str(),
            "https://api.kukuvm.com"
                | "https://cloud.kukuvm.com"
                | "https://control-remote.kukuvm.com"
        ) {
            return raw;
        }
        if cfg!(any(test, debug_assertions))
            && (clean.starts_with("http://127.0.0.1") || clean.starts_with("http://localhost"))
        {
            return raw;
        }
        DEFAULT_OFFICIAL_CLOUD_URL.to_owned()
    }

    pub(crate) fn current_files_dir(&self) -> PathBuf {
        self.meta
            .read()
            .map(|m| m.files_dir.clone())
            .unwrap_or_else(|_| std::env::temp_dir().join("kuku-remote-ohos"))
    }

    pub(crate) fn current_device_id(&self) -> String {
        self.device_id
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    #[cfg(feature = "cloud")]
    pub(crate) fn current_device_pubkey_hex(&self) -> String {
        self.device_pubkey_hex
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub(crate) fn current_device_name(&self) -> String {
        let dir = self.current_files_dir();
        let hw = self
            .meta
            .read()
            .map(|m| m.device_name.clone())
            .unwrap_or_else(|_| "HarmonyOS Device".to_owned());
        resolve_device_name(&dir, &hw)
    }

    pub(crate) fn snapshot_account(&self) -> AccountSessionView {
        #[cfg(feature = "cloud")]
        let live_prefs = self
            .cloud_handle
            .lock()
            .ok()
            .and_then(|g| g.as_ref().and_then(CloudMeshHandle::latest_client_prefs_json));
        #[cfg(not(feature = "cloud"))]
        let live_prefs: Option<String> = None;
        let mut snap = self
            .account
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        if let Some(cp) = live_prefs.filter(|s| !s.trim().is_empty())
            && snap.client_prefs_json.as_deref() != Some(cp.as_str())
        {
            snap.client_prefs_json = Some(cp);
            if let Ok(mut acc) = self.account.write() {
                acc.client_prefs_json = snap.client_prefs_json.clone();
            }
        }
        snap
    }

    pub(crate) fn ohos_is_mobile_self_account_only_enforced(&self) -> bool {
        self.node_kind() == RemoteNodeKind::HarmonyOsMobile
            && option_env!("KUKU_COMMUNITY_MOBILE_HOST_UNLOCKED") != Some("1")
    }

    pub(crate) fn resolve_preferred_self_hosted_relay(
        &self,
        explicit_relay_id: Option<&str>,
    ) -> Option<SelfHostedRelayNode> {
        let dir = self.current_files_dir();
        let sh_list = load_self_hosted_relays(&dir);
        let explicit_clean = explicit_relay_id.map(str::trim).filter(|s| !s.is_empty());
        if explicit_clean == Some(OFFICIAL_RELAY_OVERRIDE_ID) {
            return None;
        }
        if let Some(req_id) = explicit_clean {
            if let Some(found) = sh_list.iter().find(|n| n.id == req_id).cloned() {
                return Some(found);
            }
            if req_id == "private-cloud" {
                return sh_list
                    .iter()
                    .find(|n| {
                        n.access_token
                            .as_deref()
                            .is_some_and(|t| !t.trim().is_empty())
                    })
                    .cloned()
                    .or_else(|| sh_list.first().cloned());
            }
        }
        let prefs = load_ui_preferences(&dir);
        let pref_clean = prefs
            .preferred_self_hosted_relay_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if pref_clean == Some(OFFICIAL_RELAY_OVERRIDE_ID) {
            return None;
        }
        if let Some(pid) = pref_clean
            && let Some(found) = sh_list.iter().find(|n| n.id == pid).cloned()
        {
            return Some(found);
        }
        sh_list
            .iter()
            .find(|n| {
                n.access_token
                    .as_deref()
                    .is_some_and(|t| !t.trim().is_empty())
            })
            .cloned()
            .or_else(|| sh_list.first().cloned())
    }

    pub(crate) fn os_platform_tag(&self) -> String {
        let is_2in1 = self
            .meta
            .read()
            .ok()
            .is_some_and(|m| m.device_type.eq_ignore_ascii_case("2in1"));
        if is_2in1 {
            "harmonyos_2in1".to_owned()
        } else {
            "harmonyos".to_owned()
        }
    }

    pub(crate) fn node_kind(&self) -> RemoteNodeKind {
        let is_2in1 = self
            .meta
            .read()
            .ok()
            .is_some_and(|m| m.device_type.eq_ignore_ascii_case("2in1"));
        if is_2in1 {
            RemoteNodeKind::HarmonyOsDesktop
        } else {
            RemoteNodeKind::HarmonyOsMobile
        }
    }

    fn current_private_cloud_status(&self) -> PrivateCloudStatusView {
        let dev_id = self.current_device_id();
        let active_node = self.resolve_preferred_self_hosted_relay(None);
        let telemetry = self
            .standby_sh_telemetry
            .read()
            .ok()
            .map(|g| g.clone())
            .unwrap_or_default();
        let mobile_controller_only = self.ohos_is_mobile_self_account_only_enforced();
        let shield_paused = self.agent_backend.is_shield_paused();
        let has_key = active_node
            .as_ref()
            .and_then(|n| n.access_token.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        let enabled = active_node.is_some() && has_key;
        let pubkey_pinned = active_node
            .as_ref()
            .and_then(|n| n.server_pubkey_hex.as_deref())
            .is_some_and(|s| !s.trim().is_empty());
        let connection_state = if active_node.is_none() {
            "disabled"
        } else if mobile_controller_only {
            "mobile_controller_only"
        } else if shield_paused {
            "paused_shield"
        } else if !has_key {
            "degraded"
        } else if telemetry.signal_online || telemetry.announce_ok {
            "online"
        } else if telemetry.last_error.is_some() {
            "degraded"
        } else {
            "connecting"
        }
        .to_owned();
        PrivateCloudStatusView {
            enabled,
            ws_url: active_node
                .as_ref()
                .map(|n| n.ws_url.clone())
                .unwrap_or_default(),
            has_key,
            peer_code: kuku_proto::derive_peer_code(&dev_id),
            device_id: dev_id,
            relay_node_id: active_node.as_ref().map(|n| n.id.clone()),
            node_name: active_node.as_ref().map(|n| n.name.clone()),
            connection_state,
            last_error: telemetry.last_error,
            server_version: telemetry.server_version,
            server_pubkey_hex: telemetry.server_pubkey_hex.or_else(|| {
                active_node
                    .as_ref()
                    .and_then(|n| n.server_pubkey_hex.clone())
            }),
            pubkey_pinned,
            rtt_ms: telemetry.rtt_ms,
            mobile_controller_only,
        }
    }

    fn reconfigure_private_cloud_standby(&self) {
        if let Ok(mut guard) = self.standby_sh_shutdown.lock()
            && let Some(prev) = guard.take()
        {
            let _ = prev.send(true);
        }
        let dev_id = self.current_device_id();
        let active_node = self.resolve_preferred_self_hosted_relay(None);
        if self.ohos_is_mobile_self_account_only_enforced() {
            self.agent_backend.set_self_hosted_enforced(false);
            if let Ok(mut g) = self.standby_sh_config.write() {
                *g = None;
            }
            if let Ok(mut t) = self.standby_sh_telemetry.write() {
                *t = SelfHostedStandbyLiveState {
                    last_error: active_node
                        .as_ref()
                        .map(|_| "官方手机端仅支持作为自建中继控制端；受控端请登录同账号".to_owned()),
                    server_pubkey_hex: active_node
                        .as_ref()
                        .and_then(|n| n.server_pubkey_hex.clone()),
                    ..Default::default()
                };
            }
            return;
        }

        let cfg_opt = active_node
            .as_ref()
            .and_then(|n| ohos_relay_node_to_standby_cfg(&dev_id, n));
        if let Ok(mut g) = self.standby_sh_config.write() {
            *g = cfg_opt.clone();
        }
        self.agent_backend.set_self_hosted_enforced(cfg_opt.is_some());

        if !self.agent_backend.is_shield_paused()
            && self.agent_backend.krp_port() > 0
            && let Some(cfg) = cfg_opt
        {
            if let Ok(mut t) = self.standby_sh_telemetry.write() {
                *t = SelfHostedStandbyLiveState {
                    server_pubkey_hex: cfg.server_pubkey_hex.clone(),
                    ..Default::default()
                };
            }
            let rt_guard = self.rt.enter();
            let tx = spawn_private_node_standby_worker_with_telemetry(
                cfg,
                PrivateNodeAnnounceMeta {
                    node_kind: self.node_kind(),
                    apk_flavor: None,
                    krp_port: self.agent_backend.krp_port(),
                },
                Arc::clone(&self.agent_backend) as Arc<dyn RemoteHostBackend>,
                Arc::clone(&self.standby_sh_telemetry),
            );
            drop(rt_guard);
            if let Ok(mut guard) = self.standby_sh_shutdown.lock() {
                *guard = Some(tx);
            }
        } else if let Ok(mut t) = self.standby_sh_telemetry.write() {
            *t = SelfHostedStandbyLiveState::default();
        }
    }

    #[cfg(feature = "cloud")]
    fn respawn_cloud_mesh_if_signed_in(&self) {
        if let Ok(mut prev) = self.cloud_handle.lock()
            && let Some(h) = prev.take()
        {
            h.shutdown();
        }
        let (token_opt, cloud_url, dev_id, pubkey, dev_name, kind, os_tag, initial_policy, uid_opt) =
            {
                let Ok(acc) = self.account.read() else {
                    return;
                };
                let Some(ref tok) = acc.access_token else {
                    return;
                };
                if tok.trim().is_empty() {
                    return;
                }
                let url = acc
                    .cloud_url
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
                (
                    tok.clone(),
                    url,
                    self.current_device_id(),
                    self.current_device_pubkey_hex(),
                    self.current_device_name(),
                    self.node_kind(),
                    self.os_platform_tag(),
                    acc.policy.clone(),
                    acc.lease
                        .as_ref()
                        .map(|l| l.user_id.clone())
                        .or_else(|| acc.user_id.clone()),
                )
            };

        self.agent_backend.set_bound_user_id(uid_opt);
        let hosting_active =
            !self.agent_backend.is_shield_paused() && self.agent_backend.krp_port() > 0;
        let (krp_port, lan_addrs, targets, host_backend): OhosMeshHostTuple = if hosting_active {
            (
                self.agent_backend.krp_port(),
                self.agent_backend.lan_addrs_if_listening(),
                self.agent_backend.list_targets(),
                Some(Arc::clone(&self.agent_backend) as Arc<dyn RemoteHostBackend>),
            )
        } else {
            (0, Vec::new(), Vec::new(), None)
        };

        let rt_guard = self.rt.enter();
        let handle = spawn_cloud_mesh_agent(
            cloud_url,
            token_opt,
            MeshDeviceRegistration {
                device_id: dev_id,
                display_name: dev_name,
                os_platform: os_tag,
                node_kind: kind,
                apk_flavor: None,
                public_key_hex: pubkey,
                krp_port,
                lan_addrs,
                wan_addrs: Vec::new(),
                wol_enabled: false,
                wol_macs: Vec::new(),
                wol_broadcast_addrs: Vec::new(),
                requires_pin: hosting_active && self.agent_backend.requires_pin(),
                targets,
                ext: kuku_proto::KrpExtBag::new(),
            },
            initial_policy,
            host_backend,
        );
        drop(rt_guard);
        if let Ok(mut slot) = self.cloud_handle.lock() {
            *slot = Some(handle);
        }
    }

    #[cfg(not(feature = "cloud"))]
    fn respawn_cloud_mesh_if_signed_in(&self) {}

    #[cfg(feature = "cloud")]
    pub(crate) fn activate_login_response(
        &self,
        resp: CloudLoginResponse,
        cloud_url: Option<String>,
        trust_mode: DeviceTrustMode,
        idle_timeout_mins: u32,
    ) -> AccountSessionView {
        let is_temp = trust_mode == DeviceTrustMode::Temporary;
        let tm_str = if is_temp { "temporary" } else { "trusted" }.to_owned();
        let clamped_idle = idle_timeout_mins.clamp(5, 720);
        let dir = self.current_files_dir();
        let dev_id = self.current_device_id();

        if let Some(ref url) = cloud_url {
            if !is_temp && !resp.access_token.is_empty() {
                let _ = save_cloud_session(
                    &dir,
                    &PersistedCloudSession {
                        cloud_base_url: url.clone(),
                        access_token: resp.access_token.clone(),
                        refresh_token: resp.refresh_token.clone(),
                        lease: resp.lease.clone(),
                    },
                );
            } else {
                clear_cloud_session(&dir);
            }
        }

        let view = AccountSessionView {
            signed_in: true,
            user_id: Some(resp.user_id),
            email: Some(resp.email),
            display_name: Some(resp.display_name),
            avatar: Some(resp.avatar).filter(|s| !s.is_empty()),
            client_prefs_json: None,
            cloud_url,
            device_id: dev_id,
            access_token: Some(resp.access_token).filter(|s| !s.is_empty()),
            refresh_token: if is_temp {
                None
            } else {
                Some(resp.refresh_token).filter(|s| !s.is_empty())
            },
            lease: Some(resp.lease),
            policy: resp.policy,
            cloud_online: true,
            cloud_error: None,
            trust_mode: tm_str,
            temp_idle_timeout_mins: clamped_idle,
        };
        if let Ok(mut acc) = self.account.write() {
            *acc = view.clone();
        }
        if is_temp {
            save_account_metadata(&dir, &AccountSessionView::default());
        } else {
            save_account_metadata(&dir, &view);
        }
        self.respawn_cloud_mesh_if_signed_in();
        view
    }

    fn force_sign_out_state(&self, reason: &str) -> AccountSessionView {
        if let Ok(mut ch) = self.mobile_host_antifraud_challenge.lock() {
            *ch = None;
        }
        #[cfg(feature = "cloud")]
        if let Ok(mut prev) = self.cloud_handle.lock()
            && let Some(h) = prev.take()
        {
            h.shutdown();
        }
        self.agent_backend.clear_mobile_antifraud_ack();
        self.agent_backend.set_bound_user_id(None);
        let _ = self.agent_backend.emergency_stop(reason);
        let dir = self.current_files_dir();
        #[cfg(feature = "cloud")]
        clear_cloud_session(&dir);
        let reset = AccountSessionView {
            device_id: self.current_device_id(),
            ..AccountSessionView::default()
        };
        if let Ok(mut acc) = self.account.write() {
            *acc = reset.clone();
        }
        save_account_metadata(&dir, &reset);
        self.reconfigure_private_cloud_standby();
        reset
    }

    fn evict_kicked_hosts(&self) {
        let mut kicked: Vec<(String, String)> = Vec::new();
        if let Ok(mut map) = self.clients.lock() {
            map.retain(|_, c| {
                if c.was_kicked_by_host() {
                    let reason = c
                        .kicked_by_host_reason()
                        .unwrap_or_else(|| "被控端用户已主动断开本次远程连接".to_owned());
                    kicked.push((c.host_id.clone(), reason));
                    false
                } else {
                    true
                }
            });
        }
        for (hid, reason) in kicked {
            self.events.emit(
                "remote-host-kicked-by-peer",
                json!({ "host_id": hid, "reason": reason }),
            );
        }
    }

    pub async fn dispatch_command_json(&self, cmd: &str, args_json: &str) -> Result<String, String> {
        let args: Value = if args_json.trim().is_empty() {
            json!({})
        } else {
            serde_json::from_str(args_json).map_err(|e| format!("invalid args JSON: {e}"))?
        };
        let out = Box::pin(self.dispatch_value(cmd, args)).await?;
        serde_json::to_string(&out).map_err(|e| e.to_string())
    }

    async fn dispatch_value(&self, cmd: &str, args: Value) -> Result<Value, String> {
        match cmd {
            // ================================================================
            // 1. HarmonyOS Stage Context, Deep Links & Native Capabilities
            // ================================================================
            "init_ohos_context" => {
                let files_dir = args
                    .get("filesDir")
                    .and_then(Value::as_str)
                    .map(PathBuf::from);
                let device_type = args
                    .get("deviceType")
                    .and_then(Value::as_str)
                    .unwrap_or("phone")
                    .to_owned();
                let hw_device_name = args
                    .get("deviceName")
                    .and_then(Value::as_str)
                    .unwrap_or("HarmonyOS Device")
                    .to_owned();
                let os_full_name = args
                    .get("osFullName")
                    .and_then(Value::as_str)
                    .unwrap_or("HarmonyOS NEXT")
                    .to_owned();
                let disp_w = args
                    .get("displayWidth")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let disp_h = args
                    .get("displayHeight")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let max_hz = args
                    .get("maxRefreshHz")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let displays_opt: Option<Vec<OhosDisplayTarget>> = args
                    .get("displays")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                kuku_proto::register_native_build_version(env!("KUKU_NATIVE_BUILD_VERSION"));
        kuku_proto::register_native_release_key(env!("KUKU_DERIVED_RELEASE_KEY"));
                if let Some(dir) = files_dir {
                    let _ = fs::create_dir_all(&dir);
                    init_network_profile_cache(&dir);
                    let _ = init_global_controller_identity(&dir);
                    init_global_pinned_hosts(&dir);
                    let disp_ver = kuku_proto::app_display_version();
                    kuku_proto::init_diagnostic_logger("kuku-remote", &disp_ver, &dir);
                    let _ = kuku_proto::init_in_process_crash_hooks("kuku-remote", &disp_ver, &dir);

                    ohos_migrate_legacy_standby_into_relays(&dir);
                    let (dev_id, pubkey) = load_or_create_device_identity(&dir);
                    kuku_remote::client::init_global_controller_device_id(&dev_id);
                    let eff_name = resolve_device_name(&dir, &hw_device_name);
                    let bms = load_bookmarks(&dir);
                    let hydrated_acc = hydrate_account_from_disk(&dir, &dev_id);

                    if let Ok(mut m) = self.meta.write() {
                        m.files_dir = dir.clone();
                        m.device_type = device_type.clone();
                        m.device_name = hw_device_name;
                        m.os_full_name = os_full_name.clone();
                    }
                    if let Ok(mut d) = self.device_id.write() {
                        *d = dev_id.clone();
                    }
                    if let Ok(mut pk) = self.device_pubkey_hex.write() {
                        *pk = pubkey;
                    }
                    if let Ok(mut bg) = self.bookmarks.write() {
                        *bg = bms;
                    }
                    if let Ok(mut acc) = self.account.write() {
                        *acc = hydrated_acc.clone();
                    }
                    self.agent_backend.reload_context(
                        dir,
                        dev_id,
                        eff_name,
                        device_type,
                        os_full_name,
                    );
                    if disp_w.is_some() || disp_h.is_some() || max_hz.is_some() {
                        self.agent_backend.update_native_capabilities(
                            None, None, None, disp_w, disp_h, max_hz,
                        );
                    }
                    if let Some(displays) = displays_opt {
                        self.agent_backend.set_displays(displays);
                    }
                    self.agent_backend
                        .set_bound_user_id(hydrated_acc.user_id.clone());
                    self.reconfigure_private_cloud_standby();
                    self.respawn_cloud_mesh_if_signed_in();
                } else {
                    if disp_w.is_some() || disp_h.is_some() || max_hz.is_some() {
                        self.agent_backend.update_native_capabilities(
                            None, None, None, disp_w, disp_h, max_hz,
                        );
                    }
                    if let Some(displays) = displays_opt {
                        self.agent_backend.set_displays(displays);
                    }
                }
                let port = self.ensure_frame_ws_port();
                Ok(json!({ "ok": true, "frameWsPort": port }))
            }
            "notify_app_lifecycle" => {
                let foreground = args
                    .get("foreground")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let screen_share_active = args
                    .get("screenShareActive")
                    .and_then(Value::as_bool);
                if let Some(active) = screen_share_active {
                    self.agent_backend
                        .update_native_capabilities(None, Some(active), None, None, None, None);
                }
                let mut nic_changed = false;
                if foreground {
                    let cur_hash = compute_local_nic_hash_uncached();
                    let prev_hash = self.last_net_reset_nic_hash.swap(cur_hash, Ordering::SeqCst);
                    nic_changed = prev_hash != 0 && cur_hash != prev_hash;
                    if nic_changed {
                        self.reset_all_silent_upgrade_backoffs();
                        invalidate_udp_preflight_cache();
                        if let Ok(mut map) = self.clients.lock() {
                            map.retain(|_, c| {
                                if c.is_connected() {
                                    let _ = c.rebind_udp_fast_path();
                                    true
                                } else {
                                    c.disconnect();
                                    false
                                }
                            });
                        }
                        #[cfg(feature = "cloud")]
                        if let Ok(g) = self.cloud_handle.lock()
                            && let Some(ref h) = *g
                        {
                            h.reconnect_now();
                        }
                    }
                } else {
                    self.pointer_locked.store(false, Ordering::SeqCst);
                }
                Ok(json!({
                    "ok": true,
                    "foreground": foreground,
                    "nicChanged": nic_changed,
                }))
            }
            "get_build_flavor_info" => {
                let os_platform = self.os_platform_tag();
                let is_2in1 = os_platform == "harmonyos_2in1";
                let policy = self
                    .account
                    .read()
                    .map(|a| a.policy.clone())
                    .unwrap_or_else(|_| EntitlementPolicy::pioneer_free());
                Ok(json!({
                    "app_version": kuku_proto::app_display_version(),
                    "flavor": if is_2in1 { AndroidApkFlavor::Full } else { AndroidApkFlavor::Controller },
                    "application_id": "com.kukuvm.remote.hm",
                    "supports_controller_ui": true,
                    "supports_agent_target": self.agent_backend.is_runtime_capture_ready(),
                    "supports_cloud": kuku_remote::CLOUD_ENABLED,
                    "supports_trackpad_gestures": true,
                    "os_platform": os_platform,
                    "policy": policy,
                }))
            }
            "update_ohos_native_capabilities" => {
                let cap_sup = args.get("screenCaptureSupported").and_then(Value::as_bool);
                let cap_act = args.get("screenCaptureActive").and_then(Value::as_bool);
                let inp_auth = args.get("inputInjectionAuthorized").and_then(Value::as_bool);
                let width = args.get("width").and_then(Value::as_u64).map(|v| v as u32);
                let height = args.get("height").and_then(Value::as_u64).map(|v| v as u32);
                let refresh_hz = args
                    .get("refreshHz")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                self.agent_backend.update_native_capabilities(
                    cap_sup,
                    cap_act,
                    inp_auth,
                    width,
                    height,
                    refresh_hz,
                );
                Ok(self.agent_backend.status_view())
            }
            "drain_pending_host_events" => {
                let list = self.events.drain();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "push_launch_deep_link" => {
                let raw = args.get("url").and_then(Value::as_str).unwrap_or("");
                if let Some(parsed) = RemoteAppLaunchUri::parse(raw) {
                    if let Ok(mut slot) = self.pending_launch.lock() {
                        *slot = Some(parsed.clone());
                    }
                    if let Ok(val) = serde_json::to_value(&parsed) {
                        self.events.emit("remote-launch-uri", val.clone());
                        return Ok(val);
                    }
                }
                Ok(Value::Null)
            }
            "push_opened_package_path" => {
                if let Some(p) = args
                    .get("path")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    if let Ok(mut q) = self.pending_packages.lock() {
                        q.push(p.to_owned());
                    }
                    self.events.emit("remote-package-opened", json!(p));
                }
                Ok(Value::Null)
            }
            "parse_launch_deep_link" => {
                let raw = args.get("url").and_then(Value::as_str).unwrap_or("");
                let parsed = RemoteAppLaunchUri::parse(raw);
                serde_json::to_value(parsed).map_err(|e| e.to_string())
            }
            "take_pending_launch_uri" => {
                let item = self
                    .pending_launch
                    .lock()
                    .ok()
                    .and_then(|mut slot| slot.take());
                serde_json::to_value(item).map_err(|e| e.to_string())
            }
            "take_pending_package_paths" => {
                let list = self
                    .pending_packages
                    .lock()
                    .map(|mut q| std::mem::take(&mut *q))
                    .unwrap_or_default();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }

            // ================================================================
            // 2. Account, Profile, Password Reset & Dual-Transport QR Login
            // ================================================================
            "get_account_session" => {
                #[cfg(feature = "cloud")]
                let mut snap = self.snapshot_account();
                #[cfg(not(feature = "cloud"))]
                let snap = self.snapshot_account();
                #[cfg(feature = "cloud")]
                {
                    let mut prof_changed = false;
                    if let Ok(ch) = self.cloud_handle.lock()
                        && let Some(ref h) = *ch
                    {
                        snap.cloud_online = h.is_online();
                        snap.cloud_error = h.last_error();
                        let next_pol = h.current_policy();
                        if snap.policy != next_pol {
                            snap.policy = next_pol;
                            prof_changed = true;
                        }
                        if snap.signed_in
                            && let Some((_, disp_name, avatar)) = h.latest_profile()
                        {
                            let clean_name = disp_name.trim().to_owned();
                            if !clean_name.is_empty()
                                && snap.display_name.as_deref() != Some(clean_name.as_str())
                            {
                                snap.display_name = Some(clean_name);
                                prof_changed = true;
                            }
                            let next_avatar = if avatar.trim().is_empty() {
                                None
                            } else {
                                Some(avatar.trim().to_owned())
                            };
                            if snap.avatar != next_avatar {
                                snap.avatar = next_avatar;
                                prof_changed = true;
                            }
                        }
                        let (fb_rev, fb_ev_opt) = h.feedback_event_snapshot();
                        let prev_fb_rev = self.last_feedback_rev.load(Ordering::SeqCst);
                        if fb_rev > prev_fb_rev
                            && self
                                .last_feedback_rev
                                .compare_exchange(prev_fb_rev, fb_rev, Ordering::SeqCst, Ordering::SeqCst)
                                .is_ok()
                            && let Some(ev) = fb_ev_opt
                        {
                            self.events.emit("feedback-updated", ev);
                        }
                    }
                    if prof_changed {
                        if let Ok(mut acc) = self.account.write() {
                            *acc = snap.clone();
                        }
                        save_account_metadata(&self.current_files_dir(), &snap);
                    }
                }
                serde_json::to_value(snap).map_err(|e| e.to_string())
            }
            "refresh_cloud_session" => {
                #[cfg(not(feature = "cloud"))]
                {
                    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
                }
                #[cfg(feature = "cloud")]
                {
                let snap = self.snapshot_account();
                let url_opt = snap.cloud_url.clone().filter(|s| !s.trim().is_empty());
                let refresh_opt = snap.refresh_token.clone().filter(|s| !s.trim().is_empty());
                let (Some(url), Some(refresh_tok)) = (url_opt, refresh_opt) else {
                    if snap.signed_in {
                        return serde_json::to_value(snap).map_err(|e| e.to_string());
                    }
                    return Err("no cloud refresh token available".into());
                };
                let dev_id = self.current_device_id();
                let res = CloudClient::new(&url)
                    .refresh_session(&refresh_tok, &dev_id)
                    .await?;
                let next_refresh = if res.refresh_token.is_empty() {
                    refresh_tok
                } else {
                    res.refresh_token.clone()
                };
                let dir = self.current_files_dir();
                let _ = save_cloud_session(
                    &dir,
                    &PersistedCloudSession {
                        cloud_base_url: url.clone(),
                        access_token: res.access_token.clone(),
                        refresh_token: next_refresh.clone(),
                        lease: res.lease.clone(),
                    },
                );
                let view = AccountSessionView {
                    signed_in: true,
                    user_id: Some(res.user_id),
                    email: Some(res.email),
                    display_name: Some(res.display_name),
                    avatar: Some(res.avatar).filter(|s| !s.is_empty()),
                    client_prefs_json: snap.client_prefs_json,
                    cloud_url: Some(url),
                    device_id: dev_id,
                    access_token: Some(res.access_token),
                    refresh_token: Some(next_refresh),
                    lease: Some(res.lease),
                    policy: res.policy,
                    cloud_online: true,
                    cloud_error: None,
                    trust_mode: snap.trust_mode,
                    temp_idle_timeout_mins: snap.temp_idle_timeout_mins,
                };
                if let Ok(mut acc) = self.account.write() {
                    *acc = view.clone();
                }
                save_account_metadata(&dir, &view);
                self.respawn_cloud_mesh_if_signed_in();
                serde_json::to_value(view).map_err(|e| e.to_string())
                }
            }
            "refresh_cloud_policy" => {
                #[cfg(not(feature = "cloud"))]
                {
                    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
                }
                #[cfg(feature = "cloud")]
                {
                let snap = self.snapshot_account();
                let (Some(url), Some(tok)) = (
                    snap.cloud_url.clone().filter(|s| !s.trim().is_empty()),
                    snap.access_token.clone().filter(|s| !s.trim().is_empty()),
                ) else {
                    return Err("not signed in to a KuKu Cloud server".into());
                };
                let dev_id = self.current_device_id();
                let refreshed = CloudClient::new(&url).refresh_policy(&tok, &dev_id).await?;
                let mut updated = snap;
                updated.policy = refreshed.policy;
                updated.lease = Some(refreshed.lease.clone());
                if !refreshed.display_name.trim().is_empty() {
                    updated.display_name = Some(refreshed.display_name);
                }
                updated.avatar = Some(refreshed.avatar).filter(|s| !s.is_empty());
                if let Ok(mut acc) = self.account.write() {
                    *acc = updated.clone();
                }
                let dir = self.current_files_dir();
                let _ = save_cloud_session(
                    &dir,
                    &PersistedCloudSession {
                        cloud_base_url: url,
                        access_token: tok,
                        refresh_token: updated.refresh_token.clone().unwrap_or_default(),
                        lease: refreshed.lease,
                    },
                );
                save_account_metadata(&dir, &updated);
                serde_json::to_value(updated).map_err(|e| e.to_string())
                }
            }
            "update_account_profile" => {
                let display_name = args
                    .get("displayName")
                    .or_else(|| args.get("display_name"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let avatar = args
                    .get("avatar")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let mut updated = self.snapshot_account();
                #[cfg(feature = "cloud")]
                let cloud_creds = (
                    updated.cloud_url.clone().filter(|s| !s.trim().is_empty()),
                    updated.access_token.clone().filter(|s| !s.trim().is_empty()),
                );
                #[cfg(feature = "cloud")]
                if let (Some(url), Some(tok)) = cloud_creds {
                    let client_prefs_json = args
                        .get("clientPrefsJson")
                        .or_else(|| args.get("client_prefs_json"))
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    let req = kuku_proto::CloudUpdateProfileRequest {
                        display_name: display_name.clone(),
                        avatar: avatar.clone(),
                        client_prefs_json: client_prefs_json.clone(),
                    };
                    let profile = CloudClient::new(&url).update_profile(&tok, &req).await?;
                    updated.display_name = Some(profile.display_name);
                    updated.avatar = Some(profile.avatar).filter(|s| !s.is_empty());
                    if let Some(cp) = profile.client_prefs_json.or(client_prefs_json) {
                        let clean_cp = cp.trim().to_owned();
                        updated.client_prefs_json = if clean_cp.is_empty() {
                            None
                        } else {
                            Some(clean_cp)
                        };
                    }
                } else {
                    if let Some(name) = display_name
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                    {
                        updated.display_name = Some(name);
                    }
                    if let Some(av) = avatar {
                        let clean = av.trim().to_owned();
                        updated.avatar = if clean.is_empty() { None } else { Some(clean) };
                    }
                    if let Some(cp) = args
                        .get("clientPrefsJson")
                        .or_else(|| args.get("client_prefs_json"))
                        .and_then(Value::as_str)
                    {
                        let clean_cp = cp.trim().to_owned();
                        updated.client_prefs_json = if clean_cp.is_empty() {
                            None
                        } else {
                            Some(clean_cp)
                        };
                    }
                }
                #[cfg(not(feature = "cloud"))]
                {
                    if let Some(name) = display_name
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                    {
                        updated.display_name = Some(name);
                    }
                    if let Some(av) = avatar {
                        let clean = av.trim().to_owned();
                        updated.avatar = if clean.is_empty() { None } else { Some(clean) };
                    }
                    if let Some(cp) = args
                        .get("clientPrefsJson")
                        .or_else(|| args.get("client_prefs_json"))
                        .and_then(Value::as_str)
                    {
                        let clean_cp = cp.trim().to_owned();
                        updated.client_prefs_json = if clean_cp.is_empty() {
                            None
                        } else {
                            Some(clean_cp)
                        };
                    }
                }
                if let Ok(mut acc) = self.account.write() {
                    *acc = updated.clone();
                }
                save_account_metadata(&self.current_files_dir(), &updated);
                if let Ok(val) = serde_json::to_value(&updated) {
                    self.events.emit("account-profile-updated", val.clone());
                    return Ok(val);
                }
                serde_json::to_value(updated).map_err(|e| e.to_string())
            }
            "get_cloud_auth_context" => {
                #[cfg(not(feature = "cloud"))]
                return Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned());
                #[cfg(feature = "cloud")]
                {
                    let cloud_url = args
                        .get("cloudUrl")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().trim_end_matches('/'))
                        .filter(|s| !s.is_empty())
                        .unwrap_or(DEFAULT_OFFICIAL_CLOUD_URL)
                        .to_owned();
                    let ctx = CloudClient::new(&cloud_url).get_auth_context().await?;
                    serde_json::to_value(ctx).map_err(|e| e.to_string())
                }
            }
            "get_cloud_auth_captcha" => {
                #[cfg(not(feature = "cloud"))]
                return Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned());
                #[cfg(feature = "cloud")]
                {
                    let cloud_url = args
                        .get("cloudUrl")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().trim_end_matches('/'))
                        .filter(|s| !s.is_empty())
                        .unwrap_or(DEFAULT_OFFICIAL_CLOUD_URL)
                        .to_owned();
                    let cap = CloudClient::new(&cloud_url).get_auth_captcha().await?;
                    serde_json::to_value(cap).map_err(|e| e.to_string())
                }
            }
            "send_cloud_auth_email_code" => {
                #[cfg(not(feature = "cloud"))]
                return Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned());
                #[cfg(feature = "cloud")]
                {
                    let cloud_url = args
                        .get("cloudUrl")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().trim_end_matches('/'))
                        .filter(|s| !s.is_empty())
                        .unwrap_or(DEFAULT_OFFICIAL_CLOUD_URL)
                        .to_owned();
                    let req = kuku_proto::CloudSendAuthEmailCodeRequest {
                        purpose: args
                            .get("purpose")
                            .and_then(Value::as_str)
                            .unwrap_or("register")
                            .trim()
                            .to_owned(),
                        email: args
                            .get("email")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .trim()
                            .to_owned(),
                        captcha_id: args
                            .get("captchaId")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        captcha_code: args
                            .get("captchaCode")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        turnstile_token: args
                            .get("turnstileToken")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                        locale: args
                            .get("locale")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned),
                    };
                    let res = CloudClient::new(&cloud_url)
                        .send_auth_email_code(&req)
                        .await?;
                    serde_json::to_value(res).map_err(|e| e.to_string())
                }
            }
            "sign_in_pioneer_account" => {
                let mode = args
                    .get("mode")
                    .and_then(Value::as_str)
                    .unwrap_or("login")
                    .trim()
                    .to_ascii_lowercase();
                #[cfg(not(feature = "cloud"))]
                if mode != "lan" {
                    return Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned());
                }
                let email = args
                    .get("email")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if !email.contains('@') || email.len() < 5 {
                    return Err("please enter a valid email address".into());
                }
                let display_name = args
                    .get("displayName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);

                if mode == "lan" {
                    let dev_id = self.current_device_id();
                    let fallback_name = display_name.unwrap_or_else(|| {
                        email.split('@').next().unwrap_or("KuKu User").to_owned()
                    });
                    let view = AccountSessionView {
                        signed_in: true,
                        user_id: Some(email.clone()),
                        email: Some(email.clone()),
                        display_name: Some(fallback_name),
                        avatar: None,
                        client_prefs_json: None,
                        cloud_url: None,
                        device_id: dev_id,
                        access_token: None,
                        refresh_token: None,
                        lease: None,
                        policy: EntitlementPolicy::pioneer_free(),
                        cloud_online: false,
                        cloud_error: None,
                        trust_mode: "trusted".to_owned(),
                        temp_idle_timeout_mins: 30,
                    };
                    self.agent_backend.set_bound_user_id(Some(email));
                    if let Ok(mut acc) = self.account.write() {
                        *acc = view.clone();
                    }
                    save_account_metadata(&self.current_files_dir(), &view);
                    return serde_json::to_value(view).map_err(|e| e.to_string());
                }

                #[cfg(feature = "cloud")]
                {
                let password = args
                    .get("password")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let email_code = args
                    .get("emailCode")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let turnstile_token = args
                    .get("turnstileToken")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let login_method = args
                    .get("loginMethod")
                    .and_then(Value::as_str)
                    .unwrap_or("password")
                    .trim()
                    .to_ascii_lowercase();
                let is_email_code_login = mode != "register" && login_method == "email_code";
                if mode == "register" && password.chars().count() < 6 {
                    return Err("password must be at least 6 characters".into());
                }
                if is_email_code_login {
                    if email_code.is_none() {
                        return Err("请输入发送至您邮箱的 6 位数字验证码".into());
                    }
                } else if password.is_empty() {
                    return Err("password is required to sign in to KuKu Cloud".into());
                }

                let cloud_url = args
                    .get("cloudUrl")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().trim_end_matches('/'))
                    .filter(|s| !s.is_empty())
                    .unwrap_or(DEFAULT_OFFICIAL_CLOUD_URL)
                    .to_owned();

                let client = CloudClient::new(&cloud_url);
                let dev_id = self.current_device_id();
                let pubkey = self.current_device_pubkey_hex();
                let dev_name = self.current_device_name();
                let os_platform = self.os_platform_tag();

                let resp = if mode == "register" {
                    client
                        .register_with_verification(
                            &CloudRegisterRequest {
                                email,
                                password,
                                display_name: display_name.unwrap_or_default(),
                                device_id: dev_id,
                                device_name: dev_name,
                                os_platform,
                                node_kind: self.node_kind(),
                                apk_flavor: None,
                                public_key_hex: pubkey,
                            },
                            email_code.as_deref(),
                            turnstile_token.as_deref(),
                        )
                        .await?
                } else if is_email_code_login {
                    match client
                        .login_with_email_code_mfa(
                            &kuku_proto::CloudEmailCodeLoginRequest {
                                email,
                                email_code: email_code.unwrap_or_default(),
                                device_id: dev_id,
                                device_name: dev_name,
                                os_platform,
                                node_kind: self.node_kind(),
                                apk_flavor: None,
                                public_key_hex: pubkey,
                            },
                            turnstile_token.as_deref(),
                        )
                        .await?
                    {
                        kuku_proto::cloud::CloudLoginOrMfaResponse::Authenticated(login_res) => {
                            *login_res
                        }
                        kuku_proto::cloud::CloudLoginOrMfaResponse::MfaRequired(challenge) => {
                            return Err(format!(
                                "MFA_REQUIRED:{}",
                                serde_json::to_string(&challenge).unwrap_or_default()
                            ));
                        }
                    }
                } else {
                    match client
                        .login_mfa_with_turnstile(
                            &CloudLoginRequest {
                                email,
                                password,
                                device_id: dev_id,
                                device_name: dev_name,
                                os_platform,
                                node_kind: self.node_kind(),
                                apk_flavor: None,
                                public_key_hex: pubkey,
                            },
                            turnstile_token.as_deref(),
                        )
                        .await?
                    {
                        kuku_proto::cloud::CloudLoginOrMfaResponse::Authenticated(login_res) => {
                            *login_res
                        }
                        kuku_proto::cloud::CloudLoginOrMfaResponse::MfaRequired(challenge) => {
                            return Err(format!(
                                "MFA_REQUIRED:{}",
                                serde_json::to_string(&challenge).unwrap_or_default()
                            ));
                        }
                    }
                };

                let view = self.activate_login_response(
                    resp,
                    Some(cloud_url),
                    DeviceTrustMode::Trusted,
                    30,
                );
                serde_json::to_value(view).map_err(|e| e.to_string())
                }
                #[cfg(not(feature = "cloud"))]
                unreachable!("non-lan sign-in returned CLOUD_DISABLED_ERR above")
            }
            "sign_out_account" => {
                #[cfg(feature = "cloud")]
                let snap = self.snapshot_account();
                #[cfg(feature = "cloud")]
                let did = self.current_device_id();
                let reset = self.force_sign_out_state("account_signed_out");
                self.events
                    .emit("account-remotely-signed-out", json!({ "by": "local_user" }));
                #[cfg(feature = "cloud")]
                if let (Some(url), Some(tok)) = (
                    snap.cloud_url.filter(|s| !s.trim().is_empty()),
                    snap.access_token.filter(|s| !s.trim().is_empty()),
                ) {
                    let rtok = snap.refresh_token.or_else(|| {
                        load_cloud_session(&self.current_files_dir()).map(|s| s.refresh_token)
                    });
                    let _ = tokio::time::timeout(
                        Duration::from_secs(3),
                        CloudClient::new(&url).logout(&tok, rtok.as_deref(), Some(&did)),
                    )
                    .await;
                }
                serde_json::to_value(reset).map_err(|e| e.to_string())
            }
            "expire_temporary_session" => {
                let is_temp = self
                    .account
                    .read()
                    .map(|a| a.trust_mode == "temporary")
                    .unwrap_or(false);
                let view = if is_temp {
                    #[cfg(feature = "cloud")]
                    let snap = self.snapshot_account();
                    #[cfg(feature = "cloud")]
                    let did = self.current_device_id();
                    let reset = self.force_sign_out_state("temporary_session_expired");
                    #[cfg(feature = "cloud")]
                    if let (Some(url), Some(tok)) = (
                        snap.cloud_url.filter(|s| !s.trim().is_empty()),
                        snap.access_token.filter(|s| !s.trim().is_empty()),
                    ) {
                        let rtok = snap.refresh_token.or_else(|| {
                            load_cloud_session(&self.current_files_dir()).map(|s| s.refresh_token)
                        });
                        tokio::spawn(async move {
                            let _ = tokio::time::timeout(
                                Duration::from_secs(3),
                                CloudClient::new(&url).logout(&tok, rtok.as_deref(), Some(&did)),
                            )
                            .await;
                        });
                    }
                    reset
                } else {
                    self.snapshot_account()
                };
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "delete_cloud_account"
            | "change_cloud_password"
            | "request_cloud_password_reset"
            | "request_password_reset_code"
            | "confirm_cloud_password_reset"
            | "confirm_password_reset"
            | "start_desktop_qr_login"
            | "poll_desktop_qr_login"
            | "scan_qr_login_uri"
            | "confirm_qr_login_uri"
            | "create_qr_login_challenge"
            | "poll_qr_login_challenge"
            | "confirm_qr_login_challenge"
                if !kuku_remote::CLOUD_ENABLED =>
            {
                let _ = args;
                Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
            }
            #[cfg(feature = "cloud")]
            "delete_cloud_account" => {
                let password = args
                    .get("password")
                    .and_then(Value::as_str)
                    .ok_or("missing password")?;
                let snap = self.snapshot_account();
                let (Some(url), Some(tok)) = (
                    snap.cloud_url.filter(|s| !s.trim().is_empty()),
                    snap.access_token.filter(|s| !s.trim().is_empty()),
                ) else {
                    return Err("not signed in to KuKu Cloud".into());
                };
                CloudClient::new(&url).delete_account(&tok, password).await?;
                let reset = self.force_sign_out_state("account_deleted");
                serde_json::to_value(reset).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "change_cloud_password" => {
                let current_password = args
                    .get("currentPassword")
                    .and_then(Value::as_str)
                    .ok_or("missing currentPassword")?;
                let new_password = args
                    .get("newPassword")
                    .and_then(Value::as_str)
                    .ok_or("missing newPassword")?;
                if new_password.chars().count() < 6 {
                    return Err("new password must be at least 6 characters".into());
                }
                let snap = self.snapshot_account();
                let tok = snap
                    .access_token
                    .filter(|s| !s.trim().is_empty())
                    .ok_or("not signed in to KuKu Cloud")?;
                let url = snap
                    .cloud_url
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
                CloudClient::new(&url)
                    .change_password(&tok, current_password, new_password)
                    .await?;
                Ok(Value::Null)
            }
            #[cfg(feature = "cloud")]
            "request_cloud_password_reset" | "request_password_reset_code" => {
                let email = args
                    .get("email")
                    .and_then(Value::as_str)
                    .ok_or("missing email")?;
                let locale = args
                    .get("locale")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or("zh-CN");
                let base_url = args
                    .get("cloudUrl")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| self.active_cloud_url());
                let res = CloudClient::new(&base_url)
                    .request_password_reset(email, locale)
                    .await?;
                Ok(json!(res.cooldown_secs))
            }
            #[cfg(feature = "cloud")]
            "confirm_cloud_password_reset" | "confirm_password_reset" => {
                let email = args
                    .get("email")
                    .and_then(Value::as_str)
                    .ok_or("missing email")?;
                let code = args
                    .get("code")
                    .and_then(Value::as_str)
                    .ok_or("missing code")?;
                let new_password = args
                    .get("newPassword")
                    .and_then(Value::as_str)
                    .ok_or("missing newPassword")?;
                if new_password.trim().chars().count() < 6 {
                    return Err("new password must be at least 6 characters".into());
                }
                let base_url = args
                    .get("cloudUrl")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| self.active_cloud_url());
                CloudClient::new(&base_url)
                    .confirm_password_reset(email, code, new_password)
                    .await?;
                Ok(Value::Null)
            }
            #[cfg(feature = "cloud")]
            "start_desktop_qr_login" => {
                let cloud_url = args
                    .get("cloudUrl")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let view = qr_auth::start_qr_challenge(self, cloud_url).await?;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "poll_desktop_qr_login" => {
                let qr_id = args
                    .get("qrId")
                    .and_then(Value::as_str)
                    .ok_or("missing qrId")?;
                let view = qr_auth::poll_qr_challenge(qr_id, self).await?;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "scan_qr_login_uri" => {
                let qr_uri = args
                    .get("qrUri")
                    .and_then(Value::as_str)
                    .ok_or("missing qrUri")?;
                let info = qr_auth::scan_qr_login_uri(qr_uri, self).await?;
                serde_json::to_value(info).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "confirm_qr_login_uri" => {
                let qr_uri = args
                    .get("qrUri")
                    .and_then(Value::as_str)
                    .ok_or("missing qrUri")?;
                let trust_mode = args
                    .get("trustMode")
                    .and_then(Value::as_str)
                    .unwrap_or("trusted");
                let idle_timeout_mins = args
                    .get("idleTimeoutMins")
                    .and_then(Value::as_u64)
                    .unwrap_or(30) as u32;
                qr_auth::confirm_qr_login_uri(qr_uri, trust_mode, idle_timeout_mins, self).await?;
                Ok(Value::Null)
            }
            #[cfg(feature = "cloud")]
            "create_qr_login_challenge" => {
                let req = kuku_proto::CloudQrCreateRequest {
                    device_id: self.current_device_id(),
                    device_name: self.current_device_name(),
                    os_platform: self.os_platform_tag(),
                    node_kind: self.node_kind(),
                    apk_flavor: None,
                    public_key_hex: self.current_device_pubkey_hex(),
                };
                let created = CloudClient::new(&self.active_cloud_url())
                    .qr_create(&req)
                    .await?;
                serde_json::to_value(created).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "poll_qr_login_challenge" => {
                let qr_id = args.get("qrId").and_then(Value::as_str).ok_or("missing qrId")?;
                let secret = args
                    .get("secret")
                    .and_then(Value::as_str)
                    .ok_or("missing secret")?;
                let st = CloudClient::new(&self.active_cloud_url())
                    .qr_status(qr_id, secret)
                    .await?;
                serde_json::to_value(st).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "confirm_qr_login_challenge" => {
                let qr_id = args.get("qrId").and_then(Value::as_str).ok_or("missing qrId")?;
                let tok = self
                    .snapshot_account()
                    .access_token
                    .ok_or("not signed in")?;
                let trust_mode = match args.get("trustMode").and_then(Value::as_str) {
                    Some("temporary") => DeviceTrustMode::Temporary,
                    _ => DeviceTrustMode::Trusted,
                };
                let idle_timeout_mins = args
                    .get("idleTimeoutMins")
                    .and_then(Value::as_u64)
                    .unwrap_or(30) as u32;
                let req = kuku_proto::CloudQrConfirmRequest {
                    trust_mode,
                    idle_timeout_mins,
                };
                CloudClient::new(&self.active_cloud_url())
                    .qr_confirm(&tok, qr_id, &req)
                    .await?;
                Ok(json!({ "ok": true }))
            }
            "remote_sign_out_desktop_device" => {
                let target_device_id = args
                    .get("targetDeviceId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if target_device_id.is_empty() {
                    return Err("missing targetDeviceId".into());
                }
                if target_device_id == self.current_device_id() {
                    return Err("本机请直接使用账号卡片中的退出按钮".into());
                }
                let lan_addrs: Option<Vec<String>> = args
                    .get("lanAddrs")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let snap = self.snapshot_account();
                let acc_uid = snap
                    .lease
                    .as_ref()
                    .map(|l| l.user_id.clone())
                    .or(snap.user_id.clone());
                let connected = self
                    .clients
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&target_device_id).cloned())
                    .filter(|c| c.is_connected());
                #[cfg(feature = "cloud")]
                let cloud_creds = (
                    snap.cloud_url.filter(|s| !s.trim().is_empty()),
                    snap.access_token.filter(|s| !s.trim().is_empty()),
                );
                #[cfg(feature = "cloud")]
                if let (Some(url), Some(tok)) = cloud_creds {
                    CloudClient::new(&url)
                        .sign_out_remote_device(&tok, "android", &target_device_id)
                        .await?;
                    if let Ok(guard) = self.cloud_handle.lock()
                        && let Some(ref handle) = *guard
                    {
                        handle.remove_cached_node(&target_device_id);
                    }
                    if let Some(ref cli) = connected {
                        let _ = cli.sign_out_host_account().await;
                        cli.disconnect();
                    } else if let Some(addrs) = lan_addrs {
                        for addr in addrs {
                            if addr.trim().is_empty() || addr.ends_with(":0") {
                                continue;
                            }
                            if let Ok(Ok(cli)) = tokio::time::timeout(
                                Duration::from_millis(1200),
                                KrpRemoteClient::connect_with_account(
                                    &addr,
                                    "KuKu-HarmonyOS-Admin",
                                    "android",
                                    None,
                                    Some(tok.clone()),
                                    acc_uid.clone(),
                                ),
                            )
                            .await
                            {
                                let ok = cli.sign_out_host_account().await.is_ok();
                                cli.disconnect();
                                if ok {
                                    break;
                                }
                            }
                        }
                    }
                    if let Ok(mut m) = self.clients.lock()
                        && let Some(removed) = m.remove(&target_device_id)
                    {
                        removed.disconnect();
                    }
                    return Ok(Value::Null);
                }

                let mut succeeded = false;
                let mut last_err = String::new();
                if let Some(cli) = connected {
                    match cli.sign_out_host_account().await {
                        Ok(()) => {
                            cli.disconnect();
                            if let Ok(mut m) = self.clients.lock() {
                                m.remove(&target_device_id);
                            }
                            succeeded = true;
                        }
                        Err(e) => last_err = e,
                    }
                }
                if !succeeded
                    && let Some(addrs) = lan_addrs
                {
                    for addr in addrs {
                        if addr.trim().is_empty() || addr.ends_with(":0") {
                            continue;
                        }
                        if let Ok(Ok(cli)) = tokio::time::timeout(
                            Duration::from_millis(1200),
                            KrpRemoteClient::connect_with_account(
                                &addr,
                                "KuKu-HarmonyOS-Admin",
                                "android",
                                None,
                                None,
                                acc_uid.clone(),
                            ),
                        )
                        .await
                        {
                            if cli.sign_out_host_account().await.is_ok() {
                                cli.disconnect();
                                succeeded = true;
                                break;
                            }
                            cli.disconnect();
                        }
                    }
                }
                if !succeeded {
                    return Err(if last_err.is_empty() {
                        "无法触达目标电脑执行退出账号（请确保目标电脑在线或处于同一局域网）".into()
                    } else {
                        last_err
                    });
                }
                Ok(Value::Null)
            }

            // ================================================================
            // 3. Cloud Mesh, Relays, Private Cloud, LAN & Smart Connection
            // ================================================================
            "get_remote_frame_ws_port" => Ok(json!(self.ensure_frame_ws_port())),
            "issue_remote_frame_ws_ticket" => {
                let host_id = args
                    .get("hostId")
                    .or_else(|| args.get("host_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let port = self.ensure_frame_ws_port();
                let ticket = if port > 0 && !host_id.is_empty() {
                    self.frame_ws_tickets.issue(host_id)
                } else {
                    String::new()
                };
                Ok(json!({ "port": port, "ticket": ticket }))
            }
            "poll_remote_frame" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let last_seq = args.get("lastSeq").and_then(Value::as_u64).unwrap_or(0) as u32;
                let bytes = self
                    .get_client(host_id)
                    .map(|c| c.frames.encode_live_packet(last_seq))
                    .unwrap_or_default();
                serde_json::to_value(bytes).map_err(|e| e.to_string())
            }
            "list_cloud_mesh_nodes" | "list_official_relay_nodes"
                if !kuku_remote::CLOUD_ENABLED =>
            {
                let _ = args;
                Ok(json!([]))
            }
            "connect_cloud_relay_node" if !kuku_remote::CLOUD_ENABLED => {
                let _ = args;
                Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
            }
            #[cfg(feature = "cloud")]
            "list_cloud_mesh_nodes" => {
                let snap = self.snapshot_account();
                let Some(tok) = snap.access_token.filter(|s| !s.trim().is_empty()) else {
                    return Ok(json!([]));
                };
                let url = snap
                    .cloud_url
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
                match CloudClient::new(&url).list_nodes(&tok).await {
                    Ok(nodes) => {
                        if let Ok(bytes) = serde_json::to_vec(&nodes) {
                            let _ = fs::write(
                                self.current_files_dir().join("mesh_peers_cache.json"),
                                bytes,
                            );
                        }
                        serde_json::to_value(nodes).map_err(|e| e.to_string())
                    }
                    Err(err) => {
                        if let Ok(ch) = self.cloud_handle.lock()
                            && let Some(ref h) = *ch
                        {
                            let fallback = h.snapshot_nodes();
                            if !fallback.is_empty() {
                                return serde_json::to_value(fallback).map_err(|e| e.to_string());
                            }
                        }
                        Err(err)
                    }
                }
            }
            #[cfg(feature = "cloud")]
            "connect_cloud_relay_node" => {
                let target_device_id = args
                    .get("targetDeviceId")
                    .and_then(Value::as_str)
                    .ok_or("missing targetDeviceId")?
                    .trim()
                    .to_owned();
                if target_device_id == self.current_device_id() {
                    return Err(
                        "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）"
                            .into(),
                    );
                }
                self.ensure_not_circular_control_target(&target_device_id)?;
                let security_pin = args
                    .get("securityPin")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let preferred_node_id = args
                    .get("preferredOfficialNodeId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let snap = self.snapshot_account();
                let (Some(url), Some(tok)) = (
                    snap.cloud_url.filter(|s| !s.trim().is_empty()),
                    snap.access_token.filter(|s| !s.trim().is_empty()),
                ) else {
                    return Err("sign in to KuKu Cloud first to open a Relay session".into());
                };
                let uid_opt = snap
                    .lease
                    .as_ref()
                    .map(|l| l.user_id.clone())
                    .or(snap.user_id);
                let ctrl_did = self.current_device_id();
                let ctrl_name = self.current_device_name();
                let ctrl_os = self.os_platform_tag();
                let ticket = CloudClient::new(&url)
                    .open_relay_session_with_controller(
                        &tok,
                        Some(&ctrl_did),
                        Some(&ctrl_name),
                        Some(&ctrl_os),
                        &target_device_id,
                        preferred_node_id,
                    )
                    .await?;
                let cli = KrpRemoteClient::connect_via_relay_with_account(
                    &ticket.controller_ws_url(),
                    TransportPathKind::OfficialRelay,
                    &ctrl_name,
                    &ctrl_os,
                    security_pin,
                    Some(tok),
                    uid_opt,
                )
                .await?;
                if cli.host_id == ctrl_did {
                    cli.disconnect();
                    return Err(
                        "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）"
                            .into(),
                    );
                }
                if let Err(err) = self.ensure_not_circular_control_target(&cli.host_id) {
                    cli.disconnect();
                    return Err(err);
                }
                let mut view = to_connected_host_view(&cli);
                view.addr = format!("relay://{target_device_id}");
                view.policy = ticket.policy;
                self.hot_swap_connected_client(&cli).await;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "list_official_relay_nodes" => {
                let snap = self.snapshot_account();
                let Some(tok) = snap.access_token.filter(|s| !s.trim().is_empty()) else {
                    return Ok(json!([]));
                };
                let url = snap
                    .cloud_url
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
                let (_, verified) = CloudClient::new(&url)
                    .list_official_relay_nodes(&tok)
                    .await?;
                let warm_url = url.clone();
                let warm_certs = verified.clone();
                self.rt.spawn(async move {
                    kuku_remote::warmup_nearest_official_relay_nodes(&warm_url, warm_certs).await;
                });
                serde_json::to_value(verified).map_err(|e| e.to_string())
            }
            "list_self_hosted_relays" => {
                let list = load_self_hosted_relays(&self.current_files_dir());
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "add_self_hosted_relay" => {
                let name = args.get("name").and_then(Value::as_str).unwrap_or("");
                let ws_url = args
                    .get("wsUrl")
                    .or_else(|| args.get("ws_url"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let access_token = args
                    .get("accessToken")
                    .or_else(|| args.get("access_token"))
                    .and_then(Value::as_str);
                let server_pubkey_hex = args
                    .get("serverPubkeyHex")
                    .or_else(|| args.get("server_pubkey_hex"))
                    .and_then(Value::as_str);
                let connection_mode = args
                    .get("connectionMode")
                    .or_else(|| args.get("connection_mode"))
                    .and_then(Value::as_str);
                let link_mode = args
                    .get("linkMode")
                    .or_else(|| args.get("link_mode"))
                    .and_then(Value::as_str);
                let now_ms = now_epoch_ms();
                let dir = self.current_files_dir();
                let trimmed_ws = ws_url.trim();
                if trimmed_ws
                    .get(..13)
                    .is_some_and(|p| p.eq_ignore_ascii_case("kuku-relay://"))
                {
                    let mut decoded = decode_relay_bundle_code(trimmed_ws, access_token)?;
                    if decoded.len() == 1
                        && let Some(first) = decoded.first_mut()
                    {
                        if !name.trim().is_empty() {
                            first.name = name.trim().to_owned();
                        }
                        if let Some(pk_raw) = server_pubkey_hex
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty())
                        {
                            if pk_raw.len() != 64
                                || !pk_raw.chars().all(|c| c.is_ascii_hexdigit())
                            {
                                return Err(
                                    "server_pubkey_hex must be 64 hex chars (Ed25519 public key)"
                                        .into(),
                                );
                            }
                            first.server_pubkey_hex = Some(pk_raw);
                        }
                        if let Some(cm) = normalize_relay_connection_mode(connection_mode) {
                            first.connection_mode = Some(cm);
                        }
                        if let Some(lm) = normalize_relay_link_mode(link_mode) {
                            first.link_mode = Some(lm);
                        }
                        first.updated_at_ms = now_ms;
                    }
                    let mut list = load_self_hosted_relays(&dir);
                    ohos_upsert_self_hosted_relay_nodes(&mut list, decoded, now_ms);
                    save_self_hosted_relays(&dir, &list)?;
                    self.reconfigure_private_cloud_standby();
                    return serde_json::to_value(list).map_err(|e| e.to_string());
                }

                let clean_ws = kuku_proto::normalize_private_node_ws_url(ws_url)?;
                let clean_key = kuku_proto::validate_self_hosted_access_key(access_token)?;
                let clean_pk = server_pubkey_hex
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                if let Some(ref pk) = clean_pk
                    && (pk.len() != 64 || !pk.chars().all(|c| c.is_ascii_hexdigit()))
                {
                    return Err(
                        "server_pubkey_hex must be 64 hex chars (Ed25519 public key)".into(),
                    );
                }
                let label = if name.trim().is_empty() {
                    clean_ws.clone()
                } else {
                    name.trim().to_owned()
                };
                let mut list = load_self_hosted_relays(&dir);
                list.push(SelfHostedRelayNode {
                    id: format!("sh-{}", uuid::Uuid::new_v4().simple()),
                    name: label,
                    ws_url: clean_ws,
                    access_token: Some(clean_key),
                    server_pubkey_hex: clean_pk,
                    connection_mode: normalize_relay_connection_mode(connection_mode),
                    link_mode: normalize_relay_link_mode(link_mode),
                    updated_at_ms: now_ms,
                });
                save_self_hosted_relays(&dir, &list)?;
                self.agent_backend.set_self_hosted_enforced(true);
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "update_self_hosted_relay" | "update_self_hosted_relay_link_mode" => {
                let clean_id = args
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if clean_id.is_empty() {
                    return Err("自建节点 ID 不能为空".into());
                }
                let dir = self.current_files_dir();
                let mut list = load_self_hosted_relays(&dir);
                let Some(target) = list.iter_mut().find(|n| n.id == clean_id) else {
                    return Err(format!("未找到指定的自建节点 ({clean_id})"));
                };
                if let Some(raw_ws) = args
                    .get("wsUrl")
                    .or_else(|| args.get("ws_url"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    target.ws_url = kuku_proto::normalize_private_node_ws_url(raw_ws)?;
                }
                if let Some(raw_name) = args.get("name").and_then(Value::as_str) {
                    let trimmed = raw_name.trim();
                    target.name = if trimmed.is_empty() {
                        target.ws_url.clone()
                    } else {
                        trimmed.to_owned()
                    };
                }
                let clear_tok = args
                    .get("clearAccessToken")
                    .or_else(|| args.get("clear_access_token"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if clear_tok {
                    target.access_token = None;
                } else if let Some(raw_tok) = args
                    .get("accessToken")
                    .or_else(|| args.get("access_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    target.access_token =
                        Some(kuku_proto::validate_self_hosted_access_key(Some(raw_tok))?);
                }
                if let Some(raw_pk) = args
                    .get("serverPubkeyHex")
                    .or_else(|| args.get("server_pubkey_hex"))
                    .and_then(Value::as_str)
                {
                    let trimmed = raw_pk.trim().to_ascii_lowercase();
                    if trimmed.is_empty() {
                        target.server_pubkey_hex = None;
                    } else if trimmed.len() != 64 || !trimmed.chars().all(|c| c.is_ascii_hexdigit())
                    {
                        return Err(
                            "server_pubkey_hex must be 64 hex chars (Ed25519 public key)".into(),
                        );
                    } else {
                        target.server_pubkey_hex = Some(trimmed);
                    }
                }
                if let Some(raw_cm) = args
                    .get("connectionMode")
                    .or_else(|| args.get("connection_mode"))
                    .and_then(Value::as_str)
                {
                    target.connection_mode = normalize_relay_connection_mode(Some(raw_cm));
                }
                if let Some(raw_lm) = args
                    .get("linkMode")
                    .or_else(|| args.get("link_mode"))
                    .and_then(Value::as_str)
                {
                    target.link_mode = normalize_relay_link_mode(Some(raw_lm));
                }
                target.updated_at_ms = now_epoch_ms();
                save_self_hosted_relays(&dir, &list)?;
                self.reconfigure_private_cloud_standby();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "replace_self_hosted_relays" => {
                let nodes: Vec<SelfHostedRelayNode> = serde_json::from_value(
                    args.get("nodes").cloned().unwrap_or_else(|| json!([])),
                )
                .map_err(|e| format!("invalid nodes array: {e}"))?;
                let dir = self.current_files_dir();
                let existing_list = load_self_hosted_relays(&dir);
                let mut next_list: Vec<SelfHostedRelayNode> = Vec::with_capacity(nodes.len());
                for raw_node in nodes {
                    let mut norm = normalize_self_hosted_relay_node(raw_node)?;
                    if norm.access_token.is_none()
                        && let Some(local_tok) = existing_list
                            .iter()
                            .find(|e| e.id == norm.id || e.ws_url == norm.ws_url)
                            .and_then(|e| e.access_token.clone())
                            .filter(|t| !t.trim().is_empty())
                    {
                        norm.access_token = Some(local_tok);
                    }
                    if let Some(dup) = next_list
                        .iter_mut()
                        .find(|e| e.id == norm.id || e.ws_url == norm.ws_url)
                    {
                        if norm.updated_at_ms >= dup.updated_at_ms {
                            let fb_tok = dup.access_token.take();
                            *dup = norm;
                            if dup.access_token.is_none() {
                                dup.access_token = fb_tok;
                            }
                        } else if dup.access_token.is_none() && norm.access_token.is_some() {
                            dup.access_token = norm.access_token;
                        }
                    } else {
                        next_list.push(norm);
                    }
                }
                save_self_hosted_relays(&dir, &next_list)?;
                self.reconfigure_private_cloud_standby();
                serde_json::to_value(next_list).map_err(|e| e.to_string())
            }
            "export_self_hosted_relay_code" => {
                let ids: Option<Vec<String>> = args
                    .get("ids")
                    .and_then(|v| serde_json::from_value(v.clone()).ok());
                let passphrase = args.get("passphrase").and_then(Value::as_str);
                let list = load_self_hosted_relays(&self.current_files_dir());
                let selected: Vec<SelfHostedRelayNode> = match ids.filter(|v| !v.is_empty()) {
                    Some(filter_ids) => list
                        .into_iter()
                        .filter(|n| filter_ids.iter().any(|fid| fid.trim() == n.id))
                        .collect(),
                    None => list,
                };
                if selected.is_empty() {
                    return Err("未找到可导出的自建节点".into());
                }
                let code = encode_relay_bundle_code(&selected, passphrase)?;
                serde_json::to_value(code).map_err(|e| e.to_string())
            }
            "import_self_hosted_relay_code" => {
                let code = args
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let passphrase = args.get("passphrase").and_then(Value::as_str);
                let decoded = decode_relay_bundle_code(code, passphrase)?;
                let dir = self.current_files_dir();
                let mut list = load_self_hosted_relays(&dir);
                ohos_upsert_self_hosted_relay_nodes(&mut list, decoded, now_epoch_ms());
                save_self_hosted_relays(&dir, &list)?;
                self.reconfigure_private_cloud_standby();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "get_relay_sync_passphrase" => {
                let pass = load_relay_sync_passphrase(&self.current_files_dir());
                serde_json::to_value(pass).map_err(|e| e.to_string())
            }
            "set_relay_sync_passphrase" => {
                let passphrase = args.get("passphrase").and_then(Value::as_str);
                save_relay_sync_passphrase(&self.current_files_dir(), passphrase)?;
                Ok(Value::Null)
            }
            "remove_self_hosted_relay" => {
                let id = args.get("id").and_then(Value::as_str).unwrap_or("");
                let dir = self.current_files_dir();
                let mut list = load_self_hosted_relays(&dir);
                list.retain(|n| n.id != id);
                save_self_hosted_relays(&dir, &list)?;
                self.reconfigure_private_cloud_standby();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "probe_self_hosted_relay" => {
                let req_id = args.get("id").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty());
                let dir = self.current_files_dir();
                let saved_node = req_id.and_then(|rid| {
                    load_self_hosted_relays(&dir).into_iter().find(|n| n.id == rid)
                });
                let raw_ws = args
                    .get("wsUrl")
                    .or_else(|| args.get("ws_url"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| saved_node.as_ref().map(|n| n.ws_url.clone()))
                    .ok_or_else(|| "missing wsUrl".to_owned())?;
                let eff_key = args
                    .get("accessToken")
                    .or_else(|| args.get("access_token"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| saved_node.as_ref().and_then(|n| n.access_token.clone()));
                let eff_pk = args
                    .get("serverPubkeyHex")
                    .or_else(|| args.get("server_pubkey_hex"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| saved_node.as_ref().and_then(|n| n.server_pubkey_hex.clone()));
                let res: SelfHostedRelayProbeResult =
                    probe_self_hosted_node(&raw_ws, eff_key.as_deref(), eff_pk.as_deref()).await?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "connect_self_hosted_room_node" => {
                let ws_url = args
                    .get("wsUrl")
                    .and_then(Value::as_str)
                    .ok_or("missing wsUrl")?;
                let room_id = args
                    .get("roomId")
                    .and_then(Value::as_str)
                    .ok_or("missing roomId")?;
                let access_token = args
                    .get("accessToken")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let security_pin = args
                    .get("securityPin")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let clean_target_ws = kuku_proto::normalize_private_node_ws_url(ws_url)
                    .unwrap_or_else(|_| ws_url.trim().to_owned());
                self.ensure_not_circular_control_target(room_id)?;
                let dir = self.current_files_dir();
                let matched_saved = load_self_hosted_relays(&dir).into_iter().find(|n| {
                    kuku_proto::normalize_private_node_ws_url(&n.ws_url)
                        .unwrap_or_else(|_| n.ws_url.trim().to_owned())
                        == clean_target_ws
                });
                let (cli, transport_kind) = smart_connect_self_hosted_peer_with_mode(
                    &clean_target_ws,
                    room_id,
                    access_token,
                    matched_saved
                        .as_ref()
                        .and_then(|r| r.server_pubkey_hex.as_deref()),
                    matched_saved
                        .as_ref()
                        .and_then(|r| r.connection_mode.as_deref()),
                    &self.current_device_id(),
                    &self.current_device_name(),
                    &self.os_platform_tag(),
                    security_pin,
                )
                .await?;
                if cli.host_id == self.current_device_id() {
                    cli.disconnect();
                    return Err(
                        "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）"
                            .into(),
                    );
                }
                if let Err(err) = self.ensure_not_circular_control_target(&cli.host_id) {
                    cli.disconnect();
                    return Err(err);
                }
                let mut view = to_connected_host_view(&cli);
                view.transport_kind = transport_kind;
                self.hot_swap_connected_client(&cli).await;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "get_private_cloud_config" => {
                serde_json::to_value(self.current_private_cloud_status())
                    .map_err(|e| e.to_string())
            }
            "set_private_cloud_config" => {
                let node_addr = args
                    .get("nodeAddr")
                    .or_else(|| args.get("node_addr"))
                    .or_else(|| args.get("wsUrl"))
                    .and_then(Value::as_str)
                    .ok_or("missing nodeAddr")?;
                let access_key = args
                    .get("accessKey")
                    .or_else(|| args.get("access_key"))
                    .or_else(|| args.get("accessToken"))
                    .or_else(|| args.get("token"))
                    .and_then(Value::as_str);
                let (effective_addr, effective_key_opt, imported_pk, imported_cm, imported_lm, imported_name) = if node_addr
                    .trim()
                    .get(..16)
                    .is_some_and(|p| p.eq_ignore_ascii_case("kuku-relay://v1/"))
                {
                    let decoded = decode_relay_bundle_code(node_addr, None)?;
                    let first = decoded
                        .into_iter()
                        .next()
                        .ok_or_else(|| "导入编码中未包含自建节点".to_owned())?;
                    let merged_key = access_key
                        .map(|s| s.trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .or(first.access_token);
                    (
                        first.ws_url,
                        merged_key,
                        first.server_pubkey_hex,
                        first.connection_mode,
                        first.link_mode,
                        Some(first.name),
                    )
                } else {
                    (
                        node_addr.to_owned(),
                        access_key.map(str::to_owned),
                        None,
                        None,
                        None,
                        None,
                    )
                };
                let clean_ws = kuku_proto::normalize_private_node_ws_url(&effective_addr)?;
                let clean_key =
                    kuku_proto::validate_self_hosted_access_key(effective_key_opt.as_deref())?;
                let probe = probe_self_hosted_node(
                    &clean_ws,
                    Some(&clean_key),
                    imported_pk.as_deref(),
                )
                .await?;
                let dir = self.current_files_dir();
                let now_ms = now_epoch_ms();
                let mut list = load_self_hosted_relays(&dir);
                let target_id = if let Some(existing) = list.iter_mut().find(|n| {
                    kuku_proto::normalize_private_node_ws_url(&n.ws_url)
                        .ok()
                        .as_deref()
                        == Some(clean_ws.as_str())
                }) {
                    existing.access_token = Some(clean_key);
                    if existing.server_pubkey_hex.is_none() {
                        existing.server_pubkey_hex =
                            imported_pk.or(probe.server_pubkey_hex);
                    }
                    if let Some(cm) = imported_cm {
                        existing.connection_mode = Some(cm);
                    }
                    if let Some(lm) = imported_lm {
                        existing.link_mode = Some(lm);
                    }
                    existing.updated_at_ms = now_ms;
                    existing.id.clone()
                } else {
                    let new_id = format!("sh-{}", uuid::Uuid::new_v4().simple());
                    list.push(SelfHostedRelayNode {
                        id: new_id.clone(),
                        name: imported_name
                            .filter(|n| !n.trim().is_empty())
                            .unwrap_or_else(|| clean_ws.clone()),
                        ws_url: clean_ws,
                        access_token: Some(clean_key),
                        server_pubkey_hex: imported_pk.or(probe.server_pubkey_hex),
                        connection_mode: imported_cm,
                        link_mode: imported_lm,
                        updated_at_ms: now_ms,
                    });
                    new_id
                };
                save_self_hosted_relays(&dir, &list)?;
                let _ = save_ui_preferences(
                    &dir,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(&target_id),
                    None,
                    None,
                    None,
                    None,
                    None,
                );
                clear_standby_self_hosted(&dir);
                self.reconfigure_private_cloud_standby();
                serde_json::to_value(self.current_private_cloud_status())
                    .map_err(|e| e.to_string())
            }
            "clear_private_cloud_config" => {
                let dir = self.current_files_dir();
                clear_standby_self_hosted(&dir);
                let _ = save_ui_preferences(
                    &dir,
                    None,
                    None,
                    None,
                    None,
                    None,
                    Some(OFFICIAL_RELAY_OVERRIDE_ID),
                    None,
                    None,
                    None,
                    None,
                    None,
                );
                self.reconfigure_private_cloud_standby();
                serde_json::to_value(self.current_private_cloud_status())
                    .map_err(|e| e.to_string())
            }
            "list_private_cloud_peers" => Ok(json!([])),
            "connect_private_cloud_peer_id" => {
                let peer_id = args
                    .get("peerId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                let security_pin = args
                    .get("securityPin")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let view = self
                    .connect_peer_id_flow(&peer_id, security_pin)
                    .await?;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "smart_connect_mesh_node" | "smart_connect_cloud_node" => {
                let node: MeshNodeSummary = serde_json::from_value(
                    args.get("node").cloned().ok_or("missing node")?,
                )
                .map_err(|e| format!("invalid MeshNodeSummary: {e}"))?;
                let self_dev_id = self.current_device_id();
                if node.device_id.trim() == self_dev_id {
                    return Err(
                        "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）"
                            .into(),
                    );
                }
                self.ensure_not_circular_control_target(&node.device_id)?;
                let security_pin = args
                    .get("securityPin")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let self_hosted_relay_id = args
                    .get("selfHostedRelayId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let preferred_official_node_id = args
                    .get("preferredOfficialNodeId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let force_reconnect = args
                    .get("forceReconnect")
                    .or_else(|| args.get("force_reconnect"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let allow_official_relay_fallback = args
                    .get("allowOfficialRelayFallback")
                    .or_else(|| args.get("allow_official_relay_fallback"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

                let prev_ptr = self
                    .clients
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&node.device_id).map(|c| Arc::as_ptr(c) as usize));
                let conn_lock = self.connect_lock_for(&node.device_id);
                let _conn_guard = conn_lock.lock().await;

                if let Ok(map) = self.clients.lock()
                    && let Some(existing) = map.get(&node.device_id)
                    && existing.is_connected()
                {
                    let replaced_while_waiting =
                        Some(Arc::as_ptr(existing) as usize) != prev_ptr;
                    if !force_reconnect || replaced_while_waiting {
                        return serde_json::to_value(to_connected_host_view(existing))
                            .map_err(|e| e.to_string());
                    }
                }
                if force_reconnect
                    && let Ok(mut map) = self.clients.lock()
                    && let Some(stale) = map.remove(&node.device_id)
                {
                    stale.disconnect();
                }

                let snap = self.snapshot_account();
                #[cfg(feature = "cloud")]
                let mut chosen_sh = self.resolve_preferred_self_hosted_relay(self_hosted_relay_id);
                #[cfg(not(feature = "cloud"))]
                let chosen_sh = self.resolve_preferred_self_hosted_relay(self_hosted_relay_id);
                let self_uid_opt = snap
                    .lease
                    .as_ref()
                    .map(|l| l.user_id.clone())
                    .or(snap.user_id);

                #[cfg(feature = "cloud")]
                let (cli, transport_kind) = {
                    let is_signed_in = snap
                        .cloud_url
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                        && snap
                            .access_token
                            .as_deref()
                            .is_some_and(|s| !s.trim().is_empty());
                    let cloud_client = snap
                        .cloud_url
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(CloudClient::new);
                    if is_signed_in && is_mobile_mesh_target(&node) {
                        chosen_sh = None;
                    }
                    smart_connect_mesh_node_with_fallback_consent(
                        cloud_client.as_ref(),
                        snap.access_token.as_deref(),
                        self_uid_opt.as_deref(),
                        &self_dev_id,
                        &self.current_device_name(),
                        &self.os_platform_tag(),
                        &node,
                        security_pin,
                        chosen_sh.as_ref(),
                        preferred_official_node_id,
                        allow_official_relay_fallback,
                    )
                    .await?
                };
                #[cfg(not(feature = "cloud"))]
                let (cli, transport_kind) = {
                    let _ = (preferred_official_node_id, allow_official_relay_fallback);
                    smart_connect_local_peer(
                        self_uid_opt.as_deref(),
                        &self_dev_id,
                        &self.current_device_name(),
                        &self.os_platform_tag(),
                        &node,
                        security_pin,
                        chosen_sh.as_ref(),
                        None,
                        None,
                    )
                    .await?
                };
                if let Err(err) = self.ensure_not_circular_control_target(&cli.host_id) {
                    cli.disconnect();
                    return Err(err);
                }
                let mut view = to_connected_host_view(&cli);
                view.transport_kind = transport_kind;
                self.hot_swap_connected_client(&cli).await;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "reset_remote_network_stack" => {
                let evict_host_id = args
                    .get("evictHostId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let only_if_nic_changed = args
                    .get("onlyIfNicChanged")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let cur_hash = compute_local_nic_hash_uncached();
                let prev_hash = self.last_net_reset_nic_hash.swap(cur_hash, Ordering::SeqCst);
                if only_if_nic_changed && prev_hash != 0 && cur_hash == prev_hash {
                    return Ok(json!(false));
                }
                self.reset_all_silent_upgrade_backoffs();
                reset_network_transports();
                if let Ok(mut map) = self.clients.lock() {
                    if let Some(hid) = evict_host_id
                        && let Some(prev) = map.remove(hid)
                    {
                        prev.disconnect();
                    }
                    map.retain(|_, c| {
                        if c.is_connected() {
                            let _ = c.rebind_udp_fast_path();
                            true
                        } else {
                            c.disconnect();
                            false
                        }
                    });
                }
                #[cfg(feature = "cloud")]
                if let Ok(g) = self.cloud_handle.lock()
                    && let Some(ref h) = *g
                {
                    h.reconnect_now();
                }
                Ok(json!(true))
            }
            "scan_lan_hosts" => {
                let timeout_ms = args
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(600)
                    .clamp(120, 3000);
                let raw_peers = scan_lan_peers(DEFAULT_DISCOVERY_UDP_PORT, timeout_ms).await;
                let snap = self.snapshot_account();
                let my_hint = snap
                    .lease
                    .as_ref()
                    .map(|l| account_hint_for_user(&l.user_id))
                    .or_else(|| snap.user_id.as_deref().map(account_hint_for_user));
                let self_id = self.current_device_id();
                let filtered: Vec<DiscoveredPeer> = raw_peers
                    .into_iter()
                    .filter(|p| p.beacon.host_id != self_id)
                    .filter(|p| match (&my_hint, &p.beacon.account_id_hint) {
                        (Some(mine), Some(peer_hint)) => mine == peer_hint,
                        _ => p.beacon.requires_pin,
                    })
                    .collect();
                serde_json::to_value(filtered).map_err(|e| e.to_string())
            }
            "list_saved_bookmarks" => {
                let list = self
                    .bookmarks
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "save_host_bookmark" => {
                let bm: SavedHostBookmark = serde_json::from_value(
                    args.get("bookmark").cloned().unwrap_or(args),
                )
                .map_err(|e| format!("invalid bookmark: {e}"))?;
                let mut list = self
                    .bookmarks
                    .write()
                    .map_err(|_| "bookmarks lock poisoned".to_owned())?;
                if let Some(existing) = list.iter_mut().find(|x| x.host_id == bm.host_id) {
                    *existing = bm;
                } else {
                    list.push(bm);
                }
                save_bookmarks(&self.current_files_dir(), &list);
                serde_json::to_value(list.clone()).map_err(|e| e.to_string())
            }
            "reset_host_trust" => {
                let hid = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default();
                if hid.is_empty() {
                    return Err("host_id is required".to_owned());
                }
                remove_global_pinned_host_key(hid);
                Ok(Value::Null)
            }
            "remove_saved_bookmark" | "remove_host_bookmark" => {
                let hid = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let ad = args
                    .get("addr")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let mut list = self
                    .bookmarks
                    .write()
                    .map_err(|_| "bookmarks lock poisoned".to_owned())?;
                for bm in list.iter() {
                    let match_id = hid.as_deref().is_some_and(|h| bm.host_id == h);
                    let match_addr = ad.as_deref().is_some_and(|a| bm.addr == a);
                    if (match_id || match_addr) && !bm.host_id.trim().is_empty() {
                        remove_global_pinned_host_key(&bm.host_id);
                    }
                }
                if let Some(ref h) = hid {
                    remove_global_pinned_host_key(h);
                }
                list.retain(|b| {
                    let match_id = hid.as_deref().is_some_and(|h| b.host_id == h);
                    let match_addr = ad.as_deref().is_some_and(|a| b.addr == a);
                    !(match_id || match_addr)
                });
                save_bookmarks(&self.current_files_dir(), &list);
                serde_json::to_value(list.clone()).map_err(|e| e.to_string())
            }
            "connect_remote_host" => {
                let raw_addr = args
                    .get("addr")
                    .and_then(Value::as_str)
                    .ok_or("missing addr")?;
                let clean_addr = format_host_port(raw_addr, DEFAULT_KRP_PORT);
                let remember = args
                    .get("remember")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);

                if let Ok(map) = self.clients.lock()
                    && let Some(existing) = map
                        .values()
                        .find(|c| c.is_connected() && c.addr == clean_addr)
                {
                    return serde_json::to_value(to_connected_host_view(existing))
                        .map_err(|e| e.to_string());
                }

                let mut transient_pin = args
                    .get("securityPin")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let clean_pin = transient_pin
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let pinned_pubkey_before = self.bookmarks.read().ok().and_then(|bms| {
                    bms.iter()
                        .find(|b| b.addr == clean_addr)
                        .and_then(|b| b.host_identity_pubkey_hex.clone())
                });

                let snap = self.snapshot_account();
                let uid_opt = snap
                    .lease
                    .as_ref()
                    .map(|l| l.user_id.clone())
                    .or(snap.user_id);

                let connect_res = KrpRemoteClient::connect_with_account(
                    &clean_addr,
                    &self.current_device_name(),
                    &self.os_platform_tag(),
                    clean_pin.clone(),
                    snap.access_token,
                    uid_opt,
                )
                .await;
                if let Some(ref mut raw) = transient_pin {
                    zeroize_string(raw);
                }
                let cli = match connect_res {
                    Ok(c) => c,
                    Err(err) => {
                        if let Some(mut p) = clean_pin {
                            zeroize_string(&mut p);
                        }
                        return Err(err);
                    }
                };
                if cli.host_id == self.current_device_id() {
                    cli.disconnect();
                    if let Some(mut p) = clean_pin {
                        zeroize_string(&mut p);
                    }
                    return Err(
                        "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）"
                            .into(),
                    );
                }
                if let Err(err) = self.ensure_not_circular_control_target(&cli.host_id) {
                    cli.disconnect();
                    if let Some(mut p) = clean_pin {
                        zeroize_string(&mut p);
                    }
                    return Err(err);
                }

                let expected_pk = pinned_pubkey_before.or_else(|| {
                    self.bookmarks.read().ok().and_then(|bms| {
                        bms.iter()
                            .find(|b| b.host_id == cli.host_id)
                            .and_then(|b| b.host_identity_pubkey_hex.clone())
                    })
                });
                if let Some(ref expected) = expected_pk
                    && let Err(err) = cli.verify_pinned_host_identity(expected)
                {
                    cli.disconnect();
                    if let Some(mut p) = clean_pin {
                        zeroize_string(&mut p);
                    }
                    return Err(err);
                }

                let mut view = to_connected_host_view(&cli);
                view.addr = clean_addr.clone();
                self.hot_swap_connected_client(&cli).await;

                let bookmark_pin = if cli.trusted_device_enrolled {
                    if let Some(mut p) = clean_pin {
                        zeroize_string(&mut p);
                    }
                    None
                } else {
                    clean_pin
                };
                if remember {
                    if let Ok(mut bms) = self.bookmarks.write() {
                        bms.retain(|b| b.host_id != view.host_id && b.addr != clean_addr);
                        bms.push(SavedHostBookmark {
                            host_id: view.host_id.clone(),
                            host_name: view.host_name.clone(),
                            addr: clean_addr,
                            security_pin: bookmark_pin,
                            host_identity_pubkey_hex: cli.host_identity_pubkey_hex.clone(),
                        });
                        save_bookmarks(&self.current_files_dir(), &bms);
                    }
                } else if let Some(mut p) = bookmark_pin {
                    zeroize_string(&mut p);
                }

                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "submit_pending_connect_auth" => {
                let attempt_id = args
                    .get("attemptId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let security_pin = args
                    .get("securityPin")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let trust_device = args.get("trustDevice").and_then(Value::as_bool);
                submit_pending_auth(attempt_id, host_id, security_pin, trust_device).await?;
                Ok(Value::Null)
            }
            "cancel_pending_connect_auth" => {
                let attempt_id = args
                    .get("attemptId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let _ = cancel_pending_auth(attempt_id, host_id);
                Ok(Value::Null)
            }
            "list_connected_hosts" => {
                self.evict_kicked_hosts();
                let mut views: Vec<ConnectedHostView> = self
                    .clients
                    .lock()
                    .map(|mut m| {
                        m.retain(|_, c| c.is_connected());
                        m.values().map(to_connected_host_view).collect()
                    })
                    .unwrap_or_default();
                views.sort_by(|a, b| a.host_name.cmp(&b.host_name));
                serde_json::to_value(views).map_err(|e| e.to_string())
            }
            "disconnect_remote_host" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                self.reset_silent_upgrade_backoff(host_id);
                if let Ok(mut map) = self.clients.lock()
                    && let Some(cli) = map.remove(host_id)
                {
                    cli.disconnect();
                }
                self.pointer_locked.store(false, Ordering::SeqCst);
                self.events.emit(
                    "remote-host-manually-disconnected",
                    json!({ "host_id": host_id }),
                );
                Ok(Value::Null)
            }
            "reconnect_host_via_relay" => {
                let host_id = args
                    .get("hostId")
                    .or_else(|| args.get("host_id"))
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?
                    .trim();
                if host_id.is_empty() {
                    return Err("missing hostId".into());
                }
                let allow_official_relay_fallback = args
                    .get("allowOfficialRelayFallback")
                    .or_else(|| args.get("allow_official_relay_fallback"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let conn_lock = self.connect_lock_for(host_id);
                let _conn_guard = conn_lock.lock().await;
                let pin_opt = args
                    .get("securityPin")
                    .or_else(|| args.get("security_pin"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        self.bookmarks.read().ok().and_then(|bms| {
                            bms.iter()
                                .find(|b| b.host_id == host_id)
                                .and_then(|b| b.security_pin.clone())
                        })
                    });
                let dir = self.current_files_dir();
                let saved_sh_nodes = load_self_hosted_relays(&dir);
                let has_private_sh = self.resolve_preferred_self_hosted_relay(None).is_some()
                    || !saved_sh_nodes.is_empty();
                let existing_opt = self
                    .clients
                    .lock()
                    .ok()
                    .and_then(|map| map.get(host_id).cloned())
                    .filter(|c| c.is_connected());
                let is_healthy_direct_p2p = existing_opt.as_ref().is_some_and(|existing| {
                    existing.transport_kind == TransportPathKind::DirectP2p
                        && existing.frames.has_decodable_initial_frame()
                });
                if is_healthy_direct_p2p && !has_private_sh {
                    return Err("当前已建立 P2P 高速直连通道，系统禁止手动切换至官方中继".into());
                }

                let prefs = load_ui_preferences(&dir);
                let mut sh_candidates: Vec<(String, String, Option<String>)> = Vec::new();
                if let Some(pref_id) = prefs
                    .preferred_self_hosted_relay_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && *s != OFFICIAL_RELAY_OVERRIDE_ID)
                    && let Some(pref_node) = saved_sh_nodes.iter().find(|n| n.id == pref_id)
                {
                    sh_candidates.push((
                        pref_node.name.clone(),
                        pref_node.ws_url.clone(),
                        pref_node.access_token.clone(),
                    ));
                }
                for node in &saved_sh_nodes {
                    if !sh_candidates.iter().any(|(_, u, _)| u == &node.ws_url) {
                        sh_candidates.push((
                            node.name.clone(),
                            node.ws_url.clone(),
                            node.access_token.clone(),
                        ));
                    }
                }

                let peer_code = kuku_proto::derive_peer_code(host_id);
                let mut last_sh_name: Option<String> = None;
                let mut last_sh_err: Option<String> = None;
                for (sh_name, ws_url, access_tok) in sh_candidates {
                    match connect_self_hosted_room_relay_only(
                        &ws_url,
                        &peer_code,
                        access_tok.as_deref(),
                        &self.current_device_name(),
                        &self.os_platform_tag(),
                        pin_opt.clone(),
                    )
                    .await
                    {
                        Ok(cli) => {
                            if cli.host_id == self.current_device_id() {
                                cli.disconnect();
                                return Err(
                                    "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）"
                                        .into(),
                                );
                            }
                            if let Err(err) = self.ensure_not_circular_control_target(&cli.host_id) {
                                cli.disconnect();
                                return Err(err);
                            }
                            if cli.host_id != host_id {
                                cli.disconnect();
                                last_sh_name = Some(sh_name);
                                last_sh_err = Some(format!(
                                    "self-hosted relay host mismatch: expected '{host_id}', got '{}'",
                                    cli.host_id
                                ));
                                continue;
                            }
                            if let Some(ref existing) = existing_opt {
                                cli.clone_stream_state_from(existing).await;
                            }
                            let mut view = to_connected_host_view(&cli);
                            view.transport_kind = TransportPathKind::SelfHostedRelay;
                            self.hot_swap_connected_client(&cli).await;
                            return serde_json::to_value(view).map_err(|e| e.to_string());
                        }
                        Err(err) => {
                            last_sh_name = Some(if sh_name.trim().is_empty() {
                                ws_url
                            } else {
                                sh_name
                            });
                            last_sh_err = Some(err);
                        }
                    }
                }

                if is_healthy_direct_p2p {
                    return Err(last_sh_err.unwrap_or_else(|| {
                        "系统优先使用 P2P 直连通道，不支持手动强制切换至官方中继".into()
                    }));
                }

                #[cfg(feature = "cloud")]
                {
                    let snap = self.snapshot_account();
                    if let (Some(url), Some(tok)) = (
                        snap.cloud_url.filter(|s| !s.trim().is_empty()),
                        snap.access_token.filter(|s| !s.trim().is_empty()),
                    ) {
                        if has_private_sh && !allow_official_relay_fallback {
                            let sh_label = last_sh_name
                                .unwrap_or_else(|| "Self-Hosted Relay".to_owned())
                                .replace('|', "/");
                            let sh_detail =
                                last_sh_err.unwrap_or_else(|| "自建中继节点不可达".to_owned());
                            return Err(format!(
                                "{SELF_HOSTED_FALLBACK_CONSENT_PREFIX}|{sh_label}|{sh_detail}"
                            ));
                        }
                        let cloud = CloudClient::new(&url);
                        let self_dev_id = self.current_device_id();
                        let client_name = self.current_device_name();
                        let os_tag = self.os_platform_tag();
                        let uid_opt = snap
                            .lease
                            .as_ref()
                            .map(|l| l.user_id.clone())
                            .or(snap.user_id);
                        let rtts = kuku_remote::cloud::peek_or_warm_official_relay_rtts(&cloud, &tok);
                        let ticket = cloud
                            .open_relay_session_smart_with_controller(
                                &tok,
                                Some(&self_dev_id),
                                Some(&client_name),
                                Some(&os_tag),
                                host_id,
                                None,
                                &rtts,
                                &[],
                            )
                            .await?;
                        let ctrl_ws_url = ticket.controller_ws_url();
                        let cli = KrpRemoteClient::connect_via_relay_with_account(
                            &ctrl_ws_url,
                            TransportPathKind::OfficialRelay,
                            &client_name,
                            &os_tag,
                            pin_opt,
                            Some(tok),
                            uid_opt,
                        )
                        .await?;
                        if cli.host_id != host_id {
                            cli.disconnect();
                            return Err(format!(
                                "relay host mismatch: expected '{host_id}', got '{}'",
                                cli.host_id
                            ));
                        }
                        if let Some(ref existing) = existing_opt {
                            cli.clone_stream_state_from(existing).await;
                        }
                        let mut view = to_connected_host_view(&cli);
                        view.transport_kind = TransportPathKind::OfficialRelay;
                        self.hot_swap_connected_client(&cli).await;
                        return serde_json::to_value(view).map_err(|e| e.to_string());
                    }
                }
                #[cfg(not(feature = "cloud"))]
                let _ = (has_private_sh, allow_official_relay_fallback, last_sh_name, pin_opt);
                Err(last_sh_err.unwrap_or_else(|| {
                    "系统优先使用 P2P 直连通道，不支持手动强制切换至官方中继".into()
                }))
            }
            "try_silent_upgrade_connection" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let security_pin = args
                    .get("securityPin")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned);
                let force_safe_relay = args
                    .get("forceSafeRelay")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let nic_changed = args
                    .get("nicChanged")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let upgraded = self
                    .try_silent_upgrade_flow(host_id, security_pin, force_safe_relay, nic_changed)
                    .await?;
                serde_json::to_value(upgraded).map_err(|e| e.to_string())
            }

            // ================================================================
            // 4. Stream, Display Modes, Live Telemetry & Multi-Modal Input
            // ================================================================
            "refresh_host_targets" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let cli = self.get_client(host_id)?;
                let targets = cli.refresh_targets().await?;
                serde_json::to_value(targets).map_err(|e| e.to_string())
            }
            "control_remote_target" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .ok_or("missing targetId")?
                    .to_owned();
                let action = args
                    .get("action")
                    .and_then(Value::as_str)
                    .ok_or("missing action")?;
                let extra = args
                    .get("extra")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let cli = self.get_client(host_id)?;
                let req = match action {
                    "start" => KrpRpcRequest::StartTarget { target_id },
                    "stop" => KrpRpcRequest::StopTarget { target_id },
                    "clone" => KrpRpcRequest::CloneTarget {
                        target_id,
                        new_name: extra,
                    },
                    "blackout_on" => KrpRpcRequest::SetBlackoutKeepAwake {
                        target_id,
                        enabled: true,
                    },
                    "blackout_off" => KrpRpcRequest::SetBlackoutKeepAwake {
                        target_id,
                        enabled: false,
                    },
                    other => return Err(format!("unsupported target action '{other}'")),
                };
                let _ = cli.call_rpc(req, 60).await?;
                let targets = cli.refresh_targets().await?;
                serde_json::to_value(targets).map_err(|e| e.to_string())
            }
            "subscribe_remote_stream" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
                let max_fps = args.get("maxFps").and_then(Value::as_u64).unwrap_or(90) as u32;
                let prefer_h264 = args
                    .get("preferH264")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let prefer_hevc = args
                    .get("preferHevc")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let cli = self.get_client(host_id)?;
                let codecs = if prefer_hevc {
                    vec![
                        VideoFrameCodec::HevcAnnexB,
                        VideoFrameCodec::H264AnnexB,
                        VideoFrameCodec::ZlibRgb565,
                        VideoFrameCodec::ZlibRgba,
                        VideoFrameCodec::RawRgba,
                    ]
                } else if prefer_h264 {
                    vec![
                        VideoFrameCodec::H264AnnexB,
                        VideoFrameCodec::ZlibRgb565,
                        VideoFrameCodec::ZlibRgba,
                        VideoFrameCodec::RawRgba,
                    ]
                } else {
                    Vec::new()
                };
                cli.subscribe_stream_with_codecs(target_id, max_fps, codecs)
                    .await?;
                Ok(Value::Null)
            }
            "unsubscribe_remote_stream" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                if let Ok(cli) = self.get_client(host_id) {
                    let _ = cli.unsubscribe_stream().await;
                }
                Ok(Value::Null)
            }
            "request_remote_keyframe" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let cli = self.get_client(host_id)?;
                cli.request_keyframe()?;
                Ok(Value::Null)
            }
            "send_remote_video_ack" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let acked_seq = args
                    .get("ackedSeq")
                    .or_else(|| args.get("seq"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let render_delay_ms = args
                    .get("renderDelayMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(u64::from(u16::MAX)) as u16;
                let rx_kbps = args
                    .get("rxKbps")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u32;
                let jitter_ms = args
                    .get("jitterMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(0)
                    .min(u64::from(u16::MAX)) as u16;
                let cli = self.get_client(host_id)?;
                cli.send_video_ack(VideoFrameAck {
                    acked_seq,
                    flags: 0,
                    render_delay_ms,
                    rx_kbps_div8: (rx_kbps / 8).min(u32::from(u16::MAX)) as u16,
                    jitter_ms,
                })?;
                Ok(Value::Null)
            }
            "poll_remote_live_meta" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let since_clipboard_seq = args
                    .get("sinceClipboardSeq")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cli = self.get_client(host_id)?;
                let cur = cli.latest_cursor_shape();
                let clip = cli.pushed_clipboard_since(since_clipboard_seq);
                let telem = cli.pipeline_telemetry();
                let targets_hash = compute_targets_topology_hash(&cli.cached_targets());
                let session_state = if telem.degraded {
                    "degraded"
                } else if telem.still_mode {
                    "still"
                } else {
                    "connected"
                };
                let direct_network = cli.direct_network();
                let meta = RemoteSessionLiveMeta {
                    cursor_css: cur.shape.as_css_cursor().to_owned(),
                    cursor_visible: cur.visible,
                    clipboard_seq: clip
                        .as_ref()
                        .map(|(s, _)| *s)
                        .unwrap_or(since_clipboard_seq),
                    clipboard_text: clip.map(|(_, t)| t),
                    live_rtt_ms: cli.live_rtt_ms(),
                    udp_active: cli.is_udp_active(),
                    transport_kind: cli.transport_kind,
                    addr: cli.addr.clone(),
                    is_lan: direct_network.is_some_and(kuku_remote::DirectNetwork::is_lan),
                    direct_network,
                    effective_encryption_mode: cli.effective_encryption_mode,
                    local_nic_hash: compute_local_nic_hash_cached(),
                    capture_ms: telem.capture_ms,
                    encode_ms: telem.encode_ms,
                    pacer_ms: telem.pacer_ms,
                    decode_ms: telem.decode_ms,
                    fec_active: telem.fec_active,
                    fec_recovered: telem.fec_recovered,
                    quality_tier: telem.quality_tier,
                    session_state: session_state.to_owned(),
                    targets_hash,
                };
                serde_json::to_value(meta).map_err(|e| e.to_string())
            }
            "send_remote_multitouch" | "send_remote_touch_batch" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let normalized = args
                    .get("normalized")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let slots: Vec<TouchSlotCommand> = serde_json::from_value(
                    args.get("slots").cloned().unwrap_or_else(|| json!([])),
                )
                .map_err(|e| e.to_string())?;
                let cli = self.get_client(host_id)?;
                cli.send_multitouch(&slots, normalized)?;
                Ok(Value::Null)
            }
            "send_remote_domain_event" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let event: InputDomainEvent = serde_json::from_value(
                    args.get("event").cloned().ok_or("missing event")?,
                )
                .map_err(|e| format!("invalid InputDomainEvent: {e}"))?;
                let cli = self.get_client(host_id)?;
                let res = cli
                    .cached_targets()
                    .into_iter()
                    .find(|t| t.id == target_id)
                    .map(|t| t.resolution)
                    .unwrap_or((1920, 1080));
                let cmd = event.project_to_resolution(res);
                cli.send_multitouch(&[cmd], false)?;
                Ok(Value::Null)
            }
            "send_remote_nav" | "send_remote_nav_action" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let action = args
                    .get("nav")
                    .or_else(|| args.get("action"))
                    .and_then(Value::as_str)
                    .unwrap_or("back");
                let code = match action {
                    "back" => NavActionCode::Back,
                    "home" => NavActionCode::Home,
                    "recents" => NavActionCode::Recents,
                    "vol_up" => NavActionCode::VolumeUp,
                    "vol_down" => NavActionCode::VolumeDown,
                    "rotate" => NavActionCode::RotateScreen,
                    "wake" => NavActionCode::WakeScreen,
                    "lock" => NavActionCode::LockScreen,
                    other => return Err(format!("unknown nav action '{other}'")),
                };
                let cli = self.get_client(host_id)?;
                cli.send_nav_action(code)?;
                Ok(Value::Null)
            }
            "send_remote_hid_key" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let usage = args
                    .get("usbHidUsage")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u16;
                let pressed = args
                    .get("pressed")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let modifiers = args
                    .get("modifiers")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u8;
                let lock_flags = args
                    .get("lockFlags")
                    .or_else(|| args.get("lock_flags"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u8;
                let cli = self.get_client(host_id)?;
                cli.send_hid_key_with_locks(usage, pressed, modifiers, lock_flags)?;
                Ok(Value::Null)
            }
            "send_remote_mouse" | "send_remote_pointer" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let relative = args
                    .get("relative")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let buttons = args.get("buttons").and_then(Value::as_u64).unwrap_or(0) as u8;
                let x = args
                    .get("x")
                    .or_else(|| args.get("xOrDx"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0) as i32;
                let y = args
                    .get("y")
                    .or_else(|| args.get("yOrDy"))
                    .and_then(Value::as_i64)
                    .unwrap_or(0) as i32;
                self.get_client(host_id)?
                    .send_pointer_mouse(relative, buttons, x, y)?;
                Ok(Value::Null)
            }
            "send_remote_wheel" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let line_units = args
                    .get("lineUnits")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let dx = args.get("dx").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let dy = args.get("dy").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let phase_flags = args
                    .get("phaseFlags")
                    .and_then(Value::as_u64)
                    .unwrap_or(0) as u8;
                self.get_client(host_id)?
                    .send_wheel_scroll_with_phase(line_units, dx, dy, phase_flags)?;
                Ok(Value::Null)
            }
            "send_remote_trackpad_gesture" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let kind_raw = args.get("kind").and_then(Value::as_u64).unwrap_or(0) as u8;
                let phase_raw = args.get("phase").and_then(Value::as_u64).unwrap_or(0) as u8;
                let value = args.get("value").and_then(Value::as_f64).unwrap_or(0.0) as f32;
                let aux_value = args
                    .get("auxValue")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0) as f32;
                let kind = kuku_proto::TrackpadGestureKind::from_u8(kind_raw)
                    .ok_or_else(|| format!("unknown trackpad gesture kind {kind_raw}"))?;
                let phase = kuku_proto::TrackpadGesturePhase::from_u8(phase_raw)
                    .unwrap_or(kuku_proto::TrackpadGesturePhase::None);
                self.get_client(host_id)?
                    .send_trackpad_gesture(kind, phase, value, aux_value)?;
                Ok(Value::Null)
            }
            "send_remote_gamepad" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let buttons = args.get("buttons").and_then(Value::as_u64).unwrap_or(0) as u32;
                let lx = args.get("lx").and_then(Value::as_i64).unwrap_or(0) as i16;
                let ly = args.get("ly").and_then(Value::as_i64).unwrap_or(0) as i16;
                let rx = args.get("rx").and_then(Value::as_i64).unwrap_or(0) as i16;
                let ry = args.get("ry").and_then(Value::as_i64).unwrap_or(0) as i16;
                let lt = args.get("lt").and_then(Value::as_u64).unwrap_or(0) as u16;
                let rt = args.get("rt").and_then(Value::as_u64).unwrap_or(0) as u16;
                self.get_client(host_id)?
                    .send_gamepad(buttons, lx, ly, rx, ry, lt, rt)?;
                Ok(Value::Null)
            }
            "send_remote_key_combo" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let combo = args
                    .get("combo")
                    .and_then(Value::as_str)
                    .ok_or("missing combo")?;
                let detail = self
                    .get_client(host_id)?
                    .send_key_combo(target_id, combo)
                    .await?;
                Ok(json!(detail))
            }
            "send_remote_text" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                let cli = self.get_client(host_id)?;
                cli.send_text_commit(text)?;
                Ok(Value::Null)
            }
            "release_remote_modifiers" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                self.get_client(host_id)?
                    .release_all_modifiers_and_inputs(target_id)
                    .await?;
                Ok(Value::Null)
            }
            "set_remote_cursor_capture" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let capture_cursor = args
                    .get("captureCursor")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.get_client(host_id)?
                    .set_cursor_capture(target_id, capture_cursor)
                    .await?;
                Ok(Value::Null)
            }
            "set_native_pointer_lock" => {
                let locked = args
                    .get("locked")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let fix_x = args.get("fixXPct").and_then(Value::as_f64).unwrap_or(0.5);
                let fix_y = args.get("fixYPct").and_then(Value::as_f64).unwrap_or(0.5);
                let is_2in1 = self.os_platform_tag() == "harmonyos_2in1";
                self.pointer_locked
                    .store(locked && is_2in1, Ordering::SeqCst);
                if is_2in1 {
                    self.events.emit(
                        "ohos-native-action",
                        json!({
                            "action": "pointer_lock",
                            "locked": locked,
                            "fixXPct": fix_x,
                            "fixYPct": fix_y,
                        }),
                    );
                    Ok(json!(locked))
                } else {
                    Ok(json!(false))
                }
            }
            "list_remote_display_modes" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let snap = self
                    .get_client(host_id)?
                    .list_display_modes(target_id)
                    .await?;
                Ok(json!({
                    "target_id": target_id,
                    "current": snap.current,
                    "original": snap.original,
                    "modes": snap.modes,
                    "current_hi_dpi": snap.current_hi_dpi,
                    "supports_hi_dpi": snap.supports_hi_dpi,
                    "current_scale_percent": snap.current_scale_percent,
                    "recommended_scale_percent": snap.recommended_scale_percent,
                    "scale_options": snap.scale_options,
                }))
            }
            "set_remote_display_resolution" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let width = args.get("width").and_then(Value::as_u64).unwrap_or(0) as u32;
                let height = args.get("height").and_then(Value::as_u64).unwrap_or(0) as u32;
                let hi_dpi = args.get("hiDpi").and_then(Value::as_bool);
                let permanent = args
                    .get("permanent")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let scale_percent = args
                    .get("scalePercent")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let detail = self
                    .get_client(host_id)?
                    .set_display_resolution_with_options(
                        target_id,
                        width,
                        height,
                        hi_dpi,
                        permanent,
                        scale_percent,
                    )
                    .await?;
                Ok(json!(detail))
            }
            "create_remote_virtual_display" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let width = args.get("width").and_then(Value::as_u64).unwrap_or(1920) as u32;
                let height = args.get("height").and_then(Value::as_u64).unwrap_or(1080) as u32;
                let refresh_rate = args
                    .get("refreshRate")
                    .and_then(Value::as_u64)
                    .unwrap_or(60) as u32;
                let client = self.get_client(host_id)?;
                let hi_dpi = args.get("hiDpi").and_then(Value::as_bool).unwrap_or(true);
                let name = args.get("name").and_then(Value::as_str).map(str::to_owned);
                let scale_percent = args
                    .get("scalePercent")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let targets = client
                    .create_virtual_display_with_scale(
                        width,
                        height,
                        refresh_rate,
                        hi_dpi,
                        name,
                        scale_percent,
                    )
                    .await?;
                serde_json::to_value(targets).map_err(|e| e.to_string())
            }
            "remove_remote_virtual_display" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .ok_or("missing targetId")?;
                let targets = self
                    .get_client(host_id)?
                    .remove_virtual_display(target_id)
                    .await?;
                serde_json::to_value(targets).map_err(|e| e.to_string())
            }
            "set_remote_stream_quality" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let (preset, implied_height) = match args
                    .get("preset")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "original" | "lossless" | "native" => {
                        (kuku_proto::StreamQualityPreset::Original, None)
                    }
                    "p4k" => (kuku_proto::StreamQualityPreset::Ultra, Some(2160)),
                    "p2k" => (kuku_proto::StreamQualityPreset::Ultra, Some(1440)),
                    "ultra" => (kuku_proto::StreamQualityPreset::Ultra, None),
                    "p1080" | "balanced" => (kuku_proto::StreamQualityPreset::Balanced, Some(1080)),
                    "p720" | "smooth" | "low" | "ultra_low" => {
                        (kuku_proto::StreamQualityPreset::Smooth, Some(720))
                    }
                    _ => (kuku_proto::StreamQualityPreset::Auto, None),
                };
                let max_fps = args.get("maxFps").and_then(Value::as_u64).map(|v| v as u32);
                let max_height_px = args
                    .get("maxHeightPx")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32)
                    .filter(|&h| h > 0)
                    .or(implied_height)
                    .map(|h| h.clamp(720, 4320));
                let bitrate_kbps = args
                    .get("bitrateKbps")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let dynamic_fps = args.get("dynamicFps").and_then(Value::as_bool);
                let yuv444 = args.get("yuv444").and_then(Value::as_bool);
                let data_saver = args
                    .get("dataSaver")
                    .or_else(|| args.get("data_saver"))
                    .and_then(Value::as_bool);
                self.get_client(host_id)?
                    .set_stream_quality_with_saver(
                        target_id,
                        preset,
                        max_fps,
                        max_height_px,
                        bitrate_kbps,
                        dynamic_fps,
                        yuv444,
                        data_saver,
                    )
                    .await?;
                Ok(Value::Null)
            }
            "set_remote_hybrid_gfx_mode" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let stream_slot = args
                    .get("streamSlot")
                    .and_then(Value::as_u64)
                    .map(|v| v as u16);
                let enable_hybrid = args
                    .get("enableHybrid")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let request_idr = args
                    .get("requestIdr")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let max_patch_kbps = args
                    .get("maxPatchKbps")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let allow_pure_tile_lite = args
                    .get("allowPureTileLite")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let (active, reason) = self
                    .get_client(host_id)?
                    .set_hybrid_gfx_mode(
                        target_id,
                        stream_slot,
                        enable_hybrid,
                        request_idr,
                        max_patch_kbps,
                        allow_pure_tile_lite,
                    )
                    .await?;
                Ok(json!({
                    "active_pipeline": match active {
                        kuku_proto::HybridGfxPipelineMode::ClassicVideo => "classic_video",
                        kuku_proto::HybridGfxPipelineMode::HybridGfxV1 => "hybrid_gfx_v1",
                        kuku_proto::HybridGfxPipelineMode::PureTileLite => "pure_tile_lite",
                    },
                    "fallback_reason": reason.map(|r| format!("{r:?}").to_ascii_lowercase()),
                }))
            }
            "get_host_hybrid_gfx_policy" => {
                Ok(json!(kuku_remote::gfx_hybrid::host_allows_hybrid_gfx()))
            }
            "set_host_hybrid_gfx_policy" => {
                let allow = args.get("allow").and_then(Value::as_bool).unwrap_or(true);
                Ok(json!(kuku_remote::gfx_hybrid::set_host_allows_hybrid_gfx(allow)))
            }
            "set_remote_auto_clipboard" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                self.get_client(host_id)?.set_auto_clipboard(enabled).await?;
                Ok(Value::Null)
            }
            "get_remote_clipboard" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let text = self.get_client(host_id)?.get_clipboard(target_id).await?;
                Ok(json!(text))
            }
            "set_remote_clipboard" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                self.get_client(host_id)?
                    .set_clipboard(target_id, text)
                    .await?;
                Ok(Value::Null)
            }
            "get_remote_clipboard_bundle" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let bundle = self
                    .get_client(host_id)?
                    .get_clipboard_bundle(target_id)
                    .await?;
                Ok(json!({
                    "kind": bundle.kind,
                    "text": bundle.text,
                    "files": bundle.files,
                    "seq": bundle.seq,
                    "updated_at_ms": bundle.updated_at_ms,
                    "age_ms": bundle.age_ms,
                }))
            }
            "capture_target_thumbnail" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let max_width = args
                    .get("maxWidth")
                    .and_then(Value::as_u64)
                    .unwrap_or(384) as u32;
                let data_url = self
                    .get_client(host_id)?
                    .capture_thumbnail(target_id, max_width)
                    .await?;
                Ok(json!(data_url))
            }
            "list_builtin_keymap_presets" | "list_builtin_keymaps" => {
                let items: Vec<Value> = BUILTIN_PROFILES
                    .iter()
                    .map(|p| {
                        let binding_count = builtin_profile(p.id, "com.kukuvm.default")
                            .map(|prof| prof.bindings.len())
                            .unwrap_or(0);
                        json!({
                            "id": p.id,
                            "name": p.display_name,
                            "binding_count": binding_count,
                        })
                    })
                    .collect();
                Ok(Value::Array(items))
            }
            "get_builtin_keymap_profile" => {
                let preset_id = args
                    .get("presetId")
                    .and_then(Value::as_str)
                    .ok_or("missing presetId")?;
                let package_name = args
                    .get("packageName")
                    .and_then(Value::as_str)
                    .unwrap_or("com.kukuvm.default");
                let prof =
                    builtin_profile(preset_id, package_name).map_err(|e| e.to_string())?;
                serde_json::to_value(prof).map_err(|e| e.to_string())
            }

            // ================================================================
            // 5. Remote Apps, APK Bridge, File Transfer & Shortcuts/Windows
            // ================================================================
            "list_remote_apps" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let target_id = args.get("targetId").and_then(Value::as_str).unwrap_or("");
                let cli = self.get_client(host_id)?;
                let apps: Vec<RemoteAppEntry> = cli.list_apps(target_id).await?;
                serde_json::to_value(apps).map_err(|e| e.to_string())
            }
            "launch_remote_app" | "launch_remote_package" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let pkg = args
                    .get("packageName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let auto_start = args
                    .get("autoStart")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let orientation = args
                    .get("orientation")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let cli = self.get_client(host_id)?;
                let _ = cli
                    .call_rpc(
                        KrpRpcRequest::LaunchApp {
                            target_id,
                            package_name: pkg,
                            auto_start,
                            orientation,
                        },
                        75,
                    )
                    .await?;
                Ok(Value::Null)
            }
            "ensure_remote_app_ready" => {
                let launch: RemoteAppLaunchUri = serde_json::from_value(
                    args.get("launch").cloned().unwrap_or(args),
                )
                .map_err(|e| format!("invalid RemoteAppLaunchUri: {e}"))?;
                let view = self.ensure_remote_app_ready_flow(launch).await?;
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "stage_local_package_chunk" => {
                let upload_id = args
                    .get("uploadId")
                    .and_then(Value::as_str)
                    .ok_or("missing uploadId")?;
                let file_name = args
                    .get("fileName")
                    .and_then(Value::as_str)
                    .unwrap_or("package.apk");
                let reset = args.get("reset").and_then(Value::as_bool).unwrap_or(false);
                let chunk: Vec<u8> = serde_json::from_value(
                    args.get("chunk").cloned().unwrap_or_else(|| json!([])),
                )
                .map_err(|e| e.to_string())?;
                let safe_id: String = upload_id
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                    .collect();
                if safe_id.is_empty() {
                    return Err("invalid uploadId".into());
                }
                let safe_name = kuku_remote::shortcut::sanitize_filename(file_name);
                let stage_dir = self.current_files_dir().join("staged_apks");
                let _ = fs::create_dir_all(&stage_dir);
                let path = stage_dir.join(format!("{safe_id}-{safe_name}"));
                if reset {
                    fs::write(&path, &chunk).map_err(|e| e.to_string())?;
                } else {
                    use std::io::Write;
                    let mut f = fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(&path)
                        .map_err(|e| e.to_string())?;
                    f.write_all(&chunk).map_err(|e| e.to_string())?;
                }
                if let Ok(mut map) = self.staged_uploads.lock() {
                    map.insert(safe_id, path.clone());
                }
                Ok(json!(path.to_string_lossy().into_owned()))
            }
            "inspect_local_package" => {
                let path_str = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("missing package path")?
                    .to_owned();
                let p = PathBuf::from(&path_str);
                let info = tokio::task::spawn_blocking(move || kuku_apk::inspect_package_file(&p))
                    .await
                    .map_err(|e| e.to_string())?
                    .map_err(|e| e.to_string())?;
                let icon_data_url = match (&info.icon_bytes, &info.icon_mime) {
                    (Some(bytes), Some(mime)) if !bytes.is_empty() => {
                        Some(format!("data:{mime};base64,{}", base64_encode(bytes)))
                    }
                    _ => None,
                };
                let preview = LocalPackagePreview {
                    path: path_str,
                    file_name: info.file_name,
                    size_bytes: info.size_bytes,
                    sha256: info.sha256,
                    is_split_bundle: info.is_split_bundle,
                    split_count: info.split_count,
                    package_name: info.package_name,
                    app_label: info.app_label,
                    version_name: info.version_name,
                    native_abis: info.native_abis,
                    arm64_compatible: info.arm64_compatible,
                    is_game: info.is_game,
                    recommended_orientation: info.recommended_orientation,
                    icon_data_url,
                };
                serde_json::to_value(preview).map_err(|e| e.to_string())
            }
            "install_local_package_to_remote"
            | "upload_and_install_package"
            | "install_apk_to_remote" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let pkg_path = args
                    .get("packagePath")
                    .or_else(|| args.get("filePath"))
                    .and_then(Value::as_str)
                    .ok_or("missing packagePath")?;
                let auto_launch = args
                    .get("autoLaunch")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let cli = self.get_client(host_id)?;
                let (pkg_opt, detail, dedup) = cli
                    .upload_and_install_package(Path::new(pkg_path), target_id, auto_launch)
                    .await?;
                Ok(json!({
                    "package_name": pkg_opt,
                    "detail": detail,
                    "instant_dedup_hit": dedup,
                }))
            }
            "push_local_file_to_remote" | "upload_remote_file" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let file_path = args
                    .get("filePath")
                    .or_else(|| args.get("localPath"))
                    .and_then(Value::as_str)
                    .ok_or("missing filePath")?;
                let dest_dir = args.get("destDir").and_then(Value::as_str).map(str::to_owned);
                let (detail, dedup) = self
                    .get_client(host_id)?
                    .upload_and_push_file_to(Path::new(file_path), target_id, dest_dir.as_deref())
                    .await?;
                Ok(json!({
                    "package_name": Value::Null,
                    "detail": detail,
                    "instant_dedup_hit": dedup,
                }))
            }
            "pull_remote_file_to_local" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let remote_path = args
                    .get("remotePath")
                    .and_then(Value::as_str)
                    .ok_or("missing remotePath")?;
                let local_dir = resolve_local_browse_dir(
                    args.get("localDir")
                        .and_then(Value::as_str)
                        .or(Some("@downloads")),
                    &self.current_files_dir(),
                );
                let _ = fs::create_dir_all(&local_dir);
                let (saved_path, _bytes) = self
                    .get_client(host_id)?
                    .download_remote_file_to_dir(target_id, remote_path, &local_dir)
                    .await?;
                Ok(json!({
                    "package_name": Value::Null,
                    "detail": saved_path,
                    "instant_dedup_hit": false,
                }))
            }
            "download_remote_file" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let remote_path = args
                    .get("remotePath")
                    .and_then(Value::as_str)
                    .ok_or("missing remotePath")?;
                let local_dir = args
                    .get("localDir")
                    .and_then(Value::as_str)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| self.current_files_dir().join("Downloads"));
                let _ = fs::create_dir_all(&local_dir);
                let (saved_path, bytes) = self
                    .get_client(host_id)?
                    .download_remote_file_to_dir(target_id, remote_path, &local_dir)
                    .await?;
                Ok(json!({ "saved_path": saved_path, "bytes": bytes }))
            }
            "list_local_files" => {
                let raw_path = args.get("path").and_then(Value::as_str);
                let target_dir = resolve_local_browse_dir(raw_path, &self.current_files_dir());
                let listing = tokio::task::spawn_blocking(move || {
                    let canonical = fs::canonicalize(&target_dir).unwrap_or(target_dir);
                    let rd = fs::read_dir(&canonical)
                        .map_err(|e| format!("unable to read {}: {e}", canonical.display()))?;
                    let mut entries = Vec::new();
                    for item in rd.flatten() {
                        let name = item.file_name().to_string_lossy().into_owned();
                        if name.starts_with('.') {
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
                        entries.push(RemoteFileEntry {
                            name,
                            path: item.path().to_string_lossy().into_owned(),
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
                    let parent_path = canonical
                        .parent()
                        .filter(|p| !p.as_os_str().is_empty())
                        .map(|p| p.to_string_lossy().into_owned());
                    Ok::<RemoteFilesListing, String>(RemoteFilesListing {
                        target_id: "local".into(),
                        current_path: canonical.to_string_lossy().into_owned(),
                        parent_path,
                        entries,
                    })
                })
                .await
                .map_err(|e| e.to_string())??;
                serde_json::to_value(listing).map_err(|e| e.to_string())
            }
            "create_local_dir" => {
                let raw = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("missing path")?
                    .trim();
                let p = PathBuf::from(raw);
                if p.as_os_str().is_empty() || p.parent().is_none() {
                    return Err("invalid directory path".into());
                }
                tokio::task::spawn_blocking(move || fs::create_dir_all(&p).map_err(|e| e.to_string()))
                    .await
                    .map_err(|e| e.to_string())??;
                Ok(Value::Null)
            }
            "delete_local_file" => {
                let raw = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("missing path")?
                    .trim();
                let p = PathBuf::from(raw);
                if p.as_os_str().is_empty() || p.parent().is_none() {
                    return Err("refusing to delete root path".into());
                }
                tokio::task::spawn_blocking(move || {
                    let meta = fs::metadata(&p).map_err(|e| e.to_string())?;
                    if meta.is_dir() {
                        fs::remove_dir_all(&p).map_err(|e| e.to_string())
                    } else {
                        fs::remove_file(&p).map_err(|e| e.to_string())
                    }
                })
                .await
                .map_err(|e| e.to_string())??;
                Ok(Value::Null)
            }
            "list_remote_files" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let path = args.get("path").and_then(Value::as_str).map(str::to_owned);
                let listing = self
                    .get_client(host_id)?
                    .list_files(target_id, path.as_deref())
                    .await?;
                serde_json::to_value(listing).map_err(|e| e.to_string())
            }
            "create_remote_dir" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("missing path")?;
                self.get_client(host_id)?.create_dir(target_id, path).await?;
                Ok(Value::Null)
            }
            "delete_remote_file" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let path = args
                    .get("path")
                    .and_then(Value::as_str)
                    .ok_or("missing path")?;
                self.get_client(host_id)?.delete_file(target_id, path).await?;
                Ok(Value::Null)
            }
            "create_remote_app_shortcut" => {
                let req: RemoteShortcutRequest = serde_json::from_value(
                    args.get("request")
                        .or_else(|| args.get("req"))
                        .cloned()
                        .unwrap_or(args),
                )
                .map_err(|e| format!("invalid shortcut request: {e}"))?;
                let artifact = self.persist_harmonyos_shortcut(&req).0;
                Ok(artifact)
            }
            "register_desktop_app_shortcut" => {
                let req: RemoteShortcutRequest = serde_json::from_value(
                    args.get("req")
                        .or_else(|| args.get("request"))
                        .cloned()
                        .unwrap_or(args),
                )
                .map_err(|e| format!("invalid shortcut request: {e}"))?;
                let (artifact, want_json) = self.persist_harmonyos_shortcut(&req);
                Ok(json!([artifact, want_json]))
            }
            "open_standalone_remote_window" => {
                let launch: RemoteAppLaunchUri = serde_json::from_value(
                    args.get("launch").cloned().unwrap_or(args),
                )
                .map_err(|e| format!("invalid launch URI: {e}"))?;
                if let Ok(mut slot) = self.pending_launch.lock() {
                    *slot = Some(launch.clone());
                }
                if let Ok(val) = serde_json::to_value(&launch) {
                    self.events.emit("remote-launch-uri", val);
                }
                Ok(Value::Null)
            }
            "open_settings_window" => {
                self.events.emit("navigate-main-section", json!("settings"));
                Ok(Value::Null)
            }
            "show_main_app_window" => {
                if let Some(sec) = args
                    .get("section")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                {
                    self.events.emit("navigate-main-section", json!(sec));
                }
                Ok(Value::Null)
            }
            "set_host_guard_collapsed" => Ok(Value::Null),
            "open_vm_remote_window" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if let Ok(cli) = self.get_client(host_id)
                    && let Some(tg) = cli.cached_targets().into_iter().find(|t| t.id == target_id)
                    && (tg.status == "running" || tg.status == "online")
                {
                    let fps = tg.refresh_rate.max(60);
                    self.rt.spawn(async move {
                        let _ = cli.subscribe_stream(&target_id, fps).await;
                    });
                }
                Ok(Value::Null)
            }
            "close_current_remote_window" => {
                let disconnect_host = args
                    .get("disconnectHost")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                if disconnect_host
                    && let Some(hid) = args
                        .get("hostId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                {
                    if let Ok(mut map) = self.clients.lock()
                        && let Some(cli) = map.remove(hid)
                    {
                        cli.disconnect();
                    }
                    self.events.emit(
                        "remote-host-manually-disconnected",
                        json!({ "host_id": hid }),
                    );
                }
                Ok(Value::Null)
            }

            // ================================================================
            // 6. Remote Terminal, Telemetry & Loopback OAuth Bridge
            // ================================================================
            "check_remote_terminal_env" | "check_remote_terminal_environment" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let msg = self
                    .get_client(host_id)?
                    .check_terminal_environment(target_id)
                    .await?;
                match msg {
                    KrpRpcMessage::TerminalEnvironment {
                        target_id,
                        ready,
                        mux_backend,
                        mux_version,
                        available_shells,
                        default_shell,
                        user_logged_in,
                        screen_locked,
                        access_verified,
                        supports_local_co_view,
                        os_platform,
                        hint,
                    } => Ok(json!({
                        "target_id": target_id,
                        "ready": ready,
                        "mux_backend": mux_backend,
                        "mux_version": mux_version,
                        "available_shells": available_shells,
                        "default_shell": default_shell,
                        "user_logged_in": user_logged_in,
                        "screen_locked": screen_locked,
                        "access_verified": access_verified,
                        "supports_local_co_view": supports_local_co_view,
                        "os_platform": os_platform,
                        "hint": hint,
                    })),
                    other => Err(format!("unexpected terminal environment reply: {other:?}")),
                }
            }
            "verify_remote_terminal_access" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let credential = args
                    .get("credential")
                    .or_else(|| args.get("password"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let unlock_desktop = args
                    .get("unlockDesktop")
                    .or_else(|| args.get("useSecurityPin"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let (verified, attempts_used, max_attempts, message) = self
                    .get_client(host_id)?
                    .verify_terminal_access(target_id, credential, unlock_desktop)
                    .await?;
                Ok(json!({
                    "target_id": target_id,
                    "verified": verified,
                    "attempts_used": attempts_used,
                    "max_attempts": max_attempts,
                    "message": message,
                }))
            }
            "open_remote_terminal_co_view" | "open_remote_local_terminal_co_view" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let term_id = args
                    .get("termId")
                    .and_then(Value::as_str)
                    .ok_or("missing termId")?;
                let detail = self
                    .get_client(host_id)?
                    .open_local_terminal_co_view(target_id, term_id)
                    .await?;
                Ok(json!(detail))
            }
            "list_remote_terminals" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let list = self.get_client(host_id)?.list_terminals(target_id).await?;
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "open_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let custom_title = args
                    .get("customTitle")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let shell = args.get("shell").and_then(Value::as_str).map(str::to_owned);
                let cols = (args.get("cols").and_then(Value::as_u64).unwrap_or(100) as u16)
                    .clamp(20, 400);
                let rows =
                    (args.get("rows").and_then(Value::as_u64).unwrap_or(30) as u16).clamp(6, 200);
                let cwd = args.get("cwd").and_then(Value::as_str).map(str::to_owned);
                let persistent = args
                    .get("persistent")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let (summary, term_num, hydrate_mode, payload) = self
                    .get_client(host_id)?
                    .open_terminal(
                        target_id,
                        custom_title,
                        shell,
                        cols,
                        rows,
                        cwd,
                        persistent,
                        false,
                    )
                    .await?;
                Ok(json!({
                    "summary": summary,
                    "term_num": term_num,
                    "hydrate_mode": hydrate_mode,
                    "payload_base64": base64_encode(&payload),
                }))
            }
            "attach_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let term_id = args
                    .get("termId")
                    .and_then(Value::as_str)
                    .ok_or("missing termId")?;
                let cols = (args.get("cols").and_then(Value::as_u64).unwrap_or(100) as u16)
                    .clamp(20, 400);
                let rows =
                    (args.get("rows").and_then(Value::as_u64).unwrap_or(30) as u16).clamp(6, 200);
                let known_offset = args.get("knownOffset").and_then(Value::as_u64);
                let (summary, term_num, hydrate_mode, payload) = self
                    .get_client(host_id)?
                    .attach_terminal(target_id, term_id, cols, rows, known_offset)
                    .await?;
                Ok(json!({
                    "summary": summary,
                    "term_num": term_num,
                    "hydrate_mode": hydrate_mode,
                    "payload_base64": base64_encode(&payload),
                }))
            }
            "detach_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let term_id = args
                    .get("termId")
                    .and_then(Value::as_str)
                    .ok_or("missing termId")?;
                let remaining = self
                    .get_client(host_id)?
                    .detach_terminal(target_id, term_id)
                    .await?;
                serde_json::to_value(remaining).map_err(|e| e.to_string())
            }
            "rename_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let term_id = args
                    .get("termId")
                    .and_then(Value::as_str)
                    .ok_or("missing termId")?;
                let custom_title = args
                    .get("customTitle")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let list = self
                    .get_client(host_id)?
                    .rename_terminal(target_id, term_id, custom_title)
                    .await?;
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "close_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let term_id = args
                    .get("termId")
                    .and_then(Value::as_str)
                    .ok_or("missing termId")?;
                let force = args
                    .get("forceKill")
                    .or_else(|| args.get("force"))
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let remaining = self
                    .get_client(host_id)?
                    .close_terminal(target_id, term_id, force)
                    .await?;
                serde_json::to_value(remaining).map_err(|e| e.to_string())
            }
            "poll_remote_terminal_output" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let term_num = args
                    .get("termNum")
                    .and_then(Value::as_u64)
                    .ok_or("missing termNum")? as u16;
                let (bytes, latest_offset, exit_info) =
                    self.get_client(host_id)?.drain_terminal_output(term_num);
                Ok(json!({
                    "data_base64": if bytes.is_empty() { String::new() } else { base64_encode(&bytes) },
                    "latest_offset": latest_offset,
                    "exit_code": exit_info.as_ref().and_then(|(c, _)| *c),
                    "exit_reason": exit_info.map(|(_, r)| r),
                }))
            }
            "write_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let term_num = args
                    .get("termNum")
                    .and_then(Value::as_u64)
                    .ok_or("missing termNum")? as u16;
                let cli = self.get_client(host_id)?;
                if let Some(b64) = args.get("dataBase64").and_then(Value::as_str) {
                    let raw =
                        base64_decode(b64).ok_or_else(|| "invalid base64 terminal input".to_owned())?;
                    if !raw.is_empty() {
                        cli.send_terminal_input(term_num, &raw)?;
                    }
                } else if let Some(txt) = args.get("text").and_then(Value::as_str)
                    && !txt.is_empty()
                {
                    cli.send_terminal_input(term_num, txt.as_bytes())?;
                }
                Ok(Value::Null)
            }
            "resize_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let term_num = args
                    .get("termNum")
                    .and_then(Value::as_u64)
                    .ok_or("missing termNum")? as u16;
                let cols = (args.get("cols").and_then(Value::as_u64).unwrap_or(100) as u16)
                    .clamp(20, 400);
                let rows =
                    (args.get("rows").and_then(Value::as_u64).unwrap_or(30) as u16).clamp(6, 200);
                let pixel_width = args.get("pixelWidth").and_then(Value::as_u64).unwrap_or(0) as u16;
                let pixel_height =
                    args.get("pixelHeight").and_then(Value::as_u64).unwrap_or(0) as u16;
                self.get_client(host_id)?.send_terminal_resize(
                    term_num,
                    cols,
                    rows,
                    pixel_width,
                    pixel_height,
                )?;
                Ok(Value::Null)
            }
            "signal_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let term_num = args
                    .get("termNum")
                    .and_then(Value::as_u64)
                    .ok_or("missing termNum")? as u16;
                let clean = args
                    .get("signal")
                    .and_then(Value::as_str)
                    .unwrap_or("sigint")
                    .trim()
                    .to_ascii_lowercase();
                let cli = self.get_client(host_id)?;
                if clean == "eof" || clean == "ctrl_d" {
                    cli.send_terminal_input(term_num, &[0x04])?;
                    return Ok(Value::Null);
                }
                if clean == "quit" || clean == "sigquit" {
                    cli.send_terminal_input(term_num, &[0x1c])?;
                    return Ok(Value::Null);
                }
                let sig = kuku_proto::TermSignalCode::from_name(&clean)
                    .ok_or_else(|| format!("unsupported terminal signal '{clean}'"))?;
                cli.send_terminal_signal(term_num, sig)?;
                Ok(Value::Null)
            }
            "exec_remote_command" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let command = args
                    .get("command")
                    .and_then(Value::as_str)
                    .ok_or("missing command")?;
                let shell = args.get("shell").and_then(Value::as_str).map(str::to_owned);
                let cwd = args.get("cwd").and_then(Value::as_str).map(str::to_owned);
                let timeout_ms = args.get("timeoutMs").and_then(Value::as_u64);
                let max_output_bytes = args
                    .get("maxOutputBytes")
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let out = self
                    .get_client(host_id)?
                    .exec_command(
                        target_id,
                        command,
                        shell,
                        cwd,
                        HashMap::new(),
                        timeout_ms,
                        max_output_bytes,
                        false,
                    )
                    .await?;
                serde_json::to_value(out).map_err(|e| e.to_string())
            }
            "get_remote_system_telemetry" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let telem = self
                    .get_client(host_id)?
                    .get_system_telemetry(target_id)
                    .await?;
                serde_json::to_value(telem).map_err(|e| e.to_string())
            }
            "bridge_remote_oauth_callback" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let callback_url = args
                    .get("callbackUrl")
                    .and_then(Value::as_str)
                    .ok_or("missing callbackUrl")?;
                let trimmed = callback_url.trim();
                let rest = trimmed
                    .strip_prefix("http://localhost:")
                    .or_else(|| trimmed.strip_prefix("http://127.0.0.1:"))
                    .ok_or_else(|| {
                        "callback URL must start with http://localhost:<port> or http://127.0.0.1:<port>"
                            .to_owned()
                    })?;
                let (port_str, path_and_query) = match rest.find('/') {
                    Some(idx) => (&rest[..idx], &rest[idx..]),
                    None => (rest, "/"),
                };
                let port: u16 = port_str
                    .parse()
                    .map_err(|_| "invalid loopback port in callback URL".to_owned())?;
                if port < 1024 {
                    return Err("privileged loopback port (< 1024) is forbidden".into());
                }
                let http_req = format!(
                    "GET {path_and_query} HTTP/1.1\r\nHost: localhost:{port}\r\nConnection: close\r\nUser-Agent: KuKuRemote-OAuthBridge/1.0\r\n\r\n"
                );
                let resp_bytes = self
                    .get_client(host_id)?
                    .forward_oauth_callback_once(target_id, port, http_req.as_bytes())
                    .await?;
                Ok(json!(String::from_utf8_lossy(&resp_bytes).into_owned()))
            }
            "paste_image_to_remote_terminal" => {
                let host_id = args
                    .get("hostId")
                    .and_then(Value::as_str)
                    .ok_or("missing hostId")?;
                let target_id = args
                    .get("targetId")
                    .and_then(Value::as_str)
                    .unwrap_or("display-0");
                let image_b64 = args
                    .get("imageBase64")
                    .and_then(Value::as_str)
                    .ok_or("missing imageBase64")?;
                let file_name = args.get("fileName").and_then(Value::as_str);
                let cli = self.get_client(host_id)?;
                let bytes = base64_decode(image_b64)
                    .ok_or_else(|| "invalid base64 image data".to_owned())?;
                if bytes.is_empty() || bytes.len() > 24 * 1024 * 1024 {
                    return Err("pasted image must be between 1 B and 24 MiB".into());
                }
                let ext = file_name
                    .and_then(|n| Path::new(n).extension().and_then(|e| e.to_str()))
                    .filter(|e| {
                        matches!(
                            e.to_ascii_lowercase().as_str(),
                            "png" | "jpg" | "jpeg" | "webp" | "gif"
                        )
                    })
                    .unwrap_or("png");
                let stamp = now_epoch_ms();
                let temp_dir = self.current_files_dir().join("staging").join("paste_tmp");
                let _ = fs::create_dir_all(&temp_dir);
                let local_tmp = temp_dir.join(format!("kuku-paste-{stamp}.{ext}"));
                fs::write(&local_tmp, &bytes)
                    .map_err(|e| format!("unable to stage pasted image: {e}"))?;
                let push_res = cli
                    .upload_and_push_file_to(
                        &local_tmp,
                        target_id,
                        Some("/Downloads/KuKuShare/.kuku-paste"),
                    )
                    .await;
                let _ = fs::remove_file(&local_tmp);
                let (remote_display_path, _) = push_res?;
                let resolved_path = if remote_display_path.starts_with("/Downloads/") {
                    if cli.host_platform.to_ascii_lowercase().contains("win") {
                        format!("%USERPROFILE%{}", remote_display_path.replace('/', "\\"))
                    } else {
                        format!("~{remote_display_path}")
                    }
                } else {
                    remote_display_path
                };
                Ok(json!(resolved_path))
            }

            // ================================================================
            // 7. Agent Host Security, Permissions, MCP & Native Device Helpers
            // ================================================================
            "get_agent_host_status" => {
                let mut val = self.agent_backend.status_view();
                let observed_country = kuku_remote::mobile_antifraud::observed_client_country();
                let ui_lang = load_ui_preferences(&self.current_files_dir()).language;
                let mobile_antifraud_required = self.node_kind() == RemoteNodeKind::HarmonyOsMobile
                    && kuku_remote::mobile_antifraud::requires_mobile_antifraud_quiz(
                        ui_lang.as_deref(),
                        observed_country.as_deref(),
                    );
                if let Some(obj) = val.as_object_mut() {
                    obj.insert(
                        "mobile_antifraud_required".to_owned(),
                        json!(mobile_antifraud_required),
                    );
                    if let Some(cc) = observed_country {
                        obj.insert("observed_client_country".to_owned(), json!(cc));
                    }
                }
                Ok(val)
            }
            "set_local_device_name" => {
                let raw_name = args.get("deviceName").and_then(Value::as_str);
                let hw_name = self
                    .meta
                    .read()
                    .map(|m| m.device_name.clone())
                    .unwrap_or_else(|_| "HarmonyOS Device".to_owned());
                let resolved = persist_device_name(&self.current_files_dir(), raw_name, &hw_name);
                self.agent_backend.set_host_name(resolved.clone());
                self.reconfigure_private_cloud_standby();
                #[cfg(feature = "cloud")]
                {
                    let pushed_in_place = self
                        .cloud_handle
                        .lock()
                        .ok()
                        .and_then(|g| {
                            g.as_ref().map(|h| {
                                h.push_live_registration(&resolved, None, None);
                            })
                        })
                        .is_some();
                    if !pushed_in_place {
                        self.respawn_cloud_mesh_if_signed_in();
                    }
                }
                #[cfg(not(feature = "cloud"))]
                let _ = resolved;
                Ok(self.agent_backend.status_view())
            }
            "stop_all_agent_sessions" => {
                let why = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("manual_emergency_stop");
                let status = self.agent_backend.emergency_stop(why);
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "stop_screen_capture" }),
                );
                self.reconfigure_private_cloud_standby();
                self.respawn_cloud_mesh_if_signed_in();
                Ok(status)
            }
            "disconnect_active_agent_sessions" => {
                let why = args
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("host_user_disconnect_session");
                Ok(self.agent_backend.disconnect_active_controllers(why))
            }
            "begin_mobile_host_antifraud_challenge" => {
                let locale = args
                    .get("locale")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let self_only = self.ohos_is_mobile_self_account_only_enforced();
                let snap = self.snapshot_account();
                let has_official_uid = snap.signed_in
                    && snap
                        .lease
                        .as_ref()
                        .map(|l| l.user_id.trim())
                        .is_some_and(|s| !s.is_empty() && !s.starts_with("private:"))
                    && snap
                        .access_token
                        .as_deref()
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty());
                if self_only && !has_official_uid {
                    return Err(
                        "MOBILE_HOST_ACCOUNT_REQUIRED: 为防范诈骗，手机端被控仅允许登录官方账号后本人自控，请先登录您的账号"
                            .into(),
                    );
                }
                let (state, view) = kuku_remote::mobile_antifraud::create_challenge(
                    "ohos",
                    locale.as_deref(),
                    self_only,
                );
                if let Ok(mut guard) = self.mobile_host_antifraud_challenge.lock() {
                    *guard = Some(state);
                }
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            "advance_mobile_host_antifraud_step" => {
                let challenge_id = args
                    .get("challengeId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let step = args.get("step").and_then(Value::as_u64).unwrap_or(0) as u8;
                let mut guard = self
                    .mobile_host_antifraud_challenge
                    .lock()
                    .map_err(|_| "MOBILE_ANTIFRAUD_CHALLENGE_EXPIRED: 反诈状态锁异常".to_owned())?;
                let res = kuku_remote::mobile_antifraud::advance_step(
                    &mut guard,
                    &challenge_id,
                    step,
                )?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "submit_mobile_host_antifraud_quiz" => {
                let challenge_id = args
                    .get("challengeId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let step = args.get("step").and_then(Value::as_u64).unwrap_or(0) as u8;
                let option_id = args
                    .get("optionId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let mut guard = self
                    .mobile_host_antifraud_challenge
                    .lock()
                    .map_err(|_| "MOBILE_ANTIFRAUD_CHALLENGE_EXPIRED: 反诈状态锁异常".to_owned())?;
                let res = kuku_remote::mobile_antifraud::submit_quiz(
                    &mut guard,
                    &challenge_id,
                    step,
                    &option_id,
                )?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "cancel_mobile_host_antifraud_challenge" => {
                if let Ok(mut guard) = self.mobile_host_antifraud_challenge.lock() {
                    *guard = None;
                }
                Ok(Value::Null)
            }
            "resume_agent_hosting" => {
                let snap = self.snapshot_account();
                let uid = snap
                    .lease
                    .as_ref()
                    .map(|l| l.user_id.clone())
                    .or(snap.user_id);
                if self.ohos_is_mobile_self_account_only_enforced() && uid.is_none() {
                    return Err(
                        "MOBILE_SELF_ACCOUNT_ONLY: 官方手机端仅支持登录酷酷账号后受控（禁止免登录或自建中继托管）"
                            .into(),
                    );
                }
                if self.node_kind() == RemoteNodeKind::HarmonyOsMobile {
                    let already_active = !self.agent_backend.is_shield_paused();
                    let auto_restore = args
                        .get("autoRestore")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let remember_hosting = self
                        .agent_backend
                        .status_view()
                        .get("remember_hosting_state")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    let already_acked = self
                        .agent_backend
                        .has_valid_mobile_antifraud_ack(
                            uid.as_deref(),
                            self.ohos_is_mobile_self_account_only_enforced(),
                        );
                    let auto_allowed = auto_restore
                        && remember_hosting
                        && (!self.ohos_is_mobile_self_account_only_enforced() || uid.is_some());
                    if !already_active && !auto_allowed && !already_acked {
                        let effective_locale = args
                            .get("locale")
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .map(str::to_owned)
                            .or_else(|| {
                                load_ui_preferences(&self.current_files_dir())
                                    .language
                                    .filter(|s| !s.trim().is_empty())
                            });
                        #[cfg(feature = "cloud")]
                        let observed_country = {
                            let cur = kuku_remote::mobile_antifraud::observed_client_country();
                            if !kuku_remote::mobile_antifraud::is_chinese_locale(
                                effective_locale.as_deref(),
                            ) && cur.is_none()
                            {
                                let cloud_url = self.active_cloud_url();
                                let _ = tokio::time::timeout(
                                    std::time::Duration::from_millis(2500),
                                    kuku_remote::refresh_network_profile_from_cloud(&cloud_url),
                                )
                                .await;
                                kuku_remote::mobile_antifraud::observed_client_country()
                            } else {
                                cur
                            }
                        };
                        #[cfg(not(feature = "cloud"))]
                        let observed_country =
                            kuku_remote::mobile_antifraud::observed_client_country();
                        let quiz_required =
                            kuku_remote::mobile_antifraud::requires_mobile_antifraud_quiz_enforced(
                                effective_locale.as_deref(),
                                observed_country.as_deref(),
                            );
                        if quiz_required {
                            let challenge_id = args
                                .get("antifraudChallengeId")
                                .and_then(Value::as_str);
                            let declaration = args
                                .get("antifraudDeclaration")
                                .and_then(Value::as_str);
                            let remember_ack = args
                                .get("rememberAntifraudAck")
                                .and_then(Value::as_bool)
                                .unwrap_or(true);
                            let mut guard = self
                                .mobile_host_antifraud_challenge
                                .lock()
                                .map_err(|_| {
                                    "MOBILE_ANTIFRAUD_CHALLENGE_EXPIRED: 反诈状态锁异常".to_owned()
                                })?;
                            kuku_remote::mobile_antifraud::verify_and_consume(
                                &mut guard,
                                challenge_id,
                                declaration,
                            )?;
                            if remember_ack {
                                self.agent_backend
                                    .record_mobile_antifraud_ack(uid.as_deref());
                            }
                        }
                    }
                }
                if let Some(u) = uid {
                    self.agent_backend.set_bound_user_id(Some(u));
                }
                let _port = self.agent_backend.start_hosting(DEFAULT_KRP_PORT)?;
                self.reconfigure_private_cloud_standby();
                self.respawn_cloud_mesh_if_signed_in();
                Ok(self.agent_backend.status_view())
            }
            "set_agent_host_preferences" => {
                let remember = args.get("rememberHostingState").and_then(Value::as_bool);
                let close_to_tray = args.get("closeToTray").and_then(Value::as_bool);
                let silent = args.get("silentAutostart").and_then(Value::as_bool);
                Ok(self
                    .agent_backend
                    .set_host_preferences(remember, close_to_tray, silent))
            }
            "set_agent_security_pin" => {
                let pin = args
                    .get("pin")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.agent_backend.set_security_pin(pin)
            }
            "set_agent_security_options" => {
                let dyn_tok = args.get("dynamicTokenEnabled").and_then(Value::as_bool);
                let manual_apr = args.get("manualApprovalEnabled").and_then(Value::as_bool);
                let req_same = args
                    .get("requireVerifyForSameAccount")
                    .and_then(Value::as_bool);
                Ok(self
                    .agent_backend
                    .set_security_options(dyn_tok, manual_apr, req_same))
            }
            "rotate_agent_dynamic_token" => Ok(self.agent_backend.rotate_dynamic_token()),
            "resolve_incoming_control_approval" | "resolve_manual_approval" => {
                let request_id = args
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let approved = args
                    .get("approved")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                Ok(self.agent_backend.resolve_manual_approval(request_id, approved))
            }
            "list_trusted_controllers" => {
                let list = self.agent_backend.list_trusted_controllers();
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "revoke_trusted_controller" => {
                let id_or_pubkey = args
                    .get("idOrPubkey")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let list = self.agent_backend.revoke_trusted_controller(id_or_pubkey);
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
            "clear_trusted_controllers" => {
                Ok(json!(self.agent_backend.clear_trusted_controllers()))
            }
            "list_security_audit_logs" => {
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(60) as usize;
                let logs = self.agent_backend.list_security_audit_logs(limit);
                serde_json::to_value(logs).map_err(|e| e.to_string())
            }
            "set_agent_terminal_and_mcp_options" => {
                let mcp_allowed = args.get("mcpAllowed").and_then(Value::as_bool);
                let file_read = args.get("mcpAllowFileRead").and_then(Value::as_bool);
                let file_write = args.get("mcpAllowFileWrite").and_then(Value::as_bool);
                let screen_cap = args.get("mcpAllowScreenCapture").and_then(Value::as_bool);
                let gui_input = args.get("mcpAllowGuiInput").and_then(Value::as_bool);
                Ok(self.agent_backend.set_terminal_and_mcp_options(
                    mcp_allowed,
                    file_read,
                    file_write,
                    screen_cap,
                    gui_input,
                ))
            }
            "get_mcp_gateway_status" => {
                let st = self.mcp().status(&self.current_files_dir());
                serde_json::to_value(st).map_err(|e| e.to_string())
            }
            "set_mcp_gateway_enabled" => {
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let st = self.mcp().set_enabled(enabled, &self.current_files_dir());
                serde_json::to_value(st).map_err(|e| e.to_string())
            }
            "set_mcp_allow_operate" => {
                let allow = args.get("allow").and_then(Value::as_bool).unwrap_or(true);
                let st = self
                    .mcp()
                    .set_allow_operate(allow, &self.current_files_dir());
                serde_json::to_value(st).map_err(|e| e.to_string())
            }
            "get_mcp_control_states" => Ok(Value::Array(self.mcp().control_states())),
            "set_mcp_human_pause" => {
                let host_id = args.get("hostId").and_then(Value::as_str).unwrap_or("");
                let paused = args
                    .get("paused")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let triad = self.mcp().set_human_pause(host_id, paused);
                serde_json::to_value(triad).map_err(|e| e.to_string())
            }
            "get_mcp_audit_recent" => {
                let limit = args.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
                Ok(Value::Array(read_mcp_audit_recent(
                    &self.current_files_dir(),
                    limit,
                )))
            }
            "get_desktop_permissions" => Ok(self.agent_backend.desktop_permission_status()),
            "request_desktop_permission" => {
                let kind = args.get("kind").and_then(Value::as_str).unwrap_or("screen");
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "request_permission", "kind": kind }),
                );
                Ok(self.agent_backend.desktop_permission_status())
            }
            "get_macos_prelogin_status" => Ok(json!({
                "supported": false,
                "service_installed": false,
                "filevault_active": false,
                "authrestart_supported": false,
            })),
            "install_macos_prelogin_service"
            | "uninstall_macos_prelogin_service"
            | "trigger_macos_filevault_authrestart" => {
                Err("macOS pre-login service is only available on macOS hosts".into())
            }
            "get_windows_prelogin_status" => Ok(json!({
                "supported": false,
                "service_installed": false,
                "service_running": false,
                "sas_enabled": false,
            })),
            "install_windows_prelogin_service" | "uninstall_windows_prelogin_service" => {
                Err("Windows pre-login service is only available on Windows hosts".into())
            }
            "request_mobile_screen_capture" => {
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "start_screen_capture" }),
                );
                Ok(json!({ "capturing": self.agent_backend.is_runtime_capture_ready() }))
            }
            "open_mobile_permission_wizard" => {
                let step = args
                    .get("step")
                    .and_then(Value::as_str)
                    .unwrap_or("autostart");
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "open_system_settings", "step": step }),
                );
                Ok(json!({ "opened": true }))
            }
            "set_mobile_system_bar_theme" => {
                let light = args.get("light").and_then(Value::as_bool).unwrap_or(false);
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "system_bar_theme", "light": light }),
                );
                Ok(Value::Null)
            }
            "set_mobile_screen_orientation" => {
                let raw = args
                    .get("orientation")
                    .and_then(Value::as_str)
                    .unwrap_or("auto")
                    .trim()
                    .to_ascii_lowercase();
                let orient = if raw.is_empty() {
                    "auto".to_owned()
                } else {
                    raw
                };
                let is_pc = self
                    .meta
                    .read()
                    .ok()
                    .map(|ctx| ctx.device_type.eq_ignore_ascii_case("2in1"))
                    .unwrap_or(false);
                if !is_pc {
                    self.events.emit(
                        "ohos-native-action",
                        json!({ "action": "screen_orientation", "orientation": orient }),
                    );
                }
                Ok(json!({
                    "supported": !is_pc,
                    "orientation": orient,
                }))
            }
            "set_mobile_immersive_system_bars" => {
                let immersive = args
                    .get("immersive")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let is_pc = self
                    .meta
                    .read()
                    .ok()
                    .map(|ctx| ctx.device_type.eq_ignore_ascii_case("2in1"))
                    .unwrap_or(false);
                if !is_pc {
                    self.events.emit(
                        "ohos-native-action",
                        json!({ "action": "immersive_bars", "immersive": immersive }),
                    );
                }
                Ok(json!({
                    "supported": !is_pc,
                    "immersive": immersive,
                }))
            }
            "check_mobile_biometric" => Ok(json!(false)),
            "authenticate_mobile_biometric" => Ok(json!(false)),
            "ensure_mobile_camera_permission" => {
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "ensure_camera_permission" }),
                );
                Ok(json!(true))
            }
            "sync_local_clipboard_cache" => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                self.agent_backend.sync_local_clipboard(text);
                Ok(Value::Null)
            }
            "note_local_clipboard_updated" => {
                let ts = args.get("updatedAtMs").and_then(Value::as_u64).unwrap_or(0);
                self.agent_backend.note_local_clipboard_updated(ts);
                Ok(Value::Null)
            }
            "read_local_clipboard_text" => Ok(json!(self.agent_backend.read_local_clipboard())),
            "read_local_clipboard_bundle" => {
                let (text, seq, updated_at_ms) = self.agent_backend.read_local_clipboard_snapshot();
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let age_ms = (updated_at_ms > 0).then(|| now_ms.saturating_sub(updated_at_ms));
                let kind = if text.is_empty() { "empty" } else { "text" };
                Ok(json!({
                    "kind": kind,
                    "text": text,
                    "files": [],
                    "seq": seq,
                    "updated_at_ms": updated_at_ms,
                    "age_ms": age_ms,
                }))
            }
            "write_local_clipboard_text" => {
                let text = args.get("text").and_then(Value::as_str).unwrap_or("");
                self.agent_backend.sync_local_clipboard(text);
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "clipboard_write", "text": text }),
                );
                Ok(Value::Null)
            }
            "set_mobile_keep_screen_awake" => {
                let enabled = args
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "keep_screen_on", "enabled": enabled }),
                );
                Ok(Value::Null)
            }
            "trigger_mobile_haptic" => {
                let kind = args
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("light");
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "vibrate", "kind": kind }),
                );
                Ok(Value::Null)
            }
            "decode_qr_rgba_frame" => Ok(Value::Null),
            "set_android_auto_pip_state" => Ok(json!(false)),
            "enter_android_pip_mode" => Ok(json!({
                "entered": false,
                "permission_required": false,
                "supported": false,
            })),

            // ================================================================
            // 8. Changelogs, Announcements, Feedback, Diagnostics & Store OTA
            // ================================================================
            "fetch_app_changelogs"
            | "fetch_official_announcements"
            | "fetch_public_announcements"
            | "list_cloud_official_keymap_plans"
            | "list_cloud_user_keymap_plans"
                if !kuku_remote::CLOUD_ENABLED =>
            {
                let _ = args;
                Ok(json!([]))
            }
            "submit_app_feedback"
            | "lookup_app_feedback_tickets"
            | "followup_app_feedback"
            | "get_cloud_keymap_plan_content"
            | "upsert_cloud_user_keymap_plan"
            | "delete_cloud_user_keymap_plan"
            | "create_cloud_keymap_share_code"
            | "import_cloud_keymap_share_code"
                if !kuku_remote::CLOUD_ENABLED =>
            {
                let _ = args;
                Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
            }
            #[cfg(feature = "cloud")]
            "fetch_app_changelogs" => {
                let items = CloudClient::new(&self.active_cloud_url())
                    .fetch_public_changelogs("kuku-remote")
                    .await?;
                serde_json::to_value(items).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "list_cloud_official_keymap_plans" => {
                let category = args.get("category").and_then(Value::as_str);
                let target_os = args
                    .get("targetOs")
                    .or_else(|| args.get("target_os"))
                    .and_then(Value::as_str);
                let query = args.get("query").and_then(Value::as_str);
                let items = CloudClient::new(&self.active_cloud_url())
                    .list_official_keymap_plans(category, target_os, query)
                    .await?;
                serde_json::to_value(items).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "list_cloud_user_keymap_plans" => {
                let tok = self
                    .account
                    .read()
                    .ok()
                    .and_then(|a| a.access_token.clone())
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| "unauthorized".to_owned())?;
                let items = CloudClient::new(&self.active_cloud_url())
                    .list_user_keymap_plans(&tok)
                    .await?;
                serde_json::to_value(items).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "get_cloud_keymap_plan_content" => {
                let plan_id = args
                    .get("planId")
                    .or_else(|| args.get("plan_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let tok = self
                    .account
                    .read()
                    .ok()
                    .and_then(|a| a.access_token.clone())
                    .filter(|t| !t.trim().is_empty());
                let detail = CloudClient::new(&self.active_cloud_url())
                    .get_keymap_plan_content(plan_id, tok.as_deref())
                    .await?;
                serde_json::to_value(detail).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "upsert_cloud_user_keymap_plan" => {
                let tok = self
                    .account
                    .read()
                    .ok()
                    .and_then(|a| a.access_token.clone())
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| "unauthorized".to_owned())?;
                let payload: kuku_proto::cloud::CloudKeymapPlanUpsertRequest =
                    serde_json::from_value(args.get("payload").cloned().unwrap_or(args))
                        .map_err(|e| format!("invalid keymap payload: {e}"))?;
                let detail = CloudClient::new(&self.active_cloud_url())
                    .upsert_user_keymap_plan(&tok, &payload)
                    .await?;
                serde_json::to_value(detail).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "delete_cloud_user_keymap_plan" => {
                let tok = self
                    .account
                    .read()
                    .ok()
                    .and_then(|a| a.access_token.clone())
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| "unauthorized".to_owned())?;
                let plan_id = args
                    .get("planId")
                    .or_else(|| args.get("plan_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                CloudClient::new(&self.active_cloud_url())
                    .delete_user_keymap_plan(&tok, plan_id)
                    .await?;
                Ok(Value::Null)
            }
            #[cfg(feature = "cloud")]
            "create_cloud_keymap_share_code" => {
                let tok = self
                    .account
                    .read()
                    .ok()
                    .and_then(|a| a.access_token.clone())
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| "unauthorized".to_owned())?;
                let payload: kuku_proto::cloud::CloudKeymapShareRequest =
                    serde_json::from_value(args.get("payload").cloned().unwrap_or(args))
                        .map_err(|e| format!("invalid keymap share payload: {e}"))?;
                let resp = CloudClient::new(&self.active_cloud_url())
                    .create_keymap_share_code(&tok, &payload)
                    .await?;
                serde_json::to_value(resp).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "import_cloud_keymap_share_code" => {
                let share_code = args
                    .get("shareCode")
                    .or_else(|| args.get("share_code"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let resp = CloudClient::new(&self.active_cloud_url())
                    .import_keymap_by_share_code(share_code)
                    .await?;
                serde_json::to_value(resp).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "fetch_official_announcements" | "fetch_public_announcements" => {
                let items = CloudClient::new(&self.active_cloud_url())
                    .fetch_public_announcements("kuku-remote")
                    .await?;
                serde_json::to_value(items).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "submit_app_feedback" => {
                let payload: kuku_proto::CloudFeedbackSubmitRequest = serde_json::from_value(
                    args.get("payload").cloned().unwrap_or(args),
                )
                .map_err(|e| format!("invalid feedback payload: {e}"))?;
                let tok = self.snapshot_account().access_token;
                let effective_tok = if payload.bind_account == Some(false) {
                    None
                } else {
                    tok.as_deref()
                };
                let res = CloudClient::new(&self.active_cloud_url())
                    .submit_feedback(effective_tok, &payload)
                    .await?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "lookup_app_feedback_tickets" => {
                let tickets: Vec<kuku_proto::CloudFeedbackLookupTicket> = serde_json::from_value(
                    args.get("tickets").cloned().unwrap_or_else(|| json!([])),
                )
                .map_err(|e| format!("invalid feedback tickets: {e}"))?;
                let tok = self.snapshot_account().access_token;
                let res = CloudClient::new(&self.active_cloud_url())
                    .lookup_feedback_tickets(tok.as_deref(), tickets, None)
                    .await?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "followup_app_feedback" => {
                let feedback_id = args
                    .get("feedbackId")
                    .or_else(|| args.get("feedback_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned();
                if feedback_id.is_empty() {
                    return Err("feedbackId is required".into());
                }
                let payload: kuku_proto::CloudFeedbackFollowUpRequest = serde_json::from_value(
                    args.get("payload").cloned().unwrap_or_else(|| json!({})),
                )
                .map_err(|e| format!("invalid feedback followup payload: {e}"))?;
                let tok = self.snapshot_account().access_token;
                let res = CloudClient::new(&self.active_cloud_url())
                    .submit_feedback_followup(tok.as_deref(), &feedback_id, &payload)
                    .await?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "get_diagnostic_log_snapshot" => {
                let max_lines = args
                    .get("maxLines")
                    .and_then(Value::as_u64)
                    .unwrap_or(250) as usize;
                let warn_only = args
                    .get("warnOnly")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let snap = kuku_proto::get_diagnostic_log_snapshot(max_lines, warn_only, true);
                serde_json::to_value(snap).map_err(|e| e.to_string())
            }
            "record_diagnostic_event" => {
                let level = args
                    .get("level")
                    .and_then(Value::as_str)
                    .unwrap_or("info");
                let category = args
                    .get("category")
                    .and_then(Value::as_str)
                    .unwrap_or("frontend");
                let message = args.get("message").and_then(Value::as_str).unwrap_or("");
                kuku_proto::record_diag(kuku_proto::DiagLevel::parse_str(level), category, message);
                Ok(Value::Null)
            }
            "clear_diagnostic_logs" => {
                kuku_proto::clear_diagnostic_logs();
                Ok(Value::Null)
            }
            "get_pending_crash_report" => {
                let rep = kuku_proto::load_pending_crash_report(None, &self.current_files_dir());
                serde_json::to_value(rep).map_err(|e| e.to_string())
            }
            "submit_anonymous_crash_report" if !kuku_remote::CLOUD_ENABLED => {
                let _ = args;
                Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
            }
            #[cfg(feature = "cloud")]
            "submit_anonymous_crash_report" => {
                let report_id = args.get("reportId").and_then(Value::as_str).unwrap_or("");
                let consented_fields: Vec<String> = serde_json::from_value(
                    args.get("consentedFields")
                        .cloned()
                        .unwrap_or_else(|| json!([])),
                )
                .unwrap_or_default();
                let user_note = args
                    .get("userNote")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let dir = self.current_files_dir();
                let pending = kuku_proto::load_pending_crash_report(None, &dir)
                    .filter(|r| r.report_id == report_id || report_id.is_empty())
                    .ok_or_else(|| "ERR_CRASH_REPORT_NOT_FOUND".to_owned())?;
                let req = kuku_proto::AnonymousCrashReportRequest {
                    product: pending.product.clone(),
                    app_version: pending.app_version.clone(),
                    crash_kind: pending.crash_kind.clone(),
                    signal_or_code: pending.signal_or_code.clone(),
                    error_summary: pending.error_summary.clone(),
                    location: pending.location.clone(),
                    backtrace: pending.backtrace_scrubbed.clone(),
                    uptime_secs: pending.uptime_secs,
                    occurred_at_ms: pending.occurred_at_ms,
                    consented_fields,
                    environment: Some(pending.env_preview.clone()),
                    breadcrumbs: pending.breadcrumbs_scrubbed.clone(),
                    user_note,
                };
                let res = CloudClient::new(kuku_proto::DEFAULT_CRASH_REPORT_API_ORIGIN)
                    .submit_anonymous_crash_report(req)
                    .await?;
                let p_override = pending.pending_file_path.as_deref().map(PathBuf::from);
                kuku_proto::remove_pending_crash_report(
                    &pending.report_id,
                    &dir,
                    p_override.as_deref(),
                );
                serde_json::to_value(res).map_err(|e| e.to_string())
            }
            "dismiss_pending_crash_report" => {
                let report_id = args.get("reportId").and_then(Value::as_str).unwrap_or("");
                let dir = self.current_files_dir();
                let pending_path = kuku_proto::load_pending_crash_report(None, &dir)
                    .and_then(|r| r.pending_file_path.map(PathBuf::from));
                kuku_proto::remove_pending_crash_report(report_id, &dir, pending_path.as_deref());
                Ok(Value::Null)
            }
            "record_frontend_fatal_error" => {
                let error_summary = args
                    .get("errorSummary")
                    .and_then(Value::as_str)
                    .unwrap_or("unhandled_frontend_error");
                let backtrace = args.get("backtrace").and_then(Value::as_str);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Error,
                    "webview.fatal",
                    error_summary,
                );
                let rep = kuku_proto::record_component_crash(
                    &self.current_files_dir(),
                    "kuku-remote",
                    &kuku_proto::app_display_version(),
                    "webview_fatal",
                    Some("unhandled_frontend_error"),
                    error_summary,
                    backtrace,
                );
                if let Some(ref r) = rep
                    && let Ok(val) = serde_json::to_value(r)
                {
                    self.events.emit("kuku-crash-detected", val);
                }
                serde_json::to_value(rep).map_err(|e| e.to_string())
            }
            "get_ui_preferences" => {
                let prefs = load_ui_preferences(&self.current_files_dir());
                serde_json::to_value(prefs).map_err(|e| e.to_string())
            }
            "sync_ui_preferences" => {
                let language = args.get("language").and_then(Value::as_str);
                let theme = args.get("theme").and_then(Value::as_str);
                let prefer_official = args
                    .get("preferOfficialRelayOnly")
                    .or_else(|| args.get("prefer_official_relay_only"))
                    .and_then(Value::as_bool);
                let keep_conn = args
                    .get("keepConnectionOnStageExit")
                    .or_else(|| args.get("keep_connection_on_stage_exit"))
                    .and_then(Value::as_bool);
                let auto_pip = args
                    .get("mobileAutoPipOnBackground")
                    .or_else(|| args.get("mobile_auto_pip_on_background"))
                    .and_then(Value::as_bool);
                let pref_sh_id = args
                    .get("preferredSelfHostedRelayId")
                    .or_else(|| args.get("preferred_self_hosted_relay_id"))
                    .and_then(Value::as_str);
                let relay_sync_en = args
                    .get("relaySyncEnabled")
                    .or_else(|| args.get("relay_sync_enabled"))
                    .and_then(Value::as_bool);
                let relay_sync_keys = args
                    .get("relaySyncIncludeKeys")
                    .or_else(|| args.get("relay_sync_include_keys"))
                    .and_then(Value::as_bool);
                let direct_enc = args
                    .get("directEncryptionMode")
                    .or_else(|| args.get("direct_encryption_mode"))
                    .and_then(Value::as_str);
                let allow_wan_unenc = args
                    .get("allowWanP2pUnencrypted")
                    .or_else(|| args.get("allow_wan_p2p_unencrypted"))
                    .and_then(Value::as_bool);
                let host_min_direct_enc = args
                    .get("hostMinDirectEncryptionMode")
                    .or_else(|| args.get("host_min_direct_encryption_mode"))
                    .and_then(Value::as_str);
                let saved = save_ui_preferences(
                    &self.current_files_dir(),
                    language,
                    theme,
                    prefer_official,
                    keep_conn,
                    auto_pip,
                    pref_sh_id,
                    relay_sync_en,
                    relay_sync_keys,
                    direct_enc,
                    allow_wan_unenc,
                    host_min_direct_enc,
                );
                if pref_sh_id.is_some() || prefer_official.is_some() {
                    self.reconfigure_private_cloud_standby();
                }
                if let Ok(val) = serde_json::to_value(&saved) {
                    self.events.emit("kuku-ui-preferences-updated", val.clone());
                    return Ok(val);
                }
                serde_json::to_value(saved).map_err(|e| e.to_string())
            }
            "get_dynamic_network_profile" => {
                serde_json::to_value(kuku_remote::active_network_profile())
                    .map_err(|e| e.to_string())
            }
            "get_local_network_profile_override" => {
                serde_json::to_value(kuku_remote::net_profile::get_local_network_profile_override())
                    .map_err(|e| e.to_string())
            }
            "set_local_network_profile_override" => {
                let lan_auto_bitrate_kbps = args
                    .get("lanAutoBitrateKbps")
                    .or_else(|| args.get("lan_auto_bitrate_kbps"))
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let wan_p2p_auto_bitrate_kbps = args
                    .get("wanP2pAutoBitrateKbps")
                    .or_else(|| args.get("wan_p2p_auto_bitrate_kbps"))
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let relay_auto_bitrate_kbps = args
                    .get("relayAutoBitrateKbps")
                    .or_else(|| args.get("relay_auto_bitrate_kbps"))
                    .and_then(Value::as_u64)
                    .map(|v| v as u32);
                let prof = kuku_remote::net_profile::set_local_network_profile_override(
                    kuku_remote::LocalNetworkProfileOverride {
                        lan_auto_bitrate_kbps,
                        wan_p2p_auto_bitrate_kbps,
                        relay_auto_bitrate_kbps,
                    },
                );
                serde_json::to_value(prof).map_err(|e| e.to_string())
            }
            "sync_dynamic_network_profile" => {
                #[cfg(feature = "cloud")]
                let prof =
                    kuku_remote::refresh_network_profile_from_cloud(&self.active_cloud_url())
                        .await?;
                #[cfg(not(feature = "cloud"))]
                let prof = kuku_remote::active_network_profile();
                serde_json::to_value(prof).map_err(|e| e.to_string())
            }
            "check_app_update" | "download_and_install_app_update"
                if !kuku_remote::CLOUD_ENABLED =>
            {
                let _ = args;
                Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
            }
            #[cfg(feature = "cloud")]
            "check_app_update" => {
                let base = self.official_update_cloud_url();
                let native_ver = kuku_proto::native_build_version();
                let effective_ver = kuku_proto::app_display_version();
                let platform = self.os_platform_tag();
                // HarmonyOS NEXT AppGallery single-package policy (`com.kukuvm.remote.hm`):
                // `allow_split_ota = false` guarantees zero dynamic bundle sideloading.
                let view = CloudClient::new(&base)
                    .check_smart_app_update(
                        "kuku-remote",
                        &platform,
                        &native_ver,
                        &effective_ver,
                        kuku_proto::KUKU_REMOTE_IPC_ABI,
                        false,
                    )
                    .await?;
                if let Ok(mut guard) = self.cached_update_check.write() {
                    *guard = Some((base, effective_ver, view.clone(), Instant::now()));
                }
                serde_json::to_value(view).map_err(|e| e.to_string())
            }
            #[cfg(feature = "cloud")]
            "download_and_install_app_update" => {
                let base = self.official_update_cloud_url();
                let native_ver = kuku_proto::native_build_version();
                let effective_ver = kuku_proto::app_display_version();
                let platform = self.os_platform_tag();
                let cached = self.cached_update_check.read().ok().and_then(|g| {
                    let (ref c_base, ref c_ver, ref view, ts) = *g.as_ref()?;
                    (c_base == &base
                        && c_ver == &effective_ver
                        && view.has_update
                        && ts.elapsed() < Duration::from_secs(90))
                    .then(|| view.clone())
                });
                let info = match cached {
                    Some(v) => v,
                    None => {
                        CloudClient::new(&base)
                            .check_smart_app_update(
                                "kuku-remote",
                                &platform,
                                &native_ver,
                                &effective_ver,
                                kuku_proto::KUKU_REMOTE_IPC_ABI,
                                false,
                            )
                            .await?
                    }
                };
                let url = info.download_url.trim();
                if url.is_empty() {
                    return Err("请前往华为应用市场检查并更新 KuKu远程".into());
                }
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "open_external_url", "url": url }),
                );
                Ok(json!(format!("external:{url}")))
            }
            "open_external_url" => {
                let clean = args
                    .get("url")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                if !clean.starts_with("https://") && !clean.starts_with("http://") {
                    return Err("仅支持打开 http/https 链接".into());
                }
                self.events.emit(
                    "ohos-native-action",
                    json!({ "action": "open_external_url", "url": clean }),
                );
                Ok(Value::Null)
            }
            "get_hot_ui_boot_descriptor" => {
                let ver = kuku_proto::native_build_version();
                Ok(json!({
                    "active": false,
                    "version": ver,
                    "nativeVersion": ver,
                    "baseUrl": "",
                    "entryJs": "",
                    "cssFiles": [],
                }))
            }
            "confirm_hot_ui_healthy" => Ok(Value::Null),
            "report_hot_ui_boot_failure" => {
                let ver = args.get("version").and_then(Value::as_str).unwrap_or("");
                let reason = args.get("reason").and_then(Value::as_str).unwrap_or("");
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "ohos.hot_ui",
                    &format!("ignored hot_ui boot failure on single-package ohos ({ver}): {reason}"),
                );
                Ok(Value::Null)
            }

            other => Err(format!("OHOS_CMD_UNIMPLEMENTED: {other}")),
        }
    }

    fn persist_harmonyos_shortcut(&self, req: &RemoteShortcutRequest) -> (Value, String) {
        let want = kuku_remote::shortcut::build_harmonyos_want_json(req);
        let want_str = want.to_string();
        let scheme_url = req.launch_uri.to_scheme_url();
        let aumid = format!(
            "com.kukuvm.remote.hm.{}.{}.{}",
            kuku_remote::shortcut::sanitize_id_slug(&req.launch_uri.host),
            kuku_remote::shortcut::sanitize_id_slug(&req.launch_uri.target),
            kuku_remote::shortcut::sanitize_id_slug(&req.launch_uri.package_name),
        );
        let artifact = json!({
            "platform": "harmonyos",
            "path": want_str,
            "launch_url": scheme_url,
            "app_user_model_id": aumid,
            "app_name": req.app_name,
        });
        let dir = self.current_files_dir();
        let _ = fs::create_dir_all(&dir);
        let sc_path = dir.join("saved_shortcuts.json");
        let mut saved: Vec<Value> = fs::read_to_string(&sc_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        saved.retain(|v| {
            v.get("app_user_model_id").and_then(Value::as_str) != Some(aumid.as_str())
        });
        saved.push(artifact.clone());
        if let Ok(raw) = serde_json::to_string_pretty(&saved) {
            let _ = fs::write(&sc_path, raw);
        }
        (artifact, want_str)
    }

    async fn ensure_remote_app_ready_flow(
        &self,
        launch: RemoteAppLaunchUri,
    ) -> Result<ConnectedHostView, String> {
        let existing = self.get_client(&launch.host).ok();
        let client = match existing {
            Some(c) if c.is_connected() => c,
            _ => {
                let bookmark = self.bookmarks.read().ok().and_then(|list| {
                    list.iter().find(|b| b.host_id == launch.host).cloned()
                });
                let snap = self.snapshot_account();
                let uid_opt = snap
                    .lease
                    .as_ref()
                    .map(|l| l.user_id.clone())
                    .or(snap.user_id);
                let addr_opt = launch
                    .addr
                    .clone()
                    .or_else(|| bookmark.as_ref().map(|b| b.addr.clone()))
                    .filter(|s| s.contains(':'));
                let pin = bookmark.and_then(|b| b.security_pin);
                let client_name = self.current_device_name();
                let os_tag = self.os_platform_tag();

                let mut direct_conn = None;
                if let Some(ref addr) = addr_opt
                    && let Ok(Ok(c)) = tokio::time::timeout(
                        Duration::from_millis(800),
                        KrpRemoteClient::connect_with_account(
                            addr,
                            &client_name,
                            &os_tag,
                            pin.clone(),
                            snap.access_token.clone(),
                            uid_opt.clone(),
                        ),
                    )
                    .await
                {
                    direct_conn = Some(c);
                }

                #[cfg(feature = "cloud")]
                let connected = if let Some(c) = direct_conn {
                    c
                } else if let (Some(url), Some(tok)) = (
                    snap.cloud_url.filter(|s| !s.trim().is_empty()),
                    snap.access_token.filter(|s| !s.trim().is_empty()),
                ) {
                    let cloud = CloudClient::new(&url);
                    let nodes = cloud.list_nodes(&tok).await?;
                    let node = nodes
                        .into_iter()
                        .find(|n| n.device_id == launch.host || n.display_name == launch.host)
                        .ok_or_else(|| {
                            format!(
                                "host '{}' is unreachable directly and not found under your KuKu account mesh",
                                launch.host
                            )
                        })?;
                    let first_sh = self.resolve_preferred_self_hosted_relay(None);
                    let (c, _) = smart_connect_mesh_node(
                        Some(&cloud),
                        Some(&tok),
                        uid_opt.as_deref(),
                        &self.current_device_id(),
                        &client_name,
                        &os_tag,
                        &node,
                        pin,
                        first_sh.as_ref(),
                        None,
                    )
                    .await?;
                    c
                } else {
                    let fallback_addr = addr_opt.unwrap_or_else(|| launch.host.clone());
                    KrpRemoteClient::connect_with_account(
                        &fallback_addr,
                        &client_name,
                        &os_tag,
                        pin,
                        None,
                        uid_opt,
                    )
                    .await?
                };
                #[cfg(not(feature = "cloud"))]
                let connected = if let Some(c) = direct_conn {
                    c
                } else {
                    let fallback_addr = addr_opt.unwrap_or_else(|| launch.host.clone());
                    KrpRemoteClient::connect_with_account(
                        &fallback_addr,
                        &client_name,
                        &os_tag,
                        pin,
                        None,
                        uid_opt,
                    )
                    .await?
                };

                if let Ok(mut map) = self.clients.lock() {
                    map.insert(connected.host_id.clone(), Arc::clone(&connected));
                }
                connected
            }
        };

        client
            .ensure_app_ready(
                &launch.target,
                &launch.package_name,
                launch.orientation.clone(),
            )
            .await?;
        Ok(to_connected_host_view(&client))
    }

    fn ensure_not_circular_control_target(
        &self,
        target_id_or_code: &str,
    ) -> Result<(), String> {
        if let Some(sess) = self
            .agent_backend
            .is_active_controller_device_id(target_id_or_code)
        {
            let name = {
                let trimmed = sess.client_name.trim();
                if trimmed.is_empty() {
                    sess.client_device_id
                        .as_deref()
                        .unwrap_or(target_id_or_code.trim())
                } else {
                    trimmed
                }
            };
            return Err(format!(
                "circular_control_forbidden: 不能反向控制当前正在控制本机的设备（{name}）"
            ));
        }
        Ok(())
    }

    async fn connect_peer_id_flow(
        &self,
        raw_peer_id: &str,
        security_pin: Option<String>,
    ) -> Result<ConnectedHostView, String> {
        let raw_trimmed = raw_peer_id.trim();
        let clean_code = kuku_proto::normalize_peer_code(raw_trimmed);
        if clean_code.is_empty() && raw_trimmed.is_empty() {
            return Err("请输入远端设备识别码".into());
        }
        let self_dev_id = self.current_device_id();
        if clean_code == kuku_proto::derive_peer_code(&self_dev_id) || raw_trimmed == self_dev_id {
            return Err(
                "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into(),
            );
        }
        self.ensure_not_circular_control_target(raw_trimmed)?;
        if !clean_code.is_empty() {
            self.ensure_not_circular_control_target(&clean_code)?;
        }

        let lock_key = if clean_code.is_empty() {
            raw_trimmed
        } else {
            clean_code.as_str()
        };
        let conn_lock = self.connect_lock_for(&format!("peer:{lock_key}"));
        let _conn_guard = conn_lock.lock().await;

        if security_pin.is_none()
            && let Ok(map) = self.clients.lock()
            && let Some(c) = map.values().find(|c| {
                c.is_connected()
                    && ((!clean_code.is_empty()
                        && kuku_proto::derive_peer_code(&c.host_id) == clean_code)
                        || c.host_id == raw_trimmed
                        || c.host_id == clean_code)
            })
        {
            return Ok(to_connected_host_view(c));
        }

        let client_name = self.current_device_name();
        let os_tag = self.os_platform_tag();
        let active_sh_opt = self.resolve_preferred_self_hosted_relay(None);
        let snap = self.snapshot_account();
        let self_uid_opt = snap
            .lease
            .as_ref()
            .map(|l| l.user_id.clone())
            .or(snap.user_id);

        #[cfg(feature = "cloud")]
        if let (Some(c_url), Some(c_tok)) = (
            snap.cloud_url.filter(|s| !s.trim().is_empty()),
            snap.access_token.filter(|s| !s.trim().is_empty()),
        ) {
            let cloud_client = CloudClient::new(&c_url);
            if let Ok(mut matched) = cloud_client.resolve_mesh_peer(&c_tok, lock_key).await {
                if matched.lan_addrs.is_empty() {
                    let lan_peers = scan_lan_peers(DEFAULT_DISCOVERY_UDP_PORT, 260).await;
                    for p in lan_peers {
                        if p.beacon.host_id == matched.device_id {
                            matched.lan_addrs.push(p.addr);
                        }
                    }
                }
                let chosen_sh = if is_mobile_mesh_target(&matched) {
                    None
                } else {
                    active_sh_opt.clone()
                };
                let (cli, transport_kind) = smart_connect_mesh_node(
                    Some(&cloud_client),
                    Some(&c_tok),
                    self_uid_opt.as_deref(),
                    &self_dev_id,
                    &client_name,
                    &os_tag,
                    &matched,
                    security_pin,
                    chosen_sh.as_ref(),
                    None,
                )
                .await?;
                if cli.host_id == self_dev_id {
                    cli.disconnect();
                    return Err(
                        "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）"
                            .into(),
                    );
                }
                if let Err(err) = self.ensure_not_circular_control_target(&cli.host_id) {
                    cli.disconnect();
                    return Err(err);
                }
                let mut view = to_connected_host_view(&cli);
                view.transport_kind = transport_kind;
                self.hot_swap_connected_client(&cli).await;
                return Ok(view);
            } else if active_sh_opt.is_none() {
                let lan_peers = scan_lan_peers(DEFAULT_DISCOVERY_UDP_PORT, 500).await;
                if let Some(p) = lan_peers.into_iter().find(|p| {
                    (!clean_code.is_empty()
                        && kuku_proto::derive_peer_code(&p.beacon.host_id) == clean_code)
                        || p.beacon.host_id == raw_trimmed
                }) {
                    let cli = KrpRemoteClient::connect_with_account(
                        &p.addr,
                        &client_name,
                        &os_tag,
                        security_pin,
                        Some(c_tok),
                        self_uid_opt,
                    )
                    .await?;
                    let mut view = to_connected_host_view(&cli);
                    view.transport_kind = TransportPathKind::DirectP2p;
                    self.hot_swap_connected_client(&cli).await;
                    return Ok(view);
                }
                return Err(
                    "未找到该识别码对应的在线设备（请确认对方已开启允许本机被控，且识别码输入无误）"
                        .into(),
                );
            }
        }
        #[cfg(not(feature = "cloud"))]
        let _ = &self_uid_opt;

        let Some(cfg) = active_sh_opt else {
            let lan_peers = scan_lan_peers(DEFAULT_DISCOVERY_UDP_PORT, 600).await;
            if let Some(p) = lan_peers.into_iter().find(|p| {
                (!clean_code.is_empty()
                    && kuku_proto::derive_peer_code(&p.beacon.host_id) == clean_code)
                    || p.beacon.host_id == raw_trimmed
            }) {
                let cli = KrpRemoteClient::connect_with_account(
                    &p.addr,
                    &client_name,
                    &os_tag,
                    security_pin,
                    None,
                    None,
                )
                .await?;
                let mut view = to_connected_host_view(&cli);
                view.transport_kind = TransportPathKind::DirectP2p;
                self.hot_swap_connected_client(&cli).await;
                return Ok(view);
            }
            return Err("请先登录酷酷账号（走官方节点），或在局域网内输入 IP:Port / 配置自建中继节点".into());
        };

        let room_key = if clean_code.is_empty() {
            raw_trimmed.to_owned()
        } else {
            clean_code.clone()
        };
        let (cli, transport_kind) = smart_connect_self_hosted_peer_with_mode(
            &cfg.ws_url,
            &room_key,
            cfg.access_token.as_deref(),
            cfg.server_pubkey_hex.as_deref(),
            cfg.connection_mode.as_deref(),
            &self_dev_id,
            &client_name,
            &os_tag,
            security_pin,
        )
        .await?;
        if cli.host_id == self_dev_id {
            cli.disconnect();
            return Err(
                "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into(),
            );
        }
        if let Err(err) = self.ensure_not_circular_control_target(&cli.host_id) {
            cli.disconnect();
            return Err(err);
        }
        let mut view = to_connected_host_view(&cli);
        view.transport_kind = transport_kind;
        self.hot_swap_connected_client(&cli).await;
        Ok(view)
    }

    async fn try_silent_upgrade_flow(
        &self,
        clean_hid: &str,
        security_pin: Option<String>,
        force_safe_relay: bool,
        nic_changed: bool,
    ) -> Result<Option<ConnectedHostView>, String> {
        if force_safe_relay
            || kuku_remote::p2p_config::active_connection_route_mode()
                == kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay
            || kuku_remote::active_network_profile().force_relay_only
            || clean_hid.is_empty()
            || clean_hid == self.current_device_id()
        {
            return Ok(None);
        }
        let host_conn_lock = self.connect_lock_for(clean_hid);
        let Ok(_host_guard) = host_conn_lock.try_lock() else {
            return Ok(None);
        };
        let upgrade_lock = self.connect_lock_for(&format!("silent_upgrade:{clean_hid}"));
        let Ok(_guard) = upgrade_lock.try_lock() else {
            return Ok(None);
        };

        let existing = self
            .clients
            .lock()
            .ok()
            .and_then(|m| m.get(clean_hid).cloned());
        let Some(existing) = existing.filter(|c| c.is_connected()) else {
            return Ok(None);
        };

        // Immediately clear exponential backoff and flush stale STUN preflight endpoints ONLY when
        // physical/virtual NICs actually changed (`nicChanged == true`). Never wipe STUN preflight
        // cache on routine background ticks!
        if nic_changed {
            self.reset_silent_upgrade_backoff(clean_hid);
            invalidate_udp_preflight_cache();
        }

        let pin_opt = security_pin.or_else(|| {
            self.bookmarks.read().ok().and_then(|bms| {
                bms.iter()
                    .find(|b| b.host_id == clean_hid)
                    .and_then(|b| b.security_pin.clone())
            })
        });

        let snap = self.snapshot_account();
        let dir = self.current_files_dir();
        let active_sh = self.resolve_preferred_self_hosted_relay(None);
        let effective_uid = snap
            .lease
            .as_ref()
            .map(|l| l.user_id.clone())
            .or(snap.user_id);
        let client_name = self.current_device_name();
        let os_tag = self.os_platform_tag();

        if existing.transport_kind == TransportPathKind::DirectP2p {
            if is_private_lan_endpoint_str(&existing.addr) {
                if !existing.is_udp_active() || nic_changed {
                    self.try_throttled_udp_rebind(clean_hid, &existing, nic_changed);
                }
                return Ok(None);
            }
            if nic_changed
                && let Some(lan_addr) =
                    kuku_remote::discovery::probe_lan_peer_instant(clean_hid, &[], 180).await
                && let Ok(Ok(lan_client)) = tokio::time::timeout(
                    Duration::from_millis(650),
                    KrpRemoteClient::connect_with_account(
                        &lan_addr,
                        &client_name,
                        &os_tag,
                        pin_opt,
                        snap.access_token.clone(),
                        effective_uid,
                    ),
                )
                .await
            {
                if lan_client.host_id == clean_hid {
                    lan_client.clone_stream_state_from(&existing).await;
                    let mut view = to_connected_host_view(&lan_client);
                    view.transport_kind = TransportPathKind::DirectP2p;
                    let mut swapped = false;
                    if let Ok(mut map) = self.clients.lock()
                        && map
                            .get(clean_hid)
                            .is_some_and(|cur| Arc::ptr_eq(cur, &existing) && cur.is_connected())
                    {
                        map.insert(clean_hid.to_owned(), Arc::clone(&lan_client));
                        swapped = true;
                    }
                    if swapped {
                        self.reset_silent_upgrade_backoff(clean_hid);
                        let prev_kind = existing.transport_kind;
                        existing.disconnect();
                        self.events.emit(
                            "remote-hosts-transport-updated",
                            json!({
                                "host_id": lan_client.host_id,
                                "transport_kind": lan_client.transport_kind,
                                "is_lan": view.is_lan,
                                "direct_network": view.direct_network,
                                "addr": lan_client.addr,
                                "promoted_from": prev_kind,
                            }),
                        );
                        return Ok(Some(view));
                    }
                }
                lan_client.disconnect();
            }
            if !existing.is_udp_active() || nic_changed {
                self.try_throttled_udp_rebind(clean_hid, &existing, nic_changed);
            }
            return Ok(None);
        }

        // Case B: Currently on Official Cloud Relay or Self-Hosted Relay -> enforce per-`host_id`
        // exponential backoff (`8s -> 20s -> 45s -> 120s -> 300s`) on routine ticks!
        let now = Instant::now();
        if !nic_changed && !self.is_silent_upgrade_probe_allowed(clean_hid, now) {
            if !existing.is_udp_active() {
                self.try_throttled_udp_rebind(clean_hid, &existing, false);
            }
            return Ok(None);
        }

        #[cfg(feature = "cloud")]
        let cloud_client = snap
            .cloud_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(CloudClient::new);
        #[cfg(feature = "cloud")]
        let probe_node = {
            let mut found = None;
            if let (Some(cc), Some(tok)) = (
                cloud_client.as_ref(),
                snap.access_token.as_deref().filter(|s| !s.trim().is_empty()),
            ) && let Ok(Ok(nodes)) =
                tokio::time::timeout(Duration::from_millis(1800), cc.list_nodes(tok)).await
            {
                found = nodes.into_iter().find(|n| n.device_id == clean_hid);
            }
            found.unwrap_or_else(|| MeshNodeSummary {
                device_id: clean_hid.to_owned(),
                user_id: effective_uid.clone().unwrap_or_default(),
                display_name: existing.host_name.clone(),
                os_platform: existing.host_platform.clone(),
                node_kind: RemoteNodeKind::WindowsDesktop,
                apk_flavor: None,
                public_key_hex: existing.host_identity_pubkey_hex.clone(),
                online: true,
                krp_port: DEFAULT_KRP_PORT,
                lan_addrs: Vec::new(),
                wan_addrs: Vec::new(),
                wol_enabled: false,
                wol_macs: Vec::new(),
                wol_broadcast_addrs: Vec::new(),
                requires_pin: pin_opt.is_some(),
                targets: existing.cached_targets(),
                last_seen_ms: 0,
                ext: kuku_proto::KrpExtBag::new(),
            })
        };
        #[cfg(not(feature = "cloud"))]
        let probe_node = MeshNodeSummary {
            device_id: clean_hid.to_owned(),
            user_id: effective_uid.clone().unwrap_or_default(),
            display_name: existing.host_name.clone(),
            os_platform: existing.host_platform.clone(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: existing.host_identity_pubkey_hex.clone(),
            online: true,
            krp_port: DEFAULT_KRP_PORT,
            lan_addrs: Vec::new(),
            wan_addrs: Vec::new(),
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: pin_opt.is_some(),
            targets: existing.cached_targets(),
            last_seen_ms: 0,
            ext: kuku_proto::KrpExtBag::new(),
        };

        let active_sh_id = (existing.transport_kind == TransportPathKind::SelfHostedRelay)
            .then(|| {
                let relays = load_self_hosted_relays(&dir);
                kuku_remote::cloud::match_self_hosted_relay_id_by_addr(
                    &relays,
                    active_sh.as_ref(),
                    &existing.addr,
                )
            })
            .flatten();
        let sh_for_punch = self
            .resolve_preferred_self_hosted_relay(active_sh_id.as_deref())
            .or(active_sh);
        if sh_for_punch.as_ref().is_some_and(|sh| {
            sh.connection_mode
                .as_deref()
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("relay_only"))
        }) {
            return Ok(None);
        }

        #[cfg(feature = "cloud")]
        let direct_probe_res = probe_direct_p2p_only_with_self_hosted(
            cloud_client.as_ref(),
            snap.access_token.as_deref(),
            effective_uid.as_deref(),
            &self.current_device_id(),
            &client_name,
            &os_tag,
            &probe_node,
            pin_opt,
            sh_for_punch.as_ref(),
        )
        .await;
        #[cfg(not(feature = "cloud"))]
        let direct_probe_res = probe_direct_p2p_local(
            effective_uid.as_deref(),
            &self.current_device_id(),
            &client_name,
            &os_tag,
            &probe_node,
            pin_opt,
            sh_for_punch.as_ref(),
        )
        .await;
        let Ok(direct_client) = direct_probe_res
        else {
            self.record_silent_upgrade_failure(clean_hid, Instant::now());
            if !existing.is_udp_active() || nic_changed {
                self.try_throttled_udp_rebind(clean_hid, &existing, nic_changed);
            }
            return Ok(None);
        };

        if direct_client.host_id != clean_hid {
            self.record_silent_upgrade_failure(clean_hid, Instant::now());
            direct_client.disconnect();
            return Ok(None);
        }

        let relay_rtt = {
            let r = existing.live_rtt_ms();
            (r > 0).then_some(r)
        };
        let mut direct_rtt = {
            let r = direct_client.live_rtt_ms();
            (r > 0).then_some(r)
        };
        let prev_is_relay = !matches!(existing.transport_kind, TransportPathKind::DirectP2p);
        if prev_is_relay
            && !kuku_remote::cloud::should_accept_silent_p2p_upgrade(
                existing.transport_kind,
                relay_rtt,
                direct_rtt,
            )
        {
            // Cold `handshake_rtt_ms` immediately after `smart_connect` includes E2EE/Hello/Welcome
            // + NAT punch wakeup. Measure one steady-state WS Ping/Pong RTT before rejecting P2P.
            direct_rtt = direct_client
                .probe_steady_rtt_ms(Duration::from_millis(400))
                .await;
        }
        if !kuku_remote::cloud::should_accept_silent_p2p_upgrade(
            existing.transport_kind,
            relay_rtt,
            direct_rtt,
        ) {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "net.p2p",
                &format!(
                    "silent_upgrade rejected due to degraded P2P RTT target={clean_hid} prev_kind={:?} relay_rtt={:?}ms direct_rtt={:?}ms",
                    existing.transport_kind, relay_rtt, direct_rtt
                ),
            );
            self.record_silent_upgrade_failure(clean_hid, Instant::now());
            direct_client.disconnect();
            return Ok(None);
        }

        let require_initial_frame =
            existing.is_stream_subscribed() || existing.frames.has_decodable_initial_frame();
        // Pre-subscribe stream & warm first IDR keyframe BEFORE cutting over (`0ms` viewer drop)!
        direct_client.clone_stream_state_from(&existing).await;
        if require_initial_frame
            && !direct_client
                .wait_for_initial_video_frame(Duration::from_millis(950))
                .await
        {
            self.record_silent_upgrade_failure(clean_hid, Instant::now());
            direct_client.disconnect();
            return Ok(None);
        }
        let mut view = to_connected_host_view(&direct_client);
        view.transport_kind = TransportPathKind::DirectP2p;

        let mut swapped = false;
        if let Ok(mut map) = self.clients.lock()
            && map
                .get(clean_hid)
                .is_some_and(|cur| Arc::ptr_eq(cur, &existing) && cur.is_connected())
        {
            map.insert(clean_hid.to_owned(), Arc::clone(&direct_client));
            swapped = true;
        }
        if swapped {
            self.reset_silent_upgrade_backoff(clean_hid);
            let prev_kind = existing.transport_kind;
            existing.disconnect();
            self.events.emit(
                "remote-hosts-transport-updated",
                json!({
                    "host_id": direct_client.host_id,
                    "transport_kind": direct_client.transport_kind,
                    "is_lan": view.is_lan,
                    "direct_network": view.direct_network,
                    "addr": direct_client.addr,
                    "promoted_from": prev_kind,
                }),
            );
            Ok(Some(view))
        } else {
            direct_client.disconnect();
            Ok(None)
        }
    }

    fn get_client(&self, host_id: &str) -> Result<Arc<KrpRemoteClient>, String> {
        let mut guard = self
            .clients
            .lock()
            .map_err(|_| "clients lock poisoned".to_owned())?;
        let Some(cli) = guard.get(host_id).cloned() else {
            return Err(format!("host '{host_id}' is not connected"));
        };
        if !cli.is_connected() {
            guard.remove(host_id);
            return Err(format!("host '{host_id}' disconnected"));
        }
        Ok(cli)
    }
}

// ============================================================================
// Exported C ABI for `libkuku_ohos_ndk.so` (`kuku-remote/ohos/entry/src/main/cpp/`)
// ============================================================================

/// Bitflags for `kuku_ohos_push_captured_encoded_frame(..., flags)`.
pub const OHOS_FRAME_FLAG_KEYFRAME: u32 = 1 << 0;
pub const OHOS_FRAME_FLAG_HEVC: u32 = 1 << 1;
pub const OHOS_FRAME_FLAG_CODEC_CONFIG: u32 = 1 << 2;

/// Pushes an encoded H.264/HEVC Annex-B frame (or `CODEC_DATA` parameter-set buffer) captured by
/// `OH_AVScreenCapture` + `OH_VideoEncoder` (`H3`) into the global `OhosAgentHostBackend` ring buffer.
///
/// # Safety
/// `data` must point to `len` valid readable bytes for the duration of this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn kuku_ohos_push_captured_encoded_frame(
    data: *const u8,
    len: usize,
    width: u32,
    height: u32,
    rotation_deg: u16,
    flags: u32,
) -> u32 {
    if data.is_null() || len == 0 || len > 16 * 1024 * 1024 {
        return 0;
    }
    let slice = unsafe { std::slice::from_raw_parts(data, len) };
    let keyframe = (flags & OHOS_FRAME_FLAG_KEYFRAME) != 0;
    let is_hevc = (flags & OHOS_FRAME_FLAG_HEVC) != 0;
    let is_codec_cfg = (flags & OHOS_FRAME_FLAG_CODEC_CONFIG) != 0;
    let backend = global_ohos_runtime().agent_backend().clone();
    if is_codec_cfg && !keyframe {
        backend.cache_codec_config(slice, is_hevc);
        return backend
            .latest_frame_seq("")
            .unwrap_or(0);
    }
    backend.push_encoded_frame(
        slice.to_vec(),
        width,
        height,
        rotation_deg,
        keyframe,
        is_hevc,
    )
}

/// Updates live OpenHarmony NDK screen-capture (`H3`) and `2in1` input-injection (`H4`) capability flags.
#[unsafe(no_mangle)]
pub extern "C" fn kuku_ohos_update_native_capabilities(
    screen_capture_supported: i32,
    screen_capture_active: i32,
    input_injection_authorized: i32,
    width: u32,
    height: u32,
    refresh_hz: u32,
) {
    let sup = (screen_capture_supported >= 0).then_some(screen_capture_supported > 0);
    let act = (screen_capture_active >= 0).then_some(screen_capture_active > 0);
    let inp = (input_injection_authorized >= 0).then_some(input_injection_authorized > 0);
    let w = (width > 0).then_some(width);
    let h = (height > 0).then_some(height);
    let hz = (refresh_hz > 0).then_some(refresh_hz);
    global_ohos_runtime()
        .agent_backend()
        .update_native_capabilities(sup, act, inp, w, h, hz);
}

/// Registers (or clears) the `H4` `libohinput.so` global input injector callback for HarmonyOS PC (`2in1`).
#[unsafe(no_mangle)]
pub extern "C" fn kuku_ohos_register_input_injector(cb: Option<OhosInputInjectFn>) {
    global_ohos_runtime()
        .agent_backend()
        .register_input_injector(cb);
}

/// Registers (or clears) the `H3` `OH_VideoEncoder` IDR keyframe requester callback.
#[unsafe(no_mangle)]
pub extern "C" fn kuku_ohos_set_keyframe_requester(cb: Option<OhosRequestKeyframeFn>) {
    global_ohos_runtime()
        .agent_backend()
        .register_keyframe_requester(cb);
}

// ============================================================================
// Raw OpenHarmony Node-API (`libace_napi.z.so`) Async Bridge (`target_env = "ohos"`)
// ============================================================================

#[cfg(target_env = "ohos")]
mod ohos_napi {
    use super::*;
    use std::ffi::{c_char, c_int, c_void};
    use std::ptr;

    type NapiEnv = *mut c_void;
    type NapiValue = *mut c_void;
    type NapiCallbackInfo = *mut c_void;
    type NapiDeferred = *mut c_void;
    type NapiThreadsafeFunction = *mut c_void;
    type NapiCallback = unsafe extern "C" fn(NapiEnv, NapiCallbackInfo) -> NapiValue;

    const NAPI_OK: c_int = 0;
    const NAPI_AUTO_LENGTH: usize = usize::MAX;
    const NAPI_DEFAULT: u32 = 0;
    const NAPI_TSFN_NONBLOCKING: c_int = 0;
    const NAPI_TSFN_RELEASE: c_int = 0;

    #[repr(C)]
    struct NapiPropertyDescriptor {
        utf8name: *const c_char,
        name: NapiValue,
        method: Option<NapiCallback>,
        getter: Option<NapiCallback>,
        setter: Option<NapiCallback>,
        value: NapiValue,
        attributes: u32,
        data: *mut c_void,
    }

    #[repr(C)]
    struct NapiModule {
        nm_version: c_int,
        nm_flags: u32,
        nm_filename: *const c_char,
        nm_register_func: unsafe extern "C" fn(NapiEnv, NapiValue) -> NapiValue,
        nm_modname: *const c_char,
        nm_priv: *mut c_void,
        reserved: [*mut c_void; 4],
    }

    unsafe impl Sync for NapiModule {}

    #[link(name = "ace_napi.z")]
    unsafe extern "C" {
        fn napi_module_register(mod_ptr: *mut NapiModule);
        fn napi_define_properties(
            env: NapiEnv,
            object: NapiValue,
            property_count: usize,
            properties: *const NapiPropertyDescriptor,
        ) -> c_int;
        fn napi_get_cb_info(
            env: NapiEnv,
            cbinfo: NapiCallbackInfo,
            argc: *mut usize,
            argv: *mut NapiValue,
            this_arg: *mut NapiValue,
            data: *mut *mut c_void,
        ) -> c_int;
        fn napi_get_undefined(env: NapiEnv, result: *mut NapiValue) -> c_int;
        fn napi_call_function(
            env: NapiEnv,
            recv: NapiValue,
            func: NapiValue,
            argc: usize,
            argv: *const NapiValue,
            result: *mut NapiValue,
        ) -> c_int;
        fn napi_get_value_string_utf8(
            env: NapiEnv,
            value: NapiValue,
            buf: *mut c_char,
            bufsize: usize,
            result: *mut usize,
        ) -> c_int;
        fn napi_create_string_utf8(
            env: NapiEnv,
            str_ptr: *const c_char,
            length: usize,
            result: *mut NapiValue,
        ) -> c_int;
        fn napi_create_error(
            env: NapiEnv,
            code: NapiValue,
            msg: NapiValue,
            result: *mut NapiValue,
        ) -> c_int;
        fn napi_create_promise(
            env: NapiEnv,
            deferred: *mut NapiDeferred,
            promise: *mut NapiValue,
        ) -> c_int;
        fn napi_resolve_deferred(
            env: NapiEnv,
            deferred: NapiDeferred,
            resolution: NapiValue,
        ) -> c_int;
        fn napi_reject_deferred(
            env: NapiEnv,
            deferred: NapiDeferred,
            rejection: NapiValue,
        ) -> c_int;
        fn napi_create_threadsafe_function(
            env: NapiEnv,
            func: NapiValue,
            async_resource: NapiValue,
            async_resource_name: NapiValue,
            max_queue_size: usize,
            initial_thread_count: usize,
            thread_finalize_data: *mut c_void,
            thread_finalize_cb: Option<unsafe extern "C" fn(NapiEnv, *mut c_void, *mut c_void)>,
            context: *mut c_void,
            call_js_cb: unsafe extern "C" fn(NapiEnv, NapiValue, *mut c_void, *mut c_void),
            result: *mut NapiThreadsafeFunction,
        ) -> c_int;
        fn napi_call_threadsafe_function(
            func: NapiThreadsafeFunction,
            data: *mut c_void,
            is_blocking: c_int,
        ) -> c_int;
        fn napi_release_threadsafe_function(func: NapiThreadsafeFunction, mode: c_int) -> c_int;
    }

    struct AsyncCompletion {
        deferred: NapiDeferred,
        outcome: Result<String, String>,
    }

    struct HostEventPush {
        event: String,
        payload_json: String,
    }

    /// RAII guard ensuring `napi_release_threadsafe_function` is always called when `OhosEventSink`
    /// replaces or clears its listener (`kukuCore.onEvent(null)` or page remount).
    struct EventTsfnGuard(usize);

    impl Drop for EventTsfnGuard {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = napi_release_threadsafe_function(
                        self.0 as NapiThreadsafeFunction,
                        NAPI_TSFN_RELEASE,
                    );
                }
            }
        }
    }

    unsafe fn read_utf8_arg(env: NapiEnv, val: NapiValue) -> String {
        let mut len = 0usize;
        if unsafe { napi_get_value_string_utf8(env, val, ptr::null_mut(), 0, &mut len) } != NAPI_OK
        {
            return String::new();
        }
        let mut buf = vec![0u8; len + 1];
        let mut written = 0usize;
        if unsafe {
            napi_get_value_string_utf8(
                env,
                val,
                buf.as_mut_ptr() as *mut c_char,
                buf.len(),
                &mut written,
            )
        } != NAPI_OK
        {
            return String::new();
        }
        buf.truncate(written);
        String::from_utf8_lossy(&buf).into_owned()
    }

    unsafe extern "C" fn complete_promise_on_js_thread(
        env: NapiEnv,
        _js_cb: NapiValue,
        _context: *mut c_void,
        data: *mut c_void,
    ) {
        if data.is_null() || env.is_null() {
            return;
        }
        let boxed = unsafe { Box::from_raw(data as *mut AsyncCompletion) };
        match boxed.outcome {
            Ok(json_str) => {
                let mut js_str: NapiValue = ptr::null_mut();
                let _ = unsafe {
                    napi_create_string_utf8(
                        env,
                        json_str.as_ptr() as *const c_char,
                        json_str.len(),
                        &mut js_str,
                    )
                };
                let _ = unsafe { napi_resolve_deferred(env, boxed.deferred, js_str) };
            }
            Err(err_msg) => {
                let mut msg_val: NapiValue = ptr::null_mut();
                let _ = unsafe {
                    napi_create_string_utf8(
                        env,
                        err_msg.as_ptr() as *const c_char,
                        err_msg.len(),
                        &mut msg_val,
                    )
                };
                let mut err_obj: NapiValue = ptr::null_mut();
                if unsafe { napi_create_error(env, ptr::null_mut(), msg_val, &mut err_obj) }
                    == NAPI_OK
                {
                    let _ = unsafe { napi_reject_deferred(env, boxed.deferred, err_obj) };
                } else {
                    let _ = unsafe { napi_reject_deferred(env, boxed.deferred, msg_val) };
                }
            }
        }
    }

    unsafe extern "C" fn deliver_event_on_js_thread(
        env: NapiEnv,
        js_cb: NapiValue,
        _context: *mut c_void,
        data: *mut c_void,
    ) {
        if data.is_null() {
            return;
        }
        let boxed = unsafe { Box::from_raw(data as *mut HostEventPush) };
        if env.is_null() || js_cb.is_null() {
            return;
        }
        let mut undef: NapiValue = ptr::null_mut();
        let mut ev_val: NapiValue = ptr::null_mut();
        let mut payload_val: NapiValue = ptr::null_mut();
        let mut out_val: NapiValue = ptr::null_mut();
        let _ = unsafe { napi_get_undefined(env, &mut undef) };
        let _ = unsafe {
            napi_create_string_utf8(
                env,
                boxed.event.as_ptr() as *const c_char,
                boxed.event.len(),
                &mut ev_val,
            )
        };
        let _ = unsafe {
            napi_create_string_utf8(
                env,
                boxed.payload_json.as_ptr() as *const c_char,
                boxed.payload_json.len(),
                &mut payload_val,
            )
        };
        let argv = [ev_val, payload_val];
        let _ = unsafe { napi_call_function(env, undef, js_cb, 2, argv.as_ptr(), &mut out_val) };
    }

    unsafe extern "C" fn js_invoke(env: NapiEnv, info: NapiCallbackInfo) -> NapiValue {
        let mut argc = 2usize;
        let mut argv: [NapiValue; 2] = [ptr::null_mut(), ptr::null_mut()];
        let _ = unsafe {
            napi_get_cb_info(
                env,
                info,
                &mut argc,
                argv.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        let cmd = if argc >= 1 {
            unsafe { read_utf8_arg(env, argv[0]) }
        } else {
            String::new()
        };
        let args_json = if argc >= 2 {
            unsafe { read_utf8_arg(env, argv[1]) }
        } else {
            "{}".to_owned()
        };

        let mut deferred: NapiDeferred = ptr::null_mut();
        let mut promise: NapiValue = ptr::null_mut();
        if unsafe { napi_create_promise(env, &mut deferred, &mut promise) } != NAPI_OK {
            return ptr::null_mut();
        }

        let res_name = b"kuku_ohos_invoke\0";
        let mut res_name_val: NapiValue = ptr::null_mut();
        let _ = unsafe {
            napi_create_string_utf8(
                env,
                res_name.as_ptr() as *const c_char,
                NAPI_AUTO_LENGTH,
                &mut res_name_val,
            )
        };

        let mut tsfn: NapiThreadsafeFunction = ptr::null_mut();
        if unsafe {
            napi_create_threadsafe_function(
                env,
                ptr::null_mut(),
                ptr::null_mut(),
                res_name_val,
                0,
                1,
                ptr::null_mut(),
                None,
                ptr::null_mut(),
                complete_promise_on_js_thread,
                &mut tsfn,
            )
        } != NAPI_OK
        {
            return promise;
        }

        let deferred_addr = deferred as usize;
        let tsfn_addr = tsfn as usize;
        let runtime = global_ohos_runtime();
        runtime.tokio_handle().spawn(async move {
            let outcome = runtime.dispatch_command_json(&cmd, &args_json).await;
            let completion = Box::new(AsyncCompletion {
                deferred: deferred_addr as NapiDeferred,
                outcome,
            });
            unsafe {
                let f = tsfn_addr as NapiThreadsafeFunction;
                let raw_completion = Box::into_raw(completion);
                if napi_call_threadsafe_function(
                    f,
                    raw_completion as *mut c_void,
                    NAPI_TSFN_NONBLOCKING,
                ) != NAPI_OK
                {
                    let _ = Box::from_raw(raw_completion);
                }
                let _ = napi_release_threadsafe_function(f, NAPI_TSFN_RELEASE);
            }
        });

        promise
    }

    unsafe extern "C" fn js_on_event(env: NapiEnv, info: NapiCallbackInfo) -> NapiValue {
        let mut argc = 1usize;
        let mut argv: [NapiValue; 1] = [ptr::null_mut()];
        let _ = unsafe {
            napi_get_cb_info(
                env,
                info,
                &mut argc,
                argv.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
            )
        };
        let mut undef: NapiValue = ptr::null_mut();
        let _ = unsafe { napi_get_undefined(env, &mut undef) };
        if argc < 1 || argv[0].is_null() {
            global_ohos_runtime().events().set_listener(None);
            return undef;
        }

        let res_name = b"kuku_ohos_event\0";
        let mut res_name_val: NapiValue = ptr::null_mut();
        let _ = unsafe {
            napi_create_string_utf8(
                env,
                res_name.as_ptr() as *const c_char,
                NAPI_AUTO_LENGTH,
                &mut res_name_val,
            )
        };
        let mut tsfn: NapiThreadsafeFunction = ptr::null_mut();
        if unsafe {
            napi_create_threadsafe_function(
                env,
                argv[0],
                ptr::null_mut(),
                res_name_val,
                128,
                1,
                ptr::null_mut(),
                None,
                ptr::null_mut(),
                deliver_event_on_js_thread,
                &mut tsfn,
            )
        } != NAPI_OK
        {
            return undef;
        }

        let tsfn_guard = EventTsfnGuard(tsfn as usize);
        global_ohos_runtime()
            .events()
            .set_listener(Some(Arc::new(move |env_msg| {
                let payload_json =
                    serde_json::to_string(&env_msg.payload).unwrap_or_else(|_| "null".to_owned());
                let boxed = Box::new(HostEventPush {
                    event: env_msg.event.clone(),
                    payload_json,
                });
                unsafe {
                    let raw_push = Box::into_raw(boxed);
                    if napi_call_threadsafe_function(
                        tsfn_guard.0 as NapiThreadsafeFunction,
                        raw_push as *mut c_void,
                        NAPI_TSFN_NONBLOCKING,
                    ) != NAPI_OK
                    {
                        let _ = Box::from_raw(raw_push);
                    }
                }
            })));
        undef
    }

    unsafe extern "C" fn register_exports(env: NapiEnv, exports: NapiValue) -> NapiValue {
        let desc = [
            NapiPropertyDescriptor {
                utf8name: c"invoke".as_ptr(),
                name: ptr::null_mut(),
                method: Some(js_invoke),
                getter: None,
                setter: None,
                value: ptr::null_mut(),
                attributes: NAPI_DEFAULT,
                data: ptr::null_mut(),
            },
            NapiPropertyDescriptor {
                utf8name: c"onEvent".as_ptr(),
                name: ptr::null_mut(),
                method: Some(js_on_event),
                getter: None,
                setter: None,
                value: ptr::null_mut(),
                attributes: NAPI_DEFAULT,
                data: ptr::null_mut(),
            },
        ];
        let _ = unsafe { napi_define_properties(env, exports, desc.len(), desc.as_ptr()) };
        exports
    }

    static mut OHOS_MODULE: NapiModule = NapiModule {
        nm_version: 1,
        nm_flags: 0,
        nm_filename: c"libkuku_remote_ohos.so".as_ptr(),
        nm_register_func: register_exports,
        nm_modname: c"kuku_remote_ohos".as_ptr(),
        nm_priv: ptr::null_mut(),
        reserved: [ptr::null_mut(); 4],
    };

    unsafe extern "C" fn init_kuku_ohos_napi_module() {
        unsafe {
            napi_module_register(&raw mut OHOS_MODULE);
        }
    }

    #[used]
    #[unsafe(link_section = ".init_array")]
    static INIT_ARRAY_ENTRY: unsafe extern "C" fn() = init_kuku_ohos_napi_module;
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_backend::{
        OHOS_INPUT_KIND_KEY, OHOS_INPUT_KIND_MOUSE, OhosInjectedInputEvent,
    };
    use kuku_proto::TargetCapabilities;
    use tokio::sync::watch;

    struct MockRemoteDesktopBackend {
        staging: PathBuf,
        received_inputs: Arc<Mutex<Vec<kuku_proto::KrpInputPacket>>>,
    }

    impl RemoteHostBackend for MockRemoteDesktopBackend {
        fn host_identity(&self) -> (String, String, String) {
            (
                "mock-win-01".to_owned(),
                "Studio Workstation".to_owned(),
                "windows".to_owned(),
            )
        }
        fn requires_pin(&self) -> bool {
            true
        }
        fn verify_pin(&self, pin: Option<&str>) -> bool {
            pin == Some("246810")
        }
        fn verify_pin_channel_bound(&self, transcript_id: &[u8; 32], proof: &str) -> Option<bool> {
            Some(kuku_remote::verify_exact_pin_channel_binding(
                transcript_id,
                proof,
                "246810",
            ))
        }
        fn staging_dir(&self) -> PathBuf {
            self.staging.clone()
        }
        fn list_targets(&self) -> Vec<RemoteTargetSummary> {
            vec![RemoteTargetSummary {
                id: "display-0".to_owned(),
                name: "Primary 4K".to_owned(),
                status: "online".to_owned(),
                resolution: (2560, 1440),
                refresh_rate: 120,
                android_api: None,
                capabilities: TargetCapabilities::for_harmonyos_desktop(1, 120, true),
                battery_percent: None,
            }]
        }
        fn start_target(&self, _target_id: &str) -> Result<(), String> {
            Ok(())
        }
        fn stop_target(&self, _target_id: &str) -> Result<(), String> {
            Ok(())
        }
        fn clone_target(
            &self,
            _target_id: &str,
            _new_name: Option<&str>,
        ) -> Result<String, String> {
            Err("unsupported".into())
        }
        fn list_apps(&self, _target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
            Ok(Vec::new())
        }
        fn launch_app(
            &self,
            _target_id: &str,
            _package_name: &str,
            _auto_start: bool,
            _orientation: Option<&str>,
        ) -> Result<String, String> {
            Ok("ok".into())
        }
        fn install_staged_package(
            &self,
            _target_id: &str,
            _package_path: &Path,
            _auto_launch: bool,
        ) -> Result<(Option<String>, String), String> {
            Err("unsupported".into())
        }
        fn latest_frame_seq(&self, _target_id: &str) -> Option<u32> {
            Some(1)
        }
        fn latest_rgba_frame(
            &self,
            _target_id: &str,
        ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
            Some((4, 4, 1, 0, Arc::new(vec![0u8; 64])))
        }
        fn dispatch_input(
            &self,
            _target_id: &str,
            packet: kuku_proto::KrpInputPacket,
        ) -> Result<(), String> {
            if let Ok(mut g) = self.received_inputs.lock() {
                g.push(packet);
            }
            Ok(())
        }
    }

    #[test]
    fn ohos_runtime_initializes_loopback_ws_and_adapts_phone_vs_2in1_capabilities() {
        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let runtime = OhosRemoteRuntime::new(OhosHostMetadata {
            files_dir: tmp.clone(),
            device_type: "phone".to_owned(),
            device_name: "Mate 70 Pro".to_owned(),
            os_full_name: "HarmonyOS 6.0".to_owned(),
        })
        .expect("init ohos runtime");

        let port = runtime.ensure_frame_ws_port();
        assert!(port > 0, "loopback frame_ws server must bind an ephemeral port");

        runtime.rt.block_on(async {
            // 1. Phone mode: controller enabled, agent target disabled until explicit screen capture grant
            let flavor_raw = runtime
                .dispatch_command_json("get_build_flavor_info", "{}")
                .await
                .unwrap();
            let flavor: Value = serde_json::from_str(&flavor_raw).unwrap();
            assert_eq!(flavor["application_id"], "com.kukuvm.remote.hm");
            assert_eq!(flavor["os_platform"], "harmonyos");
            assert_eq!(flavor["supports_controller_ui"], true);
            assert_eq!(flavor["supports_agent_target"], false);

            // 2. Switch context to HarmonyOS PC (`2in1`)
            let ctx_raw = runtime
                .dispatch_command_json(
                    "init_ohos_context",
                    &json!({
                        "filesDir": tmp.to_string_lossy(),
                        "deviceType": "2in1",
                        "deviceName": "MateBook Pro HarmonyOS",
                        "osFullName": "HarmonyOS 6.0 PC"
                    })
                    .to_string(),
                )
                .await
                .unwrap();
            let ctx_val: Value = serde_json::from_str(&ctx_raw).unwrap();
            assert_eq!(ctx_val["ok"], true);

            let pc_flavor: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("get_build_flavor_info", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(pc_flavor["os_platform"], "harmonyos_2in1");
            assert_eq!(pc_flavor["supports_agent_target"], false);

            // 3. Single-use ticket issuance
            let ticket_resp: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "issue_remote_frame_ws_ticket",
                        r#"{"hostId":"vm-host-01"}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(ticket_resp["port"].as_u64(), Some(port as u64));
            assert_eq!(ticket_resp["ticket"].as_str().unwrap().len(), 32);

            // 4. HarmonyOS Service Card / Shortcut Want generation + `register_desktop_app_shortcut`
            let reg_resp: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "register_desktop_app_shortcut",
                        &json!({
                            "req": {
                                "app_name": "KuKu Demo Game",
                                "launch_uri": {
                                    "host": "mac-studio",
                                    "target": "vm-1",
                                    "package_name": "com.kukuvm.demo.game",
                                    "orientation": "landscape",
                                    "standalone": true,
                                    "title": "KuKu Demo Game"
                                },
                                "destination": "desktop",
                                "icon_data_url": null
                            }
                        })
                        .to_string(),
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(reg_resp.is_array() && reg_resp.as_array().unwrap().len() == 2);
            assert_eq!(reg_resp[0]["platform"], "harmonyos");

            // 5. UI preferences & Crash Guard round-trip
            let synced_prefs: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "sync_ui_preferences",
                        r#"{"language":"zh-CN","theme":"dark"}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(synced_prefs["language"], "zh-CN");
            assert_eq!(synced_prefs["theme"], "dark");

            let recorded: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "record_frontend_fatal_error",
                        r#"{"errorSummary":"ohos test fatal","backtrace":"at App.tsx:1"}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            let rep_id = recorded["report_id"].as_str().unwrap().to_owned();
            runtime
                .dispatch_command_json(
                    "dismiss_pending_crash_report",
                    &json!({ "reportId": rep_id }).to_string(),
                )
                .await
                .unwrap();
            let after_dismiss: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("get_pending_crash_report", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(after_dismiss.is_null());
        });

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn aead_pin_vault_seals_bookmarks_and_migrates_legacy_cleartext_pins() {
        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-pinvault-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&tmp).unwrap();

        // 1. Write a legacy cleartext PIN file and verify `load_bookmarks` transparently seals it on disk!
        let legacy_json = r#"[{"host_id":"host-1","host_name":"Mac Studio","addr":"192.168.1.20:9720","security_pin":"KukuPin#2026"}]"#;
        fs::write(tmp.join(BOOKMARKS_FILE), legacy_json).unwrap();

        let loaded = load_bookmarks(&tmp);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].security_pin.as_deref(), Some("KukuPin#2026"));

        let on_disk_after_migrate = fs::read_to_string(tmp.join(BOOKMARKS_FILE)).unwrap();
        assert!(
            !on_disk_after_migrate.contains("KukuPin#2026"),
            "migrated saved_hosts.json MUST NOT contain cleartext PIN on disk"
        );
        let raw_entries: Vec<SavedHostBookmark> =
            serde_json::from_str(&on_disk_after_migrate).unwrap();
        assert!(is_sealed_secret_at_rest(
            raw_entries[0].security_pin.as_deref().unwrap()
        ));

        // 2. Round-trip reopen decrypts back to exact PIN
        let reloaded = load_bookmarks(&tmp);
        assert_eq!(reloaded[0].security_pin.as_deref(), Some("KukuPin#2026"));

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn live_meta_targets_hash_hid_lock_flags_and_full_ipc_command_parity() {
        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-ipc-parity-{}",
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&tmp).unwrap();

        let runtime = OhosRemoteRuntime::new(OhosHostMetadata {
            files_dir: tmp.clone(),
            device_type: "2in1".to_owned(),
            device_name: "MateBook Fold".to_owned(),
            os_full_name: "HarmonyOS 6.0 PC".to_owned(),
        })
        .expect("init ohos runtime");

        runtime.rt.block_on(async {
            let received_inputs = Arc::new(Mutex::new(Vec::new()));
            let backend = Arc::new(MockRemoteDesktopBackend {
                staging: tmp.join("mock_host_stage"),
                received_inputs: Arc::clone(&received_inputs),
            });
            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let port = kuku_remote::spawn_krp_host_server("127.0.0.1:0", backend, shutdown_rx)
                .expect("spawn mock KRP server");

            // 1. Connect via `connect_remote_host` and verify bookmark persistence
            let conn_val: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "connect_remote_host",
                        &json!({
                            "addr": format!("127.0.0.1:{port}"),
                            "securityPin": "246810",
                            "remember": true
                        })
                        .to_string(),
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(conn_val["host_id"], "mock-win-01");
            assert_eq!(conn_val["connected"], true);

            // 2. `poll_remote_live_meta`: verify 53-bit `targets_hash` & pipeline telemetry fields
            let live_meta: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "poll_remote_live_meta",
                        r#"{"hostId":"mock-win-01","sinceClipboardSeq":0}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            let th = live_meta["targets_hash"].as_u64().expect("targets_hash u64");
            assert!(
                (1..=0x001F_FFFF_FFFF_FFFF).contains(&th),
                "targets_hash must stay within IEEE-754 53-bit safe integer range"
            );
            assert!(live_meta["local_nic_hash"].as_u64().unwrap() >= 1);
            assert_eq!(live_meta["session_state"], "connected");
            assert!(live_meta.get("capture_ms").is_some());
            assert!(live_meta.get("encode_ms").is_some());
            assert!(live_meta.get("pacer_ms").is_some());
            assert!(live_meta.get("decode_ms").is_some());
            assert!(live_meta.get("fec_active").is_some());
            assert!(live_meta.get("fec_recovered").is_some());

            // 3. `send_remote_hid_key` with `lockFlags` (`CapsLock | NumLock = 0x03`)
            runtime
                .dispatch_command_json(
                    "send_remote_hid_key",
                    r#"{"hostId":"mock-win-01","usbHidUsage":4,"pressed":true,"modifiers":2,"lockFlags":3}"#,
                )
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
            {
                let got = received_inputs.lock().unwrap();
                assert!(got.iter().any(|pkt| matches!(
                    pkt,
                    kuku_proto::KrpInputPacket::HidKey {
                        usb_hid_usage: 4,
                        pressed: true,
                        modifiers: 2,
                        lock_flags: 3,
                    }
                )));
            }

            // 4. `list_remote_display_modes`, `release_remote_modifiers`, `set_remote_cursor_capture`, `set_native_pointer_lock`
            let modes: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "list_remote_display_modes",
                        r#"{"hostId":"mock-win-01","targetId":"display-0"}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(modes["target_id"], "display-0");
            assert_eq!(modes["current"], json!([2560, 1440]));
            assert!(modes["modes"].is_array());

            runtime
                .dispatch_command_json(
                    "release_remote_modifiers",
                    r#"{"hostId":"mock-win-01","targetId":"display-0"}"#,
                )
                .await
                .unwrap();
            runtime
                .dispatch_command_json(
                    "set_remote_cursor_capture",
                    r#"{"hostId":"mock-win-01","targetId":"display-0","captureCursor":false}"#,
                )
                .await
                .unwrap();
            let ptr_lock: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "set_native_pointer_lock",
                        r#"{"locked":true,"fixXPct":0.5,"fixYPct":0.5}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(ptr_lock, json!(true));

            // 5. Private cloud status schema, diagnostics, keymaps, MCP status, OTA store policy & pending auth cancel
            let priv_st: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("get_private_cloud_config", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(priv_st["enabled"], false);
            assert!(priv_st["peer_code"].as_str().unwrap().len() >= 9);

            runtime
                .dispatch_command_json(
                    "record_diagnostic_event",
                    r#"{"level":"warn","category":"ohos.test","message":"unit test diag line"}"#,
                )
                .await
                .unwrap();
            let diag: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "get_diagnostic_log_snapshot",
                        r#"{"maxLines":50,"warnOnly":true}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(diag["log_text"].as_str().unwrap().contains("unit test diag line"));
            runtime
                .dispatch_command_json("clear_diagnostic_logs", "{}")
                .await
                .unwrap();

            let presets: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("list_builtin_keymap_presets", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            let first_id = presets[0]["id"].as_str().unwrap().to_owned();
            assert!(presets[0]["binding_count"].as_u64().unwrap() > 0);
            let prof: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "get_builtin_keymap_profile",
                        &json!({ "presetId": first_id, "packageName": "com.test.game" }).to_string(),
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(prof["package_name"], "com.test.game");

            let mcp_st: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("get_mcp_gateway_status", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(mcp_st["tool_count"].as_u64().unwrap() > 0);

            let hot_ui: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("get_hot_ui_boot_descriptor", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(hot_ui["active"], false);

            runtime
                .dispatch_command_json(
                    "cancel_pending_connect_auth",
                    r#"{"attemptId":"nonexistent","hostId":"mock-win-01"}"#,
                )
                .await
                .unwrap();

            // 6. Remove saved bookmark via `remove_saved_bookmark`
            let after_rm: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "remove_saved_bookmark",
                        r#"{"hostId":"mock-win-01"}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(after_rm.as_array().unwrap().len(), 0);

            runtime
                .dispatch_command_json("disconnect_remote_host", r#"{"hostId":"mock-win-01"}"#)
                .await
                .unwrap();
            let _ = shutdown_tx.send(true);
        });

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn h3_encoded_ring_buffer_and_h4_2in1_conditional_input_injection_gates() {
        static INJECTED_COUNT: AtomicU64 = AtomicU64::new(0);
        static LAST_KEY_USAGE: AtomicU64 = AtomicU64::new(0);

        extern "C" fn mock_ohos_injector(ev: *const OhosInjectedInputEvent) -> i32 {
            let item = unsafe { *ev };
            INJECTED_COUNT.fetch_add(1, Ordering::SeqCst);
            if item.kind == OHOS_INPUT_KIND_KEY {
                LAST_KEY_USAGE.store(u64::from(item.code_or_buttons), Ordering::SeqCst);
            }
            assert!(matches!(item.kind, OHOS_INPUT_KIND_MOUSE | OHOS_INPUT_KIND_KEY));
            0
        }

        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-h3h4-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let events = Arc::new(OhosEventSink::new());

        // 1. Mobile (`phone`) backend: H3 Annex-B ring buffer works, but H4 input injection is strictly blocked!
        let phone_backend = OhosAgentHostBackend::new(
            tmp.join("phone"),
            "ohos-phone-1".into(),
            "Mate 70".into(),
            "phone".into(),
            "HarmonyOS 6.0".into(),
            Arc::clone(&events),
        );
        phone_backend.register_input_injector(Some(mock_ohos_injector));
        phone_backend.update_native_capabilities(Some(true), Some(true), Some(true), Some(1080), Some(2400), Some(120));

        let seq1 = phone_backend.push_encoded_frame(
            vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1f, 0, 0, 0, 1, 0x65, 0x88],
            1080,
            2400,
            0,
            true,
            false,
        );
        assert_eq!(seq1, 1);
        assert!(phone_backend.has_native_h264_ring("display-0"));
        let (_, w, h, s, _, kf, _) = phone_backend.latest_video_frame("display-0", 0).unwrap();
        assert_eq!((w, h, s, kf), (1080, 2400, 1, true));
        assert!(
            phone_backend
                .dispatch_input(
                    "display-0",
                    kuku_proto::KrpInputPacket::PointerMouse {
                        relative: false,
                        buttons: 1,
                        x_or_dx: 300,
                        y_or_dy: 500,
                    },
                )
                .is_err(),
            "phone mode MUST block global input injection even if caller claims input_authorized=true"
        );

        // 2. HarmonyOS PC (`2in1`): blocks before CONTROL_DEVICE authorization, succeeds once authorized!
        let pc_backend = OhosAgentHostBackend::new(
            tmp.join("pc"),
            "ohos-pc-1".into(),
            "MateBook Pro".into(),
            "2in1".into(),
            "HarmonyOS 6.0 PC".into(),
            events,
        );
        pc_backend.register_input_injector(Some(mock_ohos_injector));
        assert!(
            pc_backend
                .dispatch_input(
                    "display-0",
                    kuku_proto::KrpInputPacket::HidKey {
                        usb_hid_usage: 0x04,
                        pressed: true,
                        modifiers: 0,
                        lock_flags: 0,
                    },
                )
                .is_err(),
            "2in1 MUST block input injection until ohos.permission.CONTROL_DEVICE is authorized"
        );

        pc_backend.update_native_capabilities(
            Some(true),
            Some(true),
            Some(true),
            Some(2880),
            Some(1920),
            Some(120),
        );
        INJECTED_COUNT.store(0, Ordering::SeqCst);
        pc_backend
            .dispatch_input(
                "display-0",
                kuku_proto::KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: 1,
                    x_or_dx: 640,
                    y_or_dy: 480,
                },
            )
            .unwrap();
        pc_backend
            .dispatch_input(
                "display-0",
                kuku_proto::KrpInputPacket::HidKey {
                    usb_hid_usage: 0x28,
                    pressed: true,
                    modifiers: 0,
                    lock_flags: 1,
                },
            )
            .unwrap();
        assert_eq!(INJECTED_COUNT.load(Ordering::SeqCst), 2);
        assert_eq!(LAST_KEY_USAGE.load(Ordering::SeqCst), 0x28);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn interactive_pending_auth_and_deep_link_roundtrip() {
        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-auth-pending-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let host_dir = tmp.join("host");
        let ctrl_dir = tmp.join("ctrl");
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&ctrl_dir).unwrap();

        let runtime = Arc::new(
            OhosRemoteRuntime::new(OhosHostMetadata {
                files_dir: ctrl_dir,
                device_type: "tablet".to_owned(),
                device_name: "MatePad Pro".to_owned(),
                os_full_name: "HarmonyOS 6.0".to_owned(),
            })
            .expect("init controller runtime"),
        );

        // Register global auth-pending hook pointing to this test runtime's event sink
        let ev_sink = Arc::clone(&runtime.events);
        kuku_remote::set_auth_pending_notifier(Arc::new(move |notice| {
            if let Ok(val) = serde_json::to_value(notice) {
                ev_sink.emit("remote-auth-pending", val);
            }
        }));

        runtime.rt.block_on(async {
            // 1. Deep-link & package queue roundtrip (`push_launch_deep_link` -> `take_pending_launch_uri`)
            runtime
                .dispatch_command_json(
                    "push_launch_deep_link",
                    r#"{"url":"kukuremote://launch?host=vm-01&target=display-0&pkg=com.demo.game&name=DemoGame"}"#,
                )
                .await
                .unwrap();
            let launched: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("take_pending_launch_uri", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(launched["host"], "vm-01");
            assert_eq!(launched["package_name"], "com.demo.game");

            let empty_after: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("take_pending_launch_uri", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(empty_after.is_null());

            // 2. Spawn an `OhosAgentHostBackend` KRP server protected by custom PIN `Kuku#864209`
            let host_events = Arc::new(OhosEventSink::new());
            let host_backend = Arc::new(OhosAgentHostBackend::new(
                host_dir,
                "ohos-host-target-01".to_owned(),
                "HarmonyOS 2in1 Workstation".to_owned(),
                "2in1".to_owned(),
                "HarmonyOS 6.0 PC".to_owned(),
                host_events,
            ));
            host_backend.update_native_capabilities(
                Some(true),
                Some(true),
                Some(true),
                Some(2560),
                Some(1600),
                Some(120),
            );
            host_backend
                .set_security_pin(Some("Kuku#864209".to_owned()))
                .expect("set host security pin");
            let port = host_backend.start_hosting(0).expect("start ohos host");

            // 3. First attempt without PIN -> enters `AuthPending` -> `cancel_pending_connect_auth` aborts cleanly
            let rt_cancel = Arc::clone(&runtime);
            let cancel_join = tokio::spawn(async move {
                rt_cancel
                    .dispatch_command_json(
                        "connect_remote_host",
                        &json!({
                            "addr": format!("127.0.0.1:{port}"),
                            "remember": false
                        })
                        .to_string(),
                    )
                    .await
            });
            tokio::time::sleep(Duration::from_millis(120)).await;
            runtime
                .dispatch_command_json(
                    "cancel_pending_connect_auth",
                    r#"{"hostId":"ohos-host-target-01"}"#,
                )
                .await
                .unwrap();
            let cancel_res = cancel_join.await.unwrap();
            assert!(cancel_res.is_err(), "cancelled pending auth must abort connect");

            // 4. Second attempt without PIN -> enters `AuthPending` -> `submit_pending_connect_auth` completes handshake!
            let rt_submit = Arc::clone(&runtime);
            let connect_join = tokio::spawn(async move {
                rt_submit
                    .dispatch_command_json(
                        "connect_remote_host",
                        &json!({
                            "addr": format!("127.0.0.1:{port}"),
                            "remember": false
                        })
                        .to_string(),
                    )
                    .await
            });
            tokio::time::sleep(Duration::from_millis(120)).await;

            // Verify `remote-auth-pending` event was emitted to host event sink
            let drained: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json("drain_pending_host_events", "{}")
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert!(
                drained
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|ev| ev["event"] == "remote-auth-pending"),
                "expected remote-auth-pending event in sink"
            );

            runtime
                .dispatch_command_json(
                    "submit_pending_connect_auth",
                    r#"{"hostId":"ohos-host-target-01","securityPin":"Kuku#864209","trustDevice":false}"#,
                )
                .await
                .expect("submit pending connect auth");

            let conn_json = connect_join.await.unwrap().expect("connect after submit_pending_connect_auth");
            let conn_val: Value = serde_json::from_str(&conn_json).unwrap();
            assert_eq!(conn_val["host_id"], "ohos-host-target-01");
            assert_eq!(conn_val["connected"], true);

            runtime
                .dispatch_command_json(
                    "disconnect_remote_host",
                    r#"{"hostId":"ohos-host-target-01"}"#,
                )
                .await
                .unwrap();
            let _ = host_backend.emergency_stop("test_teardown");
        });

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn silent_upgrade_exponential_backoff_nic_reset_and_udp_rebind_throttle() {
        assert_eq!(
            OhosRemoteRuntime::silent_upgrade_backoff_duration(1),
            Duration::from_secs(8)
        );
        assert_eq!(
            OhosRemoteRuntime::silent_upgrade_backoff_duration(2),
            Duration::from_secs(20)
        );
        assert_eq!(
            OhosRemoteRuntime::silent_upgrade_backoff_duration(3),
            Duration::from_secs(45)
        );
        assert_eq!(
            OhosRemoteRuntime::silent_upgrade_backoff_duration(4),
            Duration::from_secs(120)
        );
        assert_eq!(
            OhosRemoteRuntime::silent_upgrade_backoff_duration(5),
            Duration::from_secs(300)
        );
        assert_eq!(
            OhosRemoteRuntime::silent_upgrade_backoff_duration(9),
            Duration::from_secs(300)
        );

        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-backoff-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let runtime = OhosRemoteRuntime::new(OhosHostMetadata {
            files_dir: tmp.clone(),
            device_type: "phone".to_owned(),
            device_name: "HarmonyOS Phone".to_owned(),
            os_full_name: "HarmonyOS 6.0".to_owned(),
        })
        .expect("init ohos runtime");

        let t0 = Instant::now();
        assert!(runtime.is_silent_upgrade_probe_allowed("host-relay-01", t0));

        // 1st failure -> 8s backoff
        let d1 = runtime.record_silent_upgrade_failure("host-relay-01", t0);
        assert_eq!(d1, Duration::from_secs(8));
        assert!(
            !runtime.is_silent_upgrade_probe_allowed("host-relay-01", t0 + Duration::from_secs(7))
        );
        assert!(
            runtime.is_silent_upgrade_probe_allowed("host-relay-01", t0 + Duration::from_secs(8))
        );
        // Other hosts remain unaffected (per-`host_id` isolation!)
        assert!(runtime.is_silent_upgrade_probe_allowed("host-relay-02", t0));

        // 2nd..5th failures -> 20s -> 45s -> 120s -> 300s
        assert_eq!(
            runtime.record_silent_upgrade_failure("host-relay-01", t0),
            Duration::from_secs(20)
        );
        assert_eq!(
            runtime.record_silent_upgrade_failure("host-relay-01", t0),
            Duration::from_secs(45)
        );
        assert_eq!(
            runtime.record_silent_upgrade_failure("host-relay-01", t0),
            Duration::from_secs(120)
        );
        assert_eq!(
            runtime.record_silent_upgrade_failure("host-relay-01", t0),
            Duration::from_secs(300)
        );
        assert!(!runtime.is_silent_upgrade_probe_allowed(
            "host-relay-01",
            t0 + Duration::from_secs(299)
        ));

        // `nicChanged == true` resets per-host backoff immediately!
        runtime.reset_silent_upgrade_backoff("host-relay-01");
        assert!(runtime.is_silent_upgrade_probe_allowed("host-relay-01", t0));

        // Verify UDP rebind throttle on live session + `notify_app_lifecycle` command roundtrip
        runtime.rt.block_on(async {
            let received_inputs = Arc::new(Mutex::new(Vec::new()));
            let backend = Arc::new(MockRemoteDesktopBackend {
                staging: tmp.join("stage"),
                received_inputs,
            });
            let (shutdown_tx, shutdown_rx) = watch::channel(false);
            let port = kuku_remote::spawn_krp_host_server("127.0.0.1:0", backend, shutdown_rx)
                .expect("spawn mock KRP server");
            let cli = KrpRemoteClient::connect_with_account(
                &format!("127.0.0.1:{port}"),
                "HarmonyOS Controller",
                "harmonyos",
                Some("246810".to_owned()),
                None,
                None,
            )
            .await
            .expect("connect mock host");

            assert!(
                runtime.try_throttled_udp_rebind("mock-win-01", &cli, false),
                "first UDP rebind must succeed"
            );
            assert!(
                !runtime.try_throttled_udp_rebind("mock-win-01", &cli, false),
                "immediate routine UDP rebind must be throttled"
            );
            assert!(
                runtime.try_throttled_udp_rebind("mock-win-01", &cli, true),
                "nicChanged=true must bypass UDP rebind throttle immediately"
            );

            let lc_resp: Value = serde_json::from_str(
                &runtime
                    .dispatch_command_json(
                        "notify_app_lifecycle",
                        r#"{"foreground":true,"screenShareActive":false}"#,
                    )
                    .await
                    .unwrap(),
            )
            .unwrap();
            assert_eq!(lc_resp["ok"], true);
            assert_eq!(lc_resp["foreground"], true);

            cli.disconnect();
            let _ = shutdown_tx.send(true);
        });

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn zero_drop_stream_handoff_preserves_subscription_and_prewarms_keyframe() {
        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-handoff-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let host_dir = tmp.join("host");
        let ctrl_dir = tmp.join("ctrl");
        fs::create_dir_all(&host_dir).unwrap();
        fs::create_dir_all(&ctrl_dir).unwrap();

        let runtime = OhosRemoteRuntime::new(OhosHostMetadata {
            files_dir: ctrl_dir,
            device_type: "tablet".to_owned(),
            device_name: "HarmonyOS Tablet".to_owned(),
            os_full_name: "HarmonyOS 6.0".to_owned(),
        })
        .expect("init controller runtime");

        runtime.rt.block_on(async {
            let host_events = Arc::new(OhosEventSink::new());
            let host_backend = Arc::new(OhosAgentHostBackend::new(
                host_dir,
                "ohos-handoff-host".to_owned(),
                "HarmonyOS 2in1 Studio".to_owned(),
                "2in1".to_owned(),
                "HarmonyOS 6.0 PC".to_owned(),
                host_events,
            ));
            host_backend.update_native_capabilities(
                Some(true),
                Some(true),
                Some(true),
                Some(1920),
                Some(1080),
                Some(120),
            );
            host_backend
                .set_security_pin(Some("Kuku#135790".to_owned()))
                .unwrap();

            // Prime host H3 ring with a self-contained SPS/PPS + IDR frame
            let idr_au = vec![
                0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x28, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80, 0, 0, 0,
                1, 0x65, 0x88, 0x84,
            ];
            host_backend.push_encoded_frame(idr_au, 1920, 1080, 0, true, false);
            let port = host_backend.start_hosting(0).expect("start KRP host");
            let addr = format!("127.0.0.1:{port}");

            // 1. Connect initial session (`existing`), subscribe to stream & enable auto-clipboard
            let existing = KrpRemoteClient::connect_with_account(
                &addr,
                "HarmonyOS Tablet",
                "harmonyos",
                Some("Kuku#135790".to_owned()),
                None,
                None,
            )
            .await
            .expect("connect initial client");
            existing
                .subscribe_stream_with_codecs(
                    "display-0",
                    120,
                    vec![VideoFrameCodec::H264AnnexB],
                )
                .await
                .expect("subscribe stream on initial client");
            existing.set_auto_clipboard(true).await.unwrap();
            {
                let mut map = runtime.clients.lock().unwrap();
                map.insert("ohos-handoff-host".to_owned(), Arc::clone(&existing));
            }

            // 2. Establish replacement session and hot-swap via `hot_swap_connected_client`
            let upgraded = KrpRemoteClient::connect_with_account(
                &addr,
                "HarmonyOS Tablet",
                "harmonyos",
                Some("Kuku#135790".to_owned()),
                None,
                None,
            )
            .await
            .expect("connect upgraded client");

            runtime.hot_swap_connected_client(&upgraded).await;

            // `existing` MUST now be disconnected AFTER `upgraded` cloned stream state & warmed IDR!
            assert!(!existing.is_connected(), "superseded client must be disconnected");
            assert!(upgraded.is_connected(), "upgraded client must remain connected");
            assert!(
                upgraded.frames.latest_seq().is_some(),
                "upgraded client MUST pre-warm initial IDR frame before cutover (0ms black screen)"
            );

            upgraded.disconnect();
            let _ = host_backend.emergency_stop("test_done");
        });

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn h3_static_screen_anchor_idr_and_h4_multidisplay_disconnect_modifier_release() {
        use agent_backend::OHOS_INPUT_KIND_RELEASE_ALL;

        static CAPTURED_EVENTS: OnceLock<Mutex<Vec<OhosInjectedInputEvent>>> = OnceLock::new();
        extern "C" fn recording_injector(ev: *const OhosInjectedInputEvent) -> i32 {
            let item = unsafe { *ev };
            let mutex = CAPTURED_EVENTS.get_or_init(|| Mutex::new(Vec::new()));
            if let Ok(mut g) = mutex.lock() {
                g.push(item);
            }
            0
        }

        let tmp = std::env::temp_dir().join(format!(
            "kuku-ohos-static-idr-multidisp-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let events = Arc::new(OhosEventSink::new());
        let backend = OhosAgentHostBackend::new(
            tmp.clone(),
            "ohos-2in1-pro".into(),
            "HarmonyOS 2in1 Workstation".into(),
            "2in1".into(),
            "HarmonyOS 6.0 PC".into(),
            events,
        );
        backend.register_input_injector(Some(recording_injector));
        backend.update_native_capabilities(
            Some(true),
            Some(true),
            Some(true),
            Some(2560),
            Some(1600),
            Some(120),
        );

        // 1. Orphan P-frame before any IDR MUST NOT poison ring or masquerade as frame 1
        let p_frame = vec![0, 0, 0, 1, 0x41, 0x9a, 0x22, 0x33];
        backend.push_encoded_frame(p_frame.clone(), 2560, 1600, 0, false, false);
        assert!(
            backend.latest_video_frame("display-0", 0).is_none(),
            "orphan P-frame before initial IDR must be rejected"
        );
        assert!(backend.keyframe_requests_count() >= 1);

        // 2. Cache out-of-band `CODEC_DATA` (`SPS + PPS`) then push bare IDR -> MUST prepend `SPS/PPS`!
        let sps_pps = vec![
            0, 0, 0, 1, 0x67, 0x42, 0xc0, 0x28, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80,
        ];
        backend.cache_codec_config(&sps_pps, false);
        let bare_idr = vec![0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21];
        let idr_seq = backend.push_encoded_frame(bare_idr.clone(), 2560, 1600, 0, true, false);
        assert_eq!(idr_seq, 1);

        // 3. Push 140 P-frames (exceeding 96-frame ring) to simulate static screen after burst
        for _ in 0..140 {
            backend.push_encoded_frame(p_frame.clone(), 2560, 1600, 0, false, false);
        }

        // Reconnecting controller (`after_seq == 0`) MUST still receive the self-contained SPS/PPS+IDR!
        let (codec, w, h, got_seq, _, is_key, payload) = backend
            .latest_video_frame("display-0", 0)
            .expect("static-screen reconnect (after_seq=0) must return anchor IDR");
        assert_eq!(codec, VideoFrameCodec::H264AnnexB);
        assert_eq!((w, h, got_seq, is_key), (2560, 1600, 1, true));
        assert!(payload.starts_with(&sps_pps));
        assert!(payload.ends_with(&bare_idr));

        // 4. Configure dual-monitor `2in1` topology (including negative-origin secondary monitor!)
        backend.set_displays(vec![
            OhosDisplayTarget {
                id: "display-0".into(),
                name: "Built-in 2.5K".into(),
                origin_x: 0,
                origin_y: 0,
                width: 2560,
                height: 1600,
                refresh_hz: 120,
            },
            OhosDisplayTarget {
                id: "display-1".into(),
                name: "External Left FHD".into(),
                origin_x: -1920,
                origin_y: 0,
                width: 1920,
                height: 1080,
                refresh_hz: 60,
            },
        ]);
        let targets = backend.list_targets();
        assert_eq!(targets.len(), 2);

        if let Some(m) = CAPTURED_EVENTS.get() {
            m.lock().unwrap().clear();
        }
        backend
            .dispatch_input(
                "display-0",
                kuku_proto::KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: 0,
                    x_or_dx: 65_535,
                    y_or_dy: 65_535,
                },
            )
            .unwrap();
        backend
            .dispatch_input(
                "display-1",
                kuku_proto::KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons: 0,
                    x_or_dx: 0,
                    y_or_dy: 65_535,
                },
            )
            .unwrap();

        // 5. Simulate controller connect + disconnect -> MUST emit `OHOS_INPUT_KIND_RELEASE_ALL`!
        backend.on_controller_connected(
            "sess-1",
            "Remote Controller",
            "macos",
            "192.168.1.50:54000",
            false,
        );
        backend.on_controller_disconnected("sess-1");

        let log = CAPTURED_EVENTS.get().unwrap().lock().unwrap().clone();
        assert_eq!(log.len(), 3);
        assert_eq!((log[0].x_or_dx, log[0].y_or_dy), (2559, 1599));
        assert_eq!((log[1].x_or_dx, log[1].y_or_dy), (-1920, 1079));
        assert_eq!(log[2].kind, OHOS_INPUT_KIND_RELEASE_ALL);

        let _ = fs::remove_dir_all(&tmp);
    }
}
