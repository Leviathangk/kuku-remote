//! Application state, bilingual localization helpers, and `UiPort` adapter for `kuku-remote-lite`.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use cpui::Waker;
#[cfg(feature = "cloud")]
use kuku_proto::{MeshNodeSummary, OfficialRelayNodeCert, SelfHostedRelayNode, TrustedControllerEntry};
#[cfg(not(feature = "cloud"))]
use kuku_proto::{MeshNodeSummary, OfficialRelayNodeCert, SelfHostedRelayNode, TrustedControllerEntry};
use kuku_remote::system_proxy::NetworkProxyMode;
#[cfg(feature = "cloud")]
use kuku_remote::AppUpdateCheckView;
use kuku_remote::{DiscoveredPeer, SavedHostBookmark};
#[cfg(feature = "cloud")]
use kuku_remote_backend::app_sso::AppSsoChallengeView;
use kuku_remote_backend::autostart::MacosPreloginStatus;
use kuku_remote_backend::desktop_host::DesktopPermissionStatus;
use kuku_remote_backend::linux_service::LinuxPreloginStatus;
use kuku_remote_backend::ops::{
    self, NetworkProxySettingsView, NetworkProxyTestResult, PrivateCloudStatusView,
};
use kuku_remote_backend::ota_updater::AppUpdateProgressEvent;
use kuku_remote_backend::piv_auth::{PivDetectedCardView, PivRuntimeStatusView};
#[cfg(feature = "cloud")]
use kuku_remote_backend::piv_auth::PivSyncOutcome;
#[cfg(feature = "cloud")]
use kuku_remote_backend::qr_login::DesktopQrLoginChallengeView;
use kuku_remote_backend::ui_port::UiPort;
use kuku_remote_backend::win_service::WindowsPreloginStatus;
use kuku_remote_backend::{
    AccountSessionView, AgentHostStatusView, PendingControlApprovalView, RemoteAppState,
};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::UnboundedSender;

use crate::remote_session::ActiveRemoteSession;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    En,
    ZhCn,
    Ja,
    Es,
    De,
    PtBr,
    Ru,
    Ko,
    ZhTw,
    Fr,
}

impl Lang {
    pub const ALL: [Lang; 10] = [
        Lang::En,
        Lang::ZhCn,
        Lang::ZhTw,
        Lang::Ja,
        Lang::Es,
        Lang::De,
        Lang::PtBr,
        Lang::Ru,
        Lang::Ko,
        Lang::Fr,
    ];

    pub const fn code(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::ZhCn => "zh-CN",
            Lang::Ja => "ja",
            Lang::Es => "es",
            Lang::De => "de",
            Lang::PtBr => "pt-BR",
            Lang::Ru => "ru",
            Lang::Ko => "ko",
            Lang::ZhTw => "zh-TW",
            Lang::Fr => "fr",
        }
    }

    pub const fn native_name(self) -> &'static str {
        match self {
            Lang::En => "English",
            Lang::ZhCn => "简体中文",
            Lang::Ja => "日本語",
            Lang::Es => "Español",
            Lang::De => "Deutsch",
            Lang::PtBr => "Português (Brasil)",
            Lang::Ru => "Русский",
            Lang::Ko => "한국어",
            Lang::ZhTw => "繁體中文",
            Lang::Fr => "Français",
        }
    }

    pub const fn cjk_tag(self) -> &'static str {
        match self {
            Lang::ZhCn => "zh-CN",
            Lang::ZhTw => "zh-TW",
            Lang::Ja => "ja",
            Lang::Ko => "ko",
            Lang::En | Lang::Es | Lang::De | Lang::PtBr | Lang::Ru | Lang::Fr => "en",
        }
    }

    /// Normalizes a BCP-47 / POSIX locale tag into one of the 10 canonical languages.
    /// Any unsupported, empty, or unknown tag strictly falls back to `Lang::En`.
    pub fn from_tag(raw: Option<&str>) -> Lang {
        let Some(raw) = raw else {
            return Lang::En;
        };
        let base = raw.trim().split(['.', '@']).next().unwrap_or_default();
        if base.is_empty() {
            return Lang::En;
        }
        let norm = base.replace('_', "-").to_ascii_lowercase();
        if norm == "zh-tw"
            || norm.starts_with("zh-tw-")
            || norm == "zh-hk"
            || norm.starts_with("zh-hk-")
            || norm == "zh-mo"
            || norm.starts_with("zh-mo-")
            || norm == "zh-hant"
            || norm.starts_with("zh-hant-")
        {
            Lang::ZhTw
        } else if norm == "zh"
            || norm == "cn"
            || norm == "zh-cn"
            || norm.starts_with("zh-cn-")
            || norm == "zh-sg"
            || norm.starts_with("zh-sg-")
            || norm == "zh-hans"
            || norm.starts_with("zh-hans-")
        {
            Lang::ZhCn
        } else if norm == "ja" || norm.starts_with("ja-") {
            Lang::Ja
        } else if norm == "es" || norm.starts_with("es-") {
            Lang::Es
        } else if norm == "de" || norm.starts_with("de-") {
            Lang::De
        } else if norm == "pt" || norm.starts_with("pt-") {
            Lang::PtBr
        } else if norm == "ru" || norm.starts_with("ru-") {
            Lang::Ru
        } else if norm == "ko" || norm.starts_with("ko-") {
            Lang::Ko
        } else if norm == "fr" || norm.starts_with("fr-") {
            Lang::Fr
        } else {
            // `en`, `en-*`, and any unsupported/unknown tag strictly fall back to `Lang::En`.
            Lang::En
        }
    }

    pub fn cpui_locale(self) -> cpui::Locale {
        cpui::Locale::for_language(self.cjk_tag()).unwrap_or_else(cpui::Locale::en)
    }

    pub fn pick<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        crate::i18n::lookup(self, zh, en)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tab {
    Remote,
    Host,
    #[cfg(feature = "cloud")]
    Account,
    Relay,
    Service,
}

#[derive(Debug, Clone)]
pub struct LiteEndpointCandidate {
    pub addr: String,
    pub display_addr: String,
    pub kind_label: &'static str,
    pub is_active: bool,
}

#[derive(Debug, Clone)]
pub struct FailedConnectContext {
    pub node: MeshNodeSummary,
    pub error: String,
    pub failed_pinned_addr: Option<String>,
}

const LITE_DEVICE_ENDPOINTS_FILE: &str = "lite_device_endpoints.json";

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
struct PersistedLiteEndpointPrefs {
    #[serde(default)]
    preferred_endpoints: HashMap<String, String>,
    #[serde(default)]
    route_overrides: HashMap<String, String>,
}

fn load_lite_endpoint_prefs(data_dir: &Path) -> (HashMap<String, String>, HashMap<String, kuku_remote::p2p_config::ConnectionRouteMode>) {
    let path = data_dir.join(LITE_DEVICE_ENDPOINTS_FILE);
    let Ok(bytes) = std::fs::read(path) else {
        return (HashMap::new(), HashMap::new());
    };
    let Ok(parsed) = serde_json::from_slice::<PersistedLiteEndpointPrefs>(&bytes) else {
        return (HashMap::new(), HashMap::new());
    };
    let routes = parsed
        .route_overrides
        .into_iter()
        .map(|(k, v)| (k, kuku_remote::p2p_config::ConnectionRouteMode::parse(&v)))
        .collect();
    (parsed.preferred_endpoints, routes)
}

fn save_lite_endpoint_prefs(
    data_dir: &Path,
    preferred_endpoints: &HashMap<String, String>,
    route_overrides: &HashMap<String, kuku_remote::p2p_config::ConnectionRouteMode>,
) {
    let payload = PersistedLiteEndpointPrefs {
        preferred_endpoints: preferred_endpoints.clone(),
        route_overrides: route_overrides
            .iter()
            .map(|(k, v)| (k.clone(), v.as_str().to_owned()))
            .collect(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&payload) {
        let _ = std::fs::create_dir_all(data_dir);
        let _ = kuku_remote::vault::atomic_write_string(
            &data_dir.join(LITE_DEVICE_ENDPOINTS_FILE),
            &json,
        );
    }
}

pub fn is_switchable_lite_connect_error(err: &str) -> bool {
    if err.starts_with(kuku_remote::PINNED_DIRECT_FAILED_PREFIX) {
        return true;
    }
    if err.contains("SELF_HOSTED_FALLBACK_CONSENT") || err.contains("HOST_KEY_CHANGED") {
        return false;
    }
    let lower = err.to_ascii_lowercase();
    let non_switchable = [
        "pin_or_token_required",
        "invalid_pin",
        "auth_failed",
        "auth_locked",
        "auth_host_key_mismatch",
        "host_identity_mismatch",
        "totp",
        "kicked_by_host_user",
        "self_connection_forbidden",
        "circular_control_forbidden",
        "agent_shield_paused",
        "manual_approval",
        "manual_rejected",
        "remote_control_disabled",
        "host_unconfigured_security",
        "rate_limited",
        "permission_denied",
        "piv_required",
        "不能远程连接本机自身",
        "安全码",
        "连接密码",
    ];
    !non_switchable.iter().any(|tok| lower.contains(tok))
}

pub fn parse_lite_pinned_failed_error(err: &str) -> Option<(String, String)> {
    let rest = err.trim().strip_prefix(kuku_remote::PINNED_DIRECT_FAILED_PREFIX)?;
    let rest = rest.strip_prefix('|')?;
    let (addr, reason) = match rest.split_once('|') {
        Some((a, r)) => (a.trim(), r.trim()),
        None => (rest.trim(), "unreachable"),
    };
    Some((addr.to_owned(), reason.to_owned()))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectMode {
    Direct,
    Relay,
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFilter {
    All,
    Online,
}

#[derive(Debug, Clone)]
pub struct PendingToast {
    pub message: String,
    pub is_error: bool,
}

pub struct DebugClientRef(pub Arc<kuku_remote::KrpRemoteClient>);

impl std::fmt::Debug for DebugClientRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DebugClientRef")
            .field("host_id", &self.0.host_id)
            .field("addr", &self.0.active_addr())
            .finish()
    }
}

#[derive(Debug)]
pub enum LiteMsg {
    RefreshAll,
    HostStatus(Result<AgentHostStatusView, String>),
    BootHostRestoreDone(AgentHostStatusView),
    AccountUpdated(Result<AccountSessionView, String>),
    #[cfg(feature = "cloud")]
    SessionSignedOutRemotely(AccountSessionView),
    #[cfg(feature = "cloud")]
    SessionMaintenanceIdle,
    #[cfg(feature = "cloud")]
    MeshNodes(Result<Vec<MeshNodeSummary>, String>),
    #[cfg(feature = "cloud")]
    MeshDeviceRenamed(Result<kuku_proto::CloudRenameMeshDeviceResponse, String>),
    #[cfg(feature = "cloud")]
    QrChallenge(Result<DesktopQrLoginChallengeView, String>),
    #[cfg(feature = "cloud")]
    QrPolled(Result<DesktopQrLoginChallengeView, String>),
    #[cfg(feature = "cloud")]
    AppSsoChallenge(Result<AppSsoChallengeView, String>),
    #[cfg(feature = "cloud")]
    AuthContextLoaded(Result<kuku_proto::CloudAuthContextResponse, String>),
    #[cfg(feature = "cloud")]
    EmailCodeSent(Result<kuku_proto::CloudSendAuthEmailCodeResponse, String>),
    #[cfg(feature = "cloud")]
    TotpStatusLoaded(Result<kuku_proto::cloud::TotpStatusResponse, String>),
    #[cfg(feature = "cloud")]
    SessionPrefsDecryptDone { updated_at_ms: u64, unlocked: bool },
    #[cfg(feature = "cloud")]
    SessionPrefsCloudSynced(Result<(AccountSessionView, String), String>),
    #[cfg(feature = "cloud")]
    OfficialRelays(Result<Vec<OfficialRelayNodeCert>, String>),
    RelayRtts(Vec<(String, Option<u32>)>),
    RelayProbed(String, Result<kuku_remote::SelfHostedRelayProbeResult, String>),
    ProxyTest(Result<NetworkProxyTestResult, String>),
    DesktopPermissions(Result<DesktopPermissionStatus, String>),
    MacosPrelogin(Result<MacosPreloginStatus, String>),
    WindowsPrelogin(Result<WindowsPreloginStatus, String>),
    LinuxPrelogin(Result<LinuxPreloginStatus, String>),
    #[cfg(feature = "cloud")]
    UpdateCheck(Result<AppUpdateCheckView, String>),
    UpdateProgress(AppUpdateProgressEvent),
    IncomingApproval(Option<PendingControlApprovalView>),
    HostTotpSetup(Result<kuku_remote_backend::HostTotpSetupView, String>),
    HostTotpConfirmed(Result<kuku_remote_backend::HostTotpConfirmView, String>),
    HostTotpRecovery(Result<kuku_remote_backend::HostTotpRecoveryCodesView, String>),
    HostTotpPolicy(Result<kuku_remote_backend::HostTotpStatusView, String>),
    LanPeers(Vec<DiscoveredPeer>),
    EndpointProbeDone {
        device_id: String,
        results: Vec<kuku_remote::DirectEndpointProbeResult>,
    },
    RemoteConnected(Result<ActiveRemoteSession, String>),
    RemoteDisconnected {
        host_id: String,
        reason: String,
    },
    RemoteUpgraded {
        host_id: String,
        session_uid: u64,
        new_client: DebugClientRef,
        transport_kind: kuku_proto::TransportPathKind,
        probe_node: Option<MeshNodeSummary>,
    },
    RemoteHybridGfxAck {
        host_id: String,
        target_id: String,
        active_pipeline: kuku_proto::HybridGfxPipelineMode,
        fallback_reason: Option<kuku_proto::HybridGfxFallbackReason>,
    },
    RemoteClipboardPulled(Result<String, String>),
    Toast {
        message: String,
        is_error: bool,
    },
    RemoteDisplayModes {
        host_id: String,
        target_id: String,
        result: Result<kuku_proto::DisplayModesSnapshot, String>,
    },
    RemoteDisplayResolutionApplied {
        host_id: String,
        target_id: String,
        result: Result<String, String>,
    },
    RemoteVirtualDisplayUpdated {
        host_id: String,
        created: bool,
        result: Result<Vec<kuku_proto::RemoteTargetSummary>, String>,
    },
    PivCard(PivDetectedCardView),
    PivStatusUpdated(PivRuntimeStatusView),
    PivUnlocked(Result<PivRuntimeStatusView, String>),
    #[cfg(feature = "cloud")]
    PivSyncDone(Result<PivSyncOutcome, String>),
    #[cfg(feature = "cloud")]
    PivProvisioned(Result<String, String>),
    WolReadiness(Result<kuku_remote::wol::LocalWolReadinessReport, String>),
    WolOsSetup(Result<kuku_remote::wol::LocalWolOsSetupResult, String>),
    WolVerify(Result<kuku_remote::wol::LocalWolVerifyResult, String>),
    #[cfg(feature = "cloud")]
    WakeDeviceResult(Result<ops::WakeRemoteDeviceResult, String>),
    ShowMainWindow,
    RequestExit(i32),
}

/// Bridges backend UI events (`incoming-control-approval`, `app-update-progress`, SSO, tray)
/// into the `cpui` message queue + `Waker`.
pub struct LiteUiPort {
    tx: UnboundedSender<LiteMsg>,
    waker: Mutex<Option<Waker>>,
    state: OnceLock<Arc<RemoteAppState>>,
    window_open: AtomicBool,
    window_visible: AtomicBool,
    quitting: AtomicBool,
}

impl LiteUiPort {
    pub fn new(tx: UnboundedSender<LiteMsg>, initially_visible: bool) -> Self {
        Self {
            tx,
            waker: Mutex::new(None),
            state: OnceLock::new(),
            window_open: AtomicBool::new(initially_visible),
            window_visible: AtomicBool::new(initially_visible),
            quitting: AtomicBool::new(false),
        }
    }

    pub fn bind_state(&self, state: Arc<RemoteAppState>) {
        let _ = self.state.set(state);
    }

    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut guard) = self.waker.lock() {
            *guard = Some(waker);
        }
    }

    pub fn wake(&self) {
        if let Ok(guard) = self.waker.lock()
            && let Some(w) = guard.as_ref()
        {
            w.wake();
        }
    }

    pub fn set_window_visibility(&self, open: bool, visible: bool) {
        self.window_open.store(open, Ordering::Relaxed);
        self.window_visible.store(visible, Ordering::Relaxed);
    }

    fn send(&self, msg: LiteMsg) {
        let _ = self.tx.send(msg);
        self.wake();
    }
}

