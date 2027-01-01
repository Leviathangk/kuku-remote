//! `KuKu Cloud` Mesh Client, 7-Day Offline `DeviceMeshLease` Cache, WSS Signaling & Token-Bucket
//! Rate Limiter (`docs/08` §5.1 & §8.1–§8.2).

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(feature = "cloud")]
use kuku_proto::{
    CloudAppSsoPollRequest, CloudAppSsoPollResponse, CloudAppSsoStartRequest,
    CloudAppSsoStartResponse, CloudAuthCaptchaResponse, CloudAuthContextResponse,
    CloudChangePasswordRequest, CloudDeleteAccountRequest,
    CloudDeviceEnrollCreateRequest, CloudDeviceEnrollCreateResponse,
    CloudDeviceEnrollRedeemRequest, CloudDeviceEnrollRedeemResponse,
    CloudEmailCodeLoginRequest,
    CloudFeedbackFollowUpRequest, CloudFeedbackFollowUpResponse, CloudFeedbackLookupRequest,
    CloudFeedbackLookupTicket, CloudFeedbackStatusItem, CloudFeedbackSubmitRequest,
    CloudFeedbackSubmitResponse, CloudForgotPasswordRequest, CloudForgotPasswordResponse,
    CloudLoginRequest, CloudLoginResponse, CloudPolicyRefreshResponse, CloudQrConfirmRequest,
    CloudQrCreateRequest, CloudQrCreateResponse, CloudQrStatusResponse, CloudRefreshRequest,
    CloudRegisterRequest, CloudRemoteDeviceSignOutRequest, CloudResetPasswordRequest,
    CloudSendAuthEmailCodeRequest, CloudSendAuthEmailCodeResponse,
    EncryptedVaultSyncConflict, EncryptedVaultSyncPayload, EntitlementPolicy,
    MeshDeviceRegistration, PivChallengeRequest, PivChallengeResponse, PivCredentialSummary,
    PivEnrollFinishRequest, PivEnrollFinishResponse, PivEnrollStartRequest,
    PivEnrollStartResponse, PivRenewRequest, PivRevokeRequest, PivVerifyRequest,
    PublicChangelogEntry, PublicOAuthProviderBrief, RelayNodeRttProbe, RelaySessionRequest,
    RelaySessionTicket, SyncKeyringPayload, SyncPrefsV2Payload,
};
#[cfg(feature = "cloud")]
use kuku_proto::cloud::{
    CloudLoginOrMfaResponse, MfaChallengeResponse, TotpConfirmRequest, TotpConfirmResponse,
    TotpDisableRequest, TotpPolicyRequest, TotpPolicyResponse, TotpRecoveryCodesResponse,
    TotpRegenerateRecoveryRequest, TotpSetupRequest, TotpSetupResponse, TotpStatusResponse,
    TotpStepUpVerifyResponse, TotpVerifyRequest,
};
#[cfg(any(feature = "cloud", test))]
use kuku_proto::OfficialRelayNodeCert;
use kuku_proto::{
    AndroidApkFlavor, DeviceMeshLease, MeshNodeSummary, RemoteNodeKind,
    SelfHostedPeerAnnounce, SelfHostedPeerSummary, SelfHostedPunchRequest, SelfHostedPunchResponse,
    SelfHostedRelayNode, SelfHostedSignalEnvelope, SignalEnvelope, TransportPathKind,
    derive_peer_code, percent_encode, private_node_scope_id, ws_to_http_base,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
#[cfg(any(feature = "cloud", test))]
use tokio::sync::oneshot;
use tokio::sync::{mpsc, watch};

#[cfg(feature = "cloud")]
use crate::server::connect_host_to_relay_ws;
use crate::server::{RemoteHostBackend, connect_host_to_relay_ws_with_paired_notify};
#[cfg(feature = "cloud")]
use crate::ws::try_pop_ws_frame;
use crate::ws::{WsFrame, client_ws_connect, write_ws_frame};

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Token-bucket byte rate limiter enforcing `EntitlementPolicy::relay_rate_limit_kbps`
/// (`docs/08` §5.1 Tier 2).
#[derive(Debug)]
pub struct RelayRateLimiter {
    bytes_per_sec: f64,
    burst_bytes: f64,
    available: f64,
    last_refill: Instant,
}

impl RelayRateLimiter {
    pub fn from_kbps(kbps: u32) -> Self {
        let bps = (kbps.max(64) as f64) * 1000.0 / 8.0;
        let burst = (bps * 0.6).clamp(32.0 * 1024.0, 128.0 * 1024.0);
        Self {
            bytes_per_sec: bps,
            burst_bytes: burst,
            available: burst,
            last_refill: Instant::now(),
        }
    }

    pub fn update_kbps(&mut self, kbps: u32) {
        self.bytes_per_sec = (kbps.max(64) as f64) * 1000.0 / 8.0;
        self.burst_bytes = (self.bytes_per_sec * 0.6).clamp(32.0 * 1024.0, 128.0 * 1024.0);
        if self.available > self.burst_bytes {
            self.available = self.burst_bytes;
        }
    }

    /// Computes how long the caller should wait before sending `bytes_len` bytes, advancing the bucket.
    pub fn consume(&mut self, bytes_len: usize) -> Duration {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last_refill).as_secs_f64();
        self.last_refill = now;
        self.available = (self.available + elapsed * self.bytes_per_sec).min(self.burst_bytes);

        let cost = bytes_len as f64;
        self.available -= cost;
        if self.available >= 0.0 {
            Duration::ZERO
        } else {
            let deficit = -self.available;
            Duration::from_secs_f64((deficit / self.bytes_per_sec).min(2.0))
        }
    }
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedCloudSession {
    pub cloud_base_url: String,
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: String,
    pub lease: DeviceMeshLease,
}

#[cfg(feature = "cloud")]
static ACTIVE_CLOUD_LEASE: OnceLock<RwLock<Option<DeviceMeshLease>>> = OnceLock::new();
#[cfg(feature = "cloud")]
static TRUSTED_CLOUD_AUTHORITY_PUBKEY: OnceLock<RwLock<Option<String>>> = OnceLock::new();
#[cfg(feature = "cloud")]
static CLOUD_AUTHORITY_CACHE_DIR: OnceLock<RwLock<Option<std::path::PathBuf>>> = OnceLock::new();
static GLOBAL_NETWORK_WAKE_TX: OnceLock<watch::Sender<u64>> = OnceLock::new();
static GLOBAL_HOST_POWER_SUSPENDED_TX: OnceLock<watch::Sender<bool>> = OnceLock::new();
static GLOBAL_HOST_POWER_SUSPENDED_FLAG: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static ACTIVE_SIGNAL_WS_COUNT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);
static ACTIVE_SIGNAL_WS_DRAIN: OnceLock<(std::sync::Mutex<()>, std::sync::Condvar)> =
    OnceLock::new();

fn global_network_wake_sender() -> &'static watch::Sender<u64> {
    GLOBAL_NETWORK_WAKE_TX.get_or_init(|| watch::channel(0u64).0)
}

fn global_host_power_suspended_sender() -> &'static watch::Sender<bool> {
    GLOBAL_HOST_POWER_SUSPENDED_TX.get_or_init(|| watch::channel(false).0)
}

fn active_signal_ws_drain() -> &'static (std::sync::Mutex<()>, std::sync::Condvar) {
    ACTIVE_SIGNAL_WS_DRAIN
        .get_or_init(|| (std::sync::Mutex::new(()), std::sync::Condvar::new()))
}

struct ActiveSignalWsGuard;

impl ActiveSignalWsGuard {
    fn enter() -> Self {
        ACTIVE_SIGNAL_WS_COUNT.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        Self
    }
}

impl Drop for ActiveSignalWsGuard {
    fn drop(&mut self) {
        let prev = ACTIVE_SIGNAL_WS_COUNT.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
        if prev == 1 {
            let (lock, cvar) = active_signal_ws_drain();
            if let Ok(_g) = lock.lock() {
                cvar.notify_all();
            }
        }
    }
}

/// Returns `true` while the host OS is entering or currently in system sleep / Modern Standby /
/// hibernation so cloud/self-hosted signaling workers stay offline until wake.
pub fn is_host_power_suspended() -> bool {
    GLOBAL_HOST_POWER_SUSPENDED_FLAG.load(std::sync::atomic::Ordering::Acquire)
}

/// Updates the global host power-suspend state. When transitioning from suspended (`true`) back to
/// awake (`false`), immediately flushes stale DNS/HTTP pools and wakes signaling workers.
pub fn set_host_power_suspended(suspended: bool) {
    let prev = GLOBAL_HOST_POWER_SUSPENDED_FLAG.swap(suspended, std::sync::atomic::Ordering::AcqRel);
    let _ = global_host_power_suspended_sender().send(suspended);
    if prev && !suspended {
        trigger_signal_reconnect_on_network_change();
    }
}

/// Marks the host as entering sleep/suspend, triggers active signaling WebSockets to flush a clean
/// `Close(1000)` frame immediately, and blocks until all live signaling sockets drain or `timeout`
/// elapses. Never call directly from a Tokio async worker thread.
pub fn notify_host_power_suspending_and_wait(timeout: Duration) {
    set_host_power_suspended(true);
    let (lock, cvar) = active_signal_ws_drain();
    let deadline = Instant::now() + timeout;
    let mut g = lock.lock().unwrap_or_else(|e| e.into_inner());
    while ACTIVE_SIGNAL_WS_COUNT.load(std::sync::atomic::Ordering::Acquire) > 0 {
        let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if rem.is_zero() {
            break;
        }
        let (ng, res) = cvar
            .wait_timeout(g, rem)
            .unwrap_or_else(|e| e.into_inner());
        g = ng;
        if res.timed_out() {
            break;
        }
    }
}

/// Flushes DNS/HTTP caches and wakes all live `/v1/signal` connections to rebind cleanly
/// (e.g., after Windows Modern Standby wake or NIC/VPN topology changes).
pub fn trigger_signal_reconnect_on_network_change() {
    static LAST_FLUSH_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let prev = LAST_FLUSH_MS.load(std::sync::atomic::Ordering::Relaxed);
    if now_ms.saturating_sub(prev) >= 250
        && LAST_FLUSH_MS
            .compare_exchange(
                prev,
                now_ms,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_ok()
    {
        crate::ws::flush_dns_cache();
        reset_network_transports();
    }
    global_network_wake_sender().send_modify(|v| *v = v.wrapping_add(1));
}

pub const PINNED_DIRECT_FAILED_PREFIX: &str = "PINNED_DIRECT_FAILED";

tokio::task_local! {
    static SCOPED_EXPECTED_HOST_ID: String;
    static SCOPED_EXPLICIT_CUSTOM_DIRECT_ADDRS: Vec<String>;
    static SCOPED_PINNED_DIRECT_ADDR: String;
}

/// Pins a single direct endpoint address for the duration of a `smart_connect` call so
/// unrelated LAN/WAN/relay candidates are skipped and failures surface cleanly with
/// [`PINNED_DIRECT_FAILED_PREFIX`].
pub async fn with_pinned_direct_addr<F: std::future::Future>(
    addr: Option<String>,
    fut: F,
) -> F::Output {
    match addr.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()) {
        Some(pinned) => SCOPED_PINNED_DIRECT_ADDR.scope(pinned, fut).await,
        None => fut.await,
    }
}

pub fn current_pinned_direct_addr() -> Option<String> {
    SCOPED_PINNED_DIRECT_ADDR
        .try_with(|s| s.trim().to_owned())
        .ok()
        .filter(|s| !s.is_empty())
}

#[inline]
fn should_fallback_from_failed_pinned_direct(
    auto_reconnect: bool,
    is_policy_or_auth_err: bool,
) -> bool {
    auto_reconnect && !is_policy_or_auth_err
}

#[inline]
fn pinned_direct_probe_timeout(auto_reconnect: bool) -> Duration {
    if auto_reconnect {
        Duration::from_millis(1500)
    } else {
        Duration::from_millis(4000)
    }
}

/// Normalizes a user-chosen or candidate direct endpoint (`ip`, `ip:port`, `[ipv6]`,
/// `[ipv6]:port`, optional `udp://` / `tcp://`, or hostname) into a dialable endpoint string.
/// Rejects relay URLs, `peer:` IDs, control characters, and malformed inputs.
pub fn normalize_pinned_direct_addr(raw: &str, default_port: u16) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 260 {
        return None;
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\' || c == '?' || c == '@')
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("peer:")
        || lower.starts_with("relay://")
        || lower.starts_with("ws://")
        || lower.starts_with("wss://")
        || lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.contains("/v1/relay")
        || lower.contains("/v1/self-relay")
    {
        return None;
    }
    let (is_udp, body) = if let Some(rest) = lower.strip_prefix("udp://") {
        let _ = rest;
        (true, &trimmed[6..])
    } else if lower.starts_with("tcp://") {
        (false, &trimmed[6..])
    } else {
        (false, trimmed)
    };
    if body.is_empty() || body.contains('/') {
        return None;
    }
    let effective_port = if default_port > 0 {
        default_port
    } else {
        kuku_proto::DEFAULT_KRP_PORT
    };
    let canonical_body = if let Ok(sa) = body.parse::<std::net::SocketAddr>() {
        if sa.port() == 0 {
            return None;
        }
        sa.to_string()
    } else if let Ok(ip) = body.parse::<std::net::IpAddr>() {
        match ip {
            std::net::IpAddr::V4(v4) => format!("{v4}:{effective_port}"),
            std::net::IpAddr::V6(v6) => format!("[{v6}]:{effective_port}"),
        }
    } else if body.starts_with('[') && body.ends_with(']') {
        let inner = &body[1..body.len() - 1];
        let v6 = inner.parse::<std::net::Ipv6Addr>().ok()?;
        format!("[{v6}]:{effective_port}")
    } else if body.matches(':').count() == 1 {
        let (host, port_str) = body.split_once(':')?;
        let host = host.trim();
        let port: u16 = port_str.trim().parse().ok()?;
        if host.is_empty() || port == 0 {
            return None;
        }
        format!("{host}:{port}")
    } else if !body.contains(':') {
        format!("{body}:{effective_port}")
    } else {
        return None;
    };
    if is_udp {
        Some(format!("udp://{canonical_body}"))
    } else {
        Some(canonical_body)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct DirectEndpointProbeResult {
    pub addr: String,
    pub reachable: bool,
    pub rtt_ms: Option<u32>,
    pub error: Option<String>,
}

/// Concurrently measures TCP reachability and RTT for candidate direct endpoints.
/// Preserves deduplicated input order, caps concurrency to 16 endpoints, and clamps timeout
/// to `300..=2500` ms.
pub async fn probe_direct_endpoints(
    addrs: Vec<String>,
    default_port: u16,
    timeout_ms: u64,
) -> Vec<DirectEndpointProbeResult> {
    let clamped_timeout = Duration::from_millis(timeout_ms.clamp(300, 2500));
    let mut unique: Vec<String> = Vec::new();
    for raw in addrs {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if unique.iter().any(|u| u.eq_ignore_ascii_case(trimmed)) {
            continue;
        }
        unique.push(trimmed.to_owned());
        if unique.len() >= 16 {
            break;
        }
    }
    if unique.is_empty() {
        return Vec::new();
    }

    let mut set = tokio::task::JoinSet::new();
    for (idx, addr) in unique.iter().cloned().enumerate() {
        set.spawn(async move {
            let Some(normalized) = normalize_pinned_direct_addr(&addr, default_port) else {
                return (
                    idx,
                    DirectEndpointProbeResult {
                        addr,
                        reachable: false,
                        rtt_ms: None,
                        error: Some("invalid_addr".to_owned()),
                    },
                );
            };
            if normalized.len() >= 6 && normalized[..6].eq_ignore_ascii_case("udp://") {
                return (
                    idx,
                    DirectEndpointProbeResult {
                        addr,
                        reachable: false,
                        rtt_ms: None,
                        error: Some("udp_only".to_owned()),
                    },
                );
            }
            let started = Instant::now();
            // S08 / GH #97: Upgrade direct endpoint probing from naive `GET /krp-probe` (which
            // transparent proxies spoof with HTTP 400/502) to `probe_krp_endpoint_alive_detailed`
            // requiring a real KRP WebSocket `101 Switching Protocols` + E2EE handshake while
            // preserving structured `"timeout"` / `"connection_refused"` / `"not_krp"` reasons and
            // skipping physical-NIC TUN-bypass headstarts on non-local RFC1918/overlay addresses.
            let res = match crate::ws::probe_krp_endpoint_alive_detailed(
                &normalized,
                None,
                clamped_timeout,
            )
            .await
            {
                Ok(()) => {
                    let ms = started.elapsed().as_millis().min(u32::MAX as u128) as u32;
                    DirectEndpointProbeResult {
                        addr,
                        reachable: true,
                        rtt_ms: Some(ms.max(1)),
                        error: None,
                    }
                }
                Err(err_code) => DirectEndpointProbeResult {
                    addr,
                    reachable: false,
                    rtt_ms: None,
                    error: Some(err_code.to_owned()),
                },
            };
            (idx, res)
        });
    }

    let mut slots: Vec<Option<DirectEndpointProbeResult>> = vec![None; unique.len()];
    while let Some(joined) = set.join_next().await {
        if let Ok((idx, res)) = joined
            && idx < slots.len()
        {
            slots[idx] = Some(res);
        }
    }
    slots.into_iter().flatten().collect()
}

/// Marks user-configured direct bookmark endpoints for the duration of a `smart_connect` call
/// so enterprise VPN / routed-subnet RFC1918 addresses bypass `suppress_unrouted_rfc1918` and
/// Fake-IP TUN rejection (#65).
pub async fn with_explicit_custom_direct_addrs<F: std::future::Future>(
    addrs: Vec<String>,
    fut: F,
) -> F::Output {
    if addrs.is_empty() {
        fut.await
    } else {
        let normalized: Vec<String> = addrs
            .into_iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        if normalized.is_empty() {
            fut.await
        } else {
            SCOPED_EXPLICIT_CUSTOM_DIRECT_ADDRS.scope(normalized, fut).await
        }
    }
}

fn current_explicit_custom_direct_addrs() -> Vec<String> {
    SCOPED_EXPLICIT_CUSTOM_DIRECT_ADDRS
        .try_with(Clone::clone)
        .unwrap_or_default()
}

pub async fn with_expected_target_host_id<F: std::future::Future>(
    host_id: impl Into<String>,
    fut: F,
) -> F::Output {
    let hid = host_id.into();
    if hid.trim().is_empty() {
        fut.await
    } else {
        SCOPED_EXPECTED_HOST_ID.scope(hid, fut).await
    }
}

pub fn current_expected_target_host_id() -> Option<String> {
    SCOPED_EXPECTED_HOST_ID
        .try_with(|s| s.trim().to_owned())
        .ok()
        .filter(|s| !s.is_empty())
}

#[cfg(feature = "cloud")]
pub fn init_cloud_authority_cache_dir(dir: &Path) {
    if let Ok(mut g) = CLOUD_AUTHORITY_CACHE_DIR
        .get_or_init(|| RwLock::new(None))
        .write()
    {
        *g = Some(dir.to_path_buf());
    }
    if let Ok(raw) = fs::read_to_string(dir.join("cloud_authority_pubkey.txt")) {
        set_trusted_cloud_authority_pubkey(Some(raw.trim()));
    }
}

#[cfg(feature = "cloud")]
pub fn set_active_cloud_lease(lease: Option<DeviceMeshLease>) {
    let lock = ACTIVE_CLOUD_LEASE.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = lock.write() {
        *g = lease;
    }
}

#[cfg(feature = "cloud")]
pub fn active_cloud_lease() -> Option<DeviceMeshLease> {
    ACTIVE_CLOUD_LEASE
        .get_or_init(|| RwLock::new(None))
        .read()
        .ok()
        .and_then(|g| g.clone())
}

#[cfg(not(feature = "cloud"))]
pub fn active_cloud_lease() -> Option<DeviceMeshLease> {
    None
}

#[cfg(feature = "cloud")]
pub fn set_trusted_cloud_authority_pubkey(pubkey_hex: Option<&str>) {
    let Some(clean) = pubkey_hex
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64 && s.chars().all(|c| c.is_ascii_hexdigit()))
    else {
        return;
    };
    let lock = TRUSTED_CLOUD_AUTHORITY_PUBKEY.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = lock.write() {
        *g = Some(clean.clone());
    }
    if let Some(dir) = CLOUD_AUTHORITY_CACHE_DIR
        .get_or_init(|| RwLock::new(None))
        .read()
        .ok()
        .and_then(|g| g.clone())
    {
        let _ = fs::create_dir_all(&dir);
        let _ = fs::write(dir.join("cloud_authority_pubkey.txt"), &clean);
    }
}

#[cfg(feature = "cloud")]
pub fn trusted_cloud_authority_pubkey() -> Option<String> {
    if let Some(pk) = TRUSTED_CLOUD_AUTHORITY_PUBKEY
        .get_or_init(|| RwLock::new(None))
        .read()
        .ok()
        .and_then(|g| g.clone())
    {
        return Some(pk);
    }
    CACHED_OFFICIAL_RELAY_CERTS
        .get_or_init(|| RwLock::new(None))
        .read()
        .ok()
        .and_then(|g| g.as_ref().and_then(|(_, pk, _, _)| pk.clone()))
}

#[cfg(not(feature = "cloud"))]
pub fn trusted_cloud_authority_pubkey() -> Option<String> {
    None
}

fn write_private_json_atomic<T: Serialize + ?Sized>(
    dir: &Path,
    filename: &str,
    value: &T,
) -> Result<(), String> {
    if crate::portable::is_read_only_portable() {
        return Ok(());
    }
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{filename}.{}.tmp", uuid::Uuid::new_v4().simple()));
    let dst = dir.join(filename);
    fs::write(&tmp, json).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    fs::rename(&tmp, &dst).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

#[cfg(feature = "cloud")]
pub fn save_cloud_session(dir: &Path, session: &PersistedCloudSession) -> Result<(), String> {
    init_cloud_authority_cache_dir(dir);
    set_active_cloud_lease(Some(session.lease.clone()));
    write_private_json_atomic(dir, "cloud_session.json", session)
}

#[cfg(feature = "cloud")]
pub fn load_cloud_session(dir: &Path) -> Option<PersistedCloudSession> {
    init_cloud_authority_cache_dir(dir);
    let raw = fs::read_to_string(dir.join("cloud_session.json")).ok()?;
    let parsed: PersistedCloudSession = serde_json::from_str(&raw).ok()?;
    set_active_cloud_lease(Some(parsed.lease.clone()));
    Some(parsed)
}

#[cfg(feature = "cloud")]
pub fn clear_cloud_session(dir: &Path) {
    set_active_cloud_lease(None);
    let _ = fs::remove_file(dir.join("cloud_session.json"));
}

static TRUSTED_SELF_HOSTED_AUTHORITIES: OnceLock<RwLock<HashSet<String>>> = OnceLock::new();

fn extract_ws_authority(ws_url: &str) -> String {
    let trimmed = ws_url.trim();
    let without_scheme = trimmed
        .strip_prefix("wss://")
        .or_else(|| trimmed.strip_prefix("ws://"))
        .or_else(|| trimmed.strip_prefix("https://"))
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    without_scheme
        .split(['/', '?'])
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

#[cfg(any(feature = "cloud", test))]
fn extract_ws_path(ws_url: &str) -> &str {
    let trimmed = ws_url.trim();
    let without_scheme = trimmed
        .strip_prefix("wss://")
        .or_else(|| trimmed.strip_prefix("ws://"))
        .unwrap_or(trimmed);
    match without_scheme.find('/') {
        Some(idx) => {
            let rest = &without_scheme[idx..];
            rest.split('?').next().unwrap_or(rest)
        }
        None => "/",
    }
}

/// Registers customer-configured self-hosted relay `ws_url` authorities in the process-local allowlist
/// so `SignalEnvelope::RelayOpen { is_self_hosted: true }` can ONLY dial private RFC1918 LAN relays
/// that this host explicitly configured on local disk.
pub fn register_trusted_self_hosted_ws_urls<I, S>(urls: I)
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let collected: Vec<String> = urls.into_iter().map(|u| u.as_ref().to_owned()).collect();
    crate::preflight::register_self_hosted_stun_ws_urls(collected.iter().map(String::as_str));
    let lock = TRUSTED_SELF_HOSTED_AUTHORITIES.get_or_init(|| RwLock::new(HashSet::new()));
    if let Ok(mut g) = lock.write() {
        for u in &collected {
            let auth = extract_ws_authority(u);
            if !auth.is_empty() {
                g.insert(auth);
            }
        }
    }
}

static SELF_HOSTED_OBSERVED_IPV4: OnceLock<RwLock<Option<(std::net::Ipv4Addr, Instant)>>> =
    OnceLock::new();
static SELF_HOSTED_PEER_ROOMS: OnceLock<RwLock<HashMap<(String, String), String>>> =
    OnceLock::new();

fn record_self_hosted_observed_ip(raw_ip: &str) {
    let trimmed = raw_ip.trim();
    if let Ok(std::net::IpAddr::V4(v4)) = trimmed.parse::<std::net::IpAddr>()
        && crate::portmap::is_routable_wan_ipv4(v4)
        && let Ok(mut g) = SELF_HOSTED_OBSERVED_IPV4
            .get_or_init(|| RwLock::new(None))
            .write()
    {
        *g = Some((v4, Instant::now()));
    }
}

fn cached_self_hosted_observed_public_ipv4() -> Option<std::net::Ipv4Addr> {
    let g = SELF_HOSTED_OBSERVED_IPV4.get()?.read().ok()?;
    let (ip, ts) = (*g)?;
    (ts.elapsed() < Duration::from_secs(180)).then_some(ip)
}

fn record_self_hosted_peer_room(ws_url: &str, device_id: &str, room_id: &str) {
    let clean_room = room_id.trim();
    let clean_dev = device_id.trim();
    if clean_room.is_empty() || clean_dev.is_empty() {
        return;
    }
    let norm_ws = ws_url.trim().trim_end_matches('/').to_owned();
    if let Ok(mut g) = SELF_HOSTED_PEER_ROOMS
        .get_or_init(|| RwLock::new(HashMap::new()))
        .write()
    {
        if g.len() >= 1024 {
            g.clear();
        }
        g.insert((norm_ws, clean_dev.to_owned()), clean_room.to_owned());
    }
}

fn lookup_self_hosted_peer_room(ws_url: &str, device_id: &str) -> Option<String> {
    let norm_ws = ws_url.trim().trim_end_matches('/').to_owned();
    SELF_HOSTED_PEER_ROOMS
        .get()?
        .read()
        .ok()?
        .get(&(norm_ws, device_id.trim().to_owned()))
        .cloned()
}

fn normalize_self_hosted_room_or_code(raw: &str) -> String {
    let compact = kuku_proto::normalize_peer_code(raw);
    if !compact.is_empty() && compact.bytes().all(|b| b.is_ascii_digit()) {
        compact
    } else {
        raw.trim().chars().filter(|c| !c.is_whitespace()).collect()
    }
}

fn is_ws_endpoint_loopback(ws_url: &str) -> bool {
    let auth = extract_ws_authority(ws_url);
    let host = if let Some(after_bracket) = auth.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        auth.split(':').next().unwrap_or("")
    }
    .trim();
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<std::net::IpAddr>()
        .is_ok_and(|ip| ip.is_loopback())
}

fn is_ws_endpoint_private_or_local(ws_url: &str) -> bool {
    if is_ws_endpoint_loopback(ws_url) {
        return true;
    }
    let auth = extract_ws_authority(ws_url);
    let host = if let Some(after_bracket) = auth.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        auth.split(':').next().unwrap_or("")
    }
    .trim();
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(v4)) => !crate::portmap::is_routable_wan_ipv4(v4),
        Ok(std::net::IpAddr::V6(v6)) => v6.is_loopback() || v6.is_unique_local(),
        Err(_) => host.ends_with(".local") || host.ends_with(".lan") || host.ends_with(".internal"),
    }
}

fn self_hosted_peer_to_mesh_summary(
    ws_url: &str,
    scope_id: &str,
    p: SelfHostedPeerSummary,
) -> MeshNodeSummary {
    if !p.room_id.is_empty() {
        record_self_hosted_peer_room(ws_url, &p.device_id, &p.room_id);
    }
    MeshNodeSummary {
        device_id: p.device_id,
        user_id: scope_id.to_owned(),
        display_name: p.display_name,
        os_platform: p.os_platform,
        node_kind: p.node_kind,
        apk_flavor: p.apk_flavor,
        public_key_hex: p.public_key_hex,
        online: p.online,
        krp_port: p.krp_port,
        lan_addrs: p.lan_addrs,
        wan_addrs: p.wan_addrs,
        wol_enabled: false,
        wol_macs: Vec::new(),
        wol_broadcast_addrs: Vec::new(),
        requires_pin: p.requires_pin,
        targets: p.targets,
        last_seen_ms: p.last_seen_ms,
        ext: p.ext,
    }
}

#[cfg(any(feature = "cloud", test))]
fn is_trusted_local_self_hosted_authority(ws_url: &str) -> bool {
    let auth = extract_ws_authority(ws_url);
    if auth.is_empty() {
        return false;
    }
    TRUSTED_SELF_HOSTED_AUTHORITIES
        .get_or_init(|| RwLock::new(HashSet::new()))
        .read()
        .map(|g| g.contains(&auth))
        .unwrap_or(false)
}

/// Error prefix returned when a configured Self-Hosted Relay fails while a `KuKu Cloud` account
/// session is active and the caller has not explicitly consented (`allow_official_relay_fallback = true`)
/// to route through Official/Community Relays (`SELF_HOSTED_RELAY_FALLBACK_CONSENT_REQUIRED|<name>|<err>`).
pub const SELF_HOSTED_FALLBACK_CONSENT_PREFIX: &str =
    "SELF_HOSTED_RELAY_FALLBACK_CONSENT_REQUIRED";

/// Sentinel `self_hosted_relay_id` / `preferred_self_hosted_relay_id` value indicating the user
/// explicitly chose Official Cloud Relay on this device despite having saved self-hosted relay nodes.
pub const OFFICIAL_RELAY_OVERRIDE_ID: &str = "__official__";

/// Saves customer self-hosted relay nodes on local disk (`self_hosted_relays.json`, `0600`),
/// sealing any non-empty plaintext `access_token` via `crate::vault::seal_pin` so cleartext
/// access keys are never written to disk.
pub fn save_self_hosted_relays(dir: &Path, nodes: &[SelfHostedRelayNode]) -> Result<(), String> {
    register_trusted_self_hosted_ws_urls(nodes.iter().map(|n| n.ws_url.as_str()));
    let mut sealed_nodes = Vec::with_capacity(nodes.len());
    for node in nodes {
        let mut copy = node.clone();
        if let Some(raw_tok) = copy.access_token.as_deref() {
            let trimmed = raw_tok.trim();
            if trimmed.is_empty() {
                copy.access_token = None;
            } else {
                let sealed = crate::vault::seal_pin(dir, trimmed)?;
                copy.access_token = Some(sealed);
            }
        }
        sealed_nodes.push(copy);
    }
    write_private_json_atomic(dir, "self_hosted_relays.json", &sealed_nodes)
}

/// Reads customer self-hosted relay nodes stored on local disk, unsealing `enc:v1:...`
/// `access_token` values in memory and automatically migrating legacy cleartext tokens on disk.
pub fn load_self_hosted_relays(dir: &Path) -> Vec<SelfHostedRelayNode> {
    let mut out: Vec<SelfHostedRelayNode> = fs::read_to_string(dir.join("self_hosted_relays.json"))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default();
    let mut needs_migration = false;
    for node in &mut out {
        if let Some(raw_tok) = node.access_token.as_deref() {
            let trimmed = raw_tok.trim();
            if trimmed.is_empty() {
                node.access_token = None;
                continue;
            }
            match crate::vault::open_pin(dir, trimmed) {
                Ok((plain, was_cleartext)) => {
                    if was_cleartext {
                        needs_migration = true;
                    }
                    node.access_token = if plain.is_empty() { None } else { Some(plain) };
                }
                Err(err) => {
                    tracing::warn!(
                        relay_id = %node.id,
                        error = %err,
                        "failed to decrypt self-hosted relay access_token; clearing unreadable entry"
                    );
                    node.access_token = None;
                }
            }
        }
    }
    register_trusted_self_hosted_ws_urls(out.iter().map(|n| n.ws_url.as_str()));
    if needs_migration {
        let snapshot = out.clone();
        crate::vault::with_migrate_lock(dir, || {
            let _ = save_self_hosted_relays(dir, &snapshot);
        });
    }
    out
}

/// Optional zero-Cloud standby self-hosted relay configuration (`standby_self_hosted.json`).
/// Never transmitted to or managed by `KuKu Cloud`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StandbySelfHostedConfig {
    pub ws_url: String,
    #[serde(default)]
    pub room_id: String,
    #[serde(default)]
    pub access_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_pubkey_hex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection_mode: Option<String>,
}

/// Live standby telemetry for the active self-hosted relay worker.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfHostedStandbyLiveState {
    pub signal_online: bool,
    pub relay_slot_ready: bool,
    pub announce_ok: bool,
    pub last_connected_at_ms: u64,
    pub last_error: Option<String>,
    pub server_version: Option<String>,
    pub server_pubkey_hex: Option<String>,
    pub rtt_ms: Option<u32>,
}

/// Result returned by probing a self-hosted `kuku-relay` node (`/healthz` + `/v1/diag/ping` + key check).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SelfHostedRelayProbeResult {
    pub reachable: bool,
    pub rtt_ms: Option<u32>,
    pub server_version: Option<String>,
    pub protocol_version: Option<u32>,
    pub relay_mode: Option<String>,
    pub server_pubkey_hex: Option<String>,
    pub pubkey_verified: bool,
    pub observed_ip: Option<String>,
}

pub fn save_standby_self_hosted(dir: &Path, cfg: &StandbySelfHostedConfig) -> Result<(), String> {
    register_trusted_self_hosted_ws_urls(std::iter::once(cfg.ws_url.as_str()));
    write_private_json_atomic(dir, "standby_self_hosted.json", cfg)
}

pub fn load_standby_self_hosted(dir: &Path) -> Option<StandbySelfHostedConfig> {
    let raw = fs::read_to_string(dir.join("standby_self_hosted.json")).ok()?;
    let parsed: StandbySelfHostedConfig = serde_json::from_str(&raw).ok()?;
    register_trusted_self_hosted_ws_urls(std::iter::once(parsed.ws_url.as_str()));
    Some(parsed)
}

pub fn clear_standby_self_hosted(dir: &Path) {
    let _ = fs::remove_file(dir.join("standby_self_hosted.json"));
}

#[derive(Debug, Clone)]
pub struct PrivateNodeAnnounceMeta {
    pub node_kind: RemoteNodeKind,
    pub apk_flavor: Option<AndroidApkFlavor>,
    pub krp_port: u16,
}

impl Default for PrivateNodeAnnounceMeta {
    fn default() -> Self {
        Self {
            node_kind: RemoteNodeKind::KukuVmInstance,
            apk_flavor: None,
            krp_port: 0,
        }
    }
}

/// Formats a `reqwest::Error` with its full underlying `source()` chain (up to 6 levels,
/// deduplicated) and explicit `[timeout/connect/dns/tls]` tags so diagnostic logs never hide
/// root causes behind bare `"error sending request for url (...)"`.
pub fn format_reqwest_error(err: &reqwest::Error) -> String {
    use std::error::Error as _;

    let mut tags: Vec<&'static str> = Vec::new();
    if err.is_timeout() {
        tags.push("timeout");
    }
    if err.is_connect() {
        tags.push("connect");
    }
    if err.is_request() && tags.is_empty() {
        tags.push("request");
    }
    if err.is_decode() {
        tags.push("decode");
    }

    let mut parts: Vec<String> = Vec::new();
    let top = err.to_string();
    if !top.trim().is_empty() {
        parts.push(top);
    }

    let mut saw_dns = false;
    let mut saw_tls = false;
    let mut cur = err.source();
    for _ in 0..6 {
        let Some(src) = cur else {
            break;
        };
        let msg = src.to_string();
        let trimmed = msg.trim();
        if !trimmed.is_empty() && !parts.iter().any(|p| p == trimmed) {
            let lower = trimmed.to_ascii_lowercase();
            if lower.contains("dns")
                || lower.contains("failed to lookup")
                || lower.contains("no such host")
                || lower.contains("name or service not known")
            {
                saw_dns = true;
            }
            if lower.contains("tls")
                || lower.contains("ssl")
                || lower.contains("certificate")
                || lower.contains("handshake")
                || lower.contains("rustls")
            {
                saw_tls = true;
            }
            parts.push(trimmed.to_owned());
        }
        cur = src.source();
    }
    if saw_dns && !tags.contains(&"dns") {
        tags.push("dns");
    }
    if saw_tls && !tags.contains(&"tls") {
        tags.push("tls");
    }

    let chain = parts.join(": ");
    if tags.is_empty() {
        chain
    } else {
        format!("[{}] {chain}", tags.join("/"))
    }
}

/// Executes a standalone self-hosted relay HTTP request with direct<->OS-proxy failover.
/// Never lets a prior `PREFER_DIRECT_HTTP` flag from unrelated cloud traffic permanently block
/// proxy access to a cross-border self-hosted relay.
async fn send_private_node_resilient<F>(
    build_req: F,
) -> Result<reqwest::Response, reqwest::Error>
where
    F: Fn(&reqwest::Client) -> reqwest::RequestBuilder,
{
    Box::pin(async move {
        let proxy_client = shared_http_client();
        let direct_client = direct_http_client();
        let is_custom_proxy = crate::system_proxy::current_user_proxy_settings().mode
            == crate::system_proxy::NetworkProxyMode::Custom;
        let prefer_direct =
            !is_custom_proxy && PREFER_DIRECT_HTTP.load(std::sync::atomic::Ordering::Relaxed);
        let proxy_before = crate::system_proxy::current_os_http_proxy();

        if prefer_direct || proxy_before.is_empty() {
            match build_req(&direct_client).send().await {
                Ok(resp) => Ok(resp),
                Err(e) if e.is_connect() || e.is_timeout() => {
                    crate::system_proxy::invalidate_cache();
                    if crate::system_proxy::has_active_os_http_proxy() {
                        match build_req(&proxy_client).send().await {
                            Ok(resp) => {
                                PREFER_DIRECT_HTTP
                                    .store(false, std::sync::atomic::Ordering::Relaxed);
                                Ok(resp)
                            }
                            Err(_) => Err(e),
                        }
                    } else {
                        Err(e)
                    }
                }
                Err(e) => Err(e),
            }
        } else {
            match build_req(&proxy_client).send().await {
                Ok(resp) => Ok(resp),
                Err(e) if e.is_connect() || e.is_timeout() => {
                    crate::system_proxy::invalidate_cache();
                    let proxy_after = crate::system_proxy::current_os_http_proxy();
                    if proxy_after != proxy_before
                        && !proxy_after.is_empty()
                        && let Ok(resp) = build_req(&proxy_client).send().await
                    {
                        return Ok(resp);
                    }
                    match build_req(&direct_client).send().await {
                        Ok(resp) => Ok(resp),
                        Err(_) => Err(e),
                    }
                }
                Err(e) => Err(e),
            }
        }
    })
    .await
}

/// Validates reachability, relay mode, optional Ed25519 pubkey pin, and Access Key
/// against a self-hosted `kuku-relay` node without leaking the Access Key on pubkey mismatch.
pub async fn probe_self_hosted_node(
    ws_url: &str,
    access_token: Option<&str>,
    expected_pubkey_hex: Option<&str>,
) -> Result<SelfHostedRelayProbeResult, String> {
    let clean_ws = kuku_proto::normalize_private_node_ws_url(ws_url)?;
    let clean_key = kuku_proto::validate_self_hosted_access_key(access_token)?;
    let clean_expected_pk = expected_pubkey_hex
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(ref pk) = clean_expected_pk
        && (pk.len() != 64 || !pk.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("server_pubkey_hex must be 64 hex chars (Ed25519 public key)".into());
    }

    let http_base = ws_to_http_base(&clean_ws);
    let t0 = Instant::now();
    let hz_url = format!("{http_base}/healthz");
    let hz_resp = send_private_node_resilient(|client| {
        client.get(&hz_url).timeout(Duration::from_secs(6))
    })
    .await
    .map_err(|e| format!("无法连接自建中继节点 ({clean_ws}): {}", format_reqwest_error(&e)))?;
    let mut rtt_ms = Some(t0.elapsed().as_millis().min(u32::MAX as u128) as u32);
    let mut server_version: Option<String> = None;
    let mut protocol_version: Option<u32> = None;
    let mut relay_mode: Option<String> = None;
    let mut server_pubkey_hex: Option<String> = None;

    if hz_resp.status().is_success()
        && let Ok(hz) = hz_resp.json::<serde_json::Value>().await
    {
        server_version = hz
            .get("version")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        protocol_version = hz
            .get("protocol_version")
            .and_then(|v| v.as_u64())
            .map(|n| n as u32);
        relay_mode = hz
            .get("mode")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        server_pubkey_hex = hz
            .get("server_pubkey_hex")
            .and_then(|v| v.as_str())
            .or_else(|| hz.get("node_pubkey_hex").and_then(|v| v.as_str()))
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
    }

    if relay_mode.as_deref() == Some("community_contributed") {
        return Err(
            "该节点运行在「社区贡献池」模式，已禁用私有自建中继与免登录打洞；请改用 `--self-hosted` 模式部署自建中继"
                .into(),
        );
    }

    if let Some(ref expected) = clean_expected_pk {
        let got = match server_pubkey_hex.clone() {
            Some(pk) => pk,
            None => {
                let who_url = format!("{http_base}/v1/rendezvous/whoami");
                let who_resp = send_private_node_resilient(|client| {
                    client.get(&who_url).timeout(Duration::from_secs(4))
                })
                .await
                .map_err(|e| format!("自建中继公钥校验失败: {}", format_reqwest_error(&e)))?;
                let body: serde_json::Value = who_resp
                    .json()
                    .await
                    .map_err(|e| format!("自建中继公钥响应解析失败: {e}"))?;
                let pk = body["node_pubkey_hex"]
                    .as_str()
                    .or_else(|| body["server_pubkey_hex"].as_str())
                    .unwrap_or_default()
                    .trim()
                    .to_ascii_lowercase();
                if !pk.is_empty() {
                    server_pubkey_hex = Some(pk.clone());
                }
                pk
            }
        };
        if got != *expected {
            return Err(format!(
                "自建中继公钥指纹不匹配（期望 {expected}，实际 {}），已阻止发送访问密钥",
                if got.is_empty() { "<empty>" } else { &got }
            ));
        }
    }

    if let Some(direct_rtt) = measure_relay_rtt_ms(&clean_ws).await {
        rtt_ms = Some(direct_rtt);
    }

    let check_url = format!("{http_base}/v1/self-hosted/peers");
    let resp = send_private_node_resilient(|client| {
        client
            .get(&check_url)
            .timeout(Duration::from_secs(8))
            .header("x-kuku-relay-key", &clean_key)
    })
    .await
    .map_err(|e| format!("无法连接自建中继节点 ({clean_ws}): {}", format_reqwest_error(&e)))?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err("自建中继访问密钥错误（Access Key 不匹配）".into());
    }
    if resp.status() == reqwest::StatusCode::FORBIDDEN {
        return Err("该中继节点未开启自建模式（403 Forbidden）".into());
    }
    if resp.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        return Err(
            "密钥错误尝试过于频繁，已被节点临时限流，请核对本机及同网后台设备填写的访问密钥并在 60 秒后重试（若经反代请开启 --trust-proxy）"
                .into(),
        );
    }
    if !resp.status().is_success() {
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        return Err(extract_http_err_message(status, &text));
    }
    let observed_ip = resp
        .json::<serde_json::Value>()
        .await
        .ok()
        .and_then(|v| {
            v.get("observed_ip")
                .and_then(|s| s.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        });
    if let Some(ref obs) = observed_ip {
        record_self_hosted_observed_ip(obs);
    }

    Ok(SelfHostedRelayProbeResult {
        reachable: true,
        rtt_ms,
        server_version,
        protocol_version,
        relay_mode,
        server_pubkey_hex,
        pubkey_verified: clean_expected_pk.is_some(),
        observed_ip,
    })
}

/// Validates reachability & access key against a self-hosted `kuku-relay` node.
pub async fn probe_private_node_connection(
    ws_url: &str,
    access_token: Option<&str>,
) -> Result<(), String> {
    probe_self_hosted_node(ws_url, access_token, None).await?;
    Ok(())
}

/// Peer directory enumeration on self-hosted relays is disabled; always returns `None`.
pub fn cached_private_node_peers(
    _ws_url: &str,
    _access_token: Option<&str>,
) -> Option<Vec<MeshNodeSummary>> {
    None
}

/// Peer directory enumeration on self-hosted relays is disabled (RustDesk-style 9-digit Peer ID
/// connect + local bookmarks only). Kept as a no-op compatibility stub.
pub async fn list_private_node_peers(
    _ws_url: &str,
    _access_token: Option<&str>,
) -> Result<Vec<MeshNodeSummary>, String> {
    Ok(Vec::new())
}

fn append_global_ipv6_wan_and_udp_candidates(
    lan_addrs: &[String],
    allow_udp: bool,
    wan_addrs: &mut Vec<String>,
) {
    for a in lan_addrs {
        if a.starts_with('[') {
            if !wan_addrs.contains(a) {
                wan_addrs.push(a.clone());
            }
            if allow_udp
                && let Ok(sa) = a.parse::<std::net::SocketAddr>()
                && sa.port() >= 1024
                && let std::net::IpAddr::V6(v6) = sa.ip()
                && crate::discovery::is_global_unicast_ipv6(v6)
            {
                let udp_v6 = format!("udp://{sa}");
                if !wan_addrs.contains(&udp_v6) {
                    wan_addrs.push(udp_v6);
                }
            }
        }
    }
}

fn append_local_and_global_ipv6_punch_ready_addrs(
    local_lan_ips: &[String],
    allow_udp_punch: bool,
    allow_ipv6: bool,
    fresh_host_addrs: &mut Vec<String>,
) {
    for lan_a in local_lan_ips {
        if !fresh_host_addrs.contains(lan_a) {
            fresh_host_addrs.push(lan_a.clone());
        }
        if allow_udp_punch
            && let Ok(sa) = lan_a.parse::<std::net::SocketAddr>()
            && sa.port() >= 1024
        {
            let synth_udp = match sa.ip() {
                std::net::IpAddr::V4(v4) => {
                    v4.is_private() && !crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                }
                std::net::IpAddr::V6(v6) => {
                    allow_ipv6 && crate::discovery::is_global_unicast_ipv6(v6)
                }
            };
            if synth_udp {
                let udp_cand = format!("udp://{sa}");
                if !fresh_host_addrs.contains(&udp_cand) {
                    fresh_host_addrs.push(udp_cand);
                }
            }
        }
    }
}

async fn collect_self_hosted_host_addrs(ws_url: &str, krp_port: u16) -> (Vec<String>, Vec<String>) {
    if krp_port == 0 {
        return (Vec::new(), Vec::new());
    }
    let lan_addrs = crate::discovery::detect_local_lan_ips(krp_port);
    let mut wan_addrs: Vec<String> = Vec::new();
    let obs_v4 = cached_self_hosted_observed_public_ipv4();
    for manual in crate::p2p_config::resolve_manual_wan_advertised_addrs(krp_port, obs_v4).await {
        if !wan_addrs.contains(&manual) {
            wan_addrs.push(manual);
        }
    }
    let prof = crate::net_profile::active_network_profile();
    append_global_ipv6_wan_and_udp_candidates(
        &lan_addrs,
        prof.enable_udp_hole_punch && prof.enable_ipv6_direct,
        &mut wan_addrs,
    );
    if prof.enable_ipv6_direct {
        let direct_global_v6 = crate::discovery::detect_global_direct_ipv6_ips(krp_port);
        append_global_ipv6_wan_and_udp_candidates(
            &direct_global_v6,
            prof.enable_udp_hole_punch,
            &mut wan_addrs,
        );
    }
    for mapped in crate::portmap::active_portmap_wan_addrs() {
        if !wan_addrs.contains(&mapped) {
            wan_addrs.push(mapped);
        }
    }
    let extra_stun = crate::preflight::ws_url_to_stun_host_port(ws_url);
    for u in crate::udp_fast::active_host_discover_wan_udp_addrs_with_extra(
        false,
        extra_stun.as_deref(),
        Duration::from_millis(120),
    )
    .await
    {
        if !wan_addrs.contains(&u) {
            wan_addrs.push(u);
        }
    }
    if let Some(stun_mapped) =
        crate::preflight::discover_stun_mapped_addr(0, Duration::from_millis(120)).await
    {
        let cand = std::net::SocketAddr::new(stun_mapped.ip(), krp_port).to_string();
        if !wan_addrs.contains(&cand) {
            wan_addrs.push(cand);
        }
    }
    if let Some(obs_v4) = cached_self_hosted_observed_public_ipv4() {
        let cand = std::net::SocketAddr::new(std::net::IpAddr::V4(obs_v4), krp_port).to_string();
        if !wan_addrs.contains(&cand) {
            wan_addrs.push(cand);
        }
    }
    (lan_addrs, wan_addrs)
}

fn set_tcp_simul_open_reuse(sock: &tokio::net::TcpSocket) {
    let _ = socket2::SockRef::from(sock).set_reuse_address(true);
    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
    {
        use std::os::fd::AsRawFd;
        let on: libc::c_int = 1;
        // SAFETY: `sock` owns a valid open socket fd for this call and `on` is a valid stack `c_int`.
        unsafe {
            let _ = libc::setsockopt(
                sock.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_REUSEPORT,
                (&on as *const libc::c_int).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
}

fn spawn_tcp_simul_open_towards(
    safe_peer_addrs: Vec<String>,
    host_krp_port: u16,
    enable_ipv6_direct: bool,
) {
    for addr_str in safe_peer_addrs {
        if addr_str.starts_with("udp://") {
            continue;
        }
        let Ok(sock_addr) = addr_str.parse::<std::net::SocketAddr>() else {
            continue;
        };
        if sock_addr.is_ipv6() && !enable_ipv6_direct {
            continue;
        }
        tokio::spawn(async move {
            let make_sock = || {
                if sock_addr.is_ipv4() {
                    tokio::net::TcpSocket::new_v4()
                } else {
                    tokio::net::TcpSocket::new_v6()
                }
            };
            if let Ok(s) = make_sock() {
                set_tcp_simul_open_reuse(&s);
                let bound_ok = if host_krp_port > 0 {
                    let bind_local: std::net::SocketAddr = if sock_addr.is_ipv4() {
                        ([0, 0, 0, 0], host_krp_port).into()
                    } else {
                        ([0u16; 8], host_krp_port).into()
                    };
                    s.bind(bind_local).is_ok()
                } else {
                    false
                };
                if bound_ok {
                    if let Ok(Ok(stream)) =
                        tokio::time::timeout(Duration::from_millis(1150), s.connect(sock_addr))
                            .await
                    {
                        let _ = crate::server::inject_simultaneous_open_tcp_stream(
                            stream, sock_addr,
                        );
                    }
                } else if let Ok(fallback) = make_sock() {
                    let _ = socket2::SockRef::from(&fallback).set_reuse_address(true);
                    if let Ok(Ok(stream)) = tokio::time::timeout(
                        Duration::from_millis(1150),
                        fallback.connect(sock_addr),
                    )
                    .await
                    {
                        let _ = crate::server::inject_simultaneous_open_tcp_stream(
                            stream, sock_addr,
                        );
                    }
                }
            }
        });
    }
}

fn spawn_controller_tcp_simul_open_waiters_and_dialers(
    listeners: &[Arc<tokio::net::TcpListener>],
    ctrl_punch_port_v4: u16,
    ctrl_punch_port_v6: u16,
    host_tcp_targets: Vec<std::net::SocketAddr>,
    allow_ipv6: bool,
    target_is_loopback: bool,
    simul_ws_tx: tokio::sync::mpsc::UnboundedSender<(std::net::SocketAddr, crate::ws::WsUpgrade)>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let mut handles = Vec::new();
    let known_ips: HashSet<std::net::IpAddr> = host_tcp_targets.iter().map(|sa| sa.ip()).collect();
    for listener in listeners {
        let l = Arc::clone(listener);
        let known_ips_c = known_ips.clone();
        let tx_c = simul_ws_tx.clone();
        handles.push(tokio::spawn(async move {
            let deadline = tokio::time::Instant::now() + Duration::from_millis(1400);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, l.accept()).await {
                    Ok(Ok((stream, peer))) => {
                        if peer.port() < 1024
                            || peer.ip().is_unspecified()
                            || peer.ip().is_multicast()
                            || (peer.ip().is_loopback() && !target_is_loopback)
                            || (!known_ips_c.is_empty() && !known_ips_c.contains(&peer.ip()))
                        {
                            continue;
                        }
                        let host_header = peer.to_string();
                        if let Ok(Ok(ws_upgrade)) = tokio::time::timeout(
                            Duration::from_millis(800),
                            crate::ws::client_upgrade_existing_tcp_stream(
                                stream,
                                &host_header,
                                "/krp",
                                &[],
                            ),
                        )
                        .await
                        {
                            let _ = tx_c.send((peer, ws_upgrade));
                        }
                        break;
                    }
                    Ok(Err(_)) | Err(_) => break,
                }
            }
        }));
    }
    for sock_addr in host_tcp_targets.into_iter().take(6) {
        if sock_addr.is_ipv6() && !allow_ipv6 {
            continue;
        }
        let bind_port = if sock_addr.is_ipv4() {
            ctrl_punch_port_v4
        } else {
            ctrl_punch_port_v6
        };
        if bind_port < 1024 {
            continue;
        }
        let tx_c = simul_ws_tx.clone();
        handles.push(tokio::spawn(async move {
            let sock = if sock_addr.is_ipv4() {
                tokio::net::TcpSocket::new_v4()
            } else {
                tokio::net::TcpSocket::new_v6()
            };
            let Ok(s) = sock else {
                return;
            };
            set_tcp_simul_open_reuse(&s);
            let bind_local: std::net::SocketAddr = if sock_addr.is_ipv4() {
                ([0, 0, 0, 0], bind_port).into()
            } else {
                ([0u16; 8], bind_port).into()
            };
            if s.bind(bind_local).is_err() {
                return;
            }
            if let Ok(Ok(stream)) =
                tokio::time::timeout(Duration::from_millis(1150), s.connect(sock_addr)).await
            {
                let host_header = sock_addr.to_string();
                if let Ok(Ok(ws_upgrade)) = tokio::time::timeout(
                    Duration::from_millis(800),
                    crate::ws::client_upgrade_existing_tcp_stream(
                        stream,
                        &host_header,
                        "/krp",
                        &[],
                    ),
                )
                .await
                {
                    let _ = tx_c.send((sock_addr, ws_upgrade));
                }
            }
        }));
    }
    handles
}

/// Computes the reconnect/retry backoff in milliseconds for self-hosted relay background workers
/// (`standby`, `signal`, `announce`).
///
/// Auth, policy, and rate-limit rejections (`401`/`403`/`429`) back off for `65s` so `kuku-relay`'s
/// `60s` per-IP brute-force window (`IP_AUTH_FAIL_WINDOW`) clears completely before the next retry.
pub(crate) fn compute_self_hosted_worker_backoff_ms(err: &str, prev_backoff_ms: u64) -> u64 {
    let lower = err.to_ascii_lowercase();
    if lower.contains("401")
        || lower.contains("403")
        || lower.contains("429")
        || lower.contains("unauthorized")
        || lower.contains("forbidden")
        || lower.contains("too many requests")
        || lower.contains("invalid access key")
        || lower.contains("rate limit")
        || lower.contains("rate_limit")
        || err.contains("访问密钥错误")
        || err.contains("临时限流")
        || err.contains("密钥错误")
    {
        return 65_000;
    }
    if lower.contains("404") || lower.contains("405") {
        // Older `kuku-relay` without `/v1/self-hosted/signal`: rely on HTTP `/announce`.
        return 45_000;
    }
    if prev_backoff_ms > 0 {
        prev_backoff_ms
            .max(1_200)
            .saturating_mul(2)
            .clamp(1_200, 30_000)
    } else {
        1_200
    }
}

const SELF_HOSTED_RAPID_CLOSE_THRESHOLD: Duration = Duration::from_secs(5);

/// Computes `(next_fail_backoff_ms, retry_delay_ms)` when a self-hosted standby relay slot exits
/// cleanly (`Ok(Ok(()))`) without pairing. Normal 90s server-side standby rotations replenish in
/// `50ms`, while rapid closes (`< 5s`) escalate exponentially (`1.2s -> 30s`) to prevent TCP/UDP
/// reconnect storms against self-hosted relay servers behind proxies or firewalls.
pub(crate) fn compute_self_hosted_standby_clean_exit_backoff_ms(
    elapsed: Duration,
    prev_backoff_ms: u64,
) -> (u64, u64) {
    if elapsed >= SELF_HOSTED_RAPID_CLOSE_THRESHOLD {
        (0, 50)
    } else {
        let delay = compute_self_hosted_worker_backoff_ms("standby_rapid_eof", prev_backoff_ms);
        (delay, delay)
    }
}

/// Computes the reconnect backoff for `/v1/self-hosted/signal` after `'ws_loop` exits without an
/// explicit server error or ack-timeout override. Healthy registered or long-lived (`>= 5s`)
/// sessions reconnect in `800ms`; unregistered rapid drops escalate exponentially (`1.2s -> 30s`).
pub(crate) fn compute_self_hosted_signal_disconnect_backoff_ms(
    saw_registered: bool,
    elapsed: Duration,
    prev_backoff_ms: u64,
) -> u64 {
    if saw_registered || elapsed >= SELF_HOSTED_RAPID_CLOSE_THRESHOLD {
        800
    } else {
        compute_self_hosted_worker_backoff_ms("signal_rapid_close", prev_backoff_ms)
    }
}

#[derive(Debug)]
enum StandbySlotOutcome {
    Shutdown,
    Paired,
    Finished(Result<Result<(), String>, tokio::sync::oneshot::error::RecvError>),
}

async fn await_standby_slot_outcome(
    shut_rx: &mut tokio::sync::watch::Receiver<bool>,
    paired_rx: tokio::sync::oneshot::Receiver<()>,
    done_rx: tokio::sync::oneshot::Receiver<Result<(), String>>,
) -> StandbySlotOutcome {
    if *shut_rx.borrow() {
        return StandbySlotOutcome::Shutdown;
    }
    tokio::pin!(paired_rx);
    tokio::pin!(done_rx);
    let mut paired_closed = false;
    loop {
        tokio::select! {
            res = shut_rx.changed() => {
                if res.is_err() || *shut_rx.borrow() {
                    return StandbySlotOutcome::Shutdown;
                }
            }
            paired_res = &mut paired_rx, if !paired_closed => {
                match paired_res {
                    Ok(()) => return StandbySlotOutcome::Paired,
                    Err(_) => {
                        // Sender dropped without pairing (e.g. connect error or rapid EOF);
                        // keep waiting for `done_rx` instead of treating drop as Paired.
                        paired_closed = true;
                    }
                }
            }
            res = &mut done_rx => {
                return StandbySlotOutcome::Finished(res);
            }
        }
    }
}

/// Keeps a host persistently standby on a customer self-hosted `kuku-relay` node, maintains a
/// real-time zero-login P2P hole-punch signaling WebSocket (`/v1/self-hosted/signal`), and falls
/// back automatically to `/v1/self-hosted/announce` for older `kuku-relay` deployments.
pub fn spawn_private_node_standby_worker(
    cfg: StandbySelfHostedConfig,
    meta: PrivateNodeAnnounceMeta,
    backend: Arc<dyn RemoteHostBackend>,
) -> watch::Sender<bool> {
    let dummy_telemetry = Arc::new(RwLock::new(SelfHostedStandbyLiveState::default()));
    spawn_private_node_standby_worker_with_telemetry(cfg, meta, backend, dummy_telemetry)
}

/// Variant of [`spawn_private_node_standby_worker`] that updates live standby telemetry
/// (`signal_online`, `relay_slot_ready`, `announce_ok`, `last_error`, `server_version`,
/// `server_pubkey_hex`, `rtt_ms`) and enforces optional Ed25519 `server_pubkey_hex` pinning.
pub fn spawn_private_node_standby_worker_with_telemetry(
    cfg: StandbySelfHostedConfig,
    meta: PrivateNodeAnnounceMeta,
    backend: Arc<dyn RemoteHostBackend>,
    telemetry: Arc<RwLock<SelfHostedStandbyLiveState>>,
) -> watch::Sender<bool> {
    let (shut_tx, mut shut_rx) = watch::channel(false);
    let clean_ws = match kuku_proto::normalize_private_node_ws_url(&cfg.ws_url) {
        Ok(u) => u,
        Err(err) => {
            tracing::warn!(ws_url = %cfg.ws_url, error = %err, "invalid self-hosted relay URL; refusing standby start");
            if let Ok(mut t) = telemetry.write() {
                t.signal_online = false;
                t.relay_slot_ready = false;
                t.announce_ok = false;
                t.last_error = Some(err);
            }
            return shut_tx;
        }
    };
    register_trusted_self_hosted_ws_urls(std::iter::once(clean_ws.as_str()));
    let http_base = ws_to_http_base(&clean_ws);
    let (host_id, _, _) = backend.host_identity();
    let peer_code = derive_peer_code(&host_id);
    let clean_room = if cfg.room_id.trim().is_empty() {
        peer_code.clone()
    } else {
        normalize_self_hosted_room_or_code(&cfg.room_id)
    };
    let ws_token = match kuku_proto::validate_self_hosted_access_key(cfg.access_token.as_deref()) {
        Ok(k) => k,
        Err(err) => {
            tracing::warn!(error = %err, "refusing to start self-hosted standby worker without a valid Access Key");
            if let Ok(mut t) = telemetry.write() {
                t.signal_online = false;
                t.relay_slot_ready = false;
                t.announce_ok = false;
                t.last_error = Some(err);
            }
            return shut_tx;
        }
    };
    let clean_key = Some(ws_token.clone());
    let pin_node_for_verify = cfg.server_pubkey_hex.as_ref().map(|pk| SelfHostedRelayNode {
        id: cfg
            .relay_node_id
            .clone()
            .unwrap_or_else(|| "standby".to_owned()),
        name: "Standby".to_owned(),
        ws_url: clean_ws.clone(),
        access_token: Some(ws_token.clone()),
        server_pubkey_hex: Some(pk.clone()),
        connection_mode: cfg.connection_mode.clone(),
        link_mode: None,
        updated_at_ms: 0,
    });

    // 0. Lightweight /healthz + RTT metadata refresh for live settings UI telemetry.
    {
        let http_base_meta = http_base.clone();
        let ws_meta = clean_ws.clone();
        let tel_meta = Arc::clone(&telemetry);
        let mut shut_rx_meta = shut_rx.clone();
        crate::spawn_detached("kuku-self-hosted-meta", async move {
            let mut iv = tokio::time::interval(Duration::from_secs(60));
            loop {
                tokio::select! {
                    _ = shut_rx_meta.changed() => {
                        if *shut_rx_meta.borrow() {
                            break;
                        }
                    }
                    _ = iv.tick() => {
                        if is_host_power_suspended() {
                            continue;
                        }
                        let rtt = measure_relay_rtt_ms(&ws_meta).await;
                        let hz_url = format!("{http_base_meta}/healthz");
                        let hz_opt = send_private_node_resilient(|client| {
                            client.get(&hz_url).timeout(Duration::from_secs(4))
                        })
                        .await
                        .ok();
                        let mut ver: Option<String> = None;
                        let mut pk: Option<String> = None;
                        if let Some(resp) = hz_opt
                            && resp.status().is_success()
                            && let Ok(val) = resp.json::<serde_json::Value>().await
                        {
                            ver = val.get("version").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
                            pk = val.get("server_pubkey_hex")
                                .and_then(|v| v.as_str())
                                .or_else(|| val.get("node_pubkey_hex").and_then(|v| v.as_str()))
                                .map(|s| s.trim().to_ascii_lowercase())
                                .filter(|s| !s.is_empty());
                        }
                        if let Ok(mut t) = tel_meta.write() {
                            if let Some(r) = rtt {
                                t.rtt_ms = Some(r);
                            }
                            if ver.is_some() {
                                t.server_version = ver;
                            }
                            if pk.is_some() {
                                t.server_pubkey_hex = pk;
                            }
                        }
                    }
                }
            }
        });
    }

    // 1. Standby WebSocket relay listener on `{clean_room}` with warm standby replenishment:
    //    the instant a standby socket pairs with an incoming controller, immediately spawn the next
    //    pre-authenticated standby socket so rapid/multi-window connects never wait on cold pairing.
    let backend_ws = Arc::clone(&backend);
    let mut shut_rx_ws = shut_rx.clone();
    let ws_token_encoded = percent_encode(&ws_token);
    let clean_ws_for_relay = clean_ws.clone();
    let clean_room_for_relay = clean_room.clone();
    let tel_ws = Arc::clone(&telemetry);
    let pin_ws = pin_node_for_verify.clone();
    let slots = Arc::new(tokio::sync::Semaphore::new(24));
    crate::spawn_detached("kuku-self-hosted-standby", async move {
        let host_url = format!(
            "{clean_ws_for_relay}/v1/relay/{clean_room_for_relay}?role=host&token={ws_token_encoded}"
        );
        let mut fail_backoff_ms = 0u64;
        let mut rapid_eof_streak: u32 = 0;
        loop {
            if *shut_rx_ws.borrow() || shut_rx_ws.has_changed().is_err() {
                break;
            }
            if let Some(ref pin_node) = pin_ws
                && let Err(err) = verify_self_hosted_pubkey_if_pinned(pin_node).await
            {
                if let Ok(mut t) = tel_ws.write() {
                    t.relay_slot_ready = false;
                    t.last_error = Some(err);
                }
                tokio::select! {
                    _ = shut_rx_ws.changed() => break,
                    _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                }
                continue;
            }
            let permit = tokio::select! {
                _ = shut_rx_ws.changed() => {
                    break;
                }
                res = Arc::clone(&slots).acquire_owned() => match res {
                    Ok(p) => p,
                    Err(_) => break,
                }
            };
            let (paired_tx, paired_rx) = tokio::sync::oneshot::channel::<()>();
            let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
            let u = host_url.clone();
            let b = Arc::clone(&backend_ws);
            let slot_started_at = Instant::now();
            crate::spawn_detached("kuku-self-hosted-slot", async move {
                let _permit = permit;
                let res =
                    connect_host_to_relay_ws_with_paired_notify(&u, b, None, Some(paired_tx)).await;
                let _ = done_tx.send(res);
            });
            if fail_backoff_ms == 0
                && let Ok(mut t) = tel_ws.write()
            {
                t.relay_slot_ready = true;
            }
            let mut retry_delay_ms = 0u64;
            match await_standby_slot_outcome(&mut shut_rx_ws, paired_rx, done_rx).await {
                StandbySlotOutcome::Shutdown => {
                    break;
                }
                StandbySlotOutcome::Paired => {
                    // Paired and active: loop immediately without delay to keep a warm standby socket ready.
                    fail_backoff_ms = 0;
                    rapid_eof_streak = 0;
                    if let Ok(mut t) = tel_ws.write() {
                        t.last_connected_at_ms = now_epoch_ms();
                        t.last_error = None;
                    }
                }
                StandbySlotOutcome::Finished(res) => match res {
                    Ok(Ok(())) => {
                        let elapsed = slot_started_at.elapsed();
                        let (next_fail, delay) =
                            compute_self_hosted_standby_clean_exit_backoff_ms(
                                elapsed,
                                fail_backoff_ms,
                            );
                        fail_backoff_ms = next_fail;
                        retry_delay_ms = delay;
                        if next_fail == 0 {
                            rapid_eof_streak = 0;
                        } else {
                            rapid_eof_streak = rapid_eof_streak.saturating_add(1);
                            if rapid_eof_streak == 3 || rapid_eof_streak.is_multiple_of(10) {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "net.self_hosted",
                                    &format!(
                                        "standby relay slot closed rapidly without pairing (elapsed_ms={} streak={} backoff_ms={delay})",
                                        elapsed.as_millis(),
                                        rapid_eof_streak
                                    ),
                                );
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        rapid_eof_streak = 0;
                        let delay = compute_self_hosted_worker_backoff_ms(&err, fail_backoff_ms);
                        fail_backoff_ms = delay;
                        if let Ok(mut t) = tel_ws.write() {
                            t.relay_slot_ready = false;
                            t.last_error = Some(err);
                        }
                        retry_delay_ms = delay;
                    }
                    Err(_) => {
                        retry_delay_ms = 500;
                    }
                },
            }
            if *shut_rx_ws.borrow() || shut_rx_ws.has_changed().is_err() {
                break;
            }
            if retry_delay_ms > 0 {
                tokio::select! {
                    _ = shut_rx_ws.changed() => break,
                    _ = tokio::time::sleep(Duration::from_millis(retry_delay_ms)) => {}
                }
            }
        }
        if let Ok(mut t) = tel_ws.write() {
            t.relay_slot_ready = false;
        }
    });

    // 2. Real-time zero-login P2P signaling WebSocket (`/v1/self-hosted/signal`) for instant
    //    `PunchHoleOffer` -> `HostUdpMux` outbound NAT hole-punch -> `PunchHoleReady`.
    let signal_online = Arc::new(std::sync::atomic::AtomicBool::new(false));
    {
        let signal_online_ws = Arc::clone(&signal_online);
        let backend_sig = Arc::clone(&backend);
        let meta_sig = meta.clone();
        let clean_ws_sig = clean_ws.clone();
        let clean_room_sig = clean_room.clone();
        let tok_enc_sig = percent_encode(&ws_token);
        let mut shut_rx_sig = shut_rx.clone();
        let tel_sig = Arc::clone(&telemetry);
        let pin_sig = pin_node_for_verify.clone();
        crate::spawn_detached("kuku-self-hosted-signal", async move {
            let mut net_wake_rx = global_network_wake_sender().subscribe();
            let mut power_suspend_rx = global_host_power_suspended_sender().subscribe();
            let sig_full_url = format!("{clean_ws_sig}/v1/self-hosted/signal?token={tok_enc_sig}");
            let extra_stun = crate::preflight::ws_url_to_stun_host_port(&clean_ws_sig);
            let relay_is_private_or_local = is_ws_endpoint_private_or_local(&clean_ws_sig);
            let relay_is_loopback = is_ws_endpoint_loopback(&clean_ws_sig);
            let mut backoff_ms = 0u64;
            let mut rapid_close_streak: u32 = 0;

            loop {
                if *shut_rx_sig.borrow() {
                    break;
                }
                while *power_suspend_rx.borrow() {
                    signal_online_ws.store(false, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(mut t) = tel_sig.write() {
                        t.signal_online = false;
                    }
                    tokio::select! {
                        _ = shut_rx_sig.changed() => {
                            if *shut_rx_sig.borrow() {
                                return;
                            }
                        }
                        _ = power_suspend_rx.changed() => {}
                    }
                }
                if let Some(ref pin_node) = pin_sig
                    && let Err(err) = verify_self_hosted_pubkey_if_pinned(pin_node).await
                {
                    signal_online_ws.store(false, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(mut t) = tel_sig.write() {
                        t.signal_online = false;
                        t.last_error = Some(err);
                    }
                    tokio::select! {
                        _ = shut_rx_sig.changed() => break,
                        _ = tokio::time::sleep(Duration::from_secs(10)) => {}
                    }
                    continue;
                }
                let _ = net_wake_rx.borrow_and_update();
                match client_ws_connect(&sig_full_url, "/v1/self-hosted/signal").await {
                    Err(err) => {
                        signal_online_ws.store(false, std::sync::atomic::Ordering::SeqCst);
                        let err_s = err.to_string();
                        if let Ok(mut t) = tel_sig.write() {
                            t.signal_online = false;
                            t.last_error = Some(err_s.clone());
                        }
                        backoff_ms = compute_self_hosted_worker_backoff_ms(&err_s, backoff_ms);
                    }
                    Ok((stream, mut rx_buf)) => {
                        if *power_suspend_rx.borrow() {
                            signal_online_ws.store(false, std::sync::atomic::Ordering::SeqCst);
                            drop(stream);
                            continue;
                        }
                        let _active_ws_guard = ActiveSignalWsGuard::enter();
                        let prev_backoff_ms = backoff_ms;
                        let ws_connected_at = Instant::now();
                        let mut saw_registered = false;
                        let mut explicit_backoff_ms: Option<u64> = None;
                        let (mut reader, mut writer) = tokio::io::split(stream);
                        let (device_id, display_name, os_platform) = backend_sig.host_identity();
                        let pubkey_hex = backend_sig
                            .host_identity_keypair()
                            .map(|kp| kp.pubkey_hex());
                        let (mut cur_lan, mut cur_wan) =
                            collect_self_hosted_host_addrs(&clean_ws_sig, meta_sig.krp_port).await;
                        let mut active_nic_fp =
                            crate::discovery::compute_local_nic_fingerprint(&cur_lan);
                        let reg_env = SelfHostedSignalEnvelope::RegisterHost {
                            registration: SelfHostedPeerAnnounce {
                                peer_code: derive_peer_code(&device_id),
                                device_id: device_id.clone(),
                                room_id: clean_room_sig.clone(),
                                public_key_hex: pubkey_hex,
                                display_name,
                                os_platform,
                                node_kind: meta_sig.node_kind,
                                apk_flavor: meta_sig.apk_flavor,
                                krp_port: meta_sig.krp_port,
                                lan_addrs: cur_lan.clone(),
                                wan_addrs: cur_wan.clone(),
                                requires_pin: backend_sig.requires_pin(),
                                targets: backend_sig.list_targets(),
                                ext: kuku_proto::KrpExtBag::new(),
                            },
                        };
                        const SELF_HOSTED_WS_WRITE_TIMEOUT: Duration = Duration::from_secs(10);
                        const SELF_HOSTED_SIGNAL_ACK_TIMEOUT: Duration = Duration::from_secs(35);

                        if let Ok(json) = serde_json::to_string(&reg_env)
                            && matches!(
                                tokio::time::timeout(
                                    SELF_HOSTED_WS_WRITE_TIMEOUT,
                                    write_ws_frame(&mut writer, 0x1, json.as_bytes(), true),
                                )
                                .await,
                                Ok(Ok(()))
                            )
                        {
                            let mut rx_frag: Option<(u8, Vec<u8>)> = None;
                            let mut chunk = [0u8; 4096];
                            let mut hb_iv = tokio::time::interval(Duration::from_secs(12));
                            hb_iv.tick().await;
                            let mut hb_ticks: u32 = 0;
                            let mut last_ack_at = Instant::now();
                            let sh_punch_gate = Arc::new(std::sync::Mutex::new(
                                crate::p2p::puncher::PunchOfferRateGate::new(),
                            ));
                            let (sh_sig_out_tx, mut sh_sig_out_rx) =
                                mpsc::unbounded_channel::<String>();

                            'ws_loop: loop {
                                while let Ok(Some(ws_frame)) =
                                    crate::ws::try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag)
                                {
                                    match ws_frame {
                                        WsFrame::Close(_) => break 'ws_loop,
                                        WsFrame::Ping(p) => {
                                            if !matches!(
                                                tokio::time::timeout(
                                                    SELF_HOSTED_WS_WRITE_TIMEOUT,
                                                    write_ws_frame(&mut writer, 0xA, &p, true),
                                                )
                                                .await,
                                                Ok(Ok(()))
                                            ) {
                                                break 'ws_loop;
                                            }
                                        }
                                        WsFrame::Text(txt) => {
                                            let Ok(env) = serde_json::from_str::<
                                                SelfHostedSignalEnvelope,
                                            >(&txt) else {
                                                continue;
                                            };
                                            match env {
                                                SelfHostedSignalEnvelope::Registered {
                                                    observed_ip,
                                                    ..
                                                }
                                                | SelfHostedSignalEnvelope::HeartbeatAck {
                                                    observed_ip,
                                                    ..
                                                } => {
                                                    saw_registered = true;
                                                    rapid_close_streak = 0;
                                                    last_ack_at = Instant::now();
                                                    signal_online_ws.store(
                                                        true,
                                                        std::sync::atomic::Ordering::SeqCst,
                                                    );
                                                    if let Ok(mut t) = tel_sig.write() {
                                                        t.signal_online = true;
                                                        t.last_connected_at_ms = now_epoch_ms();
                                                        t.last_error = None;
                                                    }
                                                    record_self_hosted_observed_ip(&observed_ip);
                                                }
                                                SelfHostedSignalEnvelope::Error {
                                                    code,
                                                    message,
                                                } => {
                                                    tracing::warn!(
                                                        code = %code,
                                                        message = %message,
                                                        "self-hosted signal server error"
                                                    );
                                                    let combined = format!("{code}: {message}");
                                                    let err_backoff =
                                                        compute_self_hosted_worker_backoff_ms(
                                                            &combined, 0,
                                                        );
                                                    if matches!(
                                                        code.as_str(),
                                                        "peer_not_registered"
                                                            | "peer_re_register_failed"
                                                            | "invalid_registration"
                                                    ) || (err_backoff >= 45_000
                                                        && code != "rate_limited")
                                                    {
                                                        signal_online_ws.store(
                                                            false,
                                                            std::sync::atomic::Ordering::SeqCst,
                                                        );
                                                        if let Ok(mut t) = tel_sig.write() {
                                                            t.signal_online = false;
                                                            t.last_error = Some(message.clone());
                                                        }
                                                        explicit_backoff_ms = Some(
                                                            if err_backoff >= 45_000 {
                                                                err_backoff
                                                            } else {
                                                                200
                                                            },
                                                        );
                                                        break 'ws_loop;
                                                    }
                                                }
                                                SelfHostedSignalEnvelope::PunchHoleOffer {
                                                    session_id,
                                                    controller_device_id,
                                                    peer_addrs,
                                                    ext,
                                                } => {
                                                    let allow_offer = sh_punch_gate
                                                        .lock()
                                                        .ok()
                                                        .is_some_and(|mut g| {
                                                            g.allow_offer(
                                                                &controller_device_id,
                                                                &session_id,
                                                                Instant::now(),
                                                            )
                                                        });
                                                    if !allow_offer {
                                                        continue;
                                                    }
                                                    let safe_same_nat =
                                                        punch_addrs_share_public_wan_ipv4(
                                                            &peer_addrs,
                                                        );
                                                    let safe_peer_addrs =
                                                        sanitize_punch_hole_candidates_with_options(
                                                            &peer_addrs,
                                                            relay_is_private_or_local,
                                                            safe_same_nat,
                                                            8,
                                                        );
                                                    let offer_prof =
                                                        crate::net_profile::active_network_profile();
                                                    let allow_udp_punch = offer_prof
                                                        .enable_udp_hole_punch
                                                        && crate::preflight::execute_udp_preflight()
                                                            .allows_punch_with_intranet(
                                                                relay_is_private_or_local,
                                                            );
                                                    let punch_token = extract_punch_token(&ext);
                                                    let peer_nat_hint =
                                                        decode_nat_hint_from_ext(&ext);
                                                    if allow_udp_punch && !safe_peer_addrs.is_empty()
                                                    {
                                                        crate::udp_fast::active_host_punch_towards_with_nat_hint(
                                                            &safe_peer_addrs,
                                                            relay_is_loopback,
                                                            punch_token,
                                                            peer_nat_hint,
                                                        );
                                                    }
                                                    if offer_prof.enable_tcp_simul_open {
                                                        spawn_tcp_simul_open_towards(
                                                            safe_peer_addrs,
                                                            meta_sig.krp_port,
                                                            offer_prof.enable_ipv6_direct,
                                                        );
                                                    }
                                                    let extra_stun_c = extra_stun.clone();
                                                    let cur_wan_c = cur_wan.clone();
                                                    let host_krp_port = meta_sig.krp_port;
                                                    let allow_v6 = offer_prof.enable_ipv6_direct;
                                                    let out_tx = sh_sig_out_tx.clone();
                                                    let gate_c = Arc::clone(&sh_punch_gate);
                                                    let host_dev_id = device_id.clone();
                                                    tokio::spawn(async move {
                                                        spawn_nonblocking_host_punch_ready_and_trickle(
                                                            HostPunchReplyContext {
                                                                session_id,
                                                                controller_device_id,
                                                                host_device_id: host_dev_id,
                                                                host_krp_port,
                                                                allow_udp_punch,
                                                                allow_ipv6_direct: allow_v6,
                                                                punch_token,
                                                                extra_stun: extra_stun_c,
                                                                seed_wan: cur_wan_c,
                                                                known_pub_v4_for_manual: None,
                                                                is_self_hosted: true,
                                                            },
                                                            gate_c,
                                                            out_tx,
                                                        )
                                                        .await;
                                                    });
                                                }
                                                SelfHostedSignalEnvelope::KrpExtension {
                                                    from_device_id,
                                                    session_id,
                                                    schema,
                                                    payload,
                                                    ..
                                                } if schema
                                                    == kuku_proto::EXT_SCHEMA_P2P_TRICKLE_V1
                                                    || schema
                                                        == kuku_proto::EXT_SCHEMA_P2P_ICE_V2 =>
                                                {
                                                    crate::p2p::ice::deliver_signaling_trickle_extension(
                                                        &schema,
                                                        from_device_id.as_deref(),
                                                        session_id.as_deref(),
                                                        &payload,
                                                    );
                                                }
                                                SelfHostedSignalEnvelope::KrpExtension {
                                                    schema,
                                                    must_understand: true,
                                                    ..
                                                } => {
                                                    tracing::warn!(
                                                        schema = %schema,
                                                        "ignoring unsupported must_understand SelfHostedSignalEnvelope::KrpExtension"
                                                    );
                                                }
                                                _ => {}
                                            }
                                        }
                                        _ => {}
                                    }
                                }

                                tokio::select! {
                                    biased;
                                    _ = shut_rx_sig.changed() => {
                                        if *shut_rx_sig.borrow() {
                                            let _ = tokio::time::timeout(
                                                Duration::from_millis(250),
                                                write_ws_frame(&mut writer, 0x8, &[], true),
                                            )
                                            .await;
                                            signal_online_ws.store(false, std::sync::atomic::Ordering::SeqCst);
                                            return;
                                        }
                                    }
                                    _ = power_suspend_rx.changed() => {
                                        if *power_suspend_rx.borrow() {
                                            signal_online_ws.store(false, std::sync::atomic::Ordering::SeqCst);
                                            let _ = tokio::time::timeout(
                                                Duration::from_millis(250),
                                                async {
                                                    let _ = write_ws_frame(
                                                        &mut writer,
                                                        0x8,
                                                        &1000u16.to_be_bytes(),
                                                        true,
                                                    )
                                                    .await;
                                                    let _ = tokio::io::AsyncWriteExt::shutdown(&mut writer).await;
                                                },
                                            )
                                            .await;
                                            break 'ws_loop;
                                        }
                                    }
                                    _ = net_wake_rx.changed() => {
                                        let _ = net_wake_rx.borrow_and_update();
                                        let _ = tokio::time::timeout(
                                            Duration::from_millis(80),
                                            write_ws_frame(&mut writer, 0x8, &[], true),
                                        )
                                        .await;
                                        explicit_backoff_ms = Some(80);
                                        break 'ws_loop;
                                    }
                                    Some(out_json) = sh_sig_out_rx.recv() => {
                                        if !matches!(
                                            tokio::time::timeout(
                                                SELF_HOSTED_WS_WRITE_TIMEOUT,
                                                write_ws_frame(
                                                    &mut writer,
                                                    0x1,
                                                    out_json.as_bytes(),
                                                    true,
                                                ),
                                            )
                                            .await,
                                            Ok(Ok(()))
                                        ) {
                                            break 'ws_loop;
                                        }
                                    }
                                    read_res = reader.read(&mut chunk) => {
                                        match read_res {
                                            Ok(0) | Err(_) => break 'ws_loop,
                                            Ok(n) => rx_buf.extend_from_slice(&chunk[..n]),
                                        }
                                    }
                                    _ = hb_iv.tick() => {
                                        if last_ack_at.elapsed() >= SELF_HOSTED_SIGNAL_ACK_TIMEOUT {
                                            signal_online_ws.store(
                                                false,
                                                std::sync::atomic::Ordering::SeqCst,
                                            );
                                            let _ = tokio::time::timeout(
                                                Duration::from_millis(120),
                                                write_ws_frame(&mut writer, 0x8, &[], true),
                                            )
                                            .await;
                                            explicit_backoff_ms = Some(200);
                                            break 'ws_loop;
                                        }
                                        hb_ticks = hb_ticks.wrapping_add(1);
                                        let latest_lan = if meta_sig.krp_port > 0 {
                                            crate::discovery::detect_local_lan_ips(meta_sig.krp_port)
                                        } else {
                                            Vec::new()
                                        };
                                        let new_fp = crate::discovery::compute_local_nic_fingerprint(&latest_lan);
                                        if new_fp != active_nic_fp || hb_ticks.is_multiple_of(3) {
                                            active_nic_fp = new_fp;
                                            let (fl, fw) = collect_self_hosted_host_addrs(&clean_ws_sig, meta_sig.krp_port).await;
                                            cur_lan = fl;
                                            cur_wan = fw;
                                        } else {
                                            cur_lan = latest_lan;
                                        }
                                        let hb = SelfHostedSignalEnvelope::Heartbeat {
                                            device_id: device_id.clone(),
                                            lan_addrs: cur_lan.clone(),
                                            wan_addrs: cur_wan.clone(),
                                            targets: Some(backend_sig.list_targets()),
                                        };
                                        let Ok(hjson) = serde_json::to_string(&hb) else {
                                            continue;
                                        };
                                        if !matches!(
                                            tokio::time::timeout(
                                                SELF_HOSTED_WS_WRITE_TIMEOUT,
                                                write_ws_frame(
                                                    &mut writer,
                                                    0x1,
                                                    hjson.as_bytes(),
                                                    true,
                                                ),
                                            )
                                            .await,
                                            Ok(Ok(()))
                                        ) {
                                            break 'ws_loop;
                                        }
                                    }
                                    _ = tokio::time::sleep_until(tokio::time::Instant::from_std(
                                        last_ack_at + SELF_HOSTED_SIGNAL_ACK_TIMEOUT,
                                    )) => {
                                        signal_online_ws.store(
                                            false,
                                            std::sync::atomic::Ordering::SeqCst,
                                        );
                                        let _ = tokio::time::timeout(
                                            Duration::from_millis(120),
                                            write_ws_frame(&mut writer, 0x8, &[], true),
                                        )
                                        .await;
                                        explicit_backoff_ms = Some(200);
                                        break 'ws_loop;
                                    }
                                }
                            }
                        }
                        signal_online_ws.store(false, std::sync::atomic::Ordering::SeqCst);
                        if let Ok(mut t) = tel_sig.write() {
                            t.signal_online = false;
                        }
                        if *power_suspend_rx.borrow() {
                            backoff_ms = 0;
                        } else {
                            let elapsed = ws_connected_at.elapsed();
                            backoff_ms = match explicit_backoff_ms {
                                Some(ms) => ms,
                                None => {
                                    let delay = compute_self_hosted_signal_disconnect_backoff_ms(
                                        saw_registered,
                                        elapsed,
                                        if saw_registered { 0 } else { prev_backoff_ms },
                                    );
                                    if !saw_registered
                                        && elapsed < SELF_HOSTED_RAPID_CLOSE_THRESHOLD
                                    {
                                        rapid_close_streak = rapid_close_streak.saturating_add(1);
                                        if rapid_close_streak == 3
                                            || rapid_close_streak.is_multiple_of(10)
                                        {
                                            kuku_proto::record_diag(
                                                kuku_proto::DiagLevel::Warn,
                                                "net.self_hosted",
                                                &format!(
                                                    "signal websocket closed rapidly before registration (elapsed_ms={} streak={} backoff_ms={delay})",
                                                    elapsed.as_millis(),
                                                    rapid_close_streak
                                                ),
                                            );
                                        }
                                    } else {
                                        rapid_close_streak = 0;
                                    }
                                    delay
                                }
                            };
                        }
                    }
                }

                tokio::select! {
                    _ = shut_rx_sig.changed() => {
                        if *shut_rx_sig.borrow() {
                            break;
                        }
                    }
                    _ = power_suspend_rx.changed() => {}
                    _ = net_wake_rx.changed() => {}
                    _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                }
            }
        });
    }

    // 3. Fallback zero-account HTTP presence announce to `/v1/self-hosted/announce` (active only
    //    while `/v1/self-hosted/signal` WS is connecting or against older `kuku-relay` servers).
    let tel_ann = Arc::clone(&telemetry);
    let pin_ann = pin_node_for_verify;
    crate::spawn_detached("kuku-self-hosted-announce", async move {
        let mut iv = tokio::time::interval(Duration::from_secs(12));
        let mut fail_backoff_ms = 0u64;
        let mut retry_after: Option<Instant> = None;
        loop {
            tokio::select! {
                _ = shut_rx.changed() => {
                    if *shut_rx.borrow() {
                        break;
                    }
                }
                _ = iv.tick() => {
                    if signal_online.load(std::sync::atomic::Ordering::SeqCst)
                        || is_host_power_suspended()
                    {
                        fail_backoff_ms = 0;
                        retry_after = None;
                        continue;
                    }
                    if retry_after.is_some_and(|until| Instant::now() < until) {
                        continue;
                    }
                    if let Some(ref pin_node) = pin_ann
                        && let Err(err) = verify_self_hosted_pubkey_if_pinned(pin_node).await
                    {
                        if let Ok(mut t) = tel_ann.write() {
                            t.announce_ok = false;
                            t.last_error = Some(err);
                        }
                        continue;
                    }
                    let (device_id, display_name, os_platform) = backend.host_identity();
                    let (lan_addrs, wan_addrs) =
                        collect_self_hosted_host_addrs(&clean_ws, meta.krp_port).await;
                    let pubkey_hex = backend
                        .host_identity_keypair()
                        .map(|kp| kp.pubkey_hex());
                    let body = SelfHostedPeerAnnounce {
                        peer_code: derive_peer_code(&device_id),
                        device_id,
                        room_id: clean_room.clone(),
                        public_key_hex: pubkey_hex,
                        display_name,
                        os_platform,
                        node_kind: meta.node_kind,
                        apk_flavor: meta.apk_flavor,
                        krp_port: meta.krp_port,
                        lan_addrs,
                        wan_addrs,
                        requires_pin: backend.requires_pin(),
                        targets: backend.list_targets(),
                        ext: kuku_proto::KrpExtBag::new(),
                    };
                    let announce_url = match clean_key {
                        Some(ref k) => format!("{http_base}/v1/self-hosted/announce?token={}", percent_encode(k)),
                        None => format!("{http_base}/v1/self-hosted/announce"),
                    };
                    let announce_err = match send_private_node_resilient(|client| {
                        let mut req = client
                            .post(&announce_url)
                            .timeout(Duration::from_secs(6))
                            .json(&body);
                        if let Some(ref k) = clean_key {
                            req = req.header("x-kuku-relay-key", k);
                        }
                        req
                    })
                    .await
                    {
                        Ok(resp) if resp.status().is_success() => {
                            fail_backoff_ms = 0;
                            retry_after = None;
                            if let Ok(mut t) = tel_ann.write() {
                                t.announce_ok = true;
                                t.last_connected_at_ms = now_epoch_ms();
                                t.last_error = None;
                            }
                            if let Ok(val) = resp.json::<serde_json::Value>().await
                                && let Some(obs) = val.get("observed_ip").and_then(|v| v.as_str())
                            {
                                record_self_hosted_observed_ip(obs);
                            }
                            None
                        }
                        Ok(resp) => Some(format!(
                            "HTTP {} on /v1/self-hosted/announce",
                            resp.status()
                        )),
                        Err(err) => Some(format_reqwest_error(&err)),
                    };
                    if let Some(err_msg) = announce_err {
                        let delay_ms = compute_self_hosted_worker_backoff_ms(
                            &err_msg,
                            fail_backoff_ms,
                        );
                        fail_backoff_ms = delay_ms;
                        retry_after =
                            Some(Instant::now() + Duration::from_millis(delay_ms));
                        if let Ok(mut t) = tel_ann.write() {
                            t.announce_ok = false;
                            t.last_error = Some(err_msg);
                        }
                    }
                }
            }
        }
    });

    shut_tx
}

/// Keeps a host persistently standby on a customer self-hosted `kuku-relay-node` room
/// without requiring any `KuKu Cloud` account, signaling, or telemetry.
pub fn spawn_standby_self_hosted_relay(
    cfg: StandbySelfHostedConfig,
    backend: Arc<dyn RemoteHostBackend>,
) -> watch::Sender<bool> {
    spawn_private_node_standby_worker(cfg, PrivateNodeAnnounceMeta::default(), backend)
}

/// Returns `true` when dialing a self-hosted standby relay room fails immediately (`< 1.5s`)
/// with a pre-E2EE EOF/close error — the signature of pairing against a stale `CLOSE_WAIT` host
/// waiter slot on an older unpatched `kuku-relay` node.
fn should_retry_self_hosted_standby_pre_e2ee_eof(err: &str, elapsed: Duration) -> bool {
    if elapsed >= Duration::from_millis(1500) || is_terminal_host_auth_error(err) {
        return false;
    }
    let lower = err.to_ascii_lowercase();
    if lower.contains("4403") || lower.contains("e2ee_full_required") {
        return false;
    }
    lower.contains("peer closed connection without sending tls close_notify")
        || lower.contains("peer closed before e2ee handshake completed")
        || lower.contains("connection closed during e2ee handshake")
        || lower.contains("unexpected eof")
}

async fn connect_self_hosted_room_raw(
    clean_ws: &str,
    clean_room: &str,
    clean_key: &str,
    client_name: &str,
    client_platform: &str,
    security_pin: Option<String>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    let encoded_token = percent_encode(clean_key);
    let ctrl_url = format!("{clean_ws}/v1/relay/{clean_room}?role=controller&token={encoded_token}");
    let scope_uid = private_node_scope_id(Some(clean_key));
    let mut attempt: u8 = 0;
    loop {
        let dial_started = Instant::now();
        match crate::client::KrpRemoteClient::connect_via_relay_with_account(
            &ctrl_url,
            TransportPathKind::SelfHostedRelay,
            client_name,
            client_platform,
            security_pin.clone(),
            None,
            Some(scope_uid.clone()),
        )
        .await
        {
            Ok(client) => return Ok(client),
            Err(err)
                if attempt < 2
                    && should_retry_self_hosted_standby_pre_e2ee_eof(
                        &err,
                        dial_started.elapsed(),
                    ) =>
            {
                attempt += 1;
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

async fn request_self_hosted_punch_hole(
    sh: &SelfHostedRelayNode,
    self_device_id: &str,
    target: &str,
    controller_addrs: Vec<String>,
    enforce_long_cooldown: bool,
) -> Result<SelfHostedPunchResponse, String> {
    request_self_hosted_punch_hole_with_token(
        sh,
        self_device_id,
        target,
        controller_addrs,
        enforce_long_cooldown,
        0,
    )
    .await
}

#[allow(dead_code)]
async fn request_self_hosted_punch_hole_with_token(
    sh: &SelfHostedRelayNode,
    self_device_id: &str,
    target: &str,
    controller_addrs: Vec<String>,
    enforce_long_cooldown: bool,
    punch_token: u64,
) -> Result<SelfHostedPunchResponse, String> {
    request_self_hosted_punch_hole_with_nat_hint(
        sh,
        self_device_id,
        target,
        controller_addrs,
        enforce_long_cooldown,
        punch_token,
        crate::udp_fast::PeerNatHint::default(),
    )
    .await
}

async fn request_self_hosted_punch_hole_with_nat_hint(
    sh: &SelfHostedRelayNode,
    self_device_id: &str,
    target: &str,
    controller_addrs: Vec<String>,
    enforce_long_cooldown: bool,
    punch_token: u64,
    nat_hint: crate::udp_fast::PeerNatHint,
) -> Result<SelfHostedPunchResponse, String> {
    let clean_target = target.trim();
    if clean_target.is_empty() {
        return Err("target cannot be empty".into());
    }
    let clean_key = kuku_proto::validate_self_hosted_access_key(sh.access_token.as_deref())?;
    let clean_ws = kuku_proto::normalize_private_node_ws_url(&sh.ws_url)?;
    let cooldown_key = format!("sh:{clean_ws}|{clean_target}");
    let mut nic_addrs = crate::discovery::detect_local_lan_ips(0);
    if let Some(stun_v4) = crate::preflight::cached_stun_public_ipv4() {
        nic_addrs.push(stun_v4.to_string());
    }
    let nic_fp = crate::discovery::compute_local_nic_fingerprint(&nic_addrs);
    let ctrl_primary_udp_port = extract_primary_udp_port(&controller_addrs);
    if enforce_long_cooldown
        && !controller_addrs.is_empty()
        && let PunchHoleCooldownDecision::Throttle { cached_addrs } =
            try_acquire_punch_hole_slot(&cooldown_key, ctrl_primary_udp_port, nic_fp, Instant::now())
    {
        return Ok(SelfHostedPunchResponse {
            ok: true,
            punched: !cached_addrs.is_empty(),
            observed_ip: String::new(),
            peer: None,
            host_addrs: cached_addrs,
            ext: kuku_proto::KrpExtBag::new(),
        });
    }

    let http_base = ws_to_http_base(&clean_ws);
    let url = format!(
        "{http_base}/v1/self-hosted/punch?token={}",
        percent_encode(&clean_key)
    );
    let mut req_ext = kuku_proto::KrpExtBag::new();
    let prioritized_ctrl_addrs = prepare_controller_punch_ext_and_addrs(
        &mut req_ext,
        &controller_addrs,
        punch_token,
        nat_hint,
    );
    let req_body = SelfHostedPunchRequest {
        target: clean_target.to_owned(),
        controller_device_id: self_device_id.trim().to_owned(),
        session_id: Some("p2p".to_owned()),
        controller_addrs: prioritized_ctrl_addrs,
        ext: req_ext,
    };
    let timeout_dur = if controller_addrs.is_empty() {
        Duration::from_millis(550)
    } else {
        Duration::from_millis(820)
    };
    let resp = send_private_node_resilient(|client| {
        client
            .post(&url)
            .timeout(timeout_dur)
            .header("x-kuku-relay-key", &clean_key)
            .json(&req_body)
    })
    .await
    .map_err(|e| format!("self-hosted punch failed: {e}"))?;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err("自建私有节点密钥错误（Access Key 不匹配）".into());
    }
    if !resp.status().is_success() {
        return Err(format!("self-hosted punch HTTP {}", resp.status()));
    }
    let parsed = resp
        .json::<SelfHostedPunchResponse>()
        .await
        .map_err(|e| format!("invalid self-hosted punch response: {e}"))?;
    record_self_hosted_observed_ip(&parsed.observed_ip);
    if enforce_long_cooldown && !parsed.host_addrs.is_empty() {
        record_punch_hole_response(
            &cooldown_key,
            ctrl_primary_udp_port,
            nic_fp,
            &parsed.host_addrs,
        );
    }
    Ok(parsed)
}

enum SelfHostedPeerLookup {
    Found(Box<MeshNodeSummary>),
    ConfirmedOffline9Digit,
    UnknownOrLegacyFallback,
}

async fn resolve_self_hosted_peer_fast(
    sh: &SelfHostedRelayNode,
    clean_ws: &str,
    clean_key: &str,
    raw_target: &str,
) -> Result<SelfHostedPeerLookup, String> {
    let norm_code = kuku_proto::normalize_peer_code(raw_target);
    let is_nine_digit_peer_code =
        norm_code.len() == 9 && norm_code.bytes().all(|b| b.is_ascii_digit());

    // 1-RTT targeted single-peer lookup via `POST /v1/self-hosted/punch` (`controller_addrs = []` -> 0ms server wait)
    match request_self_hosted_punch_hole(sh, "", raw_target, Vec::new(), false).await {
        Ok(resp) => {
            if let Some(p) = resp.peer {
                let scope_id = private_node_scope_id(Some(clean_key));
                let summary = self_hosted_peer_to_mesh_summary(clean_ws, &scope_id, p);
                return Ok(if summary.online {
                    SelfHostedPeerLookup::Found(Box::new(summary))
                } else if is_nine_digit_peer_code {
                    SelfHostedPeerLookup::ConfirmedOffline9Digit
                } else {
                    SelfHostedPeerLookup::UnknownOrLegacyFallback
                });
            }
            let standby_waiting = resp
                .ext
                .get("standby_room_waiting")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if !standby_waiting && is_nine_digit_peer_code {
                return Ok(SelfHostedPeerLookup::ConfirmedOffline9Digit);
            }
            Ok(SelfHostedPeerLookup::UnknownOrLegacyFallback)
        }
        Err(err) if err.contains("密钥错误") => Err(err),
        Err(_) => Ok(SelfHostedPeerLookup::UnknownOrLegacyFallback),
    }
}

/// Look up a saved peer without opening a session or announcing controller endpoints.
pub async fn self_hosted_peer_presence(
    sh: &SelfHostedRelayNode,
    host_id: &str,
    peer_code: &str,
) -> Option<bool> {
    let ws = kuku_proto::normalize_private_node_ws_url(&sh.ws_url).ok()?;
    let key = kuku_proto::validate_self_hosted_access_key(sh.access_token.as_deref()).ok()?;
    verify_self_hosted_pubkey_if_pinned(sh).await.ok()?;
    match resolve_self_hosted_peer_fast(sh, &ws, &key, peer_code).await.ok()? {
        SelfHostedPeerLookup::Found(peer) if peer.device_id == host_id => Some(true),
        SelfHostedPeerLookup::ConfirmedOffline9Digit => Some(false),
        _ => None,
    }
}

/// Zero-login Smart Connect for self-hosted `kuku-relay` nodes:
/// - Resolves the target peer's LAN / IPv6 / UPnP / STUN WAN candidates & pinned Ed25519 host key,
/// - Executes the full Direct-P2P + Built-in STUN + `/v1/self-hosted/punch` NAT Hole-Punching +
///   `SelfHostedRelay` tie-break race (`TransportPathKind::DirectP2p` whenever P2P succeeds!),
/// - Seamlessly falls back to `TransportPathKind::SelfHostedRelay` for Symmetric CGNAT or ad-hoc rooms.
#[allow(clippy::too_many_arguments)]
pub async fn smart_connect_self_hosted_peer(
    ws_url: &str,
    target_code_or_room: &str,
    access_token: Option<&str>,
    server_pubkey_hex: Option<&str>,
    self_device_id: &str,
    client_name: &str,
    client_platform: &str,
    security_pin: Option<String>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    smart_connect_self_hosted_peer_with_mode(
        ws_url,
        target_code_or_room,
        access_token,
        server_pubkey_hex,
        None,
        self_device_id,
        client_name,
        client_platform,
        security_pin,
    )
    .await
}

/// Extended version of [`smart_connect_self_hosted_peer`] accepting an explicit `connection_mode`
/// (`"auto"` | `"relay_only"`) from in-memory configuration (safe for Portable Mode too).
#[allow(clippy::too_many_arguments)]
pub async fn smart_connect_self_hosted_peer_with_mode(
    ws_url: &str,
    target_code_or_room: &str,
    access_token: Option<&str>,
    server_pubkey_hex: Option<&str>,
    connection_mode: Option<&str>,
    self_device_id: &str,
    client_name: &str,
    client_platform: &str,
    security_pin: Option<String>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    let ws_owned = ws_url.to_owned();
    let target_owned = target_code_or_room.to_owned();
    let tok_owned = access_token.map(str::to_owned);
    let pk_owned = server_pubkey_hex
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let conn_mode_owned = connection_mode
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let self_did_owned = self_device_id.to_owned();
    let cname_owned = client_name.to_owned();
    let cplat_owned = client_platform.to_owned();

    Box::pin(async move {
        let clean_ws = kuku_proto::normalize_private_node_ws_url(&ws_owned)?;
        let raw_target = target_owned.trim();
        let clean_room = normalize_self_hosted_room_or_code(raw_target);
        if clean_room.is_empty() {
            return Err("远端设备识别码 / 房间号不能为空".into());
        }
        let clean_key = kuku_proto::validate_self_hosted_access_key(tok_owned.as_deref())?;
        register_trusted_self_hosted_ws_urls(std::iter::once(clean_ws.as_str()));

        let sh_node = SelfHostedRelayNode {
            id: "self-hosted".to_owned(),
            name: "Self-Hosted Node".to_owned(),
            ws_url: clean_ws.clone(),
            access_token: Some(clean_key.clone()),
            server_pubkey_hex: pk_owned,
            connection_mode: conn_mode_owned,
            link_mode: None,
            updated_at_ms: 0,
        };
        let ((), peer_lookup) = tokio::try_join!(
            verify_self_hosted_pubkey_if_pinned(&sh_node),
            resolve_self_hosted_peer_fast(&sh_node, &clean_ws, &clean_key, raw_target),
        )?;

        match peer_lookup {
            SelfHostedPeerLookup::Found(peer) => {
                let scope_uid = private_node_scope_id(Some(&clean_key));
                return smart_connect_local_peer(
                    Some(&scope_uid),
                    &self_did_owned,
                    &cname_owned,
                    &cplat_owned,
                    &peer,
                    security_pin,
                    Some(&sh_node),
                    None,
                    None,
                )
                .await;
            }
            SelfHostedPeerLookup::ConfirmedOffline9Digit => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.connect",
                    &format!(
                        "self-hosted 9-digit peer confirmed offline target={clean_room} relay={clean_ws}"
                    ),
                );
                return Err(
                    "REMOTE_HOST_OFFLINE: 目标设备当前不在线（自建中继节点未检测到该 9 位识别码在线）"
                        .into(),
                );
            }
            SelfHostedPeerLookup::UnknownOrLegacyFallback => {}
        }

        let cli = connect_self_hosted_room_raw(
            &clean_ws,
            &clean_room,
            &clean_key,
            &cname_owned,
            &cplat_owned,
            security_pin,
        )
        .await?;
        Ok((cli, TransportPathKind::SelfHostedRelay))
    })
    .await
}

/// Pairs a controller with a host on a customer's self-hosted `kuku-relay` node (zero `KuKu Cloud`
/// account required), automatically punching Direct P2P (`LAN` / `IPv6` / `WAN UDP`) first and
/// falling back seamlessly to `SelfHostedRelay`.
pub async fn connect_self_hosted_room(
    ws_url: &str,
    room_id: &str,
    access_token: Option<&str>,
    client_name: &str,
    client_platform: &str,
    security_pin: Option<String>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    let (cli, _kind) = smart_connect_self_hosted_peer(
        ws_url,
        room_id,
        access_token,
        None,
        "",
        client_name,
        client_platform,
        security_pin,
    )
    .await?;
    Ok(cli)
}

/// Explicitly connects strictly over the customer's self-hosted `kuku-relay` WebSocket relay tunnel
/// without attempting Direct P2P (used when the user manually requests switching from P2P to their
/// private self-hosted relay).
pub async fn connect_self_hosted_room_relay_only(
    ws_url: &str,
    room_id: &str,
    access_token: Option<&str>,
    client_name: &str,
    client_platform: &str,
    security_pin: Option<String>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    let ws_owned = ws_url.to_owned();
    let room_owned = room_id.to_owned();
    let tok_owned = access_token.map(str::to_owned);
    let cname_owned = client_name.to_owned();
    let cplat_owned = client_platform.to_owned();

    Box::pin(async move {
        let clean_ws = kuku_proto::normalize_private_node_ws_url(&ws_owned)?;
        let clean_room = normalize_self_hosted_room_or_code(&room_owned);
        if clean_room.is_empty() {
            return Err("远端设备识别码 / 房间号不能为空".into());
        }
        let clean_key = kuku_proto::validate_self_hosted_access_key(tok_owned.as_deref())?;
        connect_self_hosted_room_raw(
            &clean_ws,
            &clean_room,
            &clean_key,
            &cname_owned,
            &cplat_owned,
            security_pin,
        )
        .await
    })
    .await
}

/// Blocks SSRF against loopback, cloud-metadata (`169.254.0.0/16`), CGNAT (`100.64.0.0/10`),
/// benchmark (`198.18.0.0/15`), `0.0.0.0/8`, IPv4-mapped IPv6 (`::ffff:0:0/96`), broadcast/multicast,
/// and internal RFC1918 / IPv6-ULA LAN addresses unless explicitly whitelisted on local disk.
#[cfg(any(feature = "cloud", test))]
pub fn is_ssrf_internal_ws_target(ws_url: &str, allow_trusted_local_self_hosted: bool) -> bool {
    let trimmed = ws_url.trim();
    let without_scheme = trimmed
        .strip_prefix("wss://")
        .or_else(|| trimmed.strip_prefix("ws://"))
        .unwrap_or(trimmed);
    let authority = without_scheme.split(['/', '?']).next().unwrap_or("");
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    }
    .trim()
    .trim_end_matches('.')
    .to_ascii_lowercase();

    if host.is_empty()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host.ends_with(".local")
        || host.ends_with(".internal")
        || host == "0.0.0.0"
    {
        return true;
    }
    let check_v4 = |v4: std::net::Ipv4Addr| -> bool {
        let oct = v4.octets();
        if v4.is_loopback()
            || v4.is_unspecified()
            || oct[0] == 0
            || v4.is_link_local()
            || v4.is_multicast()
            || v4.is_broadcast()
            || v4.is_documentation()
            || (oct[0] == 198 && (oct[1] & 0xfe) == 18)
        {
            return true;
        }
        let is_cgnat = oct[0] == 100 && (oct[1] & 0xc0) == 64;
        (v4.is_private() || is_cgnat)
            && !(allow_trusted_local_self_hosted
                && is_trusted_local_self_hosted_authority(ws_url))
    };
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        match ip {
            std::net::IpAddr::V4(v4) => {
                if check_v4(v4) {
                    return true;
                }
            }
            std::net::IpAddr::V6(v6) => {
                if v6.is_loopback() || v6.is_unspecified() {
                    return true;
                }
                if let Some(v4) = v6.to_ipv4_mapped() {
                    return check_v4(v4);
                }
                let segs = v6.segments();
                if segs[..6] == [0, 0, 0, 0, 0, 0] {
                    return true;
                }
                if (segs[0] & 0xffc0) == 0xfe80 || v6.is_unicast_link_local() || v6.is_multicast()
                {
                    return true;
                }
                if v6.is_unique_local()
                    && !(allow_trusted_local_self_hosted
                        && is_trusted_local_self_hosted_authority(ws_url))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Validates a `SignalEnvelope::RelayOpen` dial target before the host opens an outbound WebSocket:
/// 1. Requires `ws://` or `wss://` scheme and `/v1/relay/` path prefix (blocks arbitrary HTTP/WS SSRF paths).
/// 2. Blocks all loopback, cloud-metadata, link-local, and (unless locally configured in `self_hosted_relays.json`
///    / `standby_self_hosted.json`) private RFC1918 / IPv6-ULA LAN targets when `!cloud_is_local`.
/// 3. For Official Relays (`!is_self_hosted`), if `relay_cert` is attached or `CACHED_OFFICIAL_RELAY_CERTS`
///    has verified node certs, enforces URL prefix / authority match.
#[cfg(any(feature = "cloud", test))]
fn is_relay_open_target_allowed(
    #[allow(unused_variables)] active_base_url: &str,
    relay_ws_url: &str,
    is_self_hosted: bool,
    #[allow(unused_variables)] relay_cert: Option<&OfficialRelayNodeCert>,
    cloud_is_local: bool,
) -> bool {
    let clean = relay_ws_url.trim();
    if !(clean.starts_with("wss://") || clean.starts_with("ws://")) {
        return false;
    }
    let path = extract_ws_path(clean);
    if !path.starts_with("/v1/relay/") {
        return false;
    }
    if !cloud_is_local && is_ssrf_internal_ws_target(clean, is_self_hosted) {
        return false;
    }
    if is_self_hosted {
        return true;
    }
    let target_auth = extract_ws_authority(clean);
    if target_auth.is_empty() {
        return false;
    }
    #[cfg(feature = "cloud")]
    {
        if let Some(cert) = relay_cert {
            if extract_ws_authority(&cert.ws_url) != target_auth {
                return false;
            }
            let cached_auth_pk = CACHED_OFFICIAL_RELAY_CERTS
                .get()
                .and_then(|lk| lk.read().ok())
                .and_then(|g| {
                    g.as_ref().and_then(|(b, pk, _, _)| {
                        if b == active_base_url.trim().trim_end_matches('/') {
                            pk.clone()
                        } else {
                            None
                        }
                    })
                });
            if let Some(pk) = cached_auth_pk
                && cert
                    .verify_with_authority_pubkey(&pk, now_epoch_ms())
                    .is_err()
            {
                return false;
            }
            return true;
        }
        if !cloud_is_local
            && let Some(cached) =
                cached_official_relay_certs(active_base_url, Duration::from_secs(600))
            && !cached.is_empty()
        {
            let active_cloud_auth = extract_ws_authority(active_base_url);
            if !active_cloud_auth.is_empty() && active_cloud_auth == target_auth {
                return true;
            }
            return cached
                .iter()
                .any(|c| extract_ws_authority(&c.ws_url) == target_auth);
        }
    }
    true
}

/// Builds the host's outbound WebSocket relay dial URL from a `RelayOpen` directive while
/// defensively stripping any pre-existing `role` / `token` query parameters so legacy controllers
/// never trigger `400 Bad Request: duplicate field 'role'` in `kuku-relay`.
#[cfg(any(feature = "cloud", test))]
fn build_host_relay_dial_url(relay_ws_url: &str, host_token: &str) -> String {
    let trimmed = relay_ws_url.trim();
    let (base, opt_query) = match trimmed.split_once('?') {
        Some((b, q)) => (b, Some(q)),
        None => (trimmed, None),
    };
    let mut kept_pairs: Vec<&str> = Vec::new();
    if let Some(q) = opt_query {
        for pair in q.split('&') {
            let clean_pair = pair.trim();
            if clean_pair.is_empty() {
                continue;
            }
            let key = clean_pair
                .split_once('=')
                .map_or(clean_pair, |(k, _)| k)
                .trim();
            if key.eq_ignore_ascii_case("role") || key.eq_ignore_ascii_case("token") {
                continue;
            }
            kept_pairs.push(clean_pair);
        }
    }
    let encoded_tok = percent_encode(host_token.trim());
    if kept_pairs.is_empty() {
        format!("{base}?role=host&token={encoded_tok}")
    } else {
        format!(
            "{base}?{}&role=host&token={encoded_tok}",
            kept_pairs.join("&")
        )
    }
}

/// Parses an optional JSON `SessionSafetyNotice` attached under
/// `EXT_KEY_SESSION_SAFETY_NOTICE` in signaling metadata (supports both JSON object and JSON string).
pub fn extract_session_safety_notice(
    ext: &kuku_proto::KrpExtBag,
) -> Option<crate::server::SessionSafetyNotice> {
    let val = ext.get(kuku_proto::EXT_KEY_SESSION_SAFETY_NOTICE)?;
    let notice: crate::server::SessionSafetyNotice = match val {
        serde_json::Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            serde_json::from_str(trimmed).ok()?
        }
        other => serde_json::from_value(other.clone()).ok()?,
    };
    if notice.title.trim().is_empty() && notice.body.trim().is_empty() {
        return None;
    }
    Some(notice)
}

/// Extracts a session-scoped `punch_token` (`u64` hex string) from `PunchHoleOffer.ext`
/// (or from `ext["p2p_ice_v2"]` if present).
fn extract_punch_token(ext: &kuku_proto::KrpExtBag) -> u64 {
    if let Some(tok) = ext
        .get("punch_token")
        .and_then(|v| v.as_str())
        .and_then(|s| {
            let clean = s.trim().trim_start_matches("0x").trim_start_matches("0X");
            u64::from_str_radix(clean, 16).ok()
        })
        .filter(|&t| t != 0)
    {
        return tok;
    }
    kuku_proto::P2pIceEnvelopeV2::decode_from_ext_bag(ext)
        .and_then(|env| env.punch_token)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default)]
pub struct PunchHoleReadyPayload {
    pub host_addrs: Vec<String>,
    pub ext: kuku_proto::KrpExtBag,
}

fn encode_nat_hint_into_ext(
    ext: &mut kuku_proto::KrpExtBag,
    hint: crate::udp_fast::PeerNatHint,
) {
    if hint.behavior != crate::preflight::NatBehaviorKind::Unknown {
        let _ = ext.insert_checked(
            "nat_kind",
            serde_json::Value::String(hint.behavior.as_wire_str().to_owned()),
        );
    }
    if hint.stride != 0 {
        let _ = ext.insert_checked(
            "nat_stride",
            serde_json::Value::Number(serde_json::Number::from(i64::from(hint.stride))),
        );
    }
    if hint.hairpin != crate::preflight::HairpinSupport::Unknown {
        let _ = ext.insert_checked(
            "hairpin",
            serde_json::Value::String(hint.hairpin.as_wire_str().to_owned()),
        );
    }
}

fn decode_nat_hint_from_ext(ext: &kuku_proto::KrpExtBag) -> crate::udp_fast::PeerNatHint {
    let mut behavior = ext
        .get("nat_kind")
        .and_then(|v| v.as_str())
        .map(crate::preflight::NatBehaviorKind::from_wire_str)
        .unwrap_or_default();
    let mut stride = ext
        .get("nat_stride")
        .and_then(|v| v.as_i64())
        .filter(|&n| (-64..=64).contains(&n))
        .unwrap_or(0) as i16;
    let mut hairpin = ext
        .get("hairpin")
        .and_then(|v| v.as_str())
        .map(crate::preflight::HairpinSupport::from_wire_str)
        .unwrap_or_default();
    if let Some(ice_v2) = kuku_proto::P2pIceEnvelopeV2::decode_from_ext_bag(ext) {
        if behavior == crate::preflight::NatBehaviorKind::Unknown && !ice_v2.nat.nat_kind.is_empty()
        {
            behavior = crate::preflight::NatBehaviorKind::from_wire_str(&ice_v2.nat.nat_kind);
        }
        if stride == 0
            && let Some(s) = ice_v2.nat.stride
            && s.unsigned_abs() <= 64
        {
            stride = s;
        }
        if hairpin == crate::preflight::HairpinSupport::Unknown
            && let Some(ref h) = ice_v2.nat.hairpin
        {
            hairpin = crate::preflight::HairpinSupport::from_wire_str(h);
        }
    }
    crate::udp_fast::PeerNatHint {
        behavior,
        stride,
        hairpin,
    }
}

/// Builds a controller's [`kuku_proto::P2pIceEnvelopeV2`], encodes it into `ext["p2p_ice_v2"]`
/// alongside legacy `punch_token` + `nat_kind`/`nat_stride`/`hairpin`, and returns anti-truncation
/// ordered `controller_addrs` (`<= 16` items, verified STUN `udp://` first).
fn prepare_controller_punch_ext_and_addrs(
    ext: &mut kuku_proto::KrpExtBag,
    controller_addrs: &[String],
    punch_token: u64,
    nat_hint: crate::udp_fast::PeerNatHint,
) -> Vec<String> {
    if punch_token != 0 {
        let _ = ext.insert_checked(
            "punch_token",
            serde_json::Value::String(format!("{punch_token:016x}")),
        );
    }
    encode_nat_hint_into_ext(ext, nat_hint);
    if controller_addrs.is_empty() {
        return Vec::new();
    }
    let snap = crate::p2p::env::NetworkEnvManager::global().current_snapshot();
    let stun_udp: Vec<String> = controller_addrs
        .iter()
        .filter(|a| {
            a.strip_prefix("udp://")
                .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
                .is_some_and(|sa| match sa.ip() {
                    std::net::IpAddr::V4(v4) => crate::ws::is_public_unicast_ipv4(v4),
                    std::net::IpAddr::V6(_) => false,
                })
        })
        .cloned()
        .collect();
    let ctrl_udp_port = extract_primary_udp_port(controller_addrs);
    let typed_cands = crate::p2p::candidate::gather_local_candidates(
        &snap,
        0,
        ctrl_udp_port,
        true,
        true,
        &[],
        &[],
        &stun_udp,
        &[],
    );
    let ice_env = crate::p2p::candidate::build_ice_envelope_v2(
        &snap,
        (punch_token != 0).then_some(punch_token),
        nat_hint.behavior,
        nat_hint.stride,
        nat_hint.hairpin,
        &typed_cands,
    );
    let _ = ice_env.encode_into_ext_bag(ext);
    crate::p2p::candidate::prioritize_and_merge_signaling_addrs(
        &ice_env,
        &typed_cands,
        controller_addrs,
        16,
    )
}

struct HostPunchReplyContext {
    session_id: String,
    controller_device_id: String,
    host_device_id: String,
    host_krp_port: u16,
    allow_udp_punch: bool,
    allow_ipv6_direct: bool,
    punch_token: u64,
    extra_stun: Option<String>,
    seed_wan: Vec<String>,
    known_pub_v4_for_manual: Option<std::net::Ipv4Addr>,
    is_self_hosted: bool,
}

/// Non-blocking Host `PunchHoleOffer` responder + asynchronous Trickle-ICE delta emitter:
/// - Responds in `< 5ms` when warm STUN endpoints are already cached on `HostUdpMux` (or `<= 45ms`
///   micro-peek when cold / `SymmetricEasy*`) without blocking the signaling WebSocket read loop!
/// - Places verified STUN `udp://` & UPnP mapped ports at the front of `host_addrs` (`<= 20`) and
///   encodes `ext["p2p_ice_v2"]` (`<= 1,200B`) so `.take(16)` never drops public WAN endpoints.
/// - Continues background `180ms` STUN / `120ms` manual-DDNS resolution and emits an incremental
///   `KrpExtension` (`schema: "krp.p2p.trickle.v1"`, `must_understand: false`) if new candidates
///   arrive after `PunchHoleReady`.
async fn spawn_nonblocking_host_punch_ready_and_trickle(
    ctx: HostPunchReplyContext,
    rate_gate: Arc<std::sync::Mutex<crate::p2p::puncher::PunchOfferRateGate>>,
    sig_out_tx: mpsc::UnboundedSender<String>,
) {
    let warm_wan_udp = if ctx.allow_udp_punch {
        crate::udp_fast::active_host_cached_wan_udp_addrs_nonblocking()
    } else {
        Vec::new()
    };
    let (cached_host_nat, _) = crate::udp_fast::active_host_nat_behavior();
    let needs_fresh_sample = ctx.allow_udp_punch
        && (warm_wan_udp.is_empty()
            || matches!(
                cached_host_nat,
                crate::preflight::NatBehaviorKind::SymmetricEasyInc
                    | crate::preflight::NatBehaviorKind::SymmetricEasyDec
                    | crate::preflight::NatBehaviorKind::Unknown
            ));

    let bg_stun_handle = if ctx.allow_udp_punch {
        let extra_c = ctx.extra_stun.clone();
        Some(tokio::spawn(async move {
            crate::udp_fast::active_host_discover_wan_udp_addrs_with_extra(
                true,
                extra_c.as_deref(),
                Duration::from_millis(180),
            )
            .await
        }))
    } else {
        None
    };

    let bg_manual_handle = if !ctx.is_self_hosted && ctx.host_krp_port > 0 {
        let port = ctx.host_krp_port;
        let pub_v4 = ctx.known_pub_v4_for_manual;
        Some(tokio::spawn(async move {
            tokio::time::timeout(
                Duration::from_millis(120),
                crate::p2p_config::resolve_manual_wan_advertised_addrs(port, pub_v4),
            )
            .await
            .unwrap_or_default()
        }))
    } else {
        None
    };

    let mut initial_wan_udp = warm_wan_udp;
    let mut bg_stun_pending = bg_stun_handle;
    if needs_fresh_sample
        && let Some(mut jh) = bg_stun_pending.take()
    {
        match tokio::time::timeout(Duration::from_millis(45), &mut jh).await {
            Ok(Ok(fresh)) => {
                initial_wan_udp = fresh;
            }
            Ok(Err(_)) => {}
            Err(_) => {
                bg_stun_pending = Some(jh);
            }
        }
    }

    let mut initial_manual = Vec::new();
    let mut bg_manual_pending = bg_manual_handle;
    if let Some(mut mjh) = bg_manual_pending.take() {
        match tokio::time::timeout(Duration::from_millis(15), &mut mjh).await {
            Ok(Ok(addrs)) => {
                initial_manual = addrs;
            }
            Ok(Err(_)) => {}
            Err(_) => {
                bg_manual_pending = Some(mjh);
            }
        }
    }

    let build_cands_and_legacy =
        |stun_udp: &[String], manual_addrs: &[String]| -> (
            Arc<crate::p2p::topology::NetworkSnapshot>,
            Vec<crate::p2p::candidate::Candidate>,
            Vec<String>,
        ) {
            let snap = crate::p2p::env::NetworkEnvManager::global().current_snapshot();
            let mapped = crate::portmap::active_portmap_wan_addrs();
            let host_udp_port = {
                let p = crate::udp_fast::active_host_local_udp_port();
                if p > 0 { p } else { ctx.host_krp_port }
            };
            let typed_cands = crate::p2p::candidate::gather_local_candidates(
                &snap,
                ctx.host_krp_port,
                host_udp_port,
                ctx.allow_udp_punch,
                ctx.allow_ipv6_direct,
                &mapped,
                manual_addrs,
                stun_udp,
                &[],
            );
            let mut fallback = Vec::new();
            for m in manual_addrs {
                if !fallback.contains(m) {
                    fallback.push(m.clone());
                }
            }
            for mp in &mapped {
                if !fallback.contains(mp) {
                    fallback.push(mp.clone());
                }
            }
            for u in stun_udp {
                if !fallback.contains(u) {
                    fallback.push(u.clone());
                }
            }
            if ctx.host_krp_port > 0 {
                let detected = crate::discovery::detect_local_lan_ips(ctx.host_krp_port);
                append_local_and_global_ipv6_punch_ready_addrs(
                    &detected,
                    ctx.allow_udp_punch,
                    ctx.allow_ipv6_direct,
                    &mut fallback,
                );
                if ctx.allow_ipv6_direct {
                    let direct_global_v6 =
                        crate::discovery::detect_global_direct_ipv6_ips(ctx.host_krp_port);
                    append_local_and_global_ipv6_punch_ready_addrs(
                        &direct_global_v6,
                        ctx.allow_udp_punch,
                        true,
                        &mut fallback,
                    );
                }
            }
            for w in &ctx.seed_wan {
                if !fallback.contains(w) {
                    fallback.push(w.clone());
                }
            }
            (snap, typed_cands, fallback)
        };

    let (snap0, cands0, fallback0) = build_cands_and_legacy(&initial_wan_udp, &initial_manual);
    let (host_nat, host_stride) = crate::udp_fast::active_host_nat_behavior();
    let host_hairpin = crate::udp_fast::active_host_hairpin_support();
    let ice_env0 = crate::p2p::candidate::build_ice_envelope_v2(
        &snap0,
        (ctx.punch_token != 0).then_some(ctx.punch_token),
        host_nat,
        host_stride,
        host_hairpin,
        &cands0,
    );
    let mut ready_ext = kuku_proto::KrpExtBag::new();
    encode_nat_hint_into_ext(
        &mut ready_ext,
        crate::udp_fast::PeerNatHint {
            behavior: host_nat,
            stride: host_stride,
            hairpin: host_hairpin,
        },
    );
    let _ = ice_env0.encode_into_ext_bag(&mut ready_ext);
    let prioritized_host_addrs = crate::p2p::candidate::prioritize_and_merge_signaling_addrs(
        &ice_env0,
        &cands0,
        &fallback0,
        20,
    );

    let mut ice_neg = crate::p2p::ice::IceNegotiator::new(ctx.session_id.clone(), ice_env0);

    let ready_json_opt = if ctx.is_self_hosted {
        serde_json::to_string(&SelfHostedSignalEnvelope::PunchHoleReady {
            session_id: ctx.session_id.clone(),
            host_addrs: prioritized_host_addrs,
            ext: ready_ext,
        })
        .ok()
    } else {
        serde_json::to_string(&SignalEnvelope::PunchHoleReady {
            target_device_id: ctx.controller_device_id.clone(),
            session_id: ctx.session_id.clone(),
            host_addrs: prioritized_host_addrs,
            ext: ready_ext,
        })
        .ok()
    };
    if let Some(j) = ready_json_opt
        && sig_out_tx.send(j).is_err()
    {
        return;
    }

    // Await any remaining background STUN / manual-DDNS work and emit a single Trickle-ICE delta
    // (`"krp.p2p.trickle.v1"`) if new public candidates emerged after `PunchHoleReady`.
    let mut late_wan_udp = initial_wan_udp;
    let mut has_late_update = false;
    if let Some(jh) = bg_stun_pending
        && let Ok(fresh) = jh.await
        && !fresh.is_empty()
    {
        for u in fresh {
            if !late_wan_udp.contains(&u) {
                late_wan_udp.push(u);
                has_late_update = true;
            }
        }
    }
    let mut late_manual = initial_manual;
    if let Some(mjh) = bg_manual_pending
        && let Ok(addrs) = mjh.await
        && !addrs.is_empty()
    {
        for a in addrs {
            if !late_manual.contains(&a) {
                late_manual.push(a);
                has_late_update = true;
            }
        }
    }
    if !has_late_update {
        return;
    }
    let can_trickle = rate_gate
        .lock()
        .ok()
        .is_some_and(|mut g| g.allow_trickle_frame(Instant::now()));
    if !can_trickle {
        return;
    }
    let (snap1, cands1, _) = build_cands_and_legacy(&late_wan_udp, &late_manual);
    let (nat1, stride1) = crate::udp_fast::active_host_nat_behavior();
    let hp1 = crate::udp_fast::active_host_hairpin_support();
    let env1 = crate::p2p::candidate::build_ice_envelope_v2(
        &snap1,
        (ctx.punch_token != 0).then_some(ctx.punch_token),
        nat1,
        stride1,
        hp1,
        &cands1,
    );
    if let Some(delta) = ice_neg.build_local_trickle_delta(
        snap1.epoch,
        (ctx.punch_token != 0).then_some(ctx.punch_token),
        Some(env1.nat),
        &cands1,
        true,
    ) && let Ok(val) = serde_json::to_value(&delta)
        && let Ok(payload) = kuku_proto::KrpExtPayload::try_new(val)
    {
        let ext_json_opt = if ctx.is_self_hosted {
            serde_json::to_string(&SelfHostedSignalEnvelope::KrpExtension {
                target_device_id: (!ctx.controller_device_id.trim().is_empty())
                    .then(|| ctx.controller_device_id.clone()),
                from_device_id: (!ctx.host_device_id.trim().is_empty())
                    .then(|| ctx.host_device_id.clone()),
                session_id: Some(ctx.session_id),
                schema: kuku_proto::EXT_SCHEMA_P2P_TRICKLE_V1.to_owned(),
                must_understand: false,
                payload,
            })
            .ok()
        } else {
            serde_json::to_string(&SignalEnvelope::KrpExtension {
                target_device_id: (!ctx.controller_device_id.trim().is_empty())
                    .then(|| ctx.controller_device_id.clone()),
                from_device_id: (!ctx.host_device_id.trim().is_empty())
                    .then(|| ctx.host_device_id.clone()),
                session_id: Some(ctx.session_id),
                schema: kuku_proto::EXT_SCHEMA_P2P_TRICKLE_V1.to_owned(),
                must_understand: false,
                payload,
            })
            .ok()
        };
        if let Some(ej) = ext_json_opt {
            let _ = sig_out_tx.send(ej);
        }
    }
}

fn punch_addrs_share_public_wan_ipv4(peer_addrs: &[String]) -> bool {
    let mut local_wan_v4s = Vec::new();
    if let Some(h) = crate::udp_fast::cached_host_wan_ipv4() {
        local_wan_v4s.push(h);
    }
    if let Some(s) = crate::preflight::cached_stun_public_ipv4()
        && !local_wan_v4s.contains(&s)
    {
        local_wan_v4s.push(s);
    }
    if local_wan_v4s.is_empty() {
        return false;
    }
    peer_addrs.iter().any(|cand| {
        let body = cand.trim().strip_prefix("udp://").unwrap_or(cand.trim());
        body.parse::<std::net::SocketAddr>()
            .ok()
            .and_then(|sa| match sa.ip() {
                std::net::IpAddr::V4(v4) if crate::portmap::is_routable_wan_ipv4(v4) => Some(v4),
                _ => None,
            })
            .is_some_and(|v4| local_wan_v4s.contains(&v4))
    })
}

fn is_public_unicast_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => crate::ws::is_public_unicast_ipv4(v4),
        std::net::IpAddr::V6(v6) => crate::discovery::is_global_unicast_ipv6(v6),
    }
}

struct PrflxHolePunchProbeFilter {
    expected_token: u64,
    known_wan_ips: HashSet<std::net::IpAddr>,
    unlisted_zero_sources: Vec<std::net::SocketAddr>,
}

impl PrflxHolePunchProbeFilter {
    fn new(expected_token: u64, known_wan_ips: HashSet<std::net::IpAddr>) -> Self {
        Self {
            expected_token,
            known_wan_ips,
            unlisted_zero_sources: Vec::with_capacity(2),
        }
    }

    fn accepts(&mut self, pkt: &[u8], src: std::net::SocketAddr) -> bool {
        let Some(pkt_tok) = crate::udp_stream::parse_hole_punch_probe_token(pkt) else {
            return false;
        };
        if pkt_tok == self.expected_token && self.expected_token != 0 {
            return true;
        }
        if pkt_tok != 0 {
            return false;
        }
        if self.known_wan_ips.contains(&src.ip()) {
            return true;
        }
        if !is_public_unicast_ip(src.ip()) {
            return false;
        }
        if self.unlisted_zero_sources.contains(&src) {
            return true;
        }
        if self.unlisted_zero_sources.len() < 2 {
            self.unlisted_zero_sources.push(src);
            return true;
        }
        false
    }
}

struct PrflxUdpListenerConfig {
    punch_token: u64,
    known_wan_ips: HashSet<std::net::IpAddr>,
    target_is_loopback: bool,
    prflx_tx: tokio::sync::mpsc::UnboundedSender<std::net::SocketAddr>,
    found_tx: tokio::sync::watch::Sender<Option<std::net::SocketAddr>>,
    stop_rx: tokio::sync::watch::Receiver<bool>,
    prflx_arrived_flag: Option<Arc<std::sync::atomic::AtomicBool>>,
}

#[cfg(test)]
fn spawn_prflx_udp_listener_task(
    rx_sock: Arc<tokio::net::UdpSocket>,
    cfg: PrflxUdpListenerConfig,
) -> tokio::task::JoinHandle<Option<std::net::SocketAddr>> {
    spawn_prflx_udp_listener_task_with_store(rx_sock, cfg, None)
}

fn spawn_prflx_udp_listener_task_with_store(
    rx_sock: Arc<tokio::net::UdpSocket>,
    cfg: PrflxUdpListenerConfig,
    verified_store: Option<Arc<crate::p2p::candidate::VerifiedUdpPathStore>>,
) -> tokio::task::JoinHandle<Option<std::net::SocketAddr>> {
    let PrflxUdpListenerConfig {
        punch_token,
        known_wan_ips,
        target_is_loopback,
        prflx_tx: prflx_tx_c,
        found_tx: found_tx_c,
        stop_rx: mut stop_c,
        prflx_arrived_flag,
    } = cfg;
    tokio::spawn(async move {
        let mut rbuf = [0u8; 256];
        let mut filter = PrflxHolePunchProbeFilter::new(punch_token, known_wan_ips);
        loop {
            let recv_res = tokio::select! {
                res = stop_c.changed() => {
                    if res.is_err() || *stop_c.borrow() {
                        return None;
                    }
                    continue;
                }
                r = rx_sock.recv_from(&mut rbuf) => r,
            };
            match recv_res {
                Ok((n, src)) => {
                    if src.port() == 0
                        || src.ip().is_unspecified()
                        || src.ip().is_multicast()
                        || (src.ip().is_loopback() && !target_is_loopback)
                    {
                        continue;
                    }
                    if filter.accepts(&rbuf[..n], src) {
                        if let Some(ref flag) = prflx_arrived_flag {
                            flag.store(true, std::sync::atomic::Ordering::Relaxed);
                        }
                        if let Some(ref store) = verified_store {
                            store.insert_path(crate::p2p::candidate::VerifiedUdpPath::new(
                                Arc::clone(&rx_sock),
                                src,
                                Some(punch_token),
                                kuku_proto::P2pRouteClassWire::PhysicalWan,
                            ));
                        } else {
                            crate::udp_stream::stash_punched_client_socket_with_token(
                                src,
                                Arc::clone(&rx_sock),
                                Some(punch_token),
                            );
                        }
                        let _ = prflx_tx_c.send(src);
                        let _ = found_tx_c.send_if_modified(|cur| {
                            if cur.is_none() {
                                *cur = Some(src);
                                true
                            } else {
                                false
                            }
                        });
                        return Some(src);
                    }
                }
                Err(e)
                    if e.kind() == std::io::ErrorKind::ConnectionReset
                        || e.raw_os_error() == Some(10054) =>
                {
                    continue;
                }
                Err(_) => return None,
            }
        }
    })
}

/// Controller-side EasyTier Birthday Paradox Role 1 (`SymmetricHard` Controller vs `Cone/Easy` Host):
/// Opens `M` ephemeral UDP sockets (`160` Win/Linux / `96` macOS/mobile), sprays paced outbound
/// waves (`[0, 150, 400, 750]ms`) toward the Host's WAN port(s), and awaits an inbound
/// token-authenticated probe on any of the `M` sockets.
/// Records only the winning socket into the session's `VerifiedUdpPathStore`.
fn spawn_controller_birthday_role1_task(
    host_wan_v4_targets: Vec<std::net::SocketAddr>,
    punch_token: u64,
    target_is_loopback: bool,
    prflx_tx: tokio::sync::mpsc::UnboundedSender<std::net::SocketAddr>,
    found_tx: tokio::sync::watch::Sender<Option<std::net::SocketAddr>>,
    stop_rx: tokio::sync::watch::Receiver<bool>,
    verified_store: Arc<crate::p2p::candidate::VerifiedUdpPathStore>,
) -> Option<tokio::task::JoinHandle<Option<std::net::SocketAddr>>> {
    spawn_controller_role1_punch_task(
        host_wan_v4_targets,
        punch_token,
        target_is_loopback,
        prflx_tx,
        found_tx,
        stop_rx,
        None,
        None,
        verified_store,
    )
}

#[allow(clippy::too_many_arguments)]
fn spawn_controller_role1_punch_task(
    host_wan_v4_targets: Vec<std::net::SocketAddr>,
    punch_token: u64,
    target_is_loopback: bool,
    prflx_tx: tokio::sync::mpsc::UnboundedSender<std::net::SocketAddr>,
    found_tx: tokio::sync::watch::Sender<Option<std::net::SocketAddr>>,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
    max_sockets_override: Option<usize>,
    stride_window_hint: Option<i16>,
    verified_store: Arc<crate::p2p::candidate::VerifiedUdpPathStore>,
) -> Option<tokio::task::JoinHandle<Option<std::net::SocketAddr>>> {
    if host_wan_v4_targets.is_empty() || punch_token == 0 {
        return None;
    }
    let first_target_ip = host_wan_v4_targets.first().map(|sa| sa.ip());
    let target_key = first_target_ip
        .map(|ip| ip.to_string())
        .unwrap_or_else(|| "birthday".to_owned());
    let flight_guard =
        crate::p2p::puncher::PerTargetBirthdayBudget::global().try_acquire(&target_key, first_target_ip)?;
    let expanded_targets: Vec<std::net::SocketAddr> = match stride_window_hint {
        Some(stride) => {
            let mut out = Vec::new();
            for base in host_wan_v4_targets.iter().take(2) {
                if !out.contains(base) {
                    out.push(*base);
                }
                if stride != 0 {
                    for p in crate::preflight::generate_stride_predicted_ports(base.port(), stride, 16)
                    {
                        let cand = std::net::SocketAddr::new(base.ip(), p);
                        if !out.contains(&cand) {
                            out.push(cand);
                        }
                    }
                } else {
                    for d in [-1i32, 1, -2, 2, -3, 3, -4, 4] {
                        let np = i32::from(base.port()) + d;
                        if (1024..=65535).contains(&np) {
                            let cand = std::net::SocketAddr::new(base.ip(), np as u16);
                            if !out.contains(&cand) {
                                out.push(cand);
                            }
                        }
                    }
                }
            }
            out
        }
        None => host_wan_v4_targets.iter().take(2).copied().collect(),
    };
    let known_wan_ips: HashSet<std::net::IpAddr> =
        host_wan_v4_targets.iter().map(|sa| sa.ip()).collect();
    let probe_filter = Arc::new(std::sync::Mutex::new(PrflxHolePunchProbeFilter::new(
        punch_token,
        known_wan_ips,
    )));
    Some(tokio::spawn(async move {
        let _flight_guard = flight_guard;
        #[cfg_attr(not(unix), allow(unused_mut))]
        let mut m_sockets: usize = max_sockets_override.unwrap_or(if cfg!(any(
            target_os = "macos",
            target_os = "android",
            target_os = "ios",
            target_env = "ohos"
        )) {
            96
        } else {
            160
        });
        #[cfg(unix)]
        {
            let mut rl = libc::rlimit {
                rlim_cur: 0,
                rlim_max: 0,
            };
            // SAFETY: `rl` is a valid stack-allocated `libc::rlimit` struct for `RLIMIT_NOFILE`.
            if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) } == 0
                && rl.rlim_cur != libc::RLIM_INFINITY
            {
                let cur = rl.rlim_cur;
                let headroom_cap = cur.saturating_sub(128) as usize;
                m_sockets = m_sockets.min(headroom_cap);
                if cur <= 256 {
                    m_sockets = m_sockets.min(32);
                } else if cur <= 512 {
                    m_sockets = m_sockets.min(64);
                }
            }
        }
        if m_sockets == 0 {
            return None;
        }
        let mut socks = Vec::with_capacity(m_sockets);
        for _ in 0..m_sockets {
            if let Some(s) = crate::preflight::bind_physical_or_any_v4_udp_socket(0) {
                socks.push(Arc::new(s));
            } else {
                // Gracefully stop early on fd exhaustion (`EMFILE`/`ENFILE`) or bind failure.
                break;
            }
        }
        if socks.is_empty() {
            return None;
        }
        let start_instant = tokio::time::Instant::now();
        let pkt = crate::udp_stream::build_hole_punch_probe_with_token(
            rand::random::<u64>(),
            punch_token,
        );
        for s in &socks {
            for target in &expanded_targets {
                let _ = s.send_to(&pkt, *target).await;
            }
        }
        let send_socks = socks.clone();
        let mut set: tokio::task::JoinSet<Option<std::net::SocketAddr>> =
            tokio::task::JoinSet::new();
        for sock in socks {
            let prflx_tx_s = prflx_tx.clone();
            let found_tx_s = found_tx.clone();
            let filter_s = Arc::clone(&probe_filter);
            let store_s = Arc::clone(&verified_store);
            set.spawn(async move {
                let mut rbuf = [0u8; 256];
                loop {
                    match sock.recv_from(&mut rbuf).await {
                        Ok((n, src)) => {
                            if src.port() < 1024
                                || src.ip().is_unspecified()
                                || src.ip().is_multicast()
                                || (src.ip().is_loopback() && !target_is_loopback)
                            {
                                continue;
                            }
                            if filter_s
                                .lock()
                                .is_ok_and(|mut f| f.accepts(&rbuf[..n], src))
                            {
                                store_s.insert_path(
                                    crate::p2p::candidate::VerifiedUdpPath::new(
                                        Arc::clone(&sock),
                                        src,
                                        Some(punch_token),
                                        kuku_proto::P2pRouteClassWire::PhysicalWan,
                                    )
                                    .with_siblings_and_stride(Vec::new(), stride_window_hint),
                                );
                                let _ = prflx_tx_s.send(src);
                                let _ = found_tx_s.send_if_modified(|cur| {
                                    if cur.is_none() {
                                        *cur = Some(src);
                                        true
                                    } else {
                                        false
                                    }
                                });
                                return Some(src);
                            }
                        }
                        Err(e)
                            if e.kind() == std::io::ErrorKind::ConnectionReset
                                || e.raw_os_error() == Some(10054) =>
                        {
                            continue;
                        }
                        Err(_) => return None,
                    }
                }
            });
        }
        const WAVE_DELAYS_MS: [u64; 3] = [150, 400, 750];
        let mut next_wave_idx: usize = 0;
        let wave_sleep = tokio::time::sleep_until(
            start_instant + Duration::from_millis(WAVE_DELAYS_MS[0]),
        );
        tokio::pin!(wave_sleep);
        let deadline = tokio::time::sleep_until(start_instant + Duration::from_millis(1200));
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => return None,
                _ = &mut wave_sleep, if next_wave_idx < WAVE_DELAYS_MS.len() => {
                    let wave_pkt = crate::udp_stream::build_hole_punch_probe_with_token(
                        rand::random::<u64>(),
                        punch_token,
                    );
                    for s in &send_socks {
                        for target in &expanded_targets {
                            let _ = s.send_to(&wave_pkt, *target).await;
                        }
                    }
                    next_wave_idx += 1;
                    if next_wave_idx < WAVE_DELAYS_MS.len() {
                        wave_sleep.as_mut().reset(
                            start_instant + Duration::from_millis(WAVE_DELAYS_MS[next_wave_idx]),
                        );
                    }
                }
                res = stop_rx.changed() => {
                    if res.is_err() || *stop_rx.borrow() {
                        return None;
                    }
                }
                res = set.join_next() => {
                    match res {
                        Some(Ok(Some(src))) => {
                            set.abort_all();
                            return Some(src);
                        }
                        Some(_) => {
                            if set.is_empty() {
                                return None;
                            }
                        }
                        None => return None,
                    }
                }
            }
        }
    }))
}

/// Controller-side EasyTier Birthday Paradox Role 2 (`Cone/Easy` Controller vs `SymmetricHard` Host):
/// Sprays `K` random destination-port probes (`640` desktop / `480` mobile) from `wan_psock` so
/// Host's `M` ephemeral sockets collide on open pinholes.
fn spawn_controller_birthday_role2_spray(
    wan_psock: Arc<tokio::net::UdpSocket>,
    host_wan_v4_targets: Vec<std::net::SocketAddr>,
    punch_token: u64,
    mut stop_rx: tokio::sync::watch::Receiver<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut targets: Vec<std::net::SocketAddr> = Vec::with_capacity(3);
        for sa in host_wan_v4_targets {
            if let std::net::IpAddr::V4(v4) = sa.ip()
                && crate::portmap::is_routable_wan_ipv4(v4)
                && !targets.iter().any(|t| t.ip() == sa.ip())
            {
                targets.push(sa);
                if targets.len() >= 3 {
                    break;
                }
            }
        }
        let Some(&primary) = targets.first() else {
            return;
        };
        let k_ports: usize =
            if cfg!(any(target_os = "android", target_os = "ios", target_env = "ohos")) {
                480
            } else {
                640
            };
        let ports = crate::preflight::generate_birthday_probe_ports(Some(primary.port()), k_ports);
        let base_nonce = rand::random::<u64>();
        for (idx, p) in ports.into_iter().enumerate() {
            if *stop_rx.borrow() {
                break;
            }
            let pkt = crate::udp_stream::build_hole_punch_probe_with_token(
                base_nonce.wrapping_add(idx as u64),
                punch_token,
            );
            let target_sa = targets[idx % targets.len()];
            let dst = std::net::SocketAddr::new(target_sa.ip(), p);
            let _ = wan_psock.send_to(&pkt, dst).await;
            if idx % 64 == 63 {
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_millis(8)) => {}
                    res = stop_rx.changed() => {
                        if res.is_err() || *stop_rx.borrow() {
                            break;
                        }
                    }
                }
            }
        }
    })
}

/// Strips query parameters from a relay WebSocket URL so access tokens never leak into logs.
#[cfg(any(feature = "cloud", test))]
fn redact_relay_url_for_log(url: &str) -> &str {
    url.split('?').next().unwrap_or(url)
}

/// Filters `PunchHoleOffer.peer_addrs` to safe unicast endpoints (`port >= 1024`), preserving up
/// to 4 local RFC1918 LAN endpoints FIRST (for stateful firewall hole-punching) plus up to
/// `max_wan_v4` public WAN IPv4 and 4 IPv6 unicast endpoints while dropping broadcast, multicast,
/// loopback, link-local, Fake-IP (`198.18.0.0/15`), privileged ports, and foreign RFC1918 LAN IPs
/// unless both peers share the same NAT gateway (`same_nat_peer == true` inter-VLAN direct).
#[cfg(test)]
fn sanitize_punch_hole_candidates(raw: &[String], cloud_is_local: bool) -> Vec<String> {
    sanitize_punch_hole_candidates_with_options(raw, cloud_is_local, false, 4)
}

fn sanitize_punch_hole_candidates_with_options(
    raw: &[String],
    cloud_is_local: bool,
    same_nat_peer: bool,
    max_wan_v4: usize,
) -> Vec<String> {
    let local_prefixes: HashSet<[u8; 3]> = crate::discovery::detect_local_lan_ips(0)
        .iter()
        .filter_map(|s| match s.parse::<std::net::SocketAddr>().ok()?.ip() {
            std::net::IpAddr::V4(v4) => {
                let o = v4.octets();
                Some([o[0], o[1], o[2]])
            }
            std::net::IpAddr::V6(_) => None,
        })
        .collect();
    let wan_v4_cap = max_wan_v4.max(4);
    let mut lan_out = Vec::with_capacity(4);
    let mut inter_vlan_udp_count = 0usize;
    let mut wan_v4_out = Vec::with_capacity(wan_v4_cap);
    let mut wan_v6_out = Vec::with_capacity(4);
    for cand in raw {
        if lan_out.len() >= 4 && wan_v4_out.len() >= wan_v4_cap && wan_v6_out.len() >= 4 {
            break;
        }
        let trimmed = cand.trim();
        let (is_udp, body) = match trimmed.strip_prefix("udp://") {
            Some(b) => (true, b),
            None => (false, trimmed),
        };
        let Ok(sa) = body.parse::<std::net::SocketAddr>() else {
            continue;
        };
        if sa.port() < 1024 {
            continue;
        };
        let mut is_local_lan_cand = false;
        let mut is_inter_vlan_udp = false;
        let ip_ok = match sa.ip() {
            std::net::IpAddr::V4(v4) => {
                if v4.is_unspecified()
                    || v4.is_broadcast()
                    || v4.is_multicast()
                    || v4.is_link_local()
                    || v4.is_documentation()
                    || crate::ws::is_fake_tun_ipv4(std::net::IpAddr::V4(v4))
                {
                    false
                } else if v4.is_loopback() {
                    is_local_lan_cand = true;
                    cloud_is_local
                } else if v4.is_private() {
                    is_local_lan_cand = true;
                    let o = v4.octets();
                    let local_lan = cloud_is_local
                        || crate::discovery::find_local_physical_lan_bind_v4(v4).is_some()
                        || local_prefixes.contains(&[o[0], o[1], o[2]]);
                    if local_lan {
                        true
                    } else if same_nat_peer && is_udp && inter_vlan_udp_count < 2 {
                        is_inter_vlan_udp = true;
                        true
                    } else {
                        false
                    }
                } else {
                    true
                }
            }
            std::net::IpAddr::V6(v6) => {
                if v6.is_unspecified() || v6.is_multicast() || v6.is_unicast_link_local() {
                    false
                } else if v6.is_loopback() || v6.is_unique_local() {
                    is_local_lan_cand = true;
                    cloud_is_local
                } else {
                    crate::discovery::is_global_unicast_ipv6(v6)
                }
            }
        };
        if !ip_ok {
            continue;
        }
        let canonical = if is_udp {
            format!("udp://{sa}")
        } else {
            sa.to_string()
        };
        if is_local_lan_cand {
            if lan_out.len() < 4 && !lan_out.contains(&canonical) {
                lan_out.push(canonical);
                if is_inter_vlan_udp {
                    inter_vlan_udp_count += 1;
                }
            }
        } else if sa.is_ipv4() {
            if wan_v4_out.len() < wan_v4_cap && !wan_v4_out.contains(&canonical) {
                wan_v4_out.push(canonical);
            }
        } else if wan_v6_out.len() < 4 && !wan_v6_out.contains(&canonical) {
            wan_v6_out.push(canonical);
        }
    }
    lan_out.extend(wan_v4_out);
    lan_out.extend(wan_v6_out);
    lan_out
}

/// Converts `http(s)://host:port` to `ws(s)://host:port/v1/signal`.
#[cfg(feature = "cloud")]
pub fn http_base_to_ws_signal(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}/v1/signal")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}/v1/signal")
    } else {
        format!("ws://{trimmed}/v1/signal")
    }
}

static SHARED_HTTP_CLIENT: OnceLock<RwLock<reqwest::Client>> = OnceLock::new();
static DIRECT_HTTP_CLIENT: OnceLock<RwLock<reqwest::Client>> = OnceLock::new();
#[cfg(feature = "cloud")]
static OTA_DOWNLOAD_CLIENT: OnceLock<RwLock<reqwest::Client>> = OnceLock::new();
#[cfg(feature = "cloud")]
static OTA_DIRECT_DOWNLOAD_CLIENT: OnceLock<RwLock<reqwest::Client>> = OnceLock::new();
static PREFER_DIRECT_HTTP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(feature = "cloud")]
static WHOAMI_CACHE: OnceLock<RwLock<Option<(String, String, Instant)>>> = OnceLock::new();
#[cfg(feature = "cloud")]
#[allow(clippy::type_complexity)]
static NEAREST_RELAY_CACHE: OnceLock<
    RwLock<Option<(String, OfficialRelayNodeCert, u32, Instant)>>,
> = OnceLock::new();
#[cfg(feature = "cloud")]
#[allow(clippy::type_complexity)]
static CACHED_OFFICIAL_RELAY_CERTS: OnceLock<
    RwLock<Option<(String, Option<String>, Vec<OfficialRelayNodeCert>, Instant)>>,
> = OnceLock::new();
static SELF_HOSTED_PUBKEY_CACHE: OnceLock<RwLock<Option<(String, String, Instant)>>> =
    OnceLock::new();

#[cfg(feature = "cloud")]
const HEALTHY_ORIGIN_PRIMARY_RETRY_COOLDOWN: Duration = Duration::from_secs(300);

#[cfg(feature = "cloud")]
static LAST_HEALTHY_OFFICIAL_ORIGIN: OnceLock<RwLock<Option<(String, Instant, Instant)>>> =
    OnceLock::new();

#[cfg(feature = "cloud")]
fn record_healthy_official_origin(base_url: &str) {
    let clean = base_url.trim().trim_end_matches('/');
    if !is_official_default_cloud_origin(clean) {
        return;
    }
    let now = Instant::now();
    let lock = LAST_HEALTHY_OFFICIAL_ORIGIN.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = lock.write() {
        let fallback_since = match g.as_ref() {
            Some((prev_url, prev_since, _)) if prev_url == clean => *prev_since,
            _ => now,
        };
        *g = Some((clean.to_owned(), fallback_since, now));
    }
}

#[cfg(feature = "cloud")]
fn preferred_healthy_official_origin() -> Option<String> {
    let lock = LAST_HEALTHY_OFFICIAL_ORIGIN.get()?;
    let g = lock.read().ok()?;
    let (ref url, fallback_since, last_ok) = *g.as_ref()?;
    // Expire fallback promotion 300s after entering fallback so HTTP always re-probes primary.
    if fallback_since.elapsed() < HEALTHY_ORIGIN_PRIMARY_RETRY_COOLDOWN
        && last_ok.elapsed() < HEALTHY_ORIGIN_PRIMARY_RETRY_COOLDOWN
    {
        Some(url.clone())
    } else {
        None
    }
}

#[cfg(feature = "cloud")]
fn is_official_default_cloud_origin(url: &str) -> bool {
    let trimmed = url.trim().trim_end_matches('/').to_ascii_lowercase();
    matches!(
        trimmed.as_str(),
        "https://control-remote.kukuvm.com"
            | "https://cloud.kukuvm.com"
            | "https://api.kukuvm.com"
    )
}

/// Resolves the active primary + fallback `KuKu Cloud` base URLs when connected to the official
/// `control-remote.kukuvm.com` / `cloud.kukuvm.com` / `api.kukuvm.com` origin, seamlessly honoring signed control-plane hot-migrations.
#[cfg(feature = "cloud")]
pub fn resolve_effective_cloud_base_url(requested: &str) -> (String, Vec<String>) {
    let clean_req = requested.trim().trim_end_matches('/').to_owned();
    if !is_official_default_cloud_origin(&clean_req) {
        return (clean_req, Vec::new());
    }
    let prof = crate::net_profile::active_network_profile();
    let mut primary = clean_req.clone();
    if let Some(pref) = prof
        .preferred_cloud_base_url
        .as_deref()
        .map(|s| s.trim().trim_end_matches('/'))
        .filter(|s| s.starts_with("https://"))
    {
        primary = pref.to_owned();
    }
    let mut fallbacks: Vec<String> = Vec::new();
    for fb in &prof.fallback_cloud_base_urls {
        let c = fb.trim().trim_end_matches('/');
        if c.starts_with("https://") && c != primary && !fallbacks.iter().any(|x| x == c) {
            fallbacks.push(c.to_owned());
        }
    }
    if clean_req != primary && !fallbacks.iter().any(|x| x == &clean_req) {
        fallbacks.push(clean_req);
    }
    for builtin in [
        "https://control-remote.kukuvm.com",
        "https://cloud.kukuvm.com",
        "https://api.kukuvm.com",
    ] {
        if builtin != primary && !fallbacks.iter().any(|x| x == builtin) {
            fallbacks.push(builtin.to_owned());
        }
    }
    (primary, fallbacks)
}

/// Builds deduplicated `/v1/signal` WebSocket candidate URLs for direct signaling fallback,
/// prioritizing `preferred` (when both `base_url` and `preferred` are official cloud origins),
/// followed by `resolve_effective_cloud_base_url(base_url)` and `base_url` itself.
#[cfg(feature = "cloud")]
fn signal_fallback_ws_urls(base_url: &str, preferred: Option<&str>) -> Vec<String> {
    let clean_base = base_url.trim().trim_end_matches('/');
    let mut bases: Vec<String> = Vec::new();
    let mut push_base = |cand: &str| {
        let c = cand.trim().trim_end_matches('/');
        if !c.is_empty() && !bases.iter().any(|existing| existing.eq_ignore_ascii_case(c)) {
            bases.push(c.to_owned());
        }
    };
    if is_official_default_cloud_origin(clean_base)
        && let Some(pref) = preferred
        && is_official_default_cloud_origin(pref)
    {
        push_base(pref);
    }
    let (eff_primary, eff_fallbacks) = resolve_effective_cloud_base_url(base_url);
    push_base(&eff_primary);
    for fb in eff_fallbacks {
        push_base(&fb);
    }
    push_base(clean_base);

    let mut ws_urls: Vec<String> = Vec::with_capacity(bases.len());
    for b in bases {
        let ws = http_base_to_ws_signal(&b);
        if !ws_urls.iter().any(|existing| existing.eq_ignore_ascii_case(&ws)) {
            ws_urls.push(ws);
        }
    }
    ws_urls
}

/// Connects to `/v1/signal` across deduplicated cloud origins within `total_budget`,
/// failing over whenever an origin rejects or stalls on TCP/TLS/WS handshake.
#[cfg(feature = "cloud")]
async fn connect_signal_ws_with_failover(
    base_url: &str,
    total_budget: Duration,
) -> Result<(crate::ws::WsStream, Vec<u8>), String> {
    let deadline = Instant::now() + total_budget;
    let ws_urls = signal_fallback_ws_urls(base_url, preferred_healthy_official_origin().as_deref());
    let mut last_err = "no signal candidate urls".to_owned();
    for (idx, sig_url) in ws_urls.iter().enumerate() {
        let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
        else {
            break;
        };
        let attempt_timeout = if idx + 1 < ws_urls.len() {
            remaining.min(Duration::from_millis(700))
        } else {
            remaining
        };
        match tokio::time::timeout(attempt_timeout, client_ws_connect(sig_url, "/v1/signal")).await
        {
            Ok(Ok(conn)) => {
                if let Some(host_and_port) = sig_url
                    .strip_prefix("wss://")
                    .and_then(|s| s.strip_suffix("/v1/signal"))
                {
                    record_healthy_official_origin(&format!("https://{host_and_port}"));
                }
                return Ok(conn);
            }
            Ok(Err(e)) => {
                last_err = format!("{sig_url}: {e}");
            }
            Err(_) => {
                last_err = format!(
                    "{sig_url}: connect timeout ({}ms)",
                    attempt_timeout.as_millis()
                );
            }
        }
    }
    Err(format!("signal connect failed: {last_err}"))
}

/// Per-node capability and pool partition metadata returned by `/v1/mesh/relay/nodes`.
#[cfg(feature = "cloud")]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RelayNodePoolMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_url: Option<String>,
    #[serde(default)]
    pub supports_http_tunnel: bool,
    #[serde(default)]
    pub tls_enabled: bool,
    #[serde(default)]
    pub pool_kind: String,
    #[serde(default)]
    pub pool_tier: String,
    #[serde(default)]
    pub max_parallel_lanes: u32,
}

#[cfg(feature = "cloud")]
static CACHED_OFFICIAL_RELAY_POOL_META: OnceLock<RwLock<HashMap<String, RelayNodePoolMeta>>> =
    OnceLock::new();

#[cfg(feature = "cloud")]
pub fn cache_official_relay_pool_meta(caps: HashMap<String, RelayNodePoolMeta>) {
    let lock = CACHED_OFFICIAL_RELAY_POOL_META.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut guard) = lock.write() {
        *guard = caps;
    }
}

#[cfg(feature = "cloud")]
pub fn cached_official_relay_pool_meta(node_id: &str) -> Option<RelayNodePoolMeta> {
    CACHED_OFFICIAL_RELAY_POOL_META
        .get()
        .and_then(|lock| lock.read().ok())
        .and_then(|guard| guard.get(node_id).cloned())
}

#[cfg(feature = "cloud")]
pub fn cache_official_relay_certs(
    base_url: &str,
    authority_pubkey_hex: Option<&str>,
    certs: Vec<OfficialRelayNodeCert>,
) {
    set_trusted_cloud_authority_pubkey(authority_pubkey_hex);
    if certs.is_empty() {
        return;
    }
    let clean_base = base_url.trim().trim_end_matches('/').to_owned();
    let cache = CACHED_OFFICIAL_RELAY_CERTS.get_or_init(|| RwLock::new(None));
    if let Ok(mut guard) = cache.write() {
        let pinned_auth = authority_pubkey_hex
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .or_else(|| guard.as_ref().and_then(|(_, prev_a, _, _)| prev_a.clone()));
        *guard = Some((clean_base.clone(), pinned_auth, certs, Instant::now()));
    }
    sync_cached_official_relay_stun_endpoints(&clean_base);
}

#[cfg(feature = "cloud")]
fn sync_cached_official_relay_stun_endpoints(base_url: &str) {
    let clean_base = base_url.trim().trim_end_matches('/');
    let Some(certs) = cached_official_relay_certs(clean_base, Duration::from_secs(600)) else {
        return;
    };
    let mut ranked_urls: Vec<String> = Vec::with_capacity(3);
    if let Some(rtt_lock) = RELAY_RTT_TABLE_CACHE.get()
        && let Ok(guard) = rtt_lock.read()
        && let Some((ref base, ref probes, ts)) = *guard
        && base == clean_base
        && ts.elapsed() < Duration::from_secs(300)
    {
        for p in probes {
            if let Some(c) = certs.iter().find(|c| c.node_id == p.node_id)
                && !ranked_urls.contains(&c.ws_url)
            {
                ranked_urls.push(c.ws_url.clone());
                if ranked_urls.len() >= 3 {
                    break;
                }
            }
        }
    }
    if ranked_urls.is_empty()
        && let Some(near_lock) = NEAREST_RELAY_CACHE.get()
        && let Ok(guard) = near_lock.read()
        && let Some((ref base, ref cert, _, ts)) = *guard
        && base == clean_base
        && ts.elapsed() < Duration::from_secs(300)
    {
        ranked_urls.push(cert.ws_url.clone());
    }
    for c in &certs {
        if ranked_urls.len() >= 3 {
            break;
        }
        if !ranked_urls.contains(&c.ws_url) {
            ranked_urls.push(c.ws_url.clone());
        }
    }
    crate::preflight::register_official_relay_stun_ws_urls(
        ranked_urls.iter().map(String::as_str),
    );
}

#[cfg(feature = "cloud")]
fn cached_official_relay_certs(base_url: &str, max_age: Duration) -> Option<Vec<OfficialRelayNodeCert>> {
    let clean_base = base_url.trim().trim_end_matches('/');
    let guard = CACHED_OFFICIAL_RELAY_CERTS
        .get_or_init(|| RwLock::new(None))
        .read()
        .ok()?;
    let (ref base, _, ref certs, ts) = *guard.as_ref()?;
    if base == clean_base && !certs.is_empty() && ts.elapsed() < max_age {
        Some(certs.clone())
    } else {
        None
    }
}

fn make_http_client_inner_with_pool(bypass_proxy: bool, pool_max_idle: usize) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(12))
        .connect_timeout(Duration::from_millis(4500))
        .pool_max_idle_per_host(pool_max_idle)
        .pool_idle_timeout(Duration::from_secs(15))
        .tcp_nodelay(true)
        .user_agent(concat!("KuKuRemote/", env!("CARGO_PKG_VERSION")));
    // Note: reqwest 0.13 in this workspace uses `default-features = false, features = ["json", "rustls"]`
    // without `http2`, so `http2_keep_alive_interval` / `http2_keep_alive_timeout` are cfg-gated out.
    if bypass_proxy {
        builder = builder.no_proxy();
    } else {
        builder = builder.proxy(reqwest::Proxy::custom(
            crate::system_proxy::resolve_http_proxy_for_url,
        ));
    }
    if let Ok(tls) = crate::ws::rustls_http_client_config() {
        builder = builder.tls_backend_preconfigured(tls);
    }
    builder.build().unwrap_or_else(|_| {
        let mut fb = reqwest::Client::builder();
        if bypass_proxy {
            fb = fb.no_proxy();
        }
        if let Ok(tls) = crate::ws::rustls_http_client_config() {
            fb = fb.tls_backend_preconfigured(tls);
        }
        fb.build().expect("pure-rust rustls HTTP client must build")
    })
}

fn make_http_client_inner(bypass_proxy: bool) -> reqwest::Client {
    make_http_client_inner_with_pool(bypass_proxy, 4)
}

#[cfg(feature = "cloud")]
fn make_fresh_single_shot_http_client(bypass_proxy: bool) -> reqwest::Client {
    make_http_client_inner_with_pool(bypass_proxy, 0)
}

fn make_fresh_http_client() -> reqwest::Client {
    make_http_client_inner(false)
}

fn make_fresh_direct_http_client() -> reqwest::Client {
    make_http_client_inner(true)
}

fn shared_http_client() -> reqwest::Client {
    let lock = SHARED_HTTP_CLIENT.get_or_init(|| RwLock::new(make_fresh_http_client()));
    lock.read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| make_fresh_http_client())
}

fn direct_http_client() -> reqwest::Client {
    let lock = DIRECT_HTTP_CLIENT.get_or_init(|| RwLock::new(make_fresh_direct_http_client()));
    lock.read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| make_fresh_direct_http_client())
}

#[cfg(feature = "cloud")]
fn make_ota_http_client_inner(bypass_proxy: bool) -> reqwest::Client {
    let mut builder = reqwest::Client::builder()
        .timeout(Duration::from_secs(300))
        .connect_timeout(Duration::from_secs(6))
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(Duration::from_secs(30))
        .tcp_nodelay(true)
        .user_agent(concat!("KuKuUpdater/", env!("CARGO_PKG_VERSION")));
    if bypass_proxy {
        builder = builder.no_proxy();
    } else {
        builder = builder.proxy(reqwest::Proxy::custom(
            crate::system_proxy::resolve_http_proxy_for_url,
        ));
    }
    if let Ok(tls) = crate::ws::rustls_http_client_config() {
        builder = builder.tls_backend_preconfigured(tls);
    }
    builder.build().unwrap_or_else(|_| {
        let mut fb = reqwest::Client::builder();
        if bypass_proxy {
            fb = fb.no_proxy();
        }
        if let Ok(tls) = crate::ws::rustls_http_client_config() {
            fb = fb.tls_backend_preconfigured(tls);
        }
        fb.build().expect("pure-rust rustls HTTP client must build")
    })
}

#[cfg(feature = "cloud")]
fn ota_http_client() -> reqwest::Client {
    let lock = OTA_DOWNLOAD_CLIENT.get_or_init(|| RwLock::new(make_ota_http_client_inner(false)));
    lock.read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| make_ota_http_client_inner(false))
}

#[cfg(feature = "cloud")]
fn ota_direct_http_client() -> reqwest::Client {
    let lock =
        OTA_DIRECT_DOWNLOAD_CLIENT.get_or_init(|| RwLock::new(make_ota_http_client_inner(true)));
    lock.read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| make_ota_http_client_inner(true))
}

/// Flushes pooled HTTP/TLS keep-alive sockets, stale `/v1/signal` brokers, and WAN IP / Relay RTT
/// caches immediately after an OS network switch (e.g. Android 5G <-> Wi-Fi roaming) so reconnect
/// attempts dial over the newly active interface without hanging on blackholed sockets.
pub fn reset_network_transports() {
    reset_network_transports_inner(true);
}

#[cfg_attr(not(feature = "cloud"), allow(unused_variables))]
fn reset_network_transports_inner(reset_ota_clients: bool) {
    crate::discovery::invalidate_local_lan_ip_cache();
    crate::system_proxy::invalidate_cache();
    crate::ws::flush_dns_cache();
    PREFER_DIRECT_HTTP.store(false, std::sync::atomic::Ordering::Relaxed);
    #[cfg(feature = "cloud")]
    if let Some(cache) = TUN_BYPASS_HTTP_CACHE.get()
        && let Ok(mut g) = cache.write()
    {
        g.clear();
    }
    if let Some(lock) = SHARED_HTTP_CLIENT.get()
        && let Ok(mut g) = lock.write() {
            *g = make_fresh_http_client();
        }
    if let Some(lock) = DIRECT_HTTP_CLIENT.get()
        && let Ok(mut g) = lock.write() {
            *g = make_fresh_direct_http_client();
        }
    #[cfg(feature = "cloud")]
    {
        if reset_ota_clients {
            if let Some(lock) = OTA_DOWNLOAD_CLIENT.get()
                && let Ok(mut g) = lock.write()
            {
                *g = make_ota_http_client_inner(false);
            }
            if let Some(lock) = OTA_DIRECT_DOWNLOAD_CLIENT.get()
                && let Ok(mut g) = lock.write()
            {
                *g = make_ota_http_client_inner(true);
            }
        }
        if let Some(w) = WHOAMI_CACHE.get()
            && let Ok(mut g) = w.write()
        {
            *g = None;
        }
        if let Some(n) = NEAREST_RELAY_CACHE.get()
            && let Ok(mut g) = n.write()
        {
            *g = None;
        }
        if let Some(ne) = NEAREST_RELAY_EMPTY_CACHE.get()
            && let Ok(mut g) = ne.write()
        {
            *g = None;
        }
        if let Some(rt) = RELAY_RTT_TABLE_CACHE.get()
            && let Ok(mut g) = rt.write()
        {
            *g = None;
        }
        if let Some(rc) = CACHED_OFFICIAL_RELAY_CERTS.get()
            && let Ok(mut g) = rc.write()
        {
            *g = None;
        }
        if let Some(br) = ACTIVE_SIGNAL_BROKERS.get()
            && let Ok(mut g) = br.write()
        {
            g.clear();
        }
    }
    invalidate_punch_hole_cooldown_cache();
    invalidate_recent_direct_p2p_addrs();
    crate::portmap::invalidate_portmap_cache();
    crate::preflight::invalidate_udp_preflight_cache();
}

/// S15: Foreground-wakeup transport reset that ONLY clears `recent_p2p_same_nic` when the NIC
/// fingerprint actually changed, preventing mobile foreground resume on the same network from
/// slashing the P2P head-start window to 450ms and losing to OfficialRelay.
pub fn reset_network_transports_for_wakeup(nic_changed: bool) {
    if nic_changed {
        reset_network_transports();
    } else {
        invalidate_punch_hole_cooldown_cache();
    }
}

fn extract_http_err_message(status: reqwest::StatusCode, text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(m) = v
            .get("error")
            .or_else(|| v.get("message"))
            .and_then(|s| s.as_str())
        && !m.trim().is_empty()
    {
        return m.to_owned();
    }
    if text.trim().is_empty() {
        format!("HTTP {status}")
    } else {
        format!("HTTP {status}: {text}")
    }
}

#[cfg(feature = "cloud")]
#[allow(clippy::type_complexity)]
static TUN_BYPASS_HTTP_CACHE: OnceLock<
    RwLock<HashMap<(std::net::Ipv4Addr, String, u16), (reqwest::Client, Instant)>>,
> = OnceLock::new();

#[cfg(feature = "cloud")]
const TUN_BYPASS_HTTP_CACHE_TTL: Duration = Duration::from_secs(60);

/// Executes `build_req` directly over the primary physical NIC (`local_address` + real public DNS)
/// when a VPN/TUN adapter is active and OS/proxy routing failed or timed out.
#[cfg(feature = "cloud")]
async fn try_send_via_physical_tun_bypass<F>(
    direct_template: &reqwest::Client,
    build_req: &F,
) -> Option<reqwest::Response>
where
    F: Fn(&reqwest::Client) -> reqwest::RequestBuilder,
{
    let phys_bind = crate::discovery::find_primary_physical_egress_v4_if_tun_active()?;
    let req = build_req(direct_template).build().ok()?;
    let url = req.url();
    if url.scheme() != "https" && url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?.trim().trim_matches(['[', ']']);
    let lower_host = host.to_ascii_lowercase();
    if lower_host.is_empty()
        || !lower_host.contains('.')
        || lower_host == "localhost"
        || lower_host.ends_with(".localhost")
        || lower_host.ends_with(".local")
        || lower_host.parse::<std::net::IpAddr>().is_ok()
    {
        return None;
    }
    let port = url.port_or_known_default()?;
    let cache_key = (phys_bind.0, lower_host.clone(), port);
    let cached_cli = TUN_BYPASS_HTTP_CACHE
        .get_or_init(|| RwLock::new(HashMap::new()))
        .read()
        .ok()
        .and_then(|g| {
            g.get(&cache_key)
                .filter(|(_, ts)| ts.elapsed() < TUN_BYPASS_HTTP_CACHE_TTL)
                .map(|(cli, _)| cli.clone())
        });
    let cli = if let Some(c) = cached_cli {
        c
    } else {
        let real_v4s = crate::ws::resolve_real_ipv4_via_physical_dns(
            &lower_host,
            port,
            phys_bind,
            Duration::from_millis(350),
        )
        .await;
        if real_v4s.is_empty() {
            return None;
        }
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .local_address(Some(std::net::IpAddr::V4(phys_bind.0)))
            .resolve_to_addrs(&lower_host, &real_v4s)
            // S05: Keep physical bypass connect timeout tight (1200ms vs 3000ms) so Clash
            // `0.0.0.0/1 + 128.0.0.0/1` hijack never stalls HTTP bypass for 3 full seconds.
            .connect_timeout(Duration::from_millis(1200))
            .timeout(Duration::from_secs(10))
            .tcp_nodelay(true)
            .user_agent(concat!("KuKuRemote/", env!("CARGO_PKG_VERSION")));
        if let Ok(tls) = crate::ws::rustls_http_client_config() {
            builder = builder.tls_backend_preconfigured(tls);
        }
        let built = builder.build().ok()?;
        if let Ok(mut g) = TUN_BYPASS_HTTP_CACHE
            .get_or_init(|| RwLock::new(HashMap::new()))
            .write()
        {
            if g.len() > 32 {
                g.retain(|_, (_, ts)| ts.elapsed() < TUN_BYPASS_HTTP_CACHE_TTL);
            }
            g.insert(cache_key, (built.clone(), Instant::now()));
        }
        built
    };
    build_req(&cli).send().await.ok()
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountEmailChangeCodeResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub message: String,
    #[serde(default, alias = "targetEmail")]
    pub target_email: String,
    #[serde(default, alias = "expiresInSecs")]
    pub expires_in_secs: u64,
    #[serde(default, alias = "resendAfterSecs")]
    pub resend_after_secs: u64,
    #[serde(default, alias = "smtpOtpRequired")]
    pub smtp_otp_required: bool,
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountEmailChangeResponse {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub email: String,
    #[serde(default, alias = "hasPassword")]
    pub has_password: bool,
    #[serde(default, alias = "isOauthRelayEmail")]
    pub is_oauth_relay_email: bool,
}

/// Async REST client talking to `services/KuKu Cloud`.
#[cfg(feature = "cloud")]
#[derive(Clone)]
pub struct CloudClient {
    base_url: String,
    fallback_base_urls: Vec<String>,
    http: reqwest::Client,
    direct_http: reqwest::Client,
}

#[cfg(feature = "cloud")]
impl CloudClient {
    pub fn new(base_url: &str) -> Self {
        let (eff_base, fallback_base_urls) = resolve_effective_cloud_base_url(base_url);
        Self {
            base_url: eff_base,
            fallback_base_urls,
            http: shared_http_client(),
            direct_http: direct_http_client(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn observe_response_clock(resp: reqwest::Response) -> reqwest::Response {
        if let Some(date_hdr) = resp
            .headers()
            .get(reqwest::header::DATE)
            .and_then(|v| v.to_str().ok())
        {
            let _ = kuku_proto::calibrate_server_clock_from_http_date(date_hdr);
        }
        if let Some(cc) = resp
            .headers()
            .get(kuku_proto::HEADER_CLIENT_COUNTRY)
            .and_then(|v| v.to_str().ok())
        {
            crate::mobile_antifraud::record_observed_client_country(Some(cc));
        }
        resp
    }

    fn attach_session_security_headers(
        req: reqwest::RequestBuilder,
        method: &str,
        path: &str,
        access_token: Option<&str>,
        bind_device_id: Option<&str>,
    ) -> reqwest::RequestBuilder {
        let dpop = crate::session_pop::build_http_dpop_token(method, path, access_token);
        let mut out = req
            .header(kuku_proto::HEADER_SESSION_DPOP, dpop)
            .header(
                kuku_proto::HEADER_DEVICE_FP,
                crate::hw_fingerprint::current_machine_hw_fp(),
            );
        if let Some(did) = bind_device_id
            && let Ok(bind_val) =
                crate::session_pop::build_session_bind_envelope(did.trim(), None).encode_compact()
        {
            out = out.header(kuku_proto::HEADER_SESSION_BIND, bind_val);
        }
        out
    }

    /// Executes `build_req` with automatic Windows/OS broken-proxy fallback:
    /// if the system-proxy client fails to connect or times out (e.g. closed local proxy port
    /// left in Windows `Internet Settings`), immediately retries over `direct_http` (`no_proxy()`)
    /// and caches `PREFER_DIRECT_HTTP` so subsequent calls succeed in 0ms without proxy stalls.
    async fn send_resilient<F>(&self, build_req: F) -> Result<reqwest::Response, reqwest::Error>
    where
        F: Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    {
        self.send_resilient_inner(build_req)
            .await
            .map(Self::observe_response_clock)
    }

    async fn send_resilient_inner<F>(&self, build_req: F) -> Result<reqwest::Response, reqwest::Error>
    where
        F: Fn(&reqwest::Client) -> reqwest::RequestBuilder,
    {
        Box::pin(async move {
            let proxy_mode = crate::system_proxy::current_user_proxy_settings().mode;
            if proxy_mode == crate::system_proxy::NetworkProxyMode::Direct {
                return build_req(&self.direct_http).send().await;
            }
            let is_custom_proxy = proxy_mode == crate::system_proxy::NetworkProxyMode::Custom;
            if !is_custom_proxy && PREFER_DIRECT_HTTP.load(std::sync::atomic::Ordering::Relaxed) {
                return match build_req(&self.direct_http).send().await {
                    Ok(resp) => Ok(resp),
                    Err(e) if e.is_connect() || e.is_timeout() => {
                        tracing::debug!(
                            error = %format_reqwest_error(&e),
                            "direct HTTP failed; refreshing OS system proxy cache for failover"
                        );
                        crate::system_proxy::invalidate_cache();
                        if crate::system_proxy::has_active_os_http_proxy() {
                            match build_req(&self.http).send().await {
                                Ok(resp) => {
                                    PREFER_DIRECT_HTTP
                                        .store(false, std::sync::atomic::Ordering::Relaxed);
                                    Ok(resp)
                                }
                                Err(_) => Err(e),
                            }
                        } else {
                            if let Some(resp) =
                                try_send_via_physical_tun_bypass(&self.direct_http, &build_req)
                                    .await
                            {
                                return Ok(resp);
                            }
                            Err(e)
                        }
                    }
                    Err(e) => Err(e),
                };
            }
            let proxy_before = crate::system_proxy::current_os_http_proxy();
            match build_req(&self.http).send().await {
                Ok(resp) => Ok(resp),
                Err(e) if e.is_connect() || e.is_timeout() => {
                    tracing::debug!(
                        error = %format_reqwest_error(&e),
                        had_proxy = !proxy_before.is_empty(),
                        custom_proxy = is_custom_proxy,
                        "HTTP request failed; invalidating OS proxy cache for failover"
                    );
                    if is_custom_proxy {
                        return Err(e);
                    }
                    crate::system_proxy::invalidate_cache();
                    let proxy_after = crate::system_proxy::current_os_http_proxy();
                    if proxy_after != proxy_before
                        && !proxy_after.is_empty()
                        && let Ok(resp) = build_req(&self.http).send().await
                    {
                        return Ok(resp);
                    }
                    if !proxy_before.is_empty() {
                        match build_req(&self.direct_http).send().await {
                            Ok(resp) => {
                                PREFER_DIRECT_HTTP
                                    .store(true, std::sync::atomic::Ordering::Relaxed);
                                Ok(resp)
                            }
                            Err(_) => {
                                if let Some(resp) = try_send_via_physical_tun_bypass(
                                    &self.direct_http,
                                    &build_req,
                                )
                                .await
                                {
                                    Ok(resp)
                                } else {
                                    Err(e)
                                }
                            }
                        }
                    } else if let Some(resp) =
                        try_send_via_physical_tun_bypass(&self.direct_http, &build_req).await
                    {
                        Ok(resp)
                    } else {
                        Err(e)
                    }
                }
                Err(e) => Err(e),
            }
        })
        .await
    }

    fn is_transient_gateway_status(status: reqwest::StatusCode) -> bool {
        matches!(
            status,
            reqwest::StatusCode::BAD_GATEWAY
                | reqwest::StatusCode::SERVICE_UNAVAILABLE
                | reqwest::StatusCode::GATEWAY_TIMEOUT
        )
    }

    fn ordered_origins(&self) -> Vec<String> {
        let mut origins: Vec<String> = Vec::with_capacity(1 + self.fallback_base_urls.len());
        if let Some(healthy) = preferred_healthy_official_origin()
            && (healthy == self.base_url || self.fallback_base_urls.iter().any(|u| u == &healthy))
        {
            origins.push(healthy);
        }
        if !origins.iter().any(|u| u == &self.base_url) {
            origins.push(self.base_url.clone());
        }
        for fb in &self.fallback_base_urls {
            if !origins.iter().any(|u| u == fb) {
                origins.push(fb.clone());
            }
        }
        origins
    }

    /// Executes `build_req(client, base)` with broken-proxy bypass (`send_resilient`) plus
    /// automatic multi-origin cloud domain failover across `self.fallback_base_urls`, preferring
    /// the last healthy official origin and retrying on connect/timeout/request reset/body errors
    /// or transient 502/503/504 gateway responses.
    async fn send_resilient_with_base<F>(
        &self,
        build_req: F,
    ) -> Result<reqwest::Response, reqwest::Error>
    where
        F: Fn(&reqwest::Client, &str) -> reqwest::RequestBuilder,
    {
        Box::pin(async move {
            let origins = self.ordered_origins();
            let mut last_gateway_resp: Option<reqwest::Response> = None;
            let mut last_err: Option<reqwest::Error> = None;
            for (idx, origin) in origins.iter().enumerate() {
                match self.send_resilient(|c| build_req(c, origin)).await {
                    Ok(resp) if !Self::is_transient_gateway_status(resp.status()) => {
                        if resp.status().is_success() || resp.status().is_redirection() {
                            record_healthy_official_origin(origin);
                        }
                        return Ok(resp);
                    }
                    Ok(resp) => {
                        last_gateway_resp = Some(resp);
                    }
                    Err(err) => {
                        let retryable = err.is_connect()
                            || err.is_timeout()
                            || err.is_request()
                            || err.is_body();
                        if !retryable || idx + 1 >= origins.len() {
                            if let Some(resp) = last_gateway_resp {
                                return Ok(resp);
                            }
                            return Err(err);
                        }
                        tracing::debug!(
                            origin = %origin,
                            error = %format_reqwest_error(&err),
                            "cloud origin failed transiently; failing over to next origin"
                        );
                        last_err = Some(err);
                    }
                }
            }
            if let Some(resp) = last_gateway_resp {
                Ok(resp)
            } else {
                Err(last_err.expect("ordered_origins is never empty"))
            }
        })
        .await
    }

    fn extract_err_message(status: reqwest::StatusCode, text: &str) -> String {
        extract_http_err_message(status, text)
    }

    pub async fn get_auth_context(&self) -> Result<CloudAuthContextResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| c.get(format!("{base}/v1/auth/context")))
            .await
            .map_err(|e| {
                format!(
                    "cloud auth context request failed: {}",
                    format_reqwest_error(&e)
                )
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudAuthContextResponse>().await.map_err(|e| {
            format!(
                "invalid cloud auth context response: {}",
                format_reqwest_error(&e)
            )
        })
    }

    pub async fn get_auth_captcha(&self) -> Result<CloudAuthCaptchaResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| c.get(format!("{base}/v1/auth/captcha")))
            .await
            .map_err(|e| {
                format!(
                    "cloud auth captcha request failed: {}",
                    format_reqwest_error(&e)
                )
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudAuthCaptchaResponse>().await.map_err(|e| {
            format!(
                "invalid cloud auth captcha response: {}",
                format_reqwest_error(&e)
            )
        })
    }

    pub async fn send_auth_email_code(
        &self,
        req: &CloudSendAuthEmailCodeRequest,
    ) -> Result<CloudSendAuthEmailCodeResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/email-code/send")).json(req)
            })
            .await
            .map_err(|e| {
                format!(
                    "send auth email code request failed: {}",
                    format_reqwest_error(&e)
                )
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudSendAuthEmailCodeResponse>()
            .await
            .map_err(|e| {
                format!(
                    "invalid send auth email code response: {}",
                    format_reqwest_error(&e)
                )
            })
    }

    pub async fn register(&self, req: &CloudRegisterRequest) -> Result<CloudLoginResponse, String> {
        self.register_with_verification(req, None, None).await
    }

    pub async fn register_with_verification(
        &self,
        req: &CloudRegisterRequest,
        email_code: Option<&str>,
        turnstile_token: Option<&str>,
    ) -> Result<CloudLoginResponse, String> {
        let mut payload = serde_json::to_value(req)
            .map_err(|e| format!("serialize register request failed: {e}"))?;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("supports_turnstile".into(), serde_json::Value::Bool(true));
            if let Some(code) = email_code.map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert(
                    "email_code".into(),
                    serde_json::Value::String(code.to_owned()),
                );
            }
            if let Some(tok) = turnstile_token.map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert(
                    "turnstile_token".into(),
                    serde_json::Value::String(tok.to_owned()),
                );
            }
        }
        let resp = self
            .send_resilient_with_base(|c, base| {
                Self::attach_session_security_headers(
                    c.post(format!("{base}/v1/auth/register"))
                        .header("x-kuku-turnstile-supported", "1")
                        .json(&payload),
                    "POST",
                    "/v1/auth/register",
                    None,
                    Some(&req.device_id),
                )
            })
            .await
            .map_err(|e| format!("cloud register request failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudLoginResponse>()
            .await
            .map_err(|e| format!("invalid cloud register response: {}", format_reqwest_error(&e)))
    }

    pub async fn login(&self, req: &CloudLoginRequest) -> Result<CloudLoginResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                Self::attach_session_security_headers(
                    c.post(format!("{base}/v1/auth/login")).json(req),
                    "POST",
                    "/v1/auth/login",
                    None,
                    Some(&req.device_id),
                )
            })
            .await
            .map_err(|e| format!("cloud login request failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudLoginResponse>()
            .await
            .map_err(|e| format!("invalid cloud login response: {}", format_reqwest_error(&e)))
    }

    pub async fn refresh_session(
        &self,
        refresh_token: &str,
        device_id: &str,
    ) -> Result<CloudLoginResponse, String> {
        let body = CloudRefreshRequest {
            refresh_token: refresh_token.to_owned(),
            device_id: device_id.to_owned(),
        };
        let resp = self
            .send_resilient_with_base(|c, base| {
                Self::attach_session_security_headers(
                    c.post(format!("{base}/v1/auth/refresh")).json(&body),
                    "POST",
                    "/v1/auth/refresh",
                    None,
                    Some(device_id),
                )
            })
            .await
            .map_err(|e| format!("cloud session refresh failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudLoginResponse>()
            .await
            .map_err(|e| format!("invalid cloud refresh response: {}", format_reqwest_error(&e)))
    }

    pub async fn logout(
        &self,
        access_token: &str,
        refresh_token: Option<&str>,
        device_id: Option<&str>,
    ) -> Result<(), String> {
        let payload = serde_json::json!({
            "refresh_token": refresh_token.unwrap_or(""),
            "device_id": device_id.unwrap_or("").trim(),
            "unbind_device": true,
        });
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/logout"))
                    .bearer_auth(access_token)
                    .json(&payload)
            })
            .await
            .map_err(|e| format!("cloud logout failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    pub async fn change_password(
        &self,
        access_token: &str,
        current_password: &str,
        new_password: &str,
    ) -> Result<(), String> {
        let resp = self
            .http
            .post(format!("{}/v1/auth/change-password", self.base_url))
            .bearer_auth(access_token)
            .json(&CloudChangePasswordRequest {
                current_password: current_password.to_owned(),
                new_password: new_password.to_owned(),
            })
            .send()
            .await
            .map_err(|e| format!("change password failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    pub async fn send_account_email_change_code(
        &self,
        access_token: &str,
        new_email: &str,
    ) -> Result<AccountEmailChangeCodeResponse, String> {
        let payload = serde_json::json!({
            "new_email": new_email.trim(),
        });
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/email/send-code"))
                    .bearer_auth(access_token)
                    .json(&payload)
            })
            .await
            .map_err(|e| format!("send account email change code failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<AccountEmailChangeCodeResponse>()
            .await
            .map_err(|e| format!("decode email change code response failed: {e}"))
    }

    pub async fn change_account_email(
        &self,
        access_token: &str,
        new_email: &str,
        code: Option<&str>,
        current_password: Option<&str>,
        set_password: Option<&str>,
        totp_code: Option<&str>,
    ) -> Result<AccountEmailChangeResponse, String> {
        let mut body = serde_json::Map::new();
        body.insert(
            "new_email".to_owned(),
            serde_json::Value::String(new_email.trim().to_owned()),
        );
        if let Some(c) = code.map(str::trim).filter(|s| !s.is_empty()) {
            body.insert("code".to_owned(), serde_json::Value::String(c.to_owned()));
        }
        if let Some(p) = current_password.filter(|s| !s.is_empty()) {
            body.insert(
                "current_password".to_owned(),
                serde_json::Value::String(p.to_owned()),
            );
        }
        if let Some(p) = set_password.filter(|s| !s.is_empty()) {
            body.insert(
                "set_password".to_owned(),
                serde_json::Value::String(p.to_owned()),
            );
        }
        if let Some(t) = totp_code.map(str::trim).filter(|s| !s.is_empty()) {
            body.insert(
                "totp_code".to_owned(),
                serde_json::Value::String(t.to_owned()),
            );
        }
        let payload = serde_json::Value::Object(body);
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/email/change"))
                    .bearer_auth(access_token)
                    .json(&payload)
            })
            .await
            .map_err(|e| format!("change account email failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<AccountEmailChangeResponse>()
            .await
            .map_err(|e| format!("decode change account email response failed: {e}"))
    }

    pub async fn get_profile(
        &self,
        access_token: &str,
    ) -> Result<kuku_proto::CloudUserProfileResponse, String> {
        let url = format!("{}/v1/auth/profile", self.base_url);
        let resp = self
            .send_resilient(|c| c.get(&url).bearer_auth(access_token))
            .await
            .map_err(|e| format!("fetch profile failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::CloudUserProfileResponse>()
            .await
            .map_err(|e| format!("decode profile response failed: {e}"))
    }

    pub async fn update_profile(
        &self,
        access_token: &str,
        req: &kuku_proto::CloudUpdateProfileRequest,
    ) -> Result<kuku_proto::CloudUserProfileResponse, String> {
        let url = format!("{}/v1/auth/profile", self.base_url);
        let resp = self
            .send_resilient(|c| c.put(&url).bearer_auth(access_token).json(req))
            .await
            .map_err(|e| format!("update profile failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::CloudUserProfileResponse>()
            .await
            .map_err(|e| format!("decode update profile response failed: {e}"))
    }

    pub async fn piv_enroll_start(
        &self,
        access_token: &str,
    ) -> Result<PivEnrollStartResponse, String> {
        let url = format!("{}/v1/auth/piv/enroll/start", self.base_url);
        let resp = self
            .send_resilient(|c| {
                c.post(&url)
                    .bearer_auth(access_token)
                    .json(&PivEnrollStartRequest {})
            })
            .await
            .map_err(|e| format!("piv_enroll_start failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<PivEnrollStartResponse>()
            .await
            .map_err(|e| format!("decode piv_enroll_start failed: {e}"))
    }

    pub async fn piv_enroll_finish(
        &self,
        access_token: &str,
        req: &PivEnrollFinishRequest,
    ) -> Result<PivEnrollFinishResponse, String> {
        let url = format!("{}/v1/auth/piv/enroll/finish", self.base_url);
        let resp = self
            .send_resilient(|c| c.post(&url).bearer_auth(access_token).json(req))
            .await
            .map_err(|e| format!("piv_enroll_finish failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<PivEnrollFinishResponse>()
            .await
            .map_err(|e| format!("decode piv_enroll_finish failed: {e}"))
    }

    pub async fn piv_challenge(
        &self,
        req: &PivChallengeRequest,
    ) -> Result<PivChallengeResponse, String> {
        let url = format!("{}/v1/auth/piv/challenge", self.base_url);
        let resp = self
            .send_resilient(|c| c.post(&url).json(req))
            .await
            .map_err(|e| format!("piv_challenge failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<PivChallengeResponse>()
            .await
            .map_err(|e| format!("decode piv_challenge failed: {e}"))
    }

    pub async fn login_mfa(
        &self,
        req: &CloudLoginRequest,
    ) -> Result<CloudLoginOrMfaResponse, String> {
        self.login_mfa_with_turnstile(req, None).await
    }

    pub async fn login_mfa_with_turnstile(
        &self,
        req: &CloudLoginRequest,
        turnstile_token: Option<&str>,
    ) -> Result<CloudLoginOrMfaResponse, String> {
        let mut payload = serde_json::to_value(req)
            .map_err(|e| format!("serialize login request failed: {e}"))?;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("supports_mfa".into(), serde_json::Value::Bool(true));
            obj.insert("supports_turnstile".into(), serde_json::Value::Bool(true));
            if let Some(tok) = turnstile_token.map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert(
                    "turnstile_token".into(),
                    serde_json::Value::String(tok.to_owned()),
                );
            }
        }
        let resp = self
            .send_resilient_with_base(|c, base| {
                Self::attach_session_security_headers(
                    c.post(format!("{base}/v1/auth/login"))
                        .header("x-kuku-mfa-supported", "1")
                        .header("x-kuku-turnstile-supported", "1")
                        .json(&payload),
                    "POST",
                    "/v1/auth/login",
                    None,
                    Some(&req.device_id),
                )
            })
            .await
            .map_err(|e| format!("cloud login request failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("invalid cloud login body: {}", format_reqwest_error(&e)))?;
        if let Ok(mfa) = serde_json::from_str::<MfaChallengeResponse>(&text)
            && mfa.mfa_required
        {
            return Ok(CloudLoginOrMfaResponse::MfaRequired(mfa));
        }
        serde_json::from_str::<CloudLoginResponse>(&text)
            .map(|r| CloudLoginOrMfaResponse::Authenticated(Box::new(r)))
            .map_err(|e| format!("invalid cloud login response: {e}"))
    }

    pub async fn login_with_email_code_mfa(
        &self,
        req: &CloudEmailCodeLoginRequest,
        turnstile_token: Option<&str>,
    ) -> Result<CloudLoginOrMfaResponse, String> {
        let mut payload = serde_json::to_value(req)
            .map_err(|e| format!("serialize email-code login request failed: {e}"))?;
        if let Some(obj) = payload.as_object_mut() {
            obj.insert("supports_mfa".into(), serde_json::Value::Bool(true));
            if let Some(tok) = turnstile_token.map(str::trim).filter(|s| !s.is_empty()) {
                obj.insert(
                    "turnstile_token".into(),
                    serde_json::Value::String(tok.to_owned()),
                );
            }
        }
        let resp = self
            .send_resilient_with_base(|c, base| {
                Self::attach_session_security_headers(
                    c.post(format!("{base}/v1/auth/login-code"))
                        .header("x-kuku-mfa-supported", "1")
                        .json(&payload),
                    "POST",
                    "/v1/auth/login-code",
                    None,
                    Some(&req.device_id),
                )
            })
            .await
            .map_err(|e| {
                format!(
                    "cloud email-code login request failed: {}",
                    format_reqwest_error(&e)
                )
            })?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("invalid cloud login body: {}", format_reqwest_error(&e)))?;
        if let Ok(mfa) = serde_json::from_str::<MfaChallengeResponse>(&text)
            && mfa.mfa_required
        {
            return Ok(CloudLoginOrMfaResponse::MfaRequired(mfa));
        }
        serde_json::from_str::<CloudLoginResponse>(&text)
            .map(|r| CloudLoginOrMfaResponse::Authenticated(Box::new(r)))
            .map_err(|e| format!("invalid cloud login response: {e}"))
    }

    pub async fn totp_status(&self, access_token: &str) -> Result<TotpStatusResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.get(format!("{base}/v1/auth/2fa/status"))
                    .bearer_auth(access_token)
            })
            .await
            .map_err(|e| format!("totp_status failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<TotpStatusResponse>()
            .await
            .map_err(|e| format!("decode totp_status failed: {e}"))
    }

    pub async fn totp_setup(
        &self,
        access_token: &str,
        req: &TotpSetupRequest,
    ) -> Result<TotpSetupResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/2fa/totp/setup"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("totp_setup failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<TotpSetupResponse>()
            .await
            .map_err(|e| format!("decode totp_setup failed: {e}"))
    }

    pub async fn totp_confirm(
        &self,
        access_token: &str,
        req: &TotpConfirmRequest,
    ) -> Result<TotpConfirmResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/2fa/totp/confirm"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("totp_confirm failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<TotpConfirmResponse>()
            .await
            .map_err(|e| format!("decode totp_confirm failed: {e}"))
    }

    pub async fn totp_verify_login(
        &self,
        req: &TotpVerifyRequest,
    ) -> Result<CloudLoginResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/2fa/totp/verify")).json(req)
            })
            .await
            .map_err(|e| format!("totp_verify_login failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudLoginResponse>()
            .await
            .map_err(|e| format!("decode totp_verify_login failed: {e}"))
    }

    pub async fn totp_verify_step_up(
        &self,
        access_token: &str,
        req: &TotpVerifyRequest,
    ) -> Result<TotpStepUpVerifyResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/2fa/totp/verify"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("totp_verify_step_up failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<TotpStepUpVerifyResponse>()
            .await
            .map_err(|e| format!("decode totp_verify_step_up failed: {e}"))
    }

    pub async fn totp_disable(
        &self,
        access_token: &str,
        req: &TotpDisableRequest,
    ) -> Result<(), String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/2fa/totp/disable"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("totp_disable failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    pub async fn totp_regenerate_recovery(
        &self,
        access_token: &str,
        req: &TotpRegenerateRecoveryRequest,
    ) -> Result<TotpRecoveryCodesResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/2fa/recovery-codes/regenerate"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("totp_regenerate_recovery failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<TotpRecoveryCodesResponse>()
            .await
            .map_err(|e| format!("decode totp_regenerate_recovery failed: {e}"))
    }

    pub async fn totp_set_policy(
        &self,
        access_token: &str,
        req: &TotpPolicyRequest,
    ) -> Result<TotpPolicyResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/2fa/policy"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("totp_set_policy failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<TotpPolicyResponse>()
            .await
            .map_err(|e| format!("decode totp_set_policy failed: {e}"))
    }

    pub async fn piv_verify_mfa(
        &self,
        req: &PivVerifyRequest,
    ) -> Result<CloudLoginOrMfaResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/auth/piv/verify"))
                    .header("x-kuku-mfa-supported", "1")
                    .json(req)
            })
            .await
            .map_err(|e| format!("piv_verify_mfa failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        let text = resp
            .text()
            .await
            .map_err(|e| format!("read piv_verify_mfa response failed: {e}"))?;
        if let Ok(mfa) = serde_json::from_str::<MfaChallengeResponse>(&text)
            && mfa.mfa_required
        {
            return Ok(CloudLoginOrMfaResponse::MfaRequired(mfa));
        }
        serde_json::from_str::<CloudLoginResponse>(&text)
            .map(|r| CloudLoginOrMfaResponse::Authenticated(Box::new(r)))
            .map_err(|e| format!("decode piv_verify_mfa failed: {e}"))
    }

    pub async fn piv_verify(&self, req: &PivVerifyRequest) -> Result<CloudLoginResponse, String> {
        let url = format!("{}/v1/auth/piv/verify", self.base_url);
        let resp = self
            .send_resilient(|c| c.post(&url).json(req))
            .await
            .map_err(|e| format!("piv_verify failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudLoginResponse>()
            .await
            .map_err(|e| format!("decode piv_verify failed: {e}"))
    }

    pub async fn piv_renew(
        &self,
        access_token: &str,
        req: &PivRenewRequest,
    ) -> Result<CloudLoginResponse, String> {
        let url = format!("{}/v1/auth/piv/renew", self.base_url);
        let resp = self
            .send_resilient(|c| c.post(&url).bearer_auth(access_token).json(req))
            .await
            .map_err(|e| format!("piv_renew failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudLoginResponse>()
            .await
            .map_err(|e| format!("decode piv_renew failed: {e}"))
    }

    pub async fn piv_list_keys(
        &self,
        access_token: &str,
    ) -> Result<Vec<PivCredentialSummary>, String> {
        let url = format!("{}/v1/auth/piv/keys", self.base_url);
        let resp = self
            .send_resilient(|c| c.get(&url).bearer_auth(access_token))
            .await
            .map_err(|e| format!("piv_list_keys failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            keys: Vec<PivCredentialSummary>,
        }
        let w: Wrap = resp
            .json()
            .await
            .map_err(|e| format!("decode piv_list_keys failed: {e}"))?;
        Ok(w.keys)
    }

    pub async fn piv_revoke_key(
        &self,
        access_token: &str,
        key_id: &str,
        reason: &str,
    ) -> Result<(), String> {
        let url = format!(
            "{}/v1/auth/piv/keys/{}/revoke",
            self.base_url,
            percent_encode(key_id.trim())
        );
        let resp = self
            .send_resilient(|c| {
                c.post(&url)
                    .bearer_auth(access_token)
                    .json(&PivRevokeRequest {
                        reason: reason.to_owned(),
                    })
            })
            .await
            .map_err(|e| format!("piv_revoke_key failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    pub async fn sync_get_prefs(&self, access_token: &str) -> Result<SyncPrefsV2Payload, String> {
        let url = format!("{}/v1/sync/prefs", self.base_url);
        let resp = self
            .send_resilient(|c| c.get(&url).bearer_auth(access_token))
            .await
            .map_err(|e| format!("sync_get_prefs failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<SyncPrefsV2Payload>()
            .await
            .map_err(|e| format!("decode sync_get_prefs failed: {e}"))
    }

    pub async fn sync_put_prefs(
        &self,
        access_token: &str,
        payload: &SyncPrefsV2Payload,
    ) -> Result<SyncPrefsV2Payload, String> {
        let url = format!("{}/v1/sync/prefs", self.base_url);
        let resp = self
            .send_resilient(|c| c.put(&url).bearer_auth(access_token).json(payload))
            .await
            .map_err(|e| format!("sync_put_prefs failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<SyncPrefsV2Payload>()
            .await
            .map_err(|e| format!("decode sync_put_prefs failed: {e}"))
    }

    pub async fn sync_get_keyring(
        &self,
        access_token: &str,
    ) -> Result<Option<SyncKeyringPayload>, String> {
        let url = format!("{}/v1/sync/keyring", self.base_url);
        let resp = self
            .send_resilient(|c| c.get(&url).bearer_auth(access_token))
            .await
            .map_err(|e| format!("sync_get_keyring failed: {e}"))?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<Option<SyncKeyringPayload>>()
            .await
            .map_err(|e| format!("decode sync_get_keyring failed: {e}"))
    }

    pub async fn sync_put_keyring(
        &self,
        access_token: &str,
        keyring: &SyncKeyringPayload,
    ) -> Result<SyncKeyringPayload, String> {
        let url = format!("{}/v1/sync/keyring", self.base_url);
        let resp = self
            .send_resilient(|c| c.put(&url).bearer_auth(access_token).json(keyring))
            .await
            .map_err(|e| format!("sync_put_keyring failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<SyncKeyringPayload>()
            .await
            .map_err(|e| format!("decode sync_put_keyring failed: {e}"))
    }

    pub async fn sync_get_vault(
        &self,
        access_token: &str,
    ) -> Result<Option<EncryptedVaultSyncPayload>, String> {
        let url = format!("{}/v1/sync/vault", self.base_url);
        let resp = self
            .send_resilient(|c| c.get(&url).bearer_auth(access_token))
            .await
            .map_err(|e| format!("sync_get_vault failed: {e}"))?;
        if resp.status().as_u16() == 404 {
            return Ok(None);
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<Option<EncryptedVaultSyncPayload>>()
            .await
            .map_err(|e| format!("decode sync_get_vault failed: {e}"))
    }

    pub async fn sync_put_vault(
        &self,
        access_token: &str,
        expected_revision: u64,
        payload: &EncryptedVaultSyncPayload,
    ) -> Result<VaultPutResult, String> {
        let url = format!("{}/v1/sync/vault", self.base_url);
        let if_match = format!("\"{expected_revision}\"");
        let resp = self
            .send_resilient(|c| {
                c.put(&url)
                    .bearer_auth(access_token)
                    .header("If-Match", &if_match)
                    .json(payload)
            })
            .await
            .map_err(|e| format!("sync_put_vault failed: {e}"))?;
        if resp.status().as_u16() == 409 {
            let conflict: EncryptedVaultSyncConflict = resp
                .json()
                .await
                .map_err(|e| format!("decode 409 vault conflict failed: {e}"))?;
            return Ok(VaultPutResult::Conflict(conflict.current));
        }
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        let updated: EncryptedVaultSyncPayload = resp
            .json()
            .await
            .map_err(|e| format!("decode sync_put_vault failed: {e}"))?;
        Ok(VaultPutResult::Updated(updated))
    }

    pub async fn request_password_reset(
        &self,
        email: &str,
        locale: &str,
    ) -> Result<CloudForgotPasswordResponse, String> {
        let resp = self
            .http
            .post(format!("{}/v1/auth/password/forgot", self.base_url))
            .json(&CloudForgotPasswordRequest {
                email: email.trim().to_owned(),
                locale: locale.trim().to_owned(),
            })
            .send()
            .await
            .map_err(|e| format!("password reset request failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudForgotPasswordResponse>()
            .await
            .map_err(|e| format!("invalid password reset response: {e}"))
    }

    pub async fn confirm_password_reset(
        &self,
        email: &str,
        code: &str,
        new_password: &str,
    ) -> Result<(), String> {
        let resp = self
            .http
            .post(format!("{}/v1/auth/password/reset", self.base_url))
            .json(&CloudResetPasswordRequest {
                email: email.trim().to_owned(),
                code: code.trim().to_owned(),
                new_password: new_password.to_owned(),
            })
            .send()
            .await
            .map_err(|e| format!("password reset confirmation failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    pub async fn fetch_public_changelogs(
        &self,
        product: &str,
    ) -> Result<Vec<PublicChangelogEntry>, String> {
        let resp = self
            .http
            .get(format!(
                "{}/v1/public/changelogs?product={}",
                self.base_url,
                percent_encode(product.trim())
            ))
            .send()
            .await
            .map_err(|e| format!("fetch changelogs failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            items: Vec<PublicChangelogEntry>,
        }
        let w: Wrap = resp
            .json()
            .await
            .map_err(|e| format!("invalid changelogs json: {e}"))?;
        Ok(w.items)
    }

    // -----------------------------------------------------------------------
    // Touch Virtual Key Mapping Cloud Library, Roaming & Short Share Codes
    // -----------------------------------------------------------------------

    pub async fn list_official_keymap_plans(
        &self,
        category: Option<&str>,
        target_os: Option<&str>,
        query: Option<&str>,
    ) -> Result<Vec<kuku_proto::cloud::CloudKeymapPlanSummary>, String> {
        let mut qs: Vec<String> = Vec::new();
        if let Some(c) = category.map(str::trim).filter(|s| !s.is_empty()) {
            qs.push(format!("category={}", percent_encode(c)));
        }
        if let Some(os) = target_os.map(str::trim).filter(|s| !s.is_empty()) {
            qs.push(format!("target_os={}", percent_encode(os)));
        }
        if let Some(q) = query.map(str::trim).filter(|s| !s.is_empty()) {
            qs.push(format!("q={}", percent_encode(q)));
        }
        let path = if qs.is_empty() {
            "/v1/keymap-plans/official".to_owned()
        } else {
            format!("/v1/keymap-plans/official?{}", qs.join("&"))
        };
        let resp = self
            .send_resilient_with_base(|http, base| http.get(format!("{base}{path}")))
            .await
            .map_err(|e| format!("list official keymap plans failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        let list: kuku_proto::cloud::CloudKeymapPlanListResponse = resp
            .json()
            .await
            .map_err(|e| format!("decode official keymap plans failed: {e}"))?;
        Ok(list.items)
    }

    pub async fn list_user_keymap_plans(
        &self,
        access_token: &str,
    ) -> Result<Vec<kuku_proto::cloud::CloudKeymapPlanSummary>, String> {
        let tok = access_token.to_owned();
        let resp = self
            .send_resilient_with_base(|http, base| {
                http.get(format!("{base}/v1/keymap-plans/my"))
                    .bearer_auth(&tok)
            })
            .await
            .map_err(|e| format!("list user keymap plans failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        let list: kuku_proto::cloud::CloudKeymapPlanListResponse = resp
            .json()
            .await
            .map_err(|e| format!("decode user keymap plans failed: {e}"))?;
        Ok(list.items)
    }

    pub async fn get_keymap_plan_content(
        &self,
        plan_id: &str,
        access_token: Option<&str>,
    ) -> Result<kuku_proto::cloud::CloudKeymapPlanDetail, String> {
        let pid = percent_encode(plan_id.trim());
        let tok_opt = access_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let resp = self
            .send_resilient_with_base(|http, base| {
                let req = http.get(format!("{base}/v1/keymap-plans/content/{pid}"));
                match tok_opt.as_deref() {
                    Some(tok) => req.bearer_auth(tok),
                    None => req,
                }
            })
            .await
            .map_err(|e| format!("get keymap plan content failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::cloud::CloudKeymapPlanDetail>()
            .await
            .map_err(|e| format!("decode keymap plan content failed: {e}"))
    }

    pub async fn upsert_user_keymap_plan(
        &self,
        access_token: &str,
        payload: &kuku_proto::cloud::CloudKeymapPlanUpsertRequest,
    ) -> Result<kuku_proto::cloud::CloudKeymapPlanDetail, String> {
        let tok = access_token.to_owned();
        let body = payload.clone();
        let resp = self
            .send_resilient_with_base(|http, base| {
                http.post(format!("{base}/v1/keymap-plans/my"))
                    .bearer_auth(&tok)
                    .json(&body)
            })
            .await
            .map_err(|e| format!("upsert user keymap plan failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::cloud::CloudKeymapPlanDetail>()
            .await
            .map_err(|e| format!("decode upserted keymap plan failed: {e}"))
    }

    pub async fn delete_user_keymap_plan(
        &self,
        access_token: &str,
        plan_id: &str,
    ) -> Result<(), String> {
        let tok = access_token.to_owned();
        let pid = percent_encode(plan_id.trim());
        let resp = self
            .send_resilient_with_base(|http, base| {
                http.delete(format!("{base}/v1/keymap-plans/my/{pid}"))
                    .bearer_auth(&tok)
            })
            .await
            .map_err(|e| format!("delete user keymap plan failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    pub async fn create_keymap_share_code(
        &self,
        access_token: &str,
        payload: &kuku_proto::cloud::CloudKeymapShareRequest,
    ) -> Result<kuku_proto::cloud::CloudKeymapShareResponse, String> {
        let tok = access_token.to_owned();
        let body = payload.clone();
        let resp = self
            .send_resilient_with_base(|http, base| {
                http.post(format!("{base}/v1/keymap-plans/share"))
                    .bearer_auth(&tok)
                    .json(&body)
            })
            .await
            .map_err(|e| format!("create keymap share code failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::cloud::CloudKeymapShareResponse>()
            .await
            .map_err(|e| format!("decode keymap share code failed: {e}"))
    }

    pub async fn import_keymap_by_share_code(
        &self,
        share_code: &str,
    ) -> Result<kuku_proto::cloud::CloudKeymapImportResponse, String> {
        let body = kuku_proto::cloud::CloudKeymapImportRequest {
            share_code: share_code.trim().to_owned(),
        };
        let resp = self
            .send_resilient_with_base(|http, base| {
                http.post(format!("{base}/v1/keymap-plans/import"))
                    .json(&body)
            })
            .await
            .map_err(|e| format!("import keymap share code failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::cloud::CloudKeymapImportResponse>()
            .await
            .map_err(|e| format!("decode imported keymap plan failed: {e}"))
    }

    /// Uploads a strictly sanitized, zero-PII anonymous crash report directly to
    /// `https://api.kukuvm.com/v1/public/crash-reports` without any Authorization token.
    pub async fn submit_anonymous_crash_report(
        &self,
        payload: kuku_proto::AnonymousCrashReportRequest,
    ) -> Result<kuku_proto::AnonymousCrashReportResponse, String> {
        let sanitized = payload.into_sanitized();
        let resp = self
            .http
            .post(format!(
                "{}{}",
                self.base_url.trim_end_matches('/'),
                kuku_proto::CRASH_REPORT_API_PATH
            ))
            .header("User-Agent", "KuKuCrashGuard/1.0")
            .json(&sanitized)
            .send()
            .await
            .map_err(|e| format!("anonymous crash upload failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::AnonymousCrashReportResponse>()
            .await
            .map_err(|e| format!("invalid crash report response: {e}"))
    }

    pub async fn submit_feedback(
        &self,
        access_token: Option<&str>,
        payload: &CloudFeedbackSubmitRequest,
    ) -> Result<CloudFeedbackSubmitResponse, String> {
        let clean_tok = access_token.map(str::trim).filter(|s| !s.is_empty());
        let mut req = Self::attach_session_security_headers(
            self.http
                .post(format!("{}/v1/feedback/submit", self.base_url))
                .timeout(Duration::from_secs(45)),
            "POST",
            "/v1/feedback/submit",
            clean_tok,
            Some(""),
        )
        .json(payload);
        if let Some(tok) = clean_tok {
            req = req.bearer_auth(tok);
        }
        let resp = Self::observe_response_clock(
            req.send()
                .await
                .map_err(|e| format!("submit feedback failed: {e}"))?,
        );
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudFeedbackSubmitResponse>()
            .await
            .map_err(|e| format!("invalid feedback submit response: {e}"))
    }

    pub async fn lookup_feedback_tickets(
        &self,
        access_token: Option<&str>,
        tickets: Vec<CloudFeedbackLookupTicket>,
        product: Option<String>,
    ) -> Result<Vec<CloudFeedbackStatusItem>, String> {
        let clean_tok = access_token.map(str::trim).filter(|s| !s.is_empty());
        let mut req = Self::attach_session_security_headers(
            self.http
                .post(format!("{}/v1/feedback/lookup", self.base_url)),
            "POST",
            "/v1/feedback/lookup",
            clean_tok,
            None,
        )
        .json(&CloudFeedbackLookupRequest {
            tickets,
            product,
            claim_to_account: true,
        });
        if let Some(tok) = clean_tok {
            req = req.bearer_auth(tok);
        }
        let resp = Self::observe_response_clock(
            req.send()
                .await
                .map_err(|e| format!("lookup feedback failed: {e}"))?,
        );
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        #[derive(Deserialize)]
        struct Wrap {
            #[serde(default)]
            items: Vec<CloudFeedbackStatusItem>,
        }
        let w: Wrap = resp
            .json()
            .await
            .map_err(|e| format!("invalid feedback lookup json: {e}"))?;
        Ok(w.items)
    }

    pub async fn submit_feedback_followup(
        &self,
        access_token: Option<&str>,
        feedback_id: &str,
        payload: &CloudFeedbackFollowUpRequest,
    ) -> Result<CloudFeedbackFollowUpResponse, String> {
        let clean_tok = access_token.map(str::trim).filter(|s| !s.is_empty());
        let path = format!("/v1/feedback/{}/followup", percent_encode(feedback_id.trim()));
        let mut req = Self::attach_session_security_headers(
            self.http
                .post(format!("{}{}", self.base_url, path))
                .timeout(Duration::from_secs(45)),
            "POST",
            &path,
            clean_tok,
            Some(""),
        )
        .json(payload);
        if let Some(tok) = clean_tok {
            req = req.bearer_auth(tok);
        }
        let resp = Self::observe_response_clock(
            req.send()
                .await
                .map_err(|e| format!("submit feedback followup failed: {e}"))?,
        );
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudFeedbackFollowUpResponse>()
            .await
            .map_err(|e| format!("invalid feedback followup response: {e}"))
    }

    pub async fn delete_account(&self, access_token: &str, password: &str) -> Result<(), String> {
        let resp = self
            .http
            .post(format!("{}/v1/auth/delete-account", self.base_url))
            .bearer_auth(access_token)
            .json(&CloudDeleteAccountRequest {
                password: password.to_owned(),
            })
            .send()
            .await
            .map_err(|e| format!("delete account failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    pub async fn refresh_policy(
        &self,
        access_token: &str,
        device_id: &str,
    ) -> Result<CloudPolicyRefreshResponse, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.get(format!("{base}/v1/mesh/policy?device_id={device_id}"))
                    .bearer_auth(access_token)
            })
            .await
            .map_err(|e| format!("cloud policy refresh failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("cloud policy refresh rejected ({status}): {text}"));
        }
        resp.json::<CloudPolicyRefreshResponse>()
            .await
            .map_err(|e| format!("invalid cloud policy JSON: {e}"))
    }

    pub async fn register_device(
        &self,
        access_token: &str,
        reg: &MeshDeviceRegistration,
    ) -> Result<MeshNodeSummary, String> {
        // S24: Attach RFC 9449 DPoP + session bind headers and ext fallback on device registration
        // so direct HTTP registrations keep session binding consistent with `/v1/signal`.
        let bind_hdr = crate::session_pop::build_session_bind_envelope(reg.device_id.trim(), None)
            .encode_compact()
            .ok();
        let resp = self
            .send_resilient_with_base(|c, base| {
                let dpop_tok = crate::session_pop::build_http_dpop_token(
                    "POST",
                    "/v1/mesh/devices/register",
                    Some(access_token),
                );
                let mut reg_attempt = reg.clone();
                let _ = reg_attempt.ext.insert_checked(
                    kuku_proto::EXT_KEY_SESSION_DPOP,
                    serde_json::Value::String(dpop_tok.clone()),
                );
                if let Some(ref b) = bind_hdr {
                    let _ = reg_attempt.ext.insert_checked(
                        kuku_proto::EXT_KEY_SESSION_BIND,
                        serde_json::Value::String(b.clone()),
                    );
                }
                let mut req = c
                    .post(format!("{base}/v1/mesh/devices/register"))
                    .bearer_auth(access_token)
                    .header(kuku_proto::HEADER_SESSION_DPOP, dpop_tok);
                if let Some(ref b) = bind_hdr {
                    req = req.header(kuku_proto::HEADER_SESSION_BIND, b.as_str());
                }
                req.json(&reg_attempt)
            })
            .await
            .map_err(|e| format!("device register failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("device register failed ({status}): {text}"));
        }
        resp.json::<MeshNodeSummary>()
            .await
            .map_err(|e| format!("invalid node summary JSON: {e}"))
    }

    async fn list_nodes_once(
        &self,
        access_token: &str,
    ) -> Result<Result<Vec<MeshNodeSummary>, String>, reqwest::Error> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.get(format!("{base}/v1/mesh/nodes"))
                    .bearer_auth(access_token)
            })
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Ok(Err(format!("list mesh nodes rejected ({status}): {text}")));
        }
        resp.json::<Vec<MeshNodeSummary>>().await.map(Ok)
    }

    pub async fn list_nodes(&self, access_token: &str) -> Result<Vec<MeshNodeSummary>, String> {
        let is_transient_socket_err = |e: &reqwest::Error| {
            e.is_request() || e.is_body() || e.is_connect() || e.is_timeout()
        };
        match self.list_nodes_once(access_token).await {
            Ok(res) => res,
            Err(first_err) if is_transient_socket_err(&first_err) => {
                tracing::debug!(
                    error = %format_reqwest_error(&first_err),
                    "list_nodes transient socket error; retrying once with fresh connection"
                );
                let fresh_client = Self {
                    base_url: self.base_url.clone(),
                    fallback_base_urls: self.fallback_base_urls.clone(),
                    http: make_fresh_single_shot_http_client(false),
                    direct_http: make_fresh_single_shot_http_client(true),
                };
                match fresh_client.list_nodes_once(access_token).await {
                    Ok(res) => res,
                    Err(retry_err) => Err(format!(
                        "list mesh nodes failed: {}",
                        format_reqwest_error(&retry_err)
                    )),
                }
            }
            Err(e) => Err(format!(
                "list mesh nodes failed: {}",
                format_reqwest_error(&e)
            )),
        }
    }

    pub async fn resolve_mesh_peer(
        &self,
        access_token: &str,
        peer_code: &str,
    ) -> Result<MeshNodeSummary, String> {
        let body = serde_json::json!({ "peer_code": peer_code.trim() });
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/mesh/peers/resolve"))
                    .bearer_auth(access_token)
                    .json(&body)
            })
            .await
            .map_err(|e| format!("resolve peer failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<MeshNodeSummary>()
            .await
            .map_err(|e| format!("invalid peer summary JSON: {e}"))
    }

    pub async fn wake_mesh_node(
        &self,
        access_token: &str,
        device_id: &str,
        req: &kuku_proto::cloud::WakeOnLanHttpRequest,
    ) -> Result<kuku_proto::cloud::WakeOnLanHttpResponse, String> {
        let encoded_did = percent_encode(device_id.trim());
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/mesh/nodes/{encoded_did}/wake"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("wake mesh node failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<kuku_proto::cloud::WakeOnLanHttpResponse>()
            .await
            .map_err(|e| format!("invalid wake mesh node JSON: {e}"))
    }

    pub async fn open_relay_session(
        &self,
        access_token: &str,
        target_device_id: &str,
    ) -> Result<RelaySessionTicket, String> {
        self.open_relay_session_with_node(access_token, target_device_id, None)
            .await
    }

    pub async fn open_relay_session_with_node(
        &self,
        access_token: &str,
        target_device_id: &str,
        preferred_relay_node_id: Option<&str>,
    ) -> Result<RelaySessionTicket, String> {
        self.open_relay_session_smart(
            access_token,
            target_device_id,
            preferred_relay_node_id,
            &[],
            &[],
        )
        .await
    }

    pub async fn open_relay_session_with_controller(
        &self,
        access_token: &str,
        controller_device_id: Option<&str>,
        controller_device_name: Option<&str>,
        controller_os: Option<&str>,
        target_device_id: &str,
        preferred_relay_node_id: Option<&str>,
    ) -> Result<RelaySessionTicket, String> {
        self.open_relay_session_smart_with_controller(
            access_token,
            controller_device_id,
            controller_device_name,
            controller_os,
            target_device_id,
            preferred_relay_node_id,
            &[],
            &[],
        )
        .await
    }

    pub async fn open_relay_session_smart(
        &self,
        access_token: &str,
        target_device_id: &str,
        preferred_relay_node_id: Option<&str>,
        node_rtts: &[RelayNodeRttProbe],
        exclude_node_ids: &[String],
    ) -> Result<RelaySessionTicket, String> {
        self.open_relay_session_smart_with_controller(
            access_token,
            None,
            None,
            None,
            target_device_id,
            preferred_relay_node_id,
            node_rtts,
            exclude_node_ids,
        )
        .await
    }

    fn build_open_relay_session_attempt(
        req_body: &RelaySessionRequest,
        access_token: &str,
        bind_hdr: Option<&str>,
    ) -> (String, RelaySessionRequest) {
        let dpop_tok = crate::session_pop::build_http_dpop_token(
            "POST",
            "/v1/mesh/relay/session",
            Some(access_token),
        );
        let mut body_attempt = req_body.clone();
        let _ = body_attempt.ext.insert_checked(
            kuku_proto::EXT_KEY_SESSION_DPOP,
            serde_json::Value::String(dpop_tok.clone()),
        );
        if let Some(b) = bind_hdr {
            let _ = body_attempt.ext.insert_checked(
                kuku_proto::EXT_KEY_SESSION_BIND,
                serde_json::Value::String(b.to_owned()),
            );
        }
        (dpop_tok, body_attempt)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open_relay_session_smart_with_controller(
        &self,
        access_token: &str,
        controller_device_id: Option<&str>,
        controller_device_name: Option<&str>,
        controller_os: Option<&str>,
        target_device_id: &str,
        preferred_relay_node_id: Option<&str>,
        node_rtts: &[RelayNodeRttProbe],
        exclude_node_ids: &[String],
    ) -> Result<RelaySessionTicket, String> {
        let req_body = RelaySessionRequest {
            target_device_id: target_device_id.to_owned(),
            controller_device_id: controller_device_id
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            controller_device_name: controller_device_name
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            controller_os: controller_os
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            preferred_relay_node_id: preferred_relay_node_id.map(str::to_owned),
            node_rtts: node_rtts.to_vec(),
            exclude_node_ids: exclude_node_ids.to_vec(),
            official_only: prefer_official_relay_only(),
            require_wss: false,
            force_http_tunnel: false,
            ext: kuku_proto::KrpExtBag::new(),
        };
        let bind_hdr = req_body
            .controller_device_id
            .as_deref()
            .and_then(|ctrl_did| {
                crate::session_pop::build_session_bind_envelope(ctrl_did.trim(), None)
                    .encode_compact()
                    .ok()
            });
        for attempt in 0..3u8 {
            let attempt_client = if attempt == 0 {
                self.clone()
            } else {
                Self {
                    base_url: self.base_url.clone(),
                    fallback_base_urls: self.fallback_base_urls.clone(),
                    http: make_fresh_single_shot_http_client(false),
                    direct_http: make_fresh_single_shot_http_client(true),
                }
            };
            let resp = match attempt_client
                .send_resilient_with_base(|c, base| {
                    let (dpop_tok, body_attempt) = Self::build_open_relay_session_attempt(
                        &req_body,
                        access_token,
                        bind_hdr.as_deref(),
                    );
                    let mut rb = c
                        .post(format!("{base}/v1/mesh/relay/session"))
                        .bearer_auth(access_token)
                        .header(kuku_proto::HEADER_SESSION_DPOP, &dpop_tok)
                        .header(
                            kuku_proto::HEADER_DEVICE_FP,
                            crate::hw_fingerprint::current_machine_hw_fp(),
                        );
                    if let Some(ref b) = bind_hdr {
                        rb = rb.header(kuku_proto::HEADER_SESSION_BIND, b);
                    }
                    rb.json(&body_attempt)
                })
                .await
            {
                Ok(r) => r,
                Err(e) => {
                    // S14: Retry relay session POST on connect failure OR stale keep-alive
                    // socket aborts after Wi-Fi <-> 5G roaming (`os error 103` / ECONNABORTED /
                    // ECONNRESET / broken pipe / connection closed before message completed)
                    // using a fresh single-shot client.
                    let fmt_err = format_reqwest_error(&e);
                    let low_err = fmt_err.to_ascii_lowercase();
                    let retryable = e.is_connect()
                        || (e.is_request()
                            && (low_err.contains("os error 103")
                                || low_err.contains("connection aborted")
                                || low_err.contains("connection reset")
                                || low_err.contains("os error 10054")
                                || low_err.contains("broken pipe")
                                || low_err.contains("connection closed before message completed")));
                    if retryable && attempt < 2 {
                        tracing::debug!(
                            attempt = attempt + 1,
                            error = %fmt_err,
                            "open_relay_session transient transport error; retrying with fresh connection"
                        );
                        tokio::time::sleep(Duration::from_millis(400u64 * u64::from(attempt + 1)))
                            .await;
                        continue;
                    }
                    return Err(format!("open relay session failed: {fmt_err}"));
                }
            };
            let status = resp.status();
            if status.is_success() {
                let ticket = match resp.json::<RelaySessionTicket>().await {
                    Ok(t) => t,
                    Err(e) => {
                        let fmt_err = format_reqwest_error(&e);
                        return Err(format!("invalid relay session ticket: {fmt_err}"));
                    }
                };
                let cloud_is_local = self.base_url.contains("127.0.0.1")
                    || self.base_url.contains("localhost")
                    || self.base_url.contains("[::1]");
                if !cloud_is_local {
                    crate::ws::mark_public_wan_relay_target(&ticket.controller_ws_url());
                }
                return Ok(ticket);
            }
            let text = resp.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::SERVICE_UNAVAILABLE && attempt < 2 {
                let backoff_ms = 750u64 * u64::from(attempt + 1);
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                continue;
            }
            let clean_msg = Self::extract_err_message(status, &text);
            if clean_msg.contains("target_hosting_disabled") {
                return Err(
                    "target_hosting_disabled: 目标被控设备尚未开启「允许本机被控」，请在被控设备的安全中心开启被控开关后重试"
                        .into(),
                );
            }
            if clean_msg.contains("not currently connected to signaling gateway") {
                return Err(
                    "target_offline_signaling: 目标被控设备当前未连接云端信令网关（可能已休眠、断网或退出客户端），请确认被控端在线后重试"
                        .into(),
                );
            }
            return Err(format!("open relay session rejected ({status}): {clean_msg}"));
        }
        Err("open relay session failed after retries".into())
    }

    /// Submits a client-attested transport byte counter receipt (`POST /v1/relay/client-receipt`)
    /// so `KuKu Cloud` reconciles untrusted community relay slice reports with zero client billing code.
    pub async fn report_relay_traffic_receipt(
        &self,
        access_token: &str,
        req: &kuku_proto::RelayTrafficReceiptRequest,
    ) -> Result<(), String> {
        let url = format!("{}/v1/relay/client-receipt", self.base_url);
        let resp = self
            .send_resilient(|c| c.post(&url).bearer_auth(access_token).json(req))
            .await
            .map_err(|e| format!("report relay traffic receipt failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        Ok(())
    }

    /// Returns cached observed public WAN IP in 0ms (TTL 5m) and refreshes in background when stale.
    pub fn cached_whoami_nonblocking(&self) -> Option<String> {
        let cache = WHOAMI_CACHE.get_or_init(|| RwLock::new(None));
        let mut stale_ip: Option<String> = None;
        if let Ok(guard) = cache.read()
            && let Some((ref base, ref ip, ts)) = *guard
                && base == &self.base_url {
                    if ts.elapsed() < Duration::from_secs(300) {
                        return Some(ip.clone());
                    }
                    stale_ip = Some(ip.clone());
                }
        let refresher = self.clone();
        crate::spawn_detached("kuku-whoami-refresh", async move {
            let _ = refresher.whoami().await;
        });
        stale_ip
    }

    /// Queries `KuKu Cloud` `/v1/rendezvous/whoami` to discover this host/controller's observed public WAN IP (cached 5m).
    pub async fn whoami(&self) -> Result<String, String> {
        let cache = WHOAMI_CACHE.get_or_init(|| RwLock::new(None));
        if let Ok(guard) = cache.read()
            && let Some((ref base, ref ip, ts)) = *guard
                && base == &self.base_url && ts.elapsed() < Duration::from_secs(300) {
                    return Ok(ip.clone());
                }
        #[derive(Deserialize)]
        struct WhoAmIBody {
            #[serde(default)]
            observed_ip: String,
        }
        let endpoint = format!("{}/v1/rendezvous/whoami", self.base_url);
        let resp = match self
            .direct_http
            .get(&endpoint)
            .timeout(Duration::from_millis(450))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => self
                .http
                .get(&endpoint)
                .timeout(Duration::from_millis(600))
                .send()
                .await
                .map_err(|e| format!("whoami request failed: {e}"))?,
        };
        if !resp.status().is_success() {
            return Err(format!("whoami status {}", resp.status()));
        }
        let body = resp
            .json::<WhoAmIBody>()
            .await
            .map_err(|e| format!("invalid whoami JSON: {e}"))?;
        let clean = body.observed_ip.trim().to_owned();
        if clean.is_empty() {
            return Err("empty observed_ip".into());
        }
        if let Ok(mut guard) = cache.write() {
            *guard = Some((self.base_url.clone(), clean.clone(), Instant::now()));
        }
        Ok(clean)
    }

    pub async fn fetch_authority_pubkey(&self) -> Result<String, String> {
        let resp = self
            .http
            .get(format!("{}/v1/mesh/authority-pubkey", self.base_url))
            .send()
            .await
            .map_err(|e| format!("fetch authority pubkey failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("authority pubkey status {}", resp.status()));
        }
        let body: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
        body["authority_pubkey_hex"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "missing authority_pubkey_hex".into())
    }

    pub async fn fetch_public_oauth_providers(
        &self,
        product: &str,
    ) -> Result<Vec<PublicOAuthProviderBrief>, String> {
        let encoded_product = percent_encode(product.trim());
        let resp = self
            .send_resilient_with_base(|client, base| {
                client.get(format!("{base}/v1/public/oauth-providers?product={encoded_product}"))
            })
            .await
            .map_err(|e| format!("fetch OAuth providers failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            return Err(format!("oauth providers status {}", resp.status()));
        }
        resp.json::<Vec<PublicOAuthProviderBrief>>()
            .await
            .map_err(|e| format!("invalid OAuth providers JSON: {}", format_reqwest_error(&e)))
    }

    pub async fn app_sso_start(
        &self,
        req: &CloudAppSsoStartRequest,
    ) -> Result<CloudAppSsoStartResponse, String> {
        let resp = self
            .send_resilient_with_base(|client, base| {
                Self::attach_session_security_headers(
                    client.post(format!("{base}/v1/auth/app-sso/start")).json(req),
                    "POST",
                    "/v1/auth/app-sso/start",
                    None,
                    Some(&req.device_id),
                )
            })
            .await
            .map_err(|e| format!("App SSO start failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "app_sso_start_{}: {}",
                status.as_u16(),
                Self::extract_err_message(status, &text)
            ));
        }
        resp.json::<CloudAppSsoStartResponse>()
            .await
            .map_err(|e| format!("invalid App SSO start JSON: {}", format_reqwest_error(&e)))
    }

    pub async fn app_sso_poll(
        &self,
        ticket_id: &str,
        req: &CloudAppSsoPollRequest,
    ) -> Result<CloudAppSsoPollResponse, String> {
        let encoded_ticket = percent_encode(ticket_id.trim());
        let resp = self
            .send_resilient_with_base(|client, base| {
                client
                    .post(format!("{base}/v1/auth/app-sso/{encoded_ticket}/poll"))
                    .json(req)
            })
            .await
            .map_err(|e| format!("App SSO poll failed: {}", format_reqwest_error(&e)))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "app_sso_poll_{}: {}",
                status.as_u16(),
                Self::extract_err_message(status, &text)
            ));
        }
        resp.json::<CloudAppSsoPollResponse>()
            .await
            .map_err(|e| format!("invalid App SSO poll JSON: {}", format_reqwest_error(&e)))
    }

    pub async fn qr_create(&self, req: &CloudQrCreateRequest) -> Result<CloudQrCreateResponse, String> {
        let resp = self
            .send_resilient_with_base(|client, base| {
                Self::attach_session_security_headers(
                    client.post(format!("{base}/v1/auth/qr/create")).json(req),
                    "POST",
                    "/v1/auth/qr/create",
                    None,
                    Some(&req.device_id),
                )
            })
            .await
            .map_err(|e| format!("QR create failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("qr_create_{}: {}", status.as_u16(), Self::extract_err_message(status, &text)));
        }
        resp.json::<CloudQrCreateResponse>()
            .await
            .map_err(|e| format!("invalid QR create JSON: {e}"))
    }

    pub async fn qr_status(&self, qr_id: &str, secret: &str) -> Result<CloudQrStatusResponse, String> {
        let path = format!(
            "/v1/auth/qr/{}/status?secret={}",
            percent_encode(qr_id),
            percent_encode(secret)
        );
        let resp = self
            .send_resilient_with_base(|client, base| client.get(format!("{base}{path}")))
            .await
            .map_err(|e| format!("QR status failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudQrStatusResponse>()
            .await
            .map_err(|e| format!("invalid QR status JSON: {e}"))
    }

    pub async fn qr_scan(&self, access_token: &str, qr_id: &str) -> Result<serde_json::Value, String> {
        let path = format!("/v1/auth/qr/{}/scan", percent_encode(qr_id));
        let resp = self
            .send_resilient_with_base(|client, base| {
                client
                    .post(format!("{base}{path}"))
                    .bearer_auth(access_token)
            })
            .await
            .map_err(|e| format!("QR scan notify failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("qr_scan_{}: {}", status.as_u16(), Self::extract_err_message(status, &text)));
        }
        resp.json::<serde_json::Value>()
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn qr_confirm(
        &self,
        access_token: &str,
        qr_id: &str,
        req: &CloudQrConfirmRequest,
    ) -> Result<(), String> {
        let path = format!("/v1/auth/qr/{}/confirm", percent_encode(qr_id));
        let resp = self
            .send_resilient_with_base(|client, base| {
                client
                    .post(format!("{base}{path}"))
                    .bearer_auth(access_token)
                    .json(req)
            })
            .await
            .map_err(|e| format!("QR confirm failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("qr_confirm_{}: {}", status.as_u16(), Self::extract_err_message(status, &text)));
        }
        Ok(())
    }

    pub async fn register_mesh_device_http(
        &self,
        access_token: &str,
        reg: &MeshDeviceRegistration,
    ) -> Result<MeshNodeSummary, String> {
        let resp = self
            .send_resilient_with_base(|c, base| {
                Self::attach_session_security_headers(
                    c.post(format!("{base}/v1/mesh/devices/register"))
                        .bearer_auth(access_token)
                        .json(reg),
                    "POST",
                    "/v1/mesh/devices/register",
                    Some(access_token),
                    Some(&reg.device_id),
                )
            })
            .await
            .map_err(|e| format!("register mesh device failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<MeshNodeSummary>()
            .await
            .map_err(|e| format!("invalid mesh summary JSON: {e}"))
    }

    pub async fn create_device_enroll_token(
        &self,
        access_token: &str,
        req: &CloudDeviceEnrollCreateRequest,
    ) -> Result<CloudDeviceEnrollCreateResponse, String> {
        let url = format!("{}/v1/mesh/devices/enroll-token", self.base_url);
        let resp = self
            .send_resilient(|c| c.post(&url).bearer_auth(access_token).json(req))
            .await
            .map_err(|e| format!("create enroll token failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudDeviceEnrollCreateResponse>()
            .await
            .map_err(|e| format!("invalid enroll token JSON: {e}"))
    }

    pub async fn redeem_device_enroll_token(
        &self,
        req: &CloudDeviceEnrollRedeemRequest,
    ) -> Result<CloudDeviceEnrollRedeemResponse, String> {
        let url = format!("{}/v1/mesh/devices/enroll-redeem", self.base_url);
        let resp = self
            .send_resilient(|c| {
                Self::attach_session_security_headers(
                    c.post(&url).json(req),
                    "POST",
                    "/v1/mesh/devices/enroll-redeem",
                    None,
                    Some(&req.device_id),
                )
            })
            .await
            .map_err(|e| format!("redeem enroll token failed: {e}"))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(Self::extract_err_message(status, &text));
        }
        resp.json::<CloudDeviceEnrollRedeemResponse>()
            .await
            .map_err(|e| format!("invalid enroll redeem JSON: {e}"))
    }

    async fn sign_out_remote_device_once(
        &self,
        access_token: &str,
        caller_platform: &str,
        target_device_id: &str,
    ) -> Result<Result<(), String>, reqwest::Error> {
        let body = CloudRemoteDeviceSignOutRequest {
            caller_platform: caller_platform.to_owned(),
        };
        let encoded_did = percent_encode(target_device_id);
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/mesh/devices/{encoded_did}/signout"))
                    .bearer_auth(access_token)
                    .json(&body)
            })
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Ok(Err(Self::extract_err_message(status, &text)));
        }
        Ok(Ok(()))
    }

    pub async fn sign_out_remote_device(
        &self,
        access_token: &str,
        caller_platform: &str,
        target_device_id: &str,
    ) -> Result<(), String> {
        let is_transient_socket_err = |e: &reqwest::Error| {
            e.is_request() || e.is_body() || e.is_connect() || e.is_timeout()
        };
        match self
            .sign_out_remote_device_once(access_token, caller_platform, target_device_id)
            .await
        {
            Ok(res) => res,
            Err(first_err) if is_transient_socket_err(&first_err) => {
                tracing::debug!(
                    error = %format_reqwest_error(&first_err),
                    "sign_out_remote_device transient socket error; retrying once with fresh connection"
                );
                let fresh_client = Self {
                    base_url: self.base_url.clone(),
                    fallback_base_urls: self.fallback_base_urls.clone(),
                    http: make_fresh_single_shot_http_client(false),
                    direct_http: make_fresh_single_shot_http_client(true),
                };
                match fresh_client
                    .sign_out_remote_device_once(access_token, caller_platform, target_device_id)
                    .await
                {
                    Ok(res) => res,
                    Err(retry_err) => Err(format!(
                        "remote device signout failed: {}",
                        format_reqwest_error(&retry_err)
                    )),
                }
            }
            Err(e) => Err(format!(
                "remote device signout failed: {}",
                format_reqwest_error(&e)
            )),
        }
    }

    async fn rename_mesh_device_once(
        &self,
        access_token: &str,
        target_device_id: &str,
        display_name: &str,
    ) -> Result<Result<kuku_proto::CloudRenameMeshDeviceResponse, String>, reqwest::Error> {
        let body = kuku_proto::CloudRenameMeshDeviceRequest {
            display_name: display_name.to_owned(),
        };
        let encoded_did = percent_encode(target_device_id);
        let resp = self
            .send_resilient_with_base(|c, base| {
                c.put(format!("{base}/v1/mesh/devices/{encoded_did}/name"))
                    .bearer_auth(access_token)
                    .json(&body)
            })
            .await?;
        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Ok(Err(Self::extract_err_message(status, &text)));
        }
        match resp
            .json::<kuku_proto::CloudRenameMeshDeviceResponse>()
            .await
        {
            Ok(parsed) => Ok(Ok(parsed)),
            Err(e) => Ok(Err(format!("invalid rename device JSON: {e}"))),
        }
    }

    pub async fn rename_mesh_device(
        &self,
        access_token: &str,
        target_device_id: &str,
        display_name: &str,
    ) -> Result<kuku_proto::CloudRenameMeshDeviceResponse, String> {
        let is_transient_socket_err = |e: &reqwest::Error| {
            e.is_request() || e.is_body() || e.is_connect() || e.is_timeout()
        };
        match self
            .rename_mesh_device_once(access_token, target_device_id, display_name)
            .await
        {
            Ok(res) => res,
            Err(first_err) if is_transient_socket_err(&first_err) => {
                tracing::debug!(
                    error = %format_reqwest_error(&first_err),
                    "rename_mesh_device transient socket error; retrying once with fresh connection"
                );
                let fresh_client = Self {
                    base_url: self.base_url.clone(),
                    fallback_base_urls: self.fallback_base_urls.clone(),
                    http: make_fresh_single_shot_http_client(false),
                    direct_http: make_fresh_single_shot_http_client(true),
                };
                match fresh_client
                    .rename_mesh_device_once(access_token, target_device_id, display_name)
                    .await
                {
                    Ok(res) => res,
                    Err(retry_err) => Err(format!(
                        "remote device rename failed: {}",
                        format_reqwest_error(&retry_err)
                    )),
                }
            }
            Err(e) => Err(format!(
                "remote device rename failed: {}",
                format_reqwest_error(&e)
            )),
        }
    }
}

#[cfg(feature = "cloud")]
enum SignalBrokerCmd {
    PunchHole {
        target_device_id: String,
        session_id: String,
        controller_addrs: Vec<String>,
        punch_token: u64,
        nat_hint: crate::udp_fast::PeerNatHint,
        reply_tx: oneshot::Sender<Result<PunchHoleReadyPayload, String>>,
    },
    EphemeralBridge {
        target_device_id: String,
        session_id: String,
        relay_ws_url: String,
        host_token: String,
        reply_tx: oneshot::Sender<Result<(), String>>,
    },
}

#[cfg(feature = "cloud")]
#[allow(clippy::type_complexity)]
static ACTIVE_SIGNAL_BROKERS: OnceLock<
    RwLock<HashMap<(String, String), mpsc::UnboundedSender<SignalBrokerCmd>>>,
> = OnceLock::new();

#[cfg(feature = "cloud")]
fn active_signal_broker(
    base_url: &str,
    access_token: &str,
) -> Option<mpsc::UnboundedSender<SignalBrokerCmd>> {
    let key = (
        base_url.trim().trim_end_matches('/').to_owned(),
        access_token.to_owned(),
    );
    let guard = ACTIVE_SIGNAL_BROKERS
        .get_or_init(|| RwLock::new(HashMap::new()))
        .read()
        .ok()?;
    if let Some(tx) = guard.get(&key).filter(|tx| !tx.is_closed()) {
        return Some(tx.clone());
    }
    if access_token.is_empty() {
        return None;
    }
    guard
        .iter()
        .find(|((_, tok), tx)| tok == access_token && !tx.is_closed())
        .map(|(_, tx)| tx.clone())
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AppUpdateCheckView {
    pub current_version: String,
    pub latest_version: String,
    pub has_update: bool,
    pub product: String,
    pub platform_slot: String,
    pub file_name: String,
    pub file_size_bytes: u64,
    pub sha256: String,
    pub download_url: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub download_mirrors: Vec<String>,
    pub published_at: String,
    /// `"none"` | `"ui_hot"` | `"core_silent"` | `"full_installer"`
    #[serde(default)]
    pub update_mode: String,
    #[serde(default)]
    pub is_major_baseline_update: bool,
    #[serde(default)]
    pub native_version: String,
    #[serde(default)]
    pub active_ui_version: Option<String>,
    #[serde(default)]
    pub authority_pubkey_hex: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ota_ui_bundle: Option<kuku_proto::SignedClientOtaArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ota_core_patch: Option<kuku_proto::SignedClientOtaArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_changelog: Option<PublicChangelogEntry>,
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ClientAnnouncementItem {
    pub id: String,
    pub slug: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub product_scope: String,
    #[serde(default)]
    pub title_zh: String,
    #[serde(default)]
    pub title_en: String,
    #[serde(default)]
    pub summary_zh: String,
    #[serde(default)]
    pub summary_en: String,
    #[serde(default)]
    pub body_text_zh: String,
    #[serde(default)]
    pub body_text_en: String,
    #[serde(default)]
    pub body_html_zh: String,
    #[serde(default)]
    pub body_html_en: String,
    #[serde(default)]
    pub poster_image_url: String,
    #[serde(default)]
    pub target_url: String,
    #[serde(default)]
    pub canonical_web_url: String,
    #[serde(default)]
    pub popup_on_launch: bool,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub published_at_ms: u64,
    #[serde(default)]
    pub published_date: String,
}

#[cfg(feature = "cloud")]
fn sanitize_release_channel(channel: &str) -> &'static str {
    match channel.trim().to_ascii_lowercase().as_str() {
        "dev" | "develop" | "canary" => "dev",
        _ => "stable",
    }
}

#[cfg(feature = "cloud")]
impl CloudClient {
    pub async fn check_latest_release(
        &self,
        product: &str,
        platform_slot: &str,
        current_version: &str,
    ) -> Result<AppUpdateCheckView, String> {
        self.check_latest_release_with_channel(product, platform_slot, current_version, "stable")
            .await
    }

    pub async fn check_latest_release_with_channel(
        &self,
        product: &str,
        platform_slot: &str,
        current_version: &str,
        channel: &str,
    ) -> Result<AppUpdateCheckView, String> {
        #[derive(Deserialize)]
        struct MirrorDto {
            #[serde(default)]
            id: String,
            url: String,
            #[serde(default)]
            primary: bool,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct LatestDto {
            version: String,
            #[serde(default)]
            published_at: String,
            #[serde(default)]
            file_name: String,
            #[serde(default)]
            file_size_bytes: Option<u64>,
            #[serde(default)]
            file_size_mb: Option<u64>,
            #[serde(default)]
            sha256: String,
            #[serde(default)]
            download_url: Option<String>,
            #[serde(default)]
            mirrors: Vec<MirrorDto>,
        }

        let clean_ch = sanitize_release_channel(channel);
        let url = format!(
            "{}/v1/releases/latest?product={}&platform={}&channel={}",
            self.base_url,
            percent_encode(product),
            percent_encode(platform_slot),
            percent_encode(clean_ch)
        );
        let resp = self
            .send_resilient(|c| c.get(&url))
            .await
            .map_err(|e| format!("检查更新失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("检查更新返回状态 {}", resp.status()));
        }
        let dto = resp
            .json::<LatestDto>()
            .await
            .map_err(|e| format!("解析更新信息失败: {e}"))?;
        let dl_url = dto
            .download_url
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                dto.mirrors
                    .iter()
                    .find(|m| m.primary)
                    .or_else(|| dto.mirrors.first())
                    .map(|m| m.url.clone())
            })
            .unwrap_or_default();
        let allow_loopback = self.base_url.starts_with("http://127.0.0.1")
            || self.base_url.starts_with("http://localhost");
        let mut download_mirrors: Vec<String> = Vec::new();
        let mut push_mirror = |raw: &str| {
            if let Some(clean) = kuku_proto::sanitize_https_download_candidate(raw, allow_loopback)
                && !download_mirrors.iter().any(|u| u == &clean)
            {
                download_mirrors.push(clean);
            }
        };
        for m in dto.mirrors.iter().filter(|m| {
            m.id.eq_ignore_ascii_case("github-release") || m.url.contains("github.com/")
        }) {
            push_mirror(&m.url);
        }
        for m in dto.mirrors.iter().filter(|m| m.id.eq_ignore_ascii_case("r2-cdn")) {
            push_mirror(&m.url);
        }
        for m in dto.mirrors.iter().filter(|m| m.primary) {
            push_mirror(&m.url);
        }
        for m in &dto.mirrors {
            push_mirror(&m.url);
        }
        push_mirror(&dl_url);
        let size_bytes = dto
            .file_size_bytes
            .unwrap_or_else(|| dto.file_size_mb.unwrap_or(0) * 1024 * 1024);
        let has_update = kuku_proto::is_newer_semver(&dto.version, current_version);
        let native_ver = kuku_proto::native_build_version();
        let is_major = has_update && !kuku_proto::is_same_major_minor_patch(&dto.version, &native_ver);
        let target_changelog = if has_update {
            self.resolve_target_changelog_fallback(product, &dto.version, None)
                .await
        } else {
            None
        };
        Ok(AppUpdateCheckView {
            current_version: current_version.to_owned(),
            latest_version: dto.version,
            has_update,
            product: product.to_owned(),
            platform_slot: platform_slot.to_owned(),
            file_name: dto.file_name,
            file_size_bytes: size_bytes,
            sha256: dto.sha256,
            download_url: dl_url,
            download_mirrors,
            published_at: dto.published_at,
            update_mode: if has_update {
                "full_installer".to_owned()
            } else {
                "none".to_owned()
            },
            is_major_baseline_update: is_major,
            native_version: native_ver,
            active_ui_version: kuku_proto::active_ota_ui_version(),
            authority_pubkey_hex: String::new(),
            ota_ui_bundle: None,
            ota_core_patch: None,
            target_changelog,
        })
    }

    async fn resolve_target_changelog_fallback(
        &self,
        product: &str,
        target_version: &str,
        manifest_entry: Option<PublicChangelogEntry>,
    ) -> Option<PublicChangelogEntry> {
        let norm_target = target_version.trim().trim_start_matches(['v', 'V']);
        if let Some(entry) = manifest_entry {
            return Some(entry);
        }
        if norm_target.is_empty() {
            return None;
        }
        let items = self.fetch_public_changelogs(product).await.ok()?;
        items
            .into_iter()
            .find(|e| e.version.trim().trim_start_matches(['v', 'V']) == norm_target)
    }

    /// Queries `/v1/releases/ota-manifest` for signed split OTA (`ui_hot` / `core_silent`) or
    /// full baseline installer updates, gracefully falling back to `/v1/releases/latest` if the
    /// endpoint is not yet deployed or if `allow_split_ota == false` (Store `controller` / `iOS`).
    pub async fn check_smart_app_update(
        &self,
        product: &str,
        platform_slot: &str,
        native_version: &str,
        effective_version: &str,
        ipc_abi: u32,
        allow_split_ota: bool,
    ) -> Result<AppUpdateCheckView, String> {
        self.check_smart_app_update_with_channel(
            product,
            platform_slot,
            native_version,
            effective_version,
            ipc_abi,
            allow_split_ota,
            "stable",
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn check_smart_app_update_with_channel(
        &self,
        product: &str,
        platform_slot: &str,
        native_version: &str,
        effective_version: &str,
        ipc_abi: u32,
        allow_split_ota: bool,
        channel: &str,
    ) -> Result<AppUpdateCheckView, String> {
        Box::pin(self.check_smart_app_update_unboxed(
            product,
            platform_slot,
            native_version,
            effective_version,
            ipc_abi,
            allow_split_ota,
            channel,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn check_smart_app_update_unboxed(
        &self,
        product: &str,
        platform_slot: &str,
        native_version: &str,
        effective_version: &str,
        ipc_abi: u32,
        allow_split_ota: bool,
        channel: &str,
    ) -> Result<AppUpdateCheckView, String> {
        let clean_ch = sanitize_release_channel(channel);
        if !allow_split_ota {
            return self
                .check_latest_release_with_channel(
                    product,
                    platform_slot,
                    effective_version,
                    clean_ch,
                )
                .await;
        }
        let url = format!(
            "{}/v1/releases/ota-manifest?product={}&platform={}&channel={}&native_version={}&effective_version={}&ipc_abi={}",
            self.base_url,
            percent_encode(product),
            percent_encode(platform_slot),
            percent_encode(clean_ch),
            percent_encode(native_version),
            percent_encode(effective_version),
            ipc_abi,
        );
        let Ok(resp) = self.send_resilient(|c| c.get(&url)).await else {
            return self
                .check_latest_release_with_channel(
                    product,
                    platform_slot,
                    effective_version,
                    clean_ch,
                )
                .await;
        };
        if !resp.status().is_success() {
            return self
                .check_latest_release_with_channel(
                    product,
                    platform_slot,
                    effective_version,
                    clean_ch,
                )
                .await;
        }
        let Ok(manifest) = resp.json::<kuku_proto::ClientOtaManifestResponse>().await else {
            return self
                .check_latest_release_with_channel(
                    product,
                    platform_slot,
                    effective_version,
                    clean_ch,
                )
                .await;
        };

        let allow_loopback = self.base_url.starts_with("http://127.0.0.1")
            || self.base_url.starts_with("http://localhost");
        let manifest_changelog = manifest.target_changelog;
        let mode = manifest.recommended_action.as_str();
        match mode {
            "ui_hot" if manifest.ui_bundle.is_some() => {
                let b = manifest.ui_bundle.clone().unwrap();
                let download_mirrors = b.effective_download_candidates(allow_loopback);
                let target_changelog = self
                    .resolve_target_changelog_fallback(product, &b.version, manifest_changelog)
                    .await;
                Ok(AppUpdateCheckView {
                    current_version: effective_version.to_owned(),
                    latest_version: b.version.clone(),
                    has_update: true,
                    product: product.to_owned(),
                    platform_slot: platform_slot.to_owned(),
                    file_name: format!("ui-bundle-{}.tar.gz", b.version),
                    file_size_bytes: b.file_size_bytes,
                    sha256: b.sha256_hex.clone(),
                    download_url: b.download_url.clone(),
                    download_mirrors,
                    published_at: String::new(),
                    update_mode: "ui_hot".to_owned(),
                    is_major_baseline_update: false,
                    native_version: native_version.to_owned(),
                    active_ui_version: kuku_proto::active_ota_ui_version(),
                    authority_pubkey_hex: manifest.authority_pubkey_hex,
                    ota_ui_bundle: Some(b),
                    ota_core_patch: manifest.core_patch,
                    target_changelog,
                })
            }
            "core_silent" if manifest.core_patch.is_some() => {
                let c = manifest.core_patch.clone().unwrap();
                let download_mirrors = c.effective_download_candidates(allow_loopback);
                let target_changelog = self
                    .resolve_target_changelog_fallback(product, &c.version, manifest_changelog)
                    .await;
                let core_current_ver = if !kuku_proto::is_newer_semver(&c.version, effective_version)
                    && kuku_proto::is_newer_semver(&c.version, native_version)
                {
                    native_version.to_owned()
                } else {
                    effective_version.to_owned()
                };
                Ok(AppUpdateCheckView {
                    current_version: core_current_ver,
                    latest_version: c.version.clone(),
                    has_update: true,
                    product: product.to_owned(),
                    platform_slot: platform_slot.to_owned(),
                    file_name: format!("kuku-remote-core-{}-{}", c.platform, c.version),
                    file_size_bytes: c.file_size_bytes,
                    sha256: c.sha256_hex.clone(),
                    download_url: c.download_url.clone(),
                    download_mirrors,
                    published_at: String::new(),
                    update_mode: "core_silent".to_owned(),
                    is_major_baseline_update: manifest.is_major_baseline_update,
                    native_version: native_version.to_owned(),
                    active_ui_version: kuku_proto::active_ota_ui_version(),
                    authority_pubkey_hex: manifest.authority_pubkey_hex,
                    ota_ui_bundle: manifest.ui_bundle,
                    ota_core_patch: Some(c),
                    target_changelog,
                })
            }
            "full_installer" => {
                let latest_ver = manifest
                    .latest_full_version
                    .unwrap_or_else(|| effective_version.to_owned());
                let dl = manifest.latest_full_url.unwrap_or_default();
                let mut download_mirrors: Vec<String> = Vec::new();
                for raw in manifest
                    .latest_full_mirrors
                    .iter()
                    .map(String::as_str)
                    .chain(std::iter::once(dl.as_str()))
                {
                    if let Some(clean) =
                        kuku_proto::sanitize_https_download_candidate(raw, allow_loopback)
                        && !download_mirrors.iter().any(|u| u == &clean)
                    {
                        download_mirrors.push(clean);
                    }
                }
                let has_upd = !dl.is_empty()
                    && (kuku_proto::is_newer_semver(&latest_ver, effective_version)
                        || kuku_proto::is_newer_semver(&latest_ver, native_version));
                let target_changelog = if has_upd {
                    self.resolve_target_changelog_fallback(
                        product,
                        &latest_ver,
                        manifest_changelog,
                    )
                    .await
                } else {
                    manifest_changelog
                };
                let full_current_ver = if has_upd
                    && !kuku_proto::is_newer_semver(&latest_ver, effective_version)
                    && kuku_proto::is_newer_semver(&latest_ver, native_version)
                {
                    native_version.to_owned()
                } else {
                    effective_version.to_owned()
                };
                Ok(AppUpdateCheckView {
                    current_version: full_current_ver,
                    latest_version: latest_ver,
                    has_update: has_upd,
                    product: product.to_owned(),
                    platform_slot: platform_slot.to_owned(),
                    file_name: manifest.latest_full_file_name,
                    file_size_bytes: manifest.latest_full_size_bytes,
                    sha256: manifest.latest_full_sha256.unwrap_or_default(),
                    download_url: dl,
                    download_mirrors,
                    published_at: String::new(),
                    update_mode: if has_upd {
                        "full_installer".to_owned()
                    } else {
                        "none".to_owned()
                    },
                    is_major_baseline_update: manifest.is_major_baseline_update,
                    native_version: native_version.to_owned(),
                    active_ui_version: kuku_proto::active_ota_ui_version(),
                    authority_pubkey_hex: manifest.authority_pubkey_hex,
                    ota_ui_bundle: None,
                    ota_core_patch: None,
                    target_changelog,
                })
            }
            _ => {
                let dl = manifest.latest_full_url.unwrap_or_default();
                let mut download_mirrors: Vec<String> = Vec::new();
                for raw in manifest
                    .latest_full_mirrors
                    .iter()
                    .map(String::as_str)
                    .chain(std::iter::once(dl.as_str()))
                {
                    if let Some(clean) =
                        kuku_proto::sanitize_https_download_candidate(raw, allow_loopback)
                        && !download_mirrors.iter().any(|u| u == &clean)
                    {
                        download_mirrors.push(clean);
                    }
                }
                Ok(AppUpdateCheckView {
                    current_version: effective_version.to_owned(),
                    latest_version: manifest
                        .latest_full_version
                        .filter(|v| kuku_proto::is_newer_semver(v, effective_version))
                        .unwrap_or_else(|| effective_version.to_owned()),
                    has_update: false,
                    product: product.to_owned(),
                    platform_slot: platform_slot.to_owned(),
                    file_name: manifest.latest_full_file_name,
                    file_size_bytes: manifest.latest_full_size_bytes,
                    sha256: manifest.latest_full_sha256.unwrap_or_default(),
                    download_url: dl,
                    download_mirrors,
                    published_at: String::new(),
                    update_mode: "none".to_owned(),
                    is_major_baseline_update: false,
                    native_version: native_version.to_owned(),
                    active_ui_version: kuku_proto::active_ota_ui_version(),
                    authority_pubkey_hex: manifest.authority_pubkey_hex,
                    ota_ui_bundle: None,
                    ota_core_patch: None,
                    target_changelog: manifest_changelog,
                })
            }
        }
    }

    pub async fn fetch_public_announcements(
        &self,
        product: &str,
    ) -> Result<Vec<ClientAnnouncementItem>, String> {
        #[derive(Deserialize)]
        struct Envelope {
            #[serde(default)]
            items: Vec<ClientAnnouncementItem>,
        }
        let url = format!(
            "{}/v1/public/announcements?product={}",
            self.base_url,
            percent_encode(product)
        );
        let resp = self
            .send_resilient(|c| c.get(&url))
            .await
            .map_err(|e| format!("拉取官方公告失败: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("官方公告服务状态 {}", resp.status()));
        }
        let parsed = resp
            .json::<Envelope>()
            .await
            .map_err(|e| format!("解析官方公告失败: {e}"))?;
        Ok(parsed.items)
    }

    pub async fn download_verified_release_package(
        download_url: &str,
        expected_sha256: &str,
        dest_path: &std::path::Path,
    ) -> Result<std::path::PathBuf, String> {
        Self::download_verified_release_package_with_progress(
            download_url,
            expected_sha256,
            dest_path,
            |_, _, _| {},
        )
        .await
    }

    /// Streams or parallel-range-downloads (`4` concurrent HTTP `Range` connections for artifacts
    /// `>= 2 MiB`) a release/OTA package directly to disk with zero full-file RAM buffering,
    /// automatic `no_proxy()` direct fallback if a system proxy stalls, incremental/streaming
    /// `SHA-256` verification, and `80ms`-throttled `(downloaded_bytes, total_bytes, speed_bps)` callbacks.
    pub async fn download_verified_release_package_with_progress<F>(
        download_url: &str,
        expected_sha256: &str,
        dest_path: &std::path::Path,
        on_progress: F,
    ) -> Result<std::path::PathBuf, String>
    where
        F: Fn(u64, u64, u64) + Send + Sync + 'static,
    {
        let progress_cb: Arc<dyn Fn(u64, u64, u64) + Send + Sync> = Arc::new(on_progress);
        Box::pin(Self::download_verified_release_package_unboxed(
            download_url,
            expected_sha256,
            dest_path,
            progress_cb,
        ))
        .await
    }

    async fn download_verified_release_package_unboxed(
        download_url: &str,
        expected_sha256: &str,
        dest_path: &std::path::Path,
        on_progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
    ) -> Result<std::path::PathBuf, String> {
        let clean_url = download_url.trim();
        if !clean_url.starts_with("https://")
            && !clean_url.starts_with("http://127.0.0.1")
            && !clean_url.starts_with("http://localhost")
        {
            return Err("更新安装包必须使用受信任的 HTTPS 地址".into());
        }
        if let Some(parent) = dest_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("无法创建更新缓存目录: {e}"))?;
        }
        let expected = expected_sha256.trim().to_ascii_lowercase();
        if dest_path.is_file() && expected.len() == 64 {
            let existing_path = dest_path.to_path_buf();
            if let Ok(Ok((hex, size))) =
                tokio::task::spawn_blocking(move || compute_file_sha256_1mb(&existing_path)).await
                && hex == expected
                && size >= 128
            {
                on_progress(size, size, 0);
                return Ok(dest_path.to_path_buf());
            }
        }

        let tmp_path = dest_path.with_extension(format!("part.{}", uuid::Uuid::new_v4().simple()));
        let proxy_mode = crate::system_proxy::current_user_proxy_settings().mode;
        let is_direct_mode = proxy_mode == crate::system_proxy::NetworkProxyMode::Direct;
        let is_custom_proxy = proxy_mode == crate::system_proxy::NetworkProxyMode::Custom;
        let prefer_direct = is_direct_mode
            || (!is_custom_proxy && PREFER_DIRECT_HTTP.load(std::sync::atomic::Ordering::Relaxed));
        let primary_client = if prefer_direct {
            ota_direct_http_client()
        } else {
            ota_http_client()
        };

        // 1-byte Range probe resolves redirects once, detects `206 Partial Content` + total length,
        // and automatically falls back to `no_proxy()` direct client if a local HTTP/SOCKS proxy hangs!
        let (dl_client, probe_resp) = match tokio::time::timeout(
            Duration::from_millis(4_500),
            primary_client
                .get(clean_url)
                .header("Range", "bytes=0-0")
                .send(),
        )
        .await
        {
            Ok(Ok(r)) if r.status().is_success() || r.status() == reqwest::StatusCode::PARTIAL_CONTENT => {
                (primary_client, r)
            }
            _ if !prefer_direct => {
                let direct = ota_direct_http_client();
                let r = direct
                    .get(clean_url)
                    .header("Range", "bytes=0-0")
                    .send()
                    .await
                    .map_err(|e| format!("下载更新包失败: {e}"))?;
                (direct, r)
            }
            Ok(Ok(r)) => return Err(format!("下载更新包返回 HTTP {}", r.status())),
            Ok(Err(e)) => return Err(format!("下载更新包失败: {e}")),
            Err(_) => return Err("连接更新下载服务器超时".into()),
        };

        if !probe_resp.status().is_success()
            && probe_resp.status() != reqwest::StatusCode::PARTIAL_CONTENT
        {
            return Err(format!("下载更新包返回 HTTP {}", probe_resp.status()));
        }

        let resolved_url = probe_resp.url().as_str().to_owned();
        let ranged_total = if probe_resp.status() == reqwest::StatusCode::PARTIAL_CONTENT {
            probe_resp
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                .and_then(parse_content_range_total)
        } else {
            None
        };

        let mut probe_resp_opt = Some(probe_resp);
        const PARALLEL_RANGE_MIN_BYTES: u64 = 2 * 1024 * 1024;
        if let Some(total_bytes) = ranged_total
            && total_bytes >= PARALLEL_RANGE_MIN_BYTES
        {
            drop(probe_resp_opt.take());
            match download_parallel_ranges_to_file(
                &dl_client,
                &resolved_url,
                total_bytes,
                &tmp_path,
                Arc::clone(&on_progress),
            )
            .await
            {
                Ok(()) => {
                    let verify_path = tmp_path.clone();
                    let (actual_hex, written_len) =
                        tokio::task::spawn_blocking(move || compute_file_sha256_1mb(&verify_path))
                            .await
                            .map_err(|e| format!("校验线程异常: {e}"))??;
                    if written_len < 128 {
                        let _ = std::fs::remove_file(&tmp_path);
                        return Err("下载的更新包体积异常过小".into());
                    }
                    if expected.len() == 64 && actual_hex != expected {
                        let _ = std::fs::remove_file(&tmp_path);
                        return Err(format!(
                            "更新包 SHA-256 完整性校验未通过 (期望 {expected}, 实际 {actual_hex})"
                        ));
                    }
                    if dest_path.exists() {
                        let _ = std::fs::remove_file(dest_path);
                    }
                    std::fs::rename(&tmp_path, dest_path)
                        .map_err(|e| {
                            let _ = std::fs::remove_file(&tmp_path);
                            format!("保存更新包失败: {e}")
                        })?;
                    return Ok(dest_path.to_path_buf());
                }
                Err(err) => {
                    let _ = std::fs::remove_file(&tmp_path);
                    let lower = err.to_ascii_lowercase();
                    if lower.contains("no space left on device")
                        || lower.contains("os error 28")
                        || lower.contains("os error 112")
                    {
                        return Err(
                            "INSUFFICIENT_STORAGE: 设备可用存储空间不足，无法保存更新包，请清理存储空间（建议保留至少 200 MB）后重试"
                                .into(),
                        );
                    }
                }
            }
        }

        // Single-stream incremental download + streaming SHA-256 (0 full-file RAM buffering):
        // - If `probe_resp` returned `200 OK`, stream `probe_resp` directly without a second request!
        // - Otherwise issue a clean full `GET` and stream `resp.chunk().await`.
        let stream_resp = match probe_resp_opt.take() {
            Some(r) if r.status() == reqwest::StatusCode::OK => r,
            other => {
                drop(other);
                let r = dl_client
                    .get(&resolved_url)
                    .send()
                    .await
                    .map_err(|e| format!("下载更新包失败: {e}"))?;
                if !r.status().is_success() {
                    return Err(format!("下载更新包返回 HTTP {}", r.status()));
                }
                r
            }
        };

        let res = stream_single_response_to_file(
            stream_resp,
            &tmp_path,
            &expected,
            Arc::clone(&on_progress),
        )
        .await;
        if let Err(err) = res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }
        if dest_path.exists() {
            let _ = std::fs::remove_file(dest_path);
        }
        std::fs::rename(&tmp_path, dest_path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            format!("保存更新包失败: {e}")
        })?;
        Ok(dest_path.to_path_buf())
    }

    /// Queries verified nodes then passes them cleanly to [`warmup_nearest_official_relay_nodes`].
    pub async fn list_official_relay_nodes(
        &self,
        access_token: &str,
    ) -> Result<(String, Vec<OfficialRelayNodeCert>), String> {
        #[derive(Deserialize)]
        struct RelayNodesBody {
            authority_pubkey_hex: String,
            nodes: Vec<OfficialRelayNodeCert>,
            #[serde(default)]
            node_capabilities: HashMap<String, RelayNodePoolMeta>,
        }
        let url = format!("{}/v1/mesh/relay/nodes", self.base_url);
        let resp = self
            .send_resilient(|c| c.get(&url).bearer_auth(access_token))
            .await
            .map_err(|e| format!("list official relay nodes failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("list official relay nodes status {}", resp.status()));
        }
        let parsed = resp
            .json::<RelayNodesBody>()
            .await
            .map_err(|e| format!("invalid official relay list: {e}"))?;
        let now = now_epoch_ms();
        let verified: Vec<OfficialRelayNodeCert> = parsed
            .nodes
            .into_iter()
            .filter(|cert| cert.verify_with_authority_pubkey(&parsed.authority_pubkey_hex, now).is_ok())
            .collect();
        cache_official_relay_pool_meta(parsed.node_capabilities);
        cache_official_relay_certs(
            &self.base_url,
            Some(&parsed.authority_pubkey_hex),
            verified.clone(),
        );
        Ok((parsed.authority_pubkey_hex, verified))
    }

    /// Asks `KuKu Cloud` `POST /v1/mesh/relay/self-hosted-bridge` synchronously in RAM to deliver
    /// `SignalEnvelope::RelayOpen` (`is_self_hosted = true`) to `target_device_id`, returning an
    /// immediate `Err` (`503 target device is offline on signaling`, `409 target_hosting_disabled`,
    /// `403`, `404`) when the host cannot accept so callers never hang in an empty ephemeral room.
    /// Falls back to `/v1/signal` WebSocket only if talking to a legacy mock lacking the HTTP route.
    #[allow(clippy::too_many_arguments)]
    pub async fn bridge_via_self_hosted_signal(
        &self,
        access_token: &str,
        self_device_id: &str,
        _self_device_name: &str,
        _self_os: &str,
        target_device_id: &str,
        session_id: &str,
        relay_ws_url: &str,
        host_token: &str,
    ) -> Result<(), String> {
        let req_body = serde_json::json!({
            "target_device_id": target_device_id.trim(),
            "session_id": session_id.trim(),
            "relay_ws_url": relay_ws_url.trim(),
            "host_token": host_token,
        });
        match self
            .send_resilient_with_base(|c, base| {
                c.post(format!("{base}/v1/mesh/relay/self-hosted-bridge"))
                    .timeout(Duration::from_millis(3200))
                    .bearer_auth(access_token)
                    .json(&req_body)
            })
            .await
        {
            Ok(resp) if resp.status().is_success() => return Ok(()),
            Ok(resp) => {
                let status = resp.status();
                let text = resp.text().await.unwrap_or_default();
                let legacy_missing_route = status == reqwest::StatusCode::METHOD_NOT_ALLOWED
                    || (status == reqwest::StatusCode::NOT_FOUND
                        && !text.to_ascii_lowercase().contains("target device"));
                if !legacy_missing_route {
                    let err_msg = Self::extract_err_message(status, &text);
                    if matches!(
                        status,
                        reqwest::StatusCode::BAD_GATEWAY
                            | reqwest::StatusCode::SERVICE_UNAVAILABLE
                            | reqwest::StatusCode::GATEWAY_TIMEOUT
                    ) && !text.to_ascii_lowercase().contains("target device")
                    {
                        return Err(format!(
                            "Official cloud signal bridge temporarily unavailable (HTTP {}): {err_msg}",
                            status.as_u16()
                        ));
                    }
                    return Err(err_msg);
                }
            }
            Err(err) => {
                return Err(format!(
                    "Official cloud signal bridge unreachable (HTTP transport error): {err}"
                ));
            }
        }

        if let Some(broker) = active_signal_broker(&self.base_url, access_token) {
            let (tx, rx) = oneshot::channel();
            if broker
                .send(SignalBrokerCmd::EphemeralBridge {
                    target_device_id: target_device_id.to_owned(),
                    session_id: session_id.to_owned(),
                    relay_ws_url: relay_ws_url.to_owned(),
                    host_token: host_token.to_owned(),
                    reply_tx: tx,
                })
                .is_ok()
                && let Ok(Ok(res)) =
                    tokio::time::timeout(Duration::from_millis(450), rx).await
                {
                    return res;
                }
        }

        let (mut stream, _) =
            connect_signal_ws_with_failover(&self.base_url, Duration::from_millis(2200)).await?;
        let auth_msg = serde_json::to_string(&SignalEnvelope::AuthenticateSession {
            access_token: access_token.to_owned(),
            controller_device_id: self_device_id.to_owned(),
            ext_proto_ver: kuku_proto::KRP_EXT_PROTO_VERSION,
        })
        .map_err(|e| e.to_string())?;
        write_ws_frame(&mut stream, 0x1, auth_msg.as_bytes(), true)
            .await
            .map_err(|e| e.to_string())?;

        let bridge = serde_json::to_string(&SignalEnvelope::EphemeralSelfHostedBridge {
            target_device_id: target_device_id.to_owned(),
            session_id: session_id.to_owned(),
            relay_ws_url: relay_ws_url.to_owned(),
            host_token: host_token.to_owned(),
            ext: kuku_proto::KrpExtBag::new(),
        })
        .map_err(|e| e.to_string())?;
        write_ws_frame(&mut stream, 0x1, bridge.as_bytes(), true)
            .await
            .map_err(|e| e.to_string())?;
        let _ = write_ws_frame(&mut stream, 0x8, &[], true).await;
        Ok(())
    }

    /// Sends a signaling `PunchHoleRequest` to retrieve host LAN + WAN addresses while opening
    /// stateful NAT pinholes on the target host.
    /// Reuses the live persistent `/v1/signal` tunnel (`~15-30ms`) whenever active before falling back,
    /// and enforces a per-`target_device_id` `8s` minimum cooldown (unless the local NIC fingerprint
    /// changed) so background P2P upgrade probes never spam `/v1/signal` or hammer the remote host.
    pub async fn request_punch_hole_addrs(
        &self,
        access_token: &str,
        self_device_id: &str,
        self_device_name: &str,
        self_os: &str,
        target_device_id: &str,
        controller_addrs: Vec<String>,
    ) -> Result<Vec<String>, String> {
        self.request_punch_hole_addrs_with_token(
            access_token,
            self_device_id,
            self_device_name,
            self_os,
            target_device_id,
            controller_addrs,
            0,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn request_punch_hole_addrs_with_token(
        &self,
        access_token: &str,
        self_device_id: &str,
        self_device_name: &str,
        self_os: &str,
        target_device_id: &str,
        controller_addrs: Vec<String>,
        punch_token: u64,
    ) -> Result<Vec<String>, String> {
        self.request_punch_hole_payload_with_options(
            access_token,
            self_device_id,
            self_device_name,
            self_os,
            target_device_id,
            controller_addrs,
            punch_token,
            crate::udp_fast::PeerNatHint::default(),
        )
        .await
        .map(|p| p.host_addrs)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn request_punch_hole_payload_with_options(
        &self,
        access_token: &str,
        self_device_id: &str,
        _self_device_name: &str,
        _self_os: &str,
        target_device_id: &str,
        controller_addrs: Vec<String>,
        punch_token: u64,
        nat_hint: crate::udp_fast::PeerNatHint,
    ) -> Result<PunchHoleReadyPayload, String> {
        let clean_target = target_device_id.trim();
        if clean_target.is_empty() {
            return Ok(PunchHoleReadyPayload::default());
        }
        let mut nic_addrs = crate::discovery::detect_local_lan_ips(0);
        if let Some(stun_v4) = crate::preflight::cached_stun_public_ipv4() {
            nic_addrs.push(stun_v4.to_string());
        }
        let nic_fp = crate::discovery::compute_local_nic_fingerprint(&nic_addrs);
        let ctrl_primary_udp_port = extract_primary_udp_port(&controller_addrs);
        if let PunchHoleCooldownDecision::Throttle { cached_addrs } =
            try_acquire_punch_hole_slot(clean_target, ctrl_primary_udp_port, nic_fp, Instant::now())
        {
            return Ok(PunchHoleReadyPayload {
                host_addrs: cached_addrs,
                ext: kuku_proto::KrpExtBag::new(),
            });
        }

        let session_id = uuid::Uuid::new_v4().to_string();
        if let Some(broker) = active_signal_broker(&self.base_url, access_token) {
            let (tx, rx) = oneshot::channel();
            if broker
                .send(SignalBrokerCmd::PunchHole {
                    target_device_id: clean_target.to_owned(),
                    session_id: session_id.clone(),
                    controller_addrs: controller_addrs.clone(),
                    punch_token,
                    nat_hint,
                    reply_tx: tx,
                })
                .is_ok()
            {
                match tokio::time::timeout(Duration::from_millis(950), rx).await {
                    Ok(Ok(res)) => {
                        if let Ok(ref payload) = res {
                            record_punch_hole_response(
                                clean_target,
                                ctrl_primary_udp_port,
                                nic_fp,
                                &payload.host_addrs,
                            );
                        }
                        return res;
                    }
                    Err(_) => {
                        // A backgrounded/zombie WebSocket can swallow PunchHoleRequest without
                        // closing the TCP socket; fall through to a bounded direct `/v1/signal`
                        // dial without tearing down healthy concurrent sessions or HTTP caches.
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "cloud.signal",
                            &format!(
                                "signal broker PunchHole timed out after 950ms target={clean_target}; falling through to direct /v1/signal fallback"
                            ),
                        );
                    }
                    Ok(Err(_)) => {
                        // Broker dropped the reply sender (signal WS closed mid-flight); fall back.
                    }
                }
            }
        }

        let fallback_res = tokio::time::timeout(Duration::from_millis(2200), async {
            let (mut stream, mut rx_buf) =
                connect_signal_ws_with_failover(&self.base_url, Duration::from_millis(1800))
                    .await?;
            let auth_msg = serde_json::to_string(&SignalEnvelope::AuthenticateSession {
                access_token: access_token.to_owned(),
                controller_device_id: self_device_id.to_owned(),
                ext_proto_ver: kuku_proto::KRP_EXT_PROTO_VERSION,
            })
            .map_err(|e| e.to_string())?;
            write_ws_frame(&mut stream, 0x1, auth_msg.as_bytes(), true)
                .await
                .map_err(|e| e.to_string())?;

            let mut punch_ext = kuku_proto::KrpExtBag::new();
            let prioritized_ctrl_addrs = prepare_controller_punch_ext_and_addrs(
                &mut punch_ext,
                &controller_addrs,
                punch_token,
                nat_hint,
            );
            let punch = serde_json::to_string(&SignalEnvelope::PunchHoleRequest {
                target_device_id: clean_target.to_owned(),
                session_id,
                controller_addrs: prioritized_ctrl_addrs,
                ext: punch_ext,
            })
            .map_err(|e| e.to_string())?;
            write_ws_frame(&mut stream, 0x1, punch.as_bytes(), true)
                .await
                .map_err(|e| e.to_string())?;

            let mut chunk = [0u8; 4096];
            let res = 'read: loop {
                while let Some(frame) = try_pop_ws_frame(&mut rx_buf).map_err(|e| e.to_string())? {
                    match frame {
                        WsFrame::Close(_) => {
                            break 'read Ok(PunchHoleReadyPayload::default());
                        }
                        WsFrame::Text(t) => {
                            if let Ok(env) = serde_json::from_str::<SignalEnvelope>(&t) {
                                match env {
                                    SignalEnvelope::PunchHoleReady {
                                        host_addrs, ext, ..
                                    } => {
                                        break 'read Ok::<PunchHoleReadyPayload, String>(
                                            PunchHoleReadyPayload { host_addrs, ext },
                                        );
                                    }
                                    SignalEnvelope::KrpExtension {
                                        from_device_id,
                                        session_id: ext_sid,
                                        schema,
                                        payload,
                                        ..
                                    } if schema == kuku_proto::EXT_SCHEMA_P2P_TRICKLE_V1
                                        || schema == kuku_proto::EXT_SCHEMA_P2P_ICE_V2 =>
                                    {
                                        crate::p2p::ice::deliver_signaling_trickle_extension(
                                            &schema,
                                            from_device_id.as_deref(),
                                            ext_sid.as_deref(),
                                            &payload,
                                        );
                                    }
                                    SignalEnvelope::Error { message, .. } => {
                                        break 'read Err(message);
                                    }
                                    _ => {}
                                }
                            }
                        }
                        _ => {}
                    }
                }
                let n = stream.read(&mut chunk).await.map_err(|e| e.to_string())?;
                if n == 0 {
                    break Ok(PunchHoleReadyPayload::default());
                }
                rx_buf.extend_from_slice(&chunk[..n]);
            };
            let _ = tokio::time::timeout(
                Duration::from_millis(120),
                write_ws_frame(&mut stream, 0x8, &[], true),
            )
            .await;
            res
        })
        .await;
        let res = fallback_res.unwrap_or_else(|_| Ok(PunchHoleReadyPayload::default()));
        if let Ok(ref payload) = res {
            record_punch_hole_response(
                clean_target,
                ctrl_primary_udp_port,
                nic_fp,
                &payload.host_addrs,
            );
        }
        res
    }
}

const PUNCH_HOLE_MIN_INTERVAL: Duration = Duration::from_millis(1500);

fn extract_primary_udp_port(addrs: &[String]) -> u16 {
    for a in addrs {
        if let Some(body) = a.strip_prefix("udp://")
            && let Ok(sa) = body.parse::<std::net::SocketAddr>()
            && sa.port() >= 1024
        {
            return sa.port();
        }
    }
    0
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PunchHoleCooldownDecision {
    Allow,
    Throttle { cached_addrs: Vec<String> },
}

#[derive(Default)]
struct PunchHoleCooldownTable {
    entries: HashMap<(String, u16), (Instant, u64, Vec<String>)>,
}

impl PunchHoleCooldownTable {
    fn check_or_reserve(
        &mut self,
        target_device_id: &str,
        controller_primary_udp_port: u16,
        nic_fingerprint: u64,
        now: Instant,
    ) -> PunchHoleCooldownDecision {
        let key_id = target_device_id.trim();
        if key_id.is_empty() {
            return PunchHoleCooldownDecision::Throttle {
                cached_addrs: Vec::new(),
            };
        }
        if self.entries.len() >= 128 {
            self.entries
                .retain(|_, (ts, _, _)| now.saturating_duration_since(*ts) < Duration::from_secs(60));
        }
        let key = (key_id.to_owned(), controller_primary_udp_port);
        if let Some((last_at, prev_fp, cached)) = self.entries.get(&key)
            && *prev_fp == nic_fingerprint
            && now.saturating_duration_since(*last_at) < PUNCH_HOLE_MIN_INTERVAL
        {
            // Never suppress an in-flight or empty cached entry without delivering the new `punch_token`.
            if !cached.is_empty() {
                return PunchHoleCooldownDecision::Throttle {
                    cached_addrs: cached.clone(),
                };
            }
            return PunchHoleCooldownDecision::Allow;
        }
        self.entries
            .insert(key, (now, nic_fingerprint, Vec::new()));
        PunchHoleCooldownDecision::Allow
    }

    fn record_response(
        &mut self,
        target_device_id: &str,
        controller_primary_udp_port: u16,
        nic_fingerprint: u64,
        addrs: &[String],
    ) {
        let key = (
            target_device_id.trim().to_owned(),
            controller_primary_udp_port,
        );
        if let Some((_, prev_fp, slot_addrs)) = self.entries.get_mut(&key)
            && *prev_fp == nic_fingerprint
        {
            *slot_addrs = addrs.to_vec();
        }
    }

    fn clear(&mut self) {
        self.entries.clear();
    }
}

static PUNCH_HOLE_COOLDOWN: OnceLock<std::sync::Mutex<PunchHoleCooldownTable>> = OnceLock::new();

fn try_acquire_punch_hole_slot(
    target_device_id: &str,
    controller_primary_udp_port: u16,
    nic_fingerprint: u64,
    now: Instant,
) -> PunchHoleCooldownDecision {
    let lock = PUNCH_HOLE_COOLDOWN.get_or_init(|| std::sync::Mutex::new(PunchHoleCooldownTable::default()));
    match lock.lock() {
        Ok(mut g) => g.check_or_reserve(
            target_device_id,
            controller_primary_udp_port,
            nic_fingerprint,
            now,
        ),
        Err(_) => PunchHoleCooldownDecision::Allow,
    }
}

fn record_punch_hole_response(
    target_device_id: &str,
    controller_primary_udp_port: u16,
    nic_fingerprint: u64,
    addrs: &[String],
) {
    if let Some(lock) = PUNCH_HOLE_COOLDOWN.get()
        && let Ok(mut g) = lock.lock()
    {
        g.record_response(
            target_device_id,
            controller_primary_udp_port,
            nic_fingerprint,
            addrs,
        );
    }
}

fn invalidate_punch_hole_cooldown_cache() {
    if let Some(lock) = PUNCH_HOLE_COOLDOWN.get()
        && let Ok(mut g) = lock.lock()
    {
        g.clear();
    }
}

const RECENT_DIRECT_P2P_TTL: Duration = Duration::from_secs(600);
const RECENT_DIRECT_P2P_HINT_TTL: Duration = Duration::from_secs(90);
const RECENT_DIRECT_P2P_MAX_ENTRIES: usize = 128;

#[derive(Clone, Debug)]
struct RecentDirectP2pEntry {
    winning_addr: Option<String>,
    nic_fp: u64,
    won_at: Instant,
    recent_hint_at: Instant,
    consecutive_failures: u8,
}

#[derive(Default)]
struct RecentDirectP2pTable {
    entries: HashMap<String, RecentDirectP2pEntry>,
}

fn validate_recent_direct_p2p_addr(raw: &str) -> Option<String> {
    let normalized = normalize_pinned_direct_addr(raw, kuku_proto::DEFAULT_KRP_PORT)?;
    let stripped = normalized.strip_prefix("udp://").unwrap_or(&normalized);
    if let Ok(sa) = stripped.parse::<std::net::SocketAddr>() {
        let is_link_local = match sa.ip() {
            std::net::IpAddr::V4(v4) => v4.is_link_local(),
            std::net::IpAddr::V6(v6) => (v6.segments()[0] & 0xffc0) == 0xfe80,
        };
        if sa.port() == 0
            || sa.ip().is_unspecified()
            || sa.ip().is_multicast()
            || sa.ip().is_loopback()
            || is_link_local
        {
            return None;
        }
        return Some(normalized);
    }
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let raw_body = if lower.starts_with("udp://") || lower.starts_with("tcp://") {
        &trimmed[6..]
    } else {
        trimmed
    };
    if !raw_body.contains(':') {
        return None;
    }
    Some(normalized)
}

impl RecentDirectP2pTable {
    fn record(&mut self, target_device_id: &str, winning_addr: &str, nic_fp: u64, now: Instant) {
        let key = target_device_id.trim();
        if key.is_empty() {
            return;
        }
        let Some(addr) = validate_recent_direct_p2p_addr(winning_addr) else {
            return;
        };
        if self.entries.len() >= RECENT_DIRECT_P2P_MAX_ENTRIES && !self.entries.contains_key(key) {
            self.entries.retain(|_, e| {
                (e.winning_addr.is_some()
                    && now.saturating_duration_since(e.won_at) < RECENT_DIRECT_P2P_TTL)
                    || now.saturating_duration_since(e.recent_hint_at) < RECENT_DIRECT_P2P_HINT_TTL
            });
            if self.entries.len() >= RECENT_DIRECT_P2P_MAX_ENTRIES
                && let Some(oldest_key) = self
                    .entries
                    .iter()
                    .min_by_key(|(_, e)| e.recent_hint_at)
                    .map(|(k, _)| k.clone())
            {
                self.entries.remove(&oldest_key);
            }
        }
        self.entries.insert(
            key.to_owned(),
            RecentDirectP2pEntry {
                winning_addr: Some(addr),
                nic_fp,
                won_at: now,
                recent_hint_at: now,
                consecutive_failures: 0,
            },
        );
    }

    fn lookup(&self, target_device_id: &str, nic_fp: u64, now: Instant) -> Option<String> {
        let key = target_device_id.trim();
        if key.is_empty() {
            return None;
        }
        let entry = self.entries.get(key)?;
        if entry.nic_fp == nic_fp
            && now.saturating_duration_since(entry.won_at) < RECENT_DIRECT_P2P_TTL
        {
            entry.winning_addr.clone()
        } else {
            None
        }
    }

    fn has_hint(&self, target_device_id: &str, nic_fp: Option<u64>, now: Instant) -> bool {
        let key = target_device_id.trim();
        if key.is_empty() {
            return false;
        }
        let Some(entry) = self.entries.get(key) else {
            return false;
        };
        if let Some(fp) = nic_fp
            && entry.nic_fp != fp
        {
            return false;
        }
        (entry.winning_addr.is_some()
            && now.saturating_duration_since(entry.won_at) < RECENT_DIRECT_P2P_TTL)
            || now.saturating_duration_since(entry.recent_hint_at) < RECENT_DIRECT_P2P_HINT_TTL
    }

    fn invalidate_addrs(&mut self, now: Instant) {
        self.entries.retain(|_, entry| {
            if entry.winning_addr.is_some() {
                if now.saturating_duration_since(entry.won_at) < RECENT_DIRECT_P2P_TTL {
                    entry.winning_addr = None;
                    entry.recent_hint_at = now;
                    true
                } else {
                    false
                }
            } else {
                now.saturating_duration_since(entry.recent_hint_at) < RECENT_DIRECT_P2P_HINT_TTL
            }
        });
    }

    #[cfg(test)]
    fn remove_addr(&mut self, target_device_id: &str) {
        self.record_failure_or_remove(target_device_id, false);
    }

    fn record_failure_or_remove(
        &mut self,
        target_device_id: &str,
        preserve_on_single_transient: bool,
    ) {
        let key = target_device_id.trim();
        if key.is_empty() {
            return;
        }
        if let Some(entry) = self.entries.get_mut(key) {
            if preserve_on_single_transient {
                entry.consecutive_failures = entry.consecutive_failures.saturating_add(1);
                if entry.consecutive_failures >= 2 {
                    entry.winning_addr = None;
                }
            } else {
                entry.winning_addr = None;
                entry.consecutive_failures = 0;
            }
        }
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.entries.clear();
    }
}

static RECENT_DIRECT_P2P_PEERS: OnceLock<std::sync::Mutex<RecentDirectP2pTable>> = OnceLock::new();

fn record_recent_direct_p2p_peer(
    target_device_id: &str,
    winning_addr: &str,
    nic_fp: u64,
    now: Instant,
) {
    let lock =
        RECENT_DIRECT_P2P_PEERS.get_or_init(|| std::sync::Mutex::new(RecentDirectP2pTable::default()));
    if let Ok(mut g) = lock.lock() {
        g.record(target_device_id, winning_addr, nic_fp, now);
    }
}

fn lookup_recent_direct_p2p_peer(
    target_device_id: &str,
    nic_fp: u64,
    now: Instant,
) -> Option<String> {
    let lock = RECENT_DIRECT_P2P_PEERS.get()?;
    let g = lock.lock().ok()?;
    g.lookup(target_device_id, nic_fp, now)
}

fn has_recent_direct_p2p_hint_for_nic(
    target_device_id: &str,
    nic_fp: u64,
    now: Instant,
) -> bool {
    let Some(lock) = RECENT_DIRECT_P2P_PEERS.get() else {
        return false;
    };
    lock.lock()
        .ok()
        .is_some_and(|g| g.has_hint(target_device_id, Some(nic_fp), now))
}

/// Returns true if `device_id` had a recent Direct P2P session (or was invalidated during a
/// foreground wake within the last 90s), without exposing stale ephemeral UDP socket addresses.
pub fn has_recent_direct_p2p_hint(device_id: &str) -> bool {
    let Some(lock) = RECENT_DIRECT_P2P_PEERS.get() else {
        return false;
    };
    lock.lock()
        .ok()
        .is_some_and(|g| g.has_hint(device_id, None, Instant::now()))
}

fn invalidate_recent_direct_p2p_addrs() {
    if let Some(lock) = RECENT_DIRECT_P2P_PEERS.get()
        && let Ok(mut g) = lock.lock()
    {
        g.invalidate_addrs(Instant::now());
    }
}

#[cfg(test)]
fn clear_recent_direct_p2p_peers() {
    if let Some(lock) = RECENT_DIRECT_P2P_PEERS.get()
        && let Ok(mut g) = lock.lock()
    {
        g.clear();
    }
}

fn record_recent_direct_p2p_failure(target_device_id: &str, same_lan: bool) {
    if let Some(lock) = RECENT_DIRECT_P2P_PEERS.get()
        && let Ok(mut g) = lock.lock()
    {
        g.record_failure_or_remove(target_device_id, same_lan);
    }
}


pub fn format_probe_error_sample(addr: &str, err: &str) -> String {
    let trimmed = addr.trim();
    let (proto, rest) = if let Some((scheme, body)) = trimmed.split_once("://") {
        let lower_scheme = scheme.to_ascii_lowercase();
        let proto = match lower_scheme.as_str() {
            "udp" => "udp",
            "wss" => "wss",
            "ws" => "ws",
            _ => "tcp",
        };
        (proto, body)
    } else {
        ("tcp", trimmed)
    };
    let safe_authority = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let safe_addr = safe_authority
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(safe_authority);
    let first_line = err.lines().next().unwrap_or(err).trim();
    let lower_line = first_line.to_ascii_lowercase();
    let cut = [
        "token=",
        "token:",
        "pin=",
        "pin:",
        "secret=",
        "secret:",
        "key=",
        "api_key=",
        "api_key:",
        "password=",
        "password:",
        "cookie:",
        "authorization",
        "bearer ",
    ]
        .iter()
        .filter_map(|needle| lower_line.find(needle))
        .min()
        .unwrap_or(first_line.len());
    let summary_src = first_line
        .get(..cut)
        .unwrap_or(first_line)
        .trim()
        .trim_end_matches([';', ',', '?', '&']);
    const FAILED_PREFIX: &str = "failed to connect to ";
    let summary_src = if let Some(prefix) = summary_src.get(..FAILED_PREFIX.len())
        && prefix.eq_ignore_ascii_case(FAILED_PREFIX)
        && let Some(after_prefix) = summary_src.get(FAILED_PREFIX.len()..)
        && let Some((_, tail)) = after_prefix.split_once(": ")
        && !tail.trim().is_empty()
    {
        tail.trim()
    } else {
        summary_src
    };
    let summary: String = if summary_src.is_empty() {
        "redacted".to_owned()
    } else {
        summary_src.chars().take(72).collect()
    };
    format!("{proto}/{safe_addr}: {summary}")
}

fn classify_probe_err_bucket(addr: &str) -> (&'static str, &'static str) {
    let trimmed = addr.trim();
    let (proto, rest) = if let Some((scheme, body)) = trimmed.split_once("://") {
        let lower = scheme.to_ascii_lowercase();
        let proto = match lower.as_str() {
            "udp" => "udp",
            "wss" => "wss",
            "ws" => "ws",
            _ => "tcp",
        };
        (proto, body)
    } else {
        ("tcp", trimmed)
    };
    let authority = rest.split(['/', '?']).next().unwrap_or(rest);
    let host = authority
        .rsplit_once('@')
        .map(|(_, h)| h)
        .unwrap_or(authority);
    let family = if host.starts_with('[')
        || host.parse::<std::net::Ipv6Addr>().is_ok()
        || host.matches(':').count() > 1
    {
        "v6"
    } else {
        "v4"
    };
    (proto, family)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdaptiveP2pTimingInput {
    is_same_lan: bool,
    has_lan_only_direct: bool,
    has_local_lan_nic: bool,
    has_ipv6_or_cgnat_candidate: bool,
    has_any_direct_cands: bool,
    udp_punch_ok: bool,
    has_signal_channel: bool,
    is_self_hosted_relay: bool,
    recent_p2p_same_nic: bool,
    punch_ready_arrived: bool,
    lan_head_start_ms: u64,
    ipv6_head_start_ms: u64,
    wan_ipv4_head_start_ms: u64,
    relay_p2p_tiebreak_ms: u64,
}

fn compute_adaptive_p2p_head_start_ms(input: AdaptiveP2pTimingInput) -> u64 {
    let mut base = if input.is_same_lan {
        input.lan_head_start_ms.clamp(450, 600)
    } else if input.has_lan_only_direct && input.has_local_lan_nic {
        input.lan_head_start_ms.clamp(320, 550)
    } else if input.has_ipv6_or_cgnat_candidate {
        input.ipv6_head_start_ms.clamp(320, 550)
    } else if input.has_any_direct_cands || (input.udp_punch_ok && input.has_signal_channel) {
        input.wan_ipv4_head_start_ms.clamp(450, 550)
    } else {
        80
    };
    if input.is_self_hosted_relay
        && input.udp_punch_ok
        && input.has_signal_channel
        && !input.is_same_lan
    {
        // Give STUN NAT-report + self-hosted `/v1/self-hosted/punch` headroom so a fast
        // pre-warmed standby WS doesn't abort direct P2P hole-punching mid-flight.
        base = base.max(700);
    }
    if input.recent_p2p_same_nic {
        base.max(650)
    } else {
        base
    }
}

fn compute_adaptive_relay_tiebreak_ms(input: AdaptiveP2pTimingInput) -> u64 {
    let base = if input.is_same_lan {
        input.relay_p2p_tiebreak_ms.clamp(160, 220)
    } else if input.udp_punch_ok && input.has_signal_channel {
        250
    } else {
        input.relay_p2p_tiebreak_ms.min(120)
    };
    if input.is_self_hosted_relay && input.udp_punch_ok && input.has_signal_channel {
        return if input.punch_ready_arrived {
            base.max(650)
        } else {
            base.max(350)
        };
    }
    if input.punch_ready_arrived {
        base.max(650)
    } else {
        base
    }
}

#[cfg(feature = "cloud")]
fn parse_content_range_total(hdr: &str) -> Option<u64> {
    let total_part = hdr.trim().split('/').nth(1)?.trim();
    if total_part == "*" {
        return None;
    }
    total_part.parse::<u64>().ok().filter(|&n| n > 0)
}

#[cfg(feature = "cloud")]
fn compute_file_sha256_1mb(path: &std::path::Path) -> Result<(String, u64), String> {
    use std::io::Read;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("读取待校验更新包失败: {e}"))?;
    let mut buf = vec![0u8; 1024 * 1024];
    let mut ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("读取更新包校验数据失败: {e}"))?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
        total += n as u64;
    }
    let digest = ctx.finish();
    let mut actual_hex = String::with_capacity(64);
    for b in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(&mut actual_hex, "{b:02x}");
    }
    Ok((actual_hex, total))
}

#[cfg(feature = "cloud")]
fn write_slice_at_file(file: &std::fs::File, offset: u64, data: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(data, offset)
            .map_err(|e| format!("写入更新包分片失败: {e}"))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut cur = offset;
        let mut rem = data;
        while !rem.is_empty() {
            let n = file
                .seek_write(rem, cur)
                .map_err(|e| format!("写入更新包分片失败: {e}"))?;
            if n == 0 {
                return Err("写入更新包分片返回 0 字节".into());
            }
            cur += n as u64;
            rem = &rem[n..];
        }
        Ok(())
    }
}

#[cfg(feature = "cloud")]
async fn download_parallel_ranges_to_file(
    client: &reqwest::Client,
    url: &str,
    total_bytes: u64,
    tmp_path: &std::path::Path,
    on_progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
) -> Result<(), String> {
    const RANGE_WORKERS: u64 = 4;
    const FLUSH_CHUNK_BYTES: usize = 256 * 1024;

    let tmp_init = tmp_path.to_path_buf();
    let shared_file = tokio::task::spawn_blocking(move || -> Result<Arc<std::fs::File>, String> {
        let f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&tmp_init)
            .map_err(|e| format!("创建临时更新包失败: {e}"))?;
        f.set_len(total_bytes)
            .map_err(|e| format!("预分配更新包空间失败: {e}"))?;
        Ok(Arc::new(f))
    })
    .await
    .map_err(|e| format!("预分配任务异常: {e}"))??;

    on_progress(0, total_bytes, 0);
    let downloaded = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let last_emit_ms = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let started = Instant::now();
    let chunk_span = total_bytes.div_ceil(RANGE_WORKERS);

    let mut workers = tokio::task::JoinSet::new();
    for idx in 0..RANGE_WORKERS {
        let start = idx.saturating_mul(chunk_span);
        if start >= total_bytes {
            break;
        }
        let end = ((idx + 1).saturating_mul(chunk_span)).min(total_bytes) - 1;
        let expected_part_len = end - start + 1;
        let cli = client.clone();
        let target_url = url.to_owned();
        let file_ref = Arc::clone(&shared_file);
        let dl_ref = Arc::clone(&downloaded);
        let emit_ref = Arc::clone(&last_emit_ms);
        let prog_cb = Arc::clone(&on_progress);

        workers.spawn(async move {
            let mut resp = cli
                .get(&target_url)
                .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                .send()
                .await
                .map_err(|e| format!("并发分片 #{idx} 请求失败: {e}"))?;
            if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                return Err(format!(
                    "并发分片 #{idx} 未返回 206 Partial Content (实际 {})",
                    resp.status()
                ));
            }
            let mut buf: Vec<u8> = Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536);
            let mut write_offset = start;
            let mut part_received = 0u64;

            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|e| format!("读取并发分片 #{idx} 数据失败: {e}"))?
            {
                if chunk.is_empty() {
                    continue;
                }
                part_received = part_received.saturating_add(chunk.len() as u64);
                if part_received > expected_part_len {
                    return Err(format!("并发分片 #{idx} 超出预期字节边界"));
                }
                buf.extend_from_slice(&chunk);
                let cur_dl = dl_ref
                    .fetch_add(chunk.len() as u64, std::sync::atomic::Ordering::Relaxed)
                    .saturating_add(chunk.len() as u64);

                let elapsed_ms = started.elapsed().as_millis() as u64;
                let prev_ms = emit_ref.load(std::sync::atomic::Ordering::Relaxed);
                if elapsed_ms.saturating_sub(prev_ms) >= 80
                    && emit_ref
                        .compare_exchange(
                            prev_ms,
                            elapsed_ms,
                            std::sync::atomic::Ordering::SeqCst,
                            std::sync::atomic::Ordering::Relaxed,
                        )
                        .is_ok()
                {
                    let speed_bps = (cur_dl.saturating_mul(1000)).checked_div(elapsed_ms).unwrap_or(0);
                    prog_cb(cur_dl.min(total_bytes), total_bytes, speed_bps);
                }

                if buf.len() >= FLUSH_CHUNK_BYTES {
                    let to_write =
                        std::mem::replace(&mut buf, Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536));
                    let off = write_offset;
                    write_offset += to_write.len() as u64;
                    let f_clone = Arc::clone(&file_ref);
                    tokio::task::spawn_blocking(move || write_slice_at_file(&f_clone, off, &to_write))
                        .await
                        .map_err(|e| format!("分片落盘线程异常: {e}"))??;
                }
            }

            if !buf.is_empty() {
                let off = write_offset;
                let f_clone = Arc::clone(&file_ref);
                tokio::task::spawn_blocking(move || write_slice_at_file(&f_clone, off, &buf))
                    .await
                    .map_err(|e| format!("分片尾块落盘线程异常: {e}"))??;
            }
            if part_received != expected_part_len {
                return Err(format!(
                    "并发分片 #{idx} 字节不完整 ({part_received}/{expected_part_len})"
                ));
            }
            Ok::<(), String>(())
        });
    }

    while let Some(res) = workers.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                workers.abort_all();
                return Err(err);
            }
            Err(join_err) => {
                workers.abort_all();
                return Err(format!("并发下载工作协程异常: {join_err}"));
            }
        }
    }

    tokio::task::spawn_blocking(move || {
        let _ = shared_file.sync_data();
    })
    .await
    .map_err(|e| format!("同步更新包磁盘缓存失败: {e}"))?;

    let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
    let final_speed = total_bytes.saturating_mul(1000) / elapsed_ms;
    on_progress(total_bytes, total_bytes, final_speed);
    Ok(())
}

#[cfg(feature = "cloud")]
async fn stream_single_response_to_file(
    mut resp: reqwest::Response,
    tmp_path: &std::path::Path,
    expected_sha256: &str,
    on_progress: Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
) -> Result<(), String> {
    const FLUSH_CHUNK_BYTES: usize = 256 * 1024;
    let total_bytes = resp.content_length().unwrap_or(0);
    let tmp_init = tmp_path.to_path_buf();
    let writer = tokio::task::spawn_blocking(
        move || -> Result<Arc<std::sync::Mutex<std::fs::File>>, String> {
            let f = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp_init)
                .map_err(|e| format!("创建临时更新包失败: {e}"))?;
            Ok(Arc::new(std::sync::Mutex::new(f)))
        },
    )
    .await
    .map_err(|e| format!("创建文件线程异常: {e}"))??;

    on_progress(0, total_bytes, 0);
    let mut sha_ctx = ring::digest::Context::new(&ring::digest::SHA256);
    let mut buf: Vec<u8> = Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536);
    let mut downloaded = 0u64;
    let started = Instant::now();
    let mut last_emit_ms = 0u64;

    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("流式读取更新包中断: {e}"))?
    {
        if chunk.is_empty() {
            continue;
        }
        sha_ctx.update(&chunk);
        downloaded = downloaded.saturating_add(chunk.len() as u64);
        buf.extend_from_slice(&chunk);

        let elapsed_ms = started.elapsed().as_millis() as u64;
        if elapsed_ms.saturating_sub(last_emit_ms) >= 80 {
            last_emit_ms = elapsed_ms;
            let speed_bps = downloaded.saturating_mul(1000).checked_div(elapsed_ms).unwrap_or(0);
            on_progress(downloaded, total_bytes.max(downloaded), speed_bps);
        }

        if buf.len() >= FLUSH_CHUNK_BYTES {
            let to_write =
                std::mem::replace(&mut buf, Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536));
            let w_ref = Arc::clone(&writer);
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                use std::io::Write;
                let mut g = w_ref
                    .lock()
                    .map_err(|_| "更新包文件写入锁异常".to_owned())?;
                g.write_all(&to_write)
                    .map_err(|e| format!("流式写入更新包失败: {e}"))
            })
            .await
            .map_err(|e| format!("流式写入线程异常: {e}"))??;
        }
    }

    let tail = buf;
    let w_ref = Arc::clone(&writer);
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        use std::io::Write;
        let mut g = w_ref
            .lock()
            .map_err(|_| "更新包文件写入锁异常".to_owned())?;
        if !tail.is_empty() {
            g.write_all(&tail)
                .map_err(|e| format!("流式写入更新包尾块失败: {e}"))?;
        }
        g.flush()
            .map_err(|e| format!("刷新更新包文件缓冲失败: {e}"))?;
        let _ = g.sync_data();
        Ok(())
    })
    .await
    .map_err(|e| format!("刷新更新包线程异常: {e}"))??;

    if downloaded < 128 {
        return Err("下载的更新包体积异常过小".into());
    }
    let digest = sha_ctx.finish();
    let mut actual_hex = String::with_capacity(64);
    for b in digest.as_ref() {
        use std::fmt::Write as _;
        let _ = write!(&mut actual_hex, "{b:02x}");
    }
    if expected_sha256.len() == 64 && actual_hex != expected_sha256 {
        return Err(format!(
            "更新包 SHA-256 完整性校验未通过 (期望 {expected_sha256}, 实际 {actual_hex})"
        ));
    }
    let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
    let final_speed = downloaded.saturating_mul(1000) / elapsed_ms;
    on_progress(downloaded, total_bytes.max(downloaded), final_speed);
    Ok(())
}

async fn verify_self_hosted_pubkey_if_pinned(sh: &SelfHostedRelayNode) -> Result<(), String> {
    let Some(ref expected) = sh.server_pubkey_hex else {
        return Ok(());
    };
    let clean_expected = expected.trim().to_ascii_lowercase();
    if clean_expected.is_empty() {
        return Ok(());
    }
    let http_base = sh
        .ws_url
        .trim()
        .trim_end_matches('/')
        .replacen("wss://", "https://", 1)
        .replacen("ws://", "http://", 1);
    let cache = SELF_HOSTED_PUBKEY_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((ref base, ref pin_hex, ts)) = *guard
            && base == &http_base
                && pin_hex == &clean_expected
                && ts.elapsed() < Duration::from_secs(60)
            {
                return Ok(());
            }
    let mut req = shared_http_client()
        .get(format!("{http_base}/v1/rendezvous/whoami"))
        .timeout(Duration::from_millis(2500));
    if let Some(tok) = sh.access_token.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        req = req.header("x-kuku-relay-key", tok);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| format!("self-hosted relay pubkey check failed: {e}"))?;
    let body: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let got = body["node_pubkey_hex"]
        .as_str()
        .or_else(|| body["server_pubkey_hex"].as_str())
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    if got != clean_expected {
        return Err(format!(
            "self-hosted relay public key mismatch (expected {clean_expected}, got {got})"
        ));
    }
    if let Ok(mut guard) = cache.write() {
        *guard = Some((http_base, clean_expected, Instant::now()));
    }
    Ok(())
}

/// Measures direct (`no_proxy`) HTTP/HTTPS round-trip latency (ms) to a `kuku-relay` node
/// (`ws://` or `wss://`), bypassing system HTTP/SOCKS proxies so overseas proxies never distort
/// domestic vs international edge RTT ranking.
pub async fn measure_relay_rtt_ms(ws_url: &str) -> Option<u32> {
    let trimmed = ws_url.trim().trim_end_matches('/');
    let http_base = if let Some(rest) = trimmed.strip_prefix("wss://") {
        format!("https://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("ws://") {
        format!("http://{rest}")
    } else {
        format!("http://{trimmed}")
    };
    let client = direct_http_client();
    let t0 = Instant::now();
    let ping_url = format!("{http_base}/v1/diag/ping?ts={}", now_epoch_ms());
    let resp = client
        .get(ping_url)
        .timeout(Duration::from_millis(450))
        .send()
        .await
        .ok()?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        let t1 = Instant::now();
        let fallback = client
            .get(format!("{http_base}/healthz"))
            .timeout(Duration::from_millis(450))
            .send()
            .await
            .ok()?;
        if !fallback.status().is_success() {
            return None;
        }
        return Some(t1.elapsed().as_millis().min(u32::MAX as u128) as u32);
    }
    if !resp.status().is_success() {
        return None;
    }
    Some(t0.elapsed().as_millis().min(u32::MAX as u128) as u32)
}

#[cfg(feature = "cloud")]
static NEAREST_RELAY_EMPTY_CACHE: OnceLock<RwLock<Option<(String, Instant)>>> = OnceLock::new();

/// Pre-probes a list of verified Official Relay certificates concurrently in the background
/// so `select_nearest_official_relay_node` hits `NEAREST_RELAY_CACHE` in 0ms when needed.
#[cfg(feature = "cloud")]
pub async fn warmup_nearest_official_relay_nodes(
    base_url: &str,
    certs: Vec<OfficialRelayNodeCert>,
) {
    let clean_base = base_url.trim().trim_end_matches('/').to_owned();
    if certs.is_empty() {
        if let Ok(mut g) = NEAREST_RELAY_EMPTY_CACHE
            .get_or_init(|| RwLock::new(None))
            .write()
        {
            *g = Some((clean_base, Instant::now()));
        }
        return;
    }
    let cache = NEAREST_RELAY_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((ref base, _, _, ts)) = *guard
            && base == &clean_base && ts.elapsed() < Duration::from_secs(90) {
                return;
            }
    let mut probes = tokio::task::JoinSet::new();
    for cert in certs {
        probes.spawn(async move {
            let rtt = measure_relay_rtt_ms(&cert.ws_url).await?;
            Some((cert, rtt))
        });
    }
    let mut best: Option<(OfficialRelayNodeCert, u32)> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            res = probes.join_next() => {
                let Some(res) = res else { break; };
                if let Ok(Some((cert, rtt))) = res
                    && best.as_ref().is_none_or(|(_, b)| rtt < *b) {
                        best = Some((cert, rtt));
                    }
            }
        }
    }
    probes.abort_all();
    if let Some((cert, rtt)) = best
        && let Ok(mut guard) = cache.write() {
            *guard = Some((clean_base.clone(), cert, rtt, Instant::now()));
        }
    sync_cached_official_relay_stun_endpoints(&clean_base);
}

/// Fetches all verified official relay nodes from `KuKu Cloud`, probes them concurrently (cached 120s),
/// and returns the lowest-latency (nearest) reachable node alongside its measured RTT in milliseconds.
#[cfg(feature = "cloud")]
pub async fn select_nearest_official_relay_node(
    cloud: &CloudClient,
    access_token: &str,
) -> Option<(OfficialRelayNodeCert, u32)> {
    let cache = NEAREST_RELAY_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((ref base, ref cert, rtt, ts)) = *guard
            && base == &cloud.base_url && ts.elapsed() < Duration::from_secs(120) {
                return Some((cert.clone(), rtt));
            }
    if let Ok(guard) = NEAREST_RELAY_EMPTY_CACHE
        .get_or_init(|| RwLock::new(None))
        .read()
        && let Some((ref base, ts)) = *guard
            && base == &cloud.base_url && ts.elapsed() < Duration::from_secs(60) {
                return None;
            }
    let (_auth, certs) = cloud.list_official_relay_nodes(access_token).await.ok()?;
    if certs.is_empty() {
        if let Ok(mut guard) = NEAREST_RELAY_EMPTY_CACHE
            .get_or_init(|| RwLock::new(None))
            .write()
        {
            *guard = Some((cloud.base_url.clone(), Instant::now()));
        }
        return None;
    }
    let mut probes = tokio::task::JoinSet::new();
    for cert in certs {
        probes.spawn(async move {
            let rtt = measure_relay_rtt_ms(&cert.ws_url).await?;
            Some((cert, rtt))
        });
    }
    let mut best: Option<(OfficialRelayNodeCert, u32)> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            res = probes.join_next() => {
                let Some(res) = res else {
                    break;
                };
                if let Ok(Some((cert, rtt))) = res {
                    let is_better = best.as_ref().is_none_or(|(_, b_rtt)| rtt < *b_rtt);
                    if is_better {
                        best = Some((cert, rtt));
                    }
                    // If a healthy sub-50ms node responded, wait at most 60ms for any closer peer rather than
                    // blocking on dead/cross-ocean endpoints for the entire deadline.
                    if let Some((_, b_rtt)) = best.as_ref()
                        && *b_rtt < 50 {
                            let short_grace = tokio::time::sleep(Duration::from_millis(60));
                            tokio::pin!(short_grace);
                            loop {
                                tokio::select! {
                                    _ = &mut short_grace => break,
                                    extra = probes.join_next() => {
                                        let Some(extra) = extra else { break; };
                                        if let Ok(Some((c2, r2))) = extra
                                            && best.as_ref().is_none_or(|(_, b)| r2 < *b) {
                                                best = Some((c2, r2));
                                            }
                                    }
                                }
                            }
                            break;
                        }
                }
            }
        }
    }
    probes.abort_all();
    if let Some((ref cert, rtt)) = best
        && let Ok(mut guard) = cache.write() {
            *guard = Some((cloud.base_url.clone(), cert.clone(), rtt, Instant::now()));
        }
    sync_cached_official_relay_stun_endpoints(&cloud.base_url);
    best
}

#[cfg(feature = "cloud")]
type OptCloudClient<'a> = Option<&'a CloudClient>;
#[cfg(not(feature = "cloud"))]
type OptCloudClient<'a> = Option<&'a ()>;

#[allow(clippy::too_many_arguments)]
async fn connect_via_relay_paths_probe(
    cloud: OptCloudClient<'_>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    target_device_id: &str,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    preferred_official_node_id: Option<&str>,
    allow_official_relay_fallback: bool,
) -> Result<(crate::client::KrpProbeStage, TransportPathKind), String> {
    Box::pin(connect_via_relay_paths_probe_unboxed(
        cloud,
        access_token,
        self_user_id,
        self_device_id,
        self_device_name,
        self_os,
        target_device_id,
        security_pin,
        preferred_self_hosted,
        preferred_official_node_id,
        allow_official_relay_fallback,
    ))
    .await
}

#[cfg(feature = "cloud")]
pub struct RelayMeterDropGuard {
    sid: String,
    role: &'static str,
    defused: bool,
}

#[cfg(feature = "cloud")]
impl RelayMeterDropGuard {
    pub fn new(sid: String, role: &'static str) -> Self {
        Self {
            sid,
            role,
            defused: false,
        }
    }

    pub fn defuse(&mut self) {
        self.defused = true;
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn connect_via_relay_with_account_and_e2ee_wait(
    relay_ws_url: &str,
    transport_kind: TransportPathKind,
    client_name: &str,
    client_platform: &str,
    security_pin: Option<String>,
    account_token: Option<String>,
    account_user_id: Option<String>,
    e2ee_wait_override: Option<Duration>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    let url = relay_ws_url.to_owned();
    let cname = client_name.to_owned();
    let cplat = client_platform.to_owned();
    Box::pin(async move {
        let stage = crate::client::KrpRemoteClient::connect_probe_via_relay_with_account_and_wait(
            &url,
            transport_kind,
            &cname,
            &cplat,
            security_pin,
            account_token,
            account_user_id,
            e2ee_wait_override,
        )
        .await?;
        stage.finish().await
    })
    .await
}

#[cfg(feature = "cloud")]
impl Drop for RelayMeterDropGuard {
    fn drop(&mut self) {
        if !self.defused {
            crate::ws::remove_relay_byte_meter(&self.sid, self.role);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn connect_via_relay_paths_probe_unboxed(
    #[allow(unused_variables)] cloud: OptCloudClient<'_>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    #[allow(unused_variables)] self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    target_device_id: &str,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    #[allow(unused_variables)] preferred_official_node_id: Option<&str>,
    #[allow(unused_variables)] allow_official_relay_fallback: bool,
) -> Result<(crate::client::KrpProbeStage, TransportPathKind), String> {
    if !self_device_id.trim().is_empty() && self_device_id.trim() == target_device_id.trim() {
        return Err("self_connection_forbidden: 不能远程连接本机自身".into());
    }
    // Customer Self-Hosted Relay path (optional Ed25519 pubkey pinning; zero-login Peer ID standby or Cloud signal bridge)
    if let Some(sh) = preferred_self_hosted {
        let self_hosted_res: Result<(crate::client::KrpProbeStage, TransportPathKind), String> =
            async {
                let room_token =
                    kuku_proto::validate_self_hosted_access_key(sh.access_token.as_deref())?;
                verify_self_hosted_pubkey_if_pinned(sh).await?;
                let encoded_token = percent_encode(&room_token);
                let cached_warm_room = lookup_self_hosted_peer_room(&sh.ws_url, target_device_id)
                    .filter(|r| !r.is_empty());
                let has_cloud_auth = cloud.is_some()
                    && access_token.is_some_and(|s| !s.trim().is_empty());
                // Fast warm-room shortcut: when the host already registered a pre-warmed standby
                // WebSocket room on this self-hosted relay, dial it directly first (`~35–90ms`,
                // zero `api.kukuvm.com` detour) before falling back to cloud signal bridge.
                if let Some(ref peer_room) = cached_warm_room
                    && has_cloud_auth
                {
                    let warm_ws_url = format!("{}/v1/relay/{peer_room}", sh.ws_url.trim_end_matches('/'));
                    let warm_ctrl_url =
                        format!("{warm_ws_url}?role=controller&token={encoded_token}");
                    let warm_uid = self_user_id
                        .map(str::to_owned)
                        .or_else(|| Some(private_node_scope_id(sh.access_token.as_deref())));
                    match tokio::time::timeout(
                        Duration::from_millis(1100),
                        crate::client::KrpRemoteClient::connect_probe_via_relay_with_account(
                            &warm_ctrl_url,
                            TransportPathKind::SelfHostedRelay,
                            self_device_name,
                            self_os,
                            security_pin.clone(),
                            access_token.map(str::to_owned),
                            warm_uid,
                        ),
                    )
                    .await
                    {
                        Ok(Ok(stage)) => {
                            return Ok((stage, TransportPathKind::SelfHostedRelay));
                        }
                        Ok(Err(err)) if is_terminal_host_auth_error(&err) => {
                            return Err(err);
                        }
                        Ok(Err(_)) | Err(_) => {}
                    }
                }
                #[allow(unused_mut)]
                let mut bridged_via_cloud: Option<(String, Option<String>)> = None;
                #[cfg(feature = "cloud")]
                if let (Some(c), Some(tok)) =
                    (cloud, access_token.filter(|s| !s.trim().is_empty()))
                {
                    let session_id = uuid::Uuid::new_v4().to_string();
                    let url = format!("{}/v1/relay/{session_id}", sh.ws_url.trim_end_matches('/'));
                    match c
                        .bridge_via_self_hosted_signal(
                            tok,
                            self_device_id,
                            self_device_name,
                            self_os,
                            target_device_id,
                            &session_id,
                            &url,
                            &room_token,
                        )
                        .await
                    {
                        Ok(()) => {
                            bridged_via_cloud = Some((url, self_user_id.map(str::to_owned)));
                        }
                        Err(sig_err) => {
                            if let Some(peer_room) = cached_warm_room.clone() {
                                let fb_url = format!(
                                    "{}/v1/relay/{peer_room}",
                                    sh.ws_url.trim_end_matches('/')
                                );
                                let fb_uid = self_user_id
                                    .map(str::to_owned)
                                    .or_else(|| {
                                        Some(private_node_scope_id(sh.access_token.as_deref()))
                                    });
                                bridged_via_cloud = Some((fb_url, fb_uid));
                            } else if is_terminal_host_auth_error(&sig_err) {
                                return Err(sig_err);
                            } else if sig_err.starts_with("Official cloud signal bridge ") {
                                return Err(format!(
                                    "{sig_err}; skipping empty ephemeral room"
                                ));
                            } else {
                                return Err(format!(
                                    "self-hosted signal bridge failed ({sig_err}); skipping empty ephemeral room"
                                ));
                            }
                        }
                    }
                }
                let is_standby_room = bridged_via_cloud.is_none();
                let (relay_ws_url, effective_uid) = match bridged_via_cloud {
                    Some(pair) => pair,
                    None => {
                        let peer_room = cached_warm_room
                            .unwrap_or_else(|| derive_peer_code(target_device_id));
                        let url = format!("{}/v1/relay/{peer_room}", sh.ws_url.trim_end_matches('/'));
                        let scope_uid = self_user_id
                            .map(str::to_owned)
                            .unwrap_or_else(|| private_node_scope_id(sh.access_token.as_deref()));
                        (url, Some(scope_uid))
                    }
                };
                let ctrl_url = format!("{relay_ws_url}?role=controller&token={encoded_token}");
                let max_standby_retries: u8 = if is_standby_room { 2 } else { 0 };
                let mut attempt: u8 = 0;
                let stage = loop {
                    let dial_started = Instant::now();
                    match crate::client::KrpRemoteClient::connect_probe_via_relay_with_account(
                        &ctrl_url,
                        TransportPathKind::SelfHostedRelay,
                        self_device_name,
                        self_os,
                        security_pin.clone(),
                        access_token.map(str::to_owned),
                        effective_uid.clone(),
                    )
                    .await
                    {
                        Ok(stage) => break stage,
                        Err(err)
                            if attempt < max_standby_retries
                                && should_retry_self_hosted_standby_pre_e2ee_eof(
                                    &err,
                                    dial_started.elapsed(),
                                ) =>
                        {
                            attempt += 1;
                            tokio::time::sleep(Duration::from_millis(30)).await;
                        }
                        Err(err) => return Err(err),
                    }
                };
                Ok((stage, TransportPathKind::SelfHostedRelay))
            }
            .await;
        match self_hosted_res {
            Ok(ok) => return Ok(ok),
            Err(err) => {
                let has_cloud = cloud.is_some()
                    && access_token.is_some_and(|s| !s.trim().is_empty());
                if has_cloud && err.to_ascii_lowercase().contains("mobile_self_hosted_disabled") {
                    tracing::info!(
                        relay_name = %sh.name,
                        "mobile host rejects self-hosted relay; routing via Official Signed Relay instead"
                    );
                } else {
                    if !has_cloud || is_terminal_host_auth_error(&err) {
                        return Err(err);
                    }
                    if !allow_official_relay_fallback {
                        let sh_label = if sh.name.trim().is_empty() {
                            sh.ws_url.clone()
                        } else {
                            sh.name.replace('|', "/")
                        };
                        return Err(format!(
                            "{SELF_HOSTED_FALLBACK_CONSENT_PREFIX}|{sh_label}|{err}"
                        ));
                    }
                    tracing::warn!(
                        relay_name = %sh.name,
                        error = %err,
                        "self-hosted relay unavailable and user consented; falling back to Official Relay"
                    );
                }
            }
        }
    }

    #[cfg(not(feature = "cloud"))]
    {
        Err("direct P2P unreachable and no self-hosted relay configured (cloud support disabled at compile time)".into())
    }
    #[cfg(feature = "cloud")]
    {
    // Load-balanced + RTT-aware Official Managed Rust Relay with automatic 1-shot failover
    let (Some(c), Some(tok)) = (cloud, access_token.filter(|s| !s.trim().is_empty())) else {
        return Err("direct P2P unreachable and no Cloud session or self-hosted relay configured".into());
    };
    let explicit_node = preferred_official_node_id
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let rtts: Vec<RelayNodeRttProbe> = if explicit_node.is_none() {
        let cached = peek_or_warm_official_relay_rtts(c, tok);
        if !cached.is_empty() {
            cached
        } else {
            // Cold-start guard: never send an empty RTT vector that could route a domestic user
            // onto a 500ms+ overseas node; run a bounded 280ms fast probe with sub-45ms early exit!
            probe_official_relay_rtts_fast(c, tok).await
        }
    } else {
        Vec::new()
    };

    let mut exclude_ids: Vec<String> = Vec::new();
    let mut next_standby_hint: Option<String> = None;
    let mut last_err = String::new();
    let mut host_join_timeouts: usize = 0;
    let mut tried_official_node = false;
    let max_attempts = if explicit_node.is_some() { 1 } else { 3 };
    for attempt in 0..max_attempts {
        let pref_for_attempt = explicit_node.or(next_standby_hint.as_deref());
        let ticket = c
            .open_relay_session_smart_with_controller(
                tok,
                Some(self_device_id),
                Some(self_device_name),
                Some(self_os),
                target_device_id,
                pref_for_attempt,
                &rtts,
                &exclude_ids,
            )
            .await?;
        let is_community_node = ticket
            .relay_node_id
            .as_deref()
            .is_some_and(|id| id.starts_with("usrnode-"));
        if !is_community_node {
            tried_official_node = true;
        }
        if !ticket.standby_candidates.is_empty() {
            let cur_id = ticket.relay_node_id.as_deref();
            next_standby_hint = if !tried_official_node && is_community_node {
                ticket
                    .standby_candidates
                    .iter()
                    .find(|cand| {
                        !cand.node_id.starts_with("usrnode-")
                            && !exclude_ids.contains(&cand.node_id)
                            && cur_id != Some(cand.node_id.as_str())
                    })
                    .or_else(|| {
                        ticket.standby_candidates.iter().find(|cand| {
                            !exclude_ids.contains(&cand.node_id)
                                && cur_id != Some(cand.node_id.as_str())
                        })
                    })
                    .map(|cand| cand.node_id.clone())
            } else {
                ticket
                    .standby_candidates
                    .iter()
                    .find(|cand| {
                        !exclude_ids.contains(&cand.node_id)
                            && cur_id != Some(cand.node_id.as_str())
                    })
                    .map(|cand| cand.node_id.clone())
            };
            cache_standby_official_relay_candidates(&c.base_url, ticket.standby_candidates.clone());
        } else {
            next_standby_hint = None;
        }
        let has_official_standby = ticket.standby_candidates.iter().any(|cand| {
            !cand.node_id.starts_with("usrnode-")
                && !exclude_ids.contains(&cand.node_id)
                && ticket.relay_node_id.as_deref() != Some(cand.node_id.as_str())
        });
        let cloud_is_local = c.base_url.contains("127.0.0.1")
            || c.base_url.contains("localhost")
            || c.base_url.contains("[::1]");
        let ctrl_ws_url = ticket.controller_ws_url();
        if !cloud_is_local {
            if is_ssrf_internal_ws_target(&ctrl_ws_url, false) {
                last_err = "blocked unsafe non-global relay target".to_owned();
                if let Some(failed_id) = ticket.relay_node_id {
                    tracing::warn!(node_id = %failed_id, "blocked internal SSRF relay target; failing over to next candidate");
                    exclude_ids.push(failed_id);
                    continue;
                }
                break;
            }
            crate::ws::mark_public_wan_relay_target(&ctrl_ws_url);
        }
        let ctrl_meter = crate::ws::get_or_create_relay_byte_meter(&ticket.session_id, "controller");
        let mut meter_guard = RelayMeterDropGuard::new(ticket.session_id.clone(), "controller");
        let has_standby = attempt + 1 < max_attempts && !ticket.standby_candidates.is_empty();
        let e2ee_wait_override = if explicit_node.is_none() && has_standby {
            Some(Duration::from_millis(if is_community_node {
                4_500
            } else {
                5_500
            }))
        } else {
            None
        };
        match crate::client::KrpRemoteClient::connect_probe_via_relay_with_account_and_wait(
            &ctrl_ws_url,
            TransportPathKind::OfficialRelay,
            self_device_name,
            self_os,
            security_pin.clone(),
            Some(tok.to_owned()),
            self_user_id.map(str::to_owned),
            e2ee_wait_override,
        )
        .await
        {
            Ok(stage) => {
                meter_guard.defuse();
                spawn_controller_relay_receipt_reporter(
                    c.clone(),
                    tok.to_owned(),
                    ticket.session_id.clone(),
                    ctrl_meter,
                );
                return Ok((stage, TransportPathKind::OfficialRelay));
            }
            Err(err) => {
                drop(meter_guard);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.connect",
                    &format!(
                        "official relay attempt {}/{max_attempts} failed target={target_device_id} node={:?}: {err}",
                        attempt + 1,
                        ticket.relay_node_id
                    ),
                );
                if is_terminal_host_auth_error(&err) {
                    return Err(err);
                }
                let is_host_join_timeout = err
                    .contains("waiting for remote host relay handshake timed out")
                    || err.contains("relay_host_join_timeout");
                if is_host_join_timeout {
                    host_join_timeouts += 1;
                }
                last_err = err;
                let allow_official_after_community = attempt + 1 < max_attempts
                    && !tried_official_node
                    && is_community_node
                    && has_official_standby;
                if is_host_join_timeout && host_join_timeouts >= 2 && !allow_official_after_community
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "net.connect",
                        &format!(
                            "capping official relay retries after {host_join_timeouts} host-join timeouts target={target_device_id}"
                        ),
                    );
                    break;
                }
                if let Some(failed_id) = ticket.relay_node_id {
                    tracing::warn!(node_id = %failed_id, error = %last_err, "official relay node connect failed; failing over to next candidate");
                    exclude_ids.push(failed_id);
                } else {
                    break;
                }
            }
        }
    }
    Err(last_err)
    }
}

#[cfg(feature = "cloud")]
#[allow(clippy::type_complexity)]
static RELAY_RTT_TABLE_CACHE: OnceLock<
    RwLock<Option<(String, Vec<RelayNodeRttProbe>, Instant)>>,
> = OnceLock::new();

/// Non-blocking 0ms RTT table lookup for instant cold connections: returns cached RTT probes if
/// warm (<180s), or returns empty immediately while refreshing the RTT cache in the background.
#[cfg(feature = "cloud")]
pub fn peek_or_warm_official_relay_rtts(
    cloud: &CloudClient,
    access_token: &str,
) -> Vec<RelayNodeRttProbe> {
    let cache = RELAY_RTT_TABLE_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((ref base, ref list, ts)) = *guard
            && base == &cloud.base_url && ts.elapsed() < Duration::from_secs(180) {
                return list.clone();
            }
    let c_bg = cloud.clone();
    let tok_bg = access_token.to_owned();
    crate::spawn_detached("kuku-relay-rtt-warm", async move {
        let _ = probe_official_relay_rtts(&c_bg, &tok_bg).await;
    });
    Vec::new()
}

///Caches a ranked list of verified Official Relay certificates for fast zero-RTT failover.
#[cfg(feature = "cloud")]
pub fn cache_standby_official_relay_candidates(base_url: &str, certs: Vec<OfficialRelayNodeCert>) {
    if certs.is_empty() {
        return;
    }
    let clean_base = base_url.trim().trim_end_matches('/').to_owned();
    crate::spawn_detached("kuku-standby-relay-warm", async move {
        warmup_nearest_official_relay_nodes(&clean_base, certs).await;
    });
}

/// Probes all verified Official Relay nodes in parallel (450ms budget, 120s cache) using both
/// stateless 0-RTT `UDP_PKT_EDGE_ECHO_REQ` (real UDP media path RTT + NAT discovery) and HTTP
/// `/healthz` fallback so `KuKu Cloud` assigns the genuinely fastest media edge node.
#[cfg(feature = "cloud")]
pub async fn probe_official_relay_rtts(
    cloud: &CloudClient,
    access_token: &str,
) -> Vec<RelayNodeRttProbe> {
    Box::pin(probe_official_relay_rtts_unboxed(cloud, access_token)).await
}

#[cfg(feature = "cloud")]
async fn probe_official_relay_rtts_unboxed(
    cloud: &CloudClient,
    access_token: &str,
) -> Vec<RelayNodeRttProbe> {
    let cache = RELAY_RTT_TABLE_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((ref base, ref list, ts)) = *guard
            && base == &cloud.base_url && ts.elapsed() < Duration::from_secs(120) {
                return list.clone();
            }
    let certs = match cached_official_relay_certs(&cloud.base_url, Duration::from_secs(300)) {
        Some(cached) => cached,
        None => {
            let Ok((_auth, fetched)) = cloud.list_official_relay_nodes(access_token).await else {
                return Vec::new();
            };
            fetched
        }
    };
    if certs.is_empty() {
        if let Ok(mut guard) = cache.write() {
            *guard = Some((cloud.base_url.clone(), Vec::new(), Instant::now()));
        }
        return Vec::new();
    }
    let ws_urls: Vec<String> = certs.iter().map(|c| c.ws_url.clone()).collect();
    let udp_echo_fut =
        crate::preflight::probe_multi_edge_udp_and_nat(&ws_urls, Duration::from_millis(140));
    let mut probes = tokio::task::JoinSet::new();
    for cert in certs.clone() {
        probes.spawn(async move {
            let rtt = measure_relay_rtt_ms(&cert.ws_url).await?;
            Some(RelayNodeRttProbe {
                node_id: cert.node_id,
                rtt_ms: rtt,
            })
        });
    }
    let (udp_rtts, _nat_kind) = udp_echo_fut.await;
    let mut out = Vec::new();
    for (url, urtt) in udp_rtts {
        if let Some(c) = certs.iter().find(|c| c.ws_url == url) {
            out.push(RelayNodeRttProbe {
                node_id: c.node_id.clone(),
                rtt_ms: urtt,
            });
        }
    }
    let deadline = tokio::time::Instant::now() + Duration::from_millis(320);
    loop {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            res = probes.join_next() => {
                let Some(res) = res else { break; };
                if let Ok(Some(probe)) = res {
                    if let Some(existing) = out.iter_mut().find(|p| p.node_id == probe.node_id) {
                        existing.rtt_ms = existing.rtt_ms.min(probe.rtt_ms);
                    } else {
                        out.push(probe);
                    }
                }
            }
        }
    }
    probes.abort_all();
    out.sort_by_key(|p| p.rtt_ms);
    if !out.is_empty()
        && let Ok(mut guard) = cache.write() {
            *guard = Some((cloud.base_url.clone(), out.clone(), Instant::now()));
        }
    sync_cached_official_relay_stun_endpoints(&cloud.base_url);
    out
}

/// Fast cold-start Official Relay RTT probe (`<= 280ms` total budget, exits immediately once `>= 2`
/// sub-45ms regional edge nodes reply) so even the very first session routes to the nearest node.
#[cfg(feature = "cloud")]
async fn probe_official_relay_rtts_fast(
    cloud: &CloudClient,
    access_token: &str,
) -> Vec<RelayNodeRttProbe> {
    Box::pin(probe_official_relay_rtts_fast_unboxed(cloud, access_token)).await
}

#[cfg(feature = "cloud")]
async fn probe_official_relay_rtts_fast_unboxed(
    cloud: &CloudClient,
    access_token: &str,
) -> Vec<RelayNodeRttProbe> {
    let cache = RELAY_RTT_TABLE_CACHE.get_or_init(|| RwLock::new(None));
    if let Ok(guard) = cache.read()
        && let Some((ref base, ref list, ts)) = *guard
            && base == &cloud.base_url && !list.is_empty() && ts.elapsed() < Duration::from_secs(180) {
                return list.clone();
            }
    let certs = match cached_official_relay_certs(&cloud.base_url, Duration::from_secs(300)) {
        Some(cached) => cached,
        None => {
            let Ok(Ok((_auth, fetched))) = tokio::time::timeout(
                Duration::from_millis(1400),
                cloud.list_official_relay_nodes(access_token),
            )
            .await
            else {
                return Vec::new();
            };
            fetched
        }
    };
    if certs.is_empty() {
        return Vec::new();
    }
    let ws_urls: Vec<String> = certs.iter().map(|c| c.ws_url.clone()).collect();
    let udp_echo_fut =
        crate::preflight::probe_multi_edge_udp_and_nat(&ws_urls, Duration::from_millis(85));
    let mut probes = tokio::task::JoinSet::new();
    for cert in certs.clone() {
        probes.spawn(async move {
            let rtt = measure_relay_rtt_ms(&cert.ws_url).await?;
            Some(RelayNodeRttProbe {
                node_id: cert.node_id,
                rtt_ms: rtt,
            })
        });
    }
    let (udp_rtts, _nat_kind) = udp_echo_fut.await;
    let mut out = Vec::new();
    for (url, urtt) in udp_rtts {
        if let Some(c) = certs.iter().find(|c| c.ws_url == url) {
            out.push(RelayNodeRttProbe {
                node_id: c.node_id.clone(),
                rtt_ms: urtt,
            });
        }
    }
    let mut fast_domestic_grace: Option<tokio::time::Instant> =
        if out.iter().any(|p| p.rtt_ms <= 55) {
            Some(tokio::time::Instant::now() + Duration::from_millis(45))
        } else {
            None
        };
    let hard_deadline = tokio::time::Instant::now() + Duration::from_millis(240);
    loop {
        let cur_deadline = fast_domestic_grace.unwrap_or(hard_deadline).min(hard_deadline);
        tokio::select! {
            _ = tokio::time::sleep_until(cur_deadline) => break,
            res = probes.join_next() => {
                let Some(res) = res else { break; };
                if let Ok(Some(probe)) = res {
                    let is_fast = probe.rtt_ms <= 55;
                    if let Some(existing) = out.iter_mut().find(|p| p.node_id == probe.node_id) {
                        existing.rtt_ms = existing.rtt_ms.min(probe.rtt_ms);
                    } else {
                        out.push(probe);
                    }
                    if out.len() >= certs.len() {
                        break;
                    }
                    if is_fast && fast_domestic_grace.is_none() {
                        fast_domestic_grace =
                            Some(tokio::time::Instant::now() + Duration::from_millis(45));
                    }
                }
            }
        }
    }
    probes.abort_all();
    out.sort_by_key(|p| p.rtt_ms);
    if !out.is_empty()
        && let Ok(mut guard) = cache.write() {
            *guard = Some((cloud.base_url.clone(), out.clone(), Instant::now()));
        }
    sync_cached_official_relay_stun_endpoints(&cloud.base_url);
    out
}

/// Connects to a target `MeshNodeSummary` using strict same-account isolation & Direct-P2P priority:
/// 0. Rejects cross-account targets (`self_user_id != Some(node.user_id)`).
/// 1. Starts known `lan_addrs`/`wan_addrs` TCP dials IMMEDIATELY at t=0ms while concurrently querying
///    WAN punch-hole candidates -> `TransportPathKind::DirectP2p` (`0 B` relay).
/// 2. After a brief P2P head-start (or immediately if direct dials fail fast), races Relay
///    (Self-Hosted `kuku-relay` or nearest Official Relay) concurrently with any remaining P2P probes.
///
/// Silently probes ONLY Direct P2P paths (same-subnet physical-NIC LAN, UDP LAN beacon, Global IPv6,
/// CGNAT/SD-WAN, and STUN/TCP WAN hole-punching) WITHOUT touching any Relay servers.
/// Used to silently upgrade live Relay sessions to zero-cost Direct P2P / LAN whenever a direct route opens!
#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
pub async fn probe_direct_p2p_only(
    cloud: Option<&CloudClient>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    probe_direct_p2p_only_with_self_hosted(
        cloud,
        access_token,
        self_user_id,
        self_device_id,
        self_device_name,
        self_os,
        node,
        security_pin,
        None,
    )
    .await
}

#[inline]
fn direct_p2p_probe_block_reason(
    route_mode: crate::p2p_config::ConnectionRouteMode,
    force_relay_only: bool,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
) -> Option<&'static str> {
    if route_mode == crate::p2p_config::ConnectionRouteMode::ForceRelay || force_relay_only {
        return Some("route mode forces relay");
    }
    if preferred_self_hosted.is_some_and(|sh| {
        sh.connection_mode
            .as_deref()
            .is_some_and(|m| m.trim().eq_ignore_ascii_case("relay_only"))
    }) {
        return Some("self-hosted node enforces relay_only mode");
    }
    None
}

/// Silently probes ONLY Direct P2P paths (`LAN`, `IPv6`, `CGNAT`, and `STUN` + Cloud OR Self-Hosted
/// `kuku-relay` `/v1/self-hosted/punch` NAT hole-punching) WITHOUT opening any Relay session.
#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
pub async fn probe_direct_p2p_only_with_self_hosted(
    cloud: Option<&CloudClient>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    let cloud_c = cloud.cloned();
    let tok_c = access_token.map(str::to_owned);
    let uid_c = self_user_id.map(str::to_owned);
    let did_c = self_device_id.to_owned();
    let dname_c = self_device_name.to_owned();
    let os_c = self_os.to_owned();
    let node_c = node.clone();
    let skip_sh_for_mobile = cloud_c.is_some()
        && tok_c.as_deref().is_some_and(|s| !s.trim().is_empty())
        && is_mobile_mesh_target(&node_c);
    let sh_c = if skip_sh_for_mobile {
        None
    } else {
        preferred_self_hosted.cloned()
    };

    Box::pin(async move {
        if let Some(reason) = direct_p2p_probe_block_reason(
            crate::p2p_config::active_connection_route_mode(),
            crate::net_profile::active_network_profile().force_relay_only,
            sh_c.as_ref(),
        ) {
            return Err(reason.to_owned());
        }
        let res = tokio::time::timeout(
            Duration::from_millis(5200),
            smart_connect_mesh_node_internal(
                cloud_c.as_ref(),
                tok_c.as_deref(),
                uid_c.as_deref(),
                &did_c,
                &dname_c,
                &os_c,
                &node_c,
                security_pin,
                sh_c.as_ref(),
                None,
                true,
                false,
                None,
                None,
            ),
        )
        .await
        .map_err(|_| "direct P2P probe timed out".to_owned())??;
        maybe_spawn_p2p_session_telemetry(
            cloud_c.as_ref(),
            tok_c.as_deref(),
            &did_c,
            &dname_c,
            &os_c,
            &node_c.device_id,
            &res.0,
            res.1,
        );
        Ok(res.0)
    })
    .await
}

/// Probes ONLY direct LAN / allowed-overlay paths for `lan_only_mode = true` without cloud signaling,
/// without touching any relay, and without being blocked by a user's global WAN `ForceRelay` setting.
#[allow(clippy::too_many_arguments)]
pub async fn probe_lan_only_direct_mesh_node(
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    let uid_c = self_user_id.map(str::to_owned);
    let did_c = self_device_id.to_owned();
    let dname_c = self_device_name.to_owned();
    let os_c = self_os.to_owned();
    let node_c = node.clone();

    Box::pin(async move {
        let res = tokio::time::timeout(
            Duration::from_millis(5200),
            smart_connect_mesh_node_internal(
                None,
                None,
                uid_c.as_deref(),
                &did_c,
                &dname_c,
                &os_c,
                &node_c,
                security_pin,
                None,
                None,
                true,
                false,
                Some(crate::p2p_config::ConnectionRouteMode::P2pFirst),
                None,
            ),
        )
        .await
        .map_err(|_| "LAN-only direct probe timed out".to_owned())??;
        Ok(res.0)
    })
    .await
}

/// Evaluates whether silently cutting over an active relay session (`prev_kind`) to a newly probed
/// Direct P2P path should be accepted based on measured RTTs.
///
/// - When already on a user's `SelfHostedRelay`, rejects cutover if Direct P2P RTT is noticeably
///   worse than the relay RTT (`direct_rtt > max(relay_rtt * 1.15, relay_rtt + 15ms)`).
/// - When on `OfficialRelay`, rejects cutover only if Direct P2P RTT is clearly degraded
///   (`direct_rtt > max(relay_rtt * 1.50, relay_rtt + 60ms)`).
/// - If either RTT is missing (`None` or `0`), allows cutover.
pub fn should_accept_silent_p2p_upgrade(
    prev_kind: TransportPathKind,
    relay_rtt_ms: Option<u32>,
    direct_rtt_ms: Option<u32>,
) -> bool {
    let (Some(relay_rtt), Some(direct_rtt)) = (relay_rtt_ms, direct_rtt_ms) else {
        return true;
    };
    if relay_rtt == 0 || direct_rtt == 0 {
        return true;
    }
    match prev_kind {
        TransportPathKind::SelfHostedRelay => {
            let max_acceptable =
                (relay_rtt.saturating_mul(115) / 100).max(relay_rtt.saturating_add(15));
            direct_rtt <= max_acceptable
        }
        TransportPathKind::OfficialRelay => {
            let max_acceptable =
                (relay_rtt.saturating_mul(150) / 100).max(relay_rtt.saturating_add(60));
            direct_rtt <= max_acceptable
        }
        TransportPathKind::DirectP2p => true,
    }
}

/// Matches an active `/v1/self-relay` session URL back to its configured [`SelfHostedRelayNode::id`]
/// so silent-upgrade checks honor that exact node's `connection_mode` (`relay_only` vs `p2p_first`).
pub fn match_self_hosted_relay_id_by_addr(
    relays: &[SelfHostedRelayNode],
    standby: Option<&SelfHostedRelayNode>,
    session_addr: &str,
) -> Option<String> {
    let norm_addr = session_addr.trim().to_ascii_lowercase();
    if norm_addr.is_empty() {
        return None;
    }
    let matches_node = |node: &SelfHostedRelayNode| -> bool {
        let norm_ws = node.ws_url.trim().trim_end_matches('/').to_ascii_lowercase();
        if norm_ws.is_empty() {
            return false;
        }
        if let Some(rest) = norm_addr.strip_prefix(&norm_ws) {
            rest.is_empty() || rest.starts_with('/') || rest.starts_with('?')
        } else {
            false
        }
    };
    relays
        .iter()
        .chain(standby)
        .find(|n| matches_node(n))
        .map(|n| n.id.clone())
}

/// Connects to a target peer over LAN, Direct P2P, or a self-hosted `kuku-relay` without any
/// KuKu Cloud account or `CloudClient`.
#[allow(clippy::too_many_arguments)]
pub async fn smart_connect_local_peer(
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    route_mode_override: Option<crate::p2p_config::ConnectionRouteMode>,
    relay_transport_override: Option<crate::p2p_config::RelayTransportMode>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    smart_connect_mesh_node_internal(
        None,
        None,
        self_user_id,
        self_device_id,
        self_device_name,
        self_os,
        node,
        security_pin,
        preferred_self_hosted,
        None,
        false,
        false,
        route_mode_override,
        relay_transport_override,
    )
    .await
}

/// Probes ONLY direct LAN / P2P / self-hosted-hole-punch paths without any `CloudClient`.
#[allow(clippy::too_many_arguments)]
pub async fn probe_direct_p2p_local(
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
) -> Result<Arc<crate::client::KrpRemoteClient>, String> {
    let uid_c = self_user_id.map(str::to_owned);
    let did_c = self_device_id.to_owned();
    let dname_c = self_device_name.to_owned();
    let os_c = self_os.to_owned();
    let node_c = node.clone();
    let sh_c = preferred_self_hosted.cloned();

    Box::pin(async move {
        if let Some(reason) = direct_p2p_probe_block_reason(
            crate::p2p_config::active_connection_route_mode(),
            crate::net_profile::active_network_profile().force_relay_only,
            sh_c.as_ref(),
        ) {
            return Err(reason.to_owned());
        }
        let res = tokio::time::timeout(
            Duration::from_millis(5200),
            smart_connect_mesh_node_internal(
                None,
                None,
                uid_c.as_deref(),
                &did_c,
                &dname_c,
                &os_c,
                &node_c,
                security_pin,
                sh_c.as_ref(),
                None,
                true,
                false,
                None,
                None,
            ),
        )
        .await
        .map_err(|_| "direct P2P probe timed out".to_owned())??;
        Ok(res.0)
    })
    .await
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
pub async fn smart_connect_mesh_node(
    cloud: Option<&CloudClient>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    preferred_official_node_id: Option<&str>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    smart_connect_mesh_node_with_fallback_consent(
        cloud,
        access_token,
        self_user_id,
        self_device_id,
        self_device_name,
        self_os,
        node,
        security_pin,
        preferred_self_hosted,
        preferred_official_node_id,
        false,
    )
    .await
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
pub async fn smart_connect_mesh_node_with_fallback_consent(
    cloud: Option<&CloudClient>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    preferred_official_node_id: Option<&str>,
    allow_official_relay_fallback: bool,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    smart_connect_mesh_node_with_options(
        cloud,
        access_token,
        self_user_id,
        self_device_id,
        self_device_name,
        self_os,
        node,
        security_pin,
        preferred_self_hosted,
        preferred_official_node_id,
        allow_official_relay_fallback,
        None,
        None,
    )
    .await
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
pub async fn smart_connect_mesh_node_with_options(
    cloud: Option<&CloudClient>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    preferred_official_node_id: Option<&str>,
    allow_official_relay_fallback: bool,
    route_mode_override: Option<crate::p2p_config::ConnectionRouteMode>,
    relay_transport_override: Option<crate::p2p_config::RelayTransportMode>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    let res = smart_connect_mesh_node_internal(
        cloud,
        access_token,
        self_user_id,
        self_device_id,
        self_device_name,
        self_os,
        node,
        security_pin,
        preferred_self_hosted,
        preferred_official_node_id,
        false,
        allow_official_relay_fallback,
        route_mode_override,
        relay_transport_override,
    )
    .await?;
    maybe_spawn_p2p_session_telemetry(
        cloud,
        access_token,
        self_device_id,
        self_device_name,
        self_os,
        &node.device_id,
        &res.0,
        res.1,
    );
    Ok(res)
}

/// Fire-and-forget connection duration reporter for Direct P2P (`LAN` / `IPv6` / `WAN P2P`) sessions
/// so the user's Control Center Usage Logs (`/console/logs`) accurately displays P2P session start/end/duration.
/// Contains ZERO billing or quota logic.
#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
fn maybe_spawn_p2p_session_telemetry(
    cloud: Option<&CloudClient>,
    access_token: Option<&str>,
    controller_device_id: &str,
    controller_device_name: &str,
    controller_os: &str,
    target_device_id: &str,
    client: &Arc<crate::client::KrpRemoteClient>,
    kind: TransportPathKind,
) {
    if kind != TransportPathKind::DirectP2p {
        return;
    }
    let (Some(c), Some(tok)) = (
        cloud.cloned(),
        access_token.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned),
    ) else {
        return;
    };
    let ctrl_id = controller_device_id.trim().to_owned();
    let ctrl_name = controller_device_name.trim().to_owned();
    let ctrl_os = controller_os.trim().to_owned();
    let target_id = target_device_id.trim().to_owned();
    let addr = client.active_addr();
    let peer_kind = if crate::discovery::is_endpoint_on_local_lan(&addr, client.active_via_relay()) {
        "lan"
    } else if addr.starts_with('[') {
        "ipv6"
    } else if addr
        .strip_prefix("udp://")
        .unwrap_or(addr.as_str())
        .parse::<std::net::SocketAddr>()
        .ok()
        .is_some_and(|sa| match sa.ip() {
            std::net::IpAddr::V4(v4) => crate::discovery::is_cgnat_or_sdwan_ipv4(v4),
            std::net::IpAddr::V6(_) => false,
        })
    {
        "sdwan"
    } else {
        "wan_p2p"
    };

    let sid = format!("p2p-{}", uuid::Uuid::new_v4());
    let mut dead_rx = client.subscribe_disconnect();
    let started = Instant::now();
    tokio::spawn(async move {
        let send_ev = |ev: &'static str, dur_secs: u64| {
            let base = c.base_url.clone();
            let hc = c.http.clone();
            let t = tok.clone();
            let s = sid.clone();
            let cid = ctrl_id.clone();
            let cname = ctrl_name.clone();
            let cos = ctrl_os.clone();
            let tid = target_id.clone();
            async move {
                let _ = hc
                    .post(format!("{base}/v1/mesh/session-log"))
                    .bearer_auth(t)
                    .json(&serde_json::json!({
                        "sessionId": s,
                        "controllerDeviceId": cid,
                        "controllerDeviceName": cname,
                        "controllerOs": cos,
                        "targetDeviceId": tid,
                        "peerKind": peer_kind,
                        "event": ev,
                        "durationSecs": dur_secs,
                    }))
                    .send()
                    .await;
            }
        };
        send_ev("start", 0).await;
        let mut hb = tokio::time::interval(Duration::from_secs(30));
        hb.tick().await;
        loop {
            tokio::select! {
                _ = hb.tick() => {
                    if *dead_rx.borrow() {
                        break;
                    }
                    send_ev("heartbeat", started.elapsed().as_secs()).await;
                }
                changed = dead_rx.changed() => {
                    if changed.is_err() || *dead_rx.borrow() {
                        break;
                    }
                }
            }
        }
        send_ev("end", started.elapsed().as_secs()).await;
    });
}

#[allow(clippy::too_many_arguments)]
async fn smart_connect_mesh_node_internal(
    cloud: OptCloudClient<'_>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    preferred_official_node_id: Option<&str>,
    direct_only: bool,
    allow_official_relay_fallback: bool,
    route_mode_override: Option<crate::p2p_config::ConnectionRouteMode>,
    relay_transport_override: Option<crate::p2p_config::RelayTransportMode>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    // Heap-box the dual-stack Direct-P2P + STUN hole-punch + Relay race state machine so
    // Tauri IPC commands (especially on Android's 1 MiB WebView IPC thread) stay tiny on stack.
    Box::pin(async move {
        let attempt_id = crate::client::current_connect_attempt_id().unwrap_or_else(|| {
            format!("att_{}", &uuid::Uuid::new_v4().simple().to_string()[..16])
        });
        let prior_pinned_pk = crate::e2ee::get_global_pinned_host_key(&node.device_id);
        let (client, kind) = crate::client::with_relay_transport_override(
            relay_transport_override,
            crate::client::with_connect_attempt_id(
                attempt_id,
                with_expected_target_host_id(
                    node.device_id.clone(),
                    smart_connect_mesh_node_internal_unboxed(
                        cloud,
                        access_token,
                        self_user_id,
                        self_device_id,
                        self_device_name,
                        self_os,
                        node,
                        security_pin,
                        preferred_self_hosted,
                        preferred_official_node_id,
                        direct_only,
                        allow_official_relay_fallback,
                        route_mode_override,
                    ),
                ),
            ),
        )
        .await?;
        let req_hid = node.device_id.trim();
        if !req_hid.is_empty() && client.host_id != req_hid {
            if prior_pinned_pk.is_none() {
                crate::e2ee::remove_global_pinned_host_key(&client.host_id);
            }
            client.disconnect();
            return Err(format!(
                "HOST_IDENTITY_MISMATCH: 目标设备标识不匹配（期望 {req_hid}，实际 {}），已自动阻断可疑重定向连接",
                client.host_id
            ));
        }
        if prior_pinned_pk.is_none()
            && let Some(expected_pk) = node
                .public_key_hex
                .as_deref()
                .map(str::trim)
                .filter(|s| s.len() == 64)
        {
            let actual_pk = client.host_identity_pubkey_hex.as_deref().unwrap_or("");
            if let Err(err) = crate::e2ee::verify_or_pin_global_host_key(
                &client.host_id,
                actual_pk,
                Some(expected_pk),
            ) {
                crate::e2ee::remove_global_pinned_host_key(&client.host_id);
                client.disconnect();
                return Err(err);
            }
        }
        Ok((client, kind))
    })
    .await
}

pub fn is_terminal_host_auth_error(err: &str) -> bool {
    err.contains("pin_or_token_required")
        || err.contains("invalid_pin_or_token")
        || err.contains("remote_control_disabled")
        || err.contains("target_hosting_disabled")
        || err.contains("RELAY_QUOTA_EXCEEDED")
        || err.contains("manual_rejected")
        || err.contains("circular_control_forbidden")
        || err.contains("connection_cancelled")
        || err.contains("unauthorized")
        || err.contains("auth_required")
        || err.contains("rate_limited")
        || err.contains("HOST_IDENTITY_MISMATCH")
        || err.contains("cross-account")
        || err.contains("cross_account")
        || err.contains("安全码")
        || err.contains("安全密码")
        || err.contains("连接密码")
        || err.contains("安全令牌")
        || err.contains("动态口令")
        || err.contains("防爆破")
        || err.contains("保护锁定")
        || err.contains("被控端已拒绝")
        || err.contains("拒绝远控连接")
        || err.contains("超时未确认")
}

/// RAII drop guard around [`crate::client::KrpProbeStage`] ensuring that ANY losing, cancelled,
/// or timed-out `JoinSet` probe task immediately calls `stage.abort()` (`disconnect()` / close),
/// leaving **0 lingering half-open sockets or zombie background reader tasks** on the host!
struct ProbeStageAbortGuard(Option<crate::client::KrpProbeStage>);

impl ProbeStageAbortGuard {
    fn new(stage: crate::client::KrpProbeStage) -> Self {
        Self(Some(stage))
    }

    fn host_id(&self) -> &str {
        self.0.as_ref().map_or("", |s| s.host_id())
    }

    fn handshake_rtt_ms(&self) -> u32 {
        self.0.as_ref().map_or(0, |s| s.handshake_rtt_ms())
    }

    fn transport_proto(&self) -> &'static str {
        if self
            .0
            .as_ref()
            .is_some_and(|s| s.is_udp_control_transport())
        {
            "udp"
        } else {
            "tcp"
        }
    }

    fn set_peer_locality(&self, locality: PeerLanLocality) {
        if let Some(stage) = self.0.as_ref() {
            match locality {
                PeerLanLocality::DifferentWan => stage.set_peer_different_wan(true),
                PeerLanLocality::SameLan => stage.set_peer_same_wan(true),
                PeerLanLocality::OverlayMesh | PeerLanLocality::RemoteWan => {}
            }
        }
    }

    fn direct_network(&self) -> Option<crate::client::DirectNetwork> {
        self.0.as_ref().and_then(|s| s.direct_network())
    }

    fn peer_ip_family(&self) -> &'static str {
        self.0.as_ref().map_or("unknown", |s| s.peer_ip_family())
    }

    fn is_via_local_tun(&self) -> bool {
        self.0.as_ref().is_some_and(|s| s.is_via_local_tun())
    }

    fn take(mut self) -> crate::client::KrpProbeStage {
        self.0.take().expect("probe stage guard already taken")
    }
}

impl Drop for ProbeStageAbortGuard {
    fn drop(&mut self) {
        if let Some(stage) = self.0.take() {
            stage.abort();
        }
    }
}

/// Topological locality relationship between the local controller and a target mesh peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PeerLanLocality {
    /// Genuine same physical/local LAN (loopback, matching public WAN IPv4 `/24`, shared global
    /// IPv6 `/64` prefix, or matching RFC1918 `/24` when public WAN IPv4 is not yet known).
    SameLan,
    /// Shared virtual overlay network (`100.64.0.0/10` RFC 6598 CGNAT mesh or `fd00::/8` ULA mesh),
    /// even when physical ISP public WAN IPv4 endpoints sit in different cities.
    OverlayMesh,
    /// Both peers advertise routable public WAN IPv4s in completely different `/24` blocks and
    /// share no virtual overlay -> any RFC1918 `/24` overlap (e.g. two separate `192.168.1.0/24`
    /// home routers in different cities) is a false-positive LAN collision!
    DifferentWan,
    /// Remote peer with no matching LAN subnet and no shared overlay.
    RemoteWan,
}

fn parse_endpoint_ip(raw: &str) -> Option<std::net::IpAddr> {
    let trimmed = raw.trim().strip_prefix("udp://").unwrap_or(raw.trim());
    if let Ok(sa) = trimmed.parse::<std::net::SocketAddr>() {
        Some(sa.ip())
    } else {
        trimmed.parse::<std::net::IpAddr>().ok()
    }
}

/// Classifies whether `peer` is genuinely on the same physical LAN, reachable over a shared
/// virtual overlay (`100.64.0.0/10` / `fd00::/8`), or behind a completely different public WAN.
pub(crate) fn classify_peer_lan_locality(
    my_local_addrs: &[String],
    my_public_wan_v4s: &[std::net::Ipv4Addr],
    peer_lan_addrs: &[String],
    peer_wan_addrs: &[String],
) -> PeerLanLocality {
    classify_peer_lan_locality_with_tun_state(
        my_local_addrs,
        my_public_wan_v4s,
        peer_lan_addrs,
        peer_wan_addrs,
        crate::discovery::is_any_tun_adapter_active(),
    )
}

fn is_virtual_nic_only_rfc1918(v4: std::net::Ipv4Addr) -> bool {
    v4.is_private()
        && crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some()
        && crate::discovery::find_local_physical_lan_bind_v4(v4).is_none()
}

fn direct_candidate_priority_v4(
    v4: std::net::Ipv4Addr,
    is_udp_cand: bool,
    is_virt_only: bool,
    has_phys_bind: bool,
    my_lan_prefixes: &HashSet<[u8; 3]>,
) -> u8 {
    if v4.is_loopback() {
        return 0u8;
    }
    if is_virt_only {
        return 3u8;
    }
    if crate::ws::is_private_lan_ip(&std::net::IpAddr::V4(v4))
        && (has_phys_bind
            || my_lan_prefixes.contains(&[v4.octets()[0], v4.octets()[1], v4.octets()[2]]))
    {
        return 0u8;
    }
    if has_matching_routed_campus_rfc1918(v4, my_lan_prefixes) {
        return 2u8;
    }
    if crate::discovery::is_cgnat_or_sdwan_ipv4(v4) {
        return 3u8;
    }
    if !crate::ws::is_private_lan_ip(&std::net::IpAddr::V4(v4)) {
        return if is_udp_cand { 4u8 } else { 5u8 };
    }
    6u8
}

#[inline]
fn is_easytier_default_overlay_v4(v4: std::net::Ipv4Addr) -> bool {
    let o = v4.octets();
    o[0] == 10
        && o[1] == 126
        && crate::discovery::find_local_physical_lan_bind_v4(v4).is_none()
}

fn classify_peer_lan_locality_with_tun_state(
    my_local_addrs: &[String],
    my_public_wan_v4s: &[std::net::Ipv4Addr],
    peer_lan_addrs: &[String],
    peer_wan_addrs: &[String],
    tun_active: bool,
) -> PeerLanLocality {
    let mut my_rfc1918_24: HashSet<[u8; 3]> = HashSet::new();
    let mut my_campus_classes: HashSet<u8> = HashSet::new();
    let mut my_has_cgnat_overlay = false;
    let mut my_has_overlay_ula_fd7a = false;
    let mut my_ula_48: HashSet<[u16; 3]> = HashSet::new();
    let mut my_global_v6_64: HashSet<u64> = HashSet::new();
    let mut my_wan_v4s: Vec<std::net::Ipv4Addr> = my_public_wan_v4s
        .iter()
        .copied()
        .filter(|&ip| crate::portmap::is_routable_wan_ipv4(ip))
        .collect();

    let my_local_172_19_prefixes: Vec<[u8; 3]> = my_local_addrs
        .iter()
        .filter_map(|raw| match parse_endpoint_ip(raw)? {
            std::net::IpAddr::V4(v4)
                if crate::discovery::is_clash_or_singbox_tun_ipv4(v4)
                    && !crate::discovery::is_local_tun_owned_172_19_ipv4(v4) =>
            {
                let o = v4.octets();
                Some([o[0], o[1], o[2]])
            }
            _ => None,
        })
        .collect();

    for raw in my_local_addrs {
        let Some(ip) = parse_endpoint_ip(raw) else {
            continue;
        };
        match ip {
            std::net::IpAddr::V4(v4) => {
                let o = v4.octets();
                let is_radmin_virtual = o[0] == 26
                    && (crate::discovery::is_virtual_nic_owned_radmin_ipv4(v4)
                        || !my_public_wan_v4s.contains(&v4));
                let is_virt_only_rfc1918 =
                    is_virtual_nic_only_rfc1918(v4) || is_easytier_default_overlay_v4(v4);
                if crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                    || is_radmin_virtual
                    || is_virt_only_rfc1918
                {
                    my_has_cgnat_overlay = true;
                } else if v4.is_private()
                    && !crate::discovery::is_clash_tun_ipv4_for_local_prefixes(
                        v4,
                        tun_active,
                        &my_local_172_19_prefixes,
                    )
                {
                    my_rfc1918_24.insert([o[0], o[1], o[2]]);
                    if let Some(c) = crate::discovery::rfc1918_campus_class_id(v4) {
                        my_campus_classes.insert(c);
                    }
                } else if crate::portmap::is_routable_wan_ipv4(v4) && !my_wan_v4s.contains(&v4) {
                    my_wan_v4s.push(v4);
                }
            }
            std::net::IpAddr::V6(v6) => {
                if crate::discovery::is_overlay_ula_ipv6(v6) {
                    let s = v6.segments();
                    if s[0] == 0xfd7a && s[1] == 0x115c {
                        my_has_overlay_ula_fd7a = true;
                    }
                    my_ula_48.insert([s[0], s[1], s[2]]);
                } else if crate::discovery::is_usable_direct_ipv6(v6) {
                    let o = v6.octets();
                    let pfx = u64::from_be_bytes([o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7]]);
                    my_global_v6_64.insert(pfx);
                }
            }
        }
    }

    let mut peer_wan_v4s: Vec<std::net::Ipv4Addr> = Vec::new();
    let mut peer_has_rfc1918 = false;
    let mut has_same_rfc1918_24 = false;
    let mut has_same_campus_rfc1918 = false;
    let mut peer_has_cgnat_overlay = false;
    let mut peer_has_shared_ula = false;
    let mut peer_has_global_v6 = false;
    let mut has_same_global_v6_64 = false;

    for (from_peer_lan, raw) in peer_lan_addrs
        .iter()
        .map(|s| (true, s))
        .chain(peer_wan_addrs.iter().map(|s| (false, s)))
    {
        let Some(ip) = parse_endpoint_ip(raw) else {
            continue;
        };
        if ip.is_loopback() {
            return PeerLanLocality::SameLan;
        }
        match ip {
            std::net::IpAddr::V4(v4) => {
                let o = v4.octets();
                let is_radmin_virtual = o[0] == 26
                    && (from_peer_lan
                        || crate::discovery::is_virtual_nic_owned_radmin_ipv4(v4));
                let is_virt_only_rfc1918 =
                    is_virtual_nic_only_rfc1918(v4) || is_easytier_default_overlay_v4(v4);
                if crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                    || is_radmin_virtual
                    || is_virt_only_rfc1918
                {
                    peer_has_cgnat_overlay = true;
                } else if v4.is_private()
                    && !crate::discovery::is_clash_tun_ipv4_for_local_prefixes(
                        v4,
                        tun_active,
                        &my_local_172_19_prefixes,
                    )
                {
                    peer_has_rfc1918 = true;
                    if my_rfc1918_24.contains(&[o[0], o[1], o[2]]) {
                        has_same_rfc1918_24 = true;
                    } else if (crate::discovery::rfc1918_campus_class_id(v4)
                        .is_some_and(|c| my_campus_classes.contains(&c))
                        || (crate::discovery::is_clash_or_singbox_tun_ipv4(v4)
                            && !my_local_172_19_prefixes.is_empty()))
                        && crate::discovery::find_local_virtual_nic_bind_v4(v4).is_none()
                    {
                        has_same_campus_rfc1918 = true;
                    }
                } else if crate::portmap::is_routable_wan_ipv4(v4) && !peer_wan_v4s.contains(&v4) {
                    peer_wan_v4s.push(v4);
                }
            }
            std::net::IpAddr::V6(v6) => {
                if crate::discovery::is_overlay_ula_ipv6(v6) {
                    let s = v6.segments();
                    if (my_has_overlay_ula_fd7a && s[0] == 0xfd7a && s[1] == 0x115c)
                        || my_ula_48.contains(&[s[0], s[1], s[2]])
                    {
                        peer_has_shared_ula = true;
                    }
                } else if crate::discovery::is_usable_direct_ipv6(v6) {
                    peer_has_global_v6 = true;
                    let o = v6.octets();
                    let pfx = u64::from_be_bytes([o[0], o[1], o[2], o[3], o[4], o[5], o[6], o[7]]);
                    if my_global_v6_64.contains(&pfx) {
                        has_same_global_v6_64 = true;
                    }
                }
            }
        }
    }

    if has_same_global_v6_64 {
        return PeerLanLocality::SameLan;
    }

    let distinct_global_v6_64 =
        !my_global_v6_64.is_empty() && peer_has_global_v6 && !has_same_global_v6_64;
    let both_have_wan_v4 = !my_wan_v4s.is_empty() && !peer_wan_v4s.is_empty();
    // S12: Require exact `/32` public IPv4 equality (`m == p`) for generic home `192.168.x`
    // LAN classification so same-city carrier BRAS/CGNAT `/24` subscribers behind separate
    // routers never falsely classify as `SameLan`. Corporate multi-VLAN `10.x` campus pools
    // (`has_same_campus_rfc1918`) may still match within the same `/24` NAT pool (`S09`).
    let exact_matching_wan_v4 =
        both_have_wan_v4 && my_wan_v4s.iter().any(|m| peer_wan_v4s.contains(m));
    let same_24_wan_v4 = both_have_wan_v4
        && my_wan_v4s.iter().any(|m| {
            let mo = m.octets();
            peer_wan_v4s.iter().any(|p| {
                let po = p.octets();
                mo[0] == po[0] && mo[1] == po[1] && mo[2] == po[2]
            })
        });
    let matching_wan_v4 = exact_matching_wan_v4 || (same_24_wan_v4 && has_same_campus_rfc1918);
    let definitely_different_wan = both_have_wan_v4 && !matching_wan_v4;
    let shared_overlay =
        (my_has_cgnat_overlay && peer_has_cgnat_overlay) || peer_has_shared_ula;

    if matching_wan_v4 && peer_has_rfc1918 {
        return PeerLanLocality::SameLan;
    }
    if definitely_different_wan {
        return if shared_overlay {
            PeerLanLocality::OverlayMesh
        } else {
            PeerLanLocality::DifferentWan
        };
    }
    if distinct_global_v6_64
        && !matching_wan_v4
        && has_only_generic_physical_rfc1918_lan_overlap(my_local_addrs, peer_lan_addrs)
    {
        return if shared_overlay {
            PeerLanLocality::OverlayMesh
        } else {
            PeerLanLocality::DifferentWan
        };
    }
    if has_same_rfc1918_24 || (!both_have_wan_v4 && has_same_campus_rfc1918) {
        PeerLanLocality::SameLan
    } else if shared_overlay {
        PeerLanLocality::OverlayMesh
    } else {
        PeerLanLocality::RemoteWan
    }
}

/// S12: Gateway-hash-aware wrapper around [`classify_peer_lan_locality`].
/// When neither side has public IPv4 (`wan_v4` absent during STUN cold start or TUN) and the only
/// overlap is a generic home router subnet (`192.168.{0,1}.0/24`), differing `primary_lan_gw_hash32`
/// values prove the two hosts are behind different routers (`DifferentWan`, not `SameLan`).
#[allow(dead_code)]
pub(crate) fn classify_peer_lan_locality_with_gw_hashes(
    my_local_addrs: &[String],
    my_public_wan_v4s: &[std::net::Ipv4Addr],
    peer_lan_addrs: &[String],
    peer_wan_addrs: &[String],
    my_gw_hash32: Option<u32>,
    peer_gw_hash32: Option<u32>,
) -> PeerLanLocality {
    let base = classify_peer_lan_locality(
        my_local_addrs,
        my_public_wan_v4s,
        peer_lan_addrs,
        peer_wan_addrs,
    );
    if base == PeerLanLocality::SameLan
        && let (Some(mg), Some(pg)) = (my_gw_hash32.filter(|&h| h != 0), peer_gw_hash32.filter(|&h| h != 0))
        && mg != pg
        && my_public_wan_v4s.is_empty()
        && peer_wan_addrs.is_empty()
        && has_only_generic_physical_rfc1918_lan_overlap(my_local_addrs, peer_lan_addrs)
    {
        return PeerLanLocality::DifferentWan;
    }
    base
}

fn has_only_generic_physical_rfc1918_lan_overlap(
    my_local_addrs: &[String],
    peer_lan_addrs: &[String],
) -> bool {
    let mut saw_generic_overlap = false;
    for my_raw in my_local_addrs {
        let Some(std::net::IpAddr::V4(my_v4)) = parse_endpoint_ip(my_raw) else {
            continue;
        };
        if my_v4.is_loopback()
            || crate::discovery::is_cgnat_or_sdwan_ipv4(my_v4)
            || my_v4.octets()[0] == 26
            || is_virtual_nic_only_rfc1918(my_v4)
            || is_easytier_default_overlay_v4(my_v4)
        {
            continue;
        }
        for peer_raw in peer_lan_addrs {
            let Some(std::net::IpAddr::V4(peer_v4)) = parse_endpoint_ip(peer_raw) else {
                continue;
            };
            if peer_v4.is_loopback() {
                return false;
            }
            if crate::discovery::is_cgnat_or_sdwan_ipv4(peer_v4)
                || peer_v4.octets()[0] == 26
                || is_virtual_nic_only_rfc1918(peer_v4)
                || is_easytier_default_overlay_v4(peer_v4)
            {
                continue;
            }
            let ao = my_v4.octets();
            let bo = peer_v4.octets();
            let is_generic_home = (ao[0] == 192 && ao[1] == 168 && bo[0] == 192 && bo[1] == 168)
                || (ao[0] == 10 && ao[1] == 0 && bo[0] == 10 && bo[1] == 0 && ao[2] == bo[2])
                || (ao[0] == 172 && ao[1] == 16 && bo[0] == 172 && bo[1] == 16 && ao[2] == bo[2]);
            if is_generic_home {
                saw_generic_overlap = true;
            } else if my_v4.is_private() && peer_v4.is_private() && ao[..3] == bo[..3] {
                return false;
            }
        }
    }
    saw_generic_overlap
}

fn is_generic_rfc1918_home_subnet_overlap(a: std::net::Ipv4Addr, b: std::net::Ipv4Addr) -> bool {
    if crate::discovery::is_cgnat_or_sdwan_ipv4(a)
        || crate::discovery::is_cgnat_or_sdwan_ipv4(b)
    {
        return false;
    }
    let ao = a.octets();
    let bo = b.octets();
    (ao[0] == 192 && ao[1] == 168 && bo[0] == 192 && bo[1] == 168)
        || (ao[0] == 10 && bo[0] == 10 && ao[1] == bo[1] && ao[2] == bo[2])
        || (ao[0] == 172 && ao[1] == 16 && bo[0] == 172 && bo[1] == 16 && ao[2] == bo[2])
}

fn has_only_generic_rfc1918_lan_overlap(
    my_local_addrs: &[String],
    peer_lan_addrs: &[String],
) -> bool {
    let mut saw_generic_overlap = false;
    for my_raw in my_local_addrs {
        let Some(std::net::IpAddr::V4(my_v4)) = parse_endpoint_ip(my_raw) else {
            continue;
        };
        if my_v4.is_loopback() || is_virtual_nic_only_rfc1918(my_v4) {
            continue;
        }
        for peer_raw in peer_lan_addrs {
            let Some(std::net::IpAddr::V4(peer_v4)) = parse_endpoint_ip(peer_raw) else {
                continue;
            };
            if peer_v4.is_loopback() || is_virtual_nic_only_rfc1918(peer_v4) {
                return false;
            }
            if crate::discovery::is_cgnat_or_sdwan_ipv4(my_v4)
                && crate::discovery::is_cgnat_or_sdwan_ipv4(peer_v4)
            {
                return false;
            }
            if is_generic_rfc1918_home_subnet_overlap(my_v4, peer_v4) {
                saw_generic_overlap = true;
            } else if my_v4.is_private()
                && peer_v4.is_private()
                && !crate::discovery::is_cgnat_or_sdwan_ipv4(my_v4)
                && !crate::discovery::is_cgnat_or_sdwan_ipv4(peer_v4)
                && my_v4.octets()[..3] == peer_v4.octets()[..3]
            {
                return false;
            }
        }
    }
    saw_generic_overlap
}

#[allow(clippy::too_many_arguments)]
fn compute_initial_tier1_hold_ms(
    locality: PeerLanLocality,
    has_same_subnet_v4: bool,
    has_routed_campus_v4: bool,
    has_lan_only_direct: bool,
    lan_beacon_pending: bool,
    has_local_lan_nic: bool,
    generic_home_overlap_only: bool,
) -> u64 {
    if locality == PeerLanLocality::DifferentWan && generic_home_overlap_only {
        return 0;
    }
    if has_same_subnet_v4 && has_lan_only_direct {
        160
    } else if has_routed_campus_v4 && has_lan_only_direct {
        150
    } else if lan_beacon_pending && has_local_lan_nic && locality != PeerLanLocality::DifferentWan {
        110
    } else {
        0
    }
}

/// Returns genuine local physical-NIC public WAN IPv4 addresses discovered via direct UDP STUN or
/// router UPnP/NAT-PMP/PCP port mapping.
///
/// IMPORTANT: Never fall back to `CloudClient::cached_whoami_nonblocking()` here — `whoami` runs
/// over HTTPS and reflects userspace HTTP/TUN proxy exit IPs (e.g. Clash/Surge US/HK nodes), which
/// would misclassify two same-LAN devices as `PeerLanLocality::DifferentWan`!
fn collect_local_known_public_wan_ipv4s(_cloud: OptCloudClient<'_>) -> Vec<std::net::Ipv4Addr> {
    let mut out = Vec::with_capacity(4);
    let verified_phys_v4 = crate::preflight::cached_stun_public_ipv4()
        .or_else(crate::portmap::active_portmap_external_ipv4)
        .or_else(crate::udp_fast::cached_host_wan_ipv4);
    for cand in [
        crate::preflight::cached_stun_public_ipv4(),
        crate::portmap::active_portmap_external_ipv4(),
        crate::udp_fast::cached_host_wan_ipv4(),
    ]
    .into_iter()
    .flatten()
    {
        if !out.contains(&cand) {
            out.push(cand);
        }
    }
    let has_proxy_tun = crate::p2p::env::NetworkEnvManager::global()
        .current_snapshot()
        .has_forward_proxy_tun;
    if !has_proxy_tun
        && !has_system_http_proxy_env()
        && let Some(obs_v4) = cached_self_hosted_observed_public_ipv4()
        && !crate::p2p::stun_nat::is_observed_wan_ip_proxy_mirage(
            std::net::IpAddr::V4(obs_v4),
            verified_phys_v4.map(std::net::IpAddr::V4),
            has_proxy_tun,
        )
        && !out.contains(&obs_v4)
    {
        out.push(obs_v4);
    }
    out
}

fn has_system_http_proxy_env() -> bool {
    if crate::system_proxy::current_user_proxy_settings().mode
        == crate::system_proxy::NetworkProxyMode::Direct
    {
        return false;
    }
    if crate::system_proxy::has_active_os_http_proxy() {
        return true;
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    if crate::discovery::has_apple_cfnetwork_system_proxy() {
        return true;
    }
    false
}

async fn finish_probe_stage_for_mode(
    stage_guard: ProbeStageAbortGuard,
    kind: TransportPathKind,
    direct_only: bool,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    let stage = stage_guard.take();
    if direct_only && matches!(stage, crate::client::KrpProbeStage::AuthPending(_)) {
        stage.abort();
        return Err("pin_or_token_required: silent direct probe requires interactive auth".into());
    }
    let client = stage.finish().await?;
    Ok((client, kind))
}

fn is_routable_wan_or_overlay_punch_cand<S: AsRef<str>>(cand: S) -> bool {
    let raw = cand.as_ref().trim();
    let stripped = raw.strip_prefix("udp://").unwrap_or(raw);
    stripped
        .parse::<std::net::SocketAddr>()
        .ok()
        .is_some_and(|sa| match sa.ip() {
            std::net::IpAddr::V4(v4) => {
                crate::ws::is_public_unicast_ipv4(v4)
                    || crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
            }
            std::net::IpAddr::V6(v6) => {
                crate::discovery::is_global_unicast_ipv6(v6)
                    || (v6.segments()[0] == 0xfd7a && v6.segments()[1] == 0x115c)
            }
        })
}

#[inline]
fn has_matching_routed_campus_rfc1918(
    v4: std::net::Ipv4Addr,
    my_lan_prefixes: &HashSet<[u8; 3]>,
) -> bool {
    if crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
        || crate::ws::is_fake_tun_ipv4(std::net::IpAddr::V4(v4))
        || crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some()
    {
        return false;
    }
    if crate::discovery::is_clash_or_singbox_tun_ipv4(v4) {
        return !crate::discovery::is_local_tun_owned_172_19_ipv4(v4)
            && my_lan_prefixes
                .iter()
                .any(|pfx| pfx[0] == 172 && pfx[1] == 19);
    }
    let Some(peer_class) = crate::discovery::rfc1918_campus_class_id(v4) else {
        return false;
    };
    my_lan_prefixes.iter().any(|pfx| {
        let local_v4 = std::net::Ipv4Addr::new(pfx[0], pfx[1], pfx[2], 1);
        crate::discovery::rfc1918_campus_class_id(local_v4) == Some(peer_class)
    })
}

/// Records a freshly arrived `prflx` punched candidate in both `tried` and `spawned_prflx`.
/// Returns `true` on the first `prflx` arrival for this `udp://<ip>:<port>` even when an earlier
/// un-punched `t=0ms` `wan_direct` probe already inserted it into `tried`, so the winning
/// punched socket stashed in `PUNCHED_CLIENT_SOCKETS` is never dropped.
fn should_spawn_prflx_probe(
    tried: &mut HashSet<String>,
    spawned_prflx: &mut HashSet<String>,
    prflx_cand: &str,
) -> bool {
    tried.insert(prflx_cand.to_owned());
    spawned_prflx.insert(prflx_cand.to_owned())
}

/// Independent IPv4 and IPv6 `prflx` latch state for dual-stack UDP hole-punching.
///
/// Ensures an arriving IPv6 `prflx` packet never suppresses IPv4 Wave-0 punching,
/// `role1_birthday_guard`, `wave 0..2` IPv4 probes, or `ctrl_punch_udp` registration into
/// `VerifiedUdpPathStore` (and symmetrically that IPv4 `prflx` never blocks IPv6).
pub struct DualStackPrflxLatch {
    v4_tx: tokio::sync::watch::Sender<Option<std::net::SocketAddr>>,
    v4_rx: tokio::sync::watch::Receiver<Option<std::net::SocketAddr>>,
    v6_tx: tokio::sync::watch::Sender<Option<std::net::SocketAddr>>,
    v6_rx: tokio::sync::watch::Receiver<Option<std::net::SocketAddr>>,
}

impl Default for DualStackPrflxLatch {
    fn default() -> Self {
        Self::new()
    }
}

impl DualStackPrflxLatch {
    pub fn new() -> Self {
        let (v4_tx, v4_rx) = tokio::sync::watch::channel::<Option<std::net::SocketAddr>>(None);
        let (v6_tx, v6_rx) = tokio::sync::watch::channel::<Option<std::net::SocketAddr>>(None);
        Self {
            v4_tx,
            v4_rx,
            v6_tx,
            v6_rx,
        }
    }

    pub fn v4_sender(&self) -> tokio::sync::watch::Sender<Option<std::net::SocketAddr>> {
        self.v4_tx.clone()
    }

    pub fn v6_sender(&self) -> tokio::sync::watch::Sender<Option<std::net::SocketAddr>> {
        self.v6_tx.clone()
    }

    pub fn v4_receiver(&self) -> tokio::sync::watch::Receiver<Option<std::net::SocketAddr>> {
        self.v4_rx.clone()
    }

    pub fn v6_receiver(&self) -> tokio::sync::watch::Receiver<Option<std::net::SocketAddr>> {
        self.v6_rx.clone()
    }

    /// Latches `sa` exclusively into its own address-family slot without touching the other family.
    pub fn record(&self, sa: std::net::SocketAddr) -> bool {
        let tx = if sa.is_ipv4() {
            &self.v4_tx
        } else {
            &self.v6_tx
        };
        tx.send_if_modified(|cur| {
            if cur.is_none() {
                *cur = Some(sa);
                true
            } else {
                false
            }
        })
    }

    pub fn latched_v4(&self) -> Option<std::net::SocketAddr> {
        *self.v4_rx.borrow()
    }

    pub fn latched_v6(&self) -> Option<std::net::SocketAddr> {
        *self.v6_rx.borrow()
    }

    /// Returns `true` when an `extra` `udp://` candidate matches the IP of an already-latched
    /// `prflx` endpoint of the SAME address family, never suppressing the opposite family.
    pub fn should_skip_extra_udp_addr(
        latched_v4: Option<std::net::SocketAddr>,
        latched_v6: Option<std::net::SocketAddr>,
        cand: std::net::SocketAddr,
    ) -> bool {
        match cand.ip() {
            std::net::IpAddr::V4(v4) => {
                latched_v4.is_some_and(|p| p.ip() == std::net::IpAddr::V4(v4))
            }
            std::net::IpAddr::V6(v6) => {
                latched_v6.is_some_and(|p| p.ip() == std::net::IpAddr::V6(v6))
            }
        }
    }
}

fn compute_punch_stun_timeout(
    locality: PeerLanLocality,
    has_same_subnet_lan_punch: bool,
    stun_timeout_dur: Duration,
    tun_active: bool,
    direct_only: bool,
) -> Duration {
    if has_same_subnet_lan_punch {
        Duration::from_millis(100)
    } else if locality == PeerLanLocality::DifferentWan {
        let min_dur = if tun_active || direct_only {
            Duration::from_millis(320)
        } else {
            Duration::from_millis(260)
        };
        stun_timeout_dur.clamp(min_dur, Duration::from_millis(450))
    } else {
        stun_timeout_dur.clamp(Duration::from_millis(320), Duration::from_millis(500))
    }
}

fn should_allow_punch_extra_candidate(
    cand: &str,
    locality: PeerLanLocality,
    suppress_unrouted_rfc1918: bool,
    has_wan_cands: bool,
    my_lan_prefixes: &HashSet<[u8; 3]>,
    my_v6_prefixes: &HashSet<[u16; 4]>,
) -> bool {
    should_allow_punch_extra_candidate_with_tun_state(
        cand,
        locality,
        suppress_unrouted_rfc1918,
        has_wan_cands,
        my_lan_prefixes,
        my_v6_prefixes,
        crate::discovery::is_any_tun_adapter_active(),
    )
}

fn should_allow_punch_extra_candidate_with_tun_state(
    cand: &str,
    locality: PeerLanLocality,
    suppress_unrouted_rfc1918: bool,
    has_wan_cands: bool,
    my_lan_prefixes: &HashSet<[u8; 3]>,
    my_v6_prefixes: &HashSet<[u16; 4]>,
    tun_active: bool,
) -> bool {
    let stripped = cand.trim().strip_prefix("udp://").unwrap_or(cand.trim());
    let Ok(sa) = stripped.parse::<std::net::SocketAddr>() else {
        return true;
    };
    match sa.ip() {
        std::net::IpAddr::V4(v4) => {
            if v4.is_loopback() {
                return true;
            }
            if crate::ws::is_fake_tun_ipv4(std::net::IpAddr::V4(v4)) {
                return false;
            }
            if crate::ws::is_private_lan_ip(&std::net::IpAddr::V4(v4))
                && !crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
            {
                let is_local_tun_v4 = crate::discovery::is_local_tun_owned_172_19_ipv4(v4);
                let same_sub = !is_local_tun_v4
                    && (crate::discovery::find_local_physical_lan_bind_v4(v4).is_some()
                        || my_lan_prefixes
                            .contains(&[v4.octets()[0], v4.octets()[1], v4.octets()[2]]));
                let has_virtual_route =
                    crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some();
                if same_sub || has_virtual_route {
                    return true;
                }
                let local_prefixes_vec: Vec<[u8; 3]> = my_lan_prefixes.iter().copied().collect();
                if crate::discovery::is_clash_tun_ipv4_for_local_prefixes(
                    v4,
                    tun_active,
                    &local_prefixes_vec,
                ) {
                    return false;
                }
                if has_matching_routed_campus_rfc1918(v4, my_lan_prefixes) {
                    return true;
                }
                if suppress_unrouted_rfc1918 {
                    return false;
                }
                if locality == PeerLanLocality::RemoteWan {
                    return !has_wan_cands;
                }
            }
            true
        }
        std::net::IpAddr::V6(v6) => {
            if v6.is_loopback() {
                return true;
            }
            if !crate::discovery::is_usable_direct_ipv6(v6) {
                return false;
            }
            let segs = v6.segments();
            let is_tailscale_v6 = segs[0] == 0xfd7a && segs[1] == 0x115c;
            if crate::discovery::is_overlay_ula_ipv6(v6) && !is_tailscale_v6 {
                let same_ula_64 =
                    my_v6_prefixes.contains(&[segs[0], segs[1], segs[2], segs[3]]);
                if !same_ula_64
                    && (suppress_unrouted_rfc1918
                        || (locality == PeerLanLocality::RemoteWan && has_wan_cands))
                {
                    return false;
                }
            }
            true
        }
    }
}

#[inline]
fn is_ula_overlay_v6(v6: std::net::Ipv6Addr) -> bool {
    (v6.segments()[0] & 0xfe00) == 0xfc00
}

struct SmartConnectDirectPartition {
    my_lan_prefixes: HashSet<[u8; 3]>,
    my_global_v6_prefixes: HashSet<[u16; 4]>,
    local_has_ipv6: bool,
    initial_direct: Vec<String>,
    lan_only_direct: Vec<String>,
    wan_direct: Vec<String>,
    has_same_subnet_v4: bool,
    has_routed_campus_v4: bool,
}

#[allow(clippy::too_many_arguments)]
fn partition_smart_connect_direct_candidates(
    my_local_addrs: &[String],
    node_lan_addrs: &[String],
    node_wan_addrs: &[String],
    fallback_port: u16,
    locality: PeerLanLocality,
    suppress_unrouted_rfc1918: bool,
    enable_ipv6_direct: bool,
    enable_cgnat_direct: bool,
    enable_udp_hole_punch: bool,
    udp_punch_ok: bool,
) -> SmartConnectDirectPartition {
    partition_smart_connect_direct_candidates_with_tun_state(
        my_local_addrs,
        node_lan_addrs,
        node_wan_addrs,
        fallback_port,
        locality,
        suppress_unrouted_rfc1918,
        enable_ipv6_direct,
        enable_cgnat_direct,
        enable_udp_hole_punch,
        udp_punch_ok,
        crate::discovery::is_any_tun_adapter_active(),
    )
}

#[allow(clippy::too_many_arguments)]
fn partition_smart_connect_direct_candidates_with_tun_state(
    my_local_addrs: &[String],
    node_lan_addrs: &[String],
    node_wan_addrs: &[String],
    fallback_port: u16,
    locality: PeerLanLocality,
    suppress_unrouted_rfc1918: bool,
    enable_ipv6_direct: bool,
    enable_cgnat_direct: bool,
    enable_udp_hole_punch: bool,
    udp_punch_ok: bool,
    tun_active: bool,
) -> SmartConnectDirectPartition {
    let my_lan_prefixes: HashSet<[u8; 3]> = my_local_addrs
        .iter()
        .filter_map(|s| match s.parse::<std::net::SocketAddr>().ok()?.ip() {
            std::net::IpAddr::V4(v4) if !is_virtual_nic_only_rfc1918(v4) => {
                let o = v4.octets();
                Some([o[0], o[1], o[2]])
            }
            _ => None,
        })
        .collect();
    let my_global_v6_prefixes: HashSet<[u16; 4]> = my_local_addrs
        .iter()
        .filter_map(|s| match s.parse::<std::net::SocketAddr>().ok()?.ip() {
            std::net::IpAddr::V6(v6)
                if crate::discovery::is_usable_direct_ipv6(v6) && !is_ula_overlay_v6(v6) =>
            {
                let segs = v6.segments();
                Some([segs[0], segs[1], segs[2], segs[3]])
            }
            _ => None,
        })
        .collect();
    let local_has_ipv6 = enable_ipv6_direct
        && (my_local_addrs.iter().any(|s| s.starts_with('['))
            || !crate::discovery::detect_global_direct_ipv6_raw().is_empty());

    let mut initial_direct: Vec<String> = Vec::new();
    for a in node_lan_addrs.iter().chain(node_wan_addrs.iter()) {
        if a.is_empty() || a.ends_with(":0") || initial_direct.contains(a) {
            continue;
        }
        if let Some(udp_body) = a.strip_prefix("udp://") {
            if !enable_udp_hole_punch || !udp_punch_ok {
                continue;
            }
            if udp_body.parse::<std::net::SocketAddr>().is_err() {
                continue;
            }
            initial_direct.push(a.clone());
            continue;
        }
        if let Ok(sa) = a.parse::<std::net::SocketAddr>() {
            match sa.ip() {
                std::net::IpAddr::V6(_) if !enable_ipv6_direct => continue,
                std::net::IpAddr::V4(v4)
                    if crate::discovery::is_cgnat_or_sdwan_ipv4(v4) && !enable_cgnat_direct =>
                {
                    continue;
                }
                _ => {}
            }
        }
        initial_direct.push(a.clone());
    }
    // Cap SLAAC temporary privacy IPv6 addresses to at most 2 per /64 prefix so older hosts that
    // uploaded 8+ temporary IPv6 addresses never trigger multi-socket pre-auth exhaustion.
    initial_direct = crate::discovery::cap_ipv6_addrs_per_64_prefix(initial_direct, 2);
    // Order candidates: genuine same-LAN IPv4 -> same-/64 Global IPv6 -> routed campus RFC1918 -> Global/ULA IPv6 & CGNAT -> router-mapped/punched `udp://` -> public WAN TCP IPv4
    initial_direct.sort_by_key(|a| {
        let stripped = a.strip_prefix("udp://").unwrap_or(a.as_str());
        let is_udp_cand = a.starts_with("udp://");
        stripped
            .parse::<std::net::SocketAddr>()
            .ok()
            .map(|sa| match sa.ip() {
                std::net::IpAddr::V4(v4) => {
                    let has_phys_bind =
                        crate::discovery::find_local_physical_lan_bind_v4(v4).is_some();
                    let is_virt_only = v4.is_private()
                        && !has_phys_bind
                        && crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some();
                    direct_candidate_priority_v4(
                        v4,
                        is_udp_cand,
                        is_virt_only,
                        has_phys_bind,
                        &my_lan_prefixes,
                    )
                }
                std::net::IpAddr::V6(v6)
                    if local_has_ipv6
                        && crate::discovery::is_usable_direct_ipv6(v6)
                        && !is_ula_overlay_v6(v6)
                        && my_global_v6_prefixes.contains(&[
                            v6.segments()[0],
                            v6.segments()[1],
                            v6.segments()[2],
                            v6.segments()[3],
                        ]) =>
                {
                    1u8
                }
                std::net::IpAddr::V6(v6)
                    if local_has_ipv6 && crate::discovery::is_usable_direct_ipv6(v6) =>
                {
                    3u8
                }
                _ => 6u8,
            })
            .unwrap_or(7u8)
    });

    let mut lan_only_direct: Vec<String> = Vec::new();
    let mut lan_udp_direct: Vec<String> = Vec::new();
    let mut wan_direct: Vec<String> = Vec::new();
    let mut has_same_subnet_v4 = false;
    let mut routed_campus_ips: Vec<std::net::Ipv4Addr> = Vec::new();
    let explicit_custom_addrs = current_explicit_custom_direct_addrs();
    let is_explicit_custom = |cand: &str, ip: std::net::IpAddr| -> bool {
        if explicit_custom_addrs.is_empty() {
            return false;
        }
        let lower = cand.trim().to_ascii_lowercase();
        let stripped = lower.strip_prefix("udp://").unwrap_or(&lower);
        let ip_s = ip.to_string();
        explicit_custom_addrs.iter().any(|e| {
            let es = e.strip_prefix("udp://").unwrap_or(e.as_str());
            es == stripped || es == ip_s || es.starts_with(&format!("{ip_s}:"))
        })
    };
    for a in &initial_direct {
        let stripped = a.strip_prefix("udp://").unwrap_or(a.as_str());
        let is_udp_cand = a.starts_with("udp://");
        if let Ok(sa) = stripped.parse::<std::net::SocketAddr>() {
            match sa.ip() {
                std::net::IpAddr::V4(v4) => {
                    let port = sa.port();
                    if v4.is_loopback() {
                        has_same_subnet_v4 = true;
                        if !lan_only_direct.contains(a) {
                            lan_only_direct.push(a.clone());
                        }
                        continue;
                    }
                    if crate::ws::is_private_lan_ip(&std::net::IpAddr::V4(v4))
                        && !crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                    {
                        let is_local_tun_v4 = crate::discovery::is_local_tun_owned_172_19_ipv4(v4);
                        let has_phys_bind =
                            crate::discovery::find_local_physical_lan_bind_v4(v4).is_some();
                        let has_virtual_route =
                            crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some();
                        let is_virt_only = has_virtual_route && !has_phys_bind;
                        let same_sub = !is_local_tun_v4
                            && !is_virt_only
                            && (has_phys_bind
                                || my_lan_prefixes
                                    .contains(&[v4.octets()[0], v4.octets()[1], v4.octets()[2]]));
                        if same_sub {
                            has_same_subnet_v4 = true;
                        }
                        let local_prefixes_vec: Vec<[u8; 3]> =
                            my_lan_prefixes.iter().copied().collect();
                        let is_tun_v4 = crate::discovery::is_clash_tun_ipv4_for_local_prefixes(
                            v4,
                            tun_active,
                            &local_prefixes_vec,
                        );
                        let routed_campus = !same_sub
                            && !has_virtual_route
                            && !is_tun_v4
                            && has_matching_routed_campus_rfc1918(v4, &my_lan_prefixes);
                        // CRITICAL: Never suppress a matching local physical-NIC subnet (`same_sub`)
                        // even when `locality == DifferentWan` (e.g. when one peer's `wan_addrs`
                        // previously captured an HTTP/TUN proxy exit IP)! Physical-NIC `IP_BOUND_IF` /
                        // `IP_UNICAST_IF` dials stay strictly on the local Ethernet/Wi-Fi wire.
                        // Also allow bounded L3-routed campus RFC1918 (`10.x` <-> `10.y` or
                        // `172.16-31.x` <-> `172.16-31.y`, capped at 2 distinct IPs) to race in
                        // parallel without stalling WAN/punch.
                        let explicit_v4 = is_explicit_custom(a, std::net::IpAddr::V4(v4));
                        let allow_rfc1918_dial = if explicit_v4 || same_sub || has_virtual_route {
                            true
                        } else if routed_campus {
                            if routed_campus_ips.contains(&v4) {
                                true
                            } else if routed_campus_ips.len() < 2 {
                                routed_campus_ips.push(v4);
                                true
                            } else {
                                false
                            }
                        } else if is_tun_v4 || suppress_unrouted_rfc1918 {
                            false
                        } else if locality == PeerLanLocality::RemoteWan {
                            node_wan_addrs.is_empty()
                        } else {
                            true
                        };
                        if allow_rfc1918_dial {
                            if is_udp_cand {
                                if !lan_udp_direct.contains(a) {
                                    lan_udp_direct.push(a.clone());
                                }
                            } else {
                                if !lan_only_direct.contains(a) {
                                    lan_only_direct.push(a.clone());
                                }
                                if enable_udp_hole_punch {
                                    let udp_lan = format!("udp://{v4}:{port}");
                                    if !lan_udp_direct.contains(&udp_lan) {
                                        lan_udp_direct.push(udp_lan);
                                    }
                                }
                                if port != fallback_port
                                    && (same_sub || has_virtual_route || routed_campus)
                                {
                                    let std_port_cand = std::net::SocketAddr::new(
                                        std::net::IpAddr::V4(v4),
                                        fallback_port,
                                    )
                                    .to_string();
                                    if !lan_only_direct.contains(&std_port_cand) {
                                        lan_only_direct.push(std_port_cand);
                                    }
                                    if enable_udp_hole_punch {
                                        let std_udp_lan = format!("udp://{v4}:{fallback_port}");
                                        if !lan_udp_direct.contains(&std_udp_lan) {
                                            lan_udp_direct.push(std_udp_lan);
                                        }
                                    }
                                }
                            }
                        }
                        continue;
                    }
                }
                std::net::IpAddr::V6(v6) => {
                    if v6.is_loopback() {
                        has_same_subnet_v4 = true;
                        if !lan_only_direct.contains(a) {
                            lan_only_direct.push(a.clone());
                        }
                        continue;
                    }
                    let segs = v6.segments();
                    if local_has_ipv6
                        && crate::discovery::is_usable_direct_ipv6(v6)
                        && !is_ula_overlay_v6(v6)
                        && my_global_v6_prefixes.contains(&[segs[0], segs[1], segs[2], segs[3]])
                    {
                        has_same_subnet_v4 = true;
                        let v6_port = sa.port();
                        let is_udp_cand = a.trim().to_ascii_lowercase().starts_with("udp://");
                        if is_udp_cand {
                            if !lan_udp_direct.contains(a) {
                                lan_udp_direct.push(a.clone());
                            }
                        } else {
                            if !lan_only_direct.contains(a) {
                                lan_only_direct.push(a.clone());
                            }
                            if enable_udp_hole_punch {
                                let udp_lan_v6 = format!("udp://[{v6}]:{v6_port}");
                                if !lan_udp_direct.contains(&udp_lan_v6) {
                                    lan_udp_direct.push(udp_lan_v6);
                                }
                                if v6_port != fallback_port {
                                    let std_udp_lan_v6 = format!("udp://[{v6}]:{fallback_port}");
                                    if !lan_udp_direct.contains(&std_udp_lan_v6) {
                                        lan_udp_direct.push(std_udp_lan_v6);
                                    }
                                }
                            }
                        }
                        continue;
                    }
                }
            }
        }
        if !wan_direct.contains(a) {
            wan_direct.push(a.clone());
        }
    }
    for u in lan_udp_direct {
        if !lan_only_direct.contains(&u) {
            lan_only_direct.push(u);
        }
    }
    let has_routed_campus_v4 = !routed_campus_ips.is_empty();
    SmartConnectDirectPartition {
        my_lan_prefixes,
        my_global_v6_prefixes,
        local_has_ipv6,
        initial_direct,
        lan_only_direct,
        wan_direct,
        has_same_subnet_v4,
        has_routed_campus_v4,
    }
}

/// Returns `true` when `node` represents a mobile host (`android` / `ios` / `ohos`).
/// Signed-in controllers skip Self-Hosted Relays for mobile hosts so traffic routes via Direct P2P
/// or Official Signed Relays in compliance with `docs/25` anti-fraud constraints.
pub fn is_mobile_mesh_target(node: &MeshNodeSummary) -> bool {
    matches!(
        node.os_platform.trim().to_ascii_lowercase().as_str(),
        "android" | "ios" | "ohos" | "harmonyos"
    ) || matches!(
        node.node_kind,
        RemoteNodeKind::AndroidDevice | RemoteNodeKind::HarmonyOsMobile
    )
}

#[allow(clippy::too_many_arguments)]
async fn smart_connect_mesh_node_internal_unboxed(
    cloud: OptCloudClient<'_>,
    access_token: Option<&str>,
    self_user_id: Option<&str>,
    self_device_id: &str,
    self_device_name: &str,
    self_os: &str,
    node: &MeshNodeSummary,
    security_pin: Option<String>,
    preferred_self_hosted: Option<&SelfHostedRelayNode>,
    preferred_official_node_id: Option<&str>,
    direct_only: bool,
    allow_official_relay_fallback: bool,
    route_mode_override: Option<crate::p2p_config::ConnectionRouteMode>,
) -> Result<(Arc<crate::client::KrpRemoteClient>, TransportPathKind), String> {
    if !self_device_id.trim().is_empty() && self_device_id.trim() == node.device_id.trim() {
        return Err("self_connection_forbidden: 不能远程连接本机自身".into());
    }
    let has_cloud_token = cloud.is_some()
        && access_token.is_some_and(|s| !s.trim().is_empty());
    let preferred_self_hosted = if has_cloud_token && is_mobile_mesh_target(node) {
        None
    } else {
        preferred_self_hosted
    };

    let net_prof = crate::net_profile::active_network_profile();
    let effective_route_mode =
        route_mode_override.unwrap_or_else(crate::p2p_config::active_connection_route_mode);
    // Honor `connection_mode == "relay_only"`, user Force Relay mode, or Cloud `force_relay_only`:
    // skip Direct P2P probing/racing so traffic routes directly via Self-Hosted / Official Relay.
    let force_self_hosted_relay_only = !direct_only
        && preferred_self_hosted.is_some_and(|sh| {
            sh.connection_mode
                .as_deref()
                .is_some_and(|m| m.trim().eq_ignore_ascii_case("relay_only"))
        });
    let force_global_relay_only = !direct_only
        && (effective_route_mode == crate::p2p_config::ConnectionRouteMode::ForceRelay
            || net_prof.force_relay_only);
    if force_self_hosted_relay_only || force_global_relay_only {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.connect",
            &format!(
                "smart_connect force_relay_only target={} self_hosted={} global_or_policy={} transport={}",
                node.device_id,
                force_self_hosted_relay_only,
                force_global_relay_only,
                crate::client::effective_relay_transport_mode().as_str(),
            ),
        );
        let (st, k) = connect_via_relay_paths_probe(
            cloud,
            access_token,
            self_user_id,
            self_device_id,
            self_device_name,
            self_os,
            &node.device_id,
            security_pin,
            preferred_self_hosted,
            preferred_official_node_id,
            allow_official_relay_fallback,
        )
        .await
        .inspect_err(|err| {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Error,
                "net.connect",
                &format!(
                    "smart_connect force_relay_only failed target={}: {err}",
                    node.device_id
                ),
            );
        })?;
        return finish_probe_stage_for_mode(ProbeStageAbortGuard::new(st), k, direct_only).await;
    }
    let fallback_port = if node.krp_port > 0 {
        node.krp_port
    } else {
        kuku_proto::DEFAULT_KRP_PORT
    };
    if !force_global_relay_only
        && !force_self_hosted_relay_only
        && let Some(raw_pinned) = current_pinned_direct_addr()
    {
        let Some(normalized) = normalize_pinned_direct_addr(&raw_pinned, fallback_port) else {
            return Err(format!("{PINNED_DIRECT_FAILED_PREFIX}|{raw_pinned}|invalid_addr"));
        };
        // S14: After Wi-Fi -> 5G cellular roaming (`local_lan_ips` empty or no matching RFC1918
        // subnet/route), skip an unreachable RFC1918 `pinned_direct` in 0ms instead of stalling
        // 1.5s or failing manual reconnect outright!
        let skip_unreachable_pinned_rfc1918 = if let Some(std::net::IpAddr::V4(pin_v4)) =
            parse_endpoint_ip(&normalized)
            && pin_v4.is_private()
            && !crate::discovery::is_cgnat_or_sdwan_ipv4(pin_v4)
            && !is_easytier_default_overlay_v4(pin_v4)
        {
            let cur_lan = crate::discovery::detect_local_lan_ips(0);
            let po = pin_v4.octets();
            let has_local_private_v4 = cur_lan.iter().any(|raw| {
                matches!(
                    parse_endpoint_ip(raw),
                    Some(std::net::IpAddr::V4(v4))
                        if v4.is_private()
                            && (v4.octets()[0..3] == po[0..3]
                                || (v4.octets()[0] == 10 && po[0] == 10))
                )
            });
            !has_local_private_v4
        } else {
            false
        };
        if skip_unreachable_pinned_rfc1918 {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "net.connect",
                &format!(
                    "smart_connect skipping unreachable RFC1918 pinned_direct addr={normalized} in 0ms (no matching local LAN subnet, e.g. Wi-Fi->5G roam)"
                ),
            );
        } else {
        let uid_for_pin = self_user_id.map(str::to_owned).or_else(|| {
            preferred_self_hosted.map(|sh| private_node_scope_id(sh.access_token.as_deref()))
        });
        let tok_for_pin = access_token.map(str::to_owned);
        let pin_for_pin = security_pin.clone();
        let inherited_attempt_id = crate::client::current_connect_attempt_id();
        let inherited_auto_reconnect = crate::client::is_current_connect_auto_reconnect();
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.connect",
            &format!(
                "smart_connect pinned_direct target={} addr={normalized}",
                node.device_id
            ),
        );
        let dial_addr = normalized.clone();
        let target_id = node.device_id.clone();
        let dname = self_device_name.to_owned();
        let dos = self_os.to_owned();
        let probe_timeout = pinned_direct_probe_timeout(inherited_auto_reconnect);
        let probe_fut = tokio::time::timeout(probe_timeout, async move {
            crate::client::KrpRemoteClient::connect_probe_with_account(
                &dial_addr,
                &dname,
                &dos,
                pin_for_pin,
                tok_for_pin,
                uid_for_pin,
            )
            .await
            .map(ProbeStageAbortGuard::new)
        });
        let custom_scoped = with_explicit_custom_direct_addrs(vec![normalized.clone()], probe_fut);
        let auto_scoped =
            crate::client::with_auto_reconnect_connect(inherited_auto_reconnect, custom_scoped);
        let id_scoped = crate::client::with_direct_identity_verified(
            false,
            with_expected_target_host_id(target_id, auto_scoped),
        );
        let outcome = match inherited_attempt_id {
            Some(att_id) => crate::client::with_connect_attempt_id(att_id, id_scoped).await,
            None => id_scoped.await,
        };
        match outcome {
            Ok(Ok(stage)) => {
                return finish_probe_stage_for_mode(stage, TransportPathKind::DirectP2p, direct_only)
                    .await;
            }
            Ok(Err(err)) => {
                let lower = err.to_ascii_lowercase();
                let is_policy_or_auth = is_terminal_host_auth_error(&err)
                    || lower.contains("auth_host_key_mismatch")
                    || lower.contains("totp")
                    || lower.contains("kicked_by_host_user")
                    || lower.contains("self_connection_forbidden")
                    || lower.contains("circular_control_forbidden")
                    || lower.contains("agent_shield_paused")
                    || lower.contains("manual_approval")
                    || lower.contains("invalid_pin")
                    || lower.contains("auth_failed")
                    || lower.contains("permission_denied")
                    || lower.contains("piv_required");
                if is_policy_or_auth {
                    return Err(err);
                }
                if should_fallback_from_failed_pinned_direct(inherited_auto_reconnect, false) {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "net.connect",
                        &format!(
                            "smart_connect pinned_direct unreachable during auto_reconnect target={} addr={normalized} ({err}); falling back to full auto-probe",
                            node.device_id
                        ),
                    );
                } else {
                    return Err(format!("{PINNED_DIRECT_FAILED_PREFIX}|{normalized}|{err}"));
                }
            }
            Err(_) => {
                if should_fallback_from_failed_pinned_direct(inherited_auto_reconnect, false) {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "net.connect",
                        &format!(
                            "smart_connect pinned_direct timed out during auto_reconnect target={} addr={normalized}; falling back to full auto-probe",
                            node.device_id
                        ),
                    );
                } else {
                    return Err(format!("{PINNED_DIRECT_FAILED_PREFIX}|{normalized}|timeout"));
                }
            }
        }
        }
    }
    let has_explicit_pin = security_pin
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());

    let has_relay = !direct_only && (preferred_self_hosted.is_some() || has_cloud_token);
    // Strict Direct-P2P First Policy: Official Relay bandwidth is metered/paid infrastructure,
    // so we NEVER bypass P2P probing for Official Relay when any LAN/Virtual-NIC/WAN direct path exists!
    let _ = preferred_official_node_id;

    let my_local_addrs = crate::discovery::detect_local_lan_ips(0);
    let my_public_wan_v4s = collect_local_known_public_wan_ipv4s(cloud);
    let locality = classify_peer_lan_locality(
        &my_local_addrs,
        &my_public_wan_v4s,
        &node.lan_addrs,
        &node.wan_addrs,
    );
    let generic_home_overlap_only =
        has_only_generic_rfc1918_lan_overlap(&my_local_addrs, &node.lan_addrs);
    let same_lan_subnet = locality == PeerLanLocality::SameLan;
    let suppress_unrouted_rfc1918 = matches!(
        locality,
        PeerLanLocality::DifferentWan | PeerLanLocality::OverlayMesh
    ) && !my_public_wan_v4s.is_empty();

    let has_intranet_sh = preferred_self_hosted
        .is_some_and(|sh| is_ws_endpoint_private_or_local(&sh.ws_url));
    let udp_punch_ok = (net_prof.enable_udp_hole_punch || net_prof.enable_tcp_simul_open)
        && crate::preflight::execute_udp_preflight().allows_punch_with_intranet(has_intranet_sh);
    let SmartConnectDirectPartition {
        my_lan_prefixes,
        my_global_v6_prefixes,
        local_has_ipv6,
        initial_direct,
        lan_only_direct,
        mut wan_direct,
        has_same_subnet_v4,
        has_routed_campus_v4,
    } = partition_smart_connect_direct_candidates(
        &my_local_addrs,
        &node.lan_addrs,
        &node.wan_addrs,
        fallback_port,
        locality,
        suppress_unrouted_rfc1918,
        net_prof.enable_ipv6_direct,
        net_prof.enable_cgnat_direct,
        net_prof.enable_udp_hole_punch,
        udp_punch_ok,
    );
    let local_nic_fp = crate::discovery::compute_local_nic_fingerprint(&my_local_addrs);
    let now_recent = Instant::now();
    let recent_direct_p2p_addr =
        lookup_recent_direct_p2p_peer(&node.device_id, local_nic_fp, now_recent);
    let recent_p2p_same_nic = recent_direct_p2p_addr.is_some()
        || has_recent_direct_p2p_hint_for_nic(&node.device_id, local_nic_fp, now_recent);
    if let Some(ref recent_addr) = recent_direct_p2p_addr
        && !wan_direct
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(recent_addr))
    {
        wan_direct.insert(0, recent_addr.clone());
    }
    let lan_cands_count = lan_only_direct.len();
    let wan_cands_count = wan_direct.len();
    let tun_active = crate::discovery::is_any_tun_adapter_active();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.connect",
        &format!(
            "smart_connect start target={} locality={:?} same_lan={} same_subnet_v4={} tun={} lan_cands={} wan_cands={} recent_p2p={} my_lan={:?}",
            node.device_id,
            locality,
            same_lan_subnet,
            has_same_subnet_v4,
            tun_active,
            lan_cands_count,
            wan_cands_count,
            recent_p2p_same_nic,
            my_local_addrs
        ),
    );
    let hint_lan_addrs = node.lan_addrs.clone();
    let has_ipv6_or_cgnat_candidate = locality == PeerLanLocality::OverlayMesh
        || initial_direct.iter().any(|a| {
            a.strip_prefix("udp://")
                .unwrap_or(a.as_str())
                .parse::<std::net::SocketAddr>()
                .ok()
                .is_some_and(|sa| match sa.ip() {
                    std::net::IpAddr::V6(v6) => {
                        local_has_ipv6 && crate::discovery::is_usable_direct_ipv6(v6)
                    }
                    std::net::IpAddr::V4(v4) => crate::discovery::is_cgnat_or_sdwan_ipv4(v4),
                })
        });
    let lan_probe_floor_ms = if tun_active && locality == PeerLanLocality::SameLan {
        1200u64
    } else {
        750u64
    };
    let lan_probe_timeout =
        Duration::from_millis((net_prof.lan_probe_timeout_ms as u64).max(lan_probe_floor_ms));
    let wan_probe_timeout = Duration::from_millis(net_prof.wan_probe_timeout_ms as u64);
    let stun_timeout_dur = Duration::from_millis(net_prof.stun_timeout_ms as u64);
    let allow_ipv6_ctrl = net_prof.enable_ipv6_direct;
    let enable_udp_punch_flag = net_prof.enable_udp_hole_punch;
    let enable_tcp_simul_open_flag = net_prof.enable_tcp_simul_open;

    let cloud_for_p2p = cloud.cloned();
    let tok_for_p2p = access_token.map(str::to_owned);
    let sh_for_p2p = preferred_self_hosted.cloned();
    let uid_for_p2p = self_user_id.map(str::to_owned).or_else(|| {
        sh_for_p2p
            .as_ref()
            .map(|sh| private_node_scope_id(sh.access_token.as_deref()))
    });
    let did_for_p2p = self_device_id.to_owned();
    let dname_for_p2p = self_device_name.to_owned();
    let os_for_p2p = self_os.to_owned();
    let target_for_p2p = node.device_id.clone();
    let pin_for_p2p = security_pin.clone();
    let has_lan_only_direct = !lan_only_direct.is_empty();
    let has_any_direct_cands = has_lan_only_direct || !wan_direct.is_empty();
    let explicit_pin_gate = has_explicit_pin
        .then(|| Arc::new(crate::client::ExplicitPinHelloGate::new()));
    let has_local_lan_nic = !my_lan_prefixes.is_empty();
    let my_lan_prefixes_for_p2p = my_lan_prefixes.clone();
    let my_lan_prefixes_for_probe = my_lan_prefixes.clone();
    let my_v6_prefixes_for_probe = my_global_v6_prefixes.clone();
    let my_lan_prefixes_for_extra = my_lan_prefixes.clone();
    let my_v6_prefixes_for_extra = my_global_v6_prefixes.clone();

    #[derive(Default)]
    struct P2pDiagStats {
        stun_cands: std::sync::atomic::AtomicUsize,
        stun_ms: std::sync::atomic::AtomicU64,
        punch_ready_cands: std::sync::atomic::AtomicUsize,
        prflx_arrived: Arc<std::sync::atomic::AtomicBool>,
        prflx_v4_arrived: Arc<std::sync::atomic::AtomicBool>,
        prflx_v6_arrived: Arc<std::sync::atomic::AtomicBool>,
        failure_reason: std::sync::Mutex<Option<String>>,
        probe_err_samples: std::sync::Mutex<Vec<((&'static str, &'static str), String)>>,
        lan_beacon_state: std::sync::atomic::AtomicU8,
        verified_same_lan: std::sync::atomic::AtomicBool,
        emitted: std::sync::atomic::AtomicBool,
    }
    impl P2pDiagStats {
        fn mark_prflx_arrived(&self, sa: std::net::SocketAddr) {
            self.prflx_arrived
                .store(true, std::sync::atomic::Ordering::Relaxed);
            if sa.is_ipv4() {
                self.prflx_v4_arrived
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            } else {
                self.prflx_v6_arrived
                    .store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
        fn set_failure(&self, reason: &str) {
            if let Ok(mut g) = self.failure_reason.lock()
                && g.is_none()
            {
                *g = Some(reason.to_owned());
            }
        }
        fn set_lan_beacon_hit(&self, hit: bool) {
            self.lan_beacon_state.store(
                if hit { 1 } else { 2 },
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        fn lan_beacon_label(&self) -> &'static str {
            match self
                .lan_beacon_state
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                1 => "hit",
                2 => "miss",
                3 => "skipped",
                _ => "pending",
            }
        }
        fn record_probe_err(&self, addr: &str, err: &str) {
            const MAX_SAMPLES: usize = 8;
            let bucket = classify_probe_err_bucket(addr);
            let sample = format_probe_error_sample(addr, err);
            if let Ok(mut g) = self.probe_err_samples.lock() {
                if g.len() < MAX_SAMPLES {
                    g.push((bucket, sample));
                    return;
                }
                if g.iter().any(|(b, _)| *b == bucket) {
                    return;
                }
                let evict_idx = g
                    .iter()
                    .rposition(|(b, _)| g.iter().filter(|(ob, _)| ob == b).count() > 1);
                if let Some(idx) = evict_idx {
                    g.remove(idx);
                    g.push((bucket, sample));
                }
            }
        }
        fn format_probe_errs(&self) -> String {
            self.probe_err_samples
                .lock()
                .ok()
                .filter(|g| !g.is_empty())
                .map(|g| {
                    let joined = g
                        .iter()
                        .map(|(_, s)| s.as_str())
                        .collect::<Vec<_>>()
                        .join(" | ");
                    format!("[{joined}]")
                })
                .unwrap_or_else(|| "[]".to_owned())
        }
        fn emit_once(&self, target_id: &str, outcome: &str, err_override: Option<&str>) {
            if self.emitted.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            if let Some(e) = err_override {
                self.set_failure(e);
            }
            let stun_cands = self.stun_cands.load(std::sync::atomic::Ordering::Relaxed);
            let stun_ms = self.stun_ms.load(std::sync::atomic::Ordering::Relaxed);
            let punch_ready = self
                .punch_ready_cands
                .load(std::sync::atomic::Ordering::Relaxed);
            let prflx = self.prflx_arrived.load(std::sync::atomic::Ordering::Relaxed);
            let prflx_v4 = self
                .prflx_v4_arrived
                .load(std::sync::atomic::Ordering::Relaxed);
            let prflx_v6 = self
                .prflx_v6_arrived
                .load(std::sync::atomic::Ordering::Relaxed);
            let err_str = self
                .failure_reason
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .unwrap_or_else(|| "none".to_owned());
            let level = if outcome.starts_with("direct_p2p") {
                kuku_proto::DiagLevel::Info
            } else {
                kuku_proto::DiagLevel::Warn
            };
            let probe_errs_suffix = if !outcome.starts_with("direct_p2p") {
                let raw = self.format_probe_errs();
                if raw != "[]" {
                    let truncated = if raw.len() > 384 {
                        let mut end = 384;
                        while end > 0 && !raw.is_char_boundary(end) {
                            end -= 1;
                        }
                        format!("{}...]", &raw[..end])
                    } else {
                        raw
                    };
                    format!(" probe_errs={truncated}")
                } else {
                    String::new()
                }
            } else {
                String::new()
            };
            kuku_proto::record_diag(
                level,
                "net.p2p",
                &format!(
                    "smart_connect target={target_id} outcome={outcome} stun_cands={stun_cands} stun_ms={stun_ms} punch_ready={punch_ready} prflx={prflx} prflx_v4={prflx_v4} prflx_v6={prflx_v6} err={err_str}{probe_errs_suffix}"
                ),
            );
        }
    }
    struct P2pDiagGuard {
        target_id: String,
        stats: Arc<P2pDiagStats>,
    }
    impl P2pDiagGuard {
        fn emit(&self, outcome: &str, err_override: Option<&str>) {
            self.stats.emit_once(&self.target_id, outcome, err_override);
        }
    }
    impl Drop for P2pDiagGuard {
        fn drop(&mut self) {
            self.stats
                .emit_once(&self.target_id, "cancelled", None);
        }
    }
    let p2p_diag_stats = Arc::new(P2pDiagStats::default());
    let p2p_diag_guard = P2pDiagGuard {
        target_id: node.device_id.clone(),
        stats: Arc::clone(&p2p_diag_stats),
    };
    let p2p_diag_for_direct = Arc::clone(&p2p_diag_stats);
    let mut trickle_sub =
        crate::p2p::ice::subscribe_signaling_trickle(&format!("dev:{}", node.device_id));

    let direct_p2p_fut = async move {
        struct AbortOnDrop<T>(Option<tokio::task::JoinHandle<T>>);
        impl<T> Drop for AbortOnDrop<T> {
            fn drop(&mut self) {
                if let Some(h) = self.0.take() {
                    h.abort();
                }
            }
        }
        let mut tried: HashSet<String> = HashSet::new();
        let mut spawned_prflx: HashSet<String> = HashSet::new();
        let mut set = tokio::task::JoinSet::new();
        let mut best_auth_err: Option<(String, bool)> = None;
        let (prflx_tx, mut prflx_rx) =
            tokio::sync::mpsc::unbounded_channel::<std::net::SocketAddr>();
        let (simul_ws_tx, mut simul_ws_rx) =
            tokio::sync::mpsc::unbounded_channel::<(std::net::SocketAddr, crate::ws::WsUpgrade)>();
        let mut latched_prflx_v4_addr: Option<String> = None;
        let mut latched_prflx_v6_addr: Option<String> = None;
        let mut lingering_rx_guard: Option<(
            AbortOnDrop<Option<std::net::SocketAddr>>,
            tokio::sync::watch::Sender<bool>,
        )> = None;
        struct AbortHandlesOnDrop(Vec<tokio::task::JoinHandle<()>>);
        impl Drop for AbortHandlesOnDrop {
            fn drop(&mut self) {
                for handle in &self.0 {
                    handle.abort();
                }
            }
        }
        let mut _ctrl_tcp_listeners_keepalive: Vec<Arc<tokio::net::TcpListener>> = Vec::new();
        let mut _ctrl_tcp_simul_handles = AbortHandlesOnDrop(Vec::new());
        let prflx_grace_sleep = tokio::time::sleep(Duration::from_millis(1200));
        tokio::pin!(prflx_grace_sleep);
        let mut prflx_grace_armed = false;
        struct LanTcpInflightGuard {
            count: Arc<std::sync::atomic::AtomicUsize>,
            notify: Arc<tokio::sync::Notify>,
        }
        impl Drop for LanTcpInflightGuard {
            fn drop(&mut self) {
                if self
                    .count
                    .fetch_sub(1, std::sync::atomic::Ordering::AcqRel)
                    == 1
                {
                    self.notify.notify_one();
                }
            }
        }
        let lan_tcp_inflight = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let lan_tcp_done_notify = Arc::new(tokio::sync::Notify::new());
        let verified_udp_store = Arc::new(crate::p2p::candidate::VerifiedUdpPathStore::new());
        let spawn_probe = |set: &mut tokio::task::JoinSet<_>,
                           addr: String,
                           track_lan_tcp: Option<(
                               Arc<std::sync::atomic::AtomicUsize>,
                               Arc<tokio::sync::Notify>,
                           )>,
                           identity_verified: bool| {
            let cname = dname_for_p2p.clone();
            let cos = os_for_p2p.clone();
            let pin_c = pin_for_p2p.clone();
            let tok_c = tok_for_p2p.clone();
            let uid_c = uid_for_p2p.clone();
            let pin_gate_c = explicit_pin_gate.clone();
            let target_for_probe = target_for_p2p.clone();
            let verified_store_for_probe = Arc::clone(&verified_udp_store);
            let is_udp_addr = addr.starts_with("udp://");
            let stripped = addr.strip_prefix("udp://").unwrap_or(addr.as_str());
            let (is_same_subnet_v4, is_routed_private_v4) = stripped
                .parse::<std::net::SocketAddr>()
                .ok()
                .map(|sa| match sa.ip() {
                    std::net::IpAddr::V4(v4) => {
                        if v4.is_loopback()
                            || crate::discovery::find_local_physical_lan_bind_v4(v4).is_some()
                            || my_lan_prefixes_for_probe
                                .contains(&[v4.octets()[0], v4.octets()[1], v4.octets()[2]])
                        {
                            (true, false)
                        } else if crate::ws::is_private_lan_ip(&std::net::IpAddr::V4(v4))
                            && !crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                        {
                            (false, true)
                        } else {
                            (false, false)
                        }
                    }
                    std::net::IpAddr::V6(v6) => {
                        let segs = v6.segments();
                        let is_same_lan_v6 = v6.is_loopback()
                            || (allow_ipv6_ctrl
                                && crate::discovery::is_usable_direct_ipv6(v6)
                                && !is_ula_overlay_v6(v6)
                                && my_v6_prefixes_for_probe
                                    .contains(&[segs[0], segs[1], segs[2], segs[3]]));
                        (is_same_lan_v6, false)
                    }
                })
                .unwrap_or((false, false));
            let probe_timeout = if is_same_subnet_v4 {
                lan_probe_timeout
            } else if is_routed_private_v4 {
                lan_probe_timeout.min(Duration::from_millis(900))
            } else if is_udp_addr {
                wan_probe_timeout.max(Duration::from_millis(2200))
            } else {
                wan_probe_timeout
            };
            let inherited_attempt_id = crate::client::current_connect_attempt_id();
            let inherited_auto_reconnect = crate::client::is_current_connect_auto_reconnect();
            let lan_guard = track_lan_tcp.map(|(count, notify)| {
                count.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                LanTcpInflightGuard { count, notify }
            });
            set.spawn(async move {
                let _lan_guard = lan_guard;
                let addr_for_diag = addr.clone();
                let probe_fut = tokio::time::timeout(
                    probe_timeout,
                    crate::udp_stream::with_verified_udp_path_store(
                        verified_store_for_probe,
                        async move {
                            crate::client::KrpRemoteClient::connect_probe_with_account(
                                &addr, &cname, &cos, pin_c, tok_c, uid_c,
                            )
                            .await
                            .map(ProbeStageAbortGuard::new)
                        },
                    ),
                );
                let gated = crate::client::with_explicit_pin_hello_gate(pin_gate_c, probe_fut);
                let auto_scoped = crate::client::with_auto_reconnect_connect(
                    inherited_auto_reconnect,
                    gated,
                );
                let id_scoped = crate::client::with_direct_identity_verified(
                    identity_verified,
                    with_expected_target_host_id(target_for_probe, auto_scoped),
                );
                let res = match inherited_attempt_id {
                    Some(att_id) => crate::client::with_connect_attempt_id(att_id, id_scoped).await,
                    None => id_scoped.await,
                };
                (identity_verified, addr_for_diag, res)
            });
        };

        // Tier 1 (`t=0ms`, Pure LAN TCP First with 150ms head-start over `lan_udp_direct`):
        // 1. Immediately dial all physical-NIC same-subnet LAN TCP & same-/64 IPv6 candidates in
        //    parallel (`ExplicitPinHelloGate` serializes ONLY the encrypted `Hello`, so dead virtual
        //    NICs never stall live LAN IPs!). Hold `udp://` LAN candidates for up to 150ms (or
        //    launch immediately if all LAN TCP dials finish/fail) so reachable TCP wins cleanly over
        //    `UdpReliableStream` while keeping `KRP-UDP` media fast-path active.
        // 2. Always fire multi-NIC + OS ARP neighbor + CIDR broadcast UDP discovery (`probe_lan_peer_instant`)
        //    whenever `target_device_id` is known so peers with stale/empty Cloud `lan_addrs` or
        //    proxy-polluted `wan_addrs` are still discovered directly on the local LAN!
        let mut wan_direct = wan_direct;
        let mut lan_v4_tcp_candidates: Vec<String> = Vec::new();
        let mut lan_virt_v4_tcp_candidates: Vec<String> = Vec::new();
        let mut lan_v6_tcp_candidates: Vec<String> = Vec::new();
        let mut lan_udp_candidates: Vec<String> = Vec::new();
        for addr in &lan_only_direct {
            if addr.starts_with("udp://") {
                lan_udp_candidates.push(addr.clone());
            } else if let Ok(sa) = addr.parse::<std::net::SocketAddr>() {
                match sa.ip() {
                    std::net::IpAddr::V6(v6) if !v6.is_loopback() => {
                        lan_v6_tcp_candidates.push(addr.clone());
                    }
                    std::net::IpAddr::V4(v4)
                        if !v4.is_loopback() && is_virtual_nic_only_rfc1918(v4) =>
                    {
                        lan_virt_v4_tcp_candidates.push(addr.clone());
                    }
                    _ => {
                        lan_v4_tcp_candidates.push(addr.clone());
                    }
                }
            } else {
                lan_v4_tcp_candidates.push(addr.clone());
            }
        }
        let has_phys_lan_v4_tcp_cands = !lan_v4_tcp_candidates.is_empty();
        let has_lan_tcp_cands = has_phys_lan_v4_tcp_cands
            || !lan_virt_v4_tcp_candidates.is_empty()
            || !lan_v6_tcp_candidates.is_empty();
        for addr in &lan_v4_tcp_candidates {
            if tried.insert(addr.clone()) {
                spawn_probe(
                    &mut set,
                    addr.clone(),
                    Some((
                        Arc::clone(&lan_tcp_inflight),
                        Arc::clone(&lan_tcp_done_notify),
                    )),
                    false,
                );
            }
        }
        // Give physical-LAN IPv4 TCP a 120ms head-start before dialing virtual-NIC overlay
        // candidates (e.g. EasyTier `10.126.*.*`) when both exist, keeping virtual-NIC TCP
        // strictly ahead of `lan_udp_defer_sleep` (150ms) and `wan_defer_sleep` (<=160ms).
        let mut lan_virt_v4_launched =
            !has_phys_lan_v4_tcp_cands || lan_virt_v4_tcp_candidates.is_empty();
        if lan_virt_v4_launched {
            for addr in &lan_virt_v4_tcp_candidates {
                if tried.insert(addr.clone()) {
                    spawn_probe(
                        &mut set,
                        addr.clone(),
                        Some((
                            Arc::clone(&lan_tcp_inflight),
                            Arc::clone(&lan_tcp_done_notify),
                        )),
                        false,
                    );
                }
            }
        }
        let lan_virt_v4_defer_sleep =
            tokio::time::sleep(Duration::from_millis(if lan_virt_v4_launched { 0 } else { 120 }));
        tokio::pin!(lan_virt_v4_defer_sleep);
        // Give same-subnet IPv4 LAN TCP a 120ms head-start over same-/64 Global IPv6 LAN so
        // dual-stack SameLan connects over `192.168.x.x` (connected UDP fast-path) cleanly.
        let mut lan_v6_launched = !has_phys_lan_v4_tcp_cands || lan_v6_tcp_candidates.is_empty();
        if lan_v6_launched {
            for addr in &lan_v6_tcp_candidates {
                if tried.insert(addr.clone()) {
                    spawn_probe(
                        &mut set,
                        addr.clone(),
                        Some((
                            Arc::clone(&lan_tcp_inflight),
                            Arc::clone(&lan_tcp_done_notify),
                        )),
                        false,
                    );
                }
            }
        }
        let lan_v6_defer_sleep =
            tokio::time::sleep(Duration::from_millis(if lan_v6_launched { 0 } else { 120 }));
        tokio::pin!(lan_v6_defer_sleep);
        let mut lan_udp_launched = !has_lan_tcp_cands || lan_udp_candidates.is_empty();
        if lan_udp_launched {
            for addr in &lan_udp_candidates {
                if tried.insert(addr.clone()) {
                    spawn_probe(&mut set, addr.clone(), None, false);
                }
            }
        }
        let lan_udp_defer_sleep =
            tokio::time::sleep(Duration::from_millis(if lan_udp_launched { 0 } else { 150 }));
        tokio::pin!(lan_udp_defer_sleep);
        let mut lan_beacon_pending = !target_for_p2p.trim().is_empty();
        if !lan_beacon_pending {
            p2p_diag_for_direct
                .lan_beacon_state
                .store(3, std::sync::atomic::Ordering::Relaxed);
        }
        let target_for_lan_beacon = target_for_p2p.clone();
        let lan_beacon_fut = async move {
            crate::discovery::probe_lan_peer_instant(&target_for_lan_beacon, &hint_lan_addrs, 240)
                .await
        };
        tokio::pin!(lan_beacon_fut);

        let initial_tier1_hold_ms = compute_initial_tier1_hold_ms(
            locality,
            has_same_subnet_v4,
            has_routed_campus_v4,
            !lan_only_direct.is_empty(),
            lan_beacon_pending,
            has_local_lan_nic,
            generic_home_overlap_only,
        );
        let mut wan_launched = initial_tier1_hold_ms == 0;
        if wan_launched {
            for addr in &wan_direct {
                if tried.insert(addr.clone()) {
                    spawn_probe(&mut set, addr.clone(), None, false);
                }
            }
        }
        let wan_defer_sleep = tokio::time::sleep(Duration::from_millis(initial_tier1_hold_ms));
        tokio::pin!(wan_defer_sleep);

        // Tier 2 (`wan_direct` + Active Firewall-Piercing LAN/WAN `PunchHoleRequest`, ZERO Relay calls):
        let want_wan_punch = (has_cloud_token || sh_for_p2p.is_some()) && udp_punch_ok;
        let mut punch_pending = wan_launched && want_wan_punch;
        let wan_direct_for_punch = wan_direct.clone();
        let punch_fut = {
            let cloud_p = cloud_for_p2p;
            let tok_p = tok_for_p2p.clone();
            let sh_p = sh_for_p2p;
            let dname_punch = dname_for_p2p.clone();
            let os_punch = os_for_p2p.clone();
            let target_punch = target_for_p2p.clone();
            let my_prefixes_punch = my_lan_prefixes_for_p2p;
            let diag_punch = Arc::clone(&p2p_diag_for_direct);
            let prflx_tx_punch = prflx_tx.clone();
            let simul_ws_tx_punch = simul_ws_tx.clone();
            let verified_store_punch = Arc::clone(&verified_udp_store);
            async move {
                #[cfg(feature = "cloud")]
                let cloud_auth = cloud_p
                    .zip(tok_p.filter(|s| !s.trim().is_empty()));
                #[cfg(not(feature = "cloud"))]
                let cloud_auth: Option<(&(), String)> = {
                    let _ = (cloud_p, tok_p);
                    None
                };
                if cloud_auth.is_none() && sh_p.is_none() {
                    return (Vec::new(), None, None, None, Vec::new(), Vec::new());
                }
                #[cfg(feature = "cloud")]
                if let Some((ref c, _)) = cloud_auth {
                    sync_cached_official_relay_stun_endpoints(&c.base_url);
                }
                let extra_stun = sh_p
                    .as_ref()
                    .and_then(|s| crate::preflight::ws_url_to_stun_host_port(&s.ws_url));
                let target_is_loopback = sh_p
                    .as_ref()
                    .is_some_and(|s| is_ws_endpoint_loopback(&s.ws_url));
                // Bind and keep listening local IPv4 + IPv6 TCP sockets alive across the entire
                // `direct_p2p_fut` window so OS kernels keep pinholes open instead of sending TCP RST
                // if host probes arrive first.
                let (ctrl_punch_port, ctrl_punch_listener_v4) = tokio::net::TcpSocket::new_v4()
                    .and_then(|s| {
                        set_tcp_simul_open_reuse(&s);
                        s.bind("0.0.0.0:0".parse().unwrap())?;
                        let port = s.local_addr()?.port();
                        let listener = s.listen(8)?;
                        Ok((port, Some(Arc::new(listener))))
                    })
                    .unwrap_or((0, None));
                fn bind_ctrl_v6_tcp_punch_listener(
                    ctrl_punch_port: u16,
                ) -> Option<(u16, Arc<tokio::net::TcpListener>)> {
                    let s6 = socket2::Socket::new(
                        socket2::Domain::IPV6,
                        socket2::Type::STREAM,
                        Some(socket2::Protocol::TCP),
                    )
                    .ok()?;
                    let _ = s6.set_only_v6(true);
                    let _ = s6.set_reuse_address(true);
                    #[cfg(all(unix, not(target_os = "solaris"), not(target_os = "illumos")))]
                    {
                        use std::os::fd::AsRawFd;
                        let on: libc::c_int = 1;
                        // SAFETY: `s6` owns a valid socket fd and `on` is a valid stack `c_int`.
                        unsafe {
                            let _ = libc::setsockopt(
                                s6.as_raw_fd(),
                                libc::SOL_SOCKET,
                                libc::SO_REUSEPORT,
                                (&on as *const libc::c_int).cast::<libc::c_void>(),
                                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
                            );
                        }
                    }
                    let pref_v6 = if ctrl_punch_port >= 1024 {
                        ctrl_punch_port
                    } else {
                        0
                    };
                    let bound = (pref_v6 > 0
                        && s6
                            .bind(&std::net::SocketAddr::from(([0u16; 8], pref_v6)).into())
                            .is_ok())
                        || s6
                            .bind(&std::net::SocketAddr::from(([0u16; 8], 0)).into())
                            .is_ok();
                    if !bound {
                        return None;
                    }
                    s6.listen(8).ok()?;
                    s6.set_nonblocking(true).ok()?;
                    let std_l: std::net::TcpListener = s6.into();
                    let port = std_l.local_addr().ok()?.port();
                    let tok_l = tokio::net::TcpListener::from_std(std_l).ok()?;
                    Some((port, Arc::new(tok_l)))
                }

                fn bind_ctrl_v4_wan_punch_udp(
                    target_is_loopback: bool,
                ) -> Option<Arc<tokio::net::UdpSocket>> {
                    let s2 = socket2::Socket::new(
                        socket2::Domain::IPV4,
                        socket2::Type::DGRAM,
                        Some(socket2::Protocol::UDP),
                    )
                    .ok()?;
                    let sref = socket2::SockRef::from(&s2);
                    crate::discovery::disable_windows_udp_connreset_raw(&sref);
                    let _ = s2.set_reuse_address(true);
                    #[cfg(unix)]
                    let _ = s2.set_reuse_port(true);
                    if !crate::p2p_config::is_relay_dscp_disabled() {
                        let _ = s2.set_tos_v4(0x88);
                    }
                    // Always bind an ephemeral local port `0` for outbound controller WAN punch
                    // sockets so we never hijack `HostUdpMux`'s `17582` listener on Windows or
                    // TUN-active Unix hosts (or split STUN replies across concurrent controller
                    // sessions). Bidirectional UPnP / manual-forwarded punching already reuses
                    // `active_mux_for_punch` directly.
                    let mut bound_phys = false;
                    let tun_active = crate::discovery::is_any_tun_adapter_active();
                    let has_android_net =
                        !crate::p2p::android_net::current_android_networks().is_empty();
                    let allow_phys_pin =
                        !cfg!(target_os = "android") || has_android_net || !tun_active;
                    let allow_os_if_pin = !cfg!(target_os = "android") || !tun_active;
                    let wan_probe_v4 = std::net::IpAddr::V4(std::net::Ipv4Addr::new(1, 1, 1, 1));
                    if !target_is_loopback && allow_phys_pin {
                        if let Some((local_v4, if_idx)) =
                            crate::discovery::find_primary_physical_egress_v4_for_target_if_tun_active(
                                std::net::Ipv4Addr::new(1, 1, 1, 1),
                            )
                        {
                            let android_net_bound =
                                crate::p2p::android_net::bind_sockref_to_android_network(
                                    &sref,
                                    Some(std::net::IpAddr::V4(local_v4)),
                                    Some(wan_probe_v4),
                                    true,
                                );
                            if !cfg!(target_os = "android") || !tun_active || android_net_bound {
                                if allow_os_if_pin && !android_net_bound {
                                    crate::discovery::bind_ipv4_socket_to_interface(&sref, if_idx);
                                }
                                let phys_bind_sa: std::net::SocketAddr = (local_v4, 0).into();
                                if s2.bind(&phys_bind_sa.into()).is_ok() {
                                    bound_phys = true;
                                } else if allow_os_if_pin && !android_net_bound {
                                    crate::discovery::bind_ipv4_socket_to_interface(&sref, None);
                                }
                            }
                        }
                        if !bound_phys && cfg!(target_os = "android") && has_android_net {
                            let _ = crate::p2p::android_net::bind_sockref_to_android_network(
                                &sref,
                                None,
                                Some(wan_probe_v4),
                                true,
                            );
                        }
                    }
                    if !bound_phys {
                        let bind_any: std::net::SocketAddr = ([0, 0, 0, 0], 0).into();
                        s2.bind(&bind_any.into()).ok()?;
                    }
                    let std_u: std::net::UdpSocket = s2.into();
                    crate::udp_fast::tune_udp_socket_buffers(&std_u);
                    std_u.set_nonblocking(true).ok()?;
                    tokio::net::UdpSocket::from_std(std_u).ok().map(Arc::new)
                }

                fn bind_ctrl_v6_wan_punch_udp(
                    target_is_loopback: bool,
                    preferred_global_v6: Option<std::net::Ipv6Addr>,
                ) -> Option<Arc<tokio::net::UdpSocket>> {
                    let s6 = socket2::Socket::new(
                        socket2::Domain::IPV6,
                        socket2::Type::DGRAM,
                        Some(socket2::Protocol::UDP),
                    )
                    .ok()?;
                    let _ = s6.set_only_v6(true);
                    let _ = s6.set_reuse_address(true);
                    #[cfg(unix)]
                    let _ = s6.set_reuse_port(true);
                    let sref = socket2::SockRef::from(&s6);
                    let mut bound_phys_v6 = false;
                    let tun_active = crate::discovery::is_any_tun_adapter_active();
                    let has_android_net =
                        !crate::p2p::android_net::current_android_networks().is_empty();
                    let allow_phys_pin =
                        !cfg!(target_os = "android") || has_android_net || !tun_active;
                    let allow_os_if_pin = !cfg!(target_os = "android") || !tun_active;
                    let wan_probe_v6 = std::net::IpAddr::V6(std::net::Ipv6Addr::new(
                        0x2606, 0x4700, 0x4700, 0, 0, 0, 0, 0x1111,
                    ));
                    if !target_is_loopback {
                        let phys_egress_v6 = if allow_phys_pin {
                            crate::discovery::find_primary_physical_egress_v6_if_tun_active()
                        } else {
                            None
                        };
                        if let Some(pref_v6) = preferred_global_v6 {
                            let android_net_bound =
                                crate::p2p::android_net::bind_sockref_to_android_network(
                                    &sref,
                                    Some(std::net::IpAddr::V6(pref_v6)),
                                    Some(wan_probe_v6),
                                    true,
                                );
                            if !cfg!(target_os = "android") || !tun_active || android_net_bound {
                                if allow_os_if_pin
                                    && !android_net_bound
                                    && let Some((_, if_idx)) = phys_egress_v6
                                {
                                    crate::discovery::bind_ipv6_socket_to_interface(&sref, if_idx);
                                }
                                let pref_bind_sa: std::net::SocketAddr = (pref_v6, 0).into();
                                if s6.bind(&pref_bind_sa.into()).is_ok() {
                                    bound_phys_v6 = true;
                                } else if allow_os_if_pin
                                    && !android_net_bound
                                    && phys_egress_v6.is_some()
                                {
                                    crate::discovery::bind_ipv6_socket_to_interface(&sref, None);
                                }
                            }
                        }
                        if !bound_phys_v6
                            && let Some((local_v6, if_idx)) = phys_egress_v6
                        {
                            let android_net_bound =
                                crate::p2p::android_net::bind_sockref_to_android_network(
                                    &sref,
                                    Some(std::net::IpAddr::V6(local_v6)),
                                    Some(wan_probe_v6),
                                    true,
                                );
                            if !cfg!(target_os = "android") || !tun_active || android_net_bound {
                                if allow_os_if_pin && !android_net_bound {
                                    crate::discovery::bind_ipv6_socket_to_interface(&sref, if_idx);
                                }
                                let phys_bind_sa: std::net::SocketAddr = (local_v6, 0).into();
                                if s6.bind(&phys_bind_sa.into()).is_ok() {
                                    bound_phys_v6 = true;
                                } else if allow_os_if_pin && !android_net_bound {
                                    crate::discovery::bind_ipv6_socket_to_interface(&sref, None);
                                }
                            }
                        }
                        if !bound_phys_v6 && cfg!(target_os = "android") && has_android_net {
                            let _ = crate::p2p::android_net::bind_sockref_to_android_network(
                                &sref,
                                None,
                                Some(wan_probe_v6),
                                true,
                            );
                        }
                    }
                    if !bound_phys_v6 {
                        let bind_any_v6: std::net::SocketAddr = ([0u16; 8], 0).into();
                        s6.bind(&bind_any_v6.into()).ok()?;
                    }
                    let std_u6: std::net::UdpSocket = s6.into();
                    crate::udp_fast::tune_udp_socket_buffers(&std_u6);
                    std_u6.set_nonblocking(true).ok()?;
                    tokio::net::UdpSocket::from_std(std_u6).ok().map(Arc::new)
                }

                let (ctrl_punch_port_v6, ctrl_punch_listener_v6) = if allow_ipv6_ctrl {
                    bind_ctrl_v6_tcp_punch_listener(ctrl_punch_port)
                        .map(|(p, l)| (p, Some(l)))
                        .unwrap_or((0, None))
                } else {
                    (0, None)
                };
                let mut ctrl_tcp_listeners_keepalive: Vec<Arc<tokio::net::TcpListener>> =
                    Vec::with_capacity(2);
                if let Some(ref l4) = ctrl_punch_listener_v4 {
                    ctrl_tcp_listeners_keepalive.push(Arc::clone(l4));
                }
                if let Some(ref l6) = ctrl_punch_listener_v6 {
                    ctrl_tcp_listeners_keepalive.push(Arc::clone(l6));
                }
                let mut controller_addrs: Vec<String> = Vec::new();

                // 1. Dedicated physical-NIC LAN UDP punch sockets (separate from WAN STUN `ctrl_punch_udp`
                //    so `take_punched_client_socket` never steals the LAN socket for a WAN dial or vice versa).
                //    Advertising `udp://<lan_ip>:<lan_udp_port>` makes the remote Windows/macOS host's
                //    `HostUdpMux` fire an outbound UDP packet on the local LAN, opening a stateful
                //    Windows Defender Firewall allow rule with zero UAC elevation and zero NAT hairpinning!
                let mut ctrl_lan_punch_udps: Vec<(
                    crate::discovery::PhysicalLanIfaceV4,
                    Arc<tokio::net::UdpSocket>,
                )> = Vec::new();
                for iface in crate::discovery::collect_all_physical_lan_ifaces_v4()
                    .into_iter()
                    .take(2)
                {
                    if let Some(lsock) = crate::discovery::bind_physical_lan_udp_for_iface(&iface)
                        && let Ok(local_sa) = lsock.local_addr()
                        && local_sa.port() >= 1024
                    {
                        let lan_udp_cand = format!("udp://{}:{}", iface.ip, local_sa.port());
                        if !controller_addrs.contains(&lan_udp_cand) {
                            controller_addrs.push(lan_udp_cand);
                        }
                        if ctrl_punch_port >= 1024 {
                            let lan_tcp_cand = format!("{}:{ctrl_punch_port}", iface.ip);
                            if !controller_addrs.contains(&lan_tcp_cand) {
                                controller_addrs.push(lan_tcp_cand);
                            }
                        }
                        ctrl_lan_punch_udps.push((iface, Arc::new(lsock)));
                    }
                }

                // 2. Separate persistent reusable controller WAN IPv4 & IPv6 UDP sockets for STUN & punch
                let active_mux_for_punch = if crate::p2p_config::has_manual_or_upnp_mapping() {
                    crate::udp_fast::active_host_udp_mux()
                } else {
                    None
                };
                if crate::p2p_config::has_manual_or_upnp_mapping() {
                    let known_pub_v4 = my_public_wan_v4s.first().copied();
                    let bound_p = active_mux_for_punch
                        .as_ref()
                        .map(|m| m.local_port)
                        .unwrap_or_else(crate::p2p_config::effective_krp_port);
                    for manual in
                        crate::p2p_config::resolve_manual_wan_advertised_addrs(bound_p, known_pub_v4)
                            .await
                    {
                        if manual.starts_with("udp://") && !controller_addrs.contains(&manual) {
                            controller_addrs.push(manual);
                        }
                    }
                    for mapped in crate::portmap::active_portmap_wan_addrs() {
                        if mapped.starts_with("udp://") && !controller_addrs.contains(&mapped) {
                            controller_addrs.push(mapped);
                        }
                    }
                }
                let mut local_addrs_for_v6 = if allow_ipv6_ctrl {
                    crate::discovery::detect_local_lan_ips(0)
                } else {
                    Vec::new()
                };
                if allow_ipv6_ctrl {
                    for g6 in crate::discovery::detect_global_direct_ipv6_ips(0) {
                        if !local_addrs_for_v6.contains(&g6) {
                            local_addrs_for_v6.push(g6);
                        }
                    }
                }
                let primary_global_v6 = local_addrs_for_v6.iter().find_map(|local_a| {
                    let sa = local_a.parse::<std::net::SocketAddr>().ok()?;
                    match sa.ip() {
                        std::net::IpAddr::V6(v6)
                            if crate::discovery::is_global_unicast_ipv6(v6) =>
                        {
                            Some(v6)
                        }
                        _ => None,
                    }
                });
                let ctrl_punch_udp = bind_ctrl_v4_wan_punch_udp(target_is_loopback);
                let ctrl_punch_udp_v6 = if allow_ipv6_ctrl {
                    bind_ctrl_v6_wan_punch_udp(target_is_loopback, primary_global_v6)
                } else {
                    None
                };

                let stun_t0 = Instant::now();
                let punch_stun_timeout = compute_punch_stun_timeout(
                    locality,
                    has_same_subnet_v4 && !ctrl_lan_punch_udps.is_empty(),
                    stun_timeout_dur,
                    tun_active,
                    direct_only,
                );
                let mut ctrl_nat_report = if let Some(ref psock) = ctrl_punch_udp {
                    crate::preflight::discover_stun_report_on_udp_socket_with_extra(
                        psock,
                        extra_stun.as_deref(),
                        punch_stun_timeout,
                    )
                    .await
                } else {
                    let mapped_addrs: Vec<std::net::SocketAddr> =
                        crate::preflight::discover_stun_mapped_addr(0, punch_stun_timeout)
                            .await
                            .into_iter()
                            .collect();
                    crate::preflight::NatProbeReport {
                        behavior: if mapped_addrs.is_empty() {
                            crate::preflight::NatBehaviorKind::Unknown
                        } else {
                            crate::preflight::NatBehaviorKind::Cone
                        },
                        stride: 0,
                        mapped_addrs,
                        hairpin: crate::preflight::HairpinSupport::Unknown,
                    }
                };
                let discovered_stun_cands = ctrl_nat_report.mapped_addrs.clone();
                let ctrl_pub_v4 = discovered_stun_cands.first().and_then(|sa| match sa.ip() {
                    std::net::IpAddr::V4(v4) if crate::portmap::is_routable_wan_ipv4(v4) => {
                        Some(v4)
                    }
                    _ => None,
                });
                let same_wan_with_peer_direct = !target_is_loopback
                    && ctrl_pub_v4.is_some_and(|my_v4| {
                        wan_direct_for_punch.iter().any(|cand| {
                            let body = cand.strip_prefix("udp://").unwrap_or(cand.as_str());
                            body.parse::<std::net::SocketAddr>()
                                .is_ok_and(|sa| sa.ip() == std::net::IpAddr::V4(my_v4))
                        })
                    });
                if same_wan_with_peer_direct
                    && ctrl_nat_report.hairpin == crate::preflight::HairpinSupport::Unknown
                    && let Some(ref psock) = ctrl_punch_udp
                    && let Some(first_stun) = discovered_stun_cands.first()
                {
                    ctrl_nat_report.hairpin = crate::preflight::probe_udp_hairpin_on_socket(
                        psock,
                        *first_stun,
                        Duration::from_millis(45),
                    )
                    .await;
                }
                let ctrl_nat_hint = crate::udp_fast::PeerNatHint {
                    behavior: ctrl_nat_report.behavior,
                    stride: ctrl_nat_report.stride,
                    hairpin: ctrl_nat_report.hairpin,
                };
                diag_punch.stun_cands.store(
                    discovered_stun_cands.len(),
                    std::sync::atomic::Ordering::Relaxed,
                );
                diag_punch.stun_ms.store(
                    stun_t0.elapsed().as_millis() as u64,
                    std::sync::atomic::Ordering::Relaxed,
                );
                for stun_addr in &discovered_stun_cands {
                    let udp_cand = format!("udp://{stun_addr}");
                    if !controller_addrs.contains(&udp_cand) {
                        controller_addrs.push(udp_cand);
                    }
                }
                if let Some(first_stun) = discovered_stun_cands.first() {
                    let first_str = first_stun.to_string();
                    if !controller_addrs.contains(&first_str) {
                        controller_addrs.push(first_str);
                    }
                    if ctrl_punch_port >= 1024 {
                        let tcp_cand = std::net::SocketAddr::new(first_stun.ip(), ctrl_punch_port)
                            .to_string();
                        if !controller_addrs.contains(&tcp_cand) {
                            controller_addrs.push(tcp_cand);
                        }
                    }
                }
                if allow_ipv6_ctrl {
                    let v6_udp_port = ctrl_punch_udp_v6
                        .as_ref()
                        .and_then(|s| s.local_addr().ok())
                        .map(|a| a.port())
                        .unwrap_or(0);
                    for local_a in &local_addrs_for_v6 {
                        if let Ok(sa) = local_a.parse::<std::net::SocketAddr>()
                            && let std::net::IpAddr::V6(v6) = sa.ip()
                        {
                            if crate::discovery::is_global_unicast_ipv6(v6) && v6_udp_port >= 1024 {
                                let udp6 = format!("udp://[{v6}]:{v6_udp_port}");
                                if !controller_addrs.contains(&udp6) {
                                    controller_addrs.push(udp6);
                                }
                            }
                            if ctrl_punch_port_v6 >= 1024 {
                                let tcp6 = format!("[{v6}]:{ctrl_punch_port_v6}");
                                if !controller_addrs.contains(&tcp6) {
                                    controller_addrs.push(tcp6);
                                }
                            }
                        }
                    }
                }
                if ctrl_punch_port >= 1024 {
                    let proxy_active =
                        crate::discovery::find_primary_physical_egress_v4_if_tun_active().is_some()
                            || has_system_http_proxy_env();
                    if discovered_stun_cands.is_empty() && !proxy_active {
                        #[allow(unused_mut)]
                        let mut used_cloud_whoami = false;
                        #[cfg(feature = "cloud")]
                        if let Some((ref c, _)) = cloud_auth
                            && let Some(ip_str) = c.cached_whoami_nonblocking()
                            && let Ok(ip) = ip_str.parse::<std::net::IpAddr>()
                        {
                            used_cloud_whoami = true;
                            if ip.is_ipv4() {
                                let cand = std::net::SocketAddr::new(ip, ctrl_punch_port).to_string();
                                if !controller_addrs.contains(&cand) {
                                    controller_addrs.push(cand);
                                }
                            } else if allow_ipv6_ctrl && ctrl_punch_port_v6 >= 1024 {
                                let cand = std::net::SocketAddr::new(ip, ctrl_punch_port_v6).to_string();
                                if !controller_addrs.contains(&cand) {
                                    controller_addrs.push(cand);
                                }
                            }
                        }
                        if !used_cloud_whoami
                            && let Some(obs_v4) = cached_self_hosted_observed_public_ipv4()
                        {
                            let cand = std::net::SocketAddr::new(
                                std::net::IpAddr::V4(obs_v4),
                                ctrl_punch_port,
                            )
                            .to_string();
                            if !controller_addrs.contains(&cand) {
                                controller_addrs.push(cand);
                            }
                        }
                    }
                }
                let punch_token = {
                    let t = rand::random::<u64>();
                    if t == 0 { 1 } else { t }
                };
                let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
                let (stop_rx_guard_tx, stop_rx_guard_rx) = tokio::sync::watch::channel(false);
                let prflx_latch = DualStackPrflxLatch::new();
                let prflx_v4_found_tx = prflx_latch.v4_sender();
                let mut prflx_v4_found_rx = prflx_latch.v4_receiver();
                let prflx_v6_found_tx = prflx_latch.v6_sender();
                let prflx_v6_found_rx = prflx_latch.v6_receiver();
                struct MuxWaiterCleanup {
                    mux: Option<Arc<crate::udp_fast::HostUdpMux>>,
                    token: u64,
                }
                impl Drop for MuxWaiterCleanup {
                    fn drop(&mut self) {
                        if let Some(ref m) = self.mux {
                            m.unregister_outbound_punch_waiter(self.token);
                        }
                    }
                }
                let _mux_waiter_cleanup = MuxWaiterCleanup {
                    mux: active_mux_for_punch.clone(),
                    token: punch_token,
                };
                let mut mux_prflx_task_guard = AbortOnDrop(active_mux_for_punch.as_ref().map(|mux: &Arc<crate::udp_fast::HostUdpMux>| {
                    let mut mux_rx = mux.register_outbound_punch_waiter(punch_token);
                    let mux_c = Arc::clone(mux);
                    let prflx_tx_m = prflx_tx_punch.clone();
                    let found_v4_tx_m = prflx_v4_found_tx.clone();
                    let found_v6_tx_m = prflx_v6_found_tx.clone();
                    let diag_m = Arc::clone(&diag_punch);
                    let verified_store_mux = Arc::clone(&verified_store_punch);
                    let mut stop_m = stop_rx.clone();
                    tokio::spawn(async move {
                        let mut got_v4: Option<std::net::SocketAddr> = None;
                        let mut got_v6: Option<std::net::SocketAddr> = None;
                        loop {
                            let src: std::net::SocketAddr = tokio::select! {
                                res = stop_m.changed() => {
                                    if res.is_err() || *stop_m.borrow() {
                                        return (got_v4, got_v6);
                                    }
                                    continue;
                                }
                                r = mux_rx.recv() => match r {
                                    Some(sa) => sa,
                                    None => return (got_v4, got_v6),
                                }
                            };
                            if src.port() == 0
                                || src.ip().is_unspecified()
                                || src.ip().is_multicast()
                                || (src.ip().is_loopback() && !target_is_loopback)
                            {
                                continue;
                            }
                            diag_m.mark_prflx_arrived(src);
                            verified_store_mux.insert_mux_path(
                                src,
                                Arc::clone(&mux_c),
                                Some(punch_token),
                            );
                            let _ = prflx_tx_m.send(src);
                            if src.is_ipv4() {
                                if got_v4.is_none() {
                                    got_v4 = Some(src);
                                }
                                let _ = found_v4_tx_m.send_if_modified(|cur| {
                                    if cur.is_none() {
                                        *cur = Some(src);
                                        true
                                    } else {
                                        false
                                    }
                                });
                            } else {
                                if got_v6.is_none() {
                                    got_v6 = Some(src);
                                }
                                let _ = found_v6_tx_m.send_if_modified(|cur| {
                                    if cur.is_none() {
                                        *cur = Some(src);
                                        true
                                    } else {
                                        false
                                    }
                                });
                            }
                            if got_v4.is_some() && got_v6.is_some() {
                                return (got_v4, got_v6);
                            }
                        }
                    })
                }));
                let initial_known_wan_ips: HashSet<std::net::IpAddr> = wan_direct_for_punch
                    .iter()
                    .filter_map(|cand| {
                        cand.strip_prefix("udp://")
                            .unwrap_or(cand.as_str())
                            .parse::<std::net::SocketAddr>()
                            .ok()
                            .map(|sa| sa.ip())
                    })
                    .collect();
                let (stop_v6_rx_tx, stop_v6_rx_rx) = tokio::sync::watch::channel(false);
                let mut rx_abort_guard = AbortOnDrop(ctrl_punch_udp.as_ref().map(|wan_psock| {
                    spawn_prflx_udp_listener_task_with_store(
                        Arc::clone(wan_psock),
                        PrflxUdpListenerConfig {
                            punch_token,
                            known_wan_ips: initial_known_wan_ips.clone(),
                            target_is_loopback,
                            prflx_tx: prflx_tx_punch.clone(),
                            found_tx: prflx_v4_found_tx.clone(),
                            stop_rx: stop_rx_guard_rx,
                            prflx_arrived_flag: Some(Arc::clone(&diag_punch.prflx_arrived)),
                        },
                        Some(Arc::clone(&verified_store_punch)),
                    )
                }));
                let mut rx_v6_abort_guard =
                    AbortOnDrop(ctrl_punch_udp_v6.as_ref().map(|v6_psock| {
                        spawn_prflx_udp_listener_task_with_store(
                            Arc::clone(v6_psock),
                            PrflxUdpListenerConfig {
                                punch_token,
                                known_wan_ips: initial_known_wan_ips,
                                target_is_loopback,
                                prflx_tx: prflx_tx_punch.clone(),
                                found_tx: prflx_v6_found_tx.clone(),
                                stop_rx: stop_v6_rx_rx,
                                prflx_arrived_flag: Some(Arc::clone(&diag_punch.prflx_arrived)),
                            },
                            Some(Arc::clone(&verified_store_punch)),
                        )
                    }));

                let mut extra: Vec<String> = Vec::new();
                let mut ready_ext = kuku_proto::KrpExtBag::new();
                let mut punch_ready_primary_udp: HashSet<String> = HashSet::new();
                let apply_sh_resp =
                    |sh_resp: SelfHostedPunchResponse,
                     extra: &mut Vec<String>,
                     ready_ext: &mut kuku_proto::KrpExtBag,
                     punch_ready_primary_udp: &mut HashSet<String>| {
                        *extra = sh_resp.host_addrs;
                        for a in extra.iter() {
                            if a.starts_with("udp://") {
                                punch_ready_primary_udp.insert(a.clone());
                            }
                        }
                        if ready_ext.is_empty() {
                            *ready_ext = sh_resp.ext;
                        }
                        if let Some(peer_meta) = sh_resp.peer {
                            for l in peer_meta.lan_addrs {
                                if !extra.contains(&l) {
                                    extra.push(l);
                                }
                            }
                            for w in peer_meta.wan_addrs {
                                if !extra.contains(&w) {
                                    extra.push(w);
                                }
                            }
                        }
                    };
                #[cfg(feature = "cloud")]
                if let (Some((c, tok)), Some(sh)) = (&cloud_auth, sh_p.as_ref()) {
                    let cloud_cands = controller_addrs.clone();
                    let sh_cands = controller_addrs;
                    let cloud_punch_fut = tokio::time::timeout(
                        Duration::from_millis(2200),
                        c.request_punch_hole_payload_with_options(
                            tok,
                            &did_for_p2p,
                            &dname_punch,
                            &os_punch,
                            &target_punch,
                            cloud_cands,
                            punch_token,
                            ctrl_nat_hint,
                        ),
                    );
                    let sh_punch_fut = request_self_hosted_punch_hole_with_nat_hint(
                        sh,
                        &did_for_p2p,
                        &target_punch,
                        sh_cands,
                        direct_only,
                        punch_token,
                        ctrl_nat_hint,
                    );
                    tokio::pin!(cloud_punch_fut);
                    tokio::pin!(sh_punch_fut);
                    tokio::select! {
                        cloud_res = &mut cloud_punch_fut => {
                            if let Ok(Ok(payload)) = cloud_res && !payload.host_addrs.is_empty() {
                                extra = payload.host_addrs;
                                ready_ext = payload.ext;
                                for a in &extra {
                                    if a.starts_with("udp://") {
                                        punch_ready_primary_udp.insert(a.clone());
                                    }
                                }
                            } else if let Ok(sh_resp) = sh_punch_fut.await {
                                apply_sh_resp(sh_resp, &mut extra, &mut ready_ext, &mut punch_ready_primary_udp);
                            }
                        }
                        sh_res = &mut sh_punch_fut => {
                            if let Ok(sh_resp) = sh_res && !sh_resp.host_addrs.is_empty() {
                                apply_sh_resp(sh_resp, &mut extra, &mut ready_ext, &mut punch_ready_primary_udp);
                            } else if let Ok(Ok(payload)) = cloud_punch_fut.await {
                                extra = payload.host_addrs;
                                ready_ext = payload.ext;
                                for a in &extra {
                                    if a.starts_with("udp://") {
                                        punch_ready_primary_udp.insert(a.clone());
                                    }
                                }
                            }
                        }
                    }
                } else if let Some((c, tok)) = cloud_auth {
                    if let Ok(Ok(payload)) = tokio::time::timeout(
                        Duration::from_millis(2200),
                        c.request_punch_hole_payload_with_options(
                            &tok,
                            &did_for_p2p,
                            &dname_punch,
                            &os_punch,
                            &target_punch,
                            controller_addrs,
                            punch_token,
                            ctrl_nat_hint,
                        ),
                    )
                    .await
                    {
                        extra = payload.host_addrs;
                        ready_ext = payload.ext;
                        for a in &extra {
                            if a.starts_with("udp://") {
                                punch_ready_primary_udp.insert(a.clone());
                            }
                        }
                    }
                } else if let Some(ref sh) = sh_p
                    && let Ok(sh_resp) = request_self_hosted_punch_hole_with_nat_hint(
                        sh,
                        &did_for_p2p,
                        &target_punch,
                        controller_addrs,
                        direct_only,
                        punch_token,
                        ctrl_nat_hint,
                    )
                    .await
                {
                    apply_sh_resp(sh_resp, &mut extra, &mut ready_ext, &mut punch_ready_primary_udp);
                }
                #[cfg(not(feature = "cloud"))]
                {
                    let _ = (&cloud_auth, &did_for_p2p, &dname_punch, &os_punch);
                    if let Some(ref sh) = sh_p
                        && let Ok(sh_resp) = request_self_hosted_punch_hole_with_nat_hint(
                            sh,
                            &did_for_p2p,
                            &target_punch,
                            controller_addrs,
                            direct_only,
                            punch_token,
                            ctrl_nat_hint,
                        )
                        .await
                    {
                        apply_sh_resp(sh_resp, &mut extra, &mut ready_ext, &mut punch_ready_primary_udp);
                    }
                }
                let host_nat_hint = decode_nat_hint_from_ext(&ready_ext);
                if let Some(remote_ice_v2) =
                    kuku_proto::P2pIceEnvelopeV2::decode_from_ext_bag(&ready_ext)
                {
                    let local_snap =
                        crate::p2p::env::NetworkEnvManager::global().current_snapshot();
                    let local_typed = crate::p2p::candidate::gather_local_candidates(
                        &local_snap,
                        0,
                        0,
                        true,
                        allow_ipv6_ctrl,
                        &[],
                        &[],
                        &[],
                        &[],
                    );
                    let local_ice_v2 = crate::p2p::candidate::build_ice_envelope_v2(
                        &local_snap,
                        Some(punch_token),
                        ctrl_nat_report.behavior,
                        ctrl_nat_report.stride,
                        ctrl_nat_report.hairpin,
                        &local_typed,
                    );
                    if local_ice_v2.indicates_same_physical_lan(&remote_ice_v2) {
                        diag_punch
                            .verified_same_lan
                            .store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                }
                if host_nat_hint.stride != 0 && host_nat_hint.stride.unsigned_abs() <= 64 {
                    for cand in &extra {
                        let raw = cand.strip_prefix("udp://").unwrap_or(cand.as_str());
                        if let Ok(sa) = raw.parse::<std::net::SocketAddr>()
                            && let std::net::IpAddr::V4(v4) = sa.ip()
                            && crate::ws::is_public_unicast_ipv4(v4)
                        {
                            crate::udp_stream::record_peer_nat_stride(
                                std::net::IpAddr::V4(v4),
                                host_nat_hint.stride,
                            );
                        }
                    }
                }
                diag_punch
                    .punch_ready_cands
                    .store(extra.len(), std::sync::atomic::Ordering::Relaxed);
                if allow_ipv6_ctrl && enable_udp_punch_flag {
                    let snapshot_extra = extra.clone();
                    for cand in snapshot_extra {
                        if !cand.starts_with("udp://")
                            && let Ok(sa) = cand.parse::<std::net::SocketAddr>()
                            && let std::net::IpAddr::V6(v6) = sa.ip()
                            && crate::discovery::is_global_unicast_ipv6(v6)
                            && sa.port() >= 1024
                        {
                            let synth_v6_udp = format!("udp://{sa}");
                            if !extra.contains(&synth_v6_udp) {
                                extra.push(synth_v6_udp);
                            }
                        }
                    }
                }
                extra = crate::discovery::cap_ipv6_addrs_per_64_prefix(extra, 2);
                extra.sort_by_key(|a| {
                    let stripped = a.strip_prefix("udp://").unwrap_or(a.as_str());
                    let is_udp_a = a.starts_with("udp://");
                    let is_punch_ready_udp = is_udp_a && punch_ready_primary_udp.contains(a);
                    stripped
                        .parse::<std::net::SocketAddr>()
                        .ok()
                        .map(|sa| match sa.ip() {
                            std::net::IpAddr::V4(v4)
                                if v4.is_private()
                                    && !crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                                    && (crate::discovery::find_local_physical_lan_bind_v4(v4)
                                        .is_some()
                                        || my_prefixes_punch.contains(&[
                                            v4.octets()[0],
                                            v4.octets()[1],
                                            v4.octets()[2],
                                        ])) =>
                            {
                                0u8
                            }
                            std::net::IpAddr::V4(v4)
                                if has_matching_routed_campus_rfc1918(v4, &my_prefixes_punch) =>
                            {
                                1u8
                            }
                            std::net::IpAddr::V4(v4)
                                if crate::discovery::is_cgnat_or_sdwan_ipv4(v4) =>
                            {
                                2u8
                            }
                            std::net::IpAddr::V6(_) => {
                                if is_udp_a { 2u8 } else { 3u8 }
                            }
                            _ => {
                                if is_punch_ready_udp && sa.port() != kuku_proto::DEFAULT_KRP_PORT {
                                    3u8
                                } else if is_punch_ready_udp {
                                    4u8
                                } else if is_udp_a {
                                    5u8
                                } else {
                                    6u8
                                }
                            }
                        })
                        .unwrap_or(7u8)
                });
                let mut all_host_cands = extra.clone();
                for w_cand in &wan_direct_for_punch {
                    if w_cand.starts_with("udp://") && !all_host_cands.contains(w_cand) {
                        all_host_cands.push(w_cand.clone());
                    } else if allow_ipv6_ctrl
                        && enable_udp_punch_flag
                        && let Ok(sa) = w_cand.parse::<std::net::SocketAddr>()
                        && let std::net::IpAddr::V6(v6) = sa.ip()
                        && crate::discovery::is_global_unicast_ipv6(v6)
                        && sa.port() >= 1024
                    {
                        let synth_w_v6 = format!("udp://{sa}");
                        if !all_host_cands.contains(&synth_w_v6) {
                            all_host_cands.push(synth_w_v6.clone());
                        }
                        if !extra.contains(&synth_w_v6) {
                            extra.push(synth_w_v6);
                        }
                    }
                }
                let ctrl_is_sym_hard =
                    ctrl_nat_report.behavior == crate::preflight::NatBehaviorKind::SymmetricHard;
                let ctrl_is_sym_easy = matches!(
                    ctrl_nat_report.behavior,
                    crate::preflight::NatBehaviorKind::SymmetricEasyInc
                        | crate::preflight::NatBehaviorKind::SymmetricEasyDec
                );
                let host_is_sym_hard =
                    host_nat_hint.behavior == crate::preflight::NatBehaviorKind::SymmetricHard;
                let host_is_sym_easy = matches!(
                    host_nat_hint.behavior,
                    crate::preflight::NatBehaviorKind::SymmetricEasyInc
                        | crate::preflight::NatBehaviorKind::SymmetricEasyDec
                );
                let both_sym_easy = ctrl_is_sym_easy && host_is_sym_easy;
                let host_tcp_simul_targets: Vec<std::net::SocketAddr> = all_host_cands
                    .iter()
                    .filter(|cand| !cand.starts_with("udp://"))
                    .filter_map(|cand| cand.parse::<std::net::SocketAddr>().ok())
                    .filter(|sa| sa.port() >= 1024)
                    .collect();
                let ctrl_tcp_simul_handles = if enable_tcp_simul_open_flag
                    && !ctrl_tcp_listeners_keepalive.is_empty()
                    && !host_tcp_simul_targets.is_empty()
                {
                    spawn_controller_tcp_simul_open_waiters_and_dialers(
                        &ctrl_tcp_listeners_keepalive,
                        ctrl_punch_port,
                        ctrl_punch_port_v6,
                        host_tcp_simul_targets,
                        allow_ipv6_ctrl,
                        target_is_loopback,
                        simul_ws_tx_punch.clone(),
                    )
                } else {
                    Vec::new()
                };
                let host_wan_v4_targets: Vec<std::net::SocketAddr> = all_host_cands
                    .iter()
                    .filter_map(|cand| {
                        let body = cand.strip_prefix("udp://")?;
                        let sa = body.parse::<std::net::SocketAddr>().ok()?;
                        if sa.port() < 1024 {
                            return None;
                        }
                        match sa.ip() {
                            std::net::IpAddr::V4(v4) if crate::ws::is_public_unicast_ipv4(v4) => {
                                Some(sa)
                            }
                            _ => None,
                        }
                    })
                    .collect();

                let same_wan_known_non_hairpin = same_wan_with_peer_direct
                    && (ctrl_nat_report.hairpin == crate::preflight::HairpinSupport::Unsupported
                        || host_nat_hint.hairpin == crate::preflight::HairpinSupport::Unsupported);
                let has_non_wan_v4_alt_path = !ctrl_lan_punch_udps.is_empty()
                    || all_host_cands.iter().any(|cand| {
                        let body = cand.strip_prefix("udp://").unwrap_or(cand.as_str());
                        body.parse::<std::net::SocketAddr>()
                            .is_ok_and(|sa| sa.is_ipv6() || !cand.starts_with("udp://"))
                    });
                let fast_converge_relay = crate::p2p::puncher::should_fast_converge_to_relay(
                    ctrl_nat_report.behavior,
                    host_nat_hint.behavior,
                    has_non_wan_v4_alt_path,
                );

                // EasyTier Birthday Paradox & Stride early catch window before tearing down rx_abort_guard
                let mut role1_birthday_guard = AbortOnDrop(
                    if !same_wan_known_non_hairpin && !target_is_loopback && !fast_converge_relay {
                        if ctrl_is_sym_hard && !host_is_sym_hard {
                            spawn_controller_birthday_role1_task(
                                host_wan_v4_targets.clone(),
                                punch_token,
                                target_is_loopback,
                                prflx_tx_punch.clone(),
                                prflx_v4_found_tx.clone(),
                                stop_rx.clone(),
                                Arc::clone(&verified_store_punch),
                            )
                        } else if both_sym_easy {
                            spawn_controller_role1_punch_task(
                                host_wan_v4_targets.clone(),
                                punch_token,
                                target_is_loopback,
                                prflx_tx_punch.clone(),
                                prflx_v4_found_tx.clone(),
                                stop_rx.clone(),
                                Some(32),
                                Some(host_nat_hint.stride),
                                Arc::clone(&verified_store_punch),
                            )
                        } else {
                            None
                        }
                    } else {
                        None
                    },
                );
                let _role2_spray_guard = AbortOnDrop(if !same_wan_known_non_hairpin
                    && host_is_sym_hard
                    && (ctrl_nat_report.behavior.is_easy_cone()
                        || ctrl_nat_report.behavior == crate::preflight::NatBehaviorKind::Unknown)
                    && !target_is_loopback
                    && let Some(ref wan_psock) = ctrl_punch_udp
                    && !host_wan_v4_targets.is_empty()
                {
                    Some(spawn_controller_birthday_role2_spray(
                        Arc::clone(wan_psock),
                        host_wan_v4_targets.clone(),
                        punch_token,
                        stop_rx.clone(),
                    ))
                } else {
                    None
                });

                // Fire an immediate wave-0 IPv4 stride/direct probe while rx_abort_guard is still
                // listening so fast SymmetricEasy / Cone IPv4 prflx responses latch before
                // dial_host_direct begins. Strictly gated on IPv4 `prflx_v4_found_rx` so an early
                // IPv6 `prflx` never aborts IPv4 punching!
                if prflx_v4_found_rx.borrow().is_none()
                    && !same_wan_known_non_hairpin
                    && !fast_converge_relay
                    && (ctrl_is_sym_hard
                        || host_is_sym_hard
                        || matches!(
                            host_nat_hint.behavior,
                            crate::preflight::NatBehaviorKind::SymmetricEasyInc
                                | crate::preflight::NatBehaviorKind::SymmetricEasyDec
                        ))
                {
                    if let Some(ref wan_psock) = ctrl_punch_udp
                        && !host_is_sym_hard
                    {
                        let wave0_pkt = crate::udp_stream::build_hole_punch_probe_with_token(
                            rand::random::<u64>(),
                            punch_token,
                        );
                        for host_udp_sa in host_wan_v4_targets.iter().take(4) {
                            let _ = wan_psock.send_to(&wave0_pkt, *host_udp_sa).await;
                            let pred_ports = if matches!(
                                host_nat_hint.behavior,
                                crate::preflight::NatBehaviorKind::SymmetricEasyInc
                                    | crate::preflight::NatBehaviorKind::SymmetricEasyDec
                            ) && host_nat_hint.stride != 0
                            {
                                crate::preflight::generate_stride_predicted_ports(
                                    host_udp_sa.port(),
                                    host_nat_hint.stride,
                                    6,
                                )
                            } else if ctrl_is_sym_easy {
                                // Do not burn extra SymmetricEasy local NAT ports on blind ±1/±2 neighbor spray.
                                Vec::new()
                            } else {
                                [1i32, -1, 2, -2]
                                    .into_iter()
                                    .filter_map(|d| {
                                        let np = i32::from(host_udp_sa.port()) + d;
                                        (1024..=65535).contains(&np).then_some(np as u16)
                                    })
                                    .collect()
                            };
                            for np in pred_ports {
                                let neighbor = std::net::SocketAddr::new(host_udp_sa.ip(), np);
                                let _ = wan_psock.send_to(&wave0_pkt, neighbor).await;
                            }
                        }
                    }
                    let catch_ms = if ctrl_is_sym_hard || host_is_sym_hard || both_sym_easy {
                        1200
                    } else {
                        120
                    };
                    let _ = tokio::time::timeout(
                        Duration::from_millis(catch_ms),
                        prflx_v4_found_rx.wait_for(|v| v.is_some()),
                    )
                    .await;
                }

                let _ = stop_tx.send(true);
                let mut latched_prflx_v4 = *prflx_v4_found_rx.borrow();
                let mut latched_prflx_v6 = *prflx_v6_found_rx.borrow();
                if rx_abort_guard.0.as_ref().is_some_and(|h| h.is_finished())
                    && let Some(jh) = rx_abort_guard.0.take()
                    && let Some(sa) = jh.await.ok().flatten()
                    && sa.is_ipv4()
                    && latched_prflx_v4.is_none()
                {
                    latched_prflx_v4 = Some(sa);
                }
                if rx_v6_abort_guard
                    .0
                    .as_ref()
                    .is_some_and(|h| h.is_finished())
                    && let Some(jh) = rx_v6_abort_guard.0.take()
                    && let Some(sa) = jh.await.ok().flatten()
                    && sa.is_ipv6()
                    && latched_prflx_v6.is_none()
                {
                    latched_prflx_v6 = Some(sa);
                }
                if let Some(mjh) = mux_prflx_task_guard.0.take()
                    && let Ok((mv4, mv6)) = mjh.await
                {
                    if latched_prflx_v4.is_none() {
                        latched_prflx_v4 = mv4;
                    }
                    if latched_prflx_v6.is_none() {
                        latched_prflx_v6 = mv6;
                    }
                }
                if let Some(bjh) = role1_birthday_guard.0.take()
                    && let Some(sa) = bjh.await.ok().flatten()
                {
                    diag_punch.mark_prflx_arrived(sa);
                    if sa.is_ipv4() && latched_prflx_v4.is_none() {
                        latched_prflx_v4 = Some(sa);
                    }
                }

                // Hairpin probe (if not already determined before RPC and same WAN IPv4 discovered via PunchHoleReady)
                let same_wan_after_rpc = !target_is_loopback
                    && ctrl_pub_v4.is_some_and(|my_v4| {
                        all_host_cands.iter().any(|cand| {
                            let body = cand.strip_prefix("udp://").unwrap_or(cand.as_str());
                            body.parse::<std::net::SocketAddr>()
                                .is_ok_and(|sa| sa.ip() == std::net::IpAddr::V4(my_v4))
                        })
                    });
                if same_wan_after_rpc
                    && latched_prflx_v4.is_none()
                    && ctrl_nat_report.hairpin == crate::preflight::HairpinSupport::Unknown
                    && let Some(ref psock) = ctrl_punch_udp
                    && let Some(first_stun) = discovered_stun_cands.first()
                {
                    ctrl_nat_report.hairpin = crate::preflight::probe_udp_hairpin_on_socket(
                        psock,
                        *first_stun,
                        Duration::from_millis(45),
                    )
                    .await;
                }
                let same_wan_non_hairpin = same_wan_after_rpc
                    && (ctrl_nat_report.hairpin == crate::preflight::HairpinSupport::Unsupported
                        || host_nat_hint.hairpin == crate::preflight::HairpinSupport::Unsupported);
                if same_wan_non_hairpin && let Some(my_v4) = ctrl_pub_v4 {
                    let has_non_self_wan = all_host_cands.iter().any(|cand| {
                        let body = cand.strip_prefix("udp://").unwrap_or(cand.as_str());
                        body.parse::<std::net::SocketAddr>()
                            .is_ok_and(|sa| sa.ip() != std::net::IpAddr::V4(my_v4))
                    });
                    if has_non_self_wan {
                        all_host_cands.retain(|cand| {
                            let body = cand.strip_prefix("udp://").unwrap_or(cand.as_str());
                            body.parse::<std::net::SocketAddr>()
                                .map(|sa| sa.ip() != std::net::IpAddr::V4(my_v4))
                                .unwrap_or(true)
                        });
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Info,
                            "net.p2p",
                            &format!(
                                "smart_connect skipped non-hairpin same-WAN candidates ({my_v4}); keeping {} LAN/inter-VLAN/IPv6 candidates",
                                all_host_cands.len()
                            ),
                        );
                    }
                } else if matches!(
                    host_nat_hint.behavior,
                    crate::preflight::NatBehaviorKind::SymmetricEasyInc
                        | crate::preflight::NatBehaviorKind::SymmetricEasyDec
                ) && host_nat_hint.stride != 0
                    && let Some(&first_wan_v4_sa) = host_wan_v4_targets.first()
                {
                    for pred_port in crate::preflight::generate_stride_predicted_ports(
                        first_wan_v4_sa.port(),
                        host_nat_hint.stride,
                        3,
                    ) {
                        let pred_udp = format!("udp://{}:{pred_port}", first_wan_v4_sa.ip());
                        if !all_host_cands.contains(&pred_udp) {
                            all_host_cands.push(pred_udp);
                        }
                    }
                }
                let base_nonce = rand::random::<u64>();
                let mut wan_probed_targets: Vec<std::net::SocketAddr> = Vec::new();
                let mut v6_probed_targets: Vec<std::net::SocketAddr> = Vec::new();
                for wave in 0..2u64 {
                    if latched_prflx_v4.is_none() {
                        latched_prflx_v4 = *prflx_v4_found_rx.borrow();
                    }
                    if latched_prflx_v6.is_none() {
                        latched_prflx_v6 = *prflx_v6_found_rx.borrow();
                    }
                    if wave > 0 {
                        tokio::time::sleep(Duration::from_millis(12)).await;
                    }
                    let probe_pkt = crate::udp_stream::build_hole_punch_probe_with_token(
                        base_nonce.wrapping_add(wave),
                        punch_token,
                    );
                    let mut sent_any_wave = false;
                    for cand in &all_host_cands {
                        if latched_prflx_v4.is_none() {
                            latched_prflx_v4 = *prflx_v4_found_rx.borrow();
                        }
                        if latched_prflx_v6.is_none() {
                            latched_prflx_v6 = *prflx_v6_found_rx.borrow();
                        }
                        let Some(body) = cand.strip_prefix("udp://") else {
                            continue;
                        };
                        let Ok(host_udp_sa) = body.parse::<std::net::SocketAddr>() else {
                            continue;
                        };
                        if host_udp_sa.port() == 0 {
                            continue;
                        }
                        match host_udp_sa.ip() {
                            std::net::IpAddr::V4(host_v4) => {
                                let is_lan_v4 = host_v4.is_private()
                                    && !crate::discovery::is_cgnat_or_sdwan_ipv4(host_v4);
                                if is_lan_v4 {
                                    let matched_lan = ctrl_lan_punch_udps
                                        .iter()
                                        .find(|(iface, _)| {
                                            let lu = u32::from_be_bytes(iface.ip.octets());
                                            let hu = u32::from_be_bytes(host_v4.octets());
                                            let mu = u32::from_be_bytes(iface.mask.octets());
                                            let mask = if mu == 0 { 0xFFFF_FF00 } else { mu };
                                            (lu & mask) == (hu & mask)
                                        })
                                        .or_else(|| ctrl_lan_punch_udps.first());
                                    if let Some((_, lan_psock)) = matched_lan {
                                        let _ = lan_psock.send_to(&probe_pkt, host_udp_sa).await;
                                        sent_any_wave = true;
                                        if wave == 0 {
                                            verified_store_punch.insert_path(
                                                crate::p2p::candidate::VerifiedUdpPath::new(
                                                    Arc::clone(lan_psock),
                                                    host_udp_sa,
                                                    Some(punch_token),
                                                    kuku_proto::P2pRouteClassWire::PhysicalLan,
                                                ),
                                            );
                                        }
                                    }
                                } else if latched_prflx_v4.is_none()
                                    && let Some(ref wan_psock) = ctrl_punch_udp
                                {
                                    let _ = wan_psock.send_to(&probe_pkt, host_udp_sa).await;
                                    sent_any_wave = true;
                                    if crate::ws::is_public_unicast_ipv4(host_v4) {
                                        let pred_ports = if matches!(
                                            host_nat_hint.behavior,
                                            crate::preflight::NatBehaviorKind::SymmetricEasyInc
                                                | crate::preflight::NatBehaviorKind::SymmetricEasyDec
                                        ) && host_nat_hint.stride != 0
                                        {
                                            crate::preflight::generate_stride_predicted_ports(
                                                host_udp_sa.port(),
                                                host_nat_hint.stride,
                                                6,
                                            )
                                        } else if ctrl_is_sym_easy {
                                            // Do not burn extra SymmetricEasy local NAT ports on blind ±1/±2 neighbor spray.
                                            Vec::new()
                                        } else {
                                            [1i32, -1, 2, -2]
                                                .into_iter()
                                                .filter_map(|d| {
                                                    let np = i32::from(host_udp_sa.port()) + d;
                                                    (1024..=65535).contains(&np).then_some(np as u16)
                                                })
                                                .collect()
                                        };
                                        for np in pred_ports {
                                            let neighbor = std::net::SocketAddr::new(
                                                std::net::IpAddr::V4(host_v4),
                                                np,
                                            );
                                            let _ = wan_psock.send_to(&probe_pkt, neighbor).await;
                                        }
                                    }
                                    if wave == 0
                                        && !crate::discovery::is_cgnat_or_sdwan_ipv4(host_v4)
                                        && !wan_probed_targets.contains(&host_udp_sa)
                                    {
                                        wan_probed_targets.push(host_udp_sa);
                                    }
                                }
                            }
                            std::net::IpAddr::V6(_) => {
                                if latched_prflx_v6.is_none()
                                    && let Some(ref v6_psock) = ctrl_punch_udp_v6
                                {
                                    let _ = v6_psock.send_to(&probe_pkt, host_udp_sa).await;
                                    sent_any_wave = true;
                                    if wave == 0 && !v6_probed_targets.contains(&host_udp_sa) {
                                        v6_probed_targets.push(host_udp_sa);
                                    }
                                }
                            }
                        }
                    }
                    if !sent_any_wave {
                        break;
                    }
                }
                if latched_prflx_v4.is_none() {
                    latched_prflx_v4 = *prflx_v4_found_rx.borrow();
                }
                if latched_prflx_v6.is_none() {
                    latched_prflx_v6 = *prflx_v6_found_rx.borrow();
                }
                // Stop & join `rx_v6_abort_guard` BEFORE stashing `ctrl_punch_udp_v6` so no
                // concurrent `recv_from()` race can steal the host's return `SYN-ACK`.
                let _ = stop_v6_rx_tx.send(true);
                if let Some(jh) = rx_v6_abort_guard.0.take()
                    && let Some(sa) = jh.await.ok().flatten()
                    && sa.is_ipv6()
                    && latched_prflx_v6.is_none()
                {
                    latched_prflx_v6 = Some(sa);
                }
                if latched_prflx_v6.is_none()
                    && !v6_probed_targets.is_empty()
                    && let Some(ref v6_psock) = ctrl_punch_udp_v6
                {
                    for &target_sa in &v6_probed_targets {
                        let siblings: Vec<std::net::SocketAddr> = v6_probed_targets
                            .iter()
                            .copied()
                            .filter(|&sa| sa != target_sa)
                            .collect();
                        verified_store_punch.insert_path(
                            crate::p2p::candidate::VerifiedUdpPath::new(
                                Arc::clone(v6_psock),
                                target_sa,
                                Some(punch_token),
                                kuku_proto::P2pRouteClassWire::PhysicalWan,
                            )
                            .with_siblings_and_stride(siblings, None),
                        );
                    }
                }
                let returning_rx_guard = if latched_prflx_v4.is_some() {
                    let _ = stop_rx_guard_tx.send(true);
                    if let Some(jh) = rx_abort_guard.0.take() {
                        let _ = jh.await;
                    }
                    None
                } else if !wan_probed_targets.is_empty() {
                    // Stop & join `rx_abort_guard` BEFORE stashing `ctrl_punch_udp` so no
                    // concurrent `recv_from()` race can steal the host's return `SYN-ACK`.
                    let _ = stop_rx_guard_tx.send(true);
                    if let Some(jh) = rx_abort_guard.0.take()
                        && let Some(sa) = jh.await.ok().flatten()
                        && sa.is_ipv4()
                    {
                        latched_prflx_v4 = Some(sa);
                    }
                    if latched_prflx_v4.is_none()
                        && let Some(ref wan_psock) = ctrl_punch_udp
                    {
                        let stride_opt = (host_nat_hint.stride != 0
                            && host_nat_hint.stride.unsigned_abs() <= 64)
                            .then_some(host_nat_hint.stride);
                        for &target_sa in &wan_probed_targets {
                            let siblings: Vec<std::net::SocketAddr> = wan_probed_targets
                                .iter()
                                .copied()
                                .filter(|&sa| sa != target_sa)
                                .collect();
                            verified_store_punch.insert_path(
                                crate::p2p::candidate::VerifiedUdpPath::new(
                                    Arc::clone(wan_psock),
                                    target_sa,
                                    Some(punch_token),
                                    kuku_proto::P2pRouteClassWire::PhysicalWan,
                                )
                                .with_siblings_and_stride(siblings, stride_opt),
                            );
                        }
                    }
                    None
                } else if !target_is_loopback {
                    rx_abort_guard
                        .0
                        .take()
                        .map(|jh| (AbortOnDrop(Some(jh)), stop_rx_guard_tx))
                } else {
                    let _ = stop_rx_guard_tx.send(true);
                    if let Some(jh) = rx_abort_guard.0.take()
                        && let Some(sa) = jh.await.ok().flatten()
                        && sa.is_ipv4()
                        && latched_prflx_v4.is_none()
                    {
                        latched_prflx_v4 = Some(sa);
                    }
                    None
                };
                if let Some(sa) = latched_prflx_v4 {
                    diag_punch.mark_prflx_arrived(sa);
                }
                if let Some(sa) = latched_prflx_v6 {
                    diag_punch.mark_prflx_arrived(sa);
                }
                (
                    all_host_cands,
                    latched_prflx_v4,
                    latched_prflx_v6,
                    returning_rx_guard,
                    ctrl_tcp_listeners_keepalive,
                    ctrl_tcp_simul_handles,
                )
            }
        };
        let mut punch_fut = Box::pin(punch_fut);

        loop {
            if !lan_v6_launched
                && lan_tcp_inflight.load(std::sync::atomic::Ordering::Acquire) == 0
            {
                lan_v6_launched = true;
                for addr in &lan_v6_tcp_candidates {
                    if tried.insert(addr.clone()) {
                        spawn_probe(
                            &mut set,
                            addr.clone(),
                            Some((
                                Arc::clone(&lan_tcp_inflight),
                                Arc::clone(&lan_tcp_done_notify),
                            )),
                            false,
                        );
                    }
                }
            }
            if !lan_virt_v4_launched
                && lan_tcp_inflight.load(std::sync::atomic::Ordering::Acquire) == 0
            {
                lan_virt_v4_launched = true;
                for addr in &lan_virt_v4_tcp_candidates {
                    if tried.insert(addr.clone()) {
                        spawn_probe(
                            &mut set,
                            addr.clone(),
                            Some((
                                Arc::clone(&lan_tcp_inflight),
                                Arc::clone(&lan_tcp_done_notify),
                            )),
                            false,
                        );
                    }
                }
            }
            if !lan_udp_launched
                && lan_v6_launched
                && lan_virt_v4_launched
                && lan_tcp_inflight.load(std::sync::atomic::Ordering::Acquire) == 0
            {
                lan_udp_launched = true;
                for addr in &lan_udp_candidates {
                    if tried.insert(addr.clone()) {
                        spawn_probe(&mut set, addr.clone(), None, false);
                    }
                }
            }
            if !wan_launched
                && lan_v6_launched
                && lan_virt_v4_launched
                && lan_udp_launched
                && set.is_empty()
                && !lan_beacon_pending
            {
                wan_launched = true;
                for addr in &wan_direct {
                    if tried.insert(addr.clone()) {
                        spawn_probe(&mut set, addr.clone(), None, false);
                    }
                }
                if want_wan_punch {
                    punch_pending = true;
                }
            }
            if !punch_pending
                && !lan_beacon_pending
                && lan_v6_launched
                && lan_virt_v4_launched
                && lan_udp_launched
                && wan_launched
                && set.is_empty()
                && !prflx_grace_armed
            {
                return Err::<(ProbeStageAbortGuard, TransportPathKind), (String, bool)>(
                    best_auth_err.unwrap_or_else(|| ("direct P2P unreachable".into(), false)),
                );
            }
            tokio::select! {
                _ = &mut lan_v6_defer_sleep, if !lan_v6_launched => {
                    lan_v6_launched = true;
                    for addr in &lan_v6_tcp_candidates {
                        if tried.insert(addr.clone()) {
                            spawn_probe(
                                &mut set,
                                addr.clone(),
                                Some((
                                    Arc::clone(&lan_tcp_inflight),
                                    Arc::clone(&lan_tcp_done_notify),
                                )),
                                false,
                            );
                        }
                    }
                }
                _ = &mut lan_virt_v4_defer_sleep, if !lan_virt_v4_launched => {
                    lan_virt_v4_launched = true;
                    for addr in &lan_virt_v4_tcp_candidates {
                        if tried.insert(addr.clone()) {
                            spawn_probe(
                                &mut set,
                                addr.clone(),
                                Some((
                                    Arc::clone(&lan_tcp_inflight),
                                    Arc::clone(&lan_tcp_done_notify),
                                )),
                                false,
                            );
                        }
                    }
                }
                _ = &mut lan_udp_defer_sleep, if !lan_udp_launched => {
                    lan_udp_launched = true;
                    for addr in &lan_udp_candidates {
                        if tried.insert(addr.clone()) {
                            spawn_probe(&mut set, addr.clone(), None, false);
                        }
                    }
                }
                _ = lan_tcp_done_notify.notified(), if !lan_v6_launched || !lan_virt_v4_launched || !lan_udp_launched => {
                    if lan_tcp_inflight.load(std::sync::atomic::Ordering::Acquire) == 0 {
                        if !lan_v6_launched {
                            lan_v6_launched = true;
                            for addr in &lan_v6_tcp_candidates {
                                if tried.insert(addr.clone()) {
                                    spawn_probe(
                                        &mut set,
                                        addr.clone(),
                                        Some((
                                            Arc::clone(&lan_tcp_inflight),
                                            Arc::clone(&lan_tcp_done_notify),
                                        )),
                                        false,
                                    );
                                }
                            }
                        } else if !lan_virt_v4_launched {
                            lan_virt_v4_launched = true;
                            for addr in &lan_virt_v4_tcp_candidates {
                                if tried.insert(addr.clone()) {
                                    spawn_probe(
                                        &mut set,
                                        addr.clone(),
                                        Some((
                                            Arc::clone(&lan_tcp_inflight),
                                            Arc::clone(&lan_tcp_done_notify),
                                        )),
                                        false,
                                    );
                                }
                            }
                        } else if !lan_udp_launched {
                            lan_udp_launched = true;
                            for addr in &lan_udp_candidates {
                                if tried.insert(addr.clone()) {
                                    spawn_probe(&mut set, addr.clone(), None, false);
                                }
                            }
                        }
                    }
                }
                _ = &mut wan_defer_sleep, if !wan_launched => {
                    wan_launched = true;
                    for addr in &wan_direct {
                        if tried.insert(addr.clone()) {
                            spawn_probe(&mut set, addr.clone(), None, false);
                        }
                    }
                    if want_wan_punch {
                        punch_pending = true;
                    }
                }
                found_lan = &mut lan_beacon_fut, if lan_beacon_pending => {
                    lan_beacon_pending = false;
                    let lan_beacon_hit = found_lan
                        .as_deref()
                        .is_some_and(|addr| !addr.is_empty() && !addr.ends_with(":0"));
                    p2p_diag_for_direct.set_lan_beacon_hit(lan_beacon_hit);
                    if let Some(live_lan_addr) = found_lan
                        && !live_lan_addr.is_empty()
                        && !live_lan_addr.ends_with(":0")
                    {
                        let live_sa = live_lan_addr.parse::<std::net::SocketAddr>().ok();
                        let live_is_overlay = live_sa
                            .map(|sa| crate::vault::is_overlay_ip(sa.ip()))
                            .unwrap_or(false);
                        if live_is_overlay && !wan_launched && !lan_only_direct.is_empty() {
                            // Never let a warm Tailscale/overlay UDP reply bypass the Tier-1
                            // physical-LAN hold window; queue it at the front of `wan_direct`
                            // so it dials immediately only if physical LAN fails.
                            if !wan_direct.contains(&live_lan_addr) {
                                wan_direct.insert(0, live_lan_addr.clone());
                            }
                            if enable_udp_punch_flag
                                && let Some(sa) = live_sa
                                && sa.is_ipv4()
                            {
                                let live_udp = format!("udp://{sa}");
                                if !wan_direct.contains(&live_udp) {
                                    wan_direct.push(live_udp);
                                }
                            }
                        } else {
                            p2p_diag_for_direct
                                .verified_same_lan
                                .store(true, std::sync::atomic::Ordering::Relaxed);
                            let mut spawned_live_lan = false;
                            if tried.insert(live_lan_addr.clone()) {
                                spawn_probe(&mut set, live_lan_addr.clone(), None, true);
                                spawned_live_lan = true;
                            }
                            if enable_udp_punch_flag
                                && let Some(sa) = live_sa
                                && sa.is_ipv4()
                            {
                                let live_udp = format!("udp://{sa}");
                                if lan_udp_launched {
                                    if tried.insert(live_udp.clone()) {
                                        spawn_probe(&mut set, live_udp, None, true);
                                        spawned_live_lan = true;
                                    }
                                } else if !lan_udp_candidates.contains(&live_udp) {
                                    lan_udp_candidates.push(live_udp);
                                }
                            }
                            if spawned_live_lan && !live_is_overlay && !wan_launched {
                                wan_defer_sleep
                                    .as_mut()
                                    .reset(tokio::time::Instant::now() + Duration::from_millis(280));
                            }
                        }
                    }
                }
                Some((simul_peer, simul_ws_upgrade)) = simul_ws_rx.recv() => {
                    let addr = simul_peer.to_string();
                    let cname = dname_for_p2p.clone();
                    let cos = os_for_p2p.clone();
                    let pin_c = pin_for_p2p.clone();
                    let tok_c = tok_for_p2p.clone();
                    let uid_c = uid_for_p2p.clone();
                    let pin_gate_c = explicit_pin_gate.clone();
                    let target_for_probe = target_for_p2p.clone();
                    let inherited_attempt_id = crate::client::current_connect_attempt_id();
                    let inherited_auto_reconnect = crate::client::is_current_connect_auto_reconnect();
                    set.spawn(async move {
                        let addr_for_diag = addr.clone();
                        let probe_fut = tokio::time::timeout(wan_probe_timeout, async move {
                            crate::client::KrpRemoteClient::connect_probe_over_ws_stream(
                                &addr,
                                simul_ws_upgrade,
                                &cname,
                                &cos,
                                pin_c,
                                tok_c,
                                uid_c,
                            )
                            .await
                            .map(ProbeStageAbortGuard::new)
                        });
                        let gated = crate::client::with_explicit_pin_hello_gate(pin_gate_c, probe_fut);
                        let auto_scoped = crate::client::with_auto_reconnect_connect(
                            inherited_auto_reconnect,
                            gated,
                        );
                        let id_scoped = crate::client::with_direct_identity_verified(
                            false,
                            with_expected_target_host_id(target_for_probe, auto_scoped),
                        );
                        let res = match inherited_attempt_id {
                            Some(att_id) => {
                                crate::client::with_connect_attempt_id(att_id, id_scoped).await
                            }
                            None => id_scoped.await,
                        };
                        (false, addr_for_diag, res)
                    });
                }
                Some(trickle_msg) = trickle_sub.rx.recv() => {
                    for meta in trickle_msg.cands {
                        if let Some(cand) = crate::p2p::candidate::Candidate::from_wire_meta(&meta)
                            && let Some(legacy_addr) = cand.to_legacy_addr_string()
                            && tried.insert(legacy_addr.clone())
                        {
                            spawn_probe(&mut set, legacy_addr, None, false);
                        }
                    }
                }
                Some(prflx_sa) = prflx_rx.recv() => {
                    p2p_diag_for_direct.mark_prflx_arrived(prflx_sa);
                    let prflx_cand = format!("udp://{prflx_sa}");
                    if prflx_sa.is_ipv4() {
                        prflx_grace_armed = false;
                        if let Some((mut guard, stop_tx)) = lingering_rx_guard.take() {
                            let _ = stop_tx.send(true);
                            // Listener task already finished after sending `prflx_sa` and stashing `rx_sock`.
                            let _ = guard.0.take();
                        }
                        latched_prflx_v4_addr = Some(prflx_cand.clone());
                    } else {
                        latched_prflx_v6_addr = Some(prflx_cand.clone());
                    }
                    if should_spawn_prflx_probe(&mut tried, &mut spawned_prflx, &prflx_cand) {
                        spawn_probe(&mut set, prflx_cand, None, false);
                    }
                }
                _ = &mut prflx_grace_sleep, if prflx_grace_armed => {
                    prflx_grace_armed = false;
                    if let Some((_, stop_tx)) = lingering_rx_guard.take() {
                        let _ = stop_tx.send(true);
                    }
                }
                (extra, latched_prflx_v4, latched_prflx_v6, returned_rx_guard, tcp_listeners, tcp_simul_handles) = &mut punch_fut, if punch_pending => {
                    punch_pending = false;
                    lingering_rx_guard = returned_rx_guard;
                    _ctrl_tcp_listeners_keepalive = tcp_listeners;
                    _ctrl_tcp_simul_handles = AbortHandlesOnDrop(tcp_simul_handles);
                    if lingering_rx_guard.is_some()
                        && latched_prflx_v4.is_none()
                        && latched_prflx_v4_addr.is_none()
                    {
                        prflx_grace_armed = true;
                        prflx_grace_sleep
                            .as_mut()
                            .reset(tokio::time::Instant::now() + Duration::from_millis(1200));
                    }
                    if let Some(prflx_sa) = latched_prflx_v4 {
                        let prflx_cand = format!("udp://{prflx_sa}");
                        latched_prflx_v4_addr = Some(prflx_cand.clone());
                        if should_spawn_prflx_probe(&mut tried, &mut spawned_prflx, &prflx_cand) {
                            spawn_probe(&mut set, prflx_cand, None, false);
                        }
                    }
                    if let Some(prflx_sa) = latched_prflx_v6 {
                        let prflx_cand = format!("udp://{prflx_sa}");
                        latched_prflx_v6_addr = Some(prflx_cand.clone());
                        if should_spawn_prflx_probe(&mut tried, &mut spawned_prflx, &prflx_cand) {
                            spawn_probe(&mut set, prflx_cand, None, false);
                        }
                    }
                    let has_wan_cands = !wan_direct.is_empty()
                        || extra.iter().any(is_routable_wan_or_overlay_punch_cand);
                    let mut spawned_extra: HashSet<String> = HashSet::new();
                    let mut routed_rfc1918_punch_spawned = 0usize;
                    let latched_v4_sa = latched_prflx_v4_addr
                        .as_deref()
                        .and_then(|s| s.strip_prefix("udp://"))
                        .and_then(|s| s.parse::<std::net::SocketAddr>().ok());
                    let latched_v6_sa = latched_prflx_v6_addr
                        .as_deref()
                        .and_then(|s| s.strip_prefix("udp://"))
                        .and_then(|s| s.parse::<std::net::SocketAddr>().ok());
                    for a in extra {
                        if a.is_empty() || a.ends_with(":0") || !spawned_extra.insert(a.clone()) {
                            continue;
                        }
                        if let Some(body) = a.strip_prefix("udp://")
                            && let Ok(sa) = body.parse::<std::net::SocketAddr>()
                            && DualStackPrflxLatch::should_skip_extra_udp_addr(
                                latched_v4_sa,
                                latched_v6_sa,
                                sa,
                            )
                        {
                            continue;
                        }
                        if !should_allow_punch_extra_candidate(
                            &a,
                            locality,
                            suppress_unrouted_rfc1918,
                            has_wan_cands,
                            &my_lan_prefixes_for_extra,
                            &my_v6_prefixes_for_extra,
                        ) {
                            continue;
                        }
                        let is_routed_campus_cand = a
                            .trim()
                            .strip_prefix("udp://")
                            .unwrap_or(a.trim())
                            .parse::<std::net::SocketAddr>()
                            .ok()
                            .is_some_and(|sa| match sa.ip() {
                                std::net::IpAddr::V4(v4) => {
                                    let same_sub =
                                        crate::discovery::find_local_physical_lan_bind_v4(v4)
                                            .is_some()
                                            || my_lan_prefixes_for_extra.contains(&[
                                                v4.octets()[0],
                                                v4.octets()[1],
                                                v4.octets()[2],
                                            ]);
                                    !same_sub
                                        && has_matching_routed_campus_rfc1918(
                                            v4,
                                            &my_lan_prefixes_for_extra,
                                        )
                                }
                                std::net::IpAddr::V6(_) => false,
                            });
                        if is_routed_campus_cand {
                            if routed_rfc1918_punch_spawned >= 4 {
                                continue;
                            }
                            routed_rfc1918_punch_spawned += 1;
                        }
                        // Always dial freshly punched `udp://` candidates so stashed `ctrl_punch_udp` /
                        // `ctrl_punch_udp_v6` sockets whose 4-tuple pinholes just opened on the Host
                        // are claimed even when an earlier un-punched `t=0ms` probe saw the same `ip:port`!
                        let is_freshly_punched_udp = a.starts_with("udp://")
                            && latched_prflx_v4_addr.as_deref() != Some(a.as_str())
                            && latched_prflx_v6_addr.as_deref() != Some(a.as_str());
                        if tried.insert(a.clone()) || is_freshly_punched_udp {
                            spawn_probe(&mut set, a, None, false);
                        }
                    }
                }
                res = set.join_next(), if !set.is_empty() => {
                    match res {
                        Some(Ok((probe_verified, probe_addr, Ok(probe_res)))) => {
                            match probe_res {
                                Ok(stage_guard) => {
                                    if !target_for_p2p.trim().is_empty()
                                        && stage_guard.host_id() != target_for_p2p.trim()
                                    {
                                        p2p_diag_for_direct
                                            .record_probe_err(&probe_addr, "host_id_mismatch");
                                        drop(stage_guard);
                                        continue;
                                    }
                                    set.abort_all();
                                    drop(set);
                                    return Ok((stage_guard, TransportPathKind::DirectP2p));
                                }
                                Err(err)
                                    if err.contains("HOST_IDENTITY_MISMATCH")
                                        || err.contains("host_identity_mismatch") =>
                                {
                                    p2p_diag_for_direct.record_probe_err(&probe_addr, &err);
                                    continue;
                                }
                                Err(err) if is_terminal_host_auth_error(&err) => {
                                    let is_cross = err.contains("cross-account")
                                        || err.contains("cross_account");
                                    if !is_cross && probe_verified {
                                        set.abort_all();
                                        drop(set);
                                        return Err((err, true));
                                    }
                                    if best_auth_err
                                        .as_ref()
                                        .is_none_or(|(_, def)| !*def && probe_verified)
                                    {
                                        best_auth_err = Some((err, probe_verified));
                                    }
                                }
                                Err(err) => {
                                    p2p_diag_for_direct.record_probe_err(&probe_addr, &err);
                                }
                            }
                        }
                        Some(Ok((_, probe_addr, Err(_elapsed)))) => {
                            p2p_diag_for_direct.record_probe_err(&probe_addr, "timeout");
                        }
                        _ => {}
                    }
                }
            }
        }
    };

    if !has_relay {
        match direct_p2p_fut.await {
            Ok((stage_guard, kind)) => {
                p2p_diag_guard.emit("direct_p2p", None);
                let (client, kind) =
                    finish_probe_stage_for_mode(stage_guard, kind, direct_only).await?;
                if kind == TransportPathKind::DirectP2p {
                    record_recent_direct_p2p_peer(
                        &node.device_id,
                        &client.addr,
                        local_nic_fp,
                        Instant::now(),
                    );
                }
                let eff_locality = if p2p_diag_stats
                    .verified_same_lan
                    .load(std::sync::atomic::Ordering::Relaxed)
                {
                    PeerLanLocality::SameLan
                } else {
                    locality
                };
                if matches!(eff_locality, PeerLanLocality::DifferentWan) {
                    client.set_peer_different_wan(true);
                } else if matches!(eff_locality, PeerLanLocality::SameLan) {
                    client.set_peer_different_wan(false);
                    client.set_peer_same_wan(true);
                }
                return Ok((client, kind));
            }
            Err((err, _)) => {
                p2p_diag_guard.emit("direct_p2p_failed", Some(&err));
                return Err(err);
            }
        }
    }

    // Fast 3-Tier `LAN -> P2P -> Relay` Escalation Policy (`docs/33` §4):
    // Give LAN / P2P a tight, realistic head-start (450ms LAN, 550ms WAN/IPv6) so P2P still wins
    // healthy direct networks while Relay connects in <600ms on genuinely firewalled hosts.
    // On mobile resume reconnects with a recent same-NIC P2P win or live `PunchHoleReady`, extend
    // the grace window so active hole-punching is not aborted milliseconds before completing.
    let is_same_lan = (same_lan_subnet || has_same_subnet_v4)
        && !(locality == PeerLanLocality::DifferentWan && generic_home_overlap_only);
    let adaptive_timing_input = AdaptiveP2pTimingInput {
        is_same_lan,
        has_lan_only_direct,
        has_local_lan_nic,
        has_ipv6_or_cgnat_candidate,
        has_any_direct_cands,
        udp_punch_ok,
        has_signal_channel: has_cloud_token || preferred_self_hosted.is_some(),
        is_self_hosted_relay: preferred_self_hosted.is_some(),
        recent_p2p_same_nic,
        punch_ready_arrived: false,
        lan_head_start_ms: net_prof.lan_head_start_ms as u64,
        ipv6_head_start_ms: net_prof.ipv6_head_start_ms as u64,
        wan_ipv4_head_start_ms: net_prof.wan_ipv4_head_start_ms as u64,
        relay_p2p_tiebreak_ms: net_prof.relay_p2p_tiebreak_ms as u64,
    };
    let p2p_exclusive_ms = compute_adaptive_p2p_head_start_ms(adaptive_timing_input);
    let head_start = Duration::from_millis(p2p_exclusive_ms);

    let (winning_stage, winning_kind) = {
        let mut direct_p2p_fut = Box::pin(direct_p2p_fut);
        let mut head_winner: Option<(ProbeStageAbortGuard, TransportPathKind)> = None;
        let mut p2p_exhausted = false;
        let mut p2p_unverified_auth_err: Option<String> = None;
        if !head_start.is_zero() {
            let timer = tokio::time::sleep(head_start);
            tokio::pin!(timer);
            tokio::select! {
                res = &mut direct_p2p_fut => {
                    match res {
                        Ok(ok) => head_winner = Some(ok),
                        Err((err, definitive)) if definitive && is_terminal_host_auth_error(&err) => {
                            p2p_diag_guard.emit("direct_p2p_auth_err", Some(&err));
                            return Err(err);
                        }
                        Err((err, _)) => {
                            if is_terminal_host_auth_error(&err) {
                                p2p_unverified_auth_err = Some(err.clone());
                            }
                            p2p_diag_stats.set_failure(&err);
                            p2p_exhausted = true;
                        }
                    }
                }
                _ = &mut timer => {}
            }
        }
        if let Some(winner) = head_winner {
            let eff_locality = if p2p_diag_stats
                .verified_same_lan
                .load(std::sync::atomic::Ordering::Relaxed)
            {
                PeerLanLocality::SameLan
            } else {
                locality
            };
            winner.0.set_peer_locality(eff_locality);
            let net = winner
                .0
                .direct_network()
                .map_or("none", crate::client::DirectNetwork::as_str);
            let family = winner.0.peer_ip_family();
            let via_tun = winner.0.is_via_local_tun();
            p2p_diag_guard.emit("direct_p2p_head", None);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "net.connect",
                &format!(
                    "smart_connect head_winner={:?} proto={} target={} rtt={}ms net={net} family={family} via_tun={via_tun}",
                    winner.1,
                    winner.0.transport_proto(),
                    node.device_id,
                    winner.0.handshake_rtt_ms()
                ),
            );
            winner
        } else if p2p_exhausted {
            drop(direct_p2p_fut);
            record_recent_direct_p2p_failure(&node.device_id, same_lan_subnet);
            p2p_diag_guard.emit("relay_p2p_exhausted", None);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "net.connect",
                &format!(
                    "smart_connect direct P2P exhausted during head-start target={}; falling back to relay",
                    node.device_id
                ),
            );
            connect_via_relay_paths_probe(
                cloud,
                access_token,
                self_user_id,
                self_device_id,
                self_device_name,
                self_os,
                &node.device_id,
                security_pin,
                preferred_self_hosted,
                preferred_official_node_id,
                allow_official_relay_fallback,
            )
            .await
            .map_err(|err| {
                if !is_terminal_host_auth_error(&err)
                    && let Some(prev_auth) = p2p_unverified_auth_err.take()
                {
                    return prev_auth;
                }
                err
            })
            .inspect_err(|err| {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Error,
                    "net.connect",
                    &format!(
                        "smart_connect failed after p2p_exhausted for target={}: {err}",
                        node.device_id
                    ),
                );
            })
            .map(|(st, k)| (ProbeStageAbortGuard::new(st), k))?
        } else {
            let relay_fut = async {
                connect_via_relay_paths_probe(
                    cloud,
                    access_token,
                    self_user_id,
                    self_device_id,
                    self_device_name,
                    self_os,
                    &node.device_id,
                    security_pin,
                    preferred_self_hosted,
                    preferred_official_node_id,
                    allow_official_relay_fallback,
                )
                .await
                .map(|(st, k)| (ProbeStageAbortGuard::new(st), k))
            };
            tokio::pin!(relay_fut);

            tokio::select! {
                res = &mut direct_p2p_fut => {
                    match res {
                        Ok(ok) => {
                            let eff_locality = if p2p_diag_stats
                                .verified_same_lan
                                .load(std::sync::atomic::Ordering::Relaxed)
                            {
                                PeerLanLocality::SameLan
                            } else {
                                locality
                            };
                            ok.0.set_peer_locality(eff_locality);
                            let net = ok
                                .0
                                .direct_network()
                                .map_or("none", crate::client::DirectNetwork::as_str);
                            let family = ok.0.peer_ip_family();
                            let via_tun = ok.0.is_via_local_tun();
                            p2p_diag_guard.emit("direct_p2p", None);
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Info,
                                "net.connect",
                                &format!(
                                    "smart_connect winner={:?} proto={} target={} rtt={}ms net={net} family={family} via_tun={via_tun}",
                                    ok.1,
                                    ok.0.transport_proto(),
                                    node.device_id,
                                    ok.0.handshake_rtt_ms()
                                ),
                            );
                            ok
                        }
                        Err((p2p_err, definitive)) => {
                            p2p_diag_guard.emit("relay_after_p2p_err", Some(&p2p_err));
                            if definitive && is_terminal_host_auth_error(&p2p_err) {
                                return Err(p2p_err);
                            }
                            record_recent_direct_p2p_failure(&node.device_id, same_lan_subnet);
                            if same_lan_subnet {
                                let probe_errs = p2p_diag_stats.format_probe_errs();
                                let lan_beacon = p2p_diag_stats.lan_beacon_label();
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "net.connect",
                                    &format!(
                                        "LAN direct failed for target={} (lan_cands={} lan_beacon={lan_beacon}): {p2p_err}; probe_errs={probe_errs}; falling back to relay",
                                        node.device_id, lan_cands_count
                                    ),
                                );
                            }
                            let (relay_stage, relay_kind) = relay_fut
                                .await
                                .map_err(|relay_err| {
                                    if !is_terminal_host_auth_error(&relay_err)
                                        && is_terminal_host_auth_error(&p2p_err)
                                    {
                                        return p2p_err.clone();
                                    }
                                    relay_err
                                })
                                .inspect_err(|relay_err| {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Error,
                                        "net.connect",
                                        &format!(
                                            "smart_connect failed for target={} (p2p={p2p_err}): {relay_err}",
                                            node.device_id
                                        ),
                                    );
                                })?;
                            let net = relay_stage
                                .direct_network()
                                .map_or("none", crate::client::DirectNetwork::as_str);
                            let family = relay_stage.peer_ip_family();
                            let via_tun = relay_stage.is_via_local_tun();
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Info,
                                "net.connect",
                                &format!(
                                    "smart_connect winner={:?} target={} rtt={}ms net={net} family={family} via_tun={via_tun}",
                                    relay_kind,
                                    node.device_id,
                                    relay_stage.handshake_rtt_ms()
                                ),
                            );
                            (relay_stage, relay_kind)
                        }
                    }
                }
                res = &mut relay_fut => {
                    match res {
                        Ok((relay_stage, relay_kind)) => {
                            // S22 / GH #107: Split `prflx_arrived` from `punch_ready_arrived`!
                            // Once bidirectional `prflx` hole-punch traffic has arrived on a
                            // NAT1<->NAT4 path, dynamically extend the tie-breaker grace window to
                            // >= 1250ms (capped at 1500ms) so the KRP-UDP + E2EE handshake finishes
                            // instead of getting aborted by Relay at 650ms.
                            let prflx_arrived = p2p_diag_stats
                                .prflx_arrived
                                .load(std::sync::atomic::Ordering::Relaxed);
                            let punch_ready_arrived = prflx_arrived
                                || p2p_diag_stats
                                    .punch_ready_cands
                                    .load(std::sync::atomic::Ordering::Relaxed)
                                    > 0;
                            let base_tiebreak_ms =
                                compute_adaptive_relay_tiebreak_ms(AdaptiveP2pTimingInput {
                                    punch_ready_arrived,
                                    ..adaptive_timing_input
                                });
                            let eff_tiebreak_ms = if prflx_arrived {
                                base_tiebreak_ms.clamp(1_250, 1_500)
                            } else {
                                base_tiebreak_ms
                            };
                            let relay_tiebreak = Duration::from_millis(eff_tiebreak_ms);
                            if !relay_tiebreak.is_zero()
                                && let Ok(Ok((p2p_stage, p2p_kind))) =
                                    tokio::time::timeout(relay_tiebreak, &mut direct_p2p_fut).await
                            {
                                drop(relay_stage);
                                let eff_locality = if p2p_diag_stats
                                    .verified_same_lan
                                    .load(std::sync::atomic::Ordering::Relaxed)
                                {
                                    PeerLanLocality::SameLan
                                } else {
                                    locality
                                };
                                p2p_stage.set_peer_locality(eff_locality);
                                let net = p2p_stage
                                    .direct_network()
                                    .map_or("none", crate::client::DirectNetwork::as_str);
                                let family = p2p_stage.peer_ip_family();
                                let via_tun = p2p_stage.is_via_local_tun();
                                p2p_diag_guard.emit("direct_p2p_tiebreak", None);
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Info,
                                    "net.connect",
                                    &format!(
                                        "smart_connect tiebreak_winner={:?} proto={} target={} rtt={}ms net={net} family={family} via_tun={via_tun}",
                                        p2p_kind,
                                        p2p_stage.transport_proto(),
                                        node.device_id,
                                        p2p_stage.handshake_rtt_ms()
                                    ),
                                );
                                (p2p_stage, p2p_kind)
                            } else {
                                drop(direct_p2p_fut);
                                record_recent_direct_p2p_failure(&node.device_id, same_lan_subnet);
                                p2p_diag_guard.emit("relay_timeout", Some("p2p_not_won_before_relay"));
                                let net = relay_stage
                                    .direct_network()
                                    .map_or("none", crate::client::DirectNetwork::as_str);
                                let family = relay_stage.peer_ip_family();
                                let via_tun = relay_stage.is_via_local_tun();
                                if same_lan_subnet {
                                    let probe_errs = p2p_diag_stats.format_probe_errs();
                                    let lan_beacon = p2p_diag_stats.lan_beacon_label();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "net.connect",
                                        &format!(
                                            "smart_connect used {:?} instead of LAN for target={} rtt={}ms net={net} family={family} via_tun={via_tun} lan_beacon={lan_beacon} probe_errs={probe_errs}",
                                            relay_kind,
                                            node.device_id,
                                            relay_stage.handshake_rtt_ms()
                                        ),
                                    );
                                } else {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "net.connect",
                                        &format!(
                                            "smart_connect winner={:?} target={} rtt={}ms net={net} family={family} via_tun={via_tun}",
                                            relay_kind,
                                            node.device_id,
                                            relay_stage.handshake_rtt_ms()
                                        ),
                                    );
                                }
                                (relay_stage, relay_kind)
                            }
                        }
                        Err(relay_err) => {
                            if is_terminal_host_auth_error(&relay_err) {
                                p2p_diag_guard.emit("relay_auth_err", Some(&relay_err));
                                return Err(relay_err);
                            }
                            match direct_p2p_fut.await {
                                Ok(ok) => {
                                    p2p_diag_guard.emit("direct_p2p_after_relay_err", None);
                                    ok
                                }
                                Err((p2p_err, _)) => {
                                    p2p_diag_guard.emit("failed", Some(&p2p_err));
                                    if is_terminal_host_auth_error(&p2p_err) {
                                        return Err(p2p_err);
                                    }
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Error,
                                        "net.connect",
                                        &format!(
                                            "smart_connect failed for target={}: {relay_err}",
                                            node.device_id
                                        ),
                                    );
                                    return Err(relay_err);
                                }
                            }
                        }
                    }
                }
            }
        }
    };

    let (client, kind) =
        finish_probe_stage_for_mode(winning_stage, winning_kind, direct_only).await?;
    if kind == TransportPathKind::DirectP2p {
        record_recent_direct_p2p_peer(
            &node.device_id,
            &client.addr,
            local_nic_fp,
            Instant::now(),
        );
    }
    let eff_locality = if p2p_diag_stats
        .verified_same_lan
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        PeerLanLocality::SameLan
    } else {
        locality
    };
    if matches!(eff_locality, PeerLanLocality::DifferentWan) {
        client.set_peer_different_wan(true);
    } else if matches!(eff_locality, PeerLanLocality::SameLan) {
        client.set_peer_different_wan(false);
        client.set_peer_same_wan(true);
    }
    Ok((client, kind))
}

#[cfg(feature = "cloud")]
async fn collect_host_signal_addrs(
    active_base_url: &str,
    krp_port: u16,
    seed_wan: &[String],
) -> (Vec<String>, Vec<String>) {
    let lan_addrs = crate::discovery::detect_local_lan_ips(krp_port);
    let mut wan_addrs: Vec<String> = seed_wan.to_vec();
    let known_pub_v4 = crate::portmap::active_portmap_external_ipv4().or_else(|| {
        CloudClient::new(active_base_url)
            .cached_whoami_nonblocking()
            .and_then(|s| s.parse::<std::net::Ipv4Addr>().ok())
    });
    for manual in crate::p2p_config::resolve_manual_wan_advertised_addrs(krp_port, known_pub_v4).await {
        if !wan_addrs.contains(&manual) {
            wan_addrs.push(manual);
        }
    }

    // 1. Native Global Unicast IPv6 (`[2xxx:...]:krp_port` & `udp://[2xxx:...]:krp_port`)
    let prof = crate::net_profile::active_network_profile();
    append_global_ipv6_wan_and_udp_candidates(
        &lan_addrs,
        prof.enable_udp_hole_punch && prof.enable_ipv6_direct && krp_port > 0,
        &mut wan_addrs,
    );
    if prof.enable_ipv6_direct && krp_port > 0 {
        let direct_global_v6 = crate::discovery::detect_global_direct_ipv6_ips(krp_port);
        append_global_ipv6_wan_and_udp_candidates(
            &direct_global_v6,
            prof.enable_udp_hole_punch,
            &mut wan_addrs,
        );
    }
    // 2. Zero-config router port mapping (`NAT-PMP` / `PCP` / `UPnP-IGD`)
    for mapped in crate::portmap::active_portmap_wan_addrs() {
        if !wan_addrs.contains(&mapped) {
            wan_addrs.push(mapped);
        }
    }
    // 3. Shared-socket `HostUdpMux` STUN + port-stride predictions (`udp://pub_ip:mapped_port`)
    for u in crate::udp_fast::active_host_discover_wan_udp_addrs(false, Duration::from_millis(120))
        .await
    {
        if !wan_addrs.contains(&u) {
            wan_addrs.push(u);
        }
    }
    // 4. Direct ISP public IPv4 (`krp_port` for DMZ / manual port-forwarded hosts)
    if let Some(stun_mapped) =
        crate::preflight::discover_stun_mapped_addr(0, Duration::from_millis(140)).await
    {
        let cand = std::net::SocketAddr::new(stun_mapped.ip(), krp_port).to_string();
        if !wan_addrs.contains(&cand) {
            wan_addrs.push(cand);
        }
    }
    let has_direct_wan_v4 = wan_addrs.iter().any(|w| {
        w.strip_prefix("udp://")
            .unwrap_or(w.as_str())
            .parse::<std::net::SocketAddr>()
            .ok()
            .is_some_and(|sa| sa.is_ipv4())
    });
    let proxy_active = crate::discovery::find_primary_physical_egress_v4_if_tun_active().is_some()
        || has_system_http_proxy_env();
    if !has_direct_wan_v4
        && !proxy_active
        && let Some(pub_ip) = CloudClient::new(active_base_url).cached_whoami_nonblocking()
    {
        let cand = match pub_ip.parse::<std::net::IpAddr>() {
            Ok(parsed) => std::net::SocketAddr::new(parsed, krp_port).to_string(),
            Err(_) => format!("{pub_ip}:{krp_port}"),
        };
        if !wan_addrs.contains(&cand) {
            wan_addrs.push(cand);
        }
    }
    (lan_addrs, wan_addrs)
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone)]
pub enum VaultPutResult {
    Updated(EncryptedVaultSyncPayload),
    Conflict(EncryptedVaultSyncPayload),
}

/// Live runtime handle returned by [`spawn_cloud_mesh_agent`].
#[cfg(feature = "cloud")]
pub struct CloudMeshHandle {
    pub nodes: Arc<RwLock<Vec<MeshNodeSummary>>>,
    pub nodes_rev: Arc<std::sync::atomic::AtomicU64>,
    pub policy: Arc<RwLock<EntitlementPolicy>>,
    pub profile: Arc<RwLock<Option<(String, String)>>>,
    pub client_prefs_json: Arc<RwLock<Option<String>>>,
    pub profile_rev: Arc<std::sync::atomic::AtomicU64>,
    pub feedback_rev: Arc<std::sync::atomic::AtomicU64>,
    pub latest_feedback_event: Arc<RwLock<Option<serde_json::Value>>>,
    pub vault_sync_rev: Arc<std::sync::atomic::AtomicU64>,
    pub revoked_piv_key_id: Arc<RwLock<Option<String>>>,
    pub connected: Arc<std::sync::atomic::AtomicBool>,
    pub last_error: Arc<RwLock<Option<String>>>,
    pub auth_expired: Arc<std::sync::atomic::AtomicBool>,
    pub remote_signout: Arc<std::sync::atomic::AtomicBool>,
    session_cloud_url: String,
    session_access_token: String,
    has_host_backend: bool,
    registration_state: Arc<RwLock<MeshDeviceRegistration>>,
    shutdown_tx: watch::Sender<bool>,
    reconnect_tx: watch::Sender<u64>,
    reregister_tx: watch::Sender<u64>,
}

#[cfg(feature = "cloud")]
impl CloudMeshHandle {
    pub fn snapshot_nodes(&self) -> Vec<MeshNodeSummary> {
        self.nodes.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn nodes_revision(&self) -> u64 {
        self.nodes_rev.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn latest_nodes(&self) -> (u64, Vec<MeshNodeSummary>) {
        let rev = self.nodes_rev.load(std::sync::atomic::Ordering::SeqCst);
        let list = self.nodes.read().map(|g| g.clone()).unwrap_or_default();
        (rev, list)
    }

    /// Removes `device_id` from the local cached node directory and advances `nodes_rev` so
    /// subsequent snapshot fallbacks do not resurrect a removed device.
    pub fn remove_cached_node(&self, device_id: &str) {
        let target = device_id.trim();
        if target.is_empty() {
            return;
        }
        if let Ok(mut g) = self.nodes.write() {
            let before = g.len();
            g.retain(|n| n.device_id != target);
            if g.len() != before {
                self.nodes_rev
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    /// Updates `display_name` (and `display_name_updated_at_ms` in `ext`) for `device_id` inside
    /// the cached node directory and bumps `nodes_rev` immediately upon confirmed cloud rename.
    pub fn update_cached_node_display_name(
        &self,
        device_id: &str,
        display_name: &str,
        updated_at_ms: u64,
    ) {
        let target = device_id.trim();
        let clean = display_name.trim();
        if target.is_empty() || clean.is_empty() {
            return;
        }
        if let Ok(mut g) = self.nodes.write() {
            let mut changed = false;
            for node in g.iter_mut() {
                if node.device_id == target {
                    if node.display_name != clean {
                        node.display_name = clean.to_owned();
                        changed = true;
                    }
                    if updated_at_ms > node.display_name_updated_at_ms() {
                        node.set_display_name_updated_at_ms(updated_at_ms);
                        changed = true;
                    }
                }
            }
            if changed {
                self.nodes_rev
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    /// Updates cached local `registration_state.display_name` in-place WITHOUT triggering a
    /// `RegisterDevice` re-send loop (used when converging to an authoritative cloud rename).
    pub fn update_local_registration_display_name_silent(&self, display_name: &str) {
        let clean = display_name.trim();
        if clean.is_empty() {
            return;
        }
        if let Ok(mut g) = self.registration_state.write() {
            g.display_name = clean.to_owned();
        }
    }

    pub fn matches_session(&self, cloud_url: &str, access_token: &str) -> bool {
        self.session_cloud_url.trim().trim_end_matches('/')
            == cloud_url.trim().trim_end_matches('/')
            && self.session_access_token == access_token
    }

    pub fn matches_registration_endpoint(&self, krp_port: u16, has_host_backend: bool) -> bool {
        self.has_host_backend == has_host_backend
            && self
                .registration_state
                .read()
                .map(|r| r.krp_port == krp_port)
                .unwrap_or(false)
    }

    /// Updates cached device registration fields (such as custom host `display_name`) and
    /// immediately triggers an in-place `SignalEnvelope::RegisterDevice` frame on the live
    /// `/v1/signal` socket without tearing down the WebSocket or losing resolved `wan_addrs`.
    pub fn push_live_registration(
        &self,
        display_name: &str,
        requires_pin: Option<bool>,
        targets: Option<Vec<kuku_proto::RemoteTargetSummary>>,
    ) -> MeshDeviceRegistration {
        let snapshot = if let Ok(mut g) = self.registration_state.write() {
            let trimmed = display_name.trim();
            if !trimmed.is_empty() {
                g.display_name = trimmed.to_owned();
            }
            if let Some(pin) = requires_pin {
                g.requires_pin = pin;
            }
            if let Some(t) = targets {
                g.targets = t;
            }
            g.clone()
        } else {
            MeshDeviceRegistration {
                device_id: String::new(),
                display_name: display_name.trim().to_owned(),
                os_platform: String::new(),
                node_kind: RemoteNodeKind::WindowsDesktop,
                apk_flavor: None,
                public_key_hex: String::new(),
                krp_port: 0,
                lan_addrs: Vec::new(),
                wan_addrs: Vec::new(),
                wol_enabled: false,
                wol_macs: Vec::new(),
                wol_broadcast_addrs: Vec::new(),
                requires_pin: requires_pin.unwrap_or(false),
                targets: targets.unwrap_or_default(),
                ext: kuku_proto::KrpExtBag::new(),
            }
        };
        self.reregister_tx.send_modify(|v| *v = v.wrapping_add(1));
        snapshot
    }

    /// Updates Wake-on-LAN registration parameters in-place and triggers an immediate
    /// `RegisterDevice` refresh on the live signaling stream.
    pub fn update_live_wol_registration(
        &self,
        wol_enabled: bool,
        wol_macs: Vec<String>,
        wol_broadcast_addrs: Vec<String>,
    ) {
        if let Ok(mut g) = self.registration_state.write() {
            let norm_macs = kuku_proto::cloud::normalize_wol_mac_list(&wol_macs);
            let active = wol_enabled && !norm_macs.is_empty();
            g.wol_enabled = active;
            if active {
                g.wol_macs = norm_macs;
                g.wol_broadcast_addrs =
                    kuku_proto::cloud::normalize_wol_broadcast_addrs(&wol_broadcast_addrs);
            } else {
                g.wol_macs.clear();
                g.wol_broadcast_addrs.clear();
            }
        }
        self.reregister_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Triggers an immediate in-place `SignalEnvelope::RegisterDevice` frame on the live
    /// `/v1/signal` WebSocket using the current cached registration state.
    pub fn trigger_reregister(&self) {
        self.reregister_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub fn current_policy(&self) -> EntitlementPolicy {
        self.policy.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn latest_profile(&self) -> Option<(u64, String, String)> {
        let rev = self.profile_rev.load(std::sync::atomic::Ordering::SeqCst);
        if rev == 0 {
            return None;
        }
        let (name, avatar) = self.profile.read().ok()?.clone()?;
        Some((rev, name, avatar))
    }

    pub fn latest_client_prefs_json(&self) -> Option<String> {
        self.client_prefs_json.read().ok()?.clone()
    }

    /// Updates the locally cached profile & preferences snapshot after a confirmed HTTP write
    /// so periodic `sync_account_from_cloud_handle` polls never revert to a stale pre-edit value.
    pub fn update_cached_profile(
        &self,
        display_name: &str,
        avatar: &str,
        client_prefs_json: Option<&str>,
    ) -> u64 {
        if let Ok(mut g) = self.profile.write() {
            *g = Some((display_name.to_owned(), avatar.to_owned()));
        }
        if let Some(cp) = client_prefs_json
            && let Ok(mut g) = self.client_prefs_json.write()
        {
            *g = if cp.trim().is_empty() {
                None
            } else {
                Some(cp.to_owned())
            };
        }
        self.profile_rev
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1
    }

    pub fn feedback_event_snapshot(&self) -> (u64, Option<serde_json::Value>) {
        let rev = self.feedback_rev.load(std::sync::atomic::Ordering::SeqCst);
        let ev = self.latest_feedback_event.read().ok().and_then(|g| g.clone());
        (rev, ev)
    }

    pub fn latest_vault_sync_revision(&self) -> u64 {
        self.vault_sync_rev.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn take_revoked_piv_key_id(&self) -> Option<String> {
        self.revoked_piv_key_id
            .write()
            .ok()
            .and_then(|mut g| g.take())
    }

    pub fn is_online(&self) -> bool {
        self.connected.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.read().ok().and_then(|g| g.clone())
    }

    pub fn is_auth_expired(&self) -> bool {
        self.auth_expired.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn is_remote_signout(&self) -> bool {
        self.remote_signout.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Forces the `/v1/signal` WebSocket to immediately drop any blackholed socket and reconnect
    /// over the newly active OS network route (e.g. cellular <-> Wi-Fi switch).
    pub fn reconnect_now(&self) {
        self.reconnect_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }
}

/// Connects a local host (`KuKuVM` or Android Agent) or controller to `KuKu Cloud` `/v1/signal`:
/// - Registers device capabilities & LAN addresses,
/// - Keeps live node directory and `EntitlementPolicy` synchronized,
/// - Automatically dials reverse Relay tunnels when `SignalEnvelope::RelayOpen` arrives.
#[cfg_attr(not(any(feature = "cloud", test)), allow(dead_code))]
pub(crate) fn signal_connect_backoff(consecutive_failures: u32) -> Duration {
    // 1200ms -> 2400ms -> 4800ms -> 9600ms -> 19200ms -> 30000ms (capped)
    let exp = consecutive_failures.saturating_sub(1).min(5);
    let ms = 1200u64.saturating_mul(1u64 << exp).min(30_000);
    Duration::from_millis(ms)
}

#[cfg(feature = "cloud")]
fn attach_signal_register_pop_ext(reg: &mut MeshDeviceRegistration) {
    // Sign strictly after `client_ws_connect` completes so 101 `Date` header clock calibration has
    // already run. Match `ws_upgrade_session_headers` / `KuKu Cloud` `capture_pending_bind`:
    // `htm = "GET"`, `htu = "/v1/signal"`, `ath = None`, fresh `jti` distinct from upgrade header.
    let dpop_tok = crate::session_pop::build_http_dpop_token("GET", "/v1/signal", None);
    let _ = reg.ext.insert_checked(
        kuku_proto::EXT_KEY_SESSION_DPOP,
        serde_json::Value::String(dpop_tok),
    );
    if let Ok(bind_compact) =
        crate::session_pop::build_session_bind_envelope(reg.device_id.trim(), None).encode_compact()
    {
        let _ = reg.ext.insert_checked(
            kuku_proto::EXT_KEY_SESSION_BIND,
            serde_json::Value::String(bind_compact),
        );
    }
}

#[cfg_attr(not(any(feature = "cloud", test)), allow(dead_code))]
pub(crate) fn signal_reconnect_delay_for_server_error(
    code: &str,
    default_delay: Duration,
) -> Duration {
    if code.eq_ignore_ascii_case("client_verification_required") {
        Duration::from_secs(60)
    } else {
        default_delay
    }
}

#[cfg(feature = "cloud")]
pub fn spawn_cloud_mesh_agent(
    cloud_base_url: String,
    access_token: String,
    registration: MeshDeviceRegistration,
    initial_policy: EntitlementPolicy,
    host_backend: Option<Arc<dyn RemoteHostBackend>>,
) -> CloudMeshHandle {
    spawn_cloud_mesh_agent_inner(
        cloud_base_url,
        access_token,
        registration,
        initial_policy,
        host_backend,
        false,
    )
}

/// Connects a host or controller to `KuKu Cloud` `/v1/signal` with optional `--handoff` fast-path
/// registration (`fast_initial_register == true` skips blocking STUN before the initial
/// `RegisterDevice` frame, then runs STUN in the background and invokes `trigger_reregister`).
#[cfg(feature = "cloud")]
pub fn spawn_cloud_mesh_agent_with_options(
    cloud_base_url: impl Into<String>,
    access_token: impl Into<String>,
    registration: MeshDeviceRegistration,
    host_backend: Option<Arc<dyn RemoteHostBackend>>,
    fast_initial_register: bool,
) -> Result<CloudMeshHandle, String> {
    let base = cloud_base_url.into();
    let tok = access_token.into();
    if base.trim().is_empty() {
        return Err("cloud_base_url must not be empty".into());
    }
    if tok.trim().is_empty() {
        return Err("access_token must not be empty".into());
    }
    let initial_policy = host_backend
        .as_ref()
        .map(|b| b.entitlement_policy())
        .unwrap_or_default();
    Ok(spawn_cloud_mesh_agent_inner(
        base,
        tok,
        registration,
        initial_policy,
        host_backend,
        fast_initial_register,
    ))
}

#[cfg(feature = "cloud")]
async fn write_signal_ws_frame_with_timeout<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    opcode: u8,
    payload: &[u8],
) -> Result<(), String> {
    match tokio::time::timeout(
        Duration::from_secs(5),
        write_ws_frame(writer, opcode, payload, true),
    )
    .await
    {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(e.to_string()),
        Err(_) => Err("signal ws write timeout after 5s".to_owned()),
    }
}

#[cfg(feature = "cloud")]
fn spawn_cloud_mesh_agent_inner(
    cloud_base_url: String,
    access_token: String,
    registration: MeshDeviceRegistration,
    initial_policy: EntitlementPolicy,
    host_backend: Option<Arc<dyn RemoteHostBackend>>,
    fast_initial_register: bool,
) -> CloudMeshHandle {
    let nodes = Arc::new(RwLock::new(Vec::new()));
    let nodes_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let policy = Arc::new(RwLock::new(initial_policy));
    let profile = Arc::new(RwLock::new(None));
    let client_prefs_json = Arc::new(RwLock::new(None));
    let profile_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let feedback_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let latest_feedback_event = Arc::new(RwLock::new(None));
    let vault_sync_rev = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let revoked_piv_key_id = Arc::new(RwLock::new(None));
    let connected = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let last_error = Arc::new(RwLock::new(None));
    let auth_expired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let remote_signout = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let session_cloud_url = cloud_base_url.clone();
    let session_access_token = access_token.clone();
    let has_host_backend = host_backend.is_some();
    let initial_wan_addrs = registration.wan_addrs.clone();
    let registration_state = Arc::new(RwLock::new(registration));
    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let (reconnect_tx, mut reconnect_rx) = watch::channel(0u64);
    let (reregister_tx, mut reregister_rx) = watch::channel(0u64);

    let nodes_task = Arc::clone(&nodes);
    let nodes_rev_task = Arc::clone(&nodes_rev);
    let policy_task = Arc::clone(&policy);
    let profile_task = Arc::clone(&profile);
    let client_prefs_task = Arc::clone(&client_prefs_json);
    let profile_rev_task = Arc::clone(&profile_rev);
    let feedback_rev_task = Arc::clone(&feedback_rev);
    let latest_feedback_event_task = Arc::clone(&latest_feedback_event);
    let vault_sync_rev_task = Arc::clone(&vault_sync_rev);
    let revoked_piv_key_task = Arc::clone(&revoked_piv_key_id);
    let connected_task = Arc::clone(&connected);
    let last_error_task = Arc::clone(&last_error);
    let auth_expired_task = Arc::clone(&auth_expired);
    let remote_signout_task = Arc::clone(&remote_signout);
    let registration_task = Arc::clone(&registration_state);
    let reregister_tx_bg = reregister_tx.clone();
    let shutdown_rx_bg = shutdown_tx.subscribe();

    crate::spawn_detached(
        "KuKu STUN-prewarm",
        crate::preflight::prewarm_stun_dns_cache(),
    );
    crate::spawn_detached("KuKu Cloud-signal", async move {
        let mut net_wake_rx = global_network_wake_sender().subscribe();
        let mut power_suspend_rx = global_host_power_suspended_sender().subscribe();
        let mut origin_idx: usize = 0;
        let mut active_fallback_since: Option<Instant> = None;
        let mut seeded_healthy_origin = false;
        let mut fast_initial_pending = fast_initial_register;
        let mut consecutive_connect_failures: u32 = 0;
        let mut last_connect_err_sig: Option<String> = None;
        let mut last_connect_err_repeat: u32 = 0;
        let mut last_connect_err_logged_at: Option<Instant> = None;
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            if *power_suspend_rx.borrow() {
                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "cloud.signal",
                    "host power suspended; pausing /v1/signal reconnect loop",
                );
                while *power_suspend_rx.borrow() {
                    connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                    tokio::select! {
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                return;
                            }
                        }
                        _ = power_suspend_rx.changed() => {}
                    }
                }
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "cloud.signal",
                    "host power resumed; unparking /v1/signal reconnect loop",
                );
            }
            let _ = net_wake_rx.borrow_and_update();
            let mut active_nic_fp =
                crate::discovery::compute_local_nic_fingerprint(&crate::discovery::detect_local_lan_ips(0));
            let (primary_base, fallback_bases) = resolve_effective_cloud_base_url(&cloud_base_url);
            let mut origins = vec![primary_base];
            for fb in fallback_bases {
                if !origins.contains(&fb) {
                    origins.push(fb);
                }
            }
            if !seeded_healthy_origin {
                seeded_healthy_origin = true;
                if let Some(healthy) = preferred_healthy_official_origin()
                    && let Some(pos) = origins.iter().position(|o| o == &healthy)
                {
                    origin_idx = pos;
                    if pos != 0 {
                        active_fallback_since = Some(Instant::now());
                    }
                }
            } else if active_fallback_since
                .is_some_and(|ts| ts.elapsed() >= HEALTHY_ORIGIN_PRIMARY_RETRY_COOLDOWN)
            {
                origin_idx = 0;
                active_fallback_since = None;
            }
            let active_idx = origin_idx % origins.len();
            let active_base_url = origins[active_idx].clone();
            let ws_url = http_base_to_ws_signal(&active_base_url);
            let _ = reconnect_rx.borrow_and_update();
            let mut fast_rebind = false;
            let mut reconnect_delay = Duration::from_millis(1200);
            // S25: Bound `/v1/signal` connect with a 15s outer timeout AND make it immediately
            // interruptible by `shutdown_rx` / `reconnect_rx` / `net_wake_rx` so a half-open
            // TCP/TLS socket never deadlocks `"signal reconnect requested; resetting socket"`.
            let connect_outcome = tokio::select! {
                biased;
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                    Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "signal shutdown"))
                }
                _ = reconnect_rx.changed() => {
                    fast_rebind = true;
                    Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "signal reconnect requested"))
                }
                _ = net_wake_rx.changed() => {
                    fast_rebind = true;
                    Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "network wake reset"))
                }
                res = tokio::time::timeout(
                    Duration::from_secs(15),
                    client_ws_connect(&ws_url, "/v1/signal"),
                ) => {
                    match res {
                        Ok(r) => r,
                        Err(_) => Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            "signal websocket connect timed out after 15s",
                        )),
                    }
                }
            };
            match connect_outcome {
                Err(err) => {
                    consecutive_connect_failures = consecutive_connect_failures.saturating_add(1);
                    reconnect_delay = signal_connect_backoff(consecutive_connect_failures);
                    origin_idx = origin_idx.wrapping_add(1);
                    if origin_idx.is_multiple_of(origins.len()) {
                        active_fallback_since = None;
                        crate::ws::flush_dns_cache();
                    }
                    connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(mut eg) = last_error_task.write() {
                        *eg = Some(format!("signal connect failed: {err}"));
                    }
                    let err_msg = format!("signal connect failed url={active_base_url}: {err}");
                    let now = Instant::now();
                    let should_log = if last_connect_err_sig.as_deref() == Some(err_msg.as_str()) {
                        last_connect_err_repeat = last_connect_err_repeat.saturating_add(1);
                        last_connect_err_repeat <= 3
                            || last_connect_err_logged_at
                                .is_none_or(|t| now.duration_since(t) >= Duration::from_secs(30))
                    } else {
                        last_connect_err_sig = Some(err_msg.clone());
                        last_connect_err_repeat = 1;
                        true
                    };
                    if should_log {
                        last_connect_err_logged_at = Some(now);
                        if last_connect_err_repeat > 3 {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "cloud.signal",
                                &format!(
                                    "{err_msg} (repeat #{last_connect_err_repeat}, backoff={}ms)",
                                    reconnect_delay.as_millis()
                                ),
                            );
                        } else {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "cloud.signal",
                                &err_msg,
                            );
                        }
                    }
                }
                Ok((stream, mut rx_buf)) => {
                    consecutive_connect_failures = 0;
                    last_connect_err_sig = None;
                    last_connect_err_repeat = 0;
                    last_connect_err_logged_at = None;
                    if *power_suspend_rx.borrow() {
                        connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                        drop(stream);
                        continue;
                    }
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "cloud.signal",
                        &format!("signal connected url={active_base_url}"),
                    );
                    let _active_ws_guard = ActiveSignalWsGuard::enter();
                    record_healthy_official_origin(&active_base_url);
                    if active_idx == 0 {
                        origin_idx = 0;
                        active_fallback_since = None;
                    } else {
                        active_fallback_since.get_or_insert_with(Instant::now);
                    }
                    if trusted_cloud_authority_pubkey().is_none() {
                        let base_for_pk = active_base_url.clone();
                        tokio::spawn(async move {
                            if let Ok(pk) = CloudClient::new(&base_for_pk).fetch_authority_pubkey().await {
                                set_trusted_cloud_authority_pubkey(Some(&pk));
                            }
                        });
                    }
                    let (mut reader, mut writer) = tokio::io::split(stream);
                let _ = reregister_rx.borrow_and_update();
                let mut reg_now = registration_task
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_else(|_| MeshDeviceRegistration {
                        device_id: String::new(),
                        display_name: String::new(),
                        os_platform: String::new(),
                        node_kind: RemoteNodeKind::WindowsDesktop,
                        apk_flavor: None,
                        public_key_hex: String::new(),
                        krp_port: 0,
                        lan_addrs: Vec::new(),
                        wan_addrs: initial_wan_addrs.clone(),
                        wol_enabled: false,
                        wol_macs: Vec::new(),
                        wol_broadcast_addrs: Vec::new(),
                        requires_pin: false,
                        targets: Vec::new(),
                        ext: kuku_proto::KrpExtBag::new(),
                    });
                if let Some(ref b) = host_backend {
                    reg_now.targets = b.list_targets();
                    reg_now.requires_pin = b.requires_pin();
                }
                if reg_now.krp_port > 0 {
                    if fast_initial_pending {
                        fast_initial_pending = false;
                        let lan_list = crate::discovery::detect_local_lan_ips(reg_now.krp_port);
                        let mut wan_list = initial_wan_addrs.clone();
                        for a in &lan_list {
                            if a.starts_with('[') && !wan_list.contains(a) {
                                wan_list.push(a.clone());
                            }
                        }
                        reg_now.lan_addrs = lan_list;
                        reg_now.wan_addrs = wan_list;

                        let stun_base_url = active_base_url.clone();
                        let stun_port = reg_now.krp_port;
                        let stun_seed_wan = initial_wan_addrs.clone();
                        let stun_reg_state = Arc::clone(&registration_task);
                        let stun_reregister_tx = reregister_tx_bg.clone();
                        let stun_shutdown_rx = shutdown_rx_bg.clone();
                        tokio::spawn(async move {
                            let (lan_full, wan_full) = collect_host_signal_addrs(
                                &stun_base_url,
                                stun_port,
                                &stun_seed_wan,
                            )
                            .await;
                            if *stun_shutdown_rx.borrow() {
                                return;
                            }
                            if let Ok(mut rg) = stun_reg_state.write() {
                                rg.lan_addrs = lan_full;
                                rg.wan_addrs = wan_full;
                            }
                            stun_reregister_tx.send_modify(|v| *v = v.wrapping_add(1));
                        });
                    } else {
                        let (lan_list, wan_list) = collect_host_signal_addrs(
                            &active_base_url,
                            reg_now.krp_port,
                            &initial_wan_addrs,
                        )
                        .await;
                        reg_now.lan_addrs = lan_list;
                        reg_now.wan_addrs = wan_list;
                    }
                }
                if let Some(ref b) = host_backend {
                    let (wol_enabled, wol_macs_cfg, wol_bcasts_cfg) = b.wol_registration_config();
                    if wol_enabled && !wol_macs_cfg.is_empty() {
                        let (_, live_bcasts) =
                            crate::discovery::collect_physical_wol_macs_and_broadcasts();
                        let mut merged_bcasts = wol_bcasts_cfg;
                        merged_bcasts.extend(live_bcasts);
                        reg_now.wol_enabled = true;
                        reg_now.wol_macs = kuku_proto::cloud::normalize_wol_mac_list(&wol_macs_cfg);
                        reg_now.wol_broadcast_addrs =
                            kuku_proto::cloud::normalize_wol_broadcast_addrs(&merged_bcasts);
                    } else {
                        reg_now.wol_enabled = false;
                        reg_now.wol_macs = Vec::new();
                        reg_now.wol_broadcast_addrs = Vec::new();
                    }
                } else if !reg_now.wol_enabled {
                    reg_now.wol_macs.clear();
                    reg_now.wol_broadcast_addrs.clear();
                }
                if let Ok(mut rg) = registration_task.write() {
                    rg.lan_addrs = reg_now.lan_addrs.clone();
                    rg.wan_addrs = reg_now.wan_addrs.clone();
                    rg.wol_enabled = reg_now.wol_enabled;
                    rg.wol_macs = reg_now.wol_macs.clone();
                    rg.wol_broadcast_addrs = reg_now.wol_broadcast_addrs.clone();
                    rg.requires_pin = reg_now.requires_pin;
                    rg.targets = reg_now.targets.clone();
                    reg_now.display_name = rg.display_name.clone();
                }
                let mut reg_for_wire = reg_now.clone();
                attach_signal_register_pop_ext(&mut reg_for_wire);
                let reg_msg = SignalEnvelope::RegisterDevice {
                    access_token: access_token.clone(),
                    registration: reg_for_wire,
                    ext_proto_ver: kuku_proto::KRP_EXT_PROTO_VERSION,
                };
                if let Ok(json) = serde_json::to_string(&reg_msg)
                    && let Err(err) =
                        write_signal_ws_frame_with_timeout(&mut writer, 0x1, json.as_bytes()).await
                {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "cloud.signal",
                        &format!("signal initial register write failed: {err}"),
                    );
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    continue;
                }

                let mut chunk = [0u8; 8192];
                let mut rx_frag: Option<(u8, Vec<u8>)> = None;
                let mut hb_interval = tokio::time::interval(Duration::from_secs(10));
                hb_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                hb_interval.tick().await;
                let mut hb_ticks: u32 = 0;
                let mut last_server_rx = Instant::now();
                let mut last_server_rx_wall = SystemTime::now();
                let (broker_tx, mut broker_rx) = mpsc::unbounded_channel::<SignalBrokerCmd>();
                let mut punch_waiters: HashMap<
                    String,
                    oneshot::Sender<Result<PunchHoleReadyPayload, String>>,
                > = HashMap::new();
                let mut relay_open_window: std::collections::VecDeque<Instant> =
                    std::collections::VecDeque::with_capacity(8);
                let sig_punch_gate = Arc::new(std::sync::Mutex::new(
                    crate::p2p::puncher::PunchOfferRateGate::new(),
                ));
                let (sig_out_tx, mut sig_out_rx) = mpsc::unbounded_channel::<String>();
                let mut wol_relay_window: std::collections::VecDeque<Instant> =
                    std::collections::VecDeque::with_capacity(8);
                let relay_dial_slots = Arc::new(tokio::sync::Semaphore::new(32));
                let broker_key = (
                    active_base_url.trim().trim_end_matches('/').to_owned(),
                    access_token.clone(),
                );
                struct SignalBrokerGuard {
                    key: (String, String),
                    tx: mpsc::UnboundedSender<SignalBrokerCmd>,
                }
                impl Drop for SignalBrokerGuard {
                    fn drop(&mut self) {
                        if let Some(map) = ACTIVE_SIGNAL_BROKERS.get()
                            && let Ok(mut bg) = map.write()
                            && bg.get(&self.key).is_some_and(|cur| cur.same_channel(&self.tx))
                        {
                            bg.remove(&self.key);
                        }
                    }
                }
                let _broker_guard = SignalBrokerGuard {
                    key: broker_key.clone(),
                    tx: broker_tx.clone(),
                };
                let mut pending_reauth_nonce: Option<String> = None;
                // Drain wake/reconnect signals queued while this fresh handshake/register was
                // already in flight so they don't immediately tear down the brand-new socket.
                let _ = reconnect_rx.borrow_and_update();
                let _ = net_wake_rx.borrow_and_update();

                loop {
                    let mut peer_closed = false;
                    while let Ok(Some(ws_frame)) =
                        crate::ws::try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag)
                    {
                        match ws_frame {
                            WsFrame::Close(_) => {
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "cloud.signal",
                                    &format!("signal ws closed by peer url={active_base_url}"),
                                );
                                peer_closed = true;
                                break;
                            }
                            WsFrame::Ping(p) => {
                                if let Err(err) =
                                    write_signal_ws_frame_with_timeout(&mut writer, 0xA, &p).await
                                {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "cloud.signal",
                                        &format!("signal pong write failed: {err}"),
                                    );
                                    connected_task
                                        .store(false, std::sync::atomic::Ordering::SeqCst);
                                    peer_closed = true;
                                    break;
                                }
                            }
                            WsFrame::Text(txt) => {
                                if let Ok(env) = serde_json::from_str::<SignalEnvelope>(&txt) {
                                    match env {
                                        SignalEnvelope::HeartbeatAck {
                                            server_time_ms,
                                            reauth_nonce,
                                        } => {
                                            if server_time_ms > 0 {
                                                kuku_proto::calibrate_server_clock_from_epoch_ms(
                                                    server_time_ms,
                                                );
                                            }
                                            if let Some(nonce) = reauth_nonce
                                                .map(|s| s.trim().to_owned())
                                                .filter(|s| !s.is_empty())
                                            {
                                                pending_reauth_nonce = Some(nonce);
                                            }
                                            connected_task.store(true, std::sync::atomic::Ordering::SeqCst);
                                        }
                                        SignalEnvelope::Registered {
                                            policy: p,
                                            nodes: n,
                                            network_profile,
                                            relay_nodes,
                                            display_name,
                                            avatar,
                                            client_prefs_json: reg_prefs,
                                            client_country_code,
                                            ..
                                        } => {
                                            crate::mobile_antifraud::record_observed_client_country(
                                                client_country_code.as_deref(),
                                            );
                                            connected_task.store(true, std::sync::atomic::Ordering::SeqCst);
                                            if let Some(cp) = reg_prefs.filter(|s| !s.is_empty())
                                                && let Ok(mut cg) = client_prefs_task.write()
                                            {
                                                *cg = Some(cp);
                                            }
                                            if !display_name.is_empty() || !avatar.is_empty() {
                                                if let Ok(mut pg) = profile_task.write() {
                                                    *pg = Some((display_name, avatar));
                                                }
                                                profile_rev_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                            } else {
                                                let prof_cloud = CloudClient::new(&active_base_url);
                                                let prof_tok = access_token.clone();
                                                let prof_slot = Arc::clone(&profile_task);
                                                let prefs_slot = Arc::clone(&client_prefs_task);
                                                let prof_rev = Arc::clone(&profile_rev_task);
                                                crate::spawn_detached("kuku-profile-sync", async move {
                                                    if let Ok(prof) = prof_cloud.get_profile(&prof_tok).await {
                                                        if let Ok(mut pg) = prof_slot.write() {
                                                            *pg = Some((prof.display_name, prof.avatar));
                                                        }
                                                        if let Some(cp) = prof.client_prefs_json.filter(|s| !s.is_empty())
                                                            && let Ok(mut cg) = prefs_slot.write()
                                                        {
                                                            *cg = Some(cp);
                                                        }
                                                        prof_rev.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                                    }
                                                });
                                            }
                                            if let Some(np) = network_profile {
                                                let _ = crate::net_profile::apply_network_profile(*np, true);
                                            }
                                            if !relay_nodes.is_empty() {
                                                cache_official_relay_certs(
                                                    &active_base_url,
                                                    None,
                                                    relay_nodes,
                                                );
                                            }
                                            let warm_cloud = CloudClient::new(&active_base_url);
                                            let warm_tok = access_token.clone();
                                            let _ = peek_or_warm_official_relay_rtts(&warm_cloud, &warm_tok);
                                            if let Ok(mut bg) = ACTIVE_SIGNAL_BROKERS
                                                .get_or_init(|| RwLock::new(HashMap::new()))
                                                .write()
                                            {
                                                bg.insert(broker_key.clone(), broker_tx.clone());
                                            }
                                            if let Ok(mut eg) = last_error_task.write() {
                                                *eg = None;
                                            }
                                            if let Ok(mut pg) = policy_task.write() {
                                                *pg = p;
                                            }
                                            if let Ok(mut ng) = nodes_task.write() {
                                                *ng = n;
                                            }
                                            nodes_rev_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                        }
                                        SignalEnvelope::DirectorySnapshot { nodes: n } => {
                                            if let Ok(mut ng) = nodes_task.write() {
                                                *ng = n;
                                            }
                                            nodes_rev_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                        }
                                        SignalEnvelope::PolicyUpdated { policy: p } => {
                                            if let Ok(mut pg) = policy_task.write() {
                                                *pg = p;
                                            }
                                        }
                                        SignalEnvelope::ProfileUpdated {
                                            display_name,
                                            avatar,
                                            client_prefs_json: pushed_prefs,
                                            ..
                                        } => {
                                            if let Ok(mut pg) = profile_task.write() {
                                                *pg = Some((display_name, avatar));
                                            }
                                            if let Some(cp) = pushed_prefs.filter(|s| !s.is_empty())
                                                && let Ok(mut cg) = client_prefs_task.write()
                                            {
                                                *cg = Some(cp);
                                            }
                                            profile_rev_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                        }
                                        SignalEnvelope::NetworkProfileUpdated { network_profile } => {
                                            let _ = crate::net_profile::apply_network_profile(network_profile, true);
                                        }
                                        SignalEnvelope::CloudEndpointMigrated { directive } => {
                                            let allow_loopback = active_base_url.contains("127.0.0.1")
                                                || active_base_url.contains("localhost")
                                                || active_base_url.contains("[::1]");
                                            if crate::net_profile::apply_verified_endpoint_directive(
                                                &directive,
                                                allow_loopback,
                                            )
                                            .is_ok()
                                            {
                                                let new_clean = directive
                                                    .primary_cloud_base_url
                                                    .trim()
                                                    .trim_end_matches('/');
                                                if !new_clean.is_empty() && new_clean != active_base_url {
                                                    fast_rebind = true;
                                                    let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
                                                    break;
                                                }
                                            } else {
                                                tracing::warn!(
                                                    primary = %directive.primary_cloud_base_url,
                                                    "rejected CloudEndpointMigrated directive: failed offline Ed25519 root authority verification"
                                                );
                                            }
                                        }
                                        SignalEnvelope::RemoteAccountSignOut {
                                            target_device_id,
                                            ..
                                        } => {
                                            if target_device_id == reg_now.device_id {
                                                connected_task.store(
                                                    false,
                                                    std::sync::atomic::Ordering::SeqCst,
                                                );
                                                remote_signout_task.store(
                                                    true,
                                                    std::sync::atomic::Ordering::SeqCst,
                                                );
                                                auth_expired_task.store(
                                                    true,
                                                    std::sync::atomic::Ordering::SeqCst,
                                                );
                                                let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
                                                return;
                                            }
                                        }
                                        SignalEnvelope::PeerDeviceRevoked {
                                            revoked_device_id,
                                            revoked_pubkey_hex,
                                            reason,
                                            revoked_at_ms,
                                        } => {
                                            if revoked_device_id != reg_now.device_id
                                                && let Some(ref b) = host_backend
                                            {
                                                b.on_peer_device_revoked(
                                                    &revoked_device_id,
                                                    revoked_pubkey_hex.as_deref(),
                                                    &reason,
                                                    revoked_at_ms,
                                                );
                                            }
                                        }
                                        SignalEnvelope::VaultSyncUpdated { revision, .. } => {
                                            vault_sync_rev_task.store(
                                                revision.max(1),
                                                std::sync::atomic::Ordering::SeqCst,
                                            );
                                        }
                                        SignalEnvelope::PivKeyRevoked { key_id, .. } => {
                                            if let Ok(mut g) = revoked_piv_key_task.write() {
                                                *g = Some(key_id);
                                            }
                                        }
                                        SignalEnvelope::PunchHoleReady {
                                            session_id,
                                            host_addrs,
                                            ext,
                                            ..
                                        } => {
                                            if let Some(waiter) = punch_waiters.remove(&session_id) {
                                                let _ = waiter.send(Ok(PunchHoleReadyPayload {
                                                    host_addrs,
                                                    ext,
                                                }));
                                            }
                                        }
                                        SignalEnvelope::RelayOpen {
                                            session_id,
                                            relay_ws_url,
                                            host_token,
                                            policy: session_policy,
                                            is_self_hosted,
                                            relay_cert,
                                            ext,
                                            ..
                                        } => {
                                            if let Some(notice) = extract_session_safety_notice(&ext)
                                                && let Some(ref b) = host_backend
                                            {
                                                b.on_session_safety_notice(notice);
                                            }
                                            let now_inst = Instant::now();
                                            while relay_open_window
                                                .front()
                                                .is_some_and(|t| now_inst.duration_since(*t) > Duration::from_secs(10))
                                            {
                                                relay_open_window.pop_front();
                                            }
                                            let rate_ok = relay_open_window.len() < 12;
                                            let host_tok_ok = !host_token.trim().is_empty()
                                                && host_token.len() <= 1024;
                                            let cloud_is_local = cloud_base_url.contains("127.0.0.1")
                                                || cloud_base_url.contains("localhost")
                                                || cloud_base_url.contains("[::1]");
                                            let target_ok = is_relay_open_target_allowed(
                                                &active_base_url,
                                                &relay_ws_url,
                                                is_self_hosted,
                                                relay_cert.as_ref(),
                                                cloud_is_local,
                                            );
                                            if rate_ok
                                                && host_tok_ok
                                                && target_ok
                                                && let Some(ref b) = host_backend
                                                && let Ok(permit) = Arc::clone(&relay_dial_slots).try_acquire_owned()
                                            {
                                                relay_open_window.push_back(now_inst);
                                                let host_url = build_host_relay_dial_url(&relay_ws_url, &host_token);
                                                if !is_self_hosted && !cloud_is_local {
                                                    crate::ws::mark_public_wan_relay_target(&host_url);
                                                }
                                                let backend_clone = Arc::clone(b);
                                                let effective_policy = if is_self_hosted {
                                                    None
                                                } else {
                                                    Some(session_policy)
                                                };
                                                let receipt_ctx = if is_self_hosted || session_id.trim().is_empty() {
                                                    None
                                                } else {
                                                    Some((
                                                        CloudClient::new(&active_base_url),
                                                        access_token.clone(),
                                                        session_id,
                                                    ))
                                                };
                                                tokio::spawn(async move {
                                                    let _permit = permit;
                                                    if let Some((cli, tok_r, sid_r)) = receipt_ctx {
                                                        let host_meter = crate::ws::get_or_create_relay_byte_meter(&sid_r, "host");
                                                        let (done_tx, mut done_rx) = watch::channel(false);
                                                        let cli_periodic = cli.clone();
                                                        let tok_periodic = tok_r.clone();
                                                        let sid_periodic = sid_r.clone();
                                                        let meter_periodic = Arc::clone(&host_meter);
                                                        tokio::spawn(async move {
                                                            let mut tick = tokio::time::interval(Duration::from_secs(15));
                                                            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                                                            tick.tick().await;
                                                            loop {
                                                                tokio::select! {
                                                                    _ = done_rx.changed() => break,
                                                                    _ = tick.tick() => {
                                                                        let tx_b = meter_periodic.tx_bytes.load(std::sync::atomic::Ordering::Relaxed);
                                                                        let rx_b = meter_periodic.rx_bytes.load(std::sync::atomic::Ordering::Relaxed);
                                                                        if tx_b > 0 || rx_b > 0 {
                                                                            let _ = cli_periodic.report_relay_traffic_receipt(
                                                                                &tok_periodic,
                                                                                &kuku_proto::RelayTrafficReceiptRequest {
                                                                                    session_id: sid_periodic.clone(),
                                                                                    role: "host".to_owned(),
                                                                                    tx_bytes: tx_b,
                                                                                    rx_bytes: rx_b,
                                                                                    closed: false,
                                                                                },
                                                                            ).await;
                                                                        }
                                                                    }
                                                                }
                                                            }
                                                        });
                                                        if let Err(err) = connect_host_to_relay_ws(
                                                            &host_url,
                                                            backend_clone,
                                                            effective_policy,
                                                        )
                                                        .await
                                                        {
                                                            let safe_url = redact_relay_url_for_log(&host_url);
                                                            kuku_proto::record_diag(
                                                                kuku_proto::DiagLevel::Warn,
                                                                "net.signal",
                                                                &format!(
                                                                    "host outbound relay dial failed url={safe_url} self_hosted={is_self_hosted}: {err}"
                                                                ),
                                                            );
                                                            tracing::warn!(
                                                                url = %safe_url,
                                                                is_self_hosted,
                                                                err = %err,
                                                                "host outbound relay dial failed"
                                                            );
                                                        }
                                                        let _ = done_tx.send(true);
                                                        let tx_final = host_meter.tx_bytes.load(std::sync::atomic::Ordering::Relaxed);
                                                        let rx_final = host_meter.rx_bytes.load(std::sync::atomic::Ordering::Relaxed);
                                                        crate::ws::remove_relay_byte_meter(&sid_r, "host");
                                                        let _ = cli.report_relay_traffic_receipt(
                                                            &tok_r,
                                                            &kuku_proto::RelayTrafficReceiptRequest {
                                                                session_id: sid_r,
                                                                role: "host".to_owned(),
                                                                tx_bytes: tx_final,
                                                                rx_bytes: rx_final,
                                                                closed: true,
                                                            },
                                                        ).await;
                                                    } else if let Err(err) = connect_host_to_relay_ws(
                                                        &host_url,
                                                        backend_clone,
                                                        effective_policy,
                                                    )
                                                    .await
                                                    {
                                                        let safe_url = redact_relay_url_for_log(&host_url);
                                                        kuku_proto::record_diag(
                                                            kuku_proto::DiagLevel::Warn,
                                                            "net.signal",
                                                            &format!(
                                                                "host outbound relay dial failed url={safe_url} self_hosted={is_self_hosted}: {err}"
                                                            ),
                                                        );
                                                        tracing::warn!(
                                                            url = %safe_url,
                                                            is_self_hosted,
                                                            err = %err,
                                                            "host outbound relay dial failed"
                                                        );
                                                    }
                                                });
                                            } else if !target_ok {
                                                kuku_proto::record_diag(
                                                    kuku_proto::DiagLevel::Warn,
                                                    "net.signal",
                                                    &format!(
                                                        "blocked untrusted or expired RelayOpen target session_id={session_id} url={relay_ws_url} self_hosted={is_self_hosted}"
                                                    ),
                                                );
                                                tracing::warn!(
                                                    relay_ws_url = %relay_ws_url,
                                                    is_self_hosted,
                                                    "blocked untrusted or SSRF RelayOpen target from signaling channel"
                                                );
                                            } else if !rate_ok || !host_tok_ok {
                                                kuku_proto::record_diag(
                                                    kuku_proto::DiagLevel::Warn,
                                                    "net.signal",
                                                    &format!(
                                                        "dropped RelayOpen session_id={session_id} rate_ok={rate_ok} host_tok_ok={host_tok_ok}"
                                                    ),
                                                );
                                                tracing::warn!(
                                                    rate_ok,
                                                    host_tok_ok,
                                                    "dropped RelayOpen from signaling channel due to rate limit or invalid host token"
                                                );
                                            } else if host_backend.is_some() {
                                                kuku_proto::record_diag(
                                                    kuku_proto::DiagLevel::Warn,
                                                    "net.signal",
                                                    &format!(
                                                        "dropped RelayOpen session_id={session_id}: active relay session slots exhausted"
                                                    ),
                                                );
                                                tracing::warn!(
                                                    session_id = %session_id,
                                                    "dropped RelayOpen: active relay session slots exhausted"
                                                );
                                            } else {
                                                kuku_proto::record_diag(
                                                    kuku_proto::DiagLevel::Warn,
                                                    "net.signal",
                                                    &format!(
                                                        "dropped RelayOpen session_id={session_id}: local host_backend is None"
                                                    ),
                                                );
                                            }
                                        }
                                        SignalEnvelope::PunchHoleOffer {
                                            session_id,
                                            controller_device_id,
                                            peer_addrs,
                                            ext,
                                        } => {
                                            if let Some(notice) = extract_session_safety_notice(&ext)
                                                && let Some(ref b) = host_backend
                                            {
                                                b.on_session_safety_notice(notice);
                                            }
                                            let allow_offer = sig_punch_gate
                                                .lock()
                                                .ok()
                                                .is_some_and(|mut g| {
                                                    g.allow_offer(
                                                        &controller_device_id,
                                                        &session_id,
                                                        Instant::now(),
                                                    )
                                                });
                                            if !allow_offer {
                                                tracing::warn!(
                                                    controller = %controller_device_id,
                                                    "rate-limited excessive PunchHoleOffer burst on signaling channel"
                                                );
                                            } else {
                                                let cloud_is_local = cloud_base_url.contains("127.0.0.1")
                                                    || cloud_base_url.contains("localhost")
                                                    || cloud_base_url.contains("[::1]");
                                                let same_nat_peer =
                                                    punch_addrs_share_public_wan_ipv4(&peer_addrs);
                                                let safe_peer_addrs =
                                                    sanitize_punch_hole_candidates_with_options(
                                                        &peer_addrs,
                                                        cloud_is_local,
                                                        same_nat_peer,
                                                        8,
                                                    );
                                                let offer_prof = crate::net_profile::active_network_profile();
                                                let allow_udp_punch = offer_prof.enable_udp_hole_punch
                                                    && crate::preflight::execute_udp_preflight().allows_wan_punch();
                                                let allow_tcp_simul = offer_prof.enable_tcp_simul_open;
                                                let host_krp_port = reg_now.krp_port;
                                                let punch_token = extract_punch_token(&ext);
                                                let peer_nat_hint = decode_nat_hint_from_ext(&ext);
                                                if allow_udp_punch && !safe_peer_addrs.is_empty() {
                                                    crate::udp_fast::active_host_punch_towards_with_nat_hint(
                                                        &safe_peer_addrs,
                                                        false,
                                                        punch_token,
                                                        peer_nat_hint,
                                                    );
                                                }
                                                if allow_tcp_simul {
                                                    spawn_tcp_simul_open_towards(
                                                        safe_peer_addrs,
                                                        host_krp_port,
                                                        offer_prof.enable_ipv6_direct,
                                                    );
                                                }
                                                if host_krp_port > 0 {
                                                    let known_pub_v4 =
                                                        crate::portmap::active_portmap_external_ipv4()
                                                            .or_else(crate::udp_fast::cached_host_wan_ipv4);
                                                    let allow_v6 = offer_prof.enable_ipv6_direct;
                                                    let seed_wan = reg_now.wan_addrs.clone();
                                                    let host_dev_id = reg_now.device_id.clone();
                                                    let gate_c = Arc::clone(&sig_punch_gate);
                                                    let out_tx = sig_out_tx.clone();
                                                    tokio::spawn(async move {
                                                        spawn_nonblocking_host_punch_ready_and_trickle(
                                                            HostPunchReplyContext {
                                                                session_id,
                                                                controller_device_id,
                                                                host_device_id: host_dev_id,
                                                                host_krp_port,
                                                                allow_udp_punch,
                                                                allow_ipv6_direct: allow_v6,
                                                                punch_token,
                                                                extra_stun: None,
                                                                seed_wan,
                                                                known_pub_v4_for_manual: known_pub_v4,
                                                                is_self_hosted: false,
                                                            },
                                                            gate_c,
                                                            out_tx,
                                                        )
                                                        .await;
                                                    });
                                                }
                                            }
                                        }
                                        SignalEnvelope::WakeOnLanRequest {
                                            target_device_id,
                                            controller_device_id,
                                            macs,
                                            broadcast_addrs,
                                            lan_addrs,
                                        } => {
                                            let now_inst = Instant::now();
                                            while wol_relay_window.front().is_some_and(|t| {
                                                now_inst.duration_since(*t) > Duration::from_secs(10)
                                            }) {
                                                wol_relay_window.pop_front();
                                            }
                                            if wol_relay_window.len() >= 8 {
                                                tracing::warn!(
                                                    target_device_id = %target_device_id,
                                                    controller_device_id = %controller_device_id,
                                                    "rate-limited excessive WakeOnLanRequest burst on signaling channel"
                                                );
                                            } else {
                                                wol_relay_window.push_back(now_inst);
                                                tokio::spawn(async move {
                                                    if let Ok(report) =
                                                        tokio::task::spawn_blocking(move || {
                                                            crate::discovery::send_wol_magic_packets(
                                                                &macs,
                                                                &broadcast_addrs,
                                                                &lan_addrs,
                                                            )
                                                        })
                                                        .await
                                                    {
                                                        kuku_proto::record_diag(
                                                            kuku_proto::DiagLevel::Info,
                                                            "net.wol",
                                                            &format!(
                                                                "relayed WoL magic packets target={} controller={} macs={:?} sent={} destinations={}",
                                                                target_device_id,
                                                                controller_device_id,
                                                                report.normalized_macs,
                                                                report.packets_sent,
                                                                report.destinations.len(),
                                                            ),
                                                        );
                                                    }
                                                });
                                            }
                                        }
                                        SignalEnvelope::Error { code, message } => {
                                            if code != "target_offline" {
                                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                                if let Ok(mut eg) = last_error_task.write() {
                                                    *eg = Some(format!("{code}: {message}"));
                                                }
                                                kuku_proto::record_diag(
                                                    kuku_proto::DiagLevel::Warn,
                                                    "cloud.signal",
                                                    &format!("signal server error code={code}: {message}"),
                                                );
                                                reconnect_delay =
                                                    signal_reconnect_delay_for_server_error(
                                                        &code,
                                                        reconnect_delay,
                                                    );
                                            }
                                            if matches!(
                                                code.as_str(),
                                                "unauthorized"
                                                    | "register_denied"
                                                    | "unofficial_client_disconnected"
                                            ) {
                                                if matches!(
                                                    code.as_str(),
                                                    "register_denied"
                                                        | "unofficial_client_disconnected"
                                                ) {
                                                    remote_signout_task.store(
                                                        true,
                                                        std::sync::atomic::Ordering::SeqCst,
                                                    );
                                                }
                                                auth_expired_task.store(true, std::sync::atomic::Ordering::SeqCst);
                                                let _ = tokio::time::timeout(
                                                    Duration::from_millis(250),
                                                    write_ws_frame(&mut writer, 0x8, &[], true),
                                                )
                                                .await;
                                                return;
                                            }
                                        }
                                        SignalEnvelope::KrpExtension {
                                            from_device_id,
                                            session_id,
                                            schema,
                                            payload,
                                            ..
                                        } if schema == kuku_proto::EXT_SCHEMA_P2P_TRICKLE_V1
                                            || schema == kuku_proto::EXT_SCHEMA_P2P_ICE_V2 =>
                                        {
                                            crate::p2p::ice::deliver_signaling_trickle_extension(
                                                &schema,
                                                from_device_id.as_deref(),
                                                session_id.as_deref(),
                                                &payload,
                                            );
                                        }
                                        SignalEnvelope::KrpExtension {
                                            schema,
                                            payload,
                                            ..
                                        } if schema == "kuku.feedback.updated.v1" => {
                                            if let Ok(mut slot) = latest_feedback_event_task.write() {
                                                *slot = Some(payload.as_value().clone());
                                            }
                                            feedback_rev_task.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                        }
                                        SignalEnvelope::KrpExtension {
                                            schema,
                                            must_understand: true,
                                            ..
                                        } => {
                                            tracing::warn!(
                                                schema = %schema,
                                                "ignoring unsupported must_understand SignalEnvelope::KrpExtension"
                                            );
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    if peer_closed {
                        break;
                    }

                    tokio::select! {
                        biased;
                        _ = shutdown_rx.changed() => {
                            if *shutdown_rx.borrow() {
                                let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                return;
                            }
                        }
                        _ = power_suspend_rx.changed() => {
                            if *power_suspend_rx.borrow() {
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Info,
                                    "cloud.signal",
                                    "host power suspended; closing active /v1/signal websocket",
                                );
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(250),
                                    async {
                                        let _ = write_ws_frame(
                                            &mut writer,
                                            0x8,
                                            &1000u16.to_be_bytes(),
                                            true,
                                        )
                                        .await;
                                        let _ = tokio::io::AsyncWriteExt::shutdown(&mut writer).await;
                                    },
                                )
                                .await;
                                break;
                            }
                        }
                        _ = net_wake_rx.changed() => {
                            let _ = net_wake_rx.borrow_and_update();
                            connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                            crate::ws::flush_dns_cache();
                            reset_network_transports();
                            let _ = tokio::time::timeout(
                                Duration::from_millis(80),
                                write_ws_frame(&mut writer, 0x8, &[], true),
                            )
                            .await;
                            fast_rebind = true;
                            break;
                        }
                        _ = reconnect_rx.changed() => {
                            let _ = reconnect_rx.borrow_and_update();
                            connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "cloud.signal",
                                "signal reconnect requested; resetting socket",
                            );
                            crate::ws::flush_dns_cache();
                            reset_network_transports();
                            let _ = tokio::time::timeout(
                                Duration::from_millis(120),
                                write_ws_frame(&mut writer, 0x8, &[], true),
                            )
                            .await;
                            fast_rebind = true;
                            break;
                        }
                        _ = reregister_rx.changed() => {
                            let _ = reregister_rx.borrow_and_update();
                            if let Ok(latest) = registration_task.read() {
                                reg_now.display_name = latest.display_name.clone();
                                reg_now.requires_pin = latest.requires_pin;
                                reg_now.targets = latest.targets.clone();
                                reg_now.lan_addrs = latest.lan_addrs.clone();
                                reg_now.wan_addrs = latest.wan_addrs.clone();
                                reg_now.wol_enabled = latest.wol_enabled;
                                reg_now.wol_macs = latest.wol_macs.clone();
                                reg_now.wol_broadcast_addrs = latest.wol_broadcast_addrs.clone();
                            }
                            if let Some(ref b) = host_backend {
                                reg_now.targets = b.list_targets();
                                reg_now.requires_pin = b.requires_pin();
                                let (wol_enabled, wol_macs_cfg, wol_bcasts_cfg) =
                                    b.wol_registration_config();
                                if wol_enabled && !wol_macs_cfg.is_empty() {
                                    let (_, live_bcasts) =
                                        crate::discovery::collect_physical_wol_macs_and_broadcasts();
                                    let mut merged_bcasts = wol_bcasts_cfg;
                                    merged_bcasts.extend(live_bcasts);
                                    reg_now.wol_enabled = true;
                                    reg_now.wol_macs =
                                        kuku_proto::cloud::normalize_wol_mac_list(&wol_macs_cfg);
                                    reg_now.wol_broadcast_addrs =
                                        kuku_proto::cloud::normalize_wol_broadcast_addrs(
                                            &merged_bcasts,
                                        );
                                } else {
                                    reg_now.wol_enabled = false;
                                    reg_now.wol_macs = Vec::new();
                                    reg_now.wol_broadcast_addrs = Vec::new();
                                }
                            } else if !reg_now.wol_enabled {
                                reg_now.wol_macs.clear();
                                reg_now.wol_broadcast_addrs.clear();
                            }
                            if let Ok(mut rg) = registration_task.write() {
                                rg.wol_enabled = reg_now.wol_enabled;
                                rg.wol_macs = reg_now.wol_macs.clone();
                                rg.wol_broadcast_addrs = reg_now.wol_broadcast_addrs.clone();
                            }
                            // S24: Always attach fresh DPoP + session bind ext on reregister frames
                            // so signal reregistrations after clock calibration or network switches
                            // self-heal session binding immediately.
                            attach_signal_register_pop_ext(&mut reg_now);
                            let reg_msg = SignalEnvelope::RegisterDevice {
                                access_token: access_token.clone(),
                                registration: reg_now.clone(),
                                ext_proto_ver: kuku_proto::KRP_EXT_PROTO_VERSION,
                            };
                            if let Ok(json) = serde_json::to_string(&reg_msg)
                                && let Err(err) = write_signal_ws_frame_with_timeout(
                                    &mut writer,
                                    0x1,
                                    json.as_bytes(),
                                )
                                .await
                            {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "cloud.signal",
                                    &format!("signal reregister write failed: {err}"),
                                );
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                break;
                            }
                        }
                        Some(out_json) = sig_out_rx.recv() => {
                            if let Err(err) = write_signal_ws_frame_with_timeout(
                                &mut writer,
                                0x1,
                                out_json.as_bytes(),
                            )
                            .await
                            {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "cloud.signal",
                                    &format!("signal async punch/trickle write failed: {err}"),
                                );
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                break;
                            }
                        }
                        cmd_opt = broker_rx.recv() => {
                            if let Some(cmd) = cmd_opt {
                                match cmd {
                                    SignalBrokerCmd::PunchHole {
                                        target_device_id,
                                        session_id,
                                        controller_addrs,
                                        punch_token,
                                        nat_hint,
                                        reply_tx,
                                    } => {
                                        let mut punch_ext = kuku_proto::KrpExtBag::new();
                                        let prioritized_ctrl_addrs =
                                            prepare_controller_punch_ext_and_addrs(
                                                &mut punch_ext,
                                                &controller_addrs,
                                                punch_token,
                                                nat_hint,
                                            );
                                        if let Ok(json) = serde_json::to_string(&SignalEnvelope::PunchHoleRequest {
                                            target_device_id,
                                            session_id: session_id.clone(),
                                            controller_addrs: prioritized_ctrl_addrs,
                                            ext: punch_ext,
                                        }) {
                                            punch_waiters.insert(session_id.clone(), reply_tx);
                                            if let Err(err) = write_signal_ws_frame_with_timeout(
                                                &mut writer,
                                                0x1,
                                                json.as_bytes(),
                                            )
                                            .await
                                            {
                                                kuku_proto::record_diag(
                                                    kuku_proto::DiagLevel::Warn,
                                                    "cloud.signal",
                                                    &format!("signal punch_hole write failed: {err}"),
                                                );
                                                if let Some(tx) = punch_waiters.remove(&session_id) {
                                                    let _ = tx.send(Err(format!("signal write failed: {err}")));
                                                }
                                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                                break;
                                            }
                                        }
                                    }
                                    SignalBrokerCmd::EphemeralBridge {
                                        target_device_id,
                                        session_id,
                                        relay_ws_url,
                                        host_token,
                                        reply_tx,
                                    } => {
                                        if let Ok(json) = serde_json::to_string(
                                            &SignalEnvelope::EphemeralSelfHostedBridge {
                                                target_device_id,
                                                session_id,
                                                relay_ws_url,
                                                host_token,
                                                ext: kuku_proto::KrpExtBag::new(),
                                            },
                                        ) {
                                            let res = write_signal_ws_frame_with_timeout(
                                                &mut writer,
                                                0x1,
                                                json.as_bytes(),
                                            )
                                            .await;
                                            let is_err = res.is_err();
                                            if let Err(ref err) = res {
                                                kuku_proto::record_diag(
                                                    kuku_proto::DiagLevel::Warn,
                                                    "cloud.signal",
                                                    &format!("signal ephemeral_bridge write failed: {err}"),
                                                );
                                            }
                                            let _ = reply_tx.send(res);
                                            if is_err {
                                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ = hb_interval.tick() => {
                            let mono_stale = last_server_rx.elapsed() > Duration::from_secs(35);
                            let wall_stale = last_server_rx_wall
                                .elapsed()
                                .is_ok_and(|d| d > Duration::from_secs(35));
                            if mono_stale || wall_stale {
                                let cur_nic_fp = crate::discovery::compute_local_nic_fingerprint(
                                    &crate::discovery::detect_local_lan_ips(0),
                                );
                                let nic_changed = cur_nic_fp != active_nic_fp;
                                if nic_changed && cur_nic_fp != 0 {
                                    active_nic_fp = cur_nic_fp;
                                }
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "cloud.signal",
                                    &format!(
                                        "signal stale rx timeout (mono_stale={mono_stale} wall_stale={wall_stale} nic_changed={nic_changed}); reconnecting"
                                    ),
                                );
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                crate::ws::flush_dns_cache();
                                if nic_changed {
                                    reset_network_transports_inner(false);
                                }
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(120),
                                    write_ws_frame(&mut writer, 0x8, &[], true),
                                )
                                .await;
                                fast_rebind = true;
                                break;
                            }
                            let cur_nic_fp = crate::discovery::compute_local_nic_fingerprint(
                                &crate::discovery::detect_local_lan_ips(0),
                            );
                            if cur_nic_fp != active_nic_fp && cur_nic_fp != 0 {
                                active_nic_fp = cur_nic_fp;
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "cloud.signal",
                                    "signal local NIC changed; reconnecting",
                                );
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                crate::ws::flush_dns_cache();
                                reset_network_transports();
                                crate::spawn_detached(
                                    "KuKu STUN-prewarm",
                                    crate::preflight::prewarm_stun_dns_cache(),
                                );
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(80),
                                    write_ws_frame(&mut writer, 0x8, &[], true),
                                )
                                .await;
                                fast_rebind = true;
                                break;
                            }
                            if let Err(err) =
                                write_signal_ws_frame_with_timeout(&mut writer, 0x9, &[]).await
                            {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "cloud.signal",
                                    &format!("signal ping write failed: {err}"),
                                );
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                crate::ws::flush_dns_cache();
                                reset_network_transports();
                                fast_rebind = true;
                                break;
                            }
                            hb_ticks = hb_ticks.wrapping_add(1);
                            let targets = host_backend
                                .as_ref()
                                .map(|b| b.list_targets())
                                .unwrap_or_default();
                            let (hb_lan, hb_wan) = if reg_now.krp_port > 0 && hb_ticks.is_multiple_of(3) {
                                collect_host_signal_addrs(
                                    &active_base_url,
                                    reg_now.krp_port,
                                    &initial_wan_addrs,
                                )
                                .await
                            } else {
                                (Vec::new(), Vec::new())
                            };
                            let reauth_dpop = pending_reauth_nonce.take().and_then(|nonce| {
                                crate::session_pop::build_signal_reauth_dpop(
                                    &nonce,
                                    &reg_now.device_id,
                                    Some(&access_token),
                                )
                            });
                            let hb = SignalEnvelope::Heartbeat {
                                device_id: reg_now.device_id.clone(),
                                targets,
                                lan_addrs: hb_lan,
                                wan_addrs: hb_wan,
                                reauth_dpop,
                            };
                            if let Ok(json) = serde_json::to_string(&hb)
                                && let Err(err) = write_signal_ws_frame_with_timeout(
                                    &mut writer,
                                    0x1,
                                    json.as_bytes(),
                                )
                                .await
                            {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "cloud.signal",
                                    &format!("signal heartbeat write failed: {err}"),
                                );
                                connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                crate::ws::flush_dns_cache();
                                reset_network_transports();
                                fast_rebind = true;
                                break;
                            }
                        }
                        read_res = reader.read(&mut chunk) => {
                            match read_res {
                                Ok(0) => {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "cloud.signal",
                                        &format!("signal ws EOF url={active_base_url}"),
                                    );
                                    connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                    break;
                                }
                                Err(err) => {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "cloud.signal",
                                        &format!("signal ws read error url={active_base_url}: {err}"),
                                    );
                                    connected_task.store(false, std::sync::atomic::Ordering::SeqCst);
                                    break;
                                }
                                Ok(n) => {
                                    last_server_rx = Instant::now();
                                    last_server_rx_wall = SystemTime::now();
                                    rx_buf.extend_from_slice(&chunk[..n]);
                                }
                            }
                        }
                    }
                }
            }
            }

            if *shutdown_rx.borrow() {
                break;
            }
            if !fast_rebind {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break;
                        }
                    }
                    _ = power_suspend_rx.changed() => {}
                    _ = net_wake_rx.changed() => {
                        consecutive_connect_failures = 0;
                        last_connect_err_sig = None;
                        last_connect_err_repeat = 0;
                        last_connect_err_logged_at = None;
                    }
                    _ = reconnect_rx.changed() => {
                        consecutive_connect_failures = 0;
                        last_connect_err_sig = None;
                        last_connect_err_repeat = 0;
                        last_connect_err_logged_at = None;
                    }
                    _ = tokio::time::sleep(reconnect_delay) => {}
                }
            }
        }
    });

    CloudMeshHandle {
        nodes,
        nodes_rev,
        policy,
        profile,
        client_prefs_json,
        profile_rev,
        feedback_rev,
        latest_feedback_event,
        vault_sync_rev,
        revoked_piv_key_id,
        connected,
        last_error,
        auth_expired,
        remote_signout,
        session_cloud_url,
        session_access_token,
        has_host_backend,
        registration_state,
        shutdown_tx,
        reconnect_tx,
        reregister_tx,
    }
}

#[cfg(feature = "cloud")]
static PREFER_OFFICIAL_RELAY_ONLY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Configures whether official Cloud relay scheduling should restrict exclusively to
/// `OfficialManaged` backbone nodes (`true`) or include verified `CommunityContributed` nodes (`false`).
#[cfg(feature = "cloud")]
pub fn set_prefer_official_relay_only(official_only: bool) {
    PREFER_OFFICIAL_RELAY_ONLY.store(official_only, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(not(feature = "cloud"))]
pub fn set_prefer_official_relay_only(_official_only: bool) {}

#[cfg(feature = "cloud")]
pub fn prefer_official_relay_only() -> bool {
    PREFER_OFFICIAL_RELAY_ONLY.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(feature = "cloud"))]
pub fn prefer_official_relay_only() -> bool {
    false
}

#[cfg(feature = "cloud")]
pub fn spawn_controller_relay_receipt_reporter(
    cloud: CloudClient,
    access_token: String,
    session_id: String,
    meter: Arc<crate::ws::RelayByteMeter>,
) {
    crate::spawn_detached("kuku-relay-ctrl-receipt", async move {
        let mut tick = tokio::time::interval(Duration::from_secs(15));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        tick.tick().await;
        let mut idle_zero_conns = 0u8;
        loop {
            tick.tick().await;
            let active = meter.active_conns.load(std::sync::atomic::Ordering::Relaxed);
            let tx_b = meter.tx_bytes.load(std::sync::atomic::Ordering::Relaxed);
            let rx_b = meter.rx_bytes.load(std::sync::atomic::Ordering::Relaxed);
            if active == 0 {
                idle_zero_conns = idle_zero_conns.saturating_add(1);
                if idle_zero_conns >= 1 {
                    crate::ws::remove_relay_byte_meter(&session_id, "controller");
                    let _ = cloud
                        .report_relay_traffic_receipt(
                            &access_token,
                            &kuku_proto::RelayTrafficReceiptRequest {
                                session_id,
                                role: "controller".to_owned(),
                                tx_bytes: tx_b,
                                rx_bytes: rx_b,
                                closed: true,
                            },
                        )
                        .await;
                    break;
                }
            } else {
                idle_zero_conns = 0;
                if tx_b > 0 || rx_b > 0 {
                    let _ = cloud
                        .report_relay_traffic_receipt(
                            &access_token,
                            &kuku_proto::RelayTrafficReceiptRequest {
                                session_id: session_id.clone(),
                                role: "controller".to_owned(),
                                tx_bytes: tx_b,
                                rx_bytes: rx_b,
                                closed: false,
                            },
                        )
                        .await;
                }
            }
        }
    });
}

/// Opens a validated `https://` (or loopback `http://127.0.0.1:` / `http://localhost:`) URL in
/// the user's default system browser without exposing shell interpolation.
pub fn open_https_url_in_browser(url: &str) -> Result<(), String> {
    let trimmed = url.trim();
    let allowed = trimmed.starts_with("https://")
        || trimmed.starts_with("http://127.0.0.1:")
        || trimmed.starts_with("http://localhost:");
    if !allowed
        || trimmed.len() > 2048
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("refusing to open non-HTTPS or malformed external URL".to_owned());
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("/usr/bin/open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("failed to launch browser: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("failed to launch browser: {e}"))?;
        Ok(())
    }
    #[cfg(all(
        unix,
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        std::process::Command::new("xdg-open")
            .arg(trimmed)
            .spawn()
            .map_err(|e| format!("failed to launch browser via xdg-open: {e}"))?;
        Ok(())
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = trimmed;
        Err("mobile external URL launch must use platform intent bridge".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kuku_proto::RemoteNodeKind;

    #[test]
    fn rate_limiter_enforces_narrowed_relay_quota() {
        let mut limiter = RelayRateLimiter::from_kbps(1_500);
        // Drain the burst (~93.75 KB)
        let _ = limiter.consume(120 * 1024);
        let delay = limiter.consume(30 * 1024);
        assert!(
            delay > Duration::from_millis(100),
            "sending past 1500 kbps burst must pace outbound packets, got {delay:?}"
        );
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn converts_http_url_to_ws_signal() {
        assert_eq!(
            http_base_to_ws_signal("http://127.0.0.1:17680/"),
            "ws://127.0.0.1:17680/v1/signal"
        );
        assert_eq!(
            http_base_to_ws_signal("https://cloud.kukuvm.com"),
            "wss://cloud.kukuvm.com/v1/signal"
        );
    }

    #[test]
    fn self_hosted_relays_persist_locally_without_cloud_sync() {
        let dir = std::env::temp_dir().join(format!("kuku-sh-test-{}", uuid::Uuid::new_v4()));
        let sample = vec![SelfHostedRelayNode {
            id: "home-nas".into(),
            name: "Home NAS Relay".into(),
            ws_url: "ws://192.168.1.50:17690".into(),
            access_token: Some("my-secret".into()),
            server_pubkey_hex: None,
            connection_mode: Some("auto".into()),
            link_mode: Some("https_stream".into()),
            updated_at_ms: 1_760_000_000_000,
        }];
        save_self_hosted_relays(&dir, &sample).unwrap();

        // Verify AEAD sealing at rest: disk JSON must never store cleartext access_token.
        let disk_raw = std::fs::read_to_string(dir.join("self_hosted_relays.json")).unwrap();
        assert!(
            !disk_raw.contains("my-secret"),
            "self_hosted_relays.json must never contain cleartext access_token"
        );
        assert!(
            disk_raw.contains("enc:v1:"),
            "self_hosted_relays.json must seal access_token with enc:v1 AEAD"
        );

        let loaded = load_self_hosted_relays(&dir);
        assert_eq!(loaded, sample);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_self_hosted_relays_auto_migrates_legacy_plaintext_tokens() {
        let dir = std::env::temp_dir().join(format!("kuku-sh-migrate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let legacy_cleartext = r#"[
            {
                "id": "legacy-sh",
                "name": "Legacy Plaintext Node",
                "ws_url": "ws://10.0.0.8:17690",
                "access_token": "legacy_plain_token_123"
            }
        ]"#;
        std::fs::write(dir.join("self_hosted_relays.json"), legacy_cleartext).unwrap();

        let loaded = load_self_hosted_relays(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(
            loaded[0].access_token.as_deref(),
            Some("legacy_plain_token_123")
        );

        let migrated_disk = std::fs::read_to_string(dir.join("self_hosted_relays.json")).unwrap();
        assert!(
            !migrated_disk.contains("legacy_plain_token_123"),
            "legacy plaintext token must be sealed on disk after first load"
        );
        assert!(migrated_disk.contains("enc:v1:"));

        let reloaded = load_self_hosted_relays(&dir);
        assert_eq!(
            reloaded[0].access_token.as_deref(),
            Some("legacy_plain_token_123")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn self_hosted_relay_failure_requires_explicit_fallback_consent_and_honors_relay_only() {
        // Bind a mock Cloud HTTP listener that counts any unexpected Official Relay session requests.
        let cloud_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cloud_port = cloud_listener.local_addr().unwrap().port();
        let official_relay_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls_clone = Arc::clone(&official_relay_calls);
        let cloud_srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = cloud_listener.accept().await {
                let c = Arc::clone(&calls_clone);
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let n = tokio::io::AsyncReadExt::read(&mut sock, &mut buf)
                        .await
                        .unwrap_or(0);
                    let req_str = String::from_utf8_lossy(&buf[..n]);
                    if req_str.contains("/v1/mesh/relay/session") {
                        c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                    let _ = tokio::io::AsyncWriteExt::write_all(
                        &mut sock,
                        b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 26\r\nConnection: close\r\n\r\n{\"error\":\"mock_cloud_err\"}",
                    )
                    .await;
                });
            }
        });

        let cloud = CloudClient::new(&format!("http://127.0.0.1:{cloud_port}"));
        let unreachable_node = MeshNodeSummary {
            device_id: "host-remote-1".into(),
            user_id: "u-1".into(),
            display_name: "Remote Host".into(),
            os_platform: "linux".into(),
            node_kind: RemoteNodeKind::LinuxDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: 9,
            lan_addrs: vec!["127.0.0.1:9".into()],
            wan_addrs: vec![],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: false,
            targets: vec![],
            last_seen_ms: 0,
            ext: kuku_proto::KrpExtBag::new(),
        };
        let broken_sh = SelfHostedRelayNode {
            id: "sh-broken".into(),
            name: "My Broken NAS".into(),
            ws_url: "ws://127.0.0.1:9".into(),
            access_token: Some("valid_key_12345678".into()),
            server_pubkey_hex: None,
            connection_mode: Some("auto".into()),
            link_mode: None,
            updated_at_ms: 1,
        };

        // 1. Default (`allow_official_relay_fallback = false`): MUST stop with consent required error
        //    and make ZERO requests to Official Relay (`/v1/mesh/relay/session`).
        let err = smart_connect_mesh_node(
            Some(&cloud),
            Some("user_cloud_jwt"),
            Some("u-1"),
            "ctrl-test-1",
            "Tester",
            "macos",
            &unreachable_node,
            None,
            Some(&broken_sh),
            None,
        )
        .await
        .err()
        .expect("must fail when both P2P and self-hosted relay fail");
        assert!(
            err.starts_with("SELF_HOSTED_RELAY_FALLBACK_CONSENT_REQUIRED|My Broken NAS|"),
            "expected consent prefix error, got: {err}"
        );
        assert_eq!(
            official_relay_calls.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "must NOT silently dial Official Cloud Relay without user consent"
        );

        // 2. `connection_mode == "relay_only"` skips Direct P2P racing immediately and also blocks
        //    silent Official Relay fallback when `allow_official_relay_fallback = false`.
        let mut relay_only_sh = broken_sh.clone();
        relay_only_sh.connection_mode = Some("relay_only".into());
        let ro_err = smart_connect_mesh_node_with_fallback_consent(
            Some(&cloud),
            Some("user_cloud_jwt"),
            Some("u-1"),
            "ctrl-test-1",
            "Tester",
            "macos",
            &unreachable_node,
            None,
            Some(&relay_only_sh),
            None,
            false,
        )
        .await
        .err()
        .expect("relay_only with dead self-hosted relay must fail");
        assert!(
            ro_err.starts_with("SELF_HOSTED_RELAY_FALLBACK_CONSENT_REQUIRED|My Broken NAS|"),
            "expected consent prefix error in relay_only mode, got: {ro_err}"
        );
        assert_eq!(
            official_relay_calls.load(std::sync::atomic::Ordering::SeqCst),
            0
        );

        // 3. Once user explicitly consents (`allow_official_relay_fallback = true`), Official Cloud
        //    Relay session endpoint IS attempted.
        let consented_err = smart_connect_mesh_node_with_fallback_consent(
            Some(&cloud),
            Some("user_cloud_jwt"),
            Some("u-1"),
            "ctrl-test-1",
            "Tester",
            "macos",
            &unreachable_node,
            None,
            Some(&relay_only_sh),
            None,
            true,
        )
        .await
        .err()
        .unwrap();
        assert!(
            !consented_err.starts_with(SELF_HOSTED_FALLBACK_CONSENT_PREFIX),
            "consented call should proceed past consent gate, got: {consented_err}"
        );
        assert!(
            official_relay_calls.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "consented call should attempt Official Cloud Relay"
        );

        cloud_srv.abort();
    }

    #[test]
    fn standby_self_hosted_persists_locally_and_clears() {
        let dir = std::env::temp_dir().join(format!("kuku-standby-sh-{}", uuid::Uuid::new_v4()));
        let cfg = StandbySelfHostedConfig {
            ws_url: "ws://192.168.1.99:17690".into(),
            room_id: "mac-home-room".into(),
            access_token: Some("room-secret".into()),
            ..Default::default()
        };
        save_standby_self_hosted(&dir, &cfg).unwrap();
        assert_eq!(load_standby_self_hosted(&dir), Some(cfg));
        clear_standby_self_hosted(&dir);
        assert_eq!(load_standby_self_hosted(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn smart_connect_prefers_p2p_direct_before_relays() {
        use std::path::PathBuf;
        use std::sync::Mutex;
        use kuku_proto::{RemoteTargetSummary, TargetCapabilities};
        struct DummyHost {
            packets: Arc<Mutex<Vec<kuku_proto::KrpInputPacket>>>,
            owner_uid: Option<String>,
            trusted: crate::e2ee::TrustedControllerVault,
        }
        impl RemoteHostBackend for DummyHost {
            fn host_identity(&self) -> (String, String, String) {
                ("h-1".into(), "Local Mac".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool { true }
            fn verify_pin(&self, pin: Option<&str>) -> bool { pin == Some("Abc#20269") }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(tid, proof, "Abc#20269"))
            }
            fn verify_trusted_controller(
                &self,
                pubkey_hex: &str,
            ) -> Option<kuku_proto::TrustedControllerEntry> {
                self.trusted.verify_and_touch(pubkey_hex, now_epoch_ms())
            }
            fn enroll_trusted_controller(
                &self,
                controller_id: &str,
                pubkey_hex: &str,
                client_name: &str,
                client_platform: &str,
            ) -> Option<kuku_proto::TrustedControllerEntry> {
                self.trusted.enroll(
                    controller_id,
                    pubkey_hex,
                    client_name,
                    client_platform,
                    Vec::new(),
                    now_epoch_ms(),
                )
            }
            fn bound_account_user_id(&self) -> Option<String> { self.owner_uid.clone() }
            fn staging_dir(&self) -> PathBuf { std::env::temp_dir() }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "vm-01".into(),
                    name: "VM".into(),
                    status: "running".into(),
                    resolution: (1280, 720),
                    refresh_rate: 60,
                    android_api: Some(34),
                    capabilities: TargetCapabilities::for_kukuvm_instance(false, 60),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn stop_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> { Ok("vm-02".into()) }
            fn list_apps(&self, _: &str) -> Result<Vec<kuku_proto::RemoteAppEntry>, String> { Ok(vec![]) }
            fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> { Ok("ok".into()) }
            fn install_staged_package(&self, _: &str, _: &Path, _: bool) -> Result<(Option<String>, String), String> { Ok((None, "ok".into())) }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> { Some(1) }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> { None }
            fn dispatch_input(&self, _: &str, pkt: kuku_proto::KrpInputPacket) -> Result<(), String> {
                self.packets.lock().unwrap().push(pkt);
                Ok(())
            }
        }

        let pkts = Arc::new(Mutex::new(Vec::new()));
        let trusted = crate::e2ee::TrustedControllerVault::in_memory();
        let (shut_tx, shut_rx) = watch::channel(false);
        let dummy = Arc::new(DummyHost {
            packets: Arc::clone(&pkts),
            owner_uid: Some("u-1".into()),
            trusted,
        });
        let bound_port = crate::server::spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&dummy) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();
        let node = MeshNodeSummary {
            device_id: "h-1".into(),
            user_id: "u-1".into(),
            display_name: "Local Mac".into(),
            os_platform: "macos".into(),
            node_kind: RemoteNodeKind::KukuVmInstance,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: bound_port,
            // Include one dead port AND the real local port -> P2P race picks real port
            lan_addrs: vec!["127.0.0.1:9".into(), format!("127.0.0.1:{bound_port}")],
            wan_addrs: vec![],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: true,
            targets: vec![],
            last_seen_ms: 0,
            ext: kuku_proto::KrpExtBag::new(),
        };
        let bogus_sh = SelfHostedRelayNode {
            id: "unused".into(),
            name: "Should Not Be Used".into(),
            ws_url: "ws://127.0.0.1:9".into(),
            access_token: None,
            server_pubkey_hex: None,
            connection_mode: None,
            link_mode: None,
            updated_at_ms: 0,
        };
        // Cross-account caller u-attacker without PIN is no longer blocked client-side; it reaches
        // the host and requires credential/approval verification (`pin_or_token_required`).
        let cross_err = smart_connect_mesh_node(
            None,
            None,
            Some("u-attacker"),
            "ctrl-bad",
            "Tester",
            "macos",
            &node,
            None,
            Some(&bogus_sh),
            None,
        )
        .await
        .err()
        .unwrap();
        assert!(
            cross_err.contains("pin_or_token_required"),
            "unexpected cross-account unverified error: {cross_err}"
        );

        // Direct TCP handshake from mismatched account without PIN also prompts for PIN/token!
        let direct_cross_err = crate::client::KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{bound_port}"),
            "Attacker",
            "macos",
            None,
            None,
            Some("u-attacker".into()),
        )
        .await
        .err()
        .unwrap();
        assert!(
            direct_cross_err.contains("pin_or_token_required"),
            "unexpected direct cross-account error: {direct_cross_err}"
        );

        // Zero Server-Trust: even a caller claiming matching `u-1` (e.g. forged by a compromised
        // Signaling Server) WITHOUT a signed CloudAccountLease, Security Code, or enrolled Ed25519 key MUST be rejected!
        let unenrolled_same_account_err = smart_connect_mesh_node(
            None,
            None,
            Some("u-1"),
            "ctrl-forged-by-signaling_server",
            "Forgedsignaling_server",
            "linux",
            &node,
            None,
            Some(&bogus_sh),
            None,
        )
        .await
        .err()
        .expect("forged same-account without PIN or Ed25519 whitelist must be rejected");
        assert!(
            unenrolled_same_account_err.contains("pin_or_token_required"),
            "unexpected error: {unenrolled_same_account_err}"
        );

        // Cross-account caller u-2 WITH valid Security Code succeeds cleanly via Direct P2P!
        let (cross_ok_cli, cross_ok_kind) = smart_connect_mesh_node(
            None,
            None,
            Some("u-2"),
            "ctrl-cross-ok",
            "CrossTester",
            "macos",
            &node,
            Some("Abc#20269".into()),
            Some(&bogus_sh),
            None,
        )
        .await
        .expect("cross-account caller with valid PIN must succeed");
        assert_eq!(cross_ok_kind, TransportPathKind::DirectP2p);
        cross_ok_cli.disconnect();
        crate::server::rotate_host_reconnect_secret_epoch();

        // First legitimate connection with Security Code enrolls the local Ed25519 controller keypair,
        // and subsequent connections succeed with 0 PIN prompts via Ed25519 signature!
        let (first_cli, _) = smart_connect_mesh_node(
            None,
            None,
            Some("u-1"),
            "ctrl-1",
            "Tester",
            "macos",
            &node,
            Some("Abc#20269".into()),
            Some(&bogus_sh),
            None,
        )
        .await
        .unwrap();
        first_cli.disconnect();
        crate::server::rotate_host_reconnect_secret_epoch();

        // Matching owner u-1 with enrolled Ed25519 controller key succeeds via Direct P2P with `security_pin = None`!
        let (client, kind) = smart_connect_mesh_node(
            None,
            None,
            Some("u-1"),
            "ctrl-1",
            "Tester",
            "macos",
            &node,
            None,
            Some(&bogus_sh),
            None,
        )
        .await
        .unwrap();
        assert_eq!(kind, TransportPathKind::DirectP2p);
        assert_eq!(client.transport_kind, TransportPathKind::DirectP2p);
        assert!(!client.via_relay);
        client.subscribe_stream("vm-01", 60).await.unwrap();
        client.send_hid_key(0x28, true).unwrap();
        client.send_text_commit("Hello KuKu").unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(pkts.lock().unwrap().len(), 2);
        client.disconnect();
        let _ = shut_tx.send(true);
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn smart_connect_skips_colliding_wrong_host_in_lan_addrs_without_false_pin_error() {
        use std::path::{Path, PathBuf};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use kuku_proto::{RemoteTargetSummary, TargetCapabilities};
        struct PinHost {
            id: &'static str,
            pin: &'static str,
            verify_calls: Arc<AtomicUsize>,
        }
        impl RemoteHostBackend for PinHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.id.into(), format!("Host {}", self.id), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some(self.pin)
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                self.verify_calls.fetch_add(1, Ordering::SeqCst);
                Some(crate::e2ee::verify_exact_pin_channel_binding(tid, proof, self.pin))
            }
            fn staging_dir(&self) -> PathBuf {
                std::env::temp_dir()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Display".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_kukuvm_instance(false, 60),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn stop_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> { Ok("d".into()) }
            fn list_apps(&self, _: &str) -> Result<Vec<kuku_proto::RemoteAppEntry>, String> { Ok(vec![]) }
            fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> { Ok("ok".into()) }
            fn install_staged_package(&self, _: &str, _: &Path, _: bool) -> Result<(Option<String>, String), String> { Ok((None, "ok".into())) }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> { Some(1) }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> { None }
            fn dispatch_input(&self, _: &str, _: kuku_proto::KrpInputPacket) -> Result<(), String> { Ok(()) }
        }

        let wrong_calls = Arc::new(AtomicUsize::new(0));
        let real_calls = Arc::new(AtomicUsize::new(0));
        let (shut_tx, shut_rx) = watch::channel(false);
        let wrong_port = crate::server::spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::new(PinHost {
                id: "h-wrong-collision",
                pin: "OtherPin#11",
                verify_calls: Arc::clone(&wrong_calls),
            }),
            shut_rx.clone(),
        )
        .unwrap();
        let real_port = crate::server::spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::new(PinHost {
                id: "h-real-target",
                pin: "RealPin#99",
                verify_calls: Arc::clone(&real_calls),
            }),
            shut_rx,
        )
        .unwrap();

        // 1. Direct dial carrying expected_target_host_id must reject wrong host BEFORE PIN verification
        let mismatch_err = match with_expected_target_host_id(
            "h-real-target",
            crate::client::KrpRemoteClient::connect_with_account(
                &format!("127.0.0.1:{wrong_port}"),
                "Tester",
                "macos",
                Some("RealPin#99".into()),
                None,
                None,
            ),
        )
        .await
        {
            Err(e) => e,
            Ok(_) => panic!("expected HOST_IDENTITY_MISMATCH against colliding wrong host"),
        };
        assert!(
            mismatch_err.contains("HOST_IDENTITY_MISMATCH"),
            "expected HOST_IDENTITY_MISMATCH, got: {mismatch_err}"
        );
        assert_eq!(
            wrong_calls.load(Ordering::SeqCst),
            0,
            "mismatched expected_host_id must not verify PIN or consume brute-force strikes"
        );

        // 2. smart_connect_mesh_node with colliding wrong IP ahead of real IP succeeds cleanly!
        let node = MeshNodeSummary {
            device_id: "h-real-target".into(),
            user_id: "u-host".into(),
            display_name: "Real Target".into(),
            os_platform: "windows".into(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: real_port,
            lan_addrs: vec![
                format!("127.0.0.1:{wrong_port}"),
                format!("127.0.0.1:{real_port}"),
            ],
            wan_addrs: vec![],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: true,
            targets: vec![],
            last_seen_ms: 0,
            ext: kuku_proto::KrpExtBag::new(),
        };
        let (cli, kind) = smart_connect_mesh_node(
            None,
            None,
            Some("u-ctrl"),
            "ctrl-collision-test",
            "Tester",
            "macos",
            &node,
            Some("RealPin#99".into()),
            None,
            None,
        )
        .await
        .expect("smart_connect_mesh_node must skip colliding wrong host and connect to real host");
        assert_eq!(kind, TransportPathKind::DirectP2p);
        assert_eq!(cli.host_id, "h-real-target");
        assert!(real_calls.load(Ordering::SeqCst) >= 1);
        cli.disconnect();
        let _ = shut_tx.send(true);
    }

    #[tokio::test]
    async fn measure_relay_rtt_probes_live_healthz_and_rejects_unreachable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv = tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = [0u8; 512];
                    let _ = tokio::io::AsyncReadExt::read(&mut s, &mut buf).await;
                    let _ = tokio::io::AsyncWriteExt::write_all(
                        &mut s,
                        b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}",
                    )
                    .await;
                });
            }
        });
        let rtt = measure_relay_rtt_ms(&format!("ws://127.0.0.1:{port}")).await;
        assert!(rtt.is_some(), "live relay /healthz probe should succeed");
        let dead = measure_relay_rtt_ms("ws://127.0.0.1:9").await;
        assert!(dead.is_none(), "unreachable relay port must return None");
        srv.abort();
    }

    /// Regression guard for Android 1 MiB JVM WebView IPC thread (`Ipc.kt` -> `tokio::spawn`):
    /// every connection/OTA `Future` returned across crate boundaries MUST be heap-boxed (`<= 1 KiB`)
    /// so passing unpolled futures by value into `tauri::async_runtime::spawn` can never overflow stack.
    #[cfg(feature = "cloud")]
    #[test]
    fn connection_and_ota_futures_fit_strict_mobile_ipc_stack_budget() {
        let cloud = CloudClient::new("https://cloud.kukuvm.com");
        let node = MeshNodeSummary {
            device_id: "kcremote-target".into(),
            user_id: "u-1".into(),
            display_name: "WinHost".into(),
            os_platform: "windows".into(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: 17582,
            lan_addrs: vec!["192.168.1.10:17582".into()],
            wan_addrs: vec!["203.0.113.10:17582".into()],
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: Vec::new(),
            last_seen_ms: 0,
            ext: kuku_proto::KrpExtBag::new(),
        };

        let smart_fut = smart_connect_mesh_node(
            Some(&cloud),
            Some("tok"),
            Some("u-1"),
            "ctrl-1",
            "Phone",
            "android",
            &node,
            None,
            None,
            None,
        );
        let smart_sz = std::mem::size_of_val(&smart_fut);
        assert!(
            smart_sz <= 1024,
            "smart_connect_mesh_node future too large ({smart_sz} B > 1024 B); risk of Android IPC stack overflow"
        );

        let smart_consent_fut = smart_connect_mesh_node_with_fallback_consent(
            Some(&cloud),
            Some("tok"),
            Some("u-1"),
            "ctrl-1",
            "Phone",
            "android",
            &node,
            None,
            None,
            None,
            true,
        );
        let smart_consent_sz = std::mem::size_of_val(&smart_consent_fut);
        assert!(
            smart_consent_sz <= 1024,
            "smart_connect_mesh_node_with_fallback_consent future too large ({smart_consent_sz} B > 1024 B)"
        );

        let p2p_fut = probe_direct_p2p_only(
            Some(&cloud),
            Some("tok"),
            Some("u-1"),
            "ctrl-1",
            "Phone",
            "android",
            &node,
            None,
        );
        let p2p_sz = std::mem::size_of_val(&p2p_fut);
        assert!(
            p2p_sz <= 1024,
            "probe_direct_p2p_only future too large ({p2p_sz} B > 1024 B)"
        );

        let sh_node = SelfHostedRelayNode {
            id: "oss".into(),
            name: "OSS".into(),
            ws_url: "ws://127.0.0.1:17690".into(),
            access_token: Some("kuku_secret_1234".into()),
            server_pubkey_hex: None,
            connection_mode: None,
            link_mode: None,
            updated_at_ms: 0,
        };
        let p2p_sh_fut = probe_direct_p2p_only_with_self_hosted(
            None,
            None,
            None,
            "ctrl-1",
            "Phone",
            "android",
            &node,
            None,
            Some(&sh_node),
        );
        let p2p_sh_sz = std::mem::size_of_val(&p2p_sh_fut);
        assert!(
            p2p_sh_sz <= 1024,
            "probe_direct_p2p_only_with_self_hosted future too large ({p2p_sh_sz} B > 1024 B)"
        );

        let sh_smart_fut = smart_connect_self_hosted_peer(
            "ws://127.0.0.1:17690",
            "384920174",
            Some("kuku_secret_1234"),
            None,
            "ctrl-1",
            "Phone",
            "android",
            None,
        );
        let sh_smart_sz = std::mem::size_of_val(&sh_smart_fut);
        assert!(
            sh_smart_sz <= 1024,
            "smart_connect_self_hosted_peer future too large ({sh_smart_sz} B > 1024 B)"
        );

        let direct_cli_fut = crate::client::KrpRemoteClient::connect_with_account(
            "127.0.0.1:17582",
            "Phone",
            "android",
            None,
            None,
            None,
        );
        let direct_cli_sz = std::mem::size_of_val(&direct_cli_fut);
        assert!(
            direct_cli_sz <= 1024,
            "KrpRemoteClient::connect_with_account future too large ({direct_cli_sz} B > 1024 B)"
        );

        let relay_cli_fut = crate::client::KrpRemoteClient::connect_via_relay_with_account(
            "wss://relay.kukuvm.com/v1/relay/test",
            TransportPathKind::OfficialRelay,
            "Phone",
            "android",
            None,
            None,
            None,
        );
        let relay_cli_sz = std::mem::size_of_val(&relay_cli_fut);
        assert!(
            relay_cli_sz <= 1024,
            "KrpRemoteClient::connect_via_relay_with_account future too large ({relay_cli_sz} B > 1024 B)"
        );

        let ws_fut = crate::ws::client_ws_connect_with_caps("wss://relay.kukuvm.com/krp", "/krp");
        let ws_sz = std::mem::size_of_val(&ws_fut);
        assert!(
            ws_sz <= 512,
            "client_ws_connect_with_caps future too large ({ws_sz} B > 512 B)"
        );

        let upd_fut = cloud.check_smart_app_update(
            "kuku-remote",
            "android-arm64",
            "0.1.8.0038",
            "0.1.8.0038",
            1,
            true,
        );
        let upd_sz = std::mem::size_of_val(&upd_fut);
        assert!(
            upd_sz <= 1024,
            "check_smart_app_update future too large ({upd_sz} B > 1024 B)"
        );

        let dl_fut = CloudClient::download_verified_release_package_with_progress(
            "https://downloads.kukuvm.com/pkg.bin",
            "",
            Path::new("/tmp/pkg.bin"),
            |_, _, _| {},
        );
        let dl_sz = std::mem::size_of_val(&dl_fut);
        assert!(
            dl_sz <= 1024,
            "download_verified_release_package_with_progress future too large ({dl_sz} B > 1024 B)"
        );

        let sub_auth_fut =
            crate::client::submit_pending_auth(Some("att-1"), Some("host-1"), "123456", Some(true));
        let sub_auth_sz = std::mem::size_of_val(&sub_auth_fut);
        assert!(
            sub_auth_sz <= 1024,
            "submit_pending_auth future too large ({sub_auth_sz} B > 1024 B)"
        );
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn parallel_range_download_reassembles_multi_megabyte_payload_and_verifies_sha256() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let total_len: usize = 2 * 1024 * 1024 + 137_913;
        let payload: Arc<Vec<u8>> = Arc::new(
            (0..total_len)
                .map(|i| ((i.wrapping_mul(31).wrapping_add(17)) & 0xFF) as u8)
                .collect(),
        );
        let digest = ring::digest::digest(&ring::digest::SHA256, &payload);
        let mut expected_sha = String::with_capacity(64);
        for b in digest.as_ref() {
            use std::fmt::Write as _;
            let _ = write!(&mut expected_sha, "{b:02x}");
        }

        let range_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv_payload = Arc::clone(&payload);
        let srv_hits = Arc::clone(&range_hits);

        let srv = tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let data = Arc::clone(&srv_payload);
                let hits = Arc::clone(&srv_hits);
                tokio::spawn(async move {
                    let mut req_buf = vec![0u8; 4096];
                    let mut read_total = 0usize;
                    loop {
                        let Ok(n) = s.read(&mut req_buf[read_total..]).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        read_total += n;
                        if req_buf[..read_total].windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let req_text = String::from_utf8_lossy(&req_buf[..read_total]);
                    let range_hdr = req_text.lines().find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("range") {
                            Some(v.trim().to_owned())
                        } else {
                            None
                        }
                    });
                    if let Some(r) = range_hdr
                        && let Some(spec) = r.strip_prefix("bytes=")
                        && let Some((st_s, en_s)) = spec.split_once('-')
                        && let (Ok(st), Ok(en)) = (st_s.parse::<usize>(), en_s.parse::<usize>())
                        && st <= en
                        && en < data.len()
                    {
                        hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let slice = &data[st..=en];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {st}-{en}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len(),
                            slice.len()
                        );
                        let _ = s.write_all(hdr.as_bytes()).await;
                        let _ = s.write_all(slice).await;
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            data.len()
                        );
                        let _ = s.write_all(hdr.as_bytes()).await;
                        let _ = s.write_all(&data).await;
                    }
                });
            }
        });

        let tmp_dir = std::env::temp_dir().join(format!("kuku-ota-range-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let dest_file = tmp_dir.join("release.bin");
        let progress_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let last_seen_dl = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let pc_ref = Arc::clone(&progress_calls);
        let dl_ref = Arc::clone(&last_seen_dl);

        let saved = CloudClient::download_verified_release_package_with_progress(
            &format!("http://127.0.0.1:{port}/release.bin"),
            &expected_sha,
            &dest_file,
            move |dl, _tot, _bps| {
                pc_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                dl_ref.store(dl, std::sync::atomic::Ordering::SeqCst);
            },
        )
        .await
        .expect("parallel range OTA download must succeed");

        assert_eq!(saved, dest_file);
        // 1 probe (bytes=0-0) + 4 parallel workers = 5 ranged requests
        assert!(
            range_hits.load(std::sync::atomic::Ordering::SeqCst) >= 5,
            "expected probe + 4 parallel range workers"
        );
        assert!(progress_calls.load(std::sync::atomic::Ordering::SeqCst) >= 2);
        assert_eq!(
            last_seen_dl.load(std::sync::atomic::Ordering::SeqCst),
            total_len as u64
        );
        let on_disk = std::fs::read(&dest_file).unwrap();
        assert_eq!(on_disk.len(), payload.len());
        assert_eq!(on_disk, *payload);

        let _ = std::fs::remove_dir_all(&tmp_dir);
        srv.abort();
    }

    #[test]
    fn relay_open_ssrf_and_punch_hole_amplification_filters_block_forged_targets() {
        // Forged `is_self_hosted = true` pointing at an unconfigured LAN router IP MUST be blocked!
        assert!(
            !is_relay_open_target_allowed(
                "https://cloud.kukuvm.com",
                "ws://192.168.188.1:17690/v1/relay/room-1",
                true,
                None,
                false,
            ),
            "unconfigured RFC1918 LAN target in forged RelayOpen(is_self_hosted=true) must be blocked"
        );
        // Arbitrary non-relay path SSRF (`/admin/delete`) MUST be blocked even on public domains!
        assert!(
            !is_relay_open_target_allowed(
                "https://cloud.kukuvm.com",
                "wss://relay.example.com/admin/delete",
                true,
                None,
                false,
            ),
            "non-/v1/relay/ path must be blocked"
        );
        // Cloud metadata 169.254.169.254 MUST always be blocked!
        assert!(!is_relay_open_target_allowed(
            "https://cloud.kukuvm.com",
            "ws://169.254.169.254/v1/relay/meta",
            true,
            None,
            false,
        ));
        // Explicitly locally registered customer self-hosted LAN relay IS allowed on `/v1/relay/*`!
        register_trusted_self_hosted_ws_urls(["ws://192.168.188.77:17690"]);
        assert!(is_relay_open_target_allowed(
            "https://cloud.kukuvm.com",
            "ws://192.168.188.77:17690/v1/relay/room-ok",
            true,
            None,
            false,
        ));

        // PunchHoleOffer sanitization drops DNS/NTP/SSH (<1024), loopback, broadcast, multicast,
        // and caps valid public unicast candidates at 4.
        let raw_cands = vec![
            "udp://8.8.8.8:53".to_owned(),
            "udp://1.1.1.1:123".to_owned(),
            "127.0.0.1:17582".to_owned(),
            "udp://255.255.255.255:17582".to_owned(),
            "udp://224.0.0.1:17582".to_owned(),
            "udp://169.254.169.254:17582".to_owned(),
            "udp://198.51.100.10:45000".to_owned(), // RFC5737 documentation -> blocked
            "udp://1.0.0.1:41001".to_owned(),
            "1.0.0.2:41002".to_owned(),
            "udp://1.0.0.3:41003".to_owned(),
            "1.0.0.4:41004".to_owned(),
            "udp://1.0.0.5:41005".to_owned(),
        ];
        let clean = sanitize_punch_hole_candidates(&raw_cands, false);
        assert_eq!(
            clean,
            vec![
                "udp://1.0.0.1:41001",
                "1.0.0.2:41002",
                "udp://1.0.0.3:41003",
                "1.0.0.4:41004",
            ]
        );
    }

    #[test]
    fn extract_session_safety_notice_parses_valid_and_ignores_invalid() {
        let mut ext = kuku_proto::KrpExtBag::new();
        assert!(extract_session_safety_notice(&ext).is_none());

        let _ = ext.insert_checked(
            kuku_proto::EXT_KEY_SESSION_SAFETY_NOTICE,
            serde_json::Value::String("not-valid-json".into()),
        );
        assert!(extract_session_safety_notice(&ext).is_none());

        let _ = ext.insert_checked(
            kuku_proto::EXT_KEY_SESSION_SAFETY_NOTICE,
            serde_json::json!({
                "level": "high",
                "code": "cross_border_caution",
                "title": "安全提醒",
                "body": "请核实控制方身份，切勿泄露银行卡密码或验证码。",
                "require_ack": true
            }),
        );
        let parsed = extract_session_safety_notice(&ext).expect("valid safety notice object must parse");
        assert_eq!(parsed.level, "high");
        assert_eq!(parsed.code, "cross_border_caution");
        assert!(parsed.require_ack);

        let _ = ext.insert_checked(
            kuku_proto::EXT_KEY_SESSION_SAFETY_NOTICE,
            serde_json::Value::String(
                serde_json::json!({
                    "level": "warn",
                    "code": "caution",
                    "title": "Notice",
                    "body": "Check identity",
                    "require_ack": false
                })
                .to_string(),
            ),
        );
        let parsed_str = extract_session_safety_notice(&ext).expect("valid JSON string safety notice must parse");
        assert_eq!(parsed_str.level, "warn");
        assert!(!parsed_str.require_ack);
    }

    #[test]
    fn peer_lan_locality_distinguishes_false_lan_true_lan_and_cgnat_overlay() {
        use std::net::Ipv4Addr;

        // 1. False-positive LAN: two remote PCs in different cities behind separate 192.168.1.0/24
        //    routers with completely different public WAN IPv4s MUST classify as DifferentWan!
        let my_home_lan = vec!["192.168.1.10:0".to_owned()];
        let my_wan_beijing = vec![Ipv4Addr::new(114, 240, 10, 20)];
        let peer_lan_shanghai = vec!["192.168.1.25:17582".to_owned()];
        let peer_wan_shanghai = vec![
            "180.168.55.90:17582".to_owned(),
            "udp://180.168.55.90:54321".to_owned(),
        ];
        assert_eq!(
            classify_peer_lan_locality(
                &my_home_lan,
                &my_wan_beijing,
                &peer_lan_shanghai,
                &peer_wan_shanghai,
            ),
            PeerLanLocality::DifferentWan,
            "identical 192.168.1.0/24 behind distinct public WAN IPs must NOT be treated as same_lan"
        );

        // 2. True same-LAN: matching public WAN IP (or same corporate NAT /24 pool), including
        //    multi-VLAN office subnets (10.10.1.x Wi-Fi <-> 10.10.2.x Ethernet) -> SameLan!
        let my_office_lan = vec!["10.10.1.15:0".to_owned()];
        let my_office_wan = vec![Ipv4Addr::new(223, 5, 5, 10)];
        let peer_office_lan = vec!["10.10.2.40:17582".to_owned()];
        let peer_office_wan = vec!["223.5.5.14:17582".to_owned()];
        assert_eq!(
            classify_peer_lan_locality(
                &my_office_lan,
                &my_office_wan,
                &peer_office_lan,
                &peer_office_wan,
            ),
            PeerLanLocality::SameLan
        );

        // 3. Unknown WAN IPv4 (offline LAN or cold start): matching /24 is SameLan, whereas
        //    unrelated foreign RFC1918 subnet (192.168.31.x vs 10.99.0.x) is RemoteWan!
        assert_eq!(
            classify_peer_lan_locality(
                &["192.168.31.10:0".to_owned()],
                &[],
                &["192.168.31.88:17582".to_owned()],
                &[],
            ),
            PeerLanLocality::SameLan
        );
        assert_eq!(
            classify_peer_lan_locality(
                &["192.168.31.10:0".to_owned()],
                &[],
                &["10.99.0.5:17582".to_owned()],
                &[],
            ),
            PeerLanLocality::RemoteWan
        );

        // 4. Shared CGNAT 100.64.0.0/10 or ULA fd7a:115c::/32 virtual overlay across different
        //    cities (distinct public WAN IPv4s) -> OverlayMesh!
        let my_with_overlay = vec![
            "192.168.1.10:0".to_owned(),
            "100.81.12.3:0".to_owned(),
        ];
        let peer_with_overlay = vec![
            "192.168.1.25:17582".to_owned(),
            "100.105.99.4:17582".to_owned(),
        ];
        assert_eq!(
            classify_peer_lan_locality(
                &my_with_overlay,
                &my_wan_beijing,
                &peer_with_overlay,
                &peer_wan_shanghai,
            ),
            PeerLanLocality::OverlayMesh
        );

        let my_with_ula = vec![
            "192.168.1.10:0".to_owned(),
            "[fd7a:115c:a1e0::101]:0".to_owned(),
        ];
        let peer_with_ula = vec![
            "192.168.1.25:17582".to_owned(),
            "[fd7a:115c:a1e0::202]:17582".to_owned(),
        ];
        assert_eq!(
            classify_peer_lan_locality(
                &my_with_ula,
                &my_wan_beijing,
                &peer_with_ula,
                &peer_wan_shanghai,
            ),
            PeerLanLocality::OverlayMesh
        );

        // 5. Cold STUN / empty `wan_v4` across two remote home networks sharing a generic
        //    `192.168.1.0/24` router subnet while advertising distinct Global Unicast IPv6 `/64`
        //    prefixes MUST NOT false-positive as `SameLan`: classifies as `OverlayMesh` when
        //    sharing EasyTier (`10.126.*.*`) or Tailscale (`100.64.*.*`), and `DifferentWan`
        //    without overlay, while uncommon corporate `/24` subnets retain `SameLan`.
        let my_easytier_cold_stun = vec![
            "192.168.1.5:0".to_owned(),
            "10.126.126.2:0".to_owned(),
            "[2408:821a:1111:2222::5]:0".to_owned(),
        ];
        let peer_easytier_cold_stun = vec![
            "192.168.1.8:17582".to_owned(),
            "10.126.126.9:17582".to_owned(),
            "[240e:3b7:3333:4444::8]:17582".to_owned(),
        ];
        assert_eq!(
            classify_peer_lan_locality(
                &my_easytier_cold_stun,
                &[],
                &peer_easytier_cold_stun,
                &[],
            ),
            PeerLanLocality::OverlayMesh,
            "generic 192.168.1.0/24 overlap + EasyTier 10.126.126.x + distinct Global IPv6 /64 must classify as OverlayMesh"
        );
        assert_eq!(
            classify_peer_lan_locality(
                &[
                    "192.168.1.5:0".to_owned(),
                    "[2408:821a:1111:2222::5]:0".to_owned(),
                ],
                &[],
                &[
                    "192.168.1.8:17582".to_owned(),
                    "[240e:3b7:3333:4444::8]:17582".to_owned(),
                ],
                &[],
            ),
            PeerLanLocality::DifferentWan,
            "generic 192.168.1.0/24 overlap + distinct Global IPv6 /64 without overlay must classify as DifferentWan"
        );
        assert_eq!(
            classify_peer_lan_locality(
                &[
                    "10.20.30.5:0".to_owned(),
                    "[2408:821a:1111:2222::5]:0".to_owned(),
                ],
                &[],
                &[
                    "10.20.30.8:17582".to_owned(),
                    "[240e:3b7:3333:4444::8]:17582".to_owned(),
                ],
                &[],
            ),
            PeerLanLocality::SameLan,
            "uncommon corporate 10.20.30.0/24 subnet must preserve SameLan under multi-homed IPv6"
        );
    }

    #[test]
    fn tailscale_ula_ipv6_is_routed_to_wan_direct_and_does_not_starve_global_ipv6() {
        use std::net::Ipv4Addr;

        let my_local = vec![
            "10.88.10.2:0".to_owned(),
            "[2409:8a74:1111:2222::10]:0".to_owned(),
            "[fd7a:115c:a1e0::101]:0".to_owned(),
        ];
        let my_wan_v4 = vec![Ipv4Addr::new(114, 240, 10, 20)];
        let peer_lan = vec![
            "172.29.44.5:17582".to_owned(),
            "[fd7a:115c:a1e0::202]:17582".to_owned(),
        ];
        let peer_wan = vec![
            "180.168.55.90:17582".to_owned(),
            "udp://180.168.55.90:54321".to_owned(),
            "[2409:8a74:9999:8888::77]:17582".to_owned(),
            "udp://[2409:8a74:9999:8888::77]:17582".to_owned(),
        ];
        let locality = classify_peer_lan_locality(&my_local, &my_wan_v4, &peer_lan, &peer_wan);
        assert_eq!(locality, PeerLanLocality::OverlayMesh);

        let part = partition_smart_connect_direct_candidates(
            &my_local,
            &peer_lan,
            &peer_wan,
            kuku_proto::DEFAULT_KRP_PORT,
            locality,
            true,
            true,
            true,
            true,
            true,
        );
        assert!(
            !part.my_global_v6_prefixes.contains(&[0xfd7a, 0x115c, 0xa1e0, 0x0000]),
            "ULA overlay prefix fd7a:115c:a1e0::/64 must be excluded from my_global_v6_prefixes"
        );
        assert!(
            part.my_global_v6_prefixes.contains(&[0x2409, 0x8a74, 0x1111, 0x2222]),
            "ISP global IPv6 prefix must stay in my_global_v6_prefixes"
        );
        assert!(
            !part.has_same_subnet_v4,
            "shared Tailscale ULA /64 across different WANs must NOT set has_same_subnet_v4"
        );
        assert!(
            part.lan_only_direct.is_empty(),
            "Tailscale ULA must NOT enter Tier-1 lan_only_direct and starve WAN/global IPv6: {:?}",
            part.lan_only_direct
        );
        assert!(
            part.wan_direct.contains(&"[fd7a:115c:a1e0::202]:17582".to_owned()),
            "Tailscale ULA must be routed into wan_direct"
        );
        assert!(
            part.wan_direct.contains(&"[2409:8a74:9999:8888::77]:17582".to_owned())
                && part.wan_direct.contains(&"udp://[2409:8a74:9999:8888::77]:17582".to_owned())
                && part.wan_direct.contains(&"udp://180.168.55.90:54321".to_owned()),
            "global ISP IPv6 and STUN WAN candidates must race immediately in wan_direct: {:?}",
            part.wan_direct
        );

        // 7. Radmin VPN (`26.0.0.0/8` virtual NIC) in local/peer `lan_addrs` must NOT pollute
        //    `my_wan_v4s` / `peer_wan_v4s` into false `DifferentWan` across a shared LAN, nor
        //    prevent `OverlayMesh` classification across different ISP WANs.
        let my_radmin_lan = vec![
            "192.168.10.2:0".to_owned(),
            "26.14.88.5:0".to_owned(),
        ];
        let peer_radmin_same_lan = vec![
            "192.168.10.9:17582".to_owned(),
            "26.99.4.12:17582".to_owned(),
        ];
        assert_eq!(
            classify_peer_lan_locality(
                &my_radmin_lan,
                &[Ipv4Addr::new(114, 240, 10, 20)],
                &peer_radmin_same_lan,
                &[],
            ),
            PeerLanLocality::SameLan
        );
        assert_eq!(
            classify_peer_lan_locality(
                &my_radmin_lan,
                &[Ipv4Addr::new(114, 240, 10, 20)],
                &peer_radmin_same_lan,
                &["180.168.55.90:17582".to_owned()],
            ),
            PeerLanLocality::OverlayMesh
        );

        // 8. Dual-stack SameLan must sort same-subnet RFC1918 IPv4 ahead of same-/64 Global IPv6
        //    so `192.168.x.x` wins over IPv6 on LAN.
        let ds_my_local = vec![
            "192.168.31.10:0".to_owned(),
            "[2409:8a34:1122:3344::10]:0".to_owned(),
        ];
        let ds_peer_lan = vec![
            "[2409:8a34:1122:3344::20]:17582".to_owned(),
            "192.168.31.20:17582".to_owned(),
        ];
        let ds_part = partition_smart_connect_direct_candidates_with_tun_state(
            &ds_my_local,
            &ds_peer_lan,
            &[],
            kuku_proto::DEFAULT_KRP_PORT,
            PeerLanLocality::SameLan,
            false,
            true,
            true,
            false,
            false,
            false,
        );
        assert_eq!(
            ds_part.lan_only_direct,
            vec![
                "192.168.31.20:17582".to_owned(),
                "[2409:8a34:1122:3344::20]:17582".to_owned(),
            ],
            "same-subnet IPv4 LAN must sort ahead of same-/64 Global IPv6"
        );
    }

    #[test]
    fn punch_hole_cooldown_throttles_repeat_requests_and_resets_on_nic_change() {
        let mut table = PunchHoleCooldownTable::default();
        let t0 = Instant::now();
        let fp_wifi_a = crate::discovery::compute_local_nic_fingerprint(&[
            "192.168.1.10:0".to_owned(),
            "[240e:390:1234::5]:0".to_owned(),
        ]);
        // Ephemeral port change on the exact same NICs must yield the identical fingerprint
        let fp_wifi_a_diff_port = crate::discovery::compute_local_nic_fingerprint(&[
            "[240e:390:1234::5]:54321".to_owned(),
            "192.168.1.10:61002".to_owned(),
        ]);
        assert_eq!(fp_wifi_a, fp_wifi_a_diff_port);

        assert_eq!(
            table.check_or_reserve("dev-host-1", 49100, fp_wifi_a, t0),
            PunchHoleCooldownDecision::Allow
        );
        // In-flight / empty cached entry must NOT throttle with empty `host_addrs`
        assert_eq!(
            table.check_or_reserve(
                "dev-host-1",
                49100,
                fp_wifi_a_diff_port,
                t0 + Duration::from_millis(200),
            ),
            PunchHoleCooldownDecision::Allow
        );
        let sample_reply = vec!["udp://114.240.10.20:49152".to_owned()];
        table.record_response("dev-host-1", 49100, fp_wifi_a, &sample_reply);

        // Within 1500ms on unchanged NIC & same controller UDP port: throttled and returns cached endpoints
        assert_eq!(
            table.check_or_reserve(
                "dev-host-1",
                49100,
                fp_wifi_a_diff_port,
                t0 + Duration::from_millis(800),
            ),
            PunchHoleCooldownDecision::Throttle {
                cached_addrs: sample_reply,
            }
        );

        // Distinct controller UDP port (rebind) is NOT suppressed so the new punch_token is delivered!
        assert_eq!(
            table.check_or_reserve(
                "dev-host-1",
                49101,
                fp_wifi_a_diff_port,
                t0 + Duration::from_millis(800),
            ),
            PunchHoleCooldownDecision::Allow
        );

        // Distinct target device ID is independent and permitted immediately
        assert_eq!(
            table.check_or_reserve("dev-host-2", 49100, fp_wifi_a, t0 + Duration::from_millis(800)),
            PunchHoleCooldownDecision::Allow
        );

        // Local NIC switch (e.g. Wi-Fi -> cellular) within 1500ms bypasses cooldown immediately!
        let fp_cellular =
            crate::discovery::compute_local_nic_fingerprint(&["10.148.22.9:0".to_owned()]);
        assert_ne!(fp_wifi_a, fp_cellular);
        assert_eq!(
            table.check_or_reserve("dev-host-1", 49100, fp_cellular, t0 + Duration::from_millis(950)),
            PunchHoleCooldownDecision::Allow
        );

        // After >= 1500ms (e.g. 1.6s post-Relay silent P2P upgrade probe) with unchanged NIC: permitted!
        assert_eq!(
            table.check_or_reserve("dev-host-1", 49100, fp_cellular, t0 + Duration::from_millis(2600)),
            PunchHoleCooldownDecision::Allow
        );
    }

    #[test]
    fn different_wan_generic_rfc1918_overlap_yields_zero_tier1_hold() {
        use std::net::Ipv4Addr;
        // Generic RFC1918 home subnet overlap helper checks
        assert!(is_generic_rfc1918_home_subnet_overlap(
            Ipv4Addr::new(192, 168, 1, 10),
            Ipv4Addr::new(192, 168, 1, 50),
        ));
        assert!(is_generic_rfc1918_home_subnet_overlap(
            Ipv4Addr::new(192, 168, 1, 10),
            Ipv4Addr::new(192, 168, 31, 20),
        ));
        assert!(is_generic_rfc1918_home_subnet_overlap(
            Ipv4Addr::new(10, 0, 1, 5),
            Ipv4Addr::new(10, 0, 1, 99),
        ));
        assert!(is_generic_rfc1918_home_subnet_overlap(
            Ipv4Addr::new(172, 16, 4, 2),
            Ipv4Addr::new(172, 16, 4, 8),
        ));
        assert!(!is_generic_rfc1918_home_subnet_overlap(
            Ipv4Addr::new(10, 0, 1, 5),
            Ipv4Addr::new(10, 0, 2, 5),
        ));
        assert!(!is_generic_rfc1918_home_subnet_overlap(
            Ipv4Addr::new(100, 64, 0, 10),
            Ipv4Addr::new(100, 64, 0, 20),
        ));

        let my_home = vec!["192.168.1.10:0".to_owned()];
        let peer_home = vec!["192.168.1.50:17582".to_owned()];
        let generic_only = has_only_generic_rfc1918_lan_overlap(&my_home, &peer_home);
        assert!(generic_only);
        assert_eq!(
            compute_initial_tier1_hold_ms(
                PeerLanLocality::DifferentWan,
                true,
                false,
                true,
                true,
                true,
                generic_only,
            ),
            0
        );
        // Real SameLan is unaffected
        assert_eq!(
            compute_initial_tier1_hold_ms(
                PeerLanLocality::SameLan,
                true,
                false,
                true,
                true,
                true,
                generic_only,
            ),
            160
        );
        // SD-WAN 100.64.x.x overlap is NOT treated as generic home subnet overlap
        let my_sdwan = vec!["192.168.1.10:0".to_owned(), "100.64.0.10:0".to_owned()];
        let peer_sdwan = vec!["192.168.1.50:17582".to_owned(), "100.64.0.20:17582".to_owned()];
        assert!(!has_only_generic_rfc1918_lan_overlap(&my_sdwan, &peer_sdwan));
        assert_eq!(
            compute_initial_tier1_hold_ms(
                PeerLanLocality::OverlayMesh,
                true,
                false,
                true,
                true,
                true,
                false,
            ),
            160
        );
    }

    #[test]
    fn global_ipv6_udp_punch_candidates_generate_and_pass_sanitization() {
        let local_detected = vec![
            "192.168.31.18:17582".to_owned(),
            "[2408:8220:4a11:2233::88]:17582".to_owned(),
            "[fd7a:115c:a1e0::12]:17582".to_owned(),
        ];

        let mut wan_addrs = Vec::new();
        append_global_ipv6_wan_and_udp_candidates(&local_detected, true, &mut wan_addrs);
        assert!(wan_addrs.contains(&"[2408:8220:4a11:2233::88]:17582".to_owned()));
        assert!(wan_addrs.contains(&"udp://[2408:8220:4a11:2233::88]:17582".to_owned()));
        assert!(
            !wan_addrs.contains(&"udp://[fd7a:115c:a1e0::12]:17582".to_owned()),
            "overlay ULA IPv6 must not synthesize global WAN udp:// automatically"
        );

        let mut ready_addrs = Vec::new();
        append_local_and_global_ipv6_punch_ready_addrs(
            &local_detected,
            true,
            true,
            &mut ready_addrs,
        );
        assert!(ready_addrs.contains(&"udp://192.168.31.18:17582".to_owned()));
        assert!(ready_addrs.contains(&"[2408:8220:4a11:2233::88]:17582".to_owned()));
        assert!(ready_addrs.contains(&"udp://[2408:8220:4a11:2233::88]:17582".to_owned()));

        // Verify `sanitize_punch_hole_candidates` preserves global IPv6 TCP & UDP even behind 4 IPv4 WAN candidates
        // while rejecting Fake-IP `198.18.0.0/15`, documentation `2001:db8::/32`, Fake-IPv6 `fdfe:dcba::`, and <1024 ports.
        let controller_offer = vec![
            "udp://114.240.10.20:51001".to_owned(),
            "udp://114.240.10.20:51002".to_owned(),
            "114.240.10.20:51001".to_owned(),
            "114.240.10.20:52010".to_owned(),
            "udp://198.18.0.55:53000".to_owned(),
            "udp://[2001:db8::1]:17582".to_owned(),
            "udp://[fdfe:dcba:9876::1]:17582".to_owned(),
            "udp://[2408:8220:4a11:9999::7]:80".to_owned(),
            "udp://[2408:8220:4a11:9999::7]:54321".to_owned(),
            "[2408:8220:4a11:9999::7]:54322".to_owned(),
        ];
        let sanitized = sanitize_punch_hole_candidates(&controller_offer, false);
        assert!(sanitized.contains(&"udp://[2408:8220:4a11:9999::7]:54321".to_owned()));
        assert!(sanitized.contains(&"[2408:8220:4a11:9999::7]:54322".to_owned()));
        assert!(!sanitized.iter().any(|s| s.contains("198.18.")));
        assert!(!sanitized.iter().any(|s| s.contains("2001:db8")));
        assert!(!sanitized.iter().any(|s| s.contains("fdfe:dcba")));
        assert!(!sanitized.iter().any(|s| s.ends_with(":80")));
    }

    #[test]
    fn ssrf_ws_target_filter_blocks_ipv4_mapped_ipv6_cgnat_benchmark_and_link_local() {
        for url in [
            "ws://[::ffff:127.0.0.1]:17690/v1/relay/x",
            "ws://[::ffff:192.168.1.1]:17690/v1/relay/x",
            "ws://100.64.0.1:17690/v1/relay/x",
            "ws://[::ffff:100.100.100.200]:17690/v1/relay/x",
            "ws://198.18.0.1:17690/v1/relay/x",
            "ws://198.19.255.254:17690/v1/relay/x",
            "ws://0.0.0.1:17690/v1/relay/x",
            "ws://[fe80::1]:17690/v1/relay/x",
            "ws://[febf::1234]:17690/v1/relay/x",
        ] {
            assert!(
                is_ssrf_internal_ws_target(url, false),
                "expected {url} to be blocked when allow_trusted_local_self_hosted=false"
            );
            assert!(
                is_ssrf_internal_ws_target(url, true),
                "expected unconfigured {url} to be blocked even when allow_trusted_local_self_hosted=true"
            );
        }

        assert!(!is_ssrf_internal_ws_target(
            "wss://1.1.1.1:17690/v1/relay/x",
            false
        ));
        assert!(!is_ssrf_internal_ws_target(
            "wss://[2606:4700:4700::1111]:443/v1/relay/x",
            false
        ));
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn relay_meter_drop_guard_and_controller_receipt_skip_t0_immediate_tick() {
        // 1. Cancelled relay probe (guard dropped without `.defuse()`) cleans up immediately
        let sid_cancel = format!("drop-cancel-{}", uuid::Uuid::new_v4());
        let _m1 = crate::ws::get_or_create_relay_byte_meter(&sid_cancel, "controller");
        {
            let _guard = RelayMeterDropGuard::new(sid_cancel.clone(), "controller");
            assert!(crate::ws::lookup_relay_byte_meter(&sid_cancel, "controller").is_some());
        }
        assert!(
            crate::ws::lookup_relay_byte_meter(&sid_cancel, "controller").is_none(),
            "cancelled relay probe must remove its meter entry on drop"
        );

        // 2. Defused guard hands ownership to `spawn_controller_relay_receipt_reporter`, which
        //    consumes the initial `t=0ms` interval tick instead of immediately firing/evicting at t=0ms!
        let sid_ok = format!("drop-defuse-{}", uuid::Uuid::new_v4());
        let m2 = crate::ws::get_or_create_relay_byte_meter(&sid_ok, "controller");
        {
            let mut guard = RelayMeterDropGuard::new(sid_ok.clone(), "controller");
            guard.defuse();
        }
        assert!(
            crate::ws::lookup_relay_byte_meter(&sid_ok, "controller").is_some(),
            "defused guard must preserve meter in RELAY_SESSION_METERS"
        );

        spawn_controller_relay_receipt_reporter(
            CloudClient::new("http://127.0.0.1:9"),
            "tok-test".to_owned(),
            sid_ok.clone(),
            m2,
        );
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(
            crate::ws::lookup_relay_byte_meter(&sid_ok, "controller").is_some(),
            "spawn_controller_relay_receipt_reporter must consume initial t=0ms tick and wait 15s"
        );
        crate::ws::remove_relay_byte_meter(&sid_ok, "controller");
    }

    fn signal_mesh_test_lock() -> &'static tokio::sync::Mutex<()> {
        static LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> = std::sync::OnceLock::new();
        LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn cloud_mesh_handle_push_live_registration_and_directory_snapshot_rev() {
        use tokio::io::AsyncReadExt;

        let _mesh_lock = signal_mesh_test_lock().lock().await;
        set_host_power_suspended(false);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accept_ref = Arc::clone(&accept_count);
        let saw_second_reg = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let second_ref = Arc::clone(&saw_second_reg);

        tokio::spawn(async move {
            let Ok((tcp, _)) = listener.accept().await else {
                return;
            };
            accept_ref.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let Ok((_path, mut stream, leftover)) =
                crate::ws::accept_ws_upgrade_with_leftover(tcp).await
            else {
                return;
            };
            let mut buf = leftover;
            let mut frag = None;
            let mut tmp = [0u8; 4096];
            loop {
                while let Ok(Some(frame)) = crate::ws::try_pop_ws_frame_stateful(&mut buf, &mut frag) {
                    if let crate::ws::WsFrame::Text(txt) = frame
                        && let Ok(env) = serde_json::from_str::<SignalEnvelope>(&txt)
                    {
                        match env {
                            SignalEnvelope::RegisterDevice { registration, .. } => {
                                let node = MeshNodeSummary {
                                    device_id: registration.device_id.clone(),
                                    user_id: "u-test".into(),
                                    display_name: registration.display_name.clone(),
                                    os_platform: "macos".into(),
                                    node_kind: RemoteNodeKind::MacOsDesktop,
                                    apk_flavor: None,
                                    public_key_hex: None,
                                    online: true,
                                    krp_port: registration.krp_port,
                                    lan_addrs: registration.lan_addrs.clone(),
                                    wan_addrs: registration.wan_addrs.clone(),
                                    wol_enabled: registration.wol_enabled,
                                    wol_macs: registration.wol_macs.clone(),
                                    wol_broadcast_addrs: registration.wol_broadcast_addrs.clone(),
                                    requires_pin: registration.requires_pin,
                                    targets: vec![],
                                    last_seen_ms: 1,
                                    ext: kuku_proto::KrpExtBag::new(),
                                };
                                if registration.display_name == "Host-After-Live" {
                                    assert_eq!(
                                        registration.wan_addrs,
                                        vec!["198.51.100.7:17580".to_owned()],
                                        "live rename must preserve existing wan_addrs"
                                    );
                                    second_ref.store(true, std::sync::atomic::Ordering::SeqCst);
                                    let snap = SignalEnvelope::DirectorySnapshot {
                                        nodes: vec![node],
                                    };
                                    let _ = crate::ws::write_ws_frame(
                                        &mut stream,
                                        0x1,
                                        serde_json::to_string(&snap).unwrap().as_bytes(),
                                        false,
                                    )
                                    .await;
                                } else {
                                    let reply = SignalEnvelope::Registered {
                                        device_id: registration.device_id,
                                        policy: EntitlementPolicy::pioneer_free(),
                                        nodes: vec![node],
                                        network_profile: None,
                                        relay_nodes: vec![],
                                        display_name: "Owner".into(),
                                        avatar: String::new(),
                                        client_prefs_json: None,
                                        client_country_code: None,
                                    };
                                    let _ = crate::ws::write_ws_frame(
                                        &mut stream,
                                        0x1,
                                        serde_json::to_string(&reply).unwrap().as_bytes(),
                                        false,
                                    )
                                    .await;
                                }
                            }
                            SignalEnvelope::Heartbeat { .. } => {}
                            _ => {}
                        }
                    }
                }
                match stream.read(&mut tmp).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
        });

        let reg = MeshDeviceRegistration {
            device_id: "dev-rename-test".into(),
            display_name: "Host-Before".into(),
            os_platform: "macos".into(),
            node_kind: RemoteNodeKind::MacOsDesktop,
            apk_flavor: None,
            public_key_hex: String::new(),
            krp_port: 0,
            lan_addrs: vec![],
            wan_addrs: vec!["198.51.100.7:17580".into()],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: false,
            targets: vec![],
            ext: kuku_proto::KrpExtBag::new(),
        };
        let handle = spawn_cloud_mesh_agent(
            format!("http://127.0.0.1:{port}"),
            "tok-test".into(),
            reg,
            EntitlementPolicy::pioneer_free(),
            None,
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while handle.nodes_revision() == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let (rev1, nodes1) = handle.latest_nodes();
        assert!(rev1 >= 1);
        assert_eq!(nodes1[0].display_name, "Host-Before");
        assert!(handle.matches_session(&format!("http://127.0.0.1:{port}/"), "tok-test"));
        assert!(handle.matches_registration_endpoint(0, false));
        assert!(!handle.matches_registration_endpoint(0, true));

        let snap_reg = handle.push_live_registration("Host-After-Live", None, None);
        assert_eq!(snap_reg.display_name, "Host-After-Live");
        assert_eq!(snap_reg.wan_addrs, vec!["198.51.100.7:17580".to_owned()]);

        let deadline2 = Instant::now() + Duration::from_secs(10);
        while handle.nodes_revision() <= rev1 && Instant::now() < deadline2 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let (rev2, nodes2) = handle.latest_nodes();
        assert!(rev2 > rev1, "DirectorySnapshot must advance nodes_revision");
        assert_eq!(nodes2[0].display_name, "Host-After-Live");
        assert!(saw_second_reg.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(
            accept_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "in-place rename must reuse the active signal WebSocket without reconnect"
        );
        handle.shutdown();
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn fast_initial_register_registers_immediately_and_supports_trigger_reregister() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _mesh_lock = signal_mesh_test_lock().lock().await;
        set_host_power_suspended(false);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let reg_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reg_count_srv = Arc::clone(&reg_count);

        tokio::spawn(async move {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let mut req_buf = Vec::new();
            let mut tmp = [0u8; 2048];
            while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = stream.read(&mut tmp).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                req_buf.extend_from_slice(&tmp[..n]);
            }
            let req_text = String::from_utf8_lossy(&req_buf);
            let sec_key = req_text
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("sec-websocket-key") {
                        Some(v.trim().to_owned())
                    } else {
                        None
                    }
                })
                .unwrap();
            let accept_hdr = crate::ws::compute_ws_accept_key(&sec_key);
            let resp = format!(
                "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_hdr}\r\n\r\n"
            );
            stream.write_all(resp.as_bytes()).await.unwrap();

            let (mut reader, mut writer) = tokio::io::split(stream);
            let mut rx_buf = Vec::new();
            let mut rx_frag = None;
            let mut buf = [0u8; 4096];
            loop {
                while let Ok(Some(frame)) = crate::ws::try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag) {
                    match frame {
                        crate::ws::WsFrame::Text(txt) => {
                            if let Ok(SignalEnvelope::RegisterDevice { registration, .. }) =
                                serde_json::from_str::<SignalEnvelope>(&txt)
                            {
                                let count = reg_count_srv
                                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                                    + 1;
                                let snap = SignalEnvelope::DirectorySnapshot {
                                    nodes: vec![MeshNodeSummary {
                                        device_id: registration.device_id,
                                        user_id: "u-test".into(),
                                        display_name: registration.display_name,
                                        os_platform: registration.os_platform,
                                        node_kind: registration.node_kind,
                                        apk_flavor: registration.apk_flavor,
                                        public_key_hex: Some(registration.public_key_hex),
                                        krp_port: registration.krp_port,
                                        lan_addrs: registration.lan_addrs,
                                        wan_addrs: registration.wan_addrs,
                                        wol_enabled: registration.wol_enabled,
                                        wol_macs: registration.wol_macs,
                                        wol_broadcast_addrs: registration.wol_broadcast_addrs,
                                        requires_pin: registration.requires_pin,
                                        online: true,
                                        last_seen_ms: now_epoch_ms(),
                                        targets: registration.targets,
                                        ext: registration.ext,
                                    }],
                                };
                                let json = serde_json::to_string(&snap).unwrap();
                                let _ = crate::ws::write_ws_frame(
                                    &mut writer,
                                    0x1,
                                    json.as_bytes(),
                                    false,
                                )
                                .await;
                                if count >= 2 {
                                    return;
                                }
                            }
                        }
                        crate::ws::WsFrame::Ping(p) => {
                            let _ = crate::ws::write_ws_frame(&mut writer, 0xA, &p, false).await;
                        }
                        crate::ws::WsFrame::Close(_) => return,
                        _ => {}
                    }
                }
                let n = reader.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                rx_buf.extend_from_slice(&buf[..n]);
            }
        });

        let reg = MeshDeviceRegistration {
            device_id: "dev-fast-handoff".into(),
            display_name: "FastHandoffHost".into(),
            os_platform: "macos".into(),
            node_kind: RemoteNodeKind::MacOsDesktop,
            apk_flavor: None,
            public_key_hex: String::new(),
            krp_port: 17582,
            lan_addrs: vec![],
            wan_addrs: vec![],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: false,
            targets: vec![],
            ext: kuku_proto::KrpExtBag::new(),
        };
        let t0 = Instant::now();
        let handle = spawn_cloud_mesh_agent_with_options(
            format!("http://127.0.0.1:{port}"),
            "tok-fast",
            reg,
            None,
            true,
        )
        .expect("spawn_cloud_mesh_agent_with_options");

        let deadline = Instant::now() + Duration::from_secs(2);
        while handle.nodes_revision() == 0 && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            handle.nodes_revision() >= 1,
            "fast_initial_register must publish initial DirectorySnapshot promptly (elapsed {:?})",
            t0.elapsed()
        );
        let rev1 = handle.nodes_revision();
        handle.trigger_reregister();

        let deadline2 = Instant::now() + Duration::from_secs(3);
        while handle.nodes_revision() <= rev1 && Instant::now() < deadline2 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            reg_count.load(std::sync::atomic::Ordering::SeqCst) >= 2,
            "trigger_reregister / background STUN must push second RegisterDevice"
        );
        handle.shutdown();
    }

    #[tokio::test]
    async fn zero_login_self_hosted_punches_udp_direct_p2p_and_falls_back_to_relay() {
        use std::path::PathBuf;
        use std::sync::Mutex;
        use kuku_proto::{RemoteTargetSummary, TargetCapabilities};
        use tokio::io::AsyncWriteExt;

        let _mesh_lock = signal_mesh_test_lock().lock().await;

        struct ZeroLoginHost {
            dev_id: String,
            owner_uid: Option<String>,
            packets: Arc<Mutex<Vec<kuku_proto::KrpInputPacket>>>,
            keypair: crate::e2ee::HostIdentityKeypair,
        }
        impl RemoteHostBackend for ZeroLoginHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.dev_id.clone(), "OSS Self-Hosted Mac".into(), "macos".into())
            }
            fn host_identity_keypair(&self) -> Option<&crate::e2ee::HostIdentityKeypair> {
                Some(&self.keypair)
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("Pin#889900")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid,
                    proof,
                    "Pin#889900",
                ))
            }
            fn bound_account_user_id(&self) -> Option<String> {
                self.owner_uid.clone()
            }
            fn staging_dir(&self) -> PathBuf {
                std::env::temp_dir()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "desk-0".into(),
                    name: "Desktop".into(),
                    status: "running".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_kukuvm_instance(false, 60),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Ok("desk-1".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<kuku_proto::RemoteAppEntry>, String> {
                Ok(vec![])
            }
            fn launch_app(
                &self,
                _: &str,
                _: &str,
                _: bool,
                _: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _: &str,
                _: &Path,
                _: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> {
                Some(1)
            }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn dispatch_input(
                &self,
                _: &str,
                pkt: kuku_proto::KrpInputPacket,
            ) -> Result<(), String> {
                self.packets.lock().unwrap().push(pkt);
                Ok(())
            }
        }

        // 1. Start minimal in-process self-hosted relay supporting:
        //    - Built-in RFC 5389 STUN Binding Responder on `127.0.0.1:<relay_port>` UDP
        //    - `GET /v1/self-hosted/signal` WS (`RegisterHost`, `Heartbeat`, `PunchHoleOffer` -> `PunchHoleReady`)
        //    - `POST /v1/self-hosted/punch` HTTP
        //    - `GET /v1/relay/{room}` WS byte-bridge
        let secret = "kuku_zero_login_p2p_key";
        let tcp_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_port = tcp_listener.local_addr().unwrap().port();
        let udp_listener =
            tokio::net::UdpSocket::bind(("127.0.0.1", relay_port)).await.unwrap();

        let stun_task = tokio::spawn(async move {
            let mut buf = [0u8; 256];
            while let Ok((n, src)) = udp_listener.recv_from(&mut buf).await {
                if n == 20
                    && buf[0..2] == [0x00, 0x01]
                    && buf[4..8] == [0x21, 0x12, 0xA4, 0x42]
                {
                    let mut resp = [0u8; 32];
                    resp[0..2].copy_from_slice(&[0x01, 0x01]);
                    resp[2..4].copy_from_slice(&12u16.to_be_bytes());
                    resp[4..8].copy_from_slice(&[0x21, 0x12, 0xA4, 0x42]);
                    resp[8..20].copy_from_slice(&buf[8..20]);
                    resp[20..22].copy_from_slice(&0x0020u16.to_be_bytes());
                    resp[22..24].copy_from_slice(&8u16.to_be_bytes());
                    resp[25] = 0x01;
                    resp[26..28].copy_from_slice(&(src.port() ^ 0x2112).to_be_bytes());
                    if let std::net::IpAddr::V4(v4) = src.ip() {
                        resp[28..32]
                            .copy_from_slice(&(u32::from(v4) ^ 0x2112_A442).to_be_bytes());
                        let _ = udp_listener.send_to(&resp, src).await;
                    }
                }
            }
        });

        type PunchOfferMsg = (
            String,
            Vec<String>,
            oneshot::Sender<Vec<String>>,
        );
        let peer_slot: Arc<RwLock<Option<SelfHostedPeerSummary>>> = Arc::new(RwLock::new(None));
        let sig_tx_slot: Arc<RwLock<Option<mpsc::UnboundedSender<PunchOfferMsg>>>> =
            Arc::new(RwLock::new(None));
        let strip_wan_for_fallback = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let relay_rooms: Arc<tokio::sync::Mutex<HashMap<String, tokio::net::TcpStream>>> =
            Arc::new(tokio::sync::Mutex::new(HashMap::new()));
        let punch_offer_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        let peer_slot_srv = Arc::clone(&peer_slot);
        let sig_tx_srv = Arc::clone(&sig_tx_slot);
        let strip_srv = Arc::clone(&strip_wan_for_fallback);
        let rooms_srv = Arc::clone(&relay_rooms);
        let hits_srv = Arc::clone(&punch_offer_hits);

        let relay_http_srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = tcp_listener.accept().await {
                let peer_slot_c = Arc::clone(&peer_slot_srv);
                let sig_tx_c = Arc::clone(&sig_tx_srv);
                let strip_c = Arc::clone(&strip_srv);
                let rooms_c = Arc::clone(&rooms_srv);
                let hits_c = Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    let mut req_buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    let hdr_end = loop {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        req_buf.extend_from_slice(&tmp[..n]);
                        if let Some(pos) = req_buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break pos;
                        }
                    };
                    let head_str = String::from_utf8_lossy(&req_buf[..hdr_end]).into_owned();
                    let first_line = head_str.lines().next().unwrap_or("");
                    let mut parts = first_line.split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let raw_target_path = parts.next().unwrap_or("");
                    let path_only = raw_target_path.split('?').next().unwrap_or("");

                    if method == "POST" && path_only == "/v1/self-hosted/punch" {
                        let content_len = head_str
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.trim()
                                    .eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())
                                    .flatten()
                            })
                            .unwrap_or(0);
                        while req_buf.len() < hdr_end + 4 + content_len {
                            let Ok(n) = stream.read(&mut tmp).await else {
                                return;
                            };
                            if n == 0 {
                                break;
                            }
                            req_buf.extend_from_slice(&tmp[..n]);
                        }
                        let body_bytes = &req_buf[hdr_end + 4..(hdr_end + 4 + content_len).min(req_buf.len())];
                        let preq: SelfHostedPunchRequest =
                            serde_json::from_slice(body_bytes).unwrap();

                        let mut peer_opt = peer_slot_c.read().unwrap().clone();
                        let mut host_addrs = Vec::new();
                        let mut punched = false;
                        if strip_c.load(std::sync::atomic::Ordering::SeqCst) {
                            if let Some(ref mut p) = peer_opt {
                                p.lan_addrs.clear();
                                p.wan_addrs.clear();
                            }
                        } else if !preq.controller_addrs.is_empty() {
                            let maybe_tx = sig_tx_c.read().unwrap().clone();
                            if let Some(tx) = maybe_tx {
                                let (otx, orx) = oneshot::channel();
                                let sid = format!("shp-test-{}", now_epoch_ms());
                                if tx.send((sid, preq.controller_addrs, otx)).is_ok()
                                    && let Ok(Ok(fresh)) =
                                        tokio::time::timeout(Duration::from_millis(500), orx).await
                                {
                                    hits_c.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    punched = true;
                                    host_addrs = fresh;
                                }
                            }
                        }
                        // Simulate NAT firewall: TCP LAN/WAN ports are NOT reachable directly;
                        // ONLY the STUN-punched `udp://` endpoint returned via `PunchHoleReady` works!
                        if let Some(ref mut p) = peer_opt {
                            p.lan_addrs.clear();
                            p.wan_addrs.clear();
                        }
                        let resp_obj = SelfHostedPunchResponse {
                            ok: true,
                            punched,
                            observed_ip: "127.0.0.1".into(),
                            peer: peer_opt,
                            host_addrs,
                            ext: kuku_proto::KrpExtBag::new(),
                        };
                        let json = serde_json::to_string(&resp_obj).unwrap();
                        let http = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{json}",
                            json.len()
                        );
                        let _ = stream.write_all(http.as_bytes()).await;
                        return;
                    }

                    // WebSocket upgrade endpoints (`/v1/self-hosted/signal` & `/v1/relay/{sid}`)
                    let Some(sec_key) = head_str.lines().find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("sec-websocket-key")
                            .then(|| v.trim().to_owned())
                    }) else {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")
                            .await;
                        return;
                    };
                    let accept_hdr = crate::ws::compute_ws_accept_key(&sec_key);
                    let upgrade_resp = format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept_hdr}\r\n\r\n"
                    );
                    if stream.write_all(upgrade_resp.as_bytes()).await.is_err() {
                        return;
                    }

                    if path_only == "/v1/self-hosted/signal" {
                        let (mut reader, mut writer) = tokio::io::split(stream);
                        let mut rx_buf = req_buf[hdr_end + 4..].to_vec();
                        let mut rx_frag = None;
                        let mut chunk = [0u8; 4096];
                        let (ptx, mut prx) = mpsc::unbounded_channel::<PunchOfferMsg>();
                        let mut waiters: HashMap<String, oneshot::Sender<Vec<String>>> =
                            HashMap::new();
                        *sig_tx_c.write().unwrap() = Some(ptx);

                        loop {
                            while let Ok(Some(frame)) =
                                crate::ws::try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag)
                            {
                                if let crate::ws::WsFrame::Text(txt) = frame
                                    && let Ok(env) =
                                        serde_json::from_str::<SelfHostedSignalEnvelope>(&txt)
                                {
                                    match env {
                                        SelfHostedSignalEnvelope::RegisterHost { registration } => {
                                            let code = registration.peer_code.clone();
                                            *peer_slot_c.write().unwrap() =
                                                Some(SelfHostedPeerSummary {
                                                    device_id: registration.device_id,
                                                    peer_code: code.clone(),
                                                    room_id: registration.room_id,
                                                    public_key_hex: registration.public_key_hex,
                                                    display_name: registration.display_name,
                                                    os_platform: registration.os_platform,
                                                    node_kind: registration.node_kind,
                                                    apk_flavor: registration.apk_flavor,
                                                    online: true,
                                                    krp_port: registration.krp_port,
                                                    lan_addrs: registration.lan_addrs,
                                                    wan_addrs: registration.wan_addrs,
                                                    requires_pin: registration.requires_pin,
                                                    targets: registration.targets,
                                                    last_seen_ms: now_epoch_ms(),
                                                    ext: registration.ext,
                                                });
                                            let ack = SelfHostedSignalEnvelope::Registered {
                                                peer_code: code,
                                                observed_ip: "127.0.0.1".into(),
                                                server_time_ms: now_epoch_ms(),
                                            };
                                            let j = serde_json::to_string(&ack).unwrap();
                                            let _ = crate::ws::write_ws_frame(
                                                &mut writer,
                                                0x1,
                                                j.as_bytes(),
                                                false,
                                            )
                                            .await;
                                        }
                                        SelfHostedSignalEnvelope::PunchHoleReady {
                                            session_id,
                                            host_addrs,
                                            ..
                                        } => {
                                            if let Some(w) = waiters.remove(&session_id) {
                                                let _ = w.send(host_addrs);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            tokio::select! {
                                Some((sid, caddrs, otx)) = prx.recv() => {
                                    waiters.insert(sid.clone(), otx);
                                    let offer = SelfHostedSignalEnvelope::PunchHoleOffer {
                                        session_id: sid,
                                        controller_device_id: "ctrl-zero-login".into(),
                                        peer_addrs: caddrs,
                                        ext: kuku_proto::KrpExtBag::new(),
                                    };
                                    let j = serde_json::to_string(&offer).unwrap();
                                    if crate::ws::write_ws_frame(&mut writer, 0x1, j.as_bytes(), false).await.is_err() {
                                        break;
                                    }
                                }
                                r = reader.read(&mut chunk) => {
                                    let Ok(n) = r else { break; };
                                    if n == 0 { break; }
                                    rx_buf.extend_from_slice(&chunk[..n]);
                                }
                            }
                        }
                        return;
                    }

                    if let Some(sid) = path_only.strip_prefix("/v1/relay/") {
                        let room_key = sid.to_owned();
                        let peer_opt = rooms_c.lock().await.remove(&room_key);
                        if let Some(mut other) = peer_opt {
                            let _ = tokio::io::copy_bidirectional(&mut stream, &mut other).await;
                        } else {
                            rooms_c.lock().await.insert(room_key, stream);
                        }
                    }
                });
            }
        });

        // 2. Start real `KrpHostServer` on `0.0.0.0:0` (which binds & registers `HostUdpMux` for `udp://`)
        //    and pass a closed TCP port (`krp_port = 9`) in `PrivateNodeAnnounceMeta` so TCP P2P is
        //    guaranteed unreachable — forcing the session to prove real STUN + `/v1/self-hosted/punch`
        //    -> `PunchHoleOffer` -> `PunchHoleReady` -> `udp://` NAT hole-punching without login!
        let dev_id = "host-oss-zerologin-p2p".to_owned();
        let peer_code = derive_peer_code(&dev_id);
        let scope_uid = private_node_scope_id(Some(secret));
        let pkts = Arc::new(Mutex::new(Vec::new()));
        let host_kp = crate::e2ee::HostIdentityKeypair::generate_ephemeral();
        let expected_host_pk = host_kp.pubkey_hex();
        let host_backend = Arc::new(ZeroLoginHost {
            dev_id: dev_id.clone(),
            owner_uid: Some(scope_uid),
            packets: Arc::clone(&pkts),
            keypair: host_kp,
        });
        let (host_shut_tx, host_shut_rx) = watch::channel(false);
        let _real_tcp_port = crate::server::spawn_krp_host_server(
            "0.0.0.0:0",
            Arc::clone(&host_backend) as Arc<dyn RemoteHostBackend>,
            host_shut_rx,
        )
        .unwrap();

        let relay_ws = format!("ws://127.0.0.1:{relay_port}");
        let standby_shut = spawn_private_node_standby_worker(
            StandbySelfHostedConfig {
                ws_url: relay_ws.clone(),
                room_id: String::new(),
                access_token: Some(secret.into()),
                ..Default::default()
            },
            PrivateNodeAnnounceMeta {
                node_kind: RemoteNodeKind::MacOsDesktop,
                apk_flavor: None,
                krp_port: 9,
            },
            Arc::clone(&host_backend) as Arc<dyn RemoteHostBackend>,
        );

        // Wait until host registers on `/v1/self-hosted/signal`
        let reg_deadline = Instant::now() + Duration::from_secs(3);
        while peer_slot.read().unwrap().is_none() && Instant::now() < reg_deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            peer_slot.read().unwrap().is_some(),
            "host must register over /v1/self-hosted/signal without Cloud account"
        );

        // 3. Connect as a zero-login Controller using ONLY `(relay_ws, peer_code, secret, PIN)`!
        let (p2p_cli, p2p_kind) = smart_connect_self_hosted_peer(
            &relay_ws,
            &peer_code,
            Some(secret),
            None,
            "ctrl-oss-1",
            "OSS Controller",
            "macos",
            Some("Pin#889900".into()),
        )
        .await
        .expect("zero-login self-hosted P2P hole-punch connect must succeed");

        assert_eq!(
            p2p_kind,
            TransportPathKind::DirectP2p,
            "zero-login self-hosted connect must win DirectP2p via UDP hole-punch"
        );
        assert!(!p2p_cli.via_relay);
        assert!(
            p2p_cli
                .addr
                .strip_prefix("udp://")
                .and_then(|s| s.parse::<std::net::SocketAddr>().ok())
                .is_some(),
            "expected punched udp:// SocketAddr endpoint (loopback, LAN IPv4, or global IPv6), got {}",
            p2p_cli.addr
        );
        assert!(
            punch_offer_hits.load(std::sync::atomic::Ordering::SeqCst) >= 1,
            "must have executed real PunchHoleOffer -> PunchHoleReady round-trip"
        );
        assert_eq!(
            p2p_cli.host_identity_pubkey_hex.as_deref(),
            Some(expected_host_pk.as_str())
        );
        p2p_cli.subscribe_stream("desk-0", 60).await.unwrap();
        p2p_cli.send_text_commit("ZeroLoginP2pOk").unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(pkts.lock().unwrap().len(), 1);
        p2p_cli.disconnect();
        crate::server::rotate_host_reconnect_secret_epoch();

        // 4. Simulate Symmetric CGNAT / UDP-blocked firewall (`strip_wan_for_fallback = true`):
        //    verify `smart_connect_self_hosted_peer` seamlessly falls back to `SelfHostedRelay`!
        clear_recent_direct_p2p_peers();
        strip_wan_for_fallback.store(true, std::sync::atomic::Ordering::SeqCst);
        let (relay_cli, relay_kind) = smart_connect_self_hosted_peer(
            &relay_ws,
            &peer_code,
            Some(secret),
            None,
            "ctrl-oss-2",
            "OSS Controller",
            "macos",
            Some("Pin#889900".into()),
        )
        .await
        .expect("fallback to SelfHostedRelay must succeed when P2P UDP is blocked");
        assert_eq!(relay_kind, TransportPathKind::SelfHostedRelay);
        assert!(relay_cli.via_relay);
        relay_cli.send_text_commit("RelayFallbackOk").unwrap();
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(pkts.lock().unwrap().len(), 2);
        relay_cli.disconnect();

        let _ = standby_shut.send(true);
        let _ = host_shut_tx.send(true);
        stun_task.abort();
        relay_http_srv.abort();
    }

    #[test]
    fn punch_hole_extra_filter_suppresses_remote_wan_rfc1918_and_unmatched_ula() {
        let my_lan_prefixes: HashSet<[u8; 3]> = HashSet::new();
        let mut my_v6_prefixes: HashSet<[u16; 4]> = HashSet::new();
        my_v6_prefixes.insert([0xfd99, 0x1111, 0x2222, 0x3333]);

        // Public WAN IPv4 and Global Unicast IPv6 remain eligible for RemoteWan hole-punch
        assert!(should_allow_punch_extra_candidate(
            "udp://221.216.88.19:54321",
            PeerLanLocality::RemoteWan,
            false,
            true,
            &my_lan_prefixes,
            &my_v6_prefixes,
        ));
        assert!(should_allow_punch_extra_candidate(
            "udp://[2409:8a34:1f93:b90::8]:17582",
            PeerLanLocality::RemoteWan,
            false,
            true,
            &my_lan_prefixes,
            &my_v6_prefixes,
        ));

        // Unmatched RFC1918 IPv4 and unmatched ULA IPv6 from PunchHoleReady are suppressed on RemoteWan
        if crate::discovery::find_local_physical_lan_bind_v4(
            std::net::Ipv4Addr::new(172, 19, 0, 1),
        )
        .is_none()
            && crate::discovery::find_local_virtual_nic_bind_v4(
                std::net::Ipv4Addr::new(172, 19, 0, 1),
            )
            .is_none()
        {
            assert!(!should_allow_punch_extra_candidate(
                "172.19.0.1:17582",
                PeerLanLocality::RemoteWan,
                false,
                true,
                &my_lan_prefixes,
                &my_v6_prefixes,
            ));
            assert!(!should_allow_punch_extra_candidate(
                "udp://172.19.0.1:17582",
                PeerLanLocality::RemoteWan,
                false,
                true,
                &my_lan_prefixes,
                &my_v6_prefixes,
            ));
        }
        assert!(!should_allow_punch_extra_candidate(
            "[fd12:3456:789a:bcde::1]:17582",
            PeerLanLocality::RemoteWan,
            false,
            true,
            &my_lan_prefixes,
            &my_v6_prefixes,
        ));
        // Matching local /64 ULA and loopback remain allowed
        assert!(should_allow_punch_extra_candidate(
            "[fd99:1111:2222:3333::9]:17582",
            PeerLanLocality::RemoteWan,
            false,
            true,
            &my_lan_prefixes,
            &my_v6_prefixes,
        ));
        assert!(should_allow_punch_extra_candidate(
            "udp://127.0.0.1:17582",
            PeerLanLocality::RemoteWan,
            false,
            true,
            &my_lan_prefixes,
            &my_v6_prefixes,
        ));
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn list_nodes_retries_transient_stale_keepalive_reset_on_fresh_connection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            // Connection 1: serve first request with `Connection: keep-alive` so reqwest pools it,
            // then wait briefly and drop the socket right as the second pooled poll arrives!
            let (mut sock1, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = sock1.read(&mut buf).await.unwrap();
            let resp1 = concat!(
                "HTTP/1.1 200 OK\r\n",
                "Content-Type: application/json\r\n",
                "Content-Length: 2\r\n",
                "Connection: keep-alive\r\n\r\n",
                "[]"
            );
            sock1.write_all(resp1.as_bytes()).await.unwrap();
            sock1.flush().await.unwrap();
            // Wait until reqwest tries to reuse sock1 or closes, then close sock1 abruptly without
            // sending a second HTTP response (triggering `is_request()` incomplete message on reuse).
            let _ = sock1.read(&mut buf).await;
            drop(sock1);

            // Connection 2: fresh retry connection receives valid MeshNodeSummary list.
            let (mut sock2, _) = listener.accept().await.unwrap();
            let _ = sock2.read(&mut buf).await.unwrap();
            let body = serde_json::to_string(&vec![MeshNodeSummary {
                device_id: "node-fresh-1".into(),
                user_id: "user-1".into(),
                display_name: "FreshNode".into(),
                os_platform: "windows".into(),
                node_kind: RemoteNodeKind::WindowsDesktop,
                apk_flavor: None,
                public_key_hex: None,
                online: true,
                krp_port: 17581,
                lan_addrs: Vec::new(),
                wan_addrs: Vec::new(),
                wol_enabled: false,
                wol_macs: Vec::new(),
                wol_broadcast_addrs: Vec::new(),
                requires_pin: false,
                targets: Vec::new(),
                last_seen_ms: 1000,
                ext: Default::default(),
            }])
            .unwrap();
            let resp2 = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            sock2.write_all(resp2.as_bytes()).await.unwrap();
            sock2.flush().await.unwrap();
        });

        let base = format!("http://{addr}");
        let client = CloudClient {
            base_url: base,
            fallback_base_urls: Vec::new(),
            http: make_fresh_http_client(),
            direct_http: make_fresh_direct_http_client(),
        };

        let first = client.list_nodes("tok-1").await.expect("first poll succeeds");
        assert!(first.is_empty());

        // Second poll reuses pooled keep-alive socket which resets, and transparently retries once!
        let second = client
            .list_nodes("tok-1")
            .await
            .expect("list_nodes must retry stale keep-alive reset on fresh connection");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].device_id, "node-fresh-1");

        srv.await.unwrap();
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn remove_cached_node_updates_snapshot_and_bumps_revision() {
        let (tx, _rx) = tokio::sync::watch::channel(false);
        let (reconn_tx, _reconn_rx) = tokio::sync::watch::channel(0u64);
        let (rereg_tx, _rereg_rx) = tokio::sync::watch::channel(0u64);
        let handle = CloudMeshHandle {
            nodes: Arc::new(std::sync::RwLock::new(vec![
                MeshNodeSummary {
                    device_id: "pc-1".into(),
                    user_id: "u1".into(),
                    display_name: "PC 1".into(),
                    os_platform: "windows".into(),
                    node_kind: RemoteNodeKind::WindowsDesktop,
                    apk_flavor: None,
                    public_key_hex: None,
                    online: false,
                    krp_port: 17582,
                    lan_addrs: vec![],
                    wan_addrs: vec![],
                    wol_enabled: false,
                    wol_macs: vec![],
                    wol_broadcast_addrs: vec![],
                    requires_pin: false,
                    targets: vec![],
                    last_seen_ms: 100,
                    ext: Default::default(),
                },
                MeshNodeSummary {
                    device_id: "pc-2".into(),
                    user_id: "u1".into(),
                    display_name: "PC 2".into(),
                    os_platform: "macos".into(),
                    node_kind: RemoteNodeKind::MacOsDesktop,
                    apk_flavor: None,
                    public_key_hex: None,
                    online: true,
                    krp_port: 17582,
                    lan_addrs: vec![],
                    wan_addrs: vec![],
                    wol_enabled: false,
                    wol_macs: vec![],
                    wol_broadcast_addrs: vec![],
                    requires_pin: false,
                    targets: vec![],
                    last_seen_ms: 200,
                    ext: Default::default(),
                },
            ])),
            nodes_rev: Arc::new(std::sync::atomic::AtomicU64::new(5)),
            policy: Arc::new(std::sync::RwLock::new(EntitlementPolicy::pioneer_free())),
            profile: Arc::new(std::sync::RwLock::new(None)),
            client_prefs_json: Arc::new(std::sync::RwLock::new(None)),
            profile_rev: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            feedback_rev: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            latest_feedback_event: Arc::new(std::sync::RwLock::new(None)),
            vault_sync_rev: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            revoked_piv_key_id: Arc::new(std::sync::RwLock::new(None)),
            connected: Arc::new(std::sync::atomic::AtomicBool::new(true)),
            last_error: Arc::new(std::sync::RwLock::new(None)),
            auth_expired: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            remote_signout: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            session_cloud_url: "https://control-remote.kukuvm.com".into(),
            session_access_token: "tok".into(),
            has_host_backend: false,
            registration_state: Arc::new(std::sync::RwLock::new(MeshDeviceRegistration {
                device_id: "phone".into(),
                display_name: "Phone".into(),
                os_platform: "ios".into(),
                node_kind: RemoteNodeKind::AndroidDevice,
                apk_flavor: None,
                public_key_hex: String::new(),
                krp_port: 0,
                lan_addrs: vec![],
                wan_addrs: vec![],
                wol_enabled: false,
                wol_macs: vec![],
                wol_broadcast_addrs: vec![],
                requires_pin: false,
                targets: vec![],
                ext: Default::default(),
            })),
            shutdown_tx: tx,
            reconnect_tx: reconn_tx,
            reregister_tx: rereg_tx,
        };

        handle.remove_cached_node("pc-1");
        let (rev, nodes) = handle.latest_nodes();
        assert_eq!(rev, 6);
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].device_id, "pc-2");

        // Removing a non-existent id is a no-op on revision.
        handle.remove_cached_node("non-existent");
        assert_eq!(handle.nodes_revision(), 6);
    }

    #[test]
    fn build_host_relay_dial_url_deduplicates_role_and_token_queries() {
        assert_eq!(
            build_host_relay_dial_url("wss://relay.example.com/v1/relay/web-1", "k+1/2"),
            "wss://relay.example.com/v1/relay/web-1?role=host&token=k%2B1%2F2"
        );
        assert_eq!(
            build_host_relay_dial_url(
                "wss://relay.example.com/v1/relay/web-1?role=host&token=oldtok",
                "newtok"
            ),
            "wss://relay.example.com/v1/relay/web-1?role=host&token=newtok"
        );
        assert_eq!(
            build_host_relay_dial_url(
                "wss://relay.example.com/v1/relay/web-1?v=2&ROLE=controller&token=old&foo=bar",
                "secret"
            ),
            "wss://relay.example.com/v1/relay/web-1?v=2&foo=bar&role=host&token=secret"
        );
        assert_eq!(
            redact_relay_url_for_log("wss://relay.example.com/v1/relay/web-1?role=host&token=secret"),
            "wss://relay.example.com/v1/relay/web-1"
        );
    }

    #[test]
    fn nat_hint_ext_roundtrip_and_same_nat_inter_vlan_candidate_acceptance() {
        let mut ext = kuku_proto::KrpExtBag::new();
        let hint = crate::udp_fast::PeerNatHint {
            behavior: crate::preflight::NatBehaviorKind::SymmetricEasyDec,
            stride: -3,
            hairpin: crate::preflight::HairpinSupport::Unsupported,
        };
        encode_nat_hint_into_ext(&mut ext, hint);
        let decoded = decode_nat_hint_from_ext(&ext);
        assert_eq!(decoded.behavior, crate::preflight::NatBehaviorKind::SymmetricEasyDec);
        assert_eq!(decoded.stride, -3);
        assert_eq!(decoded.hairpin, crate::preflight::HairpinSupport::Unsupported);

        let raw_cands = vec![
            "udp://172.31.251.77:17691".to_owned(),
            "udp://1.0.0.9:40000".to_owned(),
        ];
        let diff_nat = sanitize_punch_hole_candidates_with_options(&raw_cands, false, false, 8);
        assert!(!diff_nat.contains(&"udp://172.31.251.77:17691".to_owned()));
        assert!(diff_nat.contains(&"udp://1.0.0.9:40000".to_owned()));

        let same_nat = sanitize_punch_hole_candidates_with_options(&raw_cands, false, true, 8);
        assert!(same_nat.contains(&"udp://172.31.251.77:17691".to_owned()));
        assert!(same_nat.contains(&"udp://1.0.0.9:40000".to_owned()));
    }

    #[test]
    fn campus_routed_rfc1918_candidates_are_bounded_and_eligible_across_different_wan() {
        let my_local = vec!["10.129.45.67:0".to_owned()];
        let peer_lan = vec![
            "10.200.8.12:17582".to_owned(),
            "10.201.9.13:17582".to_owned(),
            "10.202.10.14:17582".to_owned(),
            "172.19.0.1:17582".to_owned(),
            "192.168.50.2:17582".to_owned(),
        ];
        let peer_wan = vec!["166.111.8.8:17582".to_owned()];
        let part = partition_smart_connect_direct_candidates(
            &my_local,
            &peer_lan,
            &peer_wan,
            kuku_proto::DEFAULT_KRP_PORT,
            PeerLanLocality::DifferentWan,
            true,
            true,
            true,
            true,
            true,
        );
        assert!(
            !part.has_same_subnet_v4,
            "cross-/24 routed campus RFC1918 must not trigger the 320ms same-subnet WAN hold"
        );
        assert!(part.lan_only_direct.contains(&"10.200.8.12:17582".to_owned()));
        assert!(part.lan_only_direct.contains(&"udp://10.200.8.12:17582".to_owned()));
        assert!(part.lan_only_direct.contains(&"10.201.9.13:17582".to_owned()));
        assert!(part.lan_only_direct.contains(&"udp://10.201.9.13:17582".to_owned()));
        assert!(
            !part.lan_only_direct.contains(&"10.202.10.14:17582".to_owned()),
            "routed RFC1918 probes must be bounded to at most 2 distinct IPs (4 TCP/UDP candidates)"
        );
        assert!(!part.lan_only_direct.contains(&"172.19.0.1:17582".to_owned()));
        assert!(!part.lan_only_direct.contains(&"192.168.50.2:17582".to_owned()));

        let mut my_172_prefixes: HashSet<[u8; 3]> = HashSet::new();
        my_172_prefixes.insert([172, 20, 14]);
        let empty_v6: HashSet<[u16; 4]> = HashSet::new();
        assert!(should_allow_punch_extra_candidate(
            "udp://172.28.99.10:17582",
            PeerLanLocality::DifferentWan,
            true,
            true,
            &my_172_prefixes,
            &empty_v6,
        ));
        assert!(!should_allow_punch_extra_candidate(
            "udp://172.19.0.1:17582",
            PeerLanLocality::DifferentWan,
            true,
            true,
            &my_172_prefixes,
            &empty_v6,
        ));
        assert!(!should_allow_punch_extra_candidate(
            "udp://10.200.8.12:17582",
            PeerLanLocality::DifferentWan,
            true,
            true,
            &my_172_prefixes,
            &empty_v6,
        ));
    }

    #[test]
    fn cross_subnet_campus_10_0_to_10_1_ranks_ahead_of_cgnat_wan_and_classifies_same_lan() {
        let my_local = vec!["10.0.12.5:0".to_owned()];
        let peer_lan = vec![
            "100.64.9.8:17582".to_owned(),
            "10.1.34.56:17582".to_owned(),
        ];
        let peer_wan = vec!["198.51.100.10:17582".to_owned()];

        assert_eq!(
            classify_peer_lan_locality(&my_local, &[], &peer_lan, &peer_wan),
            PeerLanLocality::SameLan,
            "shared RFC1918 campus class without conflicting WAN IPv4 must classify as SameLan"
        );

        let part = partition_smart_connect_direct_candidates(
            &my_local,
            &peer_lan,
            &peer_wan,
            17580,
            PeerLanLocality::SameLan,
            true,
            true,
            true,
            true,
            true,
        );
        assert!(part.has_routed_campus_v4);
        assert!(!part.has_same_subnet_v4);
        assert_eq!(part.initial_direct[0], "10.1.34.56:17582");
        assert_eq!(part.initial_direct[1], "100.64.9.8:17582");
        assert!(part.lan_only_direct.contains(&"10.1.34.56:17582".to_owned()));
        assert!(part.lan_only_direct.contains(&"10.1.34.56:17580".to_owned()));
        assert!(part.lan_only_direct.contains(&"udp://10.1.34.56:17580".to_owned()));
    }

    #[tokio::test]
    async fn silent_p2p_upgrade_rtt_quality_gate_and_force_relay_honored() {
        // SelfHostedRelay strict gate: allow within max(relay*1.15, relay+15ms), reject degraded P2P.
        assert!(should_accept_silent_p2p_upgrade(
            TransportPathKind::SelfHostedRelay,
            Some(20),
            Some(35)
        ));
        assert!(!should_accept_silent_p2p_upgrade(
            TransportPathKind::SelfHostedRelay,
            Some(20),
            Some(36)
        ));
        assert!(should_accept_silent_p2p_upgrade(
            TransportPathKind::SelfHostedRelay,
            Some(100),
            Some(115)
        ));
        assert!(!should_accept_silent_p2p_upgrade(
            TransportPathKind::SelfHostedRelay,
            Some(100),
            Some(116)
        ));

        // OfficialRelay gate: allow within max(relay*1.50, relay+60ms), reject clearly worse P2P.
        assert!(should_accept_silent_p2p_upgrade(
            TransportPathKind::OfficialRelay,
            Some(40),
            Some(100)
        ));
        assert!(!should_accept_silent_p2p_upgrade(
            TransportPathKind::OfficialRelay,
            Some(40),
            Some(101)
        ));
        assert!(should_accept_silent_p2p_upgrade(
            TransportPathKind::OfficialRelay,
            Some(200),
            Some(300)
        ));
        assert!(!should_accept_silent_p2p_upgrade(
            TransportPathKind::OfficialRelay,
            Some(200),
            Some(301)
        ));
        assert!(should_accept_silent_p2p_upgrade(
            TransportPathKind::SelfHostedRelay,
            None,
            Some(250)
        ));

        let sh_relay_only = SelfHostedRelayNode {
            id: "sh-ro".into(),
            name: "Relay Only".into(),
            ws_url: "wss://edge.example.com:17690".into(),
            access_token: Some("tok".into()),
            server_pubkey_hex: None,
            connection_mode: Some("relay_only".into()),
            link_mode: None,
            updated_at_ms: 0,
        };
        assert_eq!(
            match_self_hosted_relay_id_by_addr(
                std::slice::from_ref(&sh_relay_only),
                None,
                "wss://edge.example.com:17690/v1/self-relay?room=123",
            ),
            Some("sh-ro".to_owned())
        );
        assert_eq!(
            match_self_hosted_relay_id_by_addr(
                std::slice::from_ref(&sh_relay_only),
                None,
                "wss://edge.example.com:176901/v1/self-relay?room=123",
            ),
            None
        );

        assert_eq!(
            direct_p2p_probe_block_reason(
                crate::p2p_config::ConnectionRouteMode::ForceRelay,
                false,
                None,
            ),
            Some("route mode forces relay")
        );
        assert_eq!(
            direct_p2p_probe_block_reason(
                crate::p2p_config::ConnectionRouteMode::P2pFirst,
                true,
                None,
            ),
            Some("route mode forces relay")
        );
        assert_eq!(
            direct_p2p_probe_block_reason(
                crate::p2p_config::ConnectionRouteMode::P2pFirst,
                false,
                Some(&sh_relay_only),
            ),
            Some("self-hosted node enforces relay_only mode")
        );

        let dummy_node = MeshNodeSummary {
            device_id: "host-ro".into(),
            user_id: "u1".into(),
            display_name: "Host".into(),
            os_platform: "windows".into(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: 17582,
            lan_addrs: vec![],
            wan_addrs: vec![],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: false,
            targets: vec![],
            last_seen_ms: 0,
            ext: Default::default(),
        };
        let err = match probe_direct_p2p_local(
            None,
            "ctrl-1",
            "Ctrl",
            "macos",
            &dummy_node,
            None,
            Some(&sh_relay_only),
        )
        .await
        {
            Err(err) => err,
            Ok(_) => panic!("relay_only self-hosted node must skip direct P2P probing"),
        };
        assert!(err.contains("relay_only"), "unexpected err: {err}");
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn power_suspend_closes_signal_ws_immediately_and_resumes_on_wake() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _guard = signal_mesh_test_lock().lock().await;

        struct ResetSuspendGuard;
        impl Drop for ResetSuspendGuard {
            fn drop(&mut self) {
                set_host_power_suspended(false);
            }
        }
        set_host_power_suspended(false);
        let _reset_guard = ResetSuspendGuard;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let accept_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let close_rx_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let accept_srv = Arc::clone(&accept_count);
        let close_srv = Arc::clone(&close_rx_count);

        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let accept_conn = Arc::clone(&accept_srv);
                let close_conn = Arc::clone(&close_srv);
                tokio::spawn(async move {
                    let mut req_buf = Vec::new();
                    let mut tmp = [0u8; 2048];
                    while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        req_buf.extend_from_slice(&tmp[..n]);
                    }
                    let req_str = String::from_utf8_lossy(&req_buf);
                    let first_line = req_str.lines().next().unwrap_or("");
                    let key = req_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim().eq_ignore_ascii_case("sec-websocket-key").then(|| v.trim())
                        })
                        .unwrap_or("");
                    if !first_line.contains("/v1/signal") || key.is_empty() {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        return;
                    }
                    let accept = crate::ws::compute_ws_accept_key(key);
                    let resp = format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                    );
                    if stream.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                    accept_conn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);

                    let mut buf = Vec::with_capacity(4096);
                    let mut frag = None;
                    loop {
                        while let Ok(Some(frame)) =
                            crate::ws::try_pop_ws_frame_stateful(&mut buf, &mut frag)
                        {
                            match frame {
                                crate::ws::WsFrame::Close(_) => {
                                    close_conn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                    return;
                                }
                                crate::ws::WsFrame::Text(txt) => {
                                    if let Ok(SignalEnvelope::RegisterDevice { registration, .. }) =
                                        serde_json::from_str::<SignalEnvelope>(&txt)
                                    {
                                        let node = MeshNodeSummary {
                                            device_id: registration.device_id.clone(),
                                            user_id: "u-pwr".into(),
                                            display_name: registration.display_name,
                                            os_platform: "windows".into(),
                                            node_kind: RemoteNodeKind::WindowsDesktop,
                                            apk_flavor: None,
                                            public_key_hex: None,
                                            online: true,
                                            krp_port: 0,
                                            lan_addrs: vec![],
                                            wan_addrs: vec![],
                                            wol_enabled: false,
                                            wol_macs: vec![],
                                            wol_broadcast_addrs: vec![],
                                            requires_pin: false,
                                            targets: vec![],
                                            last_seen_ms: 1,
                                            ext: kuku_proto::KrpExtBag::new(),
                                        };
                                        let reply = SignalEnvelope::Registered {
                                            device_id: registration.device_id,
                                            policy: EntitlementPolicy::pioneer_free(),
                                            nodes: vec![node],
                                            network_profile: None,
                                            relay_nodes: vec![],
                                            display_name: "Owner".into(),
                                            avatar: String::new(),
                                            client_prefs_json: None,
                                            client_country_code: None,
                                        };
                                        let _ = crate::ws::write_ws_frame(
                                            &mut stream,
                                            0x1,
                                            serde_json::to_string(&reply).unwrap().as_bytes(),
                                            false,
                                        )
                                        .await;
                                    }
                                }
                                _ => {}
                            }
                        }
                        match stream.read(&mut tmp).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buf.extend_from_slice(&tmp[..n]),
                        }
                    }
                });
            }
        });

        let reg = MeshDeviceRegistration {
            device_id: "dev-power-suspend-test".into(),
            display_name: "Sleep Win PC".into(),
            os_platform: "windows".into(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: String::new(),
            krp_port: 0,
            lan_addrs: vec![],
            wan_addrs: vec![],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: false,
            targets: vec![],
            ext: kuku_proto::KrpExtBag::new(),
        };
        let handle = spawn_cloud_mesh_agent(
            format!("http://127.0.0.1:{port}"),
            "tok-pwr".into(),
            reg,
            EntitlementPolicy::pioneer_free(),
            None,
        );

        let d1 = Instant::now() + Duration::from_secs(3);
        while !handle.connected.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < d1 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            handle.connected.load(std::sync::atomic::Ordering::SeqCst),
            "agent must connect before sleep"
        );
        assert_eq!(accept_count.load(std::sync::atomic::Ordering::SeqCst), 1);

        let susp_started = Instant::now();
        tokio::task::spawn_blocking(|| {
            notify_host_power_suspending_and_wait(Duration::from_secs(2));
        })
        .await
        .unwrap();
        assert!(
            susp_started.elapsed() < Duration::from_secs(1),
            "notify_host_power_suspending_and_wait must drain promptly"
        );
        assert!(
            !handle.connected.load(std::sync::atomic::Ordering::SeqCst),
            "agent must immediately report disconnected upon power suspend"
        );
        let d_close = Instant::now() + Duration::from_secs(1);
        while close_rx_count.load(std::sync::atomic::Ordering::SeqCst) == 0
            && Instant::now() < d_close
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            close_rx_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "server must receive WebSocket Close frame on suspend"
        );

        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(
            accept_count.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "agent must stay parked without reconnecting while host is suspended"
        );

        set_host_power_suspended(false);
        let d2 = Instant::now() + Duration::from_secs(3);
        while !handle.connected.load(std::sync::atomic::Ordering::SeqCst) && Instant::now() < d2 {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        assert!(
            handle.connected.load(std::sync::atomic::Ordering::SeqCst),
            "agent must reconnect on wake"
        );
        assert!(
            accept_count.load(std::sync::atomic::Ordering::SeqCst) >= 2,
            "wake must establish a fresh signal WebSocket"
        );
        handle.shutdown();
    }

    #[tokio::test]
    async fn self_hosted_signal_reconnects_on_peer_not_registered_and_punch_uses_resilient_http() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let _guard = signal_mesh_test_lock().lock().await;
        let secret = "kuku_resilient_sh_test_key";

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let ws_accepts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let punch_hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ws_accepts_srv = Arc::clone(&ws_accepts);
        let punch_hits_srv = Arc::clone(&punch_hits);

        let srv = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let ws_accepts_conn = Arc::clone(&ws_accepts_srv);
                let punch_hits_conn = Arc::clone(&punch_hits_srv);
                tokio::spawn(async move {
                    let mut req_buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    while !req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        req_buf.extend_from_slice(&tmp[..n]);
                    }
                    let req_str = String::from_utf8_lossy(&req_buf);
                    let first_line = req_str.lines().next().unwrap_or("");
                    if first_line.starts_with("POST /v1/self-hosted/punch") {
                        punch_hits_conn.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let body = serde_json::json!({
                            "ok": true,
                            "punched": false,
                            "observed_ip": "127.0.0.1",
                            "peer": null,
                            "host_addrs": ["127.0.0.1:17590"],
                            "ext": {}
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        return;
                    }
                    let key = req_str
                        .lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.trim().eq_ignore_ascii_case("sec-websocket-key").then(|| v.trim())
                        })
                        .unwrap_or("");
                    if !first_line.contains("/v1/self-hosted/signal") || key.is_empty() {
                        let _ = stream
                            .write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            )
                            .await;
                        return;
                    }
                    let accept = crate::ws::compute_ws_accept_key(key);
                    let resp = format!(
                        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                    );
                    if stream.write_all(resp.as_bytes()).await.is_err() {
                        return;
                    }
                    let conn_num =
                        ws_accepts_conn.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    let mut buf = Vec::with_capacity(4096);
                    let mut frag = None;
                    loop {
                        while let Ok(Some(frame)) =
                            crate::ws::try_pop_ws_frame_stateful(&mut buf, &mut frag)
                        {
                            if let crate::ws::WsFrame::Text(txt) = frame
                                && let Ok(SelfHostedSignalEnvelope::RegisterHost { .. }) =
                                    serde_json::from_str::<SelfHostedSignalEnvelope>(&txt)
                            {
                                let reply = if conn_num == 1 {
                                    // Simulate eviction / unregistered error on first WS -> client must reconnect!
                                    SelfHostedSignalEnvelope::Error {
                                        code: "peer_not_registered".into(),
                                        message: "evicted".into(),
                                    }
                                } else {
                                    SelfHostedSignalEnvelope::Registered {
                                        peer_code: "123456789".into(),
                                        observed_ip: "127.0.0.1".into(),
                                        server_time_ms: 1,
                                    }
                                };
                                let json = serde_json::to_string(&reply).unwrap();
                                let _ = crate::ws::write_ws_frame(
                                    &mut stream,
                                    0x1,
                                    json.as_bytes(),
                                    false,
                                )
                                .await;
                            }
                        }
                        let Ok(n) = stream.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                    }
                });
            }
        });

        struct DummyShHost;
        impl crate::server::RemoteHostBackend for DummyShHost {
            fn host_identity(&self) -> (String, String, String) {
                ("sh-recon-1".into(), "SH Host".into(), "linux".into())
            }
            fn requires_pin(&self) -> bool {
                false
            }
            fn verify_pin(&self, _pin: Option<&str>) -> bool {
                true
            }
            fn staging_dir(&self) -> std::path::PathBuf {
                std::env::temp_dir()
            }
            fn list_targets(&self) -> Vec<kuku_proto::RemoteTargetSummary> {
                vec![]
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Ok("sh-recon-2".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<kuku_proto::RemoteAppEntry>, String> {
                Ok(vec![])
            }
            fn launch_app(
                &self,
                _: &str,
                _: &str,
                _: bool,
                _: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _: &str,
                _: &Path,
                _: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> {
                None
            }
            fn latest_rgba_frame(
                &self,
                _target_id: &str,
            ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn dispatch_input(
                &self,
                _target_id: &str,
                _pkt: kuku_proto::KrpInputPacket,
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let ws_url = format!("ws://127.0.0.1:{port}");
        register_trusted_self_hosted_ws_urls([ws_url.as_str()]);
        let shut_tx = spawn_private_node_standby_worker(
            StandbySelfHostedConfig {
                ws_url: ws_url.clone(),
                room_id: "sh-recon-room".into(),
                access_token: Some(secret.into()),
                ..Default::default()
            },
            PrivateNodeAnnounceMeta::default(),
            Arc::new(DummyShHost),
        );

        let deadline = Instant::now() + Duration::from_secs(4);
        while ws_accepts.load(std::sync::atomic::Ordering::SeqCst) < 2 && Instant::now() < deadline
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(
            ws_accepts.load(std::sync::atomic::Ordering::SeqCst) >= 2,
            "peer_not_registered error must trigger automatic signal WS reconnect"
        );

        let sh_node = SelfHostedRelayNode {
            id: "sh-node-test".into(),
            name: "Test Node".into(),
            ws_url,
            access_token: Some(secret.into()),
            server_pubkey_hex: None,
            connection_mode: Some("auto".into()),
            link_mode: None,
            updated_at_ms: 0,
        };
        let punch = request_self_hosted_punch_hole_with_nat_hint(
            &sh_node,
            "ctrl-1",
            "sh-recon-1",
            vec![],
            false,
            0,
            crate::udp_fast::PeerNatHint::default(),
        )
        .await
        .expect("punch through send_private_node_resilient must succeed");
        assert!(punch.ok);
        assert_eq!(punch_hits.load(std::sync::atomic::Ordering::SeqCst), 1);

        let _ = shut_tx.send(true);
        srv.abort();
    }

    #[tokio::test]
    async fn prflx_listener_accepts_legacy_zero_token_hole_punch_probe_from_nat4_host() {
        let rx_sock = Arc::new(
            tokio::net::UdpSocket::bind("127.0.0.1:0")
                .await
                .expect("bind rx udp"),
        );
        let rx_addr = rx_sock.local_addr().unwrap();
        let tx_sock = tokio::net::UdpSocket::bind("127.0.0.1:0")
            .await
            .expect("bind tx udp");
        let tx_addr = tx_sock.local_addr().unwrap();

        let (prflx_tx, mut prflx_rx) = tokio::sync::mpsc::unbounded_channel();
        let (found_tx, found_rx) = tokio::sync::watch::channel(None);
        let (_stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let punch_token = 0x1122_3344_5566_7788u64;
        let known_wan_ips: HashSet<std::net::IpAddr> =
            [std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)].into();

        let jh = spawn_prflx_udp_listener_task(
            Arc::clone(&rx_sock),
            PrflxUdpListenerConfig {
                punch_token,
                known_wan_ips,
                target_is_loopback: true,
                prflx_tx,
                found_tx,
                stop_rx,
                prflx_arrived_flag: None,
            },
        );

        let zero_probe = crate::udp_stream::build_hole_punch_probe_with_token(77, 0);
        tx_sock
            .send_to(&zero_probe, rx_addr)
            .await
            .expect("send legacy zero-token probe");

        let latched = tokio::time::timeout(Duration::from_secs(2), prflx_rx.recv())
            .await
            .expect("prflx timeout")
            .expect("prflx sender dropped");
        assert_eq!(latched, tx_addr);
        assert_eq!(*found_rx.borrow(), Some(tx_addr));
        assert_eq!(
            jh.await.expect("listener join"),
            Some(tx_addr),
            "listener must return latched legacy NAT4 source"
        );
        let (taken_sock, taken_tok) =
            crate::udp_stream::take_punched_client_socket_with_token(tx_addr)
                .expect("punched socket must be stashed for NAT4 probe");
        assert!(Arc::ptr_eq(&taken_sock, &rx_sock));
        assert_eq!(taken_tok, Some(punch_token));

        // Verify filter allows <= 2 unlisted public-unicast NAT4 sources for token == 0,
        // while rejecting a 3rd distinct unlisted source, private unlisted IPs, and wrong tokens.
        let mut filter = PrflxHolePunchProbeFilter::new(punch_token, HashSet::new());
        let wrong_tok_probe =
            crate::udp_stream::build_hole_punch_probe_with_token(1, 0xdead_beef_cafe_babe);
        assert!(!filter.accepts(&wrong_tok_probe, "114.240.10.20:40001".parse().unwrap()));
        assert!(!filter.accepts(&zero_probe, "192.168.10.5:40001".parse().unwrap()));
        assert!(filter.accepts(&zero_probe, "114.240.10.20:40001".parse().unwrap()));
        assert!(filter.accepts(&zero_probe, "114.240.10.20:40002".parse().unwrap()));
        assert!(filter.accepts(&zero_probe, "114.240.10.20:40001".parse().unwrap()));
        assert!(!filter.accepts(&zero_probe, "114.240.10.20:40003".parse().unwrap()));
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn active_signal_broker_matches_failover_mirror_by_access_token() {
        let tok = format!("failover-tok-{}", uuid::Uuid::new_v4());
        let mirror_key = ("https://mirror-cn.kukuvm.com".to_owned(), tok.clone());
        let (tx, rx) = mpsc::unbounded_channel();
        {
            let mut g = ACTIVE_SIGNAL_BROKERS
                .get_or_init(|| RwLock::new(HashMap::new()))
                .write()
                .unwrap();
            g.insert(mirror_key.clone(), tx.clone());
        }

        let matched = active_signal_broker("https://api.kukuvm.com/", &tok)
            .expect("must match live mirror broker by access_token");
        assert!(matched.same_channel(&tx));

        drop(rx);
        assert!(
            active_signal_broker("https://api.kukuvm.com/", &tok).is_none(),
            "closed broker channel must not be returned"
        );

        if let Some(map) = ACTIVE_SIGNAL_BROKERS.get()
            && let Ok(mut g) = map.write()
        {
            g.remove(&mirror_key);
        }
    }

    #[test]
    fn physical_172_19_lan_locality_and_candidates_preserved_when_tun_active() {
        let my_local = vec!["172.19.5.10:0".to_owned(), "100.64.1.2:0".to_owned()];
        let peer_lan = vec!["172.19.5.20:17582".to_owned(), "100.64.9.9:17582".to_owned()];
        assert_eq!(
            classify_peer_lan_locality_with_tun_state(&my_local, &[], &peer_lan, &[], true),
            PeerLanLocality::SameLan,
            "physical 172.19.x.x LAN must still classify as SameLan when tun_active == true"
        );

        let part = partition_smart_connect_direct_candidates_with_tun_state(
            &my_local,
            &peer_lan,
            &[],
            kuku_proto::DEFAULT_KRP_PORT,
            PeerLanLocality::SameLan,
            true,
            true,
            true,
            true,
            true,
            true,
        );
        assert!(part.has_same_subnet_v4);
        assert!(part.lan_only_direct.contains(&"172.19.5.20:17582".to_owned()));
        assert!(part.lan_only_direct.contains(&"udp://172.19.5.20:17582".to_owned()));

        // Cross-/24 enterprise 172.19.x.x stays reachable when local physical LAN is 172.19.x.x,
        // while unowned 172.19.0.1 (when local NIC is 192.168.x.x) and Fake-IP 198.18.0.5 stay rejected.
        let mut phys_172_19_prefixes = HashSet::new();
        phys_172_19_prefixes.insert([172, 19, 5]);
        let empty_v6 = HashSet::new();
        assert!(should_allow_punch_extra_candidate_with_tun_state(
            "udp://172.19.6.20:17582",
            PeerLanLocality::SameLan,
            true,
            false,
            &phys_172_19_prefixes,
            &empty_v6,
            true,
        ));
        assert!(!should_allow_punch_extra_candidate_with_tun_state(
            "udp://198.18.0.5:17582",
            PeerLanLocality::SameLan,
            true,
            false,
            &phys_172_19_prefixes,
            &empty_v6,
            true,
        ));

        let mut home_192_prefixes = HashSet::new();
        home_192_prefixes.insert([192, 168, 1]);
        assert_eq!(
            classify_peer_lan_locality_with_tun_state(
                &["192.168.1.10:0".to_owned()],
                &[],
                &["172.19.0.1:17582".to_owned()],
                &[],
                true,
            ),
            PeerLanLocality::RemoteWan,
            "TUN-only 172.19.0.1 without physical 172.19 NIC must not classify as SameLan"
        );
        assert!(!should_allow_punch_extra_candidate_with_tun_state(
            "udp://172.19.0.1:17582",
            PeerLanLocality::DifferentWan,
            true,
            true,
            &home_192_prefixes,
            &empty_v6,
            true,
        ));
    }

    #[test]
    fn self_hosted_worker_backoff_halts_401_403_429_storms_above_60s_window() {
        for auth_or_rate_err in [
            "failed to dial relay tunnel: WebSocket upgrade rejected: HTTP/1.1 401 Unauthorized",
            "WebSocket upgrade rejected: HTTP/1.1 403 Forbidden",
            "HTTP 429 Too Many Requests on /v1/self-hosted/announce",
            "UNAUTHORIZED access",
            "FORBIDDEN relay mode",
            "Too Many Requests",
            "Invalid Access Key",
            "rate limit exceeded",
            "rate_limit",
            "自建中继访问密钥错误（Access Key 不匹配）",
            "密钥错误尝试过于频繁，已被节点临时限流，请稍后再试",
            "密钥错误",
        ] {
            assert_eq!(
                compute_self_hosted_worker_backoff_ms(auth_or_rate_err, 0),
                65_000,
                "expected 65s backoff (> 60s relay window) for: {auth_or_rate_err}"
            );
            assert_eq!(
                compute_self_hosted_worker_backoff_ms(auth_or_rate_err, 1_200),
                65_000,
                "expected 65s backoff (> 60s relay window) for: {auth_or_rate_err}"
            );
        }

        for old_relay_err in [
            "WebSocket upgrade rejected: HTTP/1.1 404 Not Found",
            "WebSocket upgrade rejected: HTTP/1.1 405 Method Not Allowed",
        ] {
            assert_eq!(
                compute_self_hosted_worker_backoff_ms(old_relay_err, 0),
                45_000
            );
            assert_eq!(
                compute_self_hosted_worker_backoff_ms(old_relay_err, 1_200),
                45_000
            );
        }

        let transient = "connection reset by peer";
        let d1 = compute_self_hosted_worker_backoff_ms(transient, 0);
        let d2 = compute_self_hosted_worker_backoff_ms(transient, d1);
        let d3 = compute_self_hosted_worker_backoff_ms(transient, d2);
        let d4 = compute_self_hosted_worker_backoff_ms(transient, d3);
        let d5 = compute_self_hosted_worker_backoff_ms(transient, d4);
        let d6 = compute_self_hosted_worker_backoff_ms(transient, d5);
        let d7 = compute_self_hosted_worker_backoff_ms(transient, d6);
        assert_eq!((d1, d2, d3, d4, d5, d6, d7), (1_200, 2_400, 4_800, 9_600, 19_200, 30_000, 30_000));

        // Normal 90s standby rotation keeps fast 50ms replenishment
        assert_eq!(
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_secs(90), 9_600),
            (0, 50)
        );
        assert_eq!(
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_secs(5), 2_400),
            (0, 50)
        );
        // Rapid clean EOF (< 5s without pairing) escalates exponentially to stop reconnect storms
        let (s1, sr1) =
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(120), 0);
        let (s2, sr2) =
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(80), s1);
        let (s3, sr3) =
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(50), s2);
        let (s4, sr4) =
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(50), s3);
        let (s5, sr5) =
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(50), s4);
        let (s6, sr6) =
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(50), s5);
        let (s7, sr7) =
            compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(50), s6);
        assert_eq!(
            (s1, s2, s3, s4, s5, s6, s7),
            (1_200, 2_400, 4_800, 9_600, 19_200, 30_000, 30_000)
        );
        assert_eq!((sr1, sr2, sr3, sr4, sr5, sr6, sr7), (s1, s2, s3, s4, s5, s6, s7));

        // Signal worker: registered or long-lived (>= 5s) reconnects in 800ms
        assert_eq!(
            compute_self_hosted_signal_disconnect_backoff_ms(true, Duration::from_millis(200), 9_600),
            800
        );
        assert_eq!(
            compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_secs(5), 4_800),
            800
        );
        // Signal worker: unregistered rapid close (< 5s) escalates exponentially
        let w1 = compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_millis(100), 0);
        let w2 = compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_millis(100), w1);
        let w3 = compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_millis(100), w2);
        let w4 = compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_millis(100), w3);
        let w5 = compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_millis(100), w4);
        let w6 = compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_millis(100), w5);
        let w7 = compute_self_hosted_signal_disconnect_backoff_ms(false, Duration::from_millis(100), w6);
        assert_eq!(
            (w1, w2, w3, w4, w5, w6, w7),
            (1_200, 2_400, 4_800, 9_600, 19_200, 30_000, 30_000)
        );
    }

    #[tokio::test]
    async fn standby_slot_outcome_error_drops_paired_tx_and_runs_done_backoff() {
        let (_shut_tx, mut shut_rx) = tokio::sync::watch::channel(false);
        let (paired_tx, paired_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();

        drop(paired_tx);
        let _ = done_tx.send(Err("HTTP 401".into()));

        match await_standby_slot_outcome(&mut shut_rx, paired_rx, done_rx).await {
            StandbySlotOutcome::Finished(Ok(Err(err))) => {
                assert_eq!(err, "HTTP 401");
                let delay = compute_self_hosted_worker_backoff_ms(&err, 0);
                assert_eq!(delay, 65_000);
                assert!(delay >= 60_000);
            }
            other => panic!("expected Finished(Ok(Err(_))), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn standby_slot_outcome_unpaired_eof_drops_paired_tx_and_runs_clean_exit_backoff() {
        let (_shut_tx, mut shut_rx) = tokio::sync::watch::channel(false);
        let (paired_tx, paired_rx) = tokio::sync::oneshot::channel::<()>();
        let (done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();

        drop(paired_tx);
        let _ = done_tx.send(Ok(()));

        match await_standby_slot_outcome(&mut shut_rx, paired_rx, done_rx).await {
            StandbySlotOutcome::Finished(Ok(Ok(()))) => {
                let (next_fail, delay) =
                    compute_self_hosted_standby_clean_exit_backoff_ms(Duration::from_millis(50), 0);
                assert_eq!((next_fail, delay), (1_200, 1_200));
            }
            other => panic!("expected Finished(Ok(Ok(()))), got {other:?}"),
        }
    }

    #[tokio::test]
    async fn standby_slot_outcome_returns_paired_when_sender_signals() {
        let (_shut_tx, mut shut_rx) = tokio::sync::watch::channel(false);
        let (paired_tx, paired_rx) = tokio::sync::oneshot::channel::<()>();
        let (_done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();

        let _ = paired_tx.send(());

        let outcome = await_standby_slot_outcome(&mut shut_rx, paired_rx, done_rx).await;
        assert!(matches!(outcome, StandbySlotOutcome::Paired), "got {outcome:?}");
    }

    #[tokio::test]
    async fn standby_slot_outcome_returns_shutdown_when_watch_triggers_or_closes() {
        // Explicit shutdown signal
        let (shut_tx, mut shut_rx) = tokio::sync::watch::channel(false);
        let (_paired_tx, paired_rx) = tokio::sync::oneshot::channel::<()>();
        let (_done_tx, done_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let waiter = tokio::spawn(async move {
            await_standby_slot_outcome(&mut shut_rx, paired_rx, done_rx).await
        });
        tokio::task::yield_now().await;
        let _ = shut_tx.send(true);
        let outcome = waiter.await.expect("join shutdown waiter");
        assert!(matches!(outcome, StandbySlotOutcome::Shutdown), "got {outcome:?}");

        // Closed watch sender without sending `true`
        let (shut_tx_drop, mut shut_rx_drop) = tokio::sync::watch::channel(false);
        let (_paired_tx_drop, paired_rx_drop) = tokio::sync::oneshot::channel::<()>();
        let (_done_tx_drop, done_rx_drop) = tokio::sync::oneshot::channel::<Result<(), String>>();
        let waiter_drop = tokio::spawn(async move {
            await_standby_slot_outcome(&mut shut_rx_drop, paired_rx_drop, done_rx_drop).await
        });
        tokio::task::yield_now().await;
        drop(shut_tx_drop);
        let outcome_drop = waiter_drop.await.expect("join closed-watch waiter");
        assert!(
            matches!(outcome_drop, StandbySlotOutcome::Shutdown),
            "got {outcome_drop:?}"
        );
    }

    #[test]
    fn open_relay_session_attempt_mints_fresh_dpop_jti_per_retry() {
        let req_body = RelaySessionRequest {
            target_device_id: "kcremote-target01".into(),
            controller_device_id: Some("kcremote-ctrl01".into()),
            controller_device_name: Some("Controller".into()),
            controller_os: Some("macos".into()),
            preferred_relay_node_id: None,
            node_rtts: Vec::new(),
            exclude_node_ids: Vec::new(),
            official_only: false,
            require_wss: false,
            force_http_tunnel: false,
            ext: kuku_proto::KrpExtBag::new(),
        };
        let (tok1, body1) = CloudClient::build_open_relay_session_attempt(
            &req_body,
            "tok_test_abc",
            Some("bind_envelope_1"),
        );
        let (tok2, body2) = CloudClient::build_open_relay_session_attempt(
            &req_body,
            "tok_test_abc",
            Some("bind_envelope_1"),
        );
        assert_ne!(tok1, tok2, "each resilient retry attempt must mint a fresh DPoP token");
        assert_eq!(
            body1
                .ext
                .get(kuku_proto::EXT_KEY_SESSION_DPOP)
                .and_then(|v| v.as_str()),
            Some(tok1.as_str())
        );
        assert_eq!(
            body2
                .ext
                .get(kuku_proto::EXT_KEY_SESSION_DPOP)
                .and_then(|v| v.as_str()),
            Some(tok2.as_str())
        );
        assert_eq!(
            body1
                .ext
                .get(kuku_proto::EXT_KEY_SESSION_BIND)
                .and_then(|v| v.as_str()),
            Some("bind_envelope_1")
        );
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let p1 = kuku_proto::verify_ed25519_dpop(
            &tok1,
            "POST",
            "/v1/mesh/relay/session",
            Some("tok_test_abc"),
            now_ms,
            60_000,
        )
        .expect("attempt 1 DPoP must verify");
        let p2 = kuku_proto::verify_ed25519_dpop(
            &tok2,
            "POST",
            "/v1/mesh/relay/session",
            Some("tok_test_abc"),
            now_ms,
            60_000,
        )
        .expect("attempt 2 DPoP must verify");
        assert_ne!(p1.jti, p2.jti, "each retry attempt must use a unique DPoP jti");
    }

    #[test]
    fn normalize_pinned_direct_addr_handles_valid_and_rejects_relay_inputs() {
        assert_eq!(
            normalize_pinned_direct_addr("192.168.1.10", 17582).as_deref(),
            Some("192.168.1.10:17582")
        );
        assert_eq!(
            normalize_pinned_direct_addr("192.168.1.10:19000", 17582).as_deref(),
            Some("192.168.1.10:19000")
        );
        assert_eq!(
            normalize_pinned_direct_addr("2408:8207::1", 17582).as_deref(),
            Some("[2408:8207::1]:17582")
        );
        assert_eq!(
            normalize_pinned_direct_addr("[2408:8207::1]:18000", 17582).as_deref(),
            Some("[2408:8207::1]:18000")
        );
        assert_eq!(
            normalize_pinned_direct_addr("udp://100.64.1.2:17582", 17582).as_deref(),
            Some("udp://100.64.1.2:17582")
        );
        assert_eq!(
            normalize_pinned_direct_addr("tcp://10.0.0.8", 17582).as_deref(),
            Some("10.0.0.8:17582")
        );
        assert_eq!(
            normalize_pinned_direct_addr("myhost.local:17582", 17582).as_deref(),
            Some("myhost.local:17582")
        );
        assert!(normalize_pinned_direct_addr("", 17582).is_none());
        assert!(normalize_pinned_direct_addr("peer:123456789", 17582).is_none());
        assert!(normalize_pinned_direct_addr("relay://node-1", 17582).is_none());
        assert!(normalize_pinned_direct_addr("wss://relay.kukuvm.com/v1/relay/abc", 17582).is_none());
        assert!(normalize_pinned_direct_addr("https://host/v1/self-relay/room", 17582).is_none());
        assert!(normalize_pinned_direct_addr("192.168.1.10:0", 17582).is_none());
    }

    #[tokio::test]
    async fn with_pinned_direct_addr_scopes_task_local_value() {
        assert_eq!(current_pinned_direct_addr(), None);
        let inside = with_pinned_direct_addr(Some(" 100.64.1.9:17582 ".to_owned()), async {
            current_pinned_direct_addr()
        })
        .await;
        assert_eq!(inside.as_deref(), Some("100.64.1.9:17582"));
        assert_eq!(current_pinned_direct_addr(), None);
    }

    #[test]
    fn pinned_direct_auto_reconnect_fallback_policy_and_timeout() {
        assert!(should_fallback_from_failed_pinned_direct(true, false));
        assert!(!should_fallback_from_failed_pinned_direct(true, true));
        assert!(!should_fallback_from_failed_pinned_direct(false, false));
        assert!(!should_fallback_from_failed_pinned_direct(false, true));
        assert_eq!(pinned_direct_probe_timeout(true), Duration::from_millis(1500));
        assert_eq!(pinned_direct_probe_timeout(false), Duration::from_millis(4000));
    }

    #[tokio::test]
    async fn probe_direct_endpoints_measures_live_listener_and_invalid_addr() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind local test listener");
        let port = listener.local_addr().unwrap().port();
        let accept_task = tokio::spawn(async move {
            use tokio::io::AsyncReadExt;
            if let Ok((stream, _)) = listener.accept().await
                && let Ok((_, mut ws, mut buf, _)) =
                    crate::ws::accept_ws_upgrade_with_leftover_proxy_and_host_proof(
                        stream,
                        "probe-test-host",
                    )
                    .await
            {
                let mut frag = None;
                let mut tmp = [0u8; 1024];
                loop {
                    while let Ok(Some(crate::ws::WsFrame::Binary(payload))) =
                        crate::ws::try_pop_ws_frame_stateful(&mut buf, &mut frag)
                    {
                        if let Ok((accept_frame, _, _, _)) =
                            crate::e2ee::accept_client_e2ee_init(&payload)
                        {
                            let _ = crate::ws::write_ws_frame(&mut ws, 0x2, &accept_frame, false)
                                .await;
                            return;
                        }
                    }
                    match ws.read(&mut tmp).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&tmp[..n]),
                    }
                }
            }
        });

        let spoof_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind silent spoof listener");
        let spoof_port = spoof_listener.local_addr().unwrap().port();
        let spoof_task = tokio::spawn(async move {
            if let Ok((_stream, _)) = spoof_listener.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        });

        let eof_listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind eof listener");
        let eof_port = eof_listener.local_addr().unwrap().port();
        let eof_task = tokio::spawn(async move {
            if let Ok((stream, _)) = eof_listener.accept().await {
                drop(stream);
            }
        });

        let live_addr = format!("127.0.0.1:{port}");
        let spoof_addr = format!("127.0.0.1:{spoof_port}");
        let eof_addr = format!("127.0.0.1:{eof_port}");
        let udp_addr = "udp://203.0.113.10:17582".to_owned();
        let results = probe_direct_endpoints(
            vec![
                live_addr.clone(),
                "relay://invalid".to_owned(),
                live_addr.clone(),
                spoof_addr.clone(),
                eof_addr.clone(),
                udp_addr.clone(),
            ],
            17582,
            400,
        )
        .await;
        accept_task.abort();
        spoof_task.abort();
        eof_task.abort();

        assert_eq!(results.len(), 5, "duplicate addresses must be deduplicated");
        assert_eq!(results[0].addr, live_addr);
        assert!(results[0].reachable);
        assert!(results[0].rtt_ms.is_some());
        assert_eq!(results[1].addr, "relay://invalid");
        assert!(!results[1].reachable);
        assert_eq!(results[1].error.as_deref(), Some("invalid_addr"));
        assert_eq!(results[2].addr, spoof_addr);
        assert!(!results[2].reachable);
        assert_eq!(results[2].error.as_deref(), Some("timeout"));
        assert_eq!(results[3].addr, eof_addr);
        assert!(!results[3].reachable);
        assert_eq!(results[3].error.as_deref(), Some("not_krp"));
        assert_eq!(results[4].addr, udp_addr);
        assert!(!results[4].reachable);
        assert_eq!(results[4].error.as_deref(), Some("udp_only"));
    }

    #[test]
    fn recent_direct_p2p_peers_cache_validates_nic_ttl_and_clear() {
        let mut table = RecentDirectP2pTable::default();
        let t0 = Instant::now();
        let fp_wifi =
            crate::discovery::compute_local_nic_fingerprint(&["192.168.1.10:0".to_owned()]);
        let fp_cell =
            crate::discovery::compute_local_nic_fingerprint(&["10.148.22.9:0".to_owned()]);

        // Reject relay URLs, empty strings, unspecified IPs, and portless hostnames
        for bad in [
            "",
            "wss://relay.kukuvm.com/v1/relay/abc",
            "ws://127.0.0.1:8080/v1/self-relay/room",
            "relay://node-1",
            "peer:123456789",
            "https://host/v1/self-relay/room",
            "0.0.0.0:17582",
            "bare-host-no-port",
        ] {
            table.record("dev-bad", bad, fp_wifi, t0);
            assert_eq!(table.lookup("dev-bad", fp_wifi, t0), None, "must reject {bad}");
        }

        // Valid direct WAN UDP endpoint hits on same NIC within TTL
        table.record("dev-a", "udp://203.0.113.10:45678", fp_wifi, t0);
        assert_eq!(
            table.lookup("dev-a", fp_wifi, t0 + Duration::from_secs(300)),
            Some("udp://203.0.113.10:45678".to_owned())
        );

        // NIC mismatch returns None
        assert_eq!(table.lookup("dev-a", fp_cell, t0 + Duration::from_secs(1)), None);

        // TTL expiration returns None
        assert_eq!(
            table.lookup("dev-a", fp_wifi, t0 + RECENT_DIRECT_P2P_TTL),
            None
        );

        // Bounding eviction drops expired / oldest when exceeding max entries
        for i in 0..(RECENT_DIRECT_P2P_MAX_ENTRIES + 5) {
            table.record(
                &format!("dev-cap-{i}"),
                &format!("udp://203.0.113.10:{}", 20000 + i),
                fp_wifi,
                t0 + Duration::from_millis(i as u64),
            );
        }
        assert!(table.entries.len() <= RECENT_DIRECT_P2P_MAX_ENTRIES);
        assert_eq!(table.lookup("dev-a", fp_wifi, t0 + Duration::from_secs(20)), None);

        // Clear removes everything
        table.clear();
        assert!(table.entries.is_empty());

        // Global helper smoke check
        let unique_id = format!("dev-global-recent-{}", rand::random::<u64>());
        record_recent_direct_p2p_peer(&unique_id, "udp://203.0.113.11:45679", fp_wifi, t0);
        assert_eq!(
            lookup_recent_direct_p2p_peer(&unique_id, fp_wifi, t0),
            Some("udp://203.0.113.11:45679".to_owned())
        );
        clear_recent_direct_p2p_peers();
        assert_eq!(lookup_recent_direct_p2p_peer(&unique_id, fp_wifi, t0), None);
    }

    #[test]
    fn recent_direct_p2p_invalidate_addrs_preserves_hint_and_remove_evicts_addr() {
        let mut table = RecentDirectP2pTable::default();
        let t0 = Instant::now();
        let fp_wifi = 0x1111_2222_3333_4444u64;
        let fp_cell = 0xaaaa_bbbb_cccc_ddddu64;

        // Simulate a Direct P2P session won 3 minutes ago, then foreground wake invalidation.
        table.record("dev-wake", "udp://203.0.113.20:51234", fp_wifi, t0);
        let t_wake = t0 + Duration::from_secs(180);
        table.invalidate_addrs(t_wake);

        // Stale ephemeral NAT address must NOT be returned after wake invalidation.
        assert_eq!(table.lookup("dev-wake", fp_wifi, t_wake), None);
        // Same-NIC hint stays alive for 90s after wake so p2p_exclusive_ms stays 650ms.
        assert!(table.has_hint("dev-wake", Some(fp_wifi), t_wake + Duration::from_secs(30)));
        assert!(!table.has_hint("dev-wake", Some(fp_cell), t_wake + Duration::from_secs(30)));
        assert!(table.has_hint("dev-wake", None, t_wake + Duration::from_secs(89)));
        assert!(!table.has_hint("dev-wake", None, t_wake + RECENT_DIRECT_P2P_HINT_TTL));

        // Second invalidate_addrs does NOT extend hint window indefinitely and prunes expired hint.
        let t_after_hint = t_wake + RECENT_DIRECT_P2P_HINT_TTL;
        table.invalidate_addrs(t_after_hint);
        assert!(!table.entries.contains_key("dev-wake"));

        // remove_addr evicts stale winning_addr while preserving recent hint until TTL expires.
        table.record("dev-evict", "udp://203.0.113.21:51235", fp_wifi, t0);
        table.remove_addr("dev-evict");
        assert_eq!(table.lookup("dev-evict", fp_wifi, t0 + Duration::from_secs(1)), None);
        assert!(table.has_hint("dev-evict", Some(fp_wifi), t0 + Duration::from_secs(5)));
        assert!(!table.has_hint("dev-evict", Some(fp_wifi), t0 + RECENT_DIRECT_P2P_HINT_TTL));

        // SameLan transient probe failure preserves winning_addr on 1st failure, evicts on 2nd.
        table.record("dev-lan", "192.168.1.20:17582", fp_wifi, t0);
        table.record_failure_or_remove("dev-lan", true);
        assert_eq!(
            table.lookup("dev-lan", fp_wifi, t0 + Duration::from_secs(1)),
            Some("192.168.1.20:17582".to_owned())
        );
        table.record_failure_or_remove("dev-lan", true);
        assert_eq!(
            table.lookup("dev-lan", fp_wifi, t0 + Duration::from_secs(1)),
            None
        );
    }

    #[test]
    fn adaptive_p2p_timing_preserves_fast_relay_and_protects_resume_punch() {
        let base = AdaptiveP2pTimingInput {
            is_same_lan: false,
            has_lan_only_direct: false,
            has_local_lan_nic: false,
            has_ipv6_or_cgnat_candidate: false,
            has_any_direct_cands: false,
            udp_punch_ok: true,
            has_signal_channel: true,
            is_self_hosted_relay: false,
            recent_p2p_same_nic: false,
            punch_ready_arrived: false,
            lan_head_start_ms: 450,
            ipv6_head_start_ms: 450,
            wan_ipv4_head_start_ms: 450,
            relay_p2p_tiebreak_ms: 100,
        };

        // (a) Unreachable / no recent P2P / no punch_ready uses 450ms WAN head-start & 250ms tiebreak
        assert_eq!(compute_adaptive_p2p_head_start_ms(base), 450);
        assert_eq!(compute_adaptive_relay_tiebreak_ms(base), 250);
        assert_eq!(
            compute_adaptive_p2p_head_start_ms(AdaptiveP2pTimingInput {
                wan_ipv4_head_start_ms: 300,
                ..base
            }),
            450
        );
        assert_eq!(
            compute_adaptive_p2p_head_start_ms(AdaptiveP2pTimingInput {
                udp_punch_ok: false,
                ..base
            }),
            80
        );

        // (b) recent_p2p_same_nic == true grants >= 650ms exclusive; post-relay tie-break >= 650ms
        //     once punch_ready/prflx actually arrived (so dead hosts still fall back in 250ms).
        let recent = AdaptiveP2pTimingInput {
            recent_p2p_same_nic: true,
            wan_ipv4_head_start_ms: 300,
            relay_p2p_tiebreak_ms: 80,
            ..base
        };
        assert!(compute_adaptive_p2p_head_start_ms(recent) >= 650);
        assert_eq!(compute_adaptive_relay_tiebreak_ms(recent), 250);
        assert!(
            compute_adaptive_relay_tiebreak_ms(AdaptiveP2pTimingInput {
                punch_ready_arrived: true,
                ..recent
            }) >= 650
        );

        // (c) punch_ready_arrived == true grants >= 650ms tie-break even without recent P2P
        let punch_live = AdaptiveP2pTimingInput {
            punch_ready_arrived: true,
            relay_p2p_tiebreak_ms: 80,
            ..base
        };
        assert_eq!(compute_adaptive_p2p_head_start_ms(punch_live), 450);
        assert!(compute_adaptive_relay_tiebreak_ms(punch_live) >= 650);

        // (d) Cellular my_lan=[] with saved RFC1918 bookmark must NOT falsely take the 320ms LAN clamp
        let cellular_bookmark = AdaptiveP2pTimingInput {
            has_lan_only_direct: true,
            has_local_lan_nic: false,
            has_any_direct_cands: true,
            lan_head_start_ms: 320,
            wan_ipv4_head_start_ms: 480,
            ..base
        };
        assert_eq!(compute_adaptive_p2p_head_start_ms(cellular_bookmark), 480);
        // Same-LAN or local-NIC LAN keeps the LAN clamp unchanged
        let local_nic_lan = AdaptiveP2pTimingInput {
            has_local_lan_nic: true,
            ..cellular_bookmark
        };
        assert_eq!(compute_adaptive_p2p_head_start_ms(local_nic_lan), 320);

        // (e) Self-hosted relay grants >= 700ms head-start on WAN and >= 350ms / 650ms tie-break
        //     so pre-warmed standby WS doesn't abort direct P2P hole-punching mid-flight.
        let sh_wan = AdaptiveP2pTimingInput {
            is_self_hosted_relay: true,
            wan_ipv4_head_start_ms: 450,
            relay_p2p_tiebreak_ms: 100,
            ..base
        };
        assert!(compute_adaptive_p2p_head_start_ms(sh_wan) >= 700);
        assert!(compute_adaptive_relay_tiebreak_ms(sh_wan) >= 350);
        assert!(
            compute_adaptive_relay_tiebreak_ms(AdaptiveP2pTimingInput {
                punch_ready_arrived: true,
                ..sh_wan
            }) >= 650
        );
        // Same-LAN self-hosted keeps LAN head-start untouched
        assert_eq!(
            compute_adaptive_p2p_head_start_ms(AdaptiveP2pTimingInput {
                is_same_lan: true,
                lan_head_start_ms: 450,
                ..sh_wan
            }),
            450
        );
    }

    #[test]
    fn partition_smart_connect_same_64_ipv6_synthesizes_lan_udp_direct() {
        let my_local = vec!["[2409:8a34:1122:3344::10]:0".to_owned()];
        let peer_lan = vec!["[2409:8a34:1122:3344::20]:17582".to_owned()];
        let part = partition_smart_connect_direct_candidates_with_tun_state(
            &my_local,
            &peer_lan,
            &[],
            kuku_proto::DEFAULT_KRP_PORT,
            PeerLanLocality::SameLan,
            true,
            true,
            true,
            true,
            false,
            false,
        );
        assert!(part.has_same_subnet_v4);
        assert!(
            part.lan_only_direct
                .contains(&"[2409:8a34:1122:3344::20]:17582".to_owned())
        );
        assert!(
            part.lan_only_direct
                .contains(&"udp://[2409:8a34:1122:3344::20]:17582".to_owned()),
            "same-/64 IPv6 LAN candidate must synthesize udp://[v6]:port into lan_only_direct"
        );
    }

    #[test]
    fn format_probe_error_sample_strips_failed_to_connect_prefix_before_cap() {
        let out = format_probe_error_sample(
            "ws://192.168.10.20:17582",
            "failed to connect to ws://192.168.10.20:17582: No route to host (os error 113)",
        );
        assert_eq!(
            out,
            "ws/192.168.10.20:17582: No route to host (os error 113)"
        );

        let out_v6 = format_probe_error_sample(
            "[2409:8a34:1122:3344::20]:17582",
            "failed to connect to [2409:8a34:1122:3344::20]:17582: Network is unreachable (os error 101)",
        );
        assert_eq!(
            out_v6,
            "tcp/[2409:8a34:1122:3344::20]:17582: Network is unreachable (os error 101)"
        );
        assert_eq!(
            format_probe_error_sample(
                "ws://192.168.10.20:17582#frag?secret=xyz",
                "dial failed; password: supersecretvalue",
            ),
            "ws/192.168.10.20:17582: dial failed"
        );
        assert_eq!(
            classify_probe_err_bucket("udp://[2409:8a34::1]:17582"),
            ("udp", "v6")
        );
        assert_eq!(
            classify_probe_err_bucket("192.168.1.5:17582"),
            ("tcp", "v4")
        );
    }

    #[test]
    fn signal_reconnect_delay_for_server_error_backs_off_outdated_clients() {
        let base = Duration::from_millis(1200);
        assert_eq!(
            signal_reconnect_delay_for_server_error("client_verification_required", base),
            Duration::from_secs(60)
        );
        assert_eq!(
            signal_reconnect_delay_for_server_error("CLIENT_VERIFICATION_REQUIRED", base),
            Duration::from_secs(60)
        );
        assert_eq!(
            signal_reconnect_delay_for_server_error("internal_error", base),
            base
        );
    }

    #[test]
    fn signal_connect_backoff_schedule_caps_at_30s() {
        assert_eq!(signal_connect_backoff(0), Duration::from_millis(1200));
        assert_eq!(signal_connect_backoff(1), Duration::from_millis(1200));
        assert_eq!(signal_connect_backoff(2), Duration::from_millis(2400));
        assert_eq!(signal_connect_backoff(3), Duration::from_millis(4800));
        assert_eq!(signal_connect_backoff(4), Duration::from_millis(9600));
        assert_eq!(signal_connect_backoff(5), Duration::from_millis(19200));
        assert_eq!(signal_connect_backoff(6), Duration::from_millis(30000));
        assert_eq!(signal_connect_backoff(50), Duration::from_millis(30000));
    }

    #[test]
    fn virtual_nic_rfc1918_sorts_at_priority_3_after_physical_lan() {
        let mut my_lan_prefixes = HashSet::new();
        my_lan_prefixes.insert([192, 168, 1]);
        let phys_prio = direct_candidate_priority_v4(
            std::net::Ipv4Addr::new(192, 168, 1, 20),
            false,
            false,
            true,
            &my_lan_prefixes,
        );
        let virt_prio = direct_candidate_priority_v4(
            std::net::Ipv4Addr::new(10, 126, 126, 2),
            false,
            true,
            false,
            &my_lan_prefixes,
        );
        let wan_tcp_prio = direct_candidate_priority_v4(
            std::net::Ipv4Addr::new(203, 0, 113, 10),
            false,
            false,
            false,
            &my_lan_prefixes,
        );
        assert_eq!(phys_prio, 0);
        assert_eq!(virt_prio, 3);
        assert!(virt_prio > 1, "virtual NIC must sort after same-/64 IPv6 (1)");
        assert_eq!(wan_tcp_prio, 5);
    }

    #[cfg(feature = "cloud")]
    #[tokio::test]
    async fn check_latest_release_with_channel_sends_sanitized_channel_query() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let recorded_paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let rec_srv = std::sync::Arc::clone(&recorded_paths);
        let srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let rec = std::sync::Arc::clone(&rec_srv);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        let Ok(n) = sock.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_owned();
                    if path.starts_with("/v1/releases/")
                        && let Ok(mut g) = rec.lock()
                    {
                        g.push(path.clone());
                    }
                    let (status, body) = if path.starts_with("/v1/releases/latest") {
                        (
                            "200 OK",
                            format!(
                                r#"{{"version":"9.9.9.999","fileName":"kuku.dmg","fileSizeBytes":1024,"sha256":"","downloadUrl":"http://127.0.0.1:{port}/kuku.dmg","mirrors":[]}}"#
                            ),
                        )
                    } else if path.starts_with("/v1/releases/ota-manifest") {
                        ("404 Not Found", r#"{"error":"not found"}"#.to_owned())
                    } else {
                        ("200 OK", r#"{"items":[]}"#.to_owned())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let client = CloudClient::new(&format!("http://127.0.0.1:{port}"));

        let dev_view = client
            .check_latest_release_with_channel("kuku-remote", "darwin-arm64", "0.1.9.001", "dev")
            .await
            .expect("dev latest check should succeed");
        assert!(dev_view.has_update);
        assert_eq!(dev_view.latest_version, "9.9.9.999");

        let _ = client
            .check_latest_release_with_channel("kuku-remote", "darwin-arm64", "0.1.9.001", "Canary")
            .await
            .expect("canary latest check should succeed");
        let _ = client
            .check_latest_release_with_channel("kuku-remote", "darwin-arm64", "0.1.9.001", "unknown")
            .await
            .expect("unknown channel latest check should succeed");
        let _ = client
            .check_latest_release("kuku-remote", "darwin-arm64", "0.1.9.001")
            .await
            .expect("default latest check should succeed");
        // Smart update fallback (404 on ota-manifest) must preserve channel=dev on /v1/releases/latest.
        let _ = client
            .check_smart_app_update_with_channel(
                "kuku-remote",
                "darwin-arm64",
                "0.1.9.001",
                "0.1.9.001",
                1,
                true,
                "dev",
            )
            .await
            .expect("smart update fallback should succeed");

        let paths = recorded_paths.lock().unwrap().clone();
        assert_eq!(paths.len(), 6, "expected 6 release requests, got: {paths:?}");
        assert!(paths[0].starts_with("/v1/releases/latest?") && paths[0].contains("channel=dev"));
        assert!(paths[1].starts_with("/v1/releases/latest?") && paths[1].contains("channel=dev"));
        assert!(paths[2].starts_with("/v1/releases/latest?") && paths[2].contains("channel=stable"));
        assert!(paths[3].starts_with("/v1/releases/latest?") && paths[3].contains("channel=stable"));
        assert!(
            paths[4].starts_with("/v1/releases/ota-manifest?") && paths[4].contains("channel=dev")
        );
        assert!(paths[5].starts_with("/v1/releases/latest?") && paths[5].contains("channel=dev"));

        srv.abort();
    }

    #[test]
    fn prflx_winning_socket_is_not_dropped_when_already_in_tried() {
        let mut tried: HashSet<String> = HashSet::new();
        let mut spawned_prflx: HashSet<String> = HashSet::new();
        let cand = "udp://203.0.113.10:34780";

        // Simulate un-punched `t=0ms` `wan_direct` probe already inserting the candidate into `tried`.
        assert!(tried.insert(cand.to_owned()));

        // First `prflx` arrival MUST still spawn a probe to claim the stashed punched socket.
        assert!(should_spawn_prflx_probe(&mut tried, &mut spawned_prflx, cand));
        assert!(tried.contains(cand));
        // Duplicate `prflx` notification (`latched_prflx` matching `prflx_rx`) MUST NOT spawn twice.
        assert!(!should_spawn_prflx_probe(&mut tried, &mut spawned_prflx, cand));

        // A brand-new `prflx` port on the same host also spawns once and records into `tried`.
        let cand2 = "udp://203.0.113.10:34781";
        assert!(should_spawn_prflx_probe(&mut tried, &mut spawned_prflx, cand2));
        assert!(tried.contains(cand2));
        assert!(!should_spawn_prflx_probe(&mut tried, &mut spawned_prflx, cand2));
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn signal_fallback_ws_urls_orders_preferred_official_and_deduplicates() {
        let urls = signal_fallback_ws_urls(
            "https://cloud.kukuvm.com",
            Some("https://api.kukuvm.com"),
        );
        assert_eq!(
            urls.first().map(String::as_str),
            Some("wss://api.kukuvm.com/v1/signal"),
            "preferred healthy official origin must be dialed first"
        );
        assert!(urls.iter().any(|u| u == "wss://cloud.kukuvm.com/v1/signal"));
        assert!(urls.iter().any(|u| u == "wss://control-remote.kukuvm.com/v1/signal"));
        let unique: HashSet<&str> = urls.iter().map(String::as_str).collect();
        assert_eq!(unique.len(), urls.len(), "signal fallback URLs must be deduplicated");

        // Custom / self-hosted base URL MUST NOT redirect to an official preferred origin.
        let custom = signal_fallback_ws_urls(
            "http://127.0.0.1:17680/",
            Some("https://api.kukuvm.com"),
        );
        assert_eq!(custom, vec!["ws://127.0.0.1:17680/v1/signal".to_owned()]);
    }

    #[test]
    fn compute_punch_stun_timeout_raises_different_wan_floor_especially_with_tun() {
        // Same-subnet LAN punch keeps fast 100ms cap.
        assert_eq!(
            compute_punch_stun_timeout(
                PeerLanLocality::SameLan,
                true,
                Duration::from_millis(400),
                true,
                false,
            ),
            Duration::from_millis(100)
        );
        // DifferentWan without TUN/direct_only clamps to [260ms, 450ms].
        assert_eq!(
            compute_punch_stun_timeout(
                PeerLanLocality::DifferentWan,
                false,
                Duration::from_millis(140),
                false,
                false,
            ),
            Duration::from_millis(260)
        );
        assert_eq!(
            compute_punch_stun_timeout(
                PeerLanLocality::DifferentWan,
                false,
                Duration::from_millis(360),
                false,
                false,
            ),
            Duration::from_millis(360)
        );
        assert_eq!(
            compute_punch_stun_timeout(
                PeerLanLocality::DifferentWan,
                false,
                Duration::from_millis(900),
                false,
                false,
            ),
            Duration::from_millis(450)
        );
        // DifferentWan with TUN or direct_only guarantees at least 320ms (up to 450ms).
        assert_eq!(
            compute_punch_stun_timeout(
                PeerLanLocality::DifferentWan,
                false,
                Duration::from_millis(260),
                true,
                false,
            ),
            Duration::from_millis(320)
        );
        assert_eq!(
            compute_punch_stun_timeout(
                PeerLanLocality::DifferentWan,
                false,
                Duration::from_millis(200),
                false,
                true,
            ),
            Duration::from_millis(320)
        );
        assert_eq!(
            compute_punch_stun_timeout(
                PeerLanLocality::DifferentWan,
                false,
                Duration::from_millis(800),
                true,
                true,
            ),
            Duration::from_millis(450)
        );
    }

    #[test]
    fn tc_006_transient_v4_missing_recovers_physical_lan_and_ranks_v4_before_v6() {
        // Phase 1: transient IPv6-only window shortens cache TTL so IPv4 DHCP lease recovers fast.
        let v6_only = [std::net::IpAddr::V6("2409:8a34:1:2::a1".parse().unwrap())];
        assert!(
            crate::discovery::local_lan_raw_ips_cache_ttl(&v6_only) <= Duration::from_millis(1500),
            "IPv6-only transient window must use short cache TTL"
        );
        // Phase 2: once physical IPv4 recovers, same-subnet physical IPv4 ranks strictly ahead of
        // IPv6 and Docker `172.17.*` bridges.
        let my_lan = vec![
            "192.168.31.101:0".to_owned(),
            "[2409:8a34:1:2::a1]:0".to_owned(),
        ];
        let peer_cands = vec![
            "[2409:8a34:1:2::b1]:17582".to_owned(),
            "172.17.0.1:17582".to_owned(),
            "192.168.31.102:17582".to_owned(),
        ];
        let part = partition_smart_connect_direct_candidates_with_tun_state(
            &my_lan,
            &peer_cands,
            &[],
            17582,
            PeerLanLocality::SameLan,
            false,
            true,
            true,
            true,
            false,
            false,
        );
        assert_eq!(
            part.initial_direct.first().map(String::as_str),
            Some("192.168.31.102:17582"),
            "same-subnet physical IPv4 must rank first ahead of IPv6 and Docker 172.17.*"
        );
    }

    #[test]
    fn tc_021_campus_l3_cross_subnet_10_0_to_10_1_classifies_same_lan_and_connects_direct() {
        let my_lan = vec!["10.0.12.5:0".to_owned()];
        let peer_lan = vec!["10.1.34.8:17582".to_owned()];
        // Both behind same campus /24 NAT pool -> SameLan even across 10.0 <-> 10.1 VLANs.
        let loc = classify_peer_lan_locality(
            &my_lan,
            &[std::net::Ipv4Addr::new(202, 112, 14, 10)],
            &peer_lan,
            &["202.112.14.22:17582".to_owned()],
        );
        assert_eq!(loc, PeerLanLocality::SameLan);
        let part = partition_smart_connect_direct_candidates_with_tun_state(
            &my_lan,
            &peer_lan,
            &["202.112.14.22:51234".to_owned()],
            17582,
            loc,
            false,
            true,
            true,
            true,
            false,
            false,
        );
        assert_eq!(
            part.initial_direct.first().map(String::as_str),
            Some("10.1.34.8:17582")
        );
    }

    #[test]
    fn tc_028_different_wan_same_192_168_1_collision_never_misclassifies_as_same_lan() {
        let my_lan = vec!["192.168.1.100:0".to_owned()];
        let peer_lan = vec!["192.168.1.101:17582".to_owned()];
        // (a) S12 regression: same-city carrier BRAS `/24` (`203.0.113.10` vs `203.0.113.20`)
        // with identical home `192.168.1.0/24` MUST be DifferentWan (NOT SameLan!).
        let loc_same_24 = classify_peer_lan_locality(
            &my_lan,
            &[std::net::Ipv4Addr::new(203, 0, 113, 10)],
            &peer_lan,
            &["203.0.113.20:17582".to_owned()],
        );
        assert_eq!(
            loc_same_24,
            PeerLanLocality::DifferentWan,
            "same carrier /24 WAN with different /32 IPv4 and generic 192.168.1.x must be DifferentWan"
        );
        // (b) S12: When both WAN IPv4s are absent (cold start / TUN) and primary LAN gateway
        // hashes differ, generic `192.168.1.0/24` overlap MUST downgrade to DifferentWan.
        let loc_diff_gw = classify_peer_lan_locality_with_gw_hashes(
            &my_lan,
            &[],
            &peer_lan,
            &[],
            Some(0x1122_3344),
            Some(0x5566_7788),
        );
        assert_eq!(loc_diff_gw, PeerLanLocality::DifferentWan);
        // Matching gateway hash keeps SameLan.
        let loc_same_gw = classify_peer_lan_locality_with_gw_hashes(
            &my_lan,
            &[],
            &peer_lan,
            &[],
            Some(0x1122_3344),
            Some(0x1122_3344),
        );
        assert_eq!(loc_same_gw, PeerLanLocality::SameLan);
    }

    #[test]
    fn tc_058_signal_primary_502_fails_over_to_mirror_gateway_and_restores_routing() {
        let primary = "https://api.kukuvm.com";
        let mirror = "https://api-cn.kukuvm.com";
        assert_eq!(
            http_base_to_ws_signal(primary),
            "wss://api.kukuvm.com/v1/signal"
        );
        assert_eq!(
            http_base_to_ws_signal(mirror),
            "wss://api-cn.kukuvm.com/v1/signal"
        );
        // Verify backoff progresses cleanly on consecutive 502s without exceeding 30s cap.
        assert_eq!(signal_connect_backoff(1), Duration::from_millis(1200));
        assert_eq!(signal_connect_backoff(2), Duration::from_millis(2400));
        assert!(signal_connect_backoff(10) <= Duration::from_secs(30));
    }

    #[test]
    fn should_retry_self_hosted_standby_pre_e2ee_eof_matches_immediate_stale_waiter_only() {
        let fast = Duration::from_millis(120);
        let at_limit = Duration::from_millis(1500);
        let slow = Duration::from_secs(3);

        // Positive cases: immediate pre-E2EE EOF errors on unpatched relays (< 1.5s)
        assert!(should_retry_self_hosted_standby_pre_e2ee_eof(
            "peer closed connection without sending TLS close_notify",
            fast
        ));
        assert!(should_retry_self_hosted_standby_pre_e2ee_eof(
            "peer closed before E2EE handshake completed",
            fast
        ));
        assert!(should_retry_self_hosted_standby_pre_e2ee_eof(
            "peer closed before E2EE handshake completed (code 1000)",
            fast
        ));
        assert!(should_retry_self_hosted_standby_pre_e2ee_eof(
            "read failed: unexpected EOF",
            fast
        ));
        assert!(should_retry_self_hosted_standby_pre_e2ee_eof(
            "connection closed during E2EE handshake",
            fast
        ));

        // Negative cases: >= 1.5s elapsed, auth/policy errors, timeouts, or 4403 wire rejection
        assert!(!should_retry_self_hosted_standby_pre_e2ee_eof(
            "peer closed before E2EE handshake completed",
            at_limit
        ));
        assert!(!should_retry_self_hosted_standby_pre_e2ee_eof(
            "peer closed connection without sending TLS close_notify",
            slow
        ));
        assert!(!should_retry_self_hosted_standby_pre_e2ee_eof(
            "REMOTE_RPC_TIMED_OUT: waiting for remote host relay handshake timed out",
            fast
        ));
        assert!(!should_retry_self_hosted_standby_pre_e2ee_eof(
            "peer closed before E2EE handshake completed (code 4403: e2ee_full_required_on_relay)",
            fast
        ));
        assert!(!should_retry_self_hosted_standby_pre_e2ee_eof(
            "AUTH_FAILED: invalid security PIN",
            fast
        ));
    }
}