impl UiPort for LiteUiPort {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        match event {
            "incoming-control-approval" => {
                let parsed = serde_json::from_value::<PendingControlApprovalView>(payload).ok();
                self.send(LiteMsg::IncomingApproval(parsed));
            }
            "agent-host-guard-updated" | "agent-host-status-updated" => {
                self.send(LiteMsg::RefreshAll);
            }
            "piv-status-updated" => {
                if let Ok(parsed) = serde_json::from_value::<PivRuntimeStatusView>(payload) {
                    self.send(LiteMsg::PivStatusUpdated(parsed));
                } else if let Some(st) = self.state.get() {
                    self.send(LiteMsg::PivStatusUpdated(st.piv.status()));
                } else {
                    self.send(LiteMsg::RefreshAll);
                }
            }
            "account-sso-approved" => {
                if let Some(st) = self.state.get() {
                    let acc = ops::get_account_session(st);
                    self.send(LiteMsg::AccountUpdated(Ok(acc)));
                }
                self.send(LiteMsg::RefreshAll);
            }
            "app-update-progress" => {
                let ev = AppUpdateProgressEvent {
                    stage: payload
                        .get("stage")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned(),
                    version: payload
                        .get("version")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned(),
                    downloaded_bytes: payload
                        .get("downloadedBytes")
                        .or_else(|| payload.get("downloaded_bytes"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    total_bytes: payload
                        .get("totalBytes")
                        .or_else(|| payload.get("total_bytes"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    percent: payload
                        .get("percent")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0)
                        .min(100) as u8,
                    speed_bps: payload
                        .get("speedBps")
                        .or_else(|| payload.get("speed_bps"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    detail: payload
                        .get("detail")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_owned(),
                    run_id: payload
                        .get("runId")
                        .or_else(|| payload.get("run_id"))
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                    seq: payload
                        .get("seq")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0),
                };
                self.send(LiteMsg::UpdateProgress(ev));
            }
            _ => {}
        }
    }

    fn request_exit(&self, code: i32) {
        self.mark_quitting();
        self.send(LiteMsg::RequestExit(code));
    }

    fn mark_quitting(&self) {
        self.quitting.store(true, Ordering::Relaxed);
    }

    fn refresh_tray_and_guard(&self) {
        self.send(LiteMsg::RefreshAll);
    }

    fn show_main_window(&self, _section: Option<&str>) {
        self.send(LiteMsg::ShowMainWindow);
    }

    fn has_window(&self, label: &str) -> bool {
        label == "main" && self.window_open.load(Ordering::Relaxed)
    }

    fn is_window_visible(&self, label: &str) -> bool {
        label == "main" && self.window_visible.load(Ordering::Relaxed)
    }

    fn close_or_destroy_all_windows(&self) {
        self.mark_quitting();
        self.set_window_visibility(false, false);
        self.send(LiteMsg::RequestExit(0));
    }

    fn on_data_dir_ready(&self, _data_dir: &Path) {}

    fn spawn_app_sso_poller(
        &self,
        ticket_id: String,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
        expires_at_ms: u64,
    ) {
        #[cfg(not(feature = "cloud"))]
        {
            let _ = (ticket_id, shutdown_rx, expires_at_ms);
        }
        #[cfg(feature = "cloud")]
        {
            let mut shutdown_rx = shutdown_rx;
            let Some(state) = self.state.get().cloned() else {
                return;
            };
            let tx = self.tx.clone();
            let waker = self.waker.lock().ok().and_then(|g| g.clone());
            let remain_ms = expires_at_ms
                .saturating_sub(kuku_remote::now_epoch_ms())
                .max(5_000);
            kuku_remote_backend::spawn_bg(async move {
                let deadline =
                    tokio::time::Instant::now() + std::time::Duration::from_millis(remain_ms + 2_000);
                let mut ticker = tokio::time::interval(std::time::Duration::from_millis(1400));
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep_until(deadline) => break,
                        _ = ticker.tick() => {
                            if let Ok(res) = kuku_remote_backend::app_sso::poll_app_sso_flow(&state, &ticket_id).await {
                                let done = res.status != "pending";
                                let _ = tx.send(LiteMsg::AppSsoChallenge(Ok(res)));
                                if let Some(w) = &waker {
                                    w.wake();
                                }
                                if done {
                                    break;
                                }
                            }
                        }
                    }
                }
            });
        }
    }

    fn stop_agent_sessions(&self, stop_all: bool, reason: &str) {
        if let Some(st) = self.state.get() {
            if stop_all {
                let _ = ops::stop_all_agent_sessions_inner(st, reason);
            } else {
                let _ = ops::disconnect_active_agent_sessions_inner(st, reason);
            }
            self.send(LiteMsg::RefreshAll);
        }
    }

    fn force_sign_out_state(&self, reason: &str) -> bool {
        if let Some(st) = self.state.get() {
            let acc = ops::force_sign_out_state(st, reason);
            self.send(LiteMsg::AccountUpdated(Ok(acc)));
            true
        } else {
            false
        }
    }

    fn broadcast_ota_handoff(&self, new_version: &str, estimated_ms: u32) -> bool {
        if let Some(st) = self.state.get() {
            return kuku_remote_backend::ota_updater::broadcast_agent_handoff(
                st,
                new_version,
                estimated_ms,
            );
        }
        false
    }

    fn stop_host_network_handles(&self) {
        if let Some(st) = self.state.get() {
            kuku_remote_backend::ota_updater::stop_state_network_handles(st);
        }
    }

    fn is_lite_shell(&self) -> bool {
        true
    }
}

/// Core mutable state owned by the single `cpui::App` instance.
pub struct LiteAppState {
    pub rt: Arc<Runtime>,
    pub backend: Arc<RemoteAppState>,
    pub ui_port: Arc<LiteUiPort>,
    pub tx: UnboundedSender<LiteMsg>,
    pub waker: Option<Waker>,

    pub lang: Lang,
    pub dark_mode: bool,
    pub tab: Tab,
    pub pending_toasts: Vec<PendingToast>,

    // Live snapshots pulled from `kuku_remote_backend`
    pub host_status: AgentHostStatusView,
    pub trusted_controllers: Vec<TrustedControllerEntry>,
    pub account: AccountSessionView,
    pub mesh_nodes: Vec<MeshNodeSummary>,
    pub official_relays: Vec<OfficialRelayNodeCert>,
    pub self_hosted_relays: Vec<SelfHostedRelayNode>,
    pub private_cloud: PrivateCloudStatusView,
    pub proxy_settings: NetworkProxySettingsView,
    pub proxy_test_result: Option<NetworkProxyTestResult>,
    pub permissions: Option<DesktopPermissionStatus>,
    pub macos_prelogin: Option<MacosPreloginStatus>,
    pub windows_prelogin: Option<WindowsPreloginStatus>,
    pub linux_prelogin: Option<LinuxPreloginStatus>,
    #[cfg(feature = "cloud")]
    pub update_check: Option<AppUpdateCheckView>,
    #[cfg(feature = "cloud")]
    pub skipped_update_version: Option<String>,
    pub update_progress: Option<AppUpdateProgressEvent>,
    pub diag_snapshot: Option<kuku_proto::DiagnosticLogSnapshot>,

    // Host tab inputs
    pub device_name_input: String,
    #[cfg(feature = "cloud")]
    pub rename_device_target_id: Option<String>,
    #[cfg(feature = "cloud")]
    pub rename_device_input: String,
    pub static_pin_input: String,
    pub dynamic_token_toggle: bool,
    pub manual_approval_toggle: bool,
    pub same_account_verify_toggle: bool,
    pub lan_only_toggle: bool,
    pub lan_allow_overlay_toggle: bool,
    pub require_piv_hardware_controller_toggle: bool,
    pub host_totp_setup: Option<kuku_remote_backend::HostTotpSetupView>,
    pub host_totp_password_input: String,
    pub host_totp_code_input: String,
    pub host_totp_recovery_input: String,
    pub host_totp_last_recovery_codes: Vec<String>,
    pub host_totp_require_trusted_toggle: bool,
    pub host_totp_require_piv_toggle: bool,
    pub host_totp_require_same_account_toggle: bool,
    pub host_min_direct_encryption_mode: String,
    pub allow_terminal_toggle: bool,
    pub allow_power_toggle: bool,
    pub filesystem_scope: String,
    pub win_host_elevate_prompt_open: bool,
    pub mcp_allowed_toggle: bool,
    pub allow_host_hybrid_gfx_toggle: bool,
    #[cfg(target_os = "windows")]
    pub win_encoder_pref: kuku_remote::win_enc::HostVideoEncoderPreference,
    #[cfg(target_os = "windows")]
    pub win_video_adapters: Vec<kuku_remote::win_enc::HostVideoAdapterInfo>,
    #[cfg(target_os = "windows")]
    pub win_adapters_loaded: bool,
    #[cfg(target_os = "windows")]
    pub win_adapters_rx:
        Option<std::sync::mpsc::Receiver<Vec<kuku_remote::win_enc::HostVideoAdapterInfo>>>,
    pub mcp_exec_toggle: bool,
    pub mcp_read_toggle: bool,
    pub mcp_write_toggle: bool,
    pub wol_readiness: Option<kuku_remote::wol::LocalWolReadinessReport>,
    pub wol_setup_result: Option<kuku_remote::wol::LocalWolOsSetupResult>,
    pub wol_verify_result: Option<kuku_remote::wol::LocalWolVerifyResult>,
    pub wol_selected_macs: Vec<String>,
    pub wol_bios_confirmed: bool,
    pub wol_enabled_toggle: bool,

    // Account tab inputs
    #[cfg(feature = "cloud")]
    pub email_input: String,
    #[cfg(feature = "cloud")]
    pub password_input: String,
    #[cfg(feature = "cloud")]
    pub display_name_input: String,
    #[cfg(feature = "cloud")]
    pub auth_context: Option<kuku_proto::CloudAuthContextResponse>,
    #[cfg(feature = "cloud")]
    pub auth_context_loaded: bool,
    #[cfg(feature = "cloud")]
    pub email_code_input: String,
    #[cfg(feature = "cloud")]
    pub login_with_email_code: bool,
    #[cfg(feature = "cloud")]
    pub email_code_cooldown_until_ms: u64,
    #[cfg(feature = "cloud")]
    pub mfa_challenge_token: Option<String>,
    #[cfg(feature = "cloud")]
    pub mfa_email_hint: String,
    #[cfg(feature = "cloud")]
    pub mfa_cloud_url: String,
    #[cfg(feature = "cloud")]
    pub mfa_code_input: String,
    #[cfg(feature = "cloud")]
    pub mfa_use_recovery: bool,
    #[cfg(feature = "cloud")]
    pub temporary_trust_toggle: bool,
    #[cfg(feature = "cloud")]
    pub qr_challenge: Option<DesktopQrLoginChallengeView>,
    #[cfg(feature = "cloud")]
    pub app_sso_challenge: Option<AppSsoChallengeView>,
    #[cfg(feature = "cloud")]
    pub qr_poll_shutdown: Option<tokio::sync::watch::Sender<bool>>,
    #[cfg(feature = "cloud")]
    pub account_totp_enabled: Option<bool>,
    #[cfg(feature = "cloud")]
    pub account_totp_loading: bool,
    #[cfg(feature = "cloud")]
    pub session_prefs_sync_totp_code_input: String,
    #[cfg(feature = "cloud")]
    pub session_prefs_sync_totp_use_recovery: bool,
    #[cfg(feature = "cloud")]
    pub session_prefs_sync_passphrase_input: String,
    #[cfg(feature = "cloud")]
    pub session_prefs_sync_needs_unlock: bool,
    #[cfg(feature = "cloud")]
    pub last_merged_session_prefs_ts: u64,
    #[cfg(feature = "cloud")]
    pub session_prefs_decrypt_inflight_ts: u64,
    #[cfg(feature = "cloud")]
    pub qr_poll_active_id: Option<String>,

    // Relay & Proxy inputs
    pub editing_relay_id: Option<String>,
    pub new_relay_name: String,
    pub new_relay_url: String,
    pub new_relay_token: String,
    pub new_relay_pubkey: String,
    pub new_relay_conn_mode: String,
    pub new_relay_link_mode: String,
    pub relay_bundle_input: String,
    pub relay_passphrase_input: String,
    pub relay_probe_results: HashMap<String, kuku_remote::SelfHostedRelayProbeResult>,
    pub proxy_mode_choice: usize,
    pub proxy_custom_url_input: String,
    pub proxy_control_only_toggle: bool,
    pub proxy_bypass_input: String,
    pub direct_encryption_mode: String,
    pub allow_wan_p2p_unencrypted_toggle: bool,
    pub preferred_self_hosted_relay_id: String,
    pub preferred_official_relay_id: String,
    pub prefer_official_relay_only: bool,
    pub connection_route_mode: String,
    pub relay_transport_mode: String,
    pub relay_disable_dscp: bool,
    pub relay_rtts: HashMap<String, Option<u32>>,

    // Service tab inputs
    pub launch_at_login_toggle: bool,
    pub close_to_tray_toggle: bool,
    /// Lite-only close-button preference (`false` = closing the main window exits cleanly;
    /// `true` = minimize to tray on close when tray is available).
    pub lite_hide_to_tray: bool,
    pub silent_autostart_toggle: bool,
    pub remember_hosting_toggle: bool,
    pub diag_warn_only: bool,
    pub busy_flags: HashMap<&'static str, bool>,

    // Controller tab state & active viewer session
    pub bookmarks: Vec<SavedHostBookmark>,
    pub lan_peers: Vec<DiscoveredPeer>,
    pub connect_mode: ConnectMode,
    pub device_search_input: String,
    #[cfg(feature = "cloud")]
    pub device_filter: DeviceFilter,
    pub direct_addr_input: String,
    pub direct_pin_input: String,
    pub peer_code_input: String,
    pub selected_relay_idx: usize,
    pub remote_sessions: Vec<ActiveRemoteSession>,
    pub active_remote_host_id: Option<String>,
    pub preferred_endpoints: HashMap<String, String>,
    pub device_route_overrides: HashMap<String, kuku_remote::p2p_config::ConnectionRouteMode>,
    pub endpoint_probes: HashMap<String, Vec<kuku_remote::DirectEndpointProbeResult>>,
    pub endpoint_probing: HashSet<String>,
    pub last_mesh_connect_attempt: Option<(MeshNodeSummary, Option<String>)>,
    pub failed_connect_ctx: Option<FailedConnectContext>,
    pub connecting_target_key: Option<String>,
    pub custom_endpoint_draft: String,
    pub prev_mouse_buttons: u8,
    pub prev_mouse_norm: Option<(i32, i32)>,
    pub remote_fullscreen: bool,
    pub remote_view_show_hub: bool,
    pub remote_hud_hidden: bool,
    pub remote_hud_hover_revealed: bool,
    pub remote_hud_popover_open: bool,
    pub remote_hud_bottom_px: Option<f32>,
    pub remote_needs_focus: bool,
    pub piv_status: PivRuntimeStatusView,
    pub piv_card: Option<PivDetectedCardView>,
    pub piv_pin_input: String,
    pub piv_provision_pin_input: String,
    pub piv_force_retry: bool,
    pub piv_sync_passphrase: String,
    #[cfg(feature = "cloud")]
    pub piv_provision_dir: String,
    #[cfg(feature = "cloud")]
    pub piv_provision_label: String,
    pub last_piv_poll_ms: u64,
    #[cfg(feature = "readme-demo")]
    pub demo_active: bool,
    #[cfg(feature = "readme-demo")]
    pub demo_krp_port: Option<u16>,
}

/// Returns `(slot_idx, replace_existing)` when attaching a remote session tab.
pub(crate) fn plan_remote_tab_attach(host_ids: &[&str], new_host_id: &str) -> (usize, bool) {
    if let Some(pos) = host_ids.iter().position(|id| *id == new_host_id) {
        (pos, true)
    } else {
        (host_ids.len(), false)
    }
}

/// Returns the promoted active `host_id` after removing the session at `removed_pos`.
pub(crate) fn next_active_host_after_remove(
    remaining_host_ids: &[&str],
    removed_pos: usize,
    removed_was_active: bool,
    current_active_host_id: Option<&str>,
) -> Option<String> {
    if remaining_host_ids.is_empty() {
        return None;
    }
    if removed_was_active {
        let next_idx = removed_pos.min(remaining_host_ids.len() - 1);
        Some(remaining_host_ids[next_idx].to_owned())
    } else if let Some(cur) = current_active_host_id
        && remaining_host_ids.contains(&cur)
    {
        Some(cur.to_owned())
    } else {
        Some(remaining_host_ids[0].to_owned())
    }
}

impl LiteAppState {
    pub fn new(
        rt: Arc<Runtime>,
        backend: Arc<RemoteAppState>,
        ui_port: Arc<LiteUiPort>,
        tx: UnboundedSender<LiteMsg>,
    ) -> Self {
        let host_status = ops::get_agent_host_status_inner(&backend);
        let account = ops::get_account_session(&backend);
        let ui_prefs = ops::get_ui_preferences(&backend);
        let dark_mode = ui_prefs.theme.as_deref() != Some("light");
        let lang = ui_prefs
            .language
            .as_deref()
            .map(|s| Lang::from_tag(Some(s)))
            .unwrap_or_else(crate::i18n::detect_os_locale);
        let self_hosted_relays = ops::list_self_hosted_relays(&backend);
        let private_cloud = ops::get_private_cloud_config(&backend);
        let proxy_settings = ops::get_network_proxy_settings(&backend);
        let proxy_mode_choice = match proxy_settings.mode {
            NetworkProxyMode::System => 0,
            NetworkProxyMode::Direct => 1,
            NetworkProxyMode::Custom => 2,
        };
        let trusted_controllers = ops::list_trusted_controllers(&backend);
        let bookmarks = ops::list_bookmarks(&backend);
        let piv_status = backend.piv.status();
        #[cfg(feature = "cloud")]
        let skipped_update_version = load_skipped_update_version(&backend.data_dir);

        let (preferred_endpoints, device_route_overrides) =
            load_lite_endpoint_prefs(&backend.data_dir);
        Self {
            rt,
            backend: Arc::clone(&backend),
            ui_port,
            tx,
            waker: None,
            lang,
            dark_mode,
            tab: Tab::Remote,
            pending_toasts: Vec::new(),

            device_name_input: host_status.host_name.clone(),
            #[cfg(feature = "cloud")]
            rename_device_target_id: None,
            #[cfg(feature = "cloud")]
            rename_device_input: String::new(),
            static_pin_input: String::new(),
            dynamic_token_toggle: host_status.dynamic_token_enabled,
            manual_approval_toggle: host_status.manual_approval_enabled,
            same_account_verify_toggle: host_status.require_verify_for_same_account,
            lan_only_toggle: host_status.lan_only_mode,
            lan_allow_overlay_toggle: host_status.lan_allow_overlay_mesh,
            require_piv_hardware_controller_toggle: host_status.require_piv_hardware_controller,
            host_totp_setup: None,
            host_totp_password_input: String::new(),
            host_totp_code_input: String::new(),
            host_totp_recovery_input: String::new(),
            host_totp_last_recovery_codes: Vec::new(),
            host_totp_require_trusted_toggle: host_status.require_totp_for_trusted,
            host_totp_require_piv_toggle: host_status.require_totp_even_with_piv,
            host_totp_require_same_account_toggle: host_status.require_totp_for_same_account,
            host_min_direct_encryption_mode: ui_prefs.host_min_direct_encryption_mode.clone(),
            allow_terminal_toggle: host_status.allow_remote_terminal,
            allow_power_toggle: host_status.allow_guest_power_control,
            filesystem_scope: if host_status.filesystem_scope.is_empty() {
                "full_filesystem".to_owned()
            } else {
                host_status.filesystem_scope.clone()
            },
            win_host_elevate_prompt_open: false,
            mcp_allowed_toggle: host_status.mcp_allowed,
            allow_host_hybrid_gfx_toggle: host_status.allow_host_hybrid_gfx,
            #[cfg(target_os = "windows")]
            win_encoder_pref: ops::get_host_video_encoder_preference(&backend),
            #[cfg(target_os = "windows")]
            win_video_adapters: Vec::new(),
            #[cfg(target_os = "windows")]
            win_adapters_loaded: false,
            #[cfg(target_os = "windows")]
            win_adapters_rx: None,
            mcp_exec_toggle: host_status.mcp_allow_terminal_exec,
            mcp_read_toggle: host_status.mcp_allow_file_read,
            mcp_write_toggle: host_status.mcp_allow_file_write,
            wol_readiness: None,
            wol_setup_result: None,
            wol_verify_result: None,
            wol_selected_macs: host_status.wol_selected_macs.clone(),
            wol_bios_confirmed: host_status.wol_bios_confirmed,
            wol_enabled_toggle: host_status.wol_enabled,

            #[cfg(feature = "cloud")]
            email_input: account.email.clone().unwrap_or_default(),
            #[cfg(feature = "cloud")]
            password_input: String::new(),
            #[cfg(feature = "cloud")]
            display_name_input: account.display_name.clone().unwrap_or_default(),
            #[cfg(feature = "cloud")]
            auth_context: None,
            #[cfg(feature = "cloud")]
            auth_context_loaded: false,
            #[cfg(feature = "cloud")]
            email_code_input: String::new(),
            #[cfg(feature = "cloud")]
            login_with_email_code: false,
            #[cfg(feature = "cloud")]
            email_code_cooldown_until_ms: 0,
            #[cfg(feature = "cloud")]
            mfa_challenge_token: None,
            #[cfg(feature = "cloud")]
            mfa_email_hint: String::new(),
            #[cfg(feature = "cloud")]
            mfa_cloud_url: String::new(),
            #[cfg(feature = "cloud")]
            mfa_code_input: String::new(),
            #[cfg(feature = "cloud")]
            mfa_use_recovery: false,
            #[cfg(feature = "cloud")]
            temporary_trust_toggle: account.trust_mode == "temporary",
            #[cfg(feature = "cloud")]
            qr_challenge: None,
            #[cfg(feature = "cloud")]
            app_sso_challenge: None,
            #[cfg(feature = "cloud")]
            qr_poll_shutdown: None,
            #[cfg(feature = "cloud")]
            qr_poll_active_id: None,
            #[cfg(feature = "cloud")]
            account_totp_enabled: None,
            #[cfg(feature = "cloud")]
            account_totp_loading: false,
            #[cfg(feature = "cloud")]
            session_prefs_sync_totp_code_input: String::new(),
            #[cfg(feature = "cloud")]
            session_prefs_sync_totp_use_recovery: false,
            #[cfg(feature = "cloud")]
            session_prefs_sync_passphrase_input: ops::get_session_prefs_sync_passphrase(&backend)
                .unwrap_or_default(),
            #[cfg(feature = "cloud")]
            session_prefs_sync_needs_unlock: false,
            #[cfg(feature = "cloud")]
            last_merged_session_prefs_ts: 0,
            #[cfg(feature = "cloud")]
            session_prefs_decrypt_inflight_ts: 0,

            editing_relay_id: None,
            new_relay_name: String::new(),
            new_relay_url: String::new(),
            new_relay_token: String::new(),
            new_relay_pubkey: String::new(),
            new_relay_conn_mode: "auto".to_owned(),
            new_relay_link_mode: "auto".to_owned(),
            relay_bundle_input: String::new(),
            relay_passphrase_input: ops::get_relay_sync_passphrase(&backend).unwrap_or_default(),
            relay_probe_results: HashMap::new(),
            proxy_mode_choice,
            proxy_custom_url_input: proxy_settings.custom_url.clone(),
            proxy_control_only_toggle: proxy_settings.control_plane_only,
            proxy_bypass_input: proxy_settings.bypass_hosts.clone(),
            direct_encryption_mode: ui_prefs.direct_encryption_mode.clone(),
            allow_wan_p2p_unencrypted_toggle: ui_prefs.allow_wan_p2p_unencrypted,
            preferred_self_hosted_relay_id: ui_prefs
                .preferred_self_hosted_relay_id
                .clone()
                .unwrap_or_default(),
            preferred_official_relay_id: ui_prefs
                .preferred_official_relay_id
                .clone()
                .unwrap_or_default(),
            prefer_official_relay_only: ui_prefs.prefer_official_relay_only,
            connection_route_mode: ui_prefs.connection_route_mode.clone(),
            relay_transport_mode: ui_prefs.relay_transport_mode.clone(),
            relay_disable_dscp: ui_prefs.relay_disable_dscp,
            relay_rtts: HashMap::new(),

            launch_at_login_toggle: host_status.launch_at_login,
            close_to_tray_toggle: host_status.close_to_tray,
            lite_hide_to_tray: ui_prefs.lite_hide_to_tray,
            silent_autostart_toggle: host_status.silent_autostart,
            remember_hosting_toggle: host_status.remember_hosting_state,
            diag_warn_only: false,

            host_status,
            trusted_controllers,
            account,
            mesh_nodes: Vec::new(),
            official_relays: Vec::new(),
            self_hosted_relays,
            private_cloud,
            proxy_settings,
            proxy_test_result: None,
            permissions: None,
            macos_prelogin: None,
            windows_prelogin: None,
            linux_prelogin: None,
            #[cfg(feature = "cloud")]
            update_check: None,
            #[cfg(feature = "cloud")]
            skipped_update_version,
            update_progress: None,
            diag_snapshot: None,
            busy_flags: HashMap::new(),

            bookmarks,
            lan_peers: Vec::new(),
            connect_mode: ConnectMode::Direct,
            device_search_input: String::new(),
            #[cfg(feature = "cloud")]
            device_filter: DeviceFilter::All,
            direct_addr_input: String::new(),
            direct_pin_input: String::new(),
            peer_code_input: String::new(),
            selected_relay_idx: 0,
            remote_sessions: Vec::new(),
            active_remote_host_id: None,
            preferred_endpoints,
            device_route_overrides,
            endpoint_probes: HashMap::new(),
            endpoint_probing: HashSet::new(),
            last_mesh_connect_attempt: None,
            failed_connect_ctx: None,
            connecting_target_key: None,
            custom_endpoint_draft: String::new(),
            prev_mouse_buttons: 0,
            prev_mouse_norm: None,
            remote_fullscreen: false,
            remote_view_show_hub: false,
            remote_hud_hidden: false,
            remote_hud_hover_revealed: false,
            remote_hud_popover_open: false,
            remote_hud_bottom_px: None,
            remote_needs_focus: false,
            piv_status,
            piv_card: None,
            piv_pin_input: String::new(),
            piv_provision_pin_input: String::new(),
            piv_force_retry: false,
            piv_sync_passphrase: String::new(),
            #[cfg(feature = "cloud")]
            piv_provision_dir: String::new(),
            #[cfg(feature = "cloud")]
            piv_provision_label: String::new(),
            last_piv_poll_ms: 0,
            #[cfg(feature = "readme-demo")]
            demo_active: false,
            #[cfg(feature = "readme-demo")]
            demo_krp_port: None,
        }
    }

    pub fn zeroize_sensitive_ram(&mut self) {
        self.mesh_nodes.clear();
        for bm in &mut self.bookmarks {
            if let Some(ref mut pin) = bm.security_pin {
                kuku_remote::zeroize_string(pin);
            }
        }
        self.bookmarks.clear();
        for r in &mut self.self_hosted_relays {
            if let Some(ref mut tok) = r.access_token {
                kuku_remote::zeroize_string(tok);
            }
        }
        self.self_hosted_relays.clear();
        kuku_remote::zeroize_string(&mut self.private_cloud.ws_url);
        kuku_remote::zeroize_string(&mut self.private_cloud.peer_code);
        kuku_remote::zeroize_string(&mut self.private_cloud.device_id);
        self.private_cloud = PrivateCloudStatusView::default();
        self.editing_relay_id = None;
        self.relay_probe_results.clear();
        self.lan_peers.clear();
        kuku_remote::zeroize_string(&mut self.proxy_settings.custom_url);
        kuku_remote::zeroize_string(&mut self.proxy_settings.bypass_hosts);
        if let Some(ref mut det) = self.proxy_settings.detected_system_proxy {
            kuku_remote::zeroize_string(det);
        }
        self.proxy_settings = NetworkProxySettingsView {
            mode: NetworkProxyMode::System,
            custom_url: String::new(),
            control_plane_only: false,
            bypass_hosts: String::new(),
            detected_system_proxy: None,
        };
        self.diag_snapshot = None;
        self.relay_rtts.clear();
        self.connecting_target_key = None;
        self.remote_view_show_hub = false;
        self.preferred_self_hosted_relay_id.clear();
        self.preferred_official_relay_id.clear();
        kuku_remote::zeroize_string(&mut self.direct_pin_input);
        kuku_remote::zeroize_string(&mut self.piv_pin_input);
        kuku_remote::zeroize_string(&mut self.piv_provision_pin_input);
        kuku_remote::zeroize_string(&mut self.piv_sync_passphrase);
        #[cfg(feature = "cloud")]
        kuku_remote::zeroize_string(&mut self.password_input);
        kuku_remote::zeroize_string(&mut self.static_pin_input);
        kuku_remote::zeroize_string(&mut self.new_relay_token);
        kuku_remote::zeroize_string(&mut self.relay_passphrase_input);
        kuku_remote::zeroize_string(&mut self.proxy_custom_url_input);
        #[cfg(feature = "cloud")]
        {
            kuku_remote::zeroize_string(&mut self.session_prefs_sync_passphrase_input);
            kuku_remote::zeroize_string(&mut self.session_prefs_sync_totp_code_input);
            self.session_prefs_decrypt_inflight_ts = 0;
        }
        kuku_remote::clear_portable_ram_session_prefs_passphrase();
        crate::host_display_prefs::clear_portable_ram_host_display_prefs();
    }

    pub fn is_busy(&self, key: &str) -> bool {
        self.busy_flags.get(key).copied().unwrap_or(false)
    }

    pub fn set_busy(&mut self, key: &'static str, busy: bool) {
        self.busy_flags.insert(key, busy);
    }

    pub fn begin_remote_connect(&mut self, target_key: impl Into<String>) {
        self.busy_flags.insert("remote_connect", true);
        self.connecting_target_key = Some(target_key.into());
    }

    pub fn clear_remote_connect_busy(&mut self) {
        self.busy_flags.insert("remote_connect", false);
        self.connecting_target_key = None;
    }

    pub fn is_connecting_target(&self, key: &str) -> bool {
        self.is_busy("remote_connect") && self.connecting_target_key.as_deref() == Some(key)
    }

    pub fn toast(&mut self, msg: impl Into<String>, is_error: bool) {
        let raw = msg.into();
        let message = if is_error {
            localize_lite_error(self.lang, &raw)
        } else {
            raw
        };
        self.pending_toasts.push(PendingToast { message, is_error });
    }

    #[cfg(feature = "cloud")]
    pub fn stop_qr_poller(&mut self) {
        if let Some(tx) = self.qr_poll_shutdown.take() {
            let _ = tx.send(true);
        }
        self.qr_poll_active_id = None;
    }

    #[cfg(not(feature = "cloud"))]
    pub fn stop_qr_poller(&mut self) {}

    #[cfg(feature = "cloud")]
    pub fn ensure_qr_poller(&mut self, qr_id: &str, expires_at_ms: u64, status: &str) {
        let should_poll = matches!(status, "pending" | "scanned");
        if !should_poll {
            self.stop_qr_poller();
            return;
        }
        if self.qr_poll_active_id.as_deref() == Some(qr_id) && self.qr_poll_shutdown.is_some() {
            return;
        }
        self.stop_qr_poller();
        let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
        self.qr_poll_shutdown = Some(shutdown_tx);
        self.qr_poll_active_id = Some(qr_id.to_owned());

        let backend = Arc::clone(&self.backend);
        let tx = self.tx.clone();
        let ui_port = Arc::clone(&self.ui_port);
        let poll_qr_id = qr_id.to_owned();
        let remain_ms = expires_at_ms
            .saturating_sub(kuku_remote::now_epoch_ms())
            .max(5_000);
        self.rt.spawn(async move {
            let deadline =
                tokio::time::Instant::now() + std::time::Duration::from_millis(remain_ms + 5_000);
            let mut ticker = tokio::time::interval(std::time::Duration::from_millis(1500));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = tokio::time::sleep_until(deadline) => {
                        break;
                    }
                    _ = ticker.tick() => {
                        let res = ops::poll_desktop_qr_login(poll_qr_id.clone(), &backend).await;
                        let done = match &res {
                            Ok(view) => {
                                view.session.is_some()
                                    || !matches!(view.status.as_str(), "pending" | "scanned")
                            }
                            Err(_) => false,
                        };
                        let _ = tx.send(LiteMsg::QrPolled(res));
                        ui_port.wake();
                        if done {
                            break;
                        }
                    }
                }
            }
        });
    }

    pub fn spawn_backend<F>(&self, task: F)
    where
        F: Future<Output = LiteMsg> + Send + 'static,
    {
        let tx = self.tx.clone();
        let ui_port = Arc::clone(&self.ui_port);
        self.rt.spawn(async move {
            let msg = task.await;
            let _ = tx.send(msg);
            ui_port.wake();
        });
    }

    #[cfg(feature = "cloud")]
    pub fn handle_account_session_prefs_sync_updated(&mut self) {
        if !self.account.signed_in || self.account.trust_mode == "temporary" {
            self.account_totp_enabled = None;
            self.account_totp_loading = false;
            self.session_prefs_sync_needs_unlock = false;
            self.last_merged_session_prefs_ts = 0;
            self.session_prefs_decrypt_inflight_ts = 0;
            return;
        }
        if self.account_totp_enabled.is_none() && !self.account_totp_loading {
            self.account_totp_loading = true;
            let b = Arc::clone(&self.backend);
            self.spawn_backend(async move {
                LiteMsg::TotpStatusLoaded(ops::get_account_totp_2fa_status(&b).await)
            });
        }
        if crate::host_display_prefs::load_lite_cloud_sync_opt_out(&self.backend.data_dir) {
            return;
        }
        let Some(env) = crate::host_display_prefs::inspect_cloud_session_prefs_envelope(
            self.account.client_prefs_json.as_deref(),
        ) else {
            self.session_prefs_sync_needs_unlock = false;
            return;
        };
        if !env.enabled {
            self.session_prefs_sync_needs_unlock = false;
            return;
        }
        if env.auth_mode == "totp" {
            self.session_prefs_sync_needs_unlock = false;
            if let Some(ref bundle) = env.bundle
                && env.updated_at_ms > self.last_merged_session_prefs_ts
            {
                self.last_merged_session_prefs_ts = env.updated_at_ms;
                let _ = crate::host_display_prefs::merge_cloud_session_prefs_into_lite(
                    &self.backend.data_dir,
                    bundle,
                );
            }
            return;
        }
        if env.auth_mode == "passphrase"
            && let Some(enc) = env.encrypted_bundle
        {
            if env.updated_at_ms <= self.last_merged_session_prefs_ts
                && !self.session_prefs_sync_needs_unlock
            {
                return;
            }
            if self.session_prefs_decrypt_inflight_ts == env.updated_at_ms {
                return;
            }
            let Some(pass) = ops::get_session_prefs_sync_passphrase(&self.backend) else {
                self.session_prefs_sync_needs_unlock = true;
                return;
            };
            let updated_at_ms = env.updated_at_ms;
            let data_dir = self.backend.data_dir.clone();
            self.session_prefs_decrypt_inflight_ts = updated_at_ms;
            self.spawn_backend(async move {
                let unlocked = tokio::task::spawn_blocking(move || {
                    let Ok(json) = kuku_remote::decrypt_session_prefs_bundle(&enc, &pass) else {
                        return false;
                    };
                    let Ok(bundle) = serde_json::from_str::<
                        crate::host_display_prefs::SyncedSessionPrefsBundleV1,
                    >(&json) else {
                        return false;
                    };
                    let _ = crate::host_display_prefs::merge_cloud_session_prefs_into_lite(
                        &data_dir, &bundle,
                    );
                    true
                })
                .await
                .unwrap_or(false);
                LiteMsg::SessionPrefsDecryptDone {
                    updated_at_ms,
                    unlocked,
                }
            });
        }
    }

    #[cfg(feature = "cloud")]
    pub fn schedule_lite_session_prefs_cloud_push(&mut self) {
        if !self.account.signed_in
            || self.account.trust_mode == "temporary"
            || self.session_prefs_sync_needs_unlock
            || crate::host_display_prefs::load_lite_cloud_sync_opt_out(&self.backend.data_dir)
        {
            return;
        }
        let Some(env) = crate::host_display_prefs::inspect_cloud_session_prefs_envelope(
            self.account.client_prefs_json.as_deref(),
        ) else {
            return;
        };
        if !env.enabled {
            return;
        }
        let pass_opt = if env.auth_mode == "passphrase" {
            ops::get_session_prefs_sync_passphrase(&self.backend)
        } else {
            None
        };
        if env.auth_mode == "passphrase" && pass_opt.is_none() {
            return;
        }
        let prev_json = self.account.client_prefs_json.clone();
        let auth_mode = env.auth_mode;
        let b = Arc::clone(&self.backend);
        self.spawn_backend(async move {
            let data_dir = b.data_dir.clone();
            let built = tokio::task::spawn_blocking(move || {
                crate::host_display_prefs::build_updated_client_prefs_json_with_session_sync(
                    prev_json.as_deref(),
                    &data_dir,
                    true,
                    &auth_mode,
                    pass_opt.as_deref(),
                    false,
                )
            })
            .await;
            let next_json = match built {
                Ok(Ok(j)) => j,
                _ => return LiteMsg::SessionPrefsCloudSynced(Err("偏好打包失败".to_owned())),
            };
            LiteMsg::SessionPrefsCloudSynced(
                ops::update_account_client_prefs_json(next_json, &b)
                    .await
                    .map(|acc| (acc, String::new())),
            )
        });
    }

    pub fn sync_relay_prefs_from_ui_prefs(
        &mut self,
        ui_prefs: &kuku_remote_backend::UiPreferencesView,
    ) {
        self.preferred_self_hosted_relay_id = ui_prefs
            .preferred_self_hosted_relay_id
            .clone()
            .unwrap_or_default();
        self.preferred_official_relay_id = ui_prefs
            .preferred_official_relay_id
            .clone()
            .unwrap_or_default();
        self.prefer_official_relay_only = ui_prefs.prefer_official_relay_only;
        self.connection_route_mode = ui_prefs.connection_route_mode.clone();
        self.relay_transport_mode = ui_prefs.relay_transport_mode.clone();
        self.relay_disable_dscp = ui_prefs.relay_disable_dscp;
    }

    pub fn effective_self_hosted_relay_id(&self) -> String {
        resolve_effective_self_hosted_relay_id(
            &self.preferred_self_hosted_relay_id,
            &self.self_hosted_relays,
        )
    }

    pub fn active_relay_summary(&self) -> String {
        format_active_relay_summary(
            self.lang,
            &self.effective_self_hosted_relay_id(),
            &self.preferred_official_relay_id,
            &self.self_hosted_relays,
            &self.official_relays,
        )
    }

    pub fn select_preferred_self_hosted_relay(&mut self, id: String) {
        let trimmed = id.trim().to_owned();
        self.preferred_self_hosted_relay_id = trimmed.clone();
        let saved = ops::sync_ui_preferences_patch(
            kuku_remote_backend::UiPreferencesPatch {
                preferred_self_hosted_relay_id: Some(&trimmed),
                ..Default::default()
            },
            &self.backend,
        );
        self.sync_relay_prefs_from_ui_prefs(&saved);
        self.private_cloud = ops::get_private_cloud_config(&self.backend);
    }

    #[cfg(feature = "cloud")]
    pub fn select_preferred_official_relay(&mut self, node_id: String) {
        let trimmed = node_id.trim().to_owned();
        let eff_sh = self.effective_self_hosted_relay_id();
        let overriding_sh =
            !eff_sh.is_empty() && eff_sh != kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID;
        let next_sh_override = if overriding_sh && !trimmed.is_empty() {
            Some(kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID)
        } else {
            None
        };
        self.preferred_official_relay_id = trimmed.clone();
        if let Some(sh) = next_sh_override {
            self.preferred_self_hosted_relay_id = sh.to_owned();
        }
        let saved = ops::sync_ui_preferences_patch(
            kuku_remote_backend::UiPreferencesPatch {
                preferred_official_relay_id: Some(&trimmed),
                preferred_self_hosted_relay_id: next_sh_override,
                ..Default::default()
            },
            &self.backend,
        );
        self.sync_relay_prefs_from_ui_prefs(&saved);
        if next_sh_override.is_some() {
            self.toast(
                self.lang.pick(
                    "已切换到官方中继并选中指定节点",
                    "Switched priority to Official Relay with selected node",
                ),
                false,
            );
        }
    }

    pub fn probe_all_relay_rtts(&mut self) {
        if self.is_busy("relay_probe") {
            return;
        }
        let mut endpoints: Vec<(String, String)> = Vec::new();
        for node in &self.official_relays {
            endpoints.push((node.node_id.clone(), node.ws_url.clone()));
        }
        for node in &self.self_hosted_relays {
            endpoints.push((node.id.clone(), node.ws_url.clone()));
        }
        if endpoints.is_empty() {
            self.toast(
                self.lang.pick(
                    "暂无可测速的中继节点，请先登录或添加节点",
                    "No relay nodes available to probe yet",
                ),
                false,
            );
            return;
        }
        self.set_busy("relay_probe", true);
        self.spawn_backend(async move {
            LiteMsg::RelayRtts(ops::probe_relay_nodes_rtt(endpoints).await)
        });
    }

    pub fn set_preferred_endpoint(&mut self, device_id: &str, addr: Option<String>) {
        let key = device_id.trim();
        if key.is_empty() {
            return;
        }
        match addr.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
            Some(clean) => {
                self.preferred_endpoints.insert(key.to_owned(), clean);
                if self.device_route_overrides.get(key)
                    == Some(&kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay)
                {
                    self.device_route_overrides.remove(key);
                }
            }
            None => {
                self.preferred_endpoints.remove(key);
            }
        }
        save_lite_endpoint_prefs(
            &self.backend.data_dir,
            &self.preferred_endpoints,
            &self.device_route_overrides,
        );
    }

    pub fn set_device_route_override(
        &mut self,
        device_id: &str,
        mode: Option<kuku_remote::p2p_config::ConnectionRouteMode>,
    ) {
        let key = device_id.trim();
        if key.is_empty() {
            return;
        }
        match mode {
            Some(m) => {
                self.device_route_overrides.insert(key.to_owned(), m);
                if m == kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay {
                    self.preferred_endpoints.remove(key);
                }
            }
            None => {
                self.device_route_overrides.remove(key);
            }
        }
        save_lite_endpoint_prefs(
            &self.backend.data_dir,
            &self.preferred_endpoints,
            &self.device_route_overrides,
        );
    }

    pub fn collect_device_endpoints(
        &self,
        node: &MeshNodeSummary,
        active_addr: Option<&str>,
    ) -> Vec<LiteEndpointCandidate> {
        let default_port = if node.krp_port > 0 {
            node.krp_port
        } else {
            kuku_proto::DEFAULT_KRP_PORT
        };
        let active_norm = active_addr
            .and_then(|a| kuku_remote::normalize_pinned_direct_addr(a, default_port));
        let mut seen: Vec<LiteEndpointCandidate> = Vec::new();
        let mut push_raw = |raw: &str, kind_override: Option<&'static str>| {
            let Some(norm) = kuku_remote::normalize_pinned_direct_addr(raw, default_port) else {
                return;
            };
            let clean_norm = norm.strip_prefix("udp://").unwrap_or(&norm).to_owned();
            let is_active = active_norm
                .as_deref()
                .map(|a| a.strip_prefix("udp://").unwrap_or(a))
                .is_some_and(|a| a.eq_ignore_ascii_case(&clean_norm));
            if let Some(existing) = seen
                .iter_mut()
                .find(|c| c.addr.eq_ignore_ascii_case(&clean_norm))
            {
                if is_active {
                    existing.is_active = true;
                }
                return;
            }
            let suffix = format!(":{default_port}");
            let display_addr = clean_norm
                .strip_suffix(&suffix)
                .map(|h| {
                    h.strip_prefix('[')
                        .and_then(|s| s.strip_suffix(']'))
                        .unwrap_or(h)
                        .to_owned()
                })
                .unwrap_or_else(|| clean_norm.clone());
            let kind_label = if let Some(k) = kind_override {
                k
            } else if kuku_remote::is_overlay_peer_desc(&clean_norm) {
                "Overlay"
            } else if clean_norm.starts_with('[') {
                "IPv6"
            } else if clean_norm
                .parse::<std::net::SocketAddr>()
                .ok()
                .is_some_and(|sa| kuku_remote::ws::is_private_lan_ip(&sa.ip()))
            {
                "LAN"
            } else {
                "WAN"
            };
            seen.push(LiteEndpointCandidate {
                addr: clean_norm,
                display_addr,
                kind_label,
                is_active,
            });
        };

        if let Some(a) = active_addr {
            push_raw(a, None);
        }
        for p in &self.lan_peers {
            if p.beacon.host_id == node.device_id {
                push_raw(&p.addr, Some("LAN"));
                for cand in &p.beacon.candidate_addrs {
                    push_raw(cand, None);
                }
            }
        }
        if let Some(bm) = self.bookmarks.iter().find(|b| b.host_id == node.device_id) {
            push_raw(&bm.addr, None);
            for ep in &bm.endpoints {
                push_raw(
                    &ep.addr,
                    match ep.scope {
                        kuku_remote::SavedHostEndpointScope::LocalLan => Some("LAN"),
                        kuku_remote::SavedHostEndpointScope::OverlayMesh => Some("Overlay"),
                        kuku_remote::SavedHostEndpointScope::Custom => Some("Custom"),
                    },
                );
            }
        }
        for a in &node.lan_addrs {
            push_raw(a, None);
        }
        for a in &node.wan_addrs {
            push_raw(a, None);
        }
        if let Some(pinned) = self.preferred_endpoints.get(&node.device_id) {
            push_raw(pinned, None);
        }

        seen.sort_by_key(|c| {
            let active_rank = if c.is_active { 0u8 } else { 1u8 };
            let kind_rank = match c.kind_label {
                "LAN" => 1u8,
                "Overlay" => 2u8,
                "IPv6" => 3u8,
                "WAN" => 4u8,
                _ => 5u8,
            };
            (active_rank, kind_rank)
        });
        seen
    }

    pub fn probe_device_endpoints(&mut self, device_id: String, addrs: Vec<String>, default_port: u16) {
        if device_id.trim().is_empty() || addrs.is_empty() || self.endpoint_probing.contains(&device_id) {
            return;
        }
        self.endpoint_probing.insert(device_id.clone());
        self.spawn_backend(async move {
            let results = kuku_remote::probe_direct_endpoints(addrs, default_port, 1200).await;
            LiteMsg::EndpointProbeDone { device_id, results }
        });
    }

    #[cfg(feature = "cloud")]
    pub fn connect_mesh_node(&mut self, node: MeshNodeSummary) {
        self.connect_mesh_node_with_options(node, None, None);
    }

    #[cfg(feature = "cloud")]
    pub fn connect_mesh_node_with_options(
        &mut self,
        node: MeshNodeSummary,
        route_override: Option<Option<kuku_remote::p2p_config::ConnectionRouteMode>>,
        pinned_override: Option<Option<String>>,
    ) {
        if self.is_busy("remote_connect") {
            return;
        }
        #[cfg(feature = "readme-demo")]
        if self.demo_active
            && let Some(port) = self.demo_krp_port
        {
            self.connect_direct_addr_with_key(
                format!("127.0.0.1:{port}"),
                None,
                format!("mesh:{}", node.device_id),
            );
            return;
        }
        let eff_route = route_override.unwrap_or_else(|| {
            self.device_route_overrides.get(&node.device_id).copied()
        });
        let eff_pinned = if eff_route == Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay) {
            None
        } else {
            pinned_override.unwrap_or_else(|| {
                self.preferred_endpoints.get(&node.device_id).cloned()
            })
        };
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "lite.remote",
            &format!(
                "connect_mesh_node start target={} name={} os={} route={:?} pinned={:?} sh_pref={:?} official_pref={:?}",
                node.device_id,
                node.display_name,
                node.os_platform,
                eff_route,
                eff_pinned,
                self.preferred_self_hosted_relay_id,
                self.preferred_official_relay_id
            ),
        );
        let target_key = format!("mesh:{}", node.device_id);
        self.last_mesh_connect_attempt = Some((node.clone(), eff_pinned.clone()));
        let pin = (!self.direct_pin_input.trim().is_empty())
            .then(|| self.direct_pin_input.trim().to_owned());
        let preferred_official = (!self.preferred_official_relay_id.trim().is_empty())
            .then(|| self.preferred_official_relay_id.trim().to_owned());
        let b = Arc::clone(&self.backend);
        let ui_port = Arc::clone(&self.ui_port);
        let tx = self.tx.clone();
        self.begin_remote_connect(target_key);
        self.spawn_backend(async move {
            LiteMsg::RemoteConnected(
                crate::remote_session::connect_mesh_node(
                    node,
                    pin,
                    preferred_official,
                    eff_route,
                    eff_pinned,
                    b,
                    ui_port,
                    tx,
                )
                .await,
            )
        });
    }

    pub fn connect_direct_addr_with_key(
        &mut self,
        addr: String,
        pin_override: Option<String>,
        target_key: String,
    ) {
        if self.is_busy("remote_connect") {
            return;
        }
        #[cfg(feature = "readme-demo")]
        let addr = if self.demo_active
            && let Some(port) = self.demo_krp_port
        {
            format!("127.0.0.1:{port}")
        } else {
            addr
        };
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "lite.remote",
            &format!("connect_direct_addr start addr={}", addr.trim()),
        );
        let pin = pin_override.or_else(|| {
            (!self.direct_pin_input.trim().is_empty())
                .then(|| self.direct_pin_input.trim().to_owned())
        });
        let b = Arc::clone(&self.backend);
        let ui_port = Arc::clone(&self.ui_port);
        let tx = self.tx.clone();
        self.begin_remote_connect(target_key);
        self.spawn_backend(async move {
            LiteMsg::RemoteConnected(
                crate::remote_session::connect_direct(addr, pin, b, ui_port, tx).await,
            )
        });
    }

    pub fn apply_host_status(&mut self, st: AgentHostStatusView) {
        if self.device_name_input.trim().is_empty() {
            self.device_name_input = st.host_name.clone();
        }
        self.dynamic_token_toggle = st.dynamic_token_enabled;
        self.manual_approval_toggle = st.manual_approval_enabled;
        self.same_account_verify_toggle = st.require_verify_for_same_account;
        self.lan_only_toggle = st.lan_only_mode;
        self.lan_allow_overlay_toggle = st.lan_allow_overlay_mesh;
        self.require_piv_hardware_controller_toggle = st.require_piv_hardware_controller;
        self.host_totp_require_trusted_toggle = st.require_totp_for_trusted;
        self.host_totp_require_piv_toggle = st.require_totp_even_with_piv;
        self.host_totp_require_same_account_toggle = st.require_totp_for_same_account;
        self.allow_terminal_toggle = st.allow_remote_terminal;
        self.allow_power_toggle = st.allow_guest_power_control;
        if !st.filesystem_scope.is_empty() {
            self.filesystem_scope = st.filesystem_scope.clone();
        }
        self.mcp_allowed_toggle = st.mcp_allowed;
        self.allow_host_hybrid_gfx_toggle = st.allow_host_hybrid_gfx;
        self.mcp_exec_toggle = st.mcp_allow_terminal_exec;
        self.mcp_read_toggle = st.mcp_allow_file_read;
        self.mcp_write_toggle = st.mcp_allow_file_write;
        self.launch_at_login_toggle = st.launch_at_login;
        self.close_to_tray_toggle = st.close_to_tray;
        self.silent_autostart_toggle = st.silent_autostart;
        self.remember_hosting_toggle = st.remember_hosting_state;
        self.wol_selected_macs = st.wol_selected_macs.clone();
        self.wol_bios_confirmed = st.wol_bios_confirmed;
        self.wol_enabled_toggle = st.wol_enabled;
        self.host_status = st;
        self.trusted_controllers = ops::list_trusted_controllers(&self.backend);
    }

    pub fn refresh_all_async(&mut self) {
        #[cfg(feature = "readme-demo")]
        if self.demo_active {
            return;
        }
        self.host_status = ops::get_agent_host_status_inner(&self.backend);
        self.apply_host_status(self.host_status.clone());
        self.account = ops::get_account_session(&self.backend);
        self.self_hosted_relays = ops::list_self_hosted_relays(&self.backend);
        self.private_cloud = ops::get_private_cloud_config(&self.backend);
        if self.tab == Tab::Service {
            self.diag_snapshot = Some(ops::get_diagnostic_log_snapshot(
                Some(120),
                Some(self.diag_warn_only),
            ));
        }

        let st = Arc::clone(&self.backend);
        self.spawn_backend(async move {
            LiteMsg::DesktopPermissions(ops::get_desktop_permissions().await)
        });
        #[cfg(feature = "cloud")]
        {
            let st2 = Arc::clone(&self.backend);
            self.spawn_backend(async move {
                LiteMsg::MeshNodes(ops::list_cloud_mesh_nodes(&st2).await)
            });
            let st3 = Arc::clone(&self.backend);
            self.spawn_backend(async move {
                LiteMsg::OfficialRelays(ops::list_official_relay_nodes(&st3).await)
            });
        }
        if cfg!(target_os = "macos") {
            self.spawn_backend(async move {
                LiteMsg::MacosPrelogin(ops::get_macos_prelogin_status().await)
            });
        }
        if cfg!(target_os = "windows") {
            self.spawn_backend(async move {
                LiteMsg::WindowsPrelogin(ops::get_windows_prelogin_status().await)
            });
        }
        if cfg!(target_os = "linux") {
            self.spawn_backend(async move {
                LiteMsg::LinuxPrelogin(ops::get_linux_prelogin_status().await)
            });
        }
        let scan_hints = ops::collect_known_lan_unicast_hints(&self.backend);
        let exclude_self = self.backend.device_id.clone();
        let allow_overlay =
            !self.backend.is_lan_only_mode() || self.backend.is_lan_allow_overlay_mesh();
        self.spawn_backend(async move {
            LiteMsg::LanPeers(
                kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self_with_policy(
                    kuku_proto::DEFAULT_DISCOVERY_UDP_PORT,
                    900,
                    &scan_hints,
                    Some(&exclude_self),
                    allow_overlay,
                )
                .await,
            )
        });
        let st4 = Arc::clone(&self.backend);
        self.spawn_backend(async move {
            LiteMsg::WolReadiness(ops::inspect_local_wol_readiness(None, &st4).await)
        });
        let _ = st;
    }

    pub fn refresh_devices(&self) {
        #[cfg(feature = "readme-demo")]
        if self.demo_active {
            return;
        }
        #[cfg(feature = "cloud")]
        {
            let st = Arc::clone(&self.backend);
            self.spawn_backend(async move {
                LiteMsg::MeshNodes(ops::list_cloud_mesh_nodes(&st).await)
            });
        }
        self.scan_lan();
    }

    pub fn has_any_remote(&self) -> bool {
        !self.remote_sessions.is_empty()
    }

    pub fn active_remote_index(&self) -> Option<usize> {
        if self.remote_sessions.is_empty() {
            return None;
        }
        if let Some(ref hid) = self.active_remote_host_id
            && let Some(pos) = self.remote_sessions.iter().position(|s| s.host_id == *hid)
        {
            return Some(pos);
        }
        Some(0)
    }

    pub fn active_remote(&self) -> Option<&ActiveRemoteSession> {
        self.active_remote_index()
            .and_then(|idx| self.remote_sessions.get(idx))
    }

    pub fn active_remote_mut(&mut self) -> Option<&mut ActiveRemoteSession> {
        let idx = self.active_remote_index()?;
        self.remote_sessions.get_mut(idx)
    }

    pub fn find_remote_mut(&mut self, host_id: &str) -> Option<&mut ActiveRemoteSession> {
        self.remote_sessions
            .iter_mut()
            .find(|s| s.host_id == host_id)
    }

    pub fn take_active_remote(&mut self) -> Option<(usize, ActiveRemoteSession)> {
        let idx = self.active_remote_index()?;
        Some((idx, self.remote_sessions.remove(idx)))
    }

    pub fn restore_active_remote(&mut self, idx: usize, session: ActiveRemoteSession) {
        let target = idx.min(self.remote_sessions.len());
        self.remote_sessions.insert(target, session);
    }

    /// Attaches a newly connected remote session as the active tab.
    /// Existing tabs for other hosts are kept connected and moved to background hibernation.
    /// Reconnecting an already-connected `host_id` replaces that tab in place.
    pub fn attach_connected_remote(&mut self, session: ActiveRemoteSession) {
        let new_host_id = session.host_id.clone();
        let (slot_idx, replace_existing) = {
            let ids: Vec<&str> = self
                .remote_sessions
                .iter()
                .map(|s| s.host_id.as_str())
                .collect();
            plan_remote_tab_attach(&ids, &new_host_id)
        };
        for (i, existing) in self.remote_sessions.iter().enumerate() {
            if !(replace_existing && i == slot_idx) {
                existing.set_hibernated(true, &self.rt);
            }
        }
        if replace_existing {
            let old = std::mem::replace(&mut self.remote_sessions[slot_idx], session);
            old.shutdown();
        } else {
            self.remote_sessions.push(session);
        }
        self.active_remote_host_id = Some(new_host_id);
        self.prev_mouse_buttons = 0;
        self.prev_mouse_norm = None;
        self.remote_view_show_hub = false;
        self.remote_needs_focus = true;
        self.remote_hud_hidden = false;
        self.remote_hud_hover_revealed = false;
        self.remote_hud_popover_open = false;
        self.remote_hud_bottom_px = None;
    }

    /// Switches the active visible tab to `host_id`, resuming its stream and hibernating others.
    pub fn switch_active_remote(&mut self, host_id: &str) -> bool {
        if !self.remote_sessions.iter().any(|s| s.host_id == host_id) {
            return false;
        }
        crate::win_key_hook::update_capture_state(false, None);
        for s in &self.remote_sessions {
            if s.host_id == host_id {
                s.set_hibernated(false, &self.rt);
            } else {
                s.set_hibernated(true, &self.rt);
            }
        }
        self.active_remote_host_id = Some(host_id.to_owned());
        self.prev_mouse_buttons = 0;
        self.prev_mouse_norm = None;
        self.remote_view_show_hub = false;
        self.remote_needs_focus = true;
        self.remote_hud_popover_open = false;
        self.tab = Tab::Remote;
        if let Some(sess) = self.active_remote()
            && sess.display_modes.is_none()
            && !sess.display_modes_loading
        {
            self.refresh_active_display_modes();
        }
        true
    }

    /// Disconnects a single remote session tab by `host_id`, promoting a neighbor tab if active.
    pub fn disconnect_remote_session(&mut self, host_id: &str) -> Option<String> {
        let pos = self
            .remote_sessions
            .iter()
            .position(|s| s.host_id == host_id)?;
        let removed_was_active = self.active_remote_host_id.as_deref() == Some(host_id)
            || (self.active_remote_host_id.is_none() && pos == 0);
        let removed = self.remote_sessions.remove(pos);
        let removed_name = removed.host_name.clone();
        removed.shutdown();

        let remaining_ids: Vec<&str> = self
            .remote_sessions
            .iter()
            .map(|s| s.host_id.as_str())
            .collect();
        let next_active = next_active_host_after_remove(
            &remaining_ids,
            pos,
            removed_was_active,
            self.active_remote_host_id.as_deref(),
        );
        self.active_remote_host_id = next_active;

        if let Some(ref next_id) = self.active_remote_host_id {
            if removed_was_active {
                crate::win_key_hook::update_capture_state(false, None);
                if !self.remote_view_show_hub
                    && let Some(next_sess) = self
                        .remote_sessions
                        .iter()
                        .find(|s| s.host_id == *next_id)
                {
                    next_sess.set_hibernated(false, &self.rt);
                }
                self.prev_mouse_buttons = 0;
                self.prev_mouse_norm = None;
                self.remote_needs_focus = !self.remote_view_show_hub;
                self.remote_hud_popover_open = false;
            }
        } else {
            self.prev_mouse_buttons = 0;
            self.prev_mouse_norm = None;
            self.remote_fullscreen = false;
            self.remote_view_show_hub = false;
            self.remote_hud_hidden = false;
            self.remote_hud_hover_revealed = false;
            self.remote_hud_popover_open = false;
            self.remote_hud_bottom_px = None;
            self.remote_needs_focus = false;
            crate::win_key_hook::update_capture_state(false, None);
        }
        Some(removed_name)
    }

    /// Recomputes `active_remote_host_id` after removing the active session out-of-band (e.g. route switch).
    pub fn promote_next_active_after_drop(&mut self) {
        if let Some(first) = self.remote_sessions.first() {
            let next_id = first.host_id.clone();
            if !self.remote_view_show_hub {
                first.set_hibernated(false, &self.rt);
            }
            self.active_remote_host_id = Some(next_id);
            self.prev_mouse_buttons = 0;
            self.prev_mouse_norm = None;
            self.remote_hud_popover_open = false;
        } else {
            self.active_remote_host_id = None;
            self.prev_mouse_buttons = 0;
            self.prev_mouse_norm = None;
            self.remote_fullscreen = false;
            self.remote_view_show_hub = false;
            self.remote_hud_hidden = false;
            self.remote_hud_hover_revealed = false;
            self.remote_hud_popover_open = false;
            self.remote_hud_bottom_px = None;
            self.remote_needs_focus = false;
            crate::win_key_hook::update_capture_state(false, None);
        }
    }

    /// Disconnects and clears every remote session tab cleanly.
    pub fn shutdown_all_remotes(&mut self) {
        for s in self.remote_sessions.drain(..) {
            s.shutdown();
        }
        self.active_remote_host_id = None;
        self.prev_mouse_buttons = 0;
        self.prev_mouse_norm = None;
        self.remote_fullscreen = false;
        self.remote_view_show_hub = false;
        self.remote_hud_hidden = false;
        self.remote_hud_hover_revealed = false;
        self.remote_hud_popover_open = false;
        self.remote_hud_bottom_px = None;
        self.remote_needs_focus = false;
        crate::win_key_hook::update_capture_state(false, None);
    }

    pub fn refresh_active_display_modes(&mut self) {
        let Some(session) = self.active_remote_mut() else {
            return;
        };
        let host_id = session.host_id.clone();
        let target_id = session.selected_target_id.clone();
        let client = Arc::clone(&session.client);
        session.display_modes_loading = true;
        session.display_modes_target_id = target_id.clone();
        self.spawn_backend(async move {
            let result = client.list_display_modes(&target_id).await;
            LiteMsg::RemoteDisplayModes {
                host_id,
                target_id,
                result,
            }
        });
    }

    pub fn scan_lan(&self) {
        #[cfg(feature = "readme-demo")]
        if self.demo_active {
            return;
        }
        let scan_hints = ops::collect_known_lan_unicast_hints(&self.backend);
        let exclude_self = self.backend.device_id.clone();
        let allow_overlay =
            !self.backend.is_lan_only_mode() || self.backend.is_lan_allow_overlay_mesh();
        self.spawn_backend(async move {
            LiteMsg::LanPeers(
                kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self_with_policy(
                    kuku_proto::DEFAULT_DISCOVERY_UDP_PORT,
                    900,
                    &scan_hints,
                    Some(&exclude_self),
                    allow_overlay,
                )
                .await,
            )
        });
    }
}

pub fn resolve_effective_self_hosted_relay_id(
    preferred_sh_id: &str,
    self_hosted_relays: &[SelfHostedRelayNode],
) -> String {
    let trimmed = preferred_sh_id.trim();
    if trimmed == kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID {
        return kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID.to_owned();
    }
    if !trimmed.is_empty()
        && trimmed != "private-cloud"
        && self_hosted_relays.iter().any(|n| n.id == trimmed)
    {
        return trimmed.to_owned();
    }
    if let Some(with_token) = self_hosted_relays.iter().find(|n| {
        n.access_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
    }) {
        return with_token.id.clone();
    }
    if let Some(first) = self_hosted_relays.first() {
        return first.id.clone();
    }
    String::new()
}

pub fn format_active_relay_summary(
    lang: Lang,
    effective_sh_id: &str,
    preferred_official_id: &str,
    self_hosted_relays: &[SelfHostedRelayNode],
    official_relays: &[OfficialRelayNodeCert],
) -> String {
    if !effective_sh_id.is_empty()
        && effective_sh_id != kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID
        && let Some(sh) = self_hosted_relays.iter().find(|n| n.id == effective_sh_id)
    {
        return format!("{}: {}", lang.pick("自建中继", "Self-Hosted"), sh.name);
    }
    #[cfg(feature = "cloud")]
    {
        let trimmed_off = preferred_official_id.trim();
        if !trimmed_off.is_empty() {
            if let Some(node) = official_relays.iter().find(|n| n.node_id == trimmed_off) {
                return format!(
                    "{}: {} ({})",
                    lang.pick("官方中继", "Official"),
                    node.display_name,
                    node.region
                );
            }
            return format!("{}: {}", lang.pick("官方中继", "Official"), trimmed_off);
        }
        lang.pick("官方中继 · 自动选优", "Official · Auto Best")
            .to_owned()
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (preferred_official_id, official_relays);
        lang.pick("自动（自建中继 / 直连）", "Auto (Self-Hosted / Direct)")
            .to_owned()
    }
}

#[cfg(feature = "cloud")]
pub const SKIPPED_UPDATE_VERSION_FILE: &str = "skipped_update_version.txt";

#[cfg(feature = "cloud")]
pub fn normalize_update_version_tag(raw: &str) -> String {
    raw.trim()
        .trim_start_matches(['v', 'V'])
        .trim()
        .to_owned()
}

#[cfg(feature = "cloud")]
pub fn is_update_version_skipped(latest_version: &str, skipped_version: Option<&str>) -> bool {
    let norm_latest = normalize_update_version_tag(latest_version);
    if norm_latest.is_empty() {
        return false;
    }
    skipped_version
        .map(normalize_update_version_tag)
        .filter(|s| !s.is_empty())
        .is_some_and(|s| s == norm_latest)
}

#[cfg(feature = "cloud")]
pub fn load_skipped_update_version(data_dir: &Path) -> Option<String> {
    let path = data_dir.join(SKIPPED_UPDATE_VERSION_FILE);
    let raw = std::fs::read_to_string(path).ok()?;
    let norm = normalize_update_version_tag(&raw);
    (!norm.is_empty()).then_some(norm)
}

#[cfg(feature = "cloud")]
pub fn save_skipped_update_version(data_dir: &Path, version: &str) -> Option<String> {
    let norm = normalize_update_version_tag(version);
    if norm.is_empty() {
        return None;
    }
    let _ = std::fs::create_dir_all(data_dir);
    let path = data_dir.join(SKIPPED_UPDATE_VERSION_FILE);
    let tmp = data_dir.join(format!("{SKIPPED_UPDATE_VERSION_FILE}.tmp"));
    if std::fs::write(&tmp, &norm).is_ok() {
        if std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            let _ = std::fs::write(&path, &norm);
        }
    } else {
        let _ = std::fs::write(&path, &norm);
    }
    Some(norm)
}

#[cfg(feature = "cloud")]
pub fn clear_skipped_update_version(data_dir: &Path) {
    let path = data_dir.join(SKIPPED_UPDATE_VERSION_FILE);
    let _ = std::fs::remove_file(path);
}

#[cfg(feature = "cloud")]
pub fn qr_status_label(lang: Lang, status: &str) -> String {
    match status.trim().to_ascii_lowercase().as_str() {
        "pending" => lang.pick("等待扫码", "Waiting for scan").to_owned(),
        "scanned" => lang
            .pick("已扫码，请在手机端确认", "Scanned, confirm on mobile")
            .to_owned(),
        "confirmed" => lang.pick("已确认登录", "Confirmed").to_owned(),
        "expired" => lang.pick("已过期，请刷新二维码", "Expired").to_owned(),
        "cancelled" | "canceled" => lang.pick("已取消", "Cancelled").to_owned(),
        "" => lang.pick("等待扫码", "Waiting for scan").to_owned(),
        _ => status.trim().to_owned(),
    }
}

pub fn localize_lite_error(lang: Lang, raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let low = trimmed.to_ascii_lowercase();

    if lang != Lang::ZhCn {
        return match trimmed {
            s if s.contains("二维码已过期") => "QR code expired; please refresh on desktop.".to_owned(),
            s if s.contains("当前密码不正确") => "Current password is incorrect.".to_owned(),
            s if s.contains("未登录") => "Not signed in.".to_owned(),
            s if s.contains("权限不足") => "Permission denied.".to_owned(),
            _ => trimmed.to_owned(),
        };
    }

    // Credentials / Auth / Account status
    if low.contains("invalid email or password") || low.contains("invalid credentials") {
        return "邮箱或密码错误，请核对后重试".to_owned();
    }
    if low.contains("valid email is required") || low.contains("please enter a valid email") {
        return "请输入有效的电子邮箱地址".to_owned();
    }
    if low.contains("password must be at least") {
        return "密码长度至少需要 6 位".to_owned();
    }
    if low.contains("password is required") {
        return "请输入登录密码".to_owned();
    }
    if low.contains("current password is incorrect") {
        return "当前密码不正确".to_owned();
    }
    if low.contains("already exists") || low.contains("already registered") {
        return "该邮箱已注册，请直接登录".to_owned();
    }
    if low.contains("not signed in") || low.contains("no cloud refresh token") {
        return "尚未登录云端账号，请先登录".to_owned();
    }
    if low.contains("refresh token device mismatch") {
        return "登录凭证与当前设备不匹配，请重新登录".to_owned();
    }
    if low.contains("invalid or expired user token")
        || low.contains("refresh token expired")
        || low.contains("token expired")
        || low.contains("missing bearer token")
        || low.contains("401 unauthorized")
        || low == "unauthorized"
    {
        return "登录凭证已过期或失效，请重新登录".to_owned();
    }
    if low.contains("account_disabled")
        || low.contains("account is disabled")
        || low.contains("banned")
        || low.contains("suspended")
        || (low.contains("account status") && low.contains("cannot"))
    {
        return "当前账号已被禁用或受限，请联系管理员".to_owned();
    }
    if low.contains("account_deleted") {
        return "当前账号已被注销或删除".to_owned();
    }
    if low.contains("device access has been revoked")
        || low.contains("device certificate has been revoked")
        || low.contains("device has been revoked")
        || low.contains("device not registered or revoked")
    {
        return "当前设备授权已被撤销，请重新登录".to_owned();
    }
    if low.contains("permission denied") || low.contains("forbidden") || low.contains("403") {
        return "权限不足，操作被拒绝".to_owned();
    }
    if low.contains("too many requests") || low.contains("rate_limited") || low.contains("429") {
        return "请求过于频繁，请稍后再试".to_owned();
    }
    if low.contains("user account not found") || low.contains("user not found") {
        return "未找到对应的用户账号".to_owned();
    }
    if low.contains("invalid qr secret") {
        return "二维码校验密钥无效，请刷新二维码".to_owned();
    }
    if low.contains("qr lock poisoned") {
        return "二维码状态锁异常，请重试".to_owned();
    }
    if low.contains("cloud qr_create timed out") {
        return "请求云端二维码超时，已切换局域网模式".to_owned();
    }
    if low.contains("unable to bind local qr auth listener") {
        return "无法绑定本地扫码监听端口，请检查网络或防火墙".to_owned();
    }

    // Security / KRP / Codec / Update
    if low.contains("e2ee_required") || low.contains("e2ee handshake") {
        return "端到端加密握手失败，连接已安全中止".to_owned();
    }
    if low.contains("krp handoff") {
        return "远程控制通道接管失败，请重试连接".to_owned();
    }
    if low.contains("target device_id is required") {
        return "请先指定目标设备 ID".to_owned();
    }
    if low.contains("failed to inspect local wol")
        || low.contains("failed to apply local wol")
        || low.contains("failed to verify local wol")
    {
        return "局域网唤醒 (WoL) 检测或配置失败".to_owned();
    }
    if low.contains("invalid cloud base url") {
        return "云端服务器地址格式无效".to_owned();
    }
    if low.contains("failed to initialize tls") {
        return "初始化 TLS 安全根证书失败".to_owned();
    }
    if low.contains("failed to build proxy test") {
        return "创建代理测速客户端失败".to_owned();
    }
    if low.contains("unsupported codec") || low.contains("decoder") && low.contains("fail") {
        return "视频编解码器初始化或解码失败".to_owned();
    }

    // Network / Transport / HTTP
    if low.contains("connection refused") {
        return "连接被拒绝，请检查目标主机或服务端口是否可达".to_owned();
    }
    if low.contains("timed out") || low.contains("timeout") || low.contains("remote_rpc_timed_out")
    {
        return "连接或请求超时，请检查网络状况后重试".to_owned();
    }
    if low.contains("failed to lookup address")
        || low.contains("no such host")
        || low.contains("name or service not known")
        || low.contains("dns error")
    {
        return "域名解析失败，请检查 DNS 或网络配置".to_owned();
    }
    if low.contains("tls") || low.contains("certificate") || low.contains("ssl") {
        return "TLS 安全连接或证书校验失败，请检查系统时间与代理设置".to_owned();
    }
    if low.contains("error sending request")
        || low.contains("network unreachable")
        || low.contains("connection reset")
        || low.contains("broken pipe")
    {
        return "网络请求失败，请检查网络连接或代理配置".to_owned();
    }
    if low.contains("http 502")
        || low.contains("http 503")
        || low.contains("http 504")
        || low.contains("http 500")
        || low.contains("bad gateway")
        || low.contains("service unavailable")
        || low.contains("internal server error")
    {
        return "云端服务暂时不可用，请稍后重试".to_owned();
    }

    trimmed.to_owned()
}

pub fn short_id(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    if chars.len() <= 14 {
        id.to_owned()
    } else {
        let head: String = chars[..8].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}…{tail}")
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "cloud")]
    use super::{
        clear_skipped_update_version, is_update_version_skipped, load_skipped_update_version,
        normalize_update_version_tag, qr_status_label, save_skipped_update_version,
    };
    use super::{
        format_active_relay_summary, localize_lite_error, next_active_host_after_remove,
        plan_remote_tab_attach, resolve_effective_self_hosted_relay_id, Lang,
    };
    use kuku_proto::{OfficialRelayNodeCert, SelfHostedRelayNode};

    fn sample_sh(id: &str, name: &str, token: Option<&str>) -> SelfHostedRelayNode {
        SelfHostedRelayNode {
            id: id.to_owned(),
            name: name.to_owned(),
            ws_url: format!("wss://{id}.example.com:8443"),
            access_token: token.map(str::to_owned),
            server_pubkey_hex: None,
            connection_mode: Some("auto".to_owned()),
            link_mode: Some("auto".to_owned()),
            updated_at_ms: 0,
        }
    }

    fn sample_off(id: &str, name: &str, region: &str) -> OfficialRelayNodeCert {
        OfficialRelayNodeCert {
            node_id: id.to_owned(),
            display_name: name.to_owned(),
            region: region.to_owned(),
            ws_url: format!("wss://{id}.kukuvm.com"),
            node_pubkey_hex: String::new(),
            issued_at_ms: 0,
            expires_at_ms: 0,
            signature_hex: String::new(),
        }
    }

    #[test]
    fn effective_self_hosted_relay_id_respects_priority_and_official_override() {
        let relays = vec![
            sample_sh("sh-1", "Node One", None),
            sample_sh("sh-2", "Node Two", Some("tok-2")),
        ];
        assert_eq!(
            resolve_effective_self_hosted_relay_id("", &relays),
            "sh-2"
        );
        assert_eq!(
            resolve_effective_self_hosted_relay_id("sh-1", &relays),
            "sh-1"
        );
        assert_eq!(
            resolve_effective_self_hosted_relay_id("__official__", &relays),
            "__official__"
        );
        assert_eq!(
            resolve_effective_self_hosted_relay_id("private-cloud", &relays),
            "sh-2"
        );
        assert_eq!(
            resolve_effective_self_hosted_relay_id("missing", &[]),
            ""
        );
    }

    #[test]
    fn active_relay_summary_formats_official_and_self_hosted() {
        let relays = vec![sample_sh("sh-1", "OfficeRelay", Some("tok"))];
        let official = vec![sample_off("hk-1", "Hong Kong 01", "HK")];

        #[cfg(feature = "cloud")]
        {
            assert_eq!(
                format_active_relay_summary(Lang::ZhCn, "", "", &relays, &official),
                "官方中继 · 自动选优"
            );
            assert_eq!(
                format_active_relay_summary(Lang::En, "__official__", "hk-1", &relays, &official),
                "Official: Hong Kong 01 (HK)"
            );
        }
        #[cfg(not(feature = "cloud"))]
        {
            assert_eq!(
                format_active_relay_summary(Lang::ZhCn, "", "", &relays, &official),
                "自动（自建中继 / 直连）"
            );
            assert_eq!(
                format_active_relay_summary(Lang::En, "__official__", "hk-1", &relays, &official),
                "Auto (Self-Hosted / Direct)"
            );
        }
        assert_eq!(
            format_active_relay_summary(Lang::ZhCn, "sh-1", "hk-1", &relays, &official),
            "自建中继: OfficeRelay"
        );
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn qr_status_label_localizes_all_known_states() {
        assert_eq!(qr_status_label(Lang::ZhCn, "pending"), "等待扫码");
        assert_eq!(qr_status_label(Lang::En, "pending"), "Waiting for scan");
        assert_eq!(qr_status_label(Lang::ZhCn, "scanned"), "已扫码，请在手机端确认");
        assert_eq!(
            qr_status_label(Lang::En, "scanned"),
            "Scanned, confirm on mobile"
        );
        assert_eq!(qr_status_label(Lang::ZhCn, "confirmed"), "已确认登录");
        assert_eq!(qr_status_label(Lang::En, "confirmed"), "Confirmed");
        assert_eq!(qr_status_label(Lang::ZhCn, "expired"), "已过期，请刷新二维码");
        assert_eq!(qr_status_label(Lang::En, "expired"), "Expired");
        assert_eq!(qr_status_label(Lang::ZhCn, "cancelled"), "已取消");
        assert_eq!(qr_status_label(Lang::En, "canceled"), "Cancelled");
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn skipped_update_version_normalizes_persists_and_resumes() {
        assert_eq!(normalize_update_version_tag("v0.1.9.020"), "0.1.9.020");
        assert_eq!(normalize_update_version_tag("  V 0.1.9.020 "), "0.1.9.020");
        assert_eq!(normalize_update_version_tag("   "), "");

        let dir = std::env::temp_dir().join(format!(
            "kuku-lite-skip-upd-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(load_skipped_update_version(&dir), None);

        let saved = save_skipped_update_version(&dir, "v0.1.9.020");
        assert_eq!(saved.as_deref(), Some("0.1.9.020"));
        assert_eq!(
            load_skipped_update_version(&dir).as_deref(),
            Some("0.1.9.020")
        );
        assert!(is_update_version_skipped("0.1.9.020", saved.as_deref()));
        assert!(is_update_version_skipped("v0.1.9.020", saved.as_deref()));
        assert!(!is_update_version_skipped("0.1.9.021", saved.as_deref()));
        assert!(!is_update_version_skipped("", saved.as_deref()));

        clear_skipped_update_version(&dir);
        assert_eq!(load_skipped_update_version(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn localize_lite_error_translates_common_cloud_and_network_errors() {
        assert_eq!(
            localize_lite_error(Lang::ZhCn, "invalid email or password"),
            "邮箱或密码错误，请核对后重试"
        );
        assert_eq!(
            localize_lite_error(Lang::ZhCn, "HTTP 401 Unauthorized: token expired"),
            "登录凭证已过期或失效，请重新登录"
        );
        assert_eq!(
            localize_lite_error(Lang::ZhCn, "error sending request for url (https://api.kukuvm.com)"),
            "网络请求失败，请检查网络连接或代理配置"
        );
        assert_eq!(
            localize_lite_error(Lang::ZhCn, "tcp connect: connection refused"),
            "连接被拒绝，请检查目标主机或服务端口是否可达"
        );
        assert_eq!(
            localize_lite_error(Lang::ZhCn, "REMOTE_RPC_TIMED_OUT: handshake timed out"),
            "连接或请求超时，请检查网络状况后重试"
        );
        assert_eq!(
            localize_lite_error(Lang::ZhCn, "account is banned by administrator"),
            "当前账号已被禁用或受限，请联系管理员"
        );
        assert_eq!(
            localize_lite_error(Lang::En, "invalid email or password"),
            "invalid email or password"
        );
        assert_eq!(
            localize_lite_error(Lang::En, "当前密码不正确"),
            "Current password is incorrect."
        );
        assert_eq!(
            localize_lite_error(Lang::Ja, "当前密码不正确"),
            "Current password is incorrect."
        );
    }

    #[test]
    fn remote_tab_attach_and_remove_promote_cleanly() {
        // Attaching new hosts appends in order; reconnecting existing host replaces in-place
        assert_eq!(plan_remote_tab_attach(&[], "h1"), (0, false));
        assert_eq!(plan_remote_tab_attach(&["h1"], "h2"), (1, false));
        assert_eq!(plan_remote_tab_attach(&["h1", "h2", "h3"], "h2"), (1, true));

        // Closing background tab keeps active tab unchanged
        assert_eq!(
            next_active_host_after_remove(&["h1", "h3"], 1, false, Some("h1")).as_deref(),
            Some("h1")
        );
        // Closing active middle tab promotes right neighbor at same index
        assert_eq!(
            next_active_host_after_remove(&["h1", "h3"], 1, true, Some("h2")).as_deref(),
            Some("h3")
        );
        // Closing active last tab promotes left neighbor
        assert_eq!(
            next_active_host_after_remove(&["h1", "h2"], 2, true, Some("h3")).as_deref(),
            Some("h2")
        );
        // Closing active first tab promotes new first tab
        assert_eq!(
            next_active_host_after_remove(&["h2", "h3"], 0, true, Some("h1")).as_deref(),
            Some("h2")
        );
        // Closing the final remaining tab clears active host
        assert_eq!(next_active_host_after_remove(&[], 0, true, Some("h1")), None);
    }

    #[test]
    fn bug_d10_01_03_04_lite_utf8_short_id_and_multitab_focus_without_disconnect() {
        use super::short_id;

        // BUG-D10-01: Multi-byte Chinese + Emoji host IDs never panic on UTF-8 char boundaries.
        for sample in [
            "",
            "麒麟桌面",
            "麒麟统信办公主机🔥测试节点编号1234567890",
            "😀😃😄😁😆😅😂🤣😊😇🙂🙃😉😌😍🥰😘",
        ] {
            let shortened = short_id(sample);
            assert!(shortened.is_char_boundary(shortened.len()));
        }

        // BUG-D10-03 & BUG-D10-04: Multi-tab remote sessions (>=2 simultaneous hosts) attach
        // independently and re-selecting an already connected host returns (existing_idx, true)
        // for focus/in-place reuse without tearing down other active tabs.
        let tabs = ["host-win-1", "host-kylin-2", "host-mac-3"];
        assert_eq!(plan_remote_tab_attach(&tabs, "host-kylin-2"), (1, true));
        assert_eq!(plan_remote_tab_attach(&tabs, "host-linux-4"), (3, false));
    }
}
