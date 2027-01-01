//! KRP v1 Client (`KrpRemoteClient`, `docs/08` §5 & §6).
//!
//! Connects to one or multiple `KuKuVM` Mac hosts or `kuku-remote` Android phone agents,
//! maintains a zero-blocking `LatestRemoteFrameStore` for 60–144Hz rendering, dispatches 16-byte
//! binary multitouch frames, and streams `.apk`/`.apks` packages with 256 KiB chunking + SHA-256
//! instant deduplication.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{
    AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, AtomicUsize, Ordering,
};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};

use flate2::read::ZlibDecoder;
use kuku_core::TouchSlotCommand;
use kuku_proto::{
    APK_UPLOAD_CHUNK_BYTES, AudioUplinkHeader, ClipboardFileItem, CursorShapeSync,
    DEFAULT_TERM_WINDOW_BYTES, DEFAULT_TUNNEL_WINDOW_BYTES, EntitlementPolicy, InputAckPacket,
    KrpError, KrpInputPacket, KrpRpcMessage, KrpRpcRequest, MAX_TUNNEL_DATA_CHUNK,
    MicUplinkMode, NavActionCode, OP_AUDIO_FRAME, OP_AUDIO_UPLINK_FRAME, OP_CURSOR_SHAPE_SYNC,
    OP_INPUT_ACK, OP_INPUT_POINTER_MOUSE, OP_QOS_TELEMETRY, OP_TERM_DATA, OP_TUNNEL_ACK,
    OP_TUNNEL_CLOSE, OP_TUNNEL_DATA, OP_VIDEO_FRAME, QosPipelineTelemetry, RemoteAppEntry,
    RemoteFileEntry, RemoteFilesListing, RemoteSystemTelemetry, RemoteTargetSummary,
    RemoteTerminalSummary, StreamQualityPreset, TermAckPacket, TermResizePacket, TermSignalCode,
    TermSignalPacket, TransportPathKind, TunnelAckPacket, TunnelClosePacket,
    VIDEO_ACK_FLAG_FEC_RECOVERED, VIDEO_ACK_FLAG_REQUEST_KEYFRAME, VIDEO_ACK_FLAG_UDP_LOSS_HINT,
    VideoFrameAck, VideoFrameCodec, VideoFrameHeader, decode_term_data, decode_tunnel_data,
    encode_term_data, encode_tunnel_data,
};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncReadExt;
use tokio::sync::{mpsc, oneshot, watch};

use crate::file_transfer::{
    CONTROL_SCHEMA, DownloadDestination, TransferControl, TransferRequest, hash_file,
};
use crate::ws::{
    WsFrame, base64_decode, base64_encode, client_ws_connect_with_caps,
    try_pop_ws_frame_stateful, write_ws_frame,
};

/// Little-Endian magic `"H264"` (`0x34363248`) prefixed to localhost `frame_ws` hardware-decoded
/// H.264 Annex-B packets: `[magic(4B), width(4B), height(4B), seq(4B), flags(4B), annex_b...]`.
pub const LIVE_H264_PACKET_MAGIC: u32 = 0x3436_3248;

/// `Hello.hello_flags` bit (`1 << 2`) indicating the connection was explicitly initiated by a
/// local user click/command on the controller (clears any host-side post-kick reconnect cooldown).
pub const KRP_HELLO_FLAG_USER_INITIATED: u32 = 1 << 2;

/// `Hello.hello_flags` bit (`1 << 3`) indicating the connection was initiated automatically by a
/// background stage/pending reconnect or silent upgrade probe (honors host-side post-kick cooldown).
pub const KRP_HELLO_FLAG_AUTO_RECONNECT: u32 = 1 << 3;

/// `Hello.hello_flags` bit (`1 << 4`) advertising receiver support for large UDP video frames
/// up to `MAX_VIDEO_FRAGS_PER_FRAME` (`2800` frags, ~2.68 MiB for 4K@120fps IDRs) (`#96`).
pub const KRP_HELLO_FLAG_LARGE_UDP_FRAGS: u32 = 1 << 4;

/// Unified remote OS clipboard bundle (UTF-8 text + copied file entries + host sequence counter + copy timestamp).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ClipboardBundle {
    pub kind: String,
    pub text: String,
    pub files: Vec<ClipboardFileItem>,
    pub seq: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_png_base64: Option<String>,
}

/// Active file/folder drag bundle inspected on a controlled desktop host.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActiveFileDragBundle {
    pub active: bool,
    pub files: Vec<ClipboardFileItem>,
    pub seq: u64,
}

fn infer_clipboard_kind(text: &str, files: &[ClipboardFileItem], has_image: bool) -> String {
    if !files.is_empty() && !text.is_empty() {
        "mixed".to_owned()
    } else if !files.is_empty() {
        "files".to_owned()
    } else if !text.is_empty() {
        "text".to_owned()
    } else if has_image {
        "image".to_owned()
    } else {
        "empty".to_owned()
    }
}

/// Payload emitted to the frontend (`"remote-auth-pending"`) when an outbound connection enters
/// simultaneous host top-right manual approval + interactive security code / password entry.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AuthPendingNotice {
    pub attempt_id: String,
    pub host_id: String,
    pub host_name: String,
    pub request_id: String,
    pub timeout_secs: u16,
    pub credential_accepted: bool,
    pub manual_approval_active: bool,
    #[serde(default)]
    pub host_totp_mode: kuku_proto::HostTotpMode,
}

/// Serializes ONLY the encrypted KRP `Hello` frame across parallel candidate dials when an
/// explicit user-typed PIN/password is supplied: TCP/UDP + WebSocket + X25519 E2EE run 100% in
/// parallel (0ms head-of-line stall behind dead/virtual NICs), while a PIN typo sends at most 1
/// `Hello` to the host (`1` brute-force slot instead of `N`).
pub struct ExplicitPinHelloGate {
    sem: tokio::sync::Semaphore,
    fatal_auth_err: Mutex<Option<String>>,
}

impl Default for ExplicitPinHelloGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ExplicitPinHelloGate {
    pub fn new() -> Self {
        Self {
            sem: tokio::sync::Semaphore::new(1),
            fatal_auth_err: Mutex::new(None),
        }
    }

    fn take_fatal_auth_err(&self) -> Option<String> {
        self.fatal_auth_err.lock().ok().and_then(|g| g.clone())
    }

    fn record_fatal_auth_err(&self, err: String) {
        if let Ok(mut g) = self.fatal_auth_err.lock()
            && g.is_none()
        {
            *g = Some(err);
        }
    }
}

tokio::task_local! {
    static SCOPED_CONNECT_ATTEMPT_ID: String;
    static SCOPED_AUTO_RECONNECT_CONNECT: bool;
    static SCOPED_EXPLICIT_PIN_HELLO_GATE: Option<Arc<ExplicitPinHelloGate>>;
    static SCOPED_RELAY_TRANSPORT_OVERRIDE: Option<crate::p2p_config::RelayTransportMode>;
    static SCOPED_DIRECT_IDENTITY_VERIFIED: bool;
}

/// Scopes whether a Direct P2P probe's target IP was already cryptographically/beacon-verified
/// for the intended `host_id` (prevents an unverified colliding LAN IP from poisoning
/// `ExplicitPinHelloGate` on legacy hosts).
pub async fn with_direct_identity_verified<F, T>(verified: bool, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    SCOPED_DIRECT_IDENTITY_VERIFIED.scope(verified, fut).await
}

/// Returns `true` when the current task is scoped inside `with_direct_identity_verified(true, ...)`.
pub fn is_current_connect_identity_verified() -> bool {
    SCOPED_DIRECT_IDENTITY_VERIFIED
        .try_with(|flag| *flag)
        .unwrap_or(false)
}

/// Scopes an optional per-connection [`RelayTransportMode`] override (`auto` vs `tcp_ws_only`).
pub async fn with_relay_transport_override<F, T>(
    mode: Option<crate::p2p_config::RelayTransportMode>,
    fut: F,
) -> T
where
    F: std::future::Future<Output = T>,
{
    SCOPED_RELAY_TRANSPORT_OVERRIDE.scope(mode, fut).await
}

pub fn effective_relay_transport_mode() -> crate::p2p_config::RelayTransportMode {
    SCOPED_RELAY_TRANSPORT_OVERRIDE
        .try_with(|m| *m)
        .ok()
        .flatten()
        .unwrap_or_else(crate::p2p_config::active_relay_transport_mode)
}

/// Scopes an [`ExplicitPinHelloGate`] across parallel candidate probes in `smart_connect_mesh_node`.
pub async fn with_explicit_pin_hello_gate<F, T>(
    gate: Option<Arc<ExplicitPinHelloGate>>,
    fut: F,
) -> T
where
    F: std::future::Future<Output = T>,
{
    SCOPED_EXPLICIT_PIN_HELLO_GATE.scope(gate, fut).await
}

fn current_explicit_pin_hello_gate() -> Option<Arc<ExplicitPinHelloGate>> {
    SCOPED_EXPLICIT_PIN_HELLO_GATE
        .try_with(|g| g.clone())
        .ok()
        .flatten()
}

/// Scopes an explicit `attempt_id` across a multi-path connection race (`smart_connect_mesh_node`, etc.).
pub async fn with_connect_attempt_id<F, T>(attempt_id: String, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    SCOPED_CONNECT_ATTEMPT_ID.scope(attempt_id, fut).await
}

/// Returns the task-local `attempt_id` if scoped, or `None`.
pub fn current_connect_attempt_id() -> Option<String> {
    SCOPED_CONNECT_ATTEMPT_ID
        .try_with(|id| id.clone())
        .ok()
        .filter(|s| !s.trim().is_empty())
}

/// Scopes whether outbound KRP `Hello` handshakes inside `fut` are background auto-reconnect
/// attempts (`true` -> `KRP_HELLO_FLAG_AUTO_RECONNECT`) or explicit user-initiated connects
/// (`false` -> `KRP_HELLO_FLAG_USER_INITIATED`).
pub async fn with_auto_reconnect_connect<F, T>(auto_reconnect: bool, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    SCOPED_AUTO_RECONNECT_CONNECT
        .scope(auto_reconnect, fut)
        .await
}

/// Returns `true` when the current task is scoped inside `with_auto_reconnect_connect(true, ...)`.
pub fn is_current_connect_auto_reconnect() -> bool {
    SCOPED_AUTO_RECONNECT_CONNECT
        .try_with(|flag| *flag)
        .unwrap_or(false)
}

#[allow(clippy::type_complexity)]
static GLOBAL_CONTROLLER_DEVICE_ID: OnceLock<RwLock<Option<String>>> = OnceLock::new();

fn global_controller_device_id_slot() -> &'static RwLock<Option<String>> {
    GLOBAL_CONTROLLER_DEVICE_ID.get_or_init(|| RwLock::new(None))
}

/// Registers the local device ID so outbound KRP `Hello` handshakes carry a stable
/// `client_id` instead of a random UUID when no explicit override is provided.
pub fn init_global_controller_device_id(device_id: &str) {
    let clean = device_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut g) = global_controller_device_id_slot().write() {
        *g = Some(clean.to_owned());
    }
}

/// Returns the registered local controller device ID, if initialized.
pub fn active_controller_device_id() -> Option<String> {
    global_controller_device_id_slot()
        .read()
        .ok()
        .and_then(|g| g.clone())
        .filter(|s| !s.trim().is_empty())
}

#[allow(clippy::type_complexity)]
static AUTH_PENDING_NOTIFIER: OnceLock<
    RwLock<Option<Arc<dyn Fn(AuthPendingNotice) + Send + Sync>>>,
> = OnceLock::new();

/// Registers the global callback invoked whenever a KRP connection enters `AuthPending`.
pub fn set_auth_pending_notifier(cb: Arc<dyn Fn(AuthPendingNotice) + Send + Sync>) {
    let lock = AUTH_PENDING_NOTIFIER.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = lock.write() {
        *g = Some(cb);
    }
}

fn auth_pending_notifier() -> Option<Arc<dyn Fn(AuthPendingNotice) + Send + Sync>> {
    AUTH_PENDING_NOTIFIER
        .get()
        .and_then(|lk| lk.read().ok())
        .and_then(|g| g.clone())
}

enum PendingAuthCmd {
    Submit {
        pin: String,
        totp_code: Option<String>,
        trust_device: Option<bool>,
        reply_tx: oneshot::Sender<Result<(), String>>,
    },
    Cancel,
}

#[derive(Clone)]
struct PendingAuthEntry {
    reg_seq: u64,
    attempt_id: String,
    host_id: String,
    cmd_tx: mpsc::UnboundedSender<PendingAuthCmd>,
}

struct PendingInteractiveAuthRegistry {
    next_seq: u64,
    entries: Vec<PendingAuthEntry>,
}

static PENDING_AUTH_REGISTRY: OnceLock<Mutex<PendingInteractiveAuthRegistry>> = OnceLock::new();

fn pending_auth_registry() -> &'static Mutex<PendingInteractiveAuthRegistry> {
    PENDING_AUTH_REGISTRY.get_or_init(|| {
        Mutex::new(PendingInteractiveAuthRegistry {
            next_seq: 1,
            entries: Vec::new(),
        })
    })
}

struct PendingAuthRegistrationGuard {
    reg_seq: u64,
}

impl Drop for PendingAuthRegistrationGuard {
    fn drop(&mut self) {
        if let Ok(mut reg) = pending_auth_registry().lock() {
            reg.entries.retain(|e| e.reg_seq != self.reg_seq);
        }
    }
}

fn register_pending_interactive_auth(
    attempt_id: String,
    host_id: String,
    cmd_tx: mpsc::UnboundedSender<PendingAuthCmd>,
) -> PendingAuthRegistrationGuard {
    let mut reg = pending_auth_registry()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    reg.entries.retain(|e| !e.cmd_tx.is_closed());
    let seq = reg.next_seq;
    reg.next_seq = reg.next_seq.wrapping_add(1).max(1);
    reg.entries.push(PendingAuthEntry {
        reg_seq: seq,
        attempt_id,
        host_id,
        cmd_tx,
    });
    PendingAuthRegistrationGuard { reg_seq: seq }
}

/// Submits a Security Code (`安全码`) or Custom Password (`连接密码`) onto an active `AuthPending`
/// handshake without tearing down the established E2EE channel or cancelling host manual approval
/// unless verification succeeds.
pub async fn submit_pending_auth(
    attempt_id: Option<&str>,
    host_id: Option<&str>,
    pin: &str,
    trust_device: Option<bool>,
) -> Result<(), String> {
    submit_pending_auth_with_totp(attempt_id, host_id, pin, trust_device, None).await
}

/// Extends [`submit_pending_auth`] with an optional local Authenticator TOTP / recovery code
/// (`docs/32` §4).
pub async fn submit_pending_auth_with_totp(
    attempt_id: Option<&str>,
    host_id: Option<&str>,
    pin: &str,
    trust_device: Option<bool>,
    totp_code: Option<String>,
) -> Result<(), String> {
    let clean_pin = pin.trim().to_owned();
    let clean_totp = totp_code
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if clean_pin.is_empty() && clean_totp.is_none() {
        return Err("请输入安全码、连接密码或本机验证器动态码".into());
    }
    let att_opt = attempt_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    let hid_opt = host_id.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
    Box::pin(async move {
        let target_tx = {
            let mut reg = pending_auth_registry()
                .lock()
                .map_err(|_| "认证状态注册表繁忙".to_owned())?;
            reg.entries.retain(|e| !e.cmd_tx.is_closed());
            let matched = if let Some(ref aid) = att_opt {
                reg.entries.iter().rev().find(|e| &e.attempt_id == aid)
            } else {
                None
            }
            .or_else(|| {
                hid_opt
                    .as_ref()
                    .and_then(|hid| reg.entries.iter().rev().find(|e| &e.host_id == hid))
            })
            .or_else(|| {
                if reg.entries.len() == 1 {
                    reg.entries.last()
                } else {
                    None
                }
            })
            .cloned();
            matched.map(|e| e.cmd_tx)
        };
        let Some(cmd_tx) = target_tx else {
            return Err("当前远控连接验证已结束或超时，请重新发起连接".into());
        };
        let (reply_tx, reply_rx) = oneshot::channel();
        cmd_tx
            .send(PendingAuthCmd::Submit {
                pin: clean_pin,
                totp_code: clean_totp,
                trust_device,
                reply_tx,
            })
            .map_err(|_| "远控连接验证通道已关闭，请重新连接".to_owned())?;
        match tokio::time::timeout(Duration::from_secs(12), reply_rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("远控连接已关闭".into()),
            Err(_) => Err("验证响应超时，请重试".into()),
        }
    })
    .await
}

/// Cancels an active `AuthPending` handshake from the controller side, immediately closing the
/// underlying WebSocket so the controlled host dismisses its top-right approval banner right away.
pub fn cancel_pending_auth(attempt_id: Option<&str>, host_id: Option<&str>) -> bool {
    let att_opt = attempt_id.map(str::trim).filter(|s| !s.is_empty());
    let hid_opt = host_id.map(str::trim).filter(|s| !s.is_empty());
    let Ok(mut reg) = pending_auth_registry().lock() else {
        return false;
    };
    reg.entries.retain(|e| !e.cmd_tx.is_closed());
    let mut cancelled_any = false;
    let total_len = reg.entries.len();
    reg.entries.retain(|e| {
        let should_cancel = if let Some(aid) = att_opt {
            e.attempt_id == aid
        } else if let Some(hid) = hid_opt {
            e.host_id == hid || total_len == 1
        } else {
            true
        };
        if should_cancel {
            let _ = e.cmd_tx.send(PendingAuthCmd::Cancel);
            cancelled_any = true;
            false
        } else {
            true
        }
    });
    cancelled_any
}

fn format_handshake_rpc_error(code: &str, message: &str) -> String {
    let c = code.trim();
    let m = message.trim();
    if c.is_empty() || c == "unauthorized" || m.contains(c) {
        m.to_owned()
    } else {
        format!("{c}: {m}")
    }
}

fn map_connect_error_to_krp_error(err: String) -> KrpError {
    if err.contains("pin_or_token_required")
        || err.contains("invalid_pin_or_token")
        || err.contains("unauthorized")
        || err.contains("manual_rejected")
        || err.contains("rate_limited")
        || err.contains("remote_control_disabled")
        || err.contains("invalid_controller_signature")
    {
        KrpError::Unauthorized(err)
    } else {
        KrpError::Protocol(err)
    }
}

pub(crate) enum KrpProbeStage {
    Ready(Arc<KrpRemoteClient>),
    AuthPending(Box<PendingKrpHandshake>),
}

impl KrpProbeStage {
    pub(crate) fn host_id(&self) -> &str {
        match self {
            KrpProbeStage::Ready(c) => &c.host_id,
            KrpProbeStage::AuthPending(p) => &p.host_id,
        }
    }

    pub(crate) fn handshake_rtt_ms(&self) -> u32 {
        match self {
            KrpProbeStage::Ready(c) => c.handshake_rtt_ms,
            KrpProbeStage::AuthPending(p) => p.handshake_rtt_ms,
        }
    }

    pub(crate) fn is_udp_control_transport(&self) -> bool {
        match self {
            KrpProbeStage::Ready(c) => c.active_addr().starts_with("udp://"),
            KrpProbeStage::AuthPending(p) => {
                p.shared_udp_transport.is_some() || p.endpoint.starts_with("udp://")
            }
        }
    }

    pub(crate) fn set_peer_different_wan(&self, different_wan: bool) {
        match self {
            KrpProbeStage::Ready(c) => c.set_peer_different_wan(different_wan),
            KrpProbeStage::AuthPending(p) => {
                p.peer
                    .peer_different_wan
                    .store(different_wan, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn set_peer_same_wan(&self, same_wan: bool) {
        match self {
            KrpProbeStage::Ready(c) => c.set_peer_same_wan(same_wan),
            KrpProbeStage::AuthPending(p) => {
                p.peer.peer_same_wan.store(same_wan, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn direct_network(&self) -> Option<DirectNetwork> {
        match self {
            KrpProbeStage::Ready(c) => c.direct_network(),
            KrpProbeStage::AuthPending(p) => p
                .peer
                .classify_direct_network(p.via_relay, p.transport_kind),
        }
    }

    pub(crate) fn peer_ip_family(&self) -> &'static str {
        let addr = match self {
            KrpProbeStage::Ready(c) => c.resolved_peer_addr(),
            KrpProbeStage::AuthPending(p) => p.peer.addr,
        };
        match addr.map(|sa| sa.ip().to_canonical()) {
            Some(IpAddr::V4(_)) => "v4",
            Some(IpAddr::V6(_)) => "v6",
            None => "unknown",
        }
    }

    pub(crate) fn is_via_local_tun(&self) -> bool {
        let local_ip = match self {
            KrpProbeStage::Ready(c) => c.active_transport.snapshot().local_ip,
            KrpProbeStage::AuthPending(p) => p.peer.local_ip,
        };
        local_ip.is_some_and(crate::discovery::is_local_tun_interface_ip)
    }

    pub(crate) fn abort(self) {
        match self {
            KrpProbeStage::Ready(c) => c.disconnect(),
            KrpProbeStage::AuthPending(p) => drop(p),
        }
    }

    pub(crate) async fn finish(self) -> Result<Arc<KrpRemoteClient>, String> {
        match self {
            KrpProbeStage::Ready(c) => Ok(c),
            KrpProbeStage::AuthPending(p) => Box::pin(p.await_welcome()).await,
        }
    }
}

struct ConnectedPeer {
    addr: Option<SocketAddr>,
    local_ip: Option<IpAddr>,
    via_proxy: bool,
    peer_different_wan: AtomicBool,
    peer_same_wan: AtomicBool,
}

impl ConnectedPeer {
    fn classify_direct_network(
        &self,
        via_relay: bool,
        transport_kind: TransportPathKind,
    ) -> Option<DirectNetwork> {
        self.classify_direct_network_with(
            via_relay,
            transport_kind,
            crate::discovery::is_local_socket_peer,
            crate::discovery::is_local_tun_interface_ip,
        )
    }

    fn classify_direct_network_with<FLocal, FTun>(
        &self,
        via_relay: bool,
        transport_kind: TransportPathKind,
        is_local_socket_peer: FLocal,
        is_local_tun_interface_ip: FTun,
    ) -> Option<DirectNetwork>
    where
        FLocal: Fn(IpAddr, Option<IpAddr>) -> bool,
        FTun: Fn(IpAddr) -> bool,
    {
        if via_relay || transport_kind != TransportPathKind::DirectP2p || self.via_proxy {
            return None;
        }
        let ip = self.addr?.ip().to_canonical();
        if ip.is_loopback() {
            return Some(DirectNetwork::Lan);
        }
        let is_overlay_mesh = match ip {
            IpAddr::V4(v4) => {
                crate::discovery::is_cgnat_or_sdwan_ipv4(v4)
                    || v4.octets()[0] == 26
                    || (crate::discovery::find_local_virtual_nic_bind_v4(v4).is_some()
                        && crate::discovery::find_local_physical_lan_bind_v4(v4).is_none())
            }
            IpAddr::V6(v6) => {
                let segs = v6.segments();
                segs[0] == 0xfd7a && segs[1] == 0x115c
            }
        };
        if is_overlay_mesh {
            return Some(DirectNetwork::Overlay);
        }
        let is_virtual_other = match ip {
            IpAddr::V4(v4) => {
                let o = v4.octets();
                (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                    || (o[0] == 172
                        && o[1] == 19
                        && crate::discovery::is_any_tun_adapter_active())
            }
            IpAddr::V6(v6) => {
                let segs = v6.segments();
                segs[0] == 0xfc00
                    || (segs[0] == 0xfdfe && segs[1] == 0xdcba)
                    || v6.is_unique_local()
            }
        };
        if is_virtual_other {
            return Some(DirectNetwork::Other);
        }
        let is_public = match ip {
            IpAddr::V4(v4) => crate::ws::is_public_unicast_ipv4(v4),
            IpAddr::V6(v6) => crate::discovery::is_global_unicast_ipv6(v6),
        };
        let peer_different_wan = self.peer_different_wan.load(Ordering::Relaxed);
        if peer_different_wan && !is_public {
            return Some(DirectNetwork::Other);
        }
        if !peer_different_wan && is_local_socket_peer(ip, self.local_ip) {
            return Some(DirectNetwork::Lan);
        }
        // When an Android/desktop VPN TUN intercepts the socket (`local_ip` is the local TUN
        // address instead of `wlan0`/`en0`) while `smart_connect` verified `SameLan` locality and
        // `ip` genuinely sits on our local physical LAN subnet, classify as `DirectNetwork::Lan`
        // rather than false `"跨子网"` (`RoutedLan`). Overlapping remote corporate VPNs keep
        // `peer_same_wan == false` and remain `RoutedLan`/`Other`.
        if !peer_different_wan
            && self.peer_same_wan.load(Ordering::Relaxed)
            && self.local_ip.is_some_and(is_local_tun_interface_ip)
            && is_local_socket_peer(ip, None)
        {
            return Some(DirectNetwork::Lan);
        }
        if is_public {
            return Some(DirectNetwork::Wan);
        }
        let is_genuine_non_virtual_lan = match ip {
            IpAddr::V4(v4) => v4.is_private() || v4.is_link_local(),
            IpAddr::V6(v6) => v6.is_unicast_link_local(),
        };
        if is_genuine_non_virtual_lan {
            Some(DirectNetwork::RoutedLan)
        } else {
            Some(DirectNetwork::Other)
        }
    }
}

pub(crate) struct PendingKrpHandshake {
    attempt_id: String,
    endpoint: String,
    via_relay: bool,
    is_lan_endpoint: bool,
    peer: ConnectedPeer,
    transport_kind: TransportPathKind,
    requested_direct_cipher: kuku_proto::DirectCipherMode,
    shared_udp_transport: Option<Arc<crate::udp_stream::SharedClientUdpTransport>>,
    relay_caps: Option<kuku_proto::RelayTransportCapabilities>,
    reader: tokio::io::ReadHalf<crate::ws::WsStream>,
    writer: tokio::io::WriteHalf<crate::ws::WsStream>,
    rx_buf: Vec<u8>,
    rx_frag: Option<(u8, Vec<u8>)>,
    chunk: Vec<u8>,
    e2ee_tx: Option<crate::e2ee::KrpE2eeHalfCipher>,
    e2ee_rx: Option<crate::e2ee::KrpE2eeHalfCipher>,
    e2ee_tid: Option<[u8; 32]>,
    tid_val: [u8; 32],
    handshake_rtt_ms: u32,
    host_id: String,
    host_name: String,
    request_id: String,
    timeout_secs: u16,
    credential_accepted: bool,
    manual_approval_active: bool,
    host_totp_mode: kuku_proto::HostTotpMode,
}

impl PendingKrpHandshake {
    async fn await_welcome(mut self) -> Result<Arc<KrpRemoteClient>, String> {
        let notifier = auth_pending_notifier();
        if notifier.is_none() && !self.manual_approval_active {
            let _ = write_ws_frame(&mut self.writer, 0x8, &[], true).await;
            return Err("pin_or_token_required: 请输入被控端安全码或连接密码".into());
        }

        let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<PendingAuthCmd>();
        let _reg_guard = register_pending_interactive_auth(
            self.attempt_id.clone(),
            self.host_id.clone(),
            cmd_tx,
        );
        if let Some(cb) = notifier {
            cb(AuthPendingNotice {
                attempt_id: self.attempt_id.clone(),
                host_id: self.host_id.clone(),
                host_name: self.host_name.clone(),
                request_id: self.request_id.clone(),
                timeout_secs: self.timeout_secs.max(1),
                credential_accepted: self.credential_accepted,
                manual_approval_active: self.manual_approval_active,
                host_totp_mode: self.host_totp_mode,
            });
        }

        let wait_secs = u64::from(self.timeout_secs.max(30)).saturating_add(3);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_secs);
        let mut pending_submit_reply: Option<oneshot::Sender<Result<(), String>>> = None;
        let mut last_pin_err: Option<String> = None;

        let welcome_msg = 'wait_welcome: loop {
            while let Some(frame) =
                try_pop_ws_frame_stateful(&mut self.rx_buf, &mut self.rx_frag)
                    .map_err(|e| e.to_string())?
            {
                match frame {
                    WsFrame::Ping(p) => {
                        let _ = write_ws_frame(&mut self.writer, 0xA, &p, true).await;
                    }
                    WsFrame::Close(_) => {
                        let err_msg = last_pin_err
                            .take()
                            .unwrap_or_else(|| "远控连接在等待授权期间已关闭".to_owned());
                        if let Some(tx) = pending_submit_reply.take() {
                            let _ = tx.send(Err(err_msg.clone()));
                        }
                        return Err(err_msg);
                    }
                    WsFrame::Binary(b) if self.e2ee_rx.is_some() => {
                        let (inner_op, plain) = self
                            .e2ee_rx
                            .as_mut()
                            .expect("e2ee_rx present")
                            .open(&b)?;
                        if inner_op == crate::e2ee::E2EE_INNER_TEXT {
                            let t = String::from_utf8(plain).map_err(|e| e.to_string())?;
                            let parsed: KrpRpcMessage =
                                serde_json::from_str(&t).map_err(|e| e.to_string())?;
                            match parsed {
                                w @ KrpRpcMessage::Welcome { .. } => {
                                    if let Some(tx) = pending_submit_reply.take() {
                                        let _ = tx.send(Ok(()));
                                    }
                                    break 'wait_welcome w;
                                }
                                KrpRpcMessage::Error { code, message } => {
                                    let formatted = format_handshake_rpc_error(&code, &message);
                                    if (code == "invalid_pin_or_token"
                                        || code == "host_totp_required")
                                        && let Some(tx) = pending_submit_reply.take()
                                    {
                                        last_pin_err = Some(formatted);
                                        let _ = tx.send(Err(message));
                                        continue;
                                    }
                                    if let Some(tx) = pending_submit_reply.take() {
                                        let _ = tx.send(Err(formatted.clone()));
                                    }
                                    let _ = write_ws_frame(&mut self.writer, 0x8, &[], true).await;
                                    return Err(formatted);
                                }
                                KrpRpcMessage::AuthPending { .. } => {}
                                other => {
                                    let err = format!("unexpected auth message: {other:?}");
                                    if let Some(tx) = pending_submit_reply.take() {
                                        let _ = tx.send(Err(err.clone()));
                                    }
                                    return Err(err);
                                }
                            }
                        }
                    }
                    WsFrame::Text(_) if self.e2ee_rx.is_some() => {
                        let err = "rejected unencrypted text frame on E2EE session".to_owned();
                        if let Some(tx) = pending_submit_reply.take() {
                            let _ = tx.send(Err(err.clone()));
                        }
                        return Err(err);
                    }
                    _ => {}
                }
            }

            tokio::select! {
                biased;
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(PendingAuthCmd::Cancel) => {
                            let _ = write_ws_frame(&mut self.writer, 0x8, &[], true).await;
                            let cancel_err = "connection_cancelled: 已取消远控连接验证".to_owned();
                            if let Some(tx) = pending_submit_reply.take() {
                                let _ = tx.send(Err(cancel_err.clone()));
                            }
                            return Err(cancel_err);
                        }
                        Some(PendingAuthCmd::Submit { mut pin, mut totp_code, trust_device, reply_tx }) => {
                            last_pin_err = None;
                            let binding = crate::e2ee::compute_pin_channel_binding(&self.tid_val, pin.trim());
                            crate::e2ee::zeroize_string(&mut pin);
                            let totp_binding = totp_code
                                .as_deref()
                                .map(|c| crate::e2ee::compute_host_totp_channel_binding(&self.tid_val, c))
                                .filter(|s| !s.is_empty());
                            if let Some(ref mut tc) = totp_code {
                                crate::e2ee::zeroize_string(tc);
                            }
                            let submit_req = KrpRpcRequest::SubmitAuth {
                                pin_channel_binding_hex: binding,
                                trust_this_device: trust_device,
                                totp_channel_binding_hex: totp_binding,
                            };
                            let submit_json = match serde_json::to_string(&submit_req) {
                                Ok(j) => j,
                                Err(e) => {
                                    let _ = reply_tx.send(Err(e.to_string()));
                                    continue;
                                }
                            };
                            let send_res = if let Some(ref mut cipher) = self.e2ee_tx {
                                match cipher.seal(crate::e2ee::E2EE_INNER_TEXT, submit_json.as_bytes()) {
                                    Ok(sealed) => write_ws_frame(&mut self.writer, 0x2, &sealed, true).await,
                                    Err(e) => {
                                        let _ = reply_tx.send(Err(e));
                                        continue;
                                    }
                                }
                            } else {
                                write_ws_frame(&mut self.writer, 0x1, submit_json.as_bytes(), true).await
                            };
                            if let Err(e) = send_res {
                                let msg = format!("发送验证凭据失败: {e}");
                                let _ = reply_tx.send(Err(msg.clone()));
                                return Err(msg);
                            }
                            if let Some(prev_tx) = pending_submit_reply.replace(reply_tx) {
                                let _ = prev_tx.send(Err("已提交新的验证请求".into()));
                            }
                        }
                        None => {}
                    }
                }
                read_res = reader_read_chunk(&mut self.reader, &mut self.chunk) => {
                    match read_res {
                        Ok(0) => {
                            let err = last_pin_err
                                .take()
                                .unwrap_or_else(|| "被控端已关闭验证连接".to_owned());
                            if let Some(tx) = pending_submit_reply.take() {
                                let _ = tx.send(Err(err.clone()));
                            }
                            return Err(err);
                        }
                        Ok(n) => {
                            self.rx_buf.extend_from_slice(&self.chunk[..n]);
                        }
                        Err(e) => {
                            if let Some(tx) = pending_submit_reply.take() {
                                let _ = tx.send(Err(e.clone()));
                            }
                            return Err(e);
                        }
                    }
                }
                _ = tokio::time::sleep_until(deadline) => {
                    let _ = write_ws_frame(&mut self.writer, 0x8, &[], true).await;
                    let timeout_err = "manual_rejected: 等待被控端授权超时（30秒）".to_owned();
                    if let Some(tx) = pending_submit_reply.take() {
                        let _ = tx.send(Err(timeout_err.clone()));
                    }
                    return Err(timeout_err);
                }
            }
        };

        KrpRemoteClient::finalize_connected_session(
            &self.endpoint,
            self.via_relay,
            self.is_lan_endpoint,
            self.peer,
            self.transport_kind,
            self.requested_direct_cipher,
            self.shared_udp_transport,
            self.relay_caps,
            self.reader,
            self.writer,
            self.rx_buf,
            self.rx_frag,
            self.chunk,
            self.e2ee_tx,
            self.e2ee_rx,
            self.e2ee_tid,
            self.tid_val,
            self.handshake_rtt_ms,
            welcome_msg,
        )
    }
}

async fn reader_read_chunk(
    reader: &mut tokio::io::ReadHalf<crate::ws::WsStream>,
    chunk: &mut [u8],
) -> Result<usize, String> {
    reader.read(chunk).await.map_err(|e| e.to_string())
}

#[derive(Debug, Clone)]
pub struct DecodedRemoteFrame {
    pub width: u32,
    pub height: u32,
    pub seq: u32,
    pub rotation_deg: u16,
    pub rgba: Arc<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct EncodedH264Frame {
    pub width: u32,
    pub height: u32,
    pub seq: u32,
    pub rotation_deg: u16,
    pub keyframe: bool,
    pub is_hevc: bool,
    pub is_av1: bool,
    pub is_vp9: bool,
    pub yuv444: bool,
    pub hybrid_prefix: Option<crate::gfx_hybrid::OwnedHybridVideoPrefix>,
    pub annex_b: Arc<Vec<u8>>,
}

#[derive(Debug, Clone)]
pub struct RemoteCapturedSnapshot {
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
    pub frame_seq: u32,
    pub dhash64: Option<u64>,
    pub png_base64: String,
}

/// Grace window (`160ms`, ~3× typical WAN RTT) allowing an earlier P-frame (`expected_seq`)
/// traveling on a sibling striped TCP media lane to finish arriving (even across TCP retransmits)
/// before declaring a genuine sequence gap / requesting an IDR keyframe.
const STRIPED_REORDER_GRACE: Duration = Duration::from_millis(160);
/// Grace window (`35ms`) when `UdpVideoReassembler` actively holds fragments for `expected_seq`
/// so 1-RTT selective NACK/RTX can finish reassembling a multi-packet frame without a PLI burst.
const UDP_MULTIPACKET_REASM_GRACE: Duration = Duration::from_millis(35);
/// Micro-reorder grace (`10ms`) when a single newer UDP P-frame arrived with zero fragments of
/// `expected_seq` in `UdpVideoReassembler` (`0ms` immediate PLI once `hq.len() >= 2`).
const UDP_SINGLE_PKT_DROP_GRACE: Duration = Duration::from_millis(10);

/// Extracts Annex-B NAL unit payloads (stripped of `00 00 01` / `00 00 00 01` start codes and
/// trailing zero padding) for unit-test SPS/PPS/VPS/IDR verification.
#[cfg(test)]
fn split_annex_b_nalus(annex_b: &[u8]) -> Vec<&[u8]> {
    let len = annex_b.len();
    let mut nalus = Vec::new();
    let mut i = 0usize;
    let mut nal_start: Option<usize> = None;

    while i + 2 < len {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            let sc_len = if annex_b[i + 2] == 1 {
                3
            } else if i + 3 < len && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                4
            } else {
                0
            };
            if sc_len > 0 {
                if let Some(s) = nal_start {
                    let mut end = i;
                    while end > s && annex_b[end - 1] == 0 {
                        end -= 1;
                    }
                    if end > s {
                        nalus.push(&annex_b[s..end]);
                    }
                }
                nal_start = Some(i + sc_len);
                i += sc_len;
                continue;
            }
        }
        i += 1;
    }
    if let Some(s) = nal_start {
        let mut end = len;
        while end > s && annex_b[end - 1] == 0 {
            end -= 1;
        }
        if end > s {
            nalus.push(&annex_b[s..end]);
        }
    }
    nalus
}

#[derive(Default)]
struct AnnexBHeaderScan<'a> {
    vps: Option<&'a [u8]>,
    sps: Option<&'a [u8]>,
    pps: Option<&'a [u8]>,
    has_vcl: bool,
    has_key_vcl: bool,
}

#[inline]
fn trim_trailing_annex_b_zeros(slice: &[u8]) -> &[u8] {
    let mut end = slice.len();
    while end > 0 && slice[end - 1] == 0 {
        end -= 1;
    }
    &slice[..end]
}

/// Zero-allocation bounded Annex-B parameter-set & VCL header scanner.
///
/// Scans start codes from index `0` and **stops immediately** upon hitting the first VCL slice
/// header (`1..=5` for H.264, `0..=31` for HEVC) — reading `< 16 bytes` on typical P-frames and
/// `< 96 bytes` on inline-SPS/PPS keyframes instead of scanning 8–500 KB slice payloads byte-by-byte.
/// On non-keyframes with already-cached parameter sets (`!full_prefix_scan`), non-VCL prefix
/// scanning (e.g. large SEI metadata) is bounded to the first `2048` bytes unless an inline
/// `VPS`/`SPS`/`PPS` NAL is opened.
fn scan_annex_b_parameter_sets_bounded(
    annex_b: &[u8],
    is_hevc: bool,
    full_prefix_scan: bool,
) -> AnnexBHeaderScan<'_> {
    const NON_KEYFRAME_SCAN_CAP: usize = 2048;
    let len = annex_b.len();
    let mut max_scan = if full_prefix_scan {
        len
    } else {
        len.min(NON_KEYFRAME_SCAN_CAP)
    };
    let mut out = AnnexBHeaderScan::default();
    let mut i = 0usize;
    // `(nal_payload_start, kind)` where `kind`: 1 = VPS, 2 = SPS, 3 = PPS.
    let mut open_param: Option<(usize, u8)> = None;
    let mut saw_any_start_code = false;

    while i + 2 < max_scan {
        if annex_b[i] == 0 && annex_b[i + 1] == 0 {
            let sc_len = if annex_b[i + 2] == 1 {
                3
            } else if i + 3 < len && annex_b[i + 2] == 0 && annex_b[i + 3] == 1 {
                4
            } else {
                0
            };
            if sc_len > 0 {
                saw_any_start_code = true;
                if let Some((p_start, p_kind)) = open_param.take() {
                    let trimmed = trim_trailing_annex_b_zeros(&annex_b[p_start..i]);
                    if !trimmed.is_empty() {
                        match p_kind {
                            1 => out.vps = Some(trimmed),
                            2 => out.sps = Some(trimmed),
                            3 => out.pps = Some(trimmed),
                            _ => {}
                        }
                    }
                }
                let nal_start = i + sc_len;
                if nal_start >= len {
                    break;
                }
                // Guard back-to-back start codes / leading zero padding (`00 00 01` immediately at `nal_start`).
                if nal_start + 2 < len
                    && annex_b[nal_start] == 0
                    && annex_b[nal_start + 1] == 0
                    && (annex_b[nal_start + 2] == 1
                        || (nal_start + 3 < len
                            && annex_b[nal_start + 2] == 0
                            && annex_b[nal_start + 3] == 1))
                {
                    i = nal_start;
                    continue;
                }
                if is_hevc {
                    if nal_start + 1 < len && (annex_b[nal_start + 1] & 0x07) != 0 {
                        let nal_type = (annex_b[nal_start] >> 1) & 0x3f;
                        match nal_type {
                            32 => {
                                open_param = Some((nal_start, 1));
                                max_scan = len;
                            }
                            33 => {
                                open_param = Some((nal_start, 2));
                                max_scan = len;
                            }
                            34 => {
                                open_param = Some((nal_start, 3));
                                max_scan = len;
                            }
                            16..=21 => {
                                out.has_key_vcl = true;
                                out.has_vcl = true;
                                break;
                            }
                            0..=31 => {
                                out.has_vcl = true;
                                break;
                            }
                            _ => {}
                        }
                    }
                } else {
                    let nal_type = annex_b[nal_start] & 0x1f;
                    match nal_type {
                        7 => {
                            open_param = Some((nal_start, 2));
                            max_scan = len;
                        }
                        8 => {
                            open_param = Some((nal_start, 3));
                            max_scan = len;
                        }
                        5 => {
                            out.has_key_vcl = true;
                            out.has_vcl = true;
                            break;
                        }
                        1..=4 => {
                            out.has_vcl = true;
                            break;
                        }
                        _ => {}
                    }
                }
                i = nal_start + 1;
                continue;
            }
        }
        i += 1;
    }

    if let Some((p_start, p_kind)) = open_param.take() {
        let trimmed = trim_trailing_annex_b_zeros(&annex_b[p_start..len]);
        if !trimmed.is_empty() {
            match p_kind {
                1 => out.vps = Some(trimmed),
                2 => out.sps = Some(trimmed),
                3 => out.pps = Some(trimmed),
                _ => {}
            }
        }
    } else if !out.has_vcl && max_scan < len && saw_any_start_code {
        out.has_vcl = true;
    }

    out
}

const MAX_NON_DESTRUCTIVE_H264_RING: usize = 96;

/// Shared lock-free-seq latest frame buffer consumed by UI canvas or `RemotePhoneVmControl`.
///
/// Supports both decoded RGBA frames (single latest slot) and non-destructive ordered H.264/HEVC
/// Annex-B access units (retaining from the latest IDR keyframe up to a bounded ring cap with
/// cached `SPS/PPS`/`VPS` parameter sets so reconnecting or multi-window `frame_ws` viewers never
/// steal P-frames from each other or feed orphan P-frames to `WebCodecs`).
pub struct LatestRemoteFrameStore {
    inner: RwLock<Option<DecodedRemoteFrame>>,
    h264_queue: Mutex<VecDeque<(EncodedH264Frame, Instant)>>,
    #[allow(clippy::type_complexity)]
    cached_h264_params: Mutex<(Option<Vec<u8>>, Option<Vec<u8>>)>,
    #[allow(clippy::type_complexity)]
    cached_hevc_params: Mutex<(Option<Vec<u8>>, Option<Vec<u8>>, Option<Vec<u8>>)>,
    has_cached_h264_params: AtomicBool,
    has_cached_hevc_params: AtomicBool,
    h264_stream_active: AtomicBool,
    ever_received_decodable_frame: AtomicBool,
    stream_epoch: AtomicU64,
    last_delivered_h264_seq: AtomicU32,
    last_h264_keyframe_seq: AtomicU32,
    last_contiguous_tile_seq: AtomicU32,
    striped_tcp_mode: AtomicBool,
    reasm_oldest_inflight_seq: AtomicU32,
    live_rtt_ms: AtomicU32,
    last_pli_gap: Mutex<Option<(u32, Instant)>>,
    last_arrival_ms: AtomicU64,
    recent_intervals_ms: Mutex<VecDeque<u64>>,
    tile_packets: Mutex<VecDeque<(u32, Arc<Vec<u8>>)>>,
    tile_packets_evicted: AtomicBool,
    next_tile_seq: AtomicU32,
    published_tile_seq: AtomicU32,
    seq_tx: tokio::sync::watch::Sender<u32>,
}

impl Default for LatestRemoteFrameStore {
    fn default() -> Self {
        let (seq_tx, _) = tokio::sync::watch::channel(0u32);
        Self {
            inner: RwLock::new(None),
            h264_queue: Mutex::new(VecDeque::with_capacity(MAX_NON_DESTRUCTIVE_H264_RING)),
            cached_h264_params: Mutex::new((None, None)),
            cached_hevc_params: Mutex::new((None, None, None)),
            has_cached_h264_params: AtomicBool::new(false),
            has_cached_hevc_params: AtomicBool::new(false),
            h264_stream_active: AtomicBool::new(false),
            ever_received_decodable_frame: AtomicBool::new(false),
            stream_epoch: AtomicU64::new(0),
            last_delivered_h264_seq: AtomicU32::new(0),
            last_h264_keyframe_seq: AtomicU32::new(0),
            last_contiguous_tile_seq: AtomicU32::new(0),
            striped_tcp_mode: AtomicBool::new(false),
            reasm_oldest_inflight_seq: AtomicU32::new(0),
            live_rtt_ms: AtomicU32::new(0),
            last_pli_gap: Mutex::new(None),
            last_arrival_ms: AtomicU64::new(0),
            recent_intervals_ms: Mutex::new(VecDeque::with_capacity(32)),
            tile_packets: Mutex::new(VecDeque::new()),
            tile_packets_evicted: AtomicBool::new(false),
            next_tile_seq: AtomicU32::new(1),
            published_tile_seq: AtomicU32::new(0),
            seq_tx,
        }
    }
}

impl LatestRemoteFrameStore {
    fn record_arrival_now(&self) {
        let now_ms = crate::cloud::now_epoch_ms();
        let prev_ms = self.last_arrival_ms.swap(now_ms, Ordering::Relaxed);
        if prev_ms > 0 && now_ms > prev_ms {
            let dt = now_ms - prev_ms;
            if dt <= 10_000
                && let Ok(mut q) = self.recent_intervals_ms.lock() {
                    if q.len() >= 32 {
                        q.pop_front();
                    }
                    q.push_back(dt);
                }
        }
    }

    /// Resets the live stream frame arrival timestamp (called on `unsubscribe_stream()` so
    /// zero-video on-demand MCP snapshots never suffer stale-stream `FRAME_STALE` deadlocks).
    pub fn reset_arrival(&self) {
        self.last_arrival_ms.store(0, Ordering::Relaxed);
        if let Ok(mut q) = self.recent_intervals_ms.lock() {
            q.clear();
        }
    }

    /// Returns `(current_frame_age_ms, p95_inter_frame_interval_ms)` when at least one video frame
    /// has arrived on this stream (`docs/11` §8.1.4 adaptive `FRAME_STALE` gate).
    pub fn frame_age_and_p95_interval_ms(&self) -> Option<(u64, u64)> {
        let last_ms = self.last_arrival_ms.load(Ordering::Relaxed);
        if last_ms == 0 {
            return None;
        }
        let age_ms = crate::cloud::now_epoch_ms().saturating_sub(last_ms);
        let p95 = self
            .recent_intervals_ms
            .lock()
            .ok()
            .and_then(|q| {
                if q.is_empty() {
                    None
                } else {
                    let mut sorted: Vec<u64> = q.iter().copied().collect();
                    sorted.sort_unstable();
                    let idx = ((sorted.len() * 95) / 100).min(sorted.len() - 1);
                    Some(sorted[idx])
                }
            })
            .unwrap_or(33);
        Some((age_ms, p95))
    }

    pub fn subscribe_seq(&self) -> tokio::sync::watch::Receiver<u32> {
        self.seq_tx.subscribe()
    }

    pub fn store(&self, frame: DecodedRemoteFrame) {
        self.record_arrival_now();
        self.ever_received_decodable_frame
            .store(true, Ordering::Relaxed);
        self.h264_stream_active.store(false, Ordering::Relaxed);
        if let Ok(mut hq) = self.h264_queue.lock() {
            hq.clear();
        }
        self.last_delivered_h264_seq.store(0, Ordering::Relaxed);
        self.last_h264_keyframe_seq.store(0, Ordering::Relaxed);
        self.last_contiguous_tile_seq.store(0, Ordering::Relaxed);
        self.reasm_oldest_inflight_seq.store(0, Ordering::Relaxed);
        if let Ok(mut g) = self.last_pli_gap.lock() {
            *g = None;
        }
        if let Ok(mut g) = self.inner.write() {
            *g = Some(frame);
        }
        self.seq_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    pub fn set_striped_tcp_mode(&self, enabled: bool) {
        self.striped_tcp_mode.store(enabled, Ordering::Relaxed);
    }

    pub fn is_striped_tcp_mode(&self) -> bool {
        self.striped_tcp_mode.load(Ordering::Relaxed)
    }

    pub fn set_reasm_oldest_inflight_seq(&self, seq: u32) {
        self.reasm_oldest_inflight_seq.store(seq, Ordering::Relaxed);
    }

    pub fn set_live_rtt_ms(&self, rtt_ms: u32) {
        self.live_rtt_ms.store(rtt_ms, Ordering::Relaxed);
    }

    /// RTT-aware multi-packet UDP reassembly grace (`fb_94ee07d0`): preserves 35ms on LAN
    /// (`rtt < 25ms`), while scaling to `3*RTT + 40ms` (`160..=480ms`) on WAN/5G so 1-2 RTT
    /// selective NACK/RTX finishes before `frame_ws` triggers a PLI keyframe burst.
    #[inline]
    pub fn effective_udp_multipacket_reasm_grace_ms(rtt_ms: u32) -> u64 {
        if rtt_ms < 25 {
            UDP_MULTIPACKET_REASM_GRACE.as_millis() as u64
        } else {
            u64::from(rtt_ms).saturating_mul(3).saturating_add(40).clamp(160, 480)
        }
    }

    /// RTT-aware single-packet gap grace (`fb_94ee07d0`): preserves 10ms on LAN (`rtt < 25ms`),
    /// while scaling to `2*RTT + 25ms` (`100..=320ms`) on WAN/5G so 1-RTT NACK/RTX can recover a
    /// dropped P-frame without firing an immediate PLI after 2 frames (`~33ms` @ 60fps).
    #[inline]
    pub fn effective_udp_single_pkt_drop_grace_ms(rtt_ms: u32) -> u64 {
        if rtt_ms < 25 {
            UDP_SINGLE_PKT_DROP_GRACE.as_millis() as u64
        } else {
            u64::from(rtt_ms).saturating_mul(2).saturating_add(25).clamp(100, 320)
        }
    }

    /// RTT-aware `frame_ws` gap PLI rate limit (`fb_94ee07d0`): preserves 180ms on LAN, while
    /// scaling to `6*RTT` (`450..=1200ms`) on WAN/5G to prevent giant IDR storms.
    #[inline]
    pub fn effective_pli_rate_limit_ms(rtt_ms: u32) -> u64 {
        if rtt_ms < 25 {
            180
        } else {
            u64::from(rtt_ms).saturating_mul(6).clamp(450, 1_200)
        }
    }

    pub fn last_delivered_h264_seq(&self) -> u32 {
        self.last_delivered_h264_seq.load(Ordering::Relaxed)
    }

    pub fn last_h264_keyframe_seq(&self) -> u32 {
        self.last_h264_keyframe_seq.load(Ordering::Relaxed)
    }

    fn normalize_and_cache_parameter_sets(&self, frame: &mut EncodedH264Frame) -> bool {
        if frame.is_av1 || frame.is_vp9 {
            return !frame.annex_b.is_empty();
        }
        if frame.yuv444 {
            let Some((main_annex_b, aux_annex_b)) =
                crate::h264_vt::parse_dual_yuv444_packet(&frame.annex_b)
            else {
                return false;
            };
            let main_scan =
                scan_annex_b_parameter_sets_bounded(main_annex_b, false, true);
            let aux_scan =
                scan_annex_b_parameter_sets_bounded(aux_annex_b, false, true);
            if !main_scan.has_vcl || !aux_scan.has_vcl {
                return false;
            }
            if main_scan.has_key_vcl && aux_scan.has_key_vcl {
                frame.keyframe = true;
            }
            return true;
        }
        if frame.is_hevc {
            let full_prefix_scan =
                frame.keyframe || !self.has_cached_hevc_params.load(Ordering::Relaxed);
            let scan =
                scan_annex_b_parameter_sets_bounded(&frame.annex_b, true, full_prefix_scan);
            if scan.has_key_vcl {
                frame.keyframe = true;
            }
            let has_new_params =
                scan.vps.is_some() || scan.sps.is_some() || scan.pps.is_some();
            let need_cached_inject = frame.keyframe
                && (scan.vps.is_none() || scan.sps.is_none() || scan.pps.is_none());
            let cached_triple = if has_new_params || need_cached_inject {
                if let Ok(mut g) = self.cached_hevc_params.lock() {
                    if let Some(v) = scan.vps {
                        g.0 = Some(v.to_vec());
                    }
                    if let Some(s) = scan.sps {
                        g.1 = Some(s.to_vec());
                    }
                    if let Some(p) = scan.pps {
                        g.2 = Some(p.to_vec());
                    }
                    if g.0.is_some() && g.1.is_some() && g.2.is_some() {
                        self.has_cached_hevc_params.store(true, Ordering::Relaxed);
                    }
                    if need_cached_inject {
                        (g.0.clone(), g.1.clone(), g.2.clone())
                    } else {
                        (None, None, None)
                    }
                } else {
                    (None, None, None)
                }
            } else {
                (None, None, None)
            };
            if !scan.has_vcl {
                return false;
            }
            if need_cached_inject
                && let (Some(vps), Some(sps), Some(pps)) = cached_triple
            {
                let mut merged = Vec::with_capacity(
                    12 + vps.len() + sps.len() + pps.len() + frame.annex_b.len(),
                );
                if scan.vps.is_none() {
                    merged.extend_from_slice(&[0, 0, 0, 1]);
                    merged.extend_from_slice(&vps);
                }
                if scan.sps.is_none() {
                    merged.extend_from_slice(&[0, 0, 0, 1]);
                    merged.extend_from_slice(&sps);
                }
                if scan.pps.is_none() {
                    merged.extend_from_slice(&[0, 0, 0, 1]);
                    merged.extend_from_slice(&pps);
                }
                if !frame.annex_b.starts_with(&[0, 0, 1])
                    && !frame.annex_b.starts_with(&[0, 0, 0, 1])
                {
                    merged.extend_from_slice(&[0, 0, 0, 1]);
                }
                merged.extend_from_slice(&frame.annex_b);
                frame.annex_b = Arc::new(merged);
            }
            true
        } else {
            let full_prefix_scan =
                frame.keyframe || !self.has_cached_h264_params.load(Ordering::Relaxed);
            let scan =
                scan_annex_b_parameter_sets_bounded(&frame.annex_b, false, full_prefix_scan);
            if scan.has_key_vcl {
                frame.keyframe = true;
            }
            let has_new_params = scan.sps.is_some() || scan.pps.is_some();
            let need_cached_inject =
                frame.keyframe && (scan.sps.is_none() || scan.pps.is_none());
            let cached_pair = if has_new_params || need_cached_inject {
                if let Ok(mut g) = self.cached_h264_params.lock() {
                    if let Some(s) = scan.sps {
                        g.0 = Some(s.to_vec());
                    }
                    if let Some(p) = scan.pps {
                        g.1 = Some(p.to_vec());
                    }
                    if g.0.is_some() && g.1.is_some() {
                        self.has_cached_h264_params.store(true, Ordering::Relaxed);
                    }
                    if need_cached_inject {
                        (g.0.clone(), g.1.clone())
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                }
            } else {
                (None, None)
            };
            if !scan.has_vcl {
                // Parameter-set-only access unit: cached above for injection into the next IDR slice.
                return false;
            }
            if need_cached_inject
                && let (Some(sps), Some(pps)) = cached_pair
            {
                let mut merged =
                    Vec::with_capacity(8 + sps.len() + pps.len() + frame.annex_b.len());
                if scan.sps.is_none() {
                    merged.extend_from_slice(&[0, 0, 0, 1]);
                    merged.extend_from_slice(&sps);
                }
                if scan.pps.is_none() {
                    merged.extend_from_slice(&[0, 0, 0, 1]);
                    merged.extend_from_slice(&pps);
                }
                if !frame.annex_b.starts_with(&[0, 0, 1])
                    && !frame.annex_b.starts_with(&[0, 0, 0, 1])
                {
                    merged.extend_from_slice(&[0, 0, 0, 1]);
                }
                merged.extend_from_slice(&frame.annex_b);
                frame.annex_b = Arc::new(merged);
            }
            true
        }
    }

    pub fn store_h264(&self, mut frame: EncodedH264Frame) -> bool {
        self.record_arrival_now();
        self.h264_stream_active.store(true, Ordering::Relaxed);
        if !self.normalize_and_cache_parameter_sets(&mut frame) {
            return false;
        }
        let is_keyframe = frame.keyframe;
        if is_keyframe {
            self.ever_received_decodable_frame
                .store(true, Ordering::Relaxed);
            self.last_h264_keyframe_seq
                .store(frame.seq, Ordering::Relaxed);
        }
        let now = Instant::now();
        let mut restarted_epoch = false;
        if let Ok(mut hq) = self.h264_queue.lock() {
            if is_keyframe {
                // Drop stale GOPs strictly older than this IDR keyframe while preserving only
                // same-epoch follow-up P-frames (`kf_seq < seq <= kf_seq + 32`) that arrived 1–3ms
                // earlier on a parallel lane. Never retain stale higher-numbered frames from a
                // previous host sequence epoch (`existing.seq > kf_seq + 32`), which would poison
                // `rposition(|(f, _)| f.keyframe)` and drop subsequent P-frames `2, 3, ...`!
                let kf_seq = frame.seq;
                if hq
                    .iter()
                    .any(|(existing, _)| existing.seq > kf_seq.saturating_add(32))
                {
                    hq.clear();
                    restarted_epoch = true;
                } else {
                    hq.retain(|(existing, _)| {
                        existing.seq > kf_seq
                            && existing.seq <= kf_seq.saturating_add(32)
                            && !existing.keyframe
                    });
                }
            } else if let Some(newest_kf_seq) =
                hq.iter().rev().find(|(f, _)| f.keyframe).map(|(f, _)| f.seq)
                && frame.seq < newest_kf_seq
            {
                return false;
            }
            if hq.iter().any(|(existing, _)| existing.seq == frame.seq) {
                return false;
            }
            if hq.len() >= MAX_NON_DESTRUCTIVE_H264_RING {
                hq.pop_front();
            }
            let insert_pos = hq
                .iter()
                .position(|(existing, _)| existing.seq > frame.seq)
                .unwrap_or(hq.len());
            hq.insert(insert_pos, (frame, now));
        }
        if restarted_epoch {
            self.last_delivered_h264_seq.store(0, Ordering::Relaxed);
            self.last_contiguous_tile_seq.store(0, Ordering::Relaxed);
            if let Ok(mut tq) = self.tile_packets.lock() {
                tq.clear();
            }
            self.tile_packets_evicted.store(false, Ordering::Release);
            self.published_tile_seq.store(0, Ordering::Release);
            self.next_tile_seq.store(1, Ordering::Relaxed);
            self.stream_epoch.fetch_add(1, Ordering::Relaxed);
        }
        if is_keyframe && let Ok(mut g) = self.last_pli_gap.lock() {
            *g = None;
        }
        self.seq_tx.send_modify(|v| *v = v.wrapping_add(1));
        true
    }

    pub fn has_h264_frames(&self) -> bool {
        if self.h264_stream_active.load(Ordering::Relaxed)
            || self.last_delivered_h264_seq.load(Ordering::Relaxed) > 0
        {
            return true;
        }
        self.h264_queue.lock().map(|g| !g.is_empty()).unwrap_or(false)
    }

    pub fn ever_received_decodable_frame(&self) -> bool {
        self.ever_received_decodable_frame.load(Ordering::Relaxed)
    }

    pub fn clear_h264(&self) {
        self.prepare_for_resubscribe(false);
        if let Ok(mut g) = self.inner.write() {
            *g = None;
        }
        if let Ok(mut hq) = self.h264_queue.lock() {
            hq.shrink_to(8);
        }
        if let Ok(mut tq) = self.tile_packets.lock() {
            tq.shrink_to(8);
        }
    }

    /// Monotonically increasing stream subscription / sequence epoch counter.
    /// Incremented on every `prepare_for_resubscribe` / `clear_h264` and whenever an incoming
    /// IDR keyframe restarts the sequence space, allowing `frame_ws` and `UdpVideoReassembler`
    /// to reset their local sequence watermarks atomically with zero race windows.
    pub fn stream_epoch(&self) -> u64 {
        self.stream_epoch.load(Ordering::Relaxed)
    }

    /// Resets transient GOP queue state for a new `SubscribeStream` while preserving cached
    /// `SPS/PPS`/`VPS` parameter sets so immediate re-entry decodes on the very first IDR.
    pub fn prepare_for_resubscribe(&self, expects_h264_or_hevc: bool) {
        self.stream_epoch.fetch_add(1, Ordering::Relaxed);
        self.h264_stream_active
            .store(expects_h264_or_hevc, Ordering::Relaxed);
        if let Ok(mut hq) = self.h264_queue.lock() {
            hq.clear();
        }
        if expects_h264_or_hevc
            && let Ok(mut g) = self.inner.write()
        {
            *g = None;
        }
        self.last_delivered_h264_seq.store(0, Ordering::Relaxed);
        self.last_h264_keyframe_seq.store(0, Ordering::Relaxed);
        self.last_contiguous_tile_seq.store(0, Ordering::Relaxed);
        self.reasm_oldest_inflight_seq.store(0, Ordering::Relaxed);
        if let Ok(mut g) = self.last_pli_gap.lock() {
            *g = None;
        }
        if let Ok(mut tq) = self.tile_packets.lock() {
            tq.clear();
        }
        self.tile_packets_evicted.store(false, Ordering::Release);
        self.published_tile_seq.store(0, Ordering::Release);
        self.next_tile_seq.store(1, Ordering::Relaxed);
        self.seq_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Pushes a KuKu-GFX v1 `OP_EXT_ENVELOPE` payload into the bounded non-destructive ring
    /// framed with [`crate::gfx_hybrid::LIVE_TILE_PATCH_MAGIC`].
    pub fn push_live_tile_ext_packet(&self, ext_id: u16, payload: &[u8]) {
        if (ext_id == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V1
            || ext_id == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2)
            && payload.len() >= 6
        {
            let ref_seq = u32::from_le_bytes([payload[2], payload[3], payload[4], payload[5]]);
            if ref_seq > 0 {
                let base = self
                    .last_contiguous_tile_seq
                    .load(Ordering::Relaxed)
                    .max(self.last_delivered_h264_seq.load(Ordering::Relaxed));
                if base == 0 || ref_seq == base.wrapping_add(1) {
                    self.last_contiguous_tile_seq
                        .store(ref_seq, Ordering::Relaxed);
                }
            }
        }
        let mut buf = Vec::with_capacity(8 + payload.len());
        buf.extend_from_slice(&crate::gfx_hybrid::LIVE_TILE_PATCH_MAGIC.to_le_bytes());
        buf.extend_from_slice(&ext_id.to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(payload);
        let pkt = Arc::new(buf);
        if let Ok(mut tq) = self.tile_packets.lock() {
            let seq = self.next_tile_seq.fetch_add(1, Ordering::Relaxed);
            if tq.len() >= 512 {
                tq.pop_front();
                self.tile_packets_evicted.store(true, Ordering::Release);
            }
            tq.push_back((seq, pkt));
            self.published_tile_seq.store(seq, Ordering::Release);
        }
        self.seq_tx.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Drains queued `LIVE_TILE_PATCH_MAGIC` packets strictly newer than `last_tile_seq` (wrap-safe),
    /// returning `(seq, packet)` pairs alongside `ring_gap_detected` when older entries were evicted.
    #[allow(clippy::type_complexity)]
    pub fn drain_tile_packets_with_seq(
        &self,
        last_tile_seq: u32,
    ) -> (Vec<(u32, Arc<Vec<u8>>)>, bool) {
        if self.published_tile_seq.load(Ordering::Acquire) == last_tile_seq {
            return (Vec::new(), false);
        }
        let Ok(tq) = self.tile_packets.lock() else {
            return (Vec::new(), false);
        };
        let evicted_since_clear = self.tile_packets_evicted.load(Ordering::Acquire);
        let gap = (last_tile_seq == 0 && evicted_since_clear)
            || (last_tile_seq != 0
                && tq
                    .front()
                    .is_some_and(|(oldest, _)| (*oldest).wrapping_sub(last_tile_seq) as i32 > 1));
        let mut out = Vec::new();
        for (seq, pkt) in tq.iter() {
            if (*seq).wrapping_sub(last_tile_seq) as i32 > 0 {
                out.push((*seq, Arc::clone(pkt)));
            }
        }
        (out, gap)
    }

    /// Drains queued `LIVE_TILE_PATCH_MAGIC` packets strictly newer than `last_tile_seq` (wrap-safe).
    pub fn drain_tile_packets(&self, last_tile_seq: u32) -> (u32, Vec<Arc<Vec<u8>>>) {
        let (pairs, _) = self.drain_tile_packets_with_seq(last_tile_seq);
        let newest = pairs.last().map(|(s, _)| *s).unwrap_or(last_tile_seq);
        let pkts = pairs.into_iter().map(|(_, p)| p).collect();
        (newest, pkts)
    }

    fn is_slice_contiguous(hq: &VecDeque<(EncodedH264Frame, Instant)>, start_idx: usize) -> bool {
        hq.iter()
            .skip(start_idx)
            .zip(hq.iter().skip(start_idx + 1))
            .all(|((a, _), (b, _))| b.seq == a.seq.wrapping_add(1))
    }

    /// Returns `true` when a newly connected `frame_ws` viewer (`last_seq == 0`) needs the host
    /// to emit a fresh IDR keyframe (either no keyframe is retained in the ring, intermediate
    /// P-frames are missing, or the retained GOP is more than 16 frames old).
    pub fn needs_bootstrap_keyframe(&self) -> bool {
        let Ok(hq) = self.h264_queue.lock() else {
            return true;
        };
        let Some(kf_idx) = hq.iter().rposition(|(f, _)| f.keyframe) else {
            return true;
        };
        if !Self::is_slice_contiguous(&hq, kf_idx) {
            return true;
        }
        let gop_tail_len = hq.len().saturating_sub(kf_idx);
        gop_tail_len > 16
    }

    /// Returns `true` when `encode_next_h264_packet(last_seq)` can immediately emit the next frame
    /// without waiting on network arrival (used by `frame_ws` to drain multi-burst GOPs in `<2ms`).
    pub fn has_ready_h264_after(&self, last_seq: u32) -> bool {
        let Ok(hq) = self.h264_queue.lock() else {
            return false;
        };
        if hq.is_empty() {
            return false;
        }
        let eff_last_seq = if last_seq > 0
            && hq
                .back()
                .is_some_and(|(tail, _)| tail.seq < last_seq && last_seq.saturating_sub(tail.seq) > 64)
        {
            0
        } else {
            last_seq
        };
        if eff_last_seq == 0 {
            hq.iter().any(|(f, _)| f.keyframe)
        } else {
            let expected = eff_last_seq.wrapping_add(1);
            hq.iter()
                .any(|(f, _)| (f.seq > eff_last_seq && f.keyframe) || f.seq == expected)
        }
    }

    /// Returns `true` when `last_seq > 0` and an out-of-order future frame (`seq > last_seq + 1`)
    /// is currently held in `h264_queue` awaiting the reorder/reassembly grace timer.
    pub fn has_pending_h264_gap_after(&self, last_seq: u32) -> bool {
        if last_seq == 0 {
            return false;
        }
        let Ok(hq) = self.h264_queue.lock() else {
            return false;
        };
        if hq.is_empty() {
            return false;
        }
        let expected = last_seq.wrapping_add(1);
        hq.back().is_some_and(|(tail, _)| tail.seq > last_seq)
            && !hq
                .iter()
                .any(|(f, _)| (f.seq > last_seq && f.keyframe) || f.seq == expected)
    }

    /// Returns `true` once the store holds either a contiguous IDR-anchored H.264/HEVC GOP
    /// (`has_ready_h264_after(0)`), has already delivered at least one decodable H.264/HEVC/AV1/VP9
    /// frame in the current stream epoch (`last_delivered_h264_seq > 0`, surviving ring eviction of
    /// the initial IDR after `MAX_NON_DESTRUCTIVE_H264_RING` P-frames), or holds a decoded RGBA
    /// frame, ensuring zero-drop client cutover and continuous progress tracking.
    pub fn has_decodable_initial_frame(&self) -> bool {
        self.has_ready_h264_after(0)
            || self.last_delivered_h264_seq.load(Ordering::Relaxed) > 0
            || self.inner.read().ok().is_some_and(|g| g.is_some())
    }

    fn check_pli_rate_limit(&self, gap_marker: u32) -> bool {
        let min_pli_ms = Self::effective_pli_rate_limit_ms(self.live_rtt_ms.load(Ordering::Relaxed));
        if let Ok(mut guard) = self.last_pli_gap.lock() {
            let due = match *guard {
                Some((prev_seq, prev_at)) => {
                    prev_seq != gap_marker || prev_at.elapsed() >= Duration::from_millis(min_pli_ms)
                }
                None => true,
            };
            if due {
                *guard = Some((gap_marker, Instant::now()));
            }
            due
        } else {
            false
        }
    }

    fn select_next_h264_frame(&self, last_seq: u32) -> (Option<EncodedH264Frame>, u32, bool) {
        let Ok(hq) = self.h264_queue.lock() else {
            return (None, last_seq, false);
        };
        let eff_last_seq = if last_seq > 0
            && hq
                .back()
                .is_some_and(|(tail, _)| tail.seq < last_seq && last_seq.saturating_sub(tail.seq) > 64)
        {
            0
        } else {
            last_seq
        };
        if eff_last_seq == 0 {
            if hq.is_empty() {
                let needs_kf = self.last_delivered_h264_seq.load(Ordering::Relaxed) > 0
                    && self.check_pli_rate_limit(0);
                return (None, 0, needs_kf);
            }
            let valid_kf_idx = hq.iter().rposition(|(f, _)| f.keyframe);
            let Some(idx) = valid_kf_idx else {
                // Never feed an orphan P-frame or gapped GOP to a fresh WebCodecs VideoDecoder!
                let should_pli = self.check_pli_rate_limit(0);
                return (None, 0, should_pli);
            };
            let f = hq[idx].0.clone();
            let delivered_seq = f.seq;
            drop(hq);
            self.last_delivered_h264_seq
                .fetch_max(delivered_seq, Ordering::Relaxed);
            self.last_contiguous_tile_seq
                .store(delivered_seq, Ordering::Relaxed);
            if let Ok(mut guard) = self.last_pli_gap.lock() {
                *guard = None;
            }
            return (Some(f), delivered_seq, false);
        }

        let Some(first_future_idx) = hq.iter().position(|(f, _)| f.seq > eff_last_seq) else {
            return (None, eff_last_seq, false);
        };
        let expected = eff_last_seq.wrapping_add(1);
        let chosen_idx = hq
            .iter()
            .rposition(|(f, _)| f.seq > eff_last_seq && f.keyframe)
            .or_else(|| {
                let cand = &hq[first_future_idx].0;
                let bridged_by_tiles = cand
                    .hybrid_prefix
                    .as_ref()
                    .is_some_and(|hp| {
                        (hp.color_flags & kuku_proto::HYBRID_COLOR_FLAG_BYPASS_BRIDGE) != 0
                    })
                    && self
                        .last_contiguous_tile_seq
                        .load(Ordering::Relaxed)
                        .wrapping_add(1)
                        == cand.seq
                    && cand.seq.wrapping_sub(eff_last_seq) <= 512;
                if cand.seq == expected || bridged_by_tiles {
                    Some(first_future_idx)
                } else {
                    None
                }
            });
        let Some(idx) = chosen_idx else {
            let future_len = hq.len().saturating_sub(first_future_idx);
            let first_future_arrived_at = hq[first_future_idx].1;
            let live_rtt_ms = self.live_rtt_ms.load(Ordering::Relaxed);
            let expired = if self.striped_tcp_mode.load(Ordering::Relaxed) {
                first_future_arrived_at.elapsed() >= STRIPED_REORDER_GRACE
            } else if self.reasm_oldest_inflight_seq.load(Ordering::Relaxed) == expected {
                first_future_arrived_at.elapsed()
                    >= Duration::from_millis(Self::effective_udp_multipacket_reasm_grace_ms(
                        live_rtt_ms,
                    ))
            } else if live_rtt_ms < 25 && future_len >= 2 {
                true
            } else {
                first_future_arrived_at.elapsed()
                    >= Duration::from_millis(Self::effective_udp_single_pkt_drop_grace_ms(
                        live_rtt_ms,
                    ))
            };
            drop(hq);
            let gap_marker = eff_last_seq.max(1);
            let should_pli = if expired {
                self.check_pli_rate_limit(gap_marker)
            } else {
                false
            };
            return (None, eff_last_seq, should_pli);
        };
        let f = hq[idx].0.clone();
        let delivered_seq = f.seq;
        drop(hq);
        self.last_delivered_h264_seq
            .fetch_max(delivered_seq, Ordering::Relaxed);
        self.last_contiguous_tile_seq
            .store(delivered_seq, Ordering::Relaxed);
        if let Ok(mut guard) = self.last_pli_gap.lock() {
            *guard = None;
        }
        (Some(f), delivered_seq, false)
    }

    /// Non-destructively encodes the next queued H.264/HEVC Annex-B packet strictly after `last_seq`
    /// (or starting at a complete decodable IDR GOP when `last_seq == 0`), prefixed with
    /// [`LIVE_H264_PACKET_MAGIC`].
    ///
    /// Retaining frames from the latest IDR keyframe in `h264_queue` ensures reconnecting or
    /// multi-window `frame_ws` sessions never steal P-frames from each other and never feed an
    /// orphan P-frame as the first chunk to `WebCodecs`.
    pub fn encode_next_h264_packet(&self, last_seq: u32) -> (Vec<u8>, u32, bool) {
        let (frame_opt, next_seq, needs_kf) = self.select_next_h264_frame(last_seq);
        match frame_opt {
            Some(f) => (Self::encode_magic_h264_packet(&f), next_seq, false),
            None => (Vec::new(), next_seq, needs_kf),
        }
    }

    /// Zero-copy counterpart to [`Self::encode_next_h264_packet`] returning the 20-byte
    /// [`LIVE_H264_PACKET_MAGIC`] header and shared `Arc<Vec<u8>>` Annex-B payload separately
    /// so `frame_ws` can stream frames via vectored `IoSlice` writes with 0 heap allocations.
    #[allow(clippy::type_complexity)]
    pub fn next_magic_h264_parts(
        &self,
        last_seq: u32,
    ) -> (Option<([u8; 20], Arc<Vec<u8>>)>, u32, bool) {
        let (frame_opt, next_seq, needs_kf) = self.select_next_h264_frame(last_seq);
        match frame_opt {
            Some(f) => {
                let hdr = Self::build_magic_h264_header(&f);
                let payload = Self::encode_hybrid_prefixed_annex_b(&f);
                (Some((hdr, payload)), next_seq, false)
            }
            None => (None, next_seq, needs_kf),
        }
    }

    /// Returns `(delivered_seq, magic_header_20b, annex_b_arc)` for the next decodable H.264/HEVC
    /// frame strictly after `after_seq` (`0` for initial IDR GOP pickup) without copying Annex-B bytes.
    pub fn take_latest_magic_h264_parts(
        &self,
        after_seq: u64,
    ) -> Option<(u64, [u8; 20], Arc<Vec<u8>>)> {
        let clamped = after_seq.min(u32::MAX as u64) as u32;
        let (parts, seq, _) = self.next_magic_h264_parts(clamped);
        let (hdr, annex_b) = parts?;
        Some((u64::from(seq), hdr, annex_b))
    }

    #[inline]
    fn encode_hybrid_prefixed_annex_b(f: &EncodedH264Frame) -> Arc<Vec<u8>> {
        let Some(ref hp) = f.hybrid_prefix else {
            return Arc::clone(&f.annex_b);
        };
        let mask_len = hp.dirty_tile_bitmap.len();
        if mask_len > u16::MAX as usize {
            return Arc::clone(&f.annex_b);
        }
        let mut out = Vec::with_capacity(4 + mask_len + f.annex_b.len());
        out.extend_from_slice(&(mask_len as u16).to_le_bytes());
        out.push(hp.color_flags);
        out.push(hp.grid_cols);
        out.extend_from_slice(&hp.dirty_tile_bitmap);
        out.extend_from_slice(&f.annex_b);
        Arc::new(out)
    }

    #[inline]
    fn build_magic_h264_header(f: &EncodedH264Frame) -> [u8; 20] {
        let pkt_flags = u32::from(f.keyframe)
            | (u32::from(f.is_hevc) << 1)
            | (u32::from(f.yuv444) << 2)
            | (u32::from(f.is_av1) << 3)
            | (u32::from(f.is_vp9) << 4)
            | if f.hybrid_prefix.is_some() {
                crate::gfx_hybrid::LIVE_H264_FLAG_HYBRID_MASK
            } else {
                0
            };
        let mut hdr = [0u8; 20];
        hdr[0..4].copy_from_slice(&LIVE_H264_PACKET_MAGIC.to_le_bytes());
        hdr[4..8].copy_from_slice(&f.width.to_le_bytes());
        hdr[8..12].copy_from_slice(&f.height.to_le_bytes());
        hdr[12..16].copy_from_slice(&f.seq.to_le_bytes());
        hdr[16..20].copy_from_slice(&pkt_flags.to_le_bytes());
        hdr
    }

    fn encode_magic_h264_packet(f: &EncodedH264Frame) -> Vec<u8> {
        let hdr = Self::build_magic_h264_header(f);
        let payload = Self::encode_hybrid_prefixed_annex_b(f);
        let mut buf = Vec::with_capacity(hdr.len() + payload.len());
        buf.extend_from_slice(&hdr);
        buf.extend_from_slice(&payload);
        buf
    }

    /// Returns the highest frame sequence number currently deliverable to a viewer.
    ///
    /// For H.264/HEVC streams, orphan P-frames buffered behind an unresolved GOP gap cannot be
    /// delivered until either the missing frame or a fresh IDR keyframe arrives, so this returns
    /// the contiguous deliverable frontier instead of `hq.back().seq` (preventing false
    /// `frame_ws stalled (backendSeq > localSeq)` kills during GOP gaps).
    pub fn latest_seq(&self) -> Option<u32> {
        if let Ok(hq) = self.h264_queue.lock()
            && !hq.is_empty()
        {
            let delivered = self.last_delivered_h264_seq.load(Ordering::Relaxed);
            let eff_delivered = if delivered > 0
                && hq
                    .back()
                    .is_some_and(|(tail, _)| tail.seq < delivered && delivered.saturating_sub(tail.seq) > 64)
            {
                0
            } else {
                delivered
            };
            if let Some(kf_idx) = hq.iter().rposition(|(f, _)| f.keyframe)
                && (eff_delivered == 0 || hq[kf_idx].0.seq > eff_delivered)
            {
                let mut frontier = hq[kf_idx].0.seq;
                for (f, _) in hq.iter().skip(kf_idx + 1) {
                    if f.seq == frontier.wrapping_add(1) {
                        frontier = f.seq;
                    } else {
                        break;
                    }
                }
                return Some(frontier);
            }
            if eff_delivered > 0 {
                let mut frontier = eff_delivered;
                for (f, _) in hq.iter().filter(|(f, _)| f.seq > eff_delivered) {
                    if f.seq == frontier.wrapping_add(1) {
                        frontier = f.seq;
                    } else {
                        break;
                    }
                }
                return Some(frontier);
            }
            return None;
        }
        if self.h264_stream_active.load(Ordering::Relaxed) {
            let delivered = self.last_delivered_h264_seq.load(Ordering::Relaxed);
            if delivered > 0 {
                return Some(delivered);
            }
            return None;
        }
        self.inner.read().ok()?.as_ref().map(|f| f.seq)
    }

    pub fn latest(&self) -> Option<DecodedRemoteFrame> {
        self.inner.read().ok()?.clone()
    }

    /// Encodes `[width_le(4B), height_le(4B), seq_le(4B), rgba...]` matching `poll_live_frame`,
    /// or a [`LIVE_H264_PACKET_MAGIC`] H.264 Annex-B packet when hardware H.264 streaming is active.
    pub fn encode_live_packet(&self, last_seq: u32) -> Vec<u8> {
        self.encode_live_packet_with_pli(last_seq).0
    }

    /// Encodes the next live frame packet after `last_seq` together with a rate-limited `needs_kf`
    /// PLI signal (`true` when `h264_queue` detected a sequence gap / orphan P-frame or when
    /// `last_seq == 0` still has zero frames ready).
    pub fn encode_live_packet_with_pli(&self, last_seq: u32) -> (Vec<u8>, bool) {
        if self.has_h264_frames() {
            let (pkt, _, needs_kf) = self.encode_next_h264_packet(last_seq);
            return (pkt, needs_kf);
        }
        let Ok(guard) = self.inner.read() else {
            return (Vec::new(), false);
        };
        let Some(ref f) = *guard else {
            let needs_kf = last_seq == 0 && self.check_pli_rate_limit(0);
            return (Vec::new(), needs_kf);
        };
        if f.seq == last_seq || f.rgba.is_empty() {
            return (Vec::new(), false);
        }
        let mut out = Vec::with_capacity(12 + f.rgba.len());
        out.extend_from_slice(&f.width.to_le_bytes());
        out.extend_from_slice(&f.height.to_le_bytes());
        out.extend_from_slice(&f.seq.to_le_bytes());
        out.extend_from_slice(&f.rgba);
        (out, false)
    }
}

struct ClientWriterLegSwitch {
    writer: tokio::io::WriteHalf<crate::ws::WsStream>,
    e2ee_tx: crate::e2ee::KrpE2eeHalfCipher,
    commit_plain: Vec<u8>,
    done_tx: oneshot::Sender<Result<(), String>>,
}

struct ClientReaderLegSwitch {
    leg_id: u64,
    reader: tokio::io::ReadHalf<crate::ws::WsStream>,
    rx_buf: Vec<u8>,
    rx_frag: Option<(u8, Vec<u8>)>,
    e2ee_rx: crate::e2ee::KrpE2eeHalfCipher,
    switched_tx: oneshot::Sender<()>,
}

enum OutboundItem {
    SwitchLeg(Box<ClientWriterLegSwitch>),
    Text(String),
    /// Direct-link bulk `UploadPackageChunk` JSON request eligible for `Weak` (`0x7D`) or `None` (`0x7C`).
    /// All other JSON RPCs use `Text`, which ALWAYS seals under `0x7F` Full AEAD.
    BulkText(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close,
}

struct ActiveFileTransferGuard<'a>(&'a std::sync::atomic::AtomicUsize);

impl Drop for ActiveFileTransferGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Coalesces back-to-back queued `OP_INPUT_POINTER_MOUSE` move packets with identical mode (`relative`)
/// and button mask so 250–1000Hz mouse sweeps never build cursor lag under WAN congestion, while
/// strictly preserving every click, release, drag start/end, and FPS relative delta sum.
pub(crate) fn try_coalesce_pointer_mouse(base: &mut [u8], next: &[u8]) -> bool {
    if base.len() != 11
        || next.len() != 11
        || base[0] != OP_INPUT_POINTER_MOUSE
        || next[0] != OP_INPUT_POINTER_MOUSE
    {
        return false;
    }
    // Never merge across relative/absolute mode switches or button press/release transitions!
    if base[1] != next[1] || base[2] != next[2] {
        return false;
    }
    if base[1] == 0 {
        // Absolute pointer: keep newest (x, y)
        base[3..11].copy_from_slice(&next[3..11]);
    } else {
        // Relative FPS mouse: accumulate (dx, dy) without losing motion
        let bx = i32::from_le_bytes([base[3], base[4], base[5], base[6]]);
        let by = i32::from_le_bytes([base[7], base[8], base[9], base[10]]);
        let nx = i32::from_le_bytes([next[3], next[4], next[5], next[6]]);
        let ny = i32::from_le_bytes([next[7], next[8], next[9], next[10]]);
        base[3..7].copy_from_slice(&bx.saturating_add(nx).to_le_bytes());
        base[7..11].copy_from_slice(&by.saturating_add(ny).to_le_bytes());
    }
    true
}

/// Coalesces consecutive `OP_INPUT_WHEEL_SCROLL` packets sharing identical `line_units`
/// and non-gesture phase (`phase == 0` when 11-byte), summing `dx`/`dy` deltas so rapid
/// wheel bursts never flood TCP or host `SendInput` while preserving gesture boundaries.
pub(crate) fn try_coalesce_wheel_scroll(acc: &mut [u8], next: &[u8]) -> bool {
    if acc.len() != next.len()
        || (acc.len() != 10 && acc.len() != 11)
        || acc[0] != kuku_proto::OP_INPUT_WHEEL_SCROLL
        || next[0] != kuku_proto::OP_INPUT_WHEEL_SCROLL
        || acc[1] != next[1]
    {
        return false;
    }
    if acc.len() == 11 && (acc[10] != 0 || next[10] != 0) {
        return false;
    }
    let dx0 = f32::from_le_bytes([acc[2], acc[3], acc[4], acc[5]]);
    let dy0 = f32::from_le_bytes([acc[6], acc[7], acc[8], acc[9]]);
    let dx1 = f32::from_le_bytes([next[2], next[3], next[4], next[5]]);
    let dy1 = f32::from_le_bytes([next[6], next[7], next[8], next[9]]);
    if !dx0.is_finite() || !dy0.is_finite() || !dx1.is_finite() || !dy1.is_finite() {
        return false;
    }
    // Cap coalesced scroll bursts per packet (pixels: ±480px, lines: ±20) so TCP stalls
    // never bundle a dozen detents into one sudden jump while preserving gesture delta.
    let max_delta = if acc[1] == 0 { 480.0 } else { 20.0 };
    let sum_dx = dx0 + dx1;
    let sum_dy = dy0 + dy1;
    if sum_dx.abs() > max_delta || sum_dy.abs() > max_delta {
        return false;
    }
    acc[2..6].copy_from_slice(&sum_dx.to_le_bytes());
    acc[6..10].copy_from_slice(&sum_dy.to_le_bytes());
    true
}

#[inline]
pub(crate) fn should_send_target_bind_via_udp(has_active_mouse_buttons: bool) -> bool {
    !has_active_mouse_buttons
}

fn default_port_forward_mode_str() -> String {
    "tcp".to_owned()
}

fn default_port_forward_origin_str() -> String {
    "cli".to_owned()
}

fn default_port_forward_max_streams() -> usize {
    32
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PortForwardMode {
    #[default]
    Tcp,
    Socks5,
}

impl PortForwardMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Socks5 => "socks5",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TunnelOrigin {
    UserRule(String),
    Mcp,
    Cli,
}

impl TunnelOrigin {
    fn as_str(&self) -> &'static str {
        match self {
            Self::UserRule(_) => "user_rule",
            Self::Mcp => "mcp",
            Self::Cli => "cli",
        }
    }

    fn rule_id(&self) -> Option<String> {
        match self {
            Self::UserRule(id) => {
                let trimmed = id.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_owned())
                }
            }
            Self::Mcp | Self::Cli => None,
        }
    }

    fn is_mcp(&self) -> bool {
        matches!(self, Self::Mcp)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForwardErrorRecord {
    pub code: String,
    pub message: String,
    pub occurred_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TcpTunnelProbeOutcome {
    pub reachable: bool,
    pub resolved_addr: Option<String>,
    pub latency_ms: u32,
    pub error_code: Option<String>,
    pub error_message: Option<String>,
}

/// Active local TCP port-forward listener summary managed by `KrpRemoteClient` (`kuku_tunnel_*` / `kuku remote forward`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalPortForwardInfo {
    pub tunnel_id: String,
    pub host_id: String,
    pub target_id: String,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_host: String,
    pub remote_port: u16,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default = "default_port_forward_mode_str")]
    pub mode: String,
    #[serde(default = "default_port_forward_origin_str")]
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_id: Option<String>,
    #[serde(default = "default_port_forward_max_streams")]
    pub max_streams: usize,
    pub active_streams: usize,
    pub total_connections: u64,
    pub bytes_tx: u64,
    pub bytes_rx: u64,
    pub created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error_at_ms: Option<u64>,
}

/// Live end-to-end 4-stage media pipeline & FEC/QoS telemetry snapshot on a connected controller.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClientPipelineTelemetry {
    pub capture_ms: f32,
    pub encode_ms: f32,
    pub pacer_ms: f32,
    pub decode_ms: f32,
    pub quality_tier: u8,
    pub fec_active: bool,
    pub fec_group_size: u8,
    pub fec_recovered: u64,
    pub degraded: bool,
    pub still_mode: bool,
    pub rtx_debt_kb: u16,
}

#[derive(Debug)]
struct ClientRxArrivalStats {
    last_arrival: Option<Instant>,
    last_gap_ms: f64,
    jitter_ewma_ms: f64,
    active_window_ms: f64,
    window_bytes: usize,
    last_kbps_div8: u16,
}

impl Default for ClientRxArrivalStats {
    fn default() -> Self {
        Self {
            last_arrival: None,
            last_gap_ms: 0.0,
            jitter_ewma_ms: 0.0,
            active_window_ms: 0.0,
            window_bytes: 0,
            last_kbps_div8: 0,
        }
    }
}

impl ClientRxArrivalStats {
    fn record(&mut self, byte_len: usize, now: Instant) {
        if let Some(prev_at) = self.last_arrival {
            let gap_ms = now.saturating_duration_since(prev_at).as_secs_f64() * 1000.0;
            // Only measure inter-packet arrival jitter inside an active motion burst (`<= 75ms`).
            // Larger gaps represent intentional 0 KB/s static-screen skips followed by mouse movement!
            if gap_ms <= 75.0 && self.last_gap_ms > 0.0 && self.last_gap_ms <= 75.0 {
                let diff = (gap_ms - self.last_gap_ms).abs();
                self.jitter_ewma_ms = self.jitter_ewma_ms * 0.85 + diff * 0.15;
            } else if gap_ms > 75.0 {
                self.jitter_ewma_ms *= 0.85;
            }
            self.last_gap_ms = gap_ms;
            // Accumulate bounded active inter-frame duration (`gap_ms.min(80.0)`) rather than idle
            // wall-clock silence so static desktop pauses don't drag `ewma_goodput_bps` down!
            self.active_window_ms += gap_ms.min(80.0);
        }
        self.last_arrival = Some(now);
        self.window_bytes = self.window_bytes.saturating_add(byte_len);
        let win_secs = self.active_window_ms / 1000.0;
        if win_secs >= 0.45 {
            let kbps = ((self.window_bytes as f64) * 8.0 / 1000.0) / win_secs;
            self.last_kbps_div8 = ((kbps / 8.0).round().clamp(1.0, 65_535.0)) as u16;
            self.active_window_ms = 0.0;
            self.window_bytes = 0;
        }
    }
}

struct UdpFastEndpoint {
    sock: RwLock<Arc<tokio::net::UdpSocket>>,
    cipher: Arc<crate::udp_fast::KrpUdpCipher>,
    peer_addr: RwLock<std::net::SocketAddr>,
    shared_udp: Option<Arc<crate::udp_stream::SharedClientUdpTransport>>,
    /// `true` when socket is not `connect()`-ed to `peer_addr` (shared mux, unconnected IPv6, or
    /// NAT44 STUN-punch IPv4).
    is_unconnected_mux: bool,
    /// `true` only when sharing the mux socket owned by `UdpReliableStream` (never rebind here).
    is_shared_mux: bool,
    rebind_tx: watch::Sender<u64>,
    relay_meter: Option<Arc<crate::ws::RelayByteMeter>>,
}

impl UdpFastEndpoint {
    #[inline]
    fn current_peer_addr(&self) -> std::net::SocketAddr {
        if let Some(ref su) = self.shared_udp {
            return su.current_peer_addr();
        }
        self.peer_addr
            .read()
            .map(|g| *g)
            .unwrap_or_else(|e| *e.into_inner())
    }

    #[inline]
    fn update_peer_addr(&self, next: std::net::SocketAddr) -> bool {
        if self.shared_udp.is_some() {
            return false;
        }
        let mut g = self.peer_addr.write().unwrap_or_else(|e| e.into_inner());
        if *g != next {
            *g = next;
            true
        } else {
            false
        }
    }

    async fn send_dgram(&self, sock: &tokio::net::UdpSocket, data: &[u8]) -> std::io::Result<usize> {
        if self.is_unconnected_mux {
            sock.send_to(data, self.current_peer_addr()).await
        } else {
            sock.send(data).await
        }
    }

    fn try_send_dgram(&self, sock: &tokio::net::UdpSocket, data: &[u8]) -> std::io::Result<usize> {
        if self.is_unconnected_mux {
            sock.try_send_to(data, self.current_peer_addr())
        } else {
            sock.try_send(data)
        }
    }
}

/// Client-side 24-hour session reconnect lease TTL (`85,800`s vs host's `86,400`s, `P1-1`).
const CLIENT_RECONNECT_TICKET_TTL_SECS: u64 = 85_800;
const CLIENT_RECONNECT_CACHE_PRUNE_SECS: u64 = 86_400;

static RECONNECT_TICKET_CACHE: std::sync::OnceLock<RwLock<HashMap<String, (String, Instant)>>> =
    std::sync::OnceLock::new();

fn lookup_cached_reconnect_ticket(host_key: &str) -> Option<String> {
    let lock = RECONNECT_TICKET_CACHE.get()?;
    let guard = lock.read().ok()?;
    let (tok, ts) = guard.get(host_key)?;
    if ts.elapsed() < Duration::from_secs(CLIENT_RECONNECT_TICKET_TTL_SECS) {
        Some(tok.clone())
    } else {
        None
    }
}

const CLIENT_RECONNECT_CACHE_MAX_ENTRIES: usize = 256;

fn insert_reconnect_cache_bounded(
    g: &mut HashMap<String, (String, Instant)>,
    key: String,
    val: (String, Instant),
) {
    if !g.contains_key(&key) {
        while g.len() >= CLIENT_RECONNECT_CACHE_MAX_ENTRIES {
            let Some(oldest_key) = g
                .iter()
                .min_by_key(|(_, (_, ts))| *ts)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            g.remove(&oldest_key);
        }
    }
    g.insert(key, val);
}

fn store_cached_reconnect_ticket(endpoint: &str, via_relay: bool, host_id: &str, ticket: &str) {
    if ticket.trim().is_empty() {
        return;
    }
    let clean_ep = endpoint.trim();
    let cache_ep = !via_relay && !clean_ep.is_empty() && !clean_ep.contains('?');
    let clean_hid = host_id.trim();
    let cache_hid = !clean_hid.is_empty();
    if !cache_ep && !cache_hid {
        return;
    }
    let lock = RECONNECT_TICKET_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Ok(mut g) = lock.write() {
        g.retain(|_, (_, ts)| {
            ts.elapsed() < Duration::from_secs(CLIENT_RECONNECT_CACHE_PRUNE_SECS)
        });
        let now = Instant::now();
        if cache_ep {
            insert_reconnect_cache_bounded(
                &mut g,
                format!("ep:{clean_ep}"),
                (ticket.to_owned(), now),
            );
        }
        if cache_hid {
            insert_reconnect_cache_bounded(
                &mut g,
                format!("hid:{clean_hid}"),
                (ticket.to_owned(), now),
            );
        }
    }
}

/// Connected session to a single `KuKuVM` host or `kuku-remote` Android phone agent.
fn clear_cached_reconnect_ticket(endpoint: &str, host_id: &str) {
    if let Some(lock) = RECONNECT_TICKET_CACHE.get()
        && let Ok(mut g) = lock.write()
    {
        let clean_ep = endpoint.trim();
        if !clean_ep.is_empty() {
            g.remove(&format!("ep:{clean_ep}"));
        }
        let clean_hid = host_id.trim();
        if !clean_hid.is_empty() {
            g.remove(&format!("hid:{clean_hid}"));
        }
    }
}

/// Evicts a cached reconnect ticket ONLY when this probe actually sent `rejected_ticket` and the
/// cache entry still holds that exact ticket. Prevents losing sibling probes (`rejected_ticket == None`)
/// from wiping out a brand-new `reconnect_ticket` just saved by a winning session!
fn clear_cached_reconnect_ticket_if_matches(
    endpoint: &str,
    host_id: &str,
    rejected_ticket: Option<&str>,
) {
    let Some(rejected) = rejected_ticket.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    if let Some(lock) = RECONNECT_TICKET_CACHE.get()
        && let Ok(mut g) = lock.write()
    {
        let clean_ep = endpoint.trim();
        if !clean_ep.is_empty() {
            let key = format!("ep:{clean_ep}");
            if g.get(&key).is_some_and(|(cur, _)| cur == rejected) {
                g.remove(&key);
            }
        }
        let clean_hid = host_id.trim();
        if !clean_hid.is_empty() {
            let key = format!("hid:{clean_hid}");
            if g.get(&key).is_some_and(|(cur, _)| cur == rejected) {
                g.remove(&key);
            }
        }
    }
}

const MAX_LOCAL_PORT_FORWARDS: usize = 32;
const MAX_CLIENT_TUNNEL_STREAMS: usize = 128;
const CLIENT_TUNNEL_FRAME_FLOOR_BYTES: usize = 256;
const CLIENT_MAX_TUNNEL_CREDIT_BYTES: usize = (4 * kuku_proto::DEFAULT_TUNNEL_WINDOW_BYTES) as usize;
const CLIENT_MAX_TUNNEL_INFLIGHT_RX_BYTES: usize =
    (4 * kuku_proto::DEFAULT_TUNNEL_WINDOW_BYTES) as usize;

enum ClientTunnelInbound {
    Data(Vec<u8>),
    Eof,
    Reset,
}

struct ClientTunnelCredit {
    available: AtomicUsize,
    inflight_rx: AtomicUsize,
    closed: AtomicBool,
    peer_reset: AtomicBool,
    abort_tx: watch::Sender<bool>,
    notify: tokio::sync::Notify,
}

impl ClientTunnelCredit {
    fn mark_closed(&self, is_peer_reset: bool) -> bool {
        if is_peer_reset {
            self.peer_reset.store(true, Ordering::Release);
        }
        let was_closed = self.closed.swap(true, Ordering::AcqRel);
        let _ = self.abort_tx.send(true);
        self.notify.notify_waiters();
        !was_closed
    }
}

struct LocalForwardState {
    tunnel_id: String,
    host_id: String,
    target_id: String,
    local_addr: String,
    local_port: u16,
    remote_host: String,
    remote_port: u16,
    label: Option<String>,
    mode: PortForwardMode,
    origin: TunnelOrigin,
    max_streams: usize,
    created_at_ms: u64,
    expires_at_ms: Option<u64>,
    active_streams: AtomicUsize,
    total_connections: AtomicU64,
    bytes_tx: AtomicU64,
    bytes_rx: AtomicU64,
    last_error: Mutex<Option<PortForwardErrorRecord>>,
    on_state_change: Option<Arc<dyn Fn() + Send + Sync>>,
    cancel_tx: watch::Sender<bool>,
    stream_ids: Mutex<Vec<u32>>,
}

impl LocalForwardState {
    fn emit_state_change(&self) {
        if let Some(cb) = &self.on_state_change {
            cb();
        }
    }

    fn record_error(&self, code: impl Into<String>, message: impl Into<String>) {
        if let Ok(mut guard) = self.last_error.lock() {
            *guard = Some(PortForwardErrorRecord {
                code: code.into(),
                message: message.into(),
                occurred_at_ms: crate::cloud::now_epoch_ms(),
            });
        }
        self.emit_state_change();
    }

    fn clear_error_if_any(&self) {
        let had = self
            .last_error
            .lock()
            .map(|mut guard| guard.take().is_some())
            .unwrap_or(false);
        if had {
            self.emit_state_change();
        }
    }

    fn snapshot(&self) -> LocalPortForwardInfo {
        let err_opt = self.last_error.lock().ok().and_then(|g| g.clone());
        let (last_error_code, last_error_message, last_error_at_ms) = match err_opt {
            Some(rec) => (Some(rec.code), Some(rec.message), Some(rec.occurred_at_ms)),
            None => (None, None, None),
        };
        LocalPortForwardInfo {
            tunnel_id: self.tunnel_id.clone(),
            host_id: self.host_id.clone(),
            target_id: self.target_id.clone(),
            local_addr: self.local_addr.clone(),
            local_port: self.local_port,
            remote_host: self.remote_host.clone(),
            remote_port: self.remote_port,
            label: self.label.clone(),
            mode: self.mode.as_str().to_owned(),
            origin: self.origin.as_str().to_owned(),
            rule_id: self.origin.rule_id(),
            max_streams: self.max_streams,
            active_streams: self.active_streams.load(Ordering::Relaxed),
            total_connections: self.total_connections.load(Ordering::Relaxed),
            bytes_tx: self.bytes_tx.load(Ordering::Relaxed),
            bytes_rx: self.bytes_rx.load(Ordering::Relaxed),
            created_at_ms: self.created_at_ms,
            expires_at_ms: self.expires_at_ms,
            last_error_code,
            last_error_message,
            last_error_at_ms,
        }
    }
}

struct ClientTunnelStreamEntry {
    in_tx: mpsc::UnboundedSender<ClientTunnelInbound>,
    credit: Arc<ClientTunnelCredit>,
    forward_state: Arc<LocalForwardState>,
}

type Rgb565DeltaState = Mutex<Option<(u32, u32, Vec<u8>)>>;

/// RAII registration guard electing a single designated localhost `frame_ws` viewer across slots
/// `0..=15` to drain `OP_AUDIO_FRAME` packets without duplicate multi-window echo or dead audio
/// when `slot == 0` closes while secondary display windows (`slot >= 1`) remain open.
pub struct FrameWsAudioCandidateGuard {
    client: std::sync::Weak<KrpRemoteClient>,
    consumer_id: u64,
}

impl FrameWsAudioCandidateGuard {
    pub fn consumer_id(&self) -> u64 {
        self.consumer_id
    }
}

impl Drop for FrameWsAudioCandidateGuard {
    fn drop(&mut self) {
        if let Some(client) = self.client.upgrade() {
            if let Ok(mut list) = client.audio_consumers.lock() {
                list.retain(|(id, _)| *id != self.consumer_id);
            }
            client.audio_notify.send_modify(|v| *v = v.wrapping_add(1));
        }
    }
}

#[inline]
fn encode_ws_ping_timestamp_ms(since_session_start_ms: u64) -> [u8; 8] {
    since_session_start_ms.to_be_bytes()
}

#[inline]
fn decode_ws_pong_rtt_ms(payload: &[u8], now_since_start_ms: u64) -> Option<u32> {
    let raw: [u8; 8] = payload.try_into().ok()?;
    let sent_ms = u64::from_be_bytes(raw);
    if now_since_start_ms < sent_ms {
        return None;
    }
    Some(now_since_start_ms.saturating_sub(sent_ms).clamp(1, 5000) as u32)
}

#[derive(Debug, Default, Clone)]
pub(crate) struct UdpRttMedianFilter {
    samples: [u64; 3],
    len: usize,
    idx: usize,
}

impl UdpRttMedianFilter {
    pub(crate) fn record_rtt_us(&mut self, rtt_us: u64) -> u32 {
        self.samples[self.idx] = rtt_us;
        self.idx = (self.idx + 1) % self.samples.len();
        if self.len < self.samples.len() {
            self.len += 1;
        }
        let median_us = match self.len {
            0 => rtt_us,
            1 => self.samples[0],
            2 => (self.samples[0] + self.samples[1]) / 2,
            _ => {
                let mut s = self.samples;
                s.sort_unstable();
                s[1]
            }
        };
        ((median_us.saturating_add(500)) / 1000).clamp(1, 5000) as u32
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct UdpStallSubTrack {
    last_sub_target: Option<String>,
    last_observed_sub_ms: u64,
    strikes_for_sub: u8,
    udp_video_stall_ticks: u8,
}

impl UdpStallSubTrack {
    /// Updates subscription tracking on each blackhole-breaker tick.
    /// Returns `true` when switching to a new target or resubscribing after frames were already
    /// received (`last_v_ms > 0`), resetting stall counters and skipping this tick; returns `false`
    /// when resubscribing to the same target with `last_v_ms == 0` so stall ticks keep accruing.
    fn on_tick(&mut self, cur_sub: &Option<String>, sub_ms: u64, last_v_ms: u64) -> bool {
        let target_changed = *cur_sub != self.last_sub_target;
        let sub_ms_changed = sub_ms != self.last_observed_sub_ms;
        if !target_changed && !sub_ms_changed {
            return false;
        }
        self.last_sub_target = cur_sub.clone();
        self.last_observed_sub_ms = sub_ms;
        if target_changed || last_v_ms > 0 {
            self.strikes_for_sub = 0;
            self.udp_video_stall_ticks = 0;
            return true;
        }
        false
    }
}

/// Network scope of the connected peer, independent of TCP/UDP acceleration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectNetwork {
    /// Local peer or a match on the physical interface's subnet.
    Lan,
    /// Directly reachable private network without a physical subnet match.
    RoutedLan,
    Wan,
    /// Virtual overlay mesh network (Tailscale / CGNAT `100.64.0.0/10`, `fd7a:115c::/32`, Radmin `26/8`, virtual NIC).
    Overlay,
    /// Non-public peer with no evidence of a LAN or recognized overlay.
    Other,
}

impl DirectNetwork {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Lan => "lan",
            Self::RoutedLan => "routed_lan",
            Self::Wan => "wan",
            Self::Overlay => "overlay",
            Self::Other => "other",
        }
    }

    pub fn is_lan(self) -> bool {
        matches!(self, Self::Lan | Self::RoutedLan)
    }
}

pub struct KrpRemoteClient {
    pub addr: String,
    peer: ConnectedPeer,
    pub via_relay: bool,
    pub is_lan_endpoint: bool,
    pub e2ee_active: bool,
    e2ee_transcript_id: Option<[u8; 32]>,
    peer_welcome_flags: u32,
    active_transport: crate::p2p::path_manager::ActiveTransportHandle,
    active_via_relay_flag: Arc<AtomicBool>,
    e2e_relay_rtt_active: AtomicBool,
    next_migration_leg_id: AtomicU64,
    migration_lock: tokio::sync::Mutex<()>,
    reader_leg_switch_tx: mpsc::UnboundedSender<ClientReaderLegSwitch>,
    media_lane_epoch_tx: watch::Sender<u64>,
    weak_self: std::sync::OnceLock<std::sync::Weak<KrpRemoteClient>>,
    last_rx_ms: Arc<AtomicU64>,
    last_pong_or_ctrl_rx_ms: Arc<AtomicU64>,
    pub effective_encryption_mode: kuku_proto::DirectCipherMode,
    pub transport_kind: TransportPathKind,
    pub handshake_rtt_ms: u32,
    live_rtt_ms: AtomicU32,
    udp_active: Arc<AtomicBool>,
    pure_tile_lite_active: Arc<AtomicBool>,
    viewer_sends_acks: Arc<AtomicBool>,
    udp_fast_tx: RwLock<Option<Arc<UdpFastEndpoint>>>,
    pub host_id: String,
    pub host_name: String,
    live_host_name: RwLock<String>,
    host_info_rev: AtomicU64,
    pub host_platform: String,
    pub host_identity_pubkey_hex: Option<String>,
    pub trusted_device_enrolled: bool,
    pub host_app_version: Option<String>,
    pub supports_remote_ota: bool,
    welcome_candidate_addrs: Vec<String>,
    pub policy: RwLock<EntitlementPolicy>,
    pub targets: RwLock<Vec<RemoteTargetSummary>>,
    pub terminals: RwLock<Vec<RemoteTerminalSummary>>,
    #[allow(clippy::type_complexity)]
    term_rx_buffers: Mutex<HashMap<u16, VecDeque<(u64, Vec<u8>)>>>,
    term_exits: Mutex<HashMap<u16, (Option<i32>, String)>>,
    term_notify: watch::Sender<u64>,
    audio_rx_ring: Mutex<VecDeque<(u32, Arc<Vec<u8>>)>>,
    audio_notify: watch::Sender<u64>,
    ws_pong_notify: watch::Sender<(u64, u32)>,
    next_audio_consumer_id: AtomicU64,
    audio_consumers: Mutex<Vec<(u64, u16)>>,
    loopback_tunnel_rx: Mutex<HashMap<String, Vec<u8>>>,
    next_tunnel_stream_id: AtomicU32,
    tunnel_streams: Mutex<HashMap<u32, ClientTunnelStreamEntry>>,
    local_forwards: Mutex<HashMap<String, Arc<LocalForwardState>>>,
    last_input_ack: RwLock<Option<(u64, InputAckPacket)>>,
    pub frames: Arc<LatestRemoteFrameStore>,
    slot_frames: Mutex<HashMap<u16, Arc<LatestRemoteFrameStore>>>,
    slot_prev_rgb565: Mutex<HashMap<u16, Arc<Rgb565DeltaState>>>,
    target_slots: Mutex<HashMap<String, u16>>,
    #[allow(clippy::type_complexity)]
    extra_slot_subs: Mutex<HashMap<u16, (String, u32, Vec<VideoFrameCodec>)>>,
    last_bound_input_target: Mutex<Option<String>>,
    multi_lane_relay: bool,
    latest_cursor: RwLock<CursorShapeSync>,
    pushed_clipboard: RwLock<(u64, u64, String)>,
    pushed_clipboard_bundle: RwLock<(u64, ClipboardBundle)>,
    #[allow(clippy::type_complexity)]
    clipboard_bundle_callback: Mutex<Option<Arc<dyn Fn(ClipboardBundle) + Send + Sync>>>,
    connected: Arc<AtomicBool>,
    kicked_by_host: AtomicBool,
    kicked_reason: RwLock<Option<String>>,
    kicked_reason_code: RwLock<Option<String>>,
    handoff_in_progress: AtomicBool,
    handoff_target_version: RwLock<Option<String>>,
    last_ota_apply_mode: RwLock<Option<String>>,
    control_events_tx: tokio::sync::broadcast::Sender<KrpRpcMessage>,
    dead_tx: watch::Sender<bool>,
    pending_ack_flags: AtomicU8,
    fec_recovered_count: AtomicU64,
    decode_tenths_ms: AtomicU16,
    session_started_at: Instant,
    udp_activated_at_ms: AtomicU64,
    last_stream_sub_ms: AtomicU64,
    last_udp_video_rx_ms: AtomicU64,
    last_udp_video_frag_rx_ms: AtomicU64,
    first_orphan_frag_ms: AtomicU64,
    last_input_sent_ms: AtomicU64,
    first_unanswered_req_ms: AtomicU64,
    last_keyframe_req_ms: AtomicU64,
    udp_video_demoted_until_ms: AtomicU64,
    udp_demote_breaker_epoch: AtomicU64,
    udp_demote_round: AtomicU32,
    udp_drought_grace_until_ms: AtomicU64,
    udp_loss_events_count: AtomicU64,
    udp_nack_sent_count: AtomicU64,
    udp_loss_pli_count: AtomicU64,
    udp_reasm_inflight_count: AtomicUsize,
    udp_reasm_oldest_inflight_seq: AtomicU32,
    udp_orphan_pkts_count: AtomicU64,
    udp_no_progress_frames_count: AtomicU64,
    last_reliable_hover_sync_ms: AtomicU64,
    last_mirrored_video_ack_ms: AtomicU64,
    frames_since_mirrored_ack: AtomicU32,
    last_viewer_video_ack_ms: AtomicU64,
    last_transport_fallback_ack_ms: AtomicU64,
    udp_circuit_breaker: crate::p2p::subtransport::UdpEpochCircuitBreaker,
    pending_trailing_hover: Mutex<Option<(u64, Vec<u8>)>>,
    tcp_video_frames_rx: AtomicU64,
    last_tcp_video_rx_ms: AtomicU64,
    last_tcp_takeover_ms: AtomicU64,
    last_legacy_udp_arq_video_warn_ms: AtomicU64,
    last_tile_rx_ms: AtomicU64,
    tcp_frames_at_udp_act: AtomicU64,
    latest_qos_telemetry: RwLock<QosPipelineTelemetry>,
    rx_arrival_stats: Mutex<ClientRxArrivalStats>,
    high_tx: mpsc::UnboundedSender<OutboundItem>,
    tx: mpsc::UnboundedSender<OutboundItem>,
    rpc_waiters: Arc<Mutex<HashMap<u64, oneshot::Sender<KrpRpcMessage>>>>,
    next_req_id: AtomicU64,
    prev_rgb565: Mutex<Option<(u32, u32, Vec<u8>)>>,
    active_stream_sub: Mutex<Option<(String, u32, Vec<VideoFrameCodec>)>>,
    #[allow(clippy::type_complexity)]
    active_quality: Mutex<
        Option<(
            String,
            StreamQualityPreset,
            Option<u32>,
            Option<u32>,
            Option<u32>,
            Option<bool>,
            Option<bool>,
            Option<bool>,
        )>,
    >,
    active_cursor_capture: Mutex<Option<(String, bool)>>,
    active_host_cursor_hidden: Mutex<Option<(String, bool)>>,
    active_hybrid_gfx: Mutex<Option<ActiveHybridGfxConfig>>,
    active_preferred_codec: Mutex<Option<kuku_proto::PreferredVideoCodec>>,
    active_mic_uplink: Mutex<Option<ActiveMicUplinkConfig>>,
    active_lock_on_disconnect: Mutex<Option<bool>>,
    active_attached_terminals: Mutex<HashMap<String, ActiveAttachedTerminal>>,
    auto_clipboard_enabled: AtomicBool,
    has_active_multitouch: AtomicBool,
    has_active_mouse_buttons: AtomicBool,
    last_dispatched_mouse_buttons: AtomicU8,
    has_active_modifiers: AtomicBool,
    active_file_transfers: std::sync::atomic::AtomicUsize,
    upload_abort_supported: tokio::sync::OnceCell<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveHybridGfxConfig {
    target_id: String,
    stream_slot: Option<u16>,
    max_patch_kbps: Option<u32>,
    allow_pure_tile_lite: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveMicUplinkConfig {
    target_id: String,
    sample_rate_hz: u32,
    channels: u8,
    mode: MicUplinkMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveAttachedTerminal {
    target_id: String,
    term_id: String,
    term_num: u16,
    cols: u16,
    rows: u16,
    last_offset: u64,
}

const CLIENT_UDP_ROUND1_COOLDOWN_MS: u64 =
    crate::p2p::subtransport::UDP_DEMOTE_STRIKE1_COOLDOWN_MS;
const CLIENT_UDP_HEALTHY_RESET_MS: u64 = 60_000;
/// Duration without a frontend `send_video_ack()` call before the client transport emits a
/// throttled fallback `OP_VIDEO_ACK` on incoming UDP video frames (`fb_7b04c0e6`).
pub const VIEWER_ACK_STALL_FALLBACK_THRESHOLD_MS: u64 = 1_200;
/// Minimum interval (`250ms`) between transport-level fallback `OP_VIDEO_ACK` packets during a
/// transient frontend decoder stall (`fb_7b04c0e6`).
pub const TRANSPORT_FALLBACK_ACK_INTERVAL_MS: u64 = 250;
/// Synthetic `render_delay_ms` (`250ms`) reported on transport-level fallback `OP_VIDEO_ACK`s so
/// Host QoS sees client decoder pressure without falsely demoting a healthy UDP link.
pub const TRANSPORT_FALLBACK_ACK_DECODE_MS: u16 = 250;

/// Decides whether `ingest_inbound_video_packet` should emit a throttled transport-level fallback
/// `OP_VIDEO_ACK` while the frontend decoder is transiently stalled (`>= 1200ms` without calling
/// `send_video_ack()` after having already decoded Frame-0) on an active UDP video stream.
#[inline]
pub fn should_emit_transport_fallback_video_ack(
    via_udp_or_udp_active: bool,
    viewer_sends_acks: bool,
    last_viewer_ack_ms: u64,
    last_fallback_ack_ms: u64,
    now_ms: u64,
) -> bool {
    if !via_udp_or_udp_active || !viewer_sends_acks || last_viewer_ack_ms == 0 {
        return false;
    }
    if now_ms.saturating_sub(last_viewer_ack_ms) < VIEWER_ACK_STALL_FALLBACK_THRESHOLD_MS {
        return false;
    }
    last_fallback_ack_ms == 0
        || now_ms.saturating_sub(last_fallback_ack_ms) >= TRANSPORT_FALLBACK_ACK_INTERVAL_MS
}

/// Atomically applies a UDP video demotion cooldown (`demoted_until_ms` & `demote_round`) while
/// synchronizing `breaker_epoch` to `cur_ep` so a prior NIC/route epoch bump cannot immediately
/// wipe a freshly applied peer `UdpStateSyncFrame` demotion (`fb_7b04c0e6`).
#[inline]
pub fn apply_udp_demotion_cooldown_for_epoch(
    breaker_epoch: &AtomicU64,
    demoted_until_ms: &AtomicU64,
    demote_round: &AtomicU32,
    cur_ep: u64,
    now_ms: u64,
    cooldown_ms: u64,
) {
    breaker_epoch.store(cur_ep, Ordering::Relaxed);
    demoted_until_ms.fetch_max(now_ms.saturating_add(cooldown_ms), Ordering::Relaxed);
    demote_round.fetch_max(1, Ordering::Relaxed);
}

/// Reads `demoted_until_ms`, automatically clearing stale cooldown/round state whenever
/// `NetworkEnvManager::current_epoch()` (`cur_ep`) has advanced past `breaker_epoch`.
#[inline]
pub fn read_effective_udp_demoted_until_ms(
    breaker_epoch: &AtomicU64,
    demoted_until_ms: &AtomicU64,
    demote_round: &AtomicU32,
    cur_ep: u64,
) -> u64 {
    let locked_ep = breaker_epoch.load(Ordering::Relaxed);
    if locked_ep != 0 && locked_ep != cur_ep {
        breaker_epoch.store(cur_ep, Ordering::Relaxed);
        demoted_until_ms.store(0, Ordering::Relaxed);
        demote_round.store(0, Ordering::Relaxed);
        return 0;
    }
    demoted_until_ms.load(Ordering::Relaxed)
}

#[allow(clippy::too_many_arguments)]
fn format_session_media_diag_summary(
    net: &str,
    udp_active: bool,
    udp_demote_round: u32,
    live_rtt_ms: u32,
    loss: u64,
    nack: u64,
    pli: u64,
    fec_rec: u64,
    orphan: u64,
    no_prog: u64,
    tcp_frames: u64,
    via_tun: bool,
) -> String {
    format!(
        "net={net} udp_active={udp_active} udp_demote_round={udp_demote_round} live_rtt_ms={live_rtt_ms} loss={loss} nack={nack} pli={pli} fec_rec={fec_rec} orphan={orphan} no_prog={no_prog} tcp_frames={tcp_frames} via_tun={via_tun}"
    )
}

#[inline]
fn is_reliable_stream_video_active(now_ms: u64, last_v_ms: u64, last_tcp_v_ms: u64) -> bool {
    last_tcp_v_ms > last_v_ms && now_ms.saturating_sub(last_tcp_v_ms) <= 3_500
}

#[inline]
fn should_clear_udp_active_on_reliable_video_for_transport(
    now_ms: u64,
    act_ms: u64,
    sub_ms: u64,
    last_v_ms: u64,
    via_relay: bool,
    tcp_frames_rx: u64,
    is_udp_control_transport: bool,
) -> bool {
    if !crate::p2p::subtransport::allow_udp_video_demotion_to_reliable(is_udp_control_transport) {
        return false;
    }
    should_clear_udp_active_on_reliable_video(
        now_ms,
        act_ms,
        sub_ms,
        last_v_ms,
        via_relay,
        tcp_frames_rx,
    )
}

#[inline]
fn should_clear_udp_active_on_reliable_video(
    now_ms: u64,
    act_ms: u64,
    sub_ms: u64,
    last_v_ms: u64,
    via_relay: bool,
    tcp_frames_rx: u64,
) -> bool {
    let base_ms = last_v_ms.max(act_ms).max(sub_ms);
    if base_ms == 0 {
        return false;
    }
    if via_relay && last_v_ms == 0 {
        // On OfficialRelay, Host intentionally delivers Frame-0 and all pre-ACK frames over
        // TCP/WS until the first video frame is ACKed (`should_allow_relay_udp_video`).
        // Avoid falsely clearing `udp_active` or bumping `udp_demote_round` during bootstrap.
        tcp_frames_rx >= 4 && now_ms.saturating_sub(base_ms) >= 2_500
    } else {
        now_ms.saturating_sub(base_ms) >= 1_000
    }
}

/// Strict single-writer ownership gate for `live_rtt_ms`:
/// - `UDP_PKT_PROBE_ACK` owns `live_rtt_ms` ONLY while UDP is actively carrying media (not in
///   a relay UDP-demotion window and not superseded by active reliable TCP video).
/// - Whenever this returns `false`, `WsFrame::Pong` is the sole writer of `live_rtt_ms`,
///   preventing 2s UDP recovery probes (`10ms`) from ping-ponging against TCP-HoL Pong RTT
///   (`80-250ms`) during TCP demotion.
#[inline]
fn should_udp_probe_ack_write_live_rtt(
    udp_active: bool,
    via_relay: bool,
    demoted_until_ms: u64,
    now_ms: u64,
    last_udp_v_ms: u64,
    last_tcp_v_ms: u64,
) -> bool {
    udp_active
        && !(via_relay && should_skip_udp_rebind(demoted_until_ms, now_ms))
        && !is_reliable_stream_video_active(now_ms, last_udp_v_ms, last_tcp_v_ms)
}

#[inline]
fn smooth_ws_pong_rtt_ms(prev: u32, sample_ms: u32) -> u32 {
    let smoothed = if prev == 0 {
        sample_ms
    } else if sample_ms > prev {
        // Damp single-frame TCP head-of-line spikes (`10ms -> 180ms`) so one large IDR on TCP
        // never slams the RTT indicator orange/red on a single Pong sample.
        (prev.saturating_mul(4).saturating_add(sample_ms)) / 5
    } else {
        (prev.saturating_mul(3).saturating_add(sample_ms)) / 4
    };
    smoothed.max(1)
}

/// Heartbeat liveness timeouts `(idle_rx_timeout_ms, active_ping_pong_timeout_ms)` (`Issue #132`):
/// Direct P2P keeps snappy `(9.5s, 12s)` dead-link detection, while cross-border TCP relays use
/// `(18s, 22s)` so transient WAN jitter does not trigger disconnect storms.
#[inline]
pub fn heartbeat_timeouts_ms(via_relay: bool) -> (u64, u64) {
    if via_relay {
        (18_000, 22_000)
    } else {
        (9_500, 12_000)
    }
}

/// Decides whether local `WsFrame::Pong` may write `live_rtt_ms` (`Issue #132`):
/// Once the Host has answered an end-to-end E2EE `KeepalivePingFrame` on a relay leg
/// (`via_relay && e2e_relay_rtt_active`), local single-hop `WsFrame::Pong` (which only measures
/// `Controller <-> Relay`) must NOT overwrite `live_rtt_ms` with the misleading half-path RTT.
/// Older hosts (`<= 0.1.9.057`) that never reply `KeepalivePongFrame` keep `e2e_relay_rtt_active == false`
/// and gracefully fall back to `WsFrame::Pong`.
#[inline]
pub fn should_ws_pong_write_live_rtt(
    ws_owns_live_rtt: bool,
    via_relay: bool,
    e2e_relay_rtt_active: bool,
) -> bool {
    ws_owns_live_rtt && !(via_relay && e2e_relay_rtt_active)
}

/// Returns `true` only when an incomplete in-flight UDP fragment represents genuine orphan/loss
/// pressure (`fb_7b04c0e6`), rather than normal initial fragments of a clean frame arriving after
/// `>= 500ms` of desktop idle.
#[inline]
pub fn should_count_inflight_udp_orphan_pkt(
    loss_detected: bool,
    has_nack_requests: bool,
    inflight_count: usize,
    cur_mono_ms: u64,
    first_orphan_frag_ms: u64,
    last_v_ms: u64,
) -> bool {
    loss_detected
        || has_nack_requests
        || inflight_count > 1
        || (first_orphan_frag_ms > 0
            && (last_v_ms == 0 || first_orphan_frag_ms >= last_v_ms)
            && cur_mono_ms.saturating_sub(first_orphan_frag_ms) >= 500)
}

#[inline]
#[allow(clippy::too_many_arguments)]
fn can_activate_udp_on_packet_for_transport(
    is_udp_video_pkt: bool,
    now_ms: u64,
    demoted_until_ms: u64,
    act_ms: u64,
    last_v_ms: u64,
    last_tcp_v_ms: u64,
    last_tcp_takeover_ms: u64,
    demote_round: u32,
    is_udp_control_transport: bool,
) -> bool {
    if !crate::p2p::subtransport::allow_udp_video_demotion_to_reliable(is_udp_control_transport) {
        // Hard invariant (`C4.2`): on pure `udp://` sessions, a legacy peer that fell back to
        // `UdpReliableStream` video MUST NOT permanently lock `udp_active = false`; any
        // authenticated `PROBE_ACK` or UDP media datagram immediately restores `udp_active = true`.
        return true;
    }
    can_activate_udp_on_packet_with_takeover(
        is_udp_video_pkt,
        now_ms,
        demoted_until_ms,
        act_ms,
        last_v_ms,
        last_tcp_v_ms,
        last_tcp_takeover_ms,
        demote_round,
    )
}

#[inline]
#[cfg(test)]
fn can_activate_udp_on_packet(
    is_udp_video_pkt: bool,
    now_ms: u64,
    demoted_until_ms: u64,
    act_ms: u64,
    last_v_ms: u64,
    last_tcp_v_ms: u64,
    demote_round: u32,
) -> bool {
    can_activate_udp_on_packet_with_takeover(
        is_udp_video_pkt,
        now_ms,
        demoted_until_ms,
        act_ms,
        last_v_ms,
        last_tcp_v_ms,
        0,
        demote_round,
    )
}

/// Decides whether an inbound authenticated UDP packet may flip `udp_active = true` (`fb_7b04c0e6`):
/// Once reliable TCP video has taken over after a demotion (`last_tcp_takeover_ms > last_v_ms` or
/// `demote_round >= 1 && last_tcp_v_ms > 0 && last_tcp_v_ms >= last_v_ms`), a bare
/// `UDP_PKT_PROBE_ACK` (`is_udp_video_pkt == false`) must NEVER re-activate `udp_active` even
/// when the desktop goes static for `> 2.5s`; an actual complete UDP video frame is required.
#[inline]
#[allow(clippy::too_many_arguments)]
pub fn can_activate_udp_on_packet_with_takeover(
    is_udp_video_pkt: bool,
    now_ms: u64,
    demoted_until_ms: u64,
    act_ms: u64,
    last_v_ms: u64,
    last_tcp_v_ms: u64,
    last_tcp_takeover_ms: u64,
    demote_round: u32,
) -> bool {
    if demoted_until_ms == u64::MAX || now_ms < demoted_until_ms {
        return false;
    }
    if is_udp_video_pkt {
        return true;
    }
    if last_tcp_takeover_ms > 0 && last_tcp_takeover_ms >= last_v_ms {
        return false;
    }
    if demote_round >= 1 && last_tcp_v_ms > 0 && last_tcp_v_ms >= last_v_ms {
        return false;
    }
    if (act_ms > 0 || demote_round >= 1)
        && is_reliable_stream_video_active(now_ms, last_v_ms, last_tcp_v_ms)
    {
        return false;
    }
    true
}

#[inline]
fn should_send_recovery_udp_probe(
    rx_ok: bool,
    reliable_active: bool,
    unactivated_ticks: u32,
    demoted_until_ms: u64,
    now_ms: u64,
) -> bool {
    if rx_ok || should_skip_udp_rebind(demoted_until_ms, now_ms) {
        return false;
    }
    if reliable_active {
        unactivated_ticks.is_multiple_of(2)
    } else {
        !unactivated_ticks.is_multiple_of(2)
    }
}

#[inline]
fn should_send_probe_ack_rx_confirm(
    udp_active: bool,
    reliable_active: bool,
    is_demoted: bool,
    now_ms: u64,
    last_confirm_ms: u64,
) -> bool {
    if is_demoted {
        return false;
    }
    if udp_active {
        last_confirm_ms == 0 || now_ms.saturating_sub(last_confirm_ms) >= 1_000
    } else if reliable_active {
        // When the host demotes UDP -> TCP while the client's own demotion cooldown is clear,
        // periodic 2s recovery probes send `rx_ok=0` so the host clears `rx_confirmed=false`.
        // Echoing `plain[8]=1` on `PROBE_ACK` (throttled `>= 2_000ms`) breaks that circular
        // deadlock without flipping `udp_active=true` or overwriting `live_rtt_ms`.
        last_confirm_ms == 0 || now_ms.saturating_sub(last_confirm_ms) >= 2_000
    } else {
        false
    }
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn should_demote_udp_on_post_activation_drought(
    now_ms: u64,
    act_ms: u64,
    sub_ms: u64,
    last_v_ms: u64,
    last_frag_ms: u64,
    first_orphan_frag_ms: u64,
    last_req_ms: u64,
    last_tcp_v_ms: u64,
) -> bool {
    should_demote_udp_on_post_activation_drought_with_tiles(
        now_ms,
        act_ms,
        sub_ms,
        last_v_ms,
        last_frag_ms,
        first_orphan_frag_ms,
        last_req_ms,
        last_tcp_v_ms,
        0,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn should_demote_udp_on_post_activation_drought_with_tiles(
    now_ms: u64,
    act_ms: u64,
    sub_ms: u64,
    last_v_ms: u64,
    last_frag_ms: u64,
    first_orphan_frag_ms: u64,
    last_req_ms: u64,
    last_tcp_v_ms: u64,
    last_tile_rx_ms: u64,
) -> bool {
    should_demote_udp_on_post_activation_drought_with_first_req(
        now_ms,
        act_ms,
        sub_ms,
        last_v_ms,
        last_frag_ms,
        first_orphan_frag_ms,
        last_req_ms,
        0,
        last_tcp_v_ms,
        last_tile_rx_ms,
    )
}

#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn should_demote_udp_on_post_activation_drought_with_first_req(
    now_ms: u64,
    act_ms: u64,
    sub_ms: u64,
    last_v_ms: u64,
    last_frag_ms: u64,
    first_orphan_frag_ms: u64,
    last_req_ms: u64,
    first_unanswered_req_ms: u64,
    last_tcp_v_ms: u64,
    last_tile_rx_ms: u64,
) -> bool {
    should_demote_udp_on_post_activation_drought_for_link(
        now_ms,
        act_ms,
        sub_ms,
        last_v_ms,
        last_frag_ms,
        first_orphan_frag_ms,
        last_req_ms,
        last_req_ms,
        first_unanswered_req_ms,
        last_tcp_v_ms,
        last_tile_rx_ms,
        true,
        0,
    )
}

/// Evaluates whether post-activation UDP video has genuinely stalled and should demote to TCP.
/// On a clean zero-loss direct LAN (`!via_relay && first_orphan_frag_ms == 0 && last_frag_ms <= last_v_ms && udp_loss_events == 0`),
/// pointer/click input on a static desktop area alone does NOT trigger `active_silence` demotion
/// (`fb_7b04c0e6` / Issue `#127`); an explicit unanswered keyframe/PLI request or real orphan
/// fragment / loss evidence is required.
#[allow(clippy::too_many_arguments)]
pub fn should_demote_udp_on_post_activation_drought_for_link(
    now_ms: u64,
    act_ms: u64,
    sub_ms: u64,
    last_v_ms: u64,
    last_frag_ms: u64,
    first_orphan_frag_ms: u64,
    last_input_ms: u64,
    last_keyframe_req_ms: u64,
    first_unanswered_req_ms: u64,
    last_tcp_v_ms: u64,
    last_tile_rx_ms: u64,
    via_relay: bool,
    udp_loss_events: u64,
) -> bool {
    if is_reliable_stream_video_active(now_ms, last_v_ms, last_tcp_v_ms) {
        return false;
    }
    let baseline_ms = act_ms.max(sub_ms);
    let frag_drought = last_v_ms > 0
        && now_ms.saturating_sub(last_v_ms) >= 2_500
        && first_orphan_frag_ms > 0
        && first_orphan_frag_ms >= last_v_ms
        && first_orphan_frag_ms >= baseline_ms
        && last_frag_ms > last_v_ms
        && last_frag_ms >= baseline_ms
        && now_ms.saturating_sub(last_frag_ms) <= 1_200
        && last_frag_ms.saturating_sub(first_orphan_frag_ms) >= 1_000;
    let clean_direct_no_loss = !via_relay
        && first_orphan_frag_ms == 0
        && last_frag_ms <= last_v_ms
        && udp_loss_events == 0;
    let last_req_ms = if clean_direct_no_loss {
        last_keyframe_req_ms
    } else {
        last_input_ms.max(last_keyframe_req_ms)
    };
    let tile_stream_alive = last_tile_rx_ms > 0
        && (last_tile_rx_ms >= last_req_ms || now_ms.saturating_sub(last_tile_rx_ms) <= 3_500);
    let effective_first_req_ms = if clean_direct_no_loss {
        last_keyframe_req_ms
    } else if first_unanswered_req_ms > last_v_ms && first_unanswered_req_ms <= last_req_ms {
        first_unanswered_req_ms
    } else {
        last_req_ms
    };
    let first_req_age_ms = now_ms.saturating_sub(effective_first_req_ms);
    let last_req_age_ms = now_ms.saturating_sub(last_req_ms);
    let active_silence = !tile_stream_alive
        && last_v_ms > 0
        && last_v_ms >= baseline_ms
        && now_ms.saturating_sub(last_v_ms) >= 3_000
        && last_req_ms > last_v_ms
        && last_req_ms >= baseline_ms
        && first_req_age_ms >= 1_500
        && last_req_age_ms <= 4_000;
    frag_drought || active_silence
}

const UDP_UNACTIVATED_REBIND_CAP: u32 = 3;
const UDP_REBIND_BACKOFF_MS: [u64; 4] = [2_000, 5_000, 15_000, 30_000];
const UDP_RECV_TIMEOUT_REBIND_COOLDOWN: Duration = Duration::from_secs(15);

#[inline]
fn is_udp_unreachable_or_refused(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::HostUnreachable
            | std::io::ErrorKind::NetworkUnreachable
            | std::io::ErrorKind::PermissionDenied
    ) || matches!(err.raw_os_error(), Some(111 | 113 | 101))
}

#[inline]
fn next_udp_rebind_backoff_ms(attempt_idx: u32) -> u64 {
    UDP_REBIND_BACKOFF_MS[(attempt_idx as usize).min(UDP_REBIND_BACKOFF_MS.len() - 1)]
}

#[inline]
fn should_attempt_udp_rebind(
    udp_activated_at_ms: u64,
    unactivated_rebind_attempts: u32,
    tcp_video_flowing: bool,
) -> bool {
    if udp_activated_at_ms == 0 {
        !tcp_video_flowing && unactivated_rebind_attempts < UDP_UNACTIVATED_REBIND_CAP
    } else {
        true
    }
}

/// Filters source addresses for unconnected client UDP sockets (used for IPv6 direct KRP-UDP so
/// SLAAC temporary privacy addresses on the same `/64` can deliver replies without `ECONNREFUSED`
/// while rejecting random off-link or mismatched-port spoofers before AEAD decryption).
fn should_accept_unconnected_udp_peer(
    src: std::net::SocketAddr,
    expected_peer: std::net::SocketAddr,
) -> bool {
    if src.port() != expected_peer.port() {
        return false;
    }
    match (src.ip().to_canonical(), expected_peer.ip().to_canonical()) {
        (std::net::IpAddr::V4(s4), std::net::IpAddr::V4(e4)) => s4 == e4,
        (std::net::IpAddr::V6(s6), std::net::IpAddr::V6(e6)) => {
            if s6 == e6 {
                return true;
            }
            let is_same_64_eligible = |ip: std::net::Ipv6Addr| -> bool {
                let s = ip.segments();
                crate::discovery::is_global_unicast_ipv6(ip)
                    || ((s[0] & 0xff00) == 0xfd00 && !(s[0] == 0xfd7a && s[1] == 0x115c))
            };
            is_same_64_eligible(s6)
                && is_same_64_eligible(e6)
                && s6.segments()[0..4] == e6.segments()[0..4]
        }
        _ => false,
    }
}

/// Gate for accepting an AEAD-verified `UDP_PKT_PROBE_ACK` from a peer address that may differ
/// from `expected_peer` (e.g. a multi-prefix IPv6 host replying from a different global unicast
/// `/64`). Rejects unauthenticated packets, privileged ports (`< 1024`), mismatched IPv4, and
/// non-global IPv6 mismatches (loopback, unspecified, multicast, link-local, ULA).
fn should_accept_verified_probe_ack_peer(
    expected_peer: std::net::SocketAddr,
    src: std::net::SocketAddr,
    aead_verified: bool,
) -> bool {
    if !aead_verified || src.port() < 1024 {
        return false;
    }
    match (src.ip().to_canonical(), expected_peer.ip().to_canonical()) {
        (std::net::IpAddr::V4(s4), std::net::IpAddr::V4(e4)) => s4 == e4,
        (std::net::IpAddr::V6(s6), std::net::IpAddr::V6(e6)) => {
            if s6 == e6 {
                return true;
            }
            crate::discovery::is_global_unicast_ipv6(s6)
                && crate::discovery::is_global_unicast_ipv6(e6)
        }
        _ => false,
    }
}

/// Builds a deduplicated, bounded (`<= 6`) list of valid (`>= 1024`) UDP ports for the
/// post-WS NAT44 `"krp.udp.punch.v1"` exchange, prioritizing STUN-reflexive/stride ports ahead
/// of `local_port`.
fn build_nat44_udp_punch_ports(local_port: u16, stun_ports: &[u16]) -> Vec<u16> {
    let mut out = Vec::with_capacity(6);
    for &p in stun_ports.iter().chain(std::iter::once(&local_port)) {
        if p >= 1024 && !out.contains(&p) {
            out.push(p);
            if out.len() >= 6 {
                break;
            }
        }
    }
    out
}

#[inline]
fn should_skip_pre_first_frame_stall_tick(
    act_ms: u64,
    last_frag_ms: u64,
    tcp_frames_rx: u64,
    tcp_frames_at_act: u64,
) -> bool {
    last_frag_ms < act_ms && tcp_frames_rx > tcp_frames_at_act
}

#[inline]
fn should_suppress_relay_pre_frame0_udp_blackhole_demote(
    via_relay: bool,
    last_frag_ms: u64,
    tcp_frames_rx: u64,
) -> bool {
    via_relay && last_frag_ms == 0 && tcp_frames_rx == 0
}

#[inline]
fn should_enable_striped_tcp_mode(via_relay: bool, opened_media_lanes: u8) -> bool {
    via_relay && opened_media_lanes > 1
}

#[inline]
pub fn is_macos_host_platform(host_platform: &str) -> bool {
    let lower = host_platform.trim().to_ascii_lowercase();
    lower.contains("macos") || lower.contains("darwin")
}

#[inline]
pub fn pre_first_frame_stall_tick_limit(
    via_relay: bool,
    current_demote_round: u8,
    last_frag_ms: u64,
    tcp_frames_rx: u64,
    host_is_macos: bool,
) -> u8 {
    if current_demote_round == 0 && last_frag_ms == 0 && tcp_frames_rx == 0 {
        if via_relay {
            9
        } else if host_is_macos {
            // Headless macOS hosts need ~3.5-4.5s to spin up CGVirtualDisplay + ScreenCaptureKit
            // + encode 4K HEVC Frame 0; 18 ticks (~5.94s) prevents false UDP blackhole demotion.
            18
        } else {
            10
        }
    } else {
        5
    }
}

/// RTT-aware PLI nudge interval for `wait_for_initial_video_frame` during silent P2P upgrade
/// (`fb_eb94befc`). Never drops below `650ms` on LAN, and scales `8 * RTT` clamped to `850..1400ms`
/// on WAN / higher-RTT links so selective NACK/RTX finishes recovering Frame-0 instead of triggering
/// a 300ms back-to-back 2K IDR storm.
#[inline]
pub fn silent_upgrade_initial_frame_pli_interval_ms(rtt_ms: u32, is_wan: bool) -> u64 {
    if !is_wan && rtt_ms < 25 {
        return 650;
    }
    u64::from(rtt_ms).saturating_mul(8).clamp(850, 1_400)
}

/// Computes the initial subscribe/quality FPS ceiling when cloning stream state onto an upgraded
/// direct transport leg (`fb_eb94befc`). LAN legs still lift freely to `>= 144fps` when allowed,
/// whereas WAN P2P legs stay gently capped at `<= 60fps` before Frame-0 completes so the host does
/// not blast an uncapped 144fps burst over cellular/WAN before QoS converges.
#[inline]
pub fn compute_cloned_stream_fps_for_upgrade(
    prev_fps: u32,
    upgraded_off_official_relay: bool,
    allow_high_fps_lift: bool,
    target_is_lan: bool,
) -> u32 {
    if !upgraded_off_official_relay {
        return prev_fps;
    }
    if target_is_lan {
        if allow_high_fps_lift {
            prev_fps.max(144)
        } else {
            prev_fps
        }
    } else if prev_fps == 0 {
        0
    } else {
        prev_fps.min(60)
    }
}

#[inline]
#[cfg_attr(not(test), allow(dead_code))]
fn udp_loss_pli_interval_ms(streak: u8) -> u64 {
    match streak {
        0 => 180,
        1 => 400,
        _ => 800,
    }
}

/// RTT-aware UDP-loss PLI backoff (`fb_94ee07d0`): preserves snappy `180/400/800ms` on LAN
/// (`< 25ms` RTT) while scaling to `450..3000ms` on 5G/WAN P2P (`>= 25ms` RTT) so selective
/// NACK/RTX finishes recovering dropped packets instead of blasting 1+ giant 2K IDR per second.
#[inline]
fn udp_loss_pli_interval_ms_for_rtt(streak: u8, eff_rtt_ms: u32) -> u64 {
    if eff_rtt_ms < 25 {
        return udp_loss_pli_interval_ms(streak);
    }
    let rtt = u64::from(eff_rtt_ms);
    match streak {
        0 => rtt.saturating_mul(5).clamp(450, 1_000),
        1 => rtt.saturating_mul(10).clamp(900, 1_800),
        _ => rtt.saturating_mul(16).clamp(1_600, 3_000),
    }
}

/// Exponential backoff interval for `udp://`-only post-activation drought PLI recovery
/// (`fb_94ee07d0`): prevents the 330ms blackhole watchdog from spamming 3 PLIs/sec into a
/// congested WAN P2P link when `C4.2` forbids demoting into `UdpReliableStream`.
pub fn should_emit_udp_only_drought_pli(now_ms: u64, last_pli_ms: u64, streak: u8) -> bool {
    if last_pli_ms == 0 {
        return true;
    }
    let min_interval_ms = match streak {
        0 => 1_200,
        1 => 2_000,
        _ => 3_000,
    };
    now_ms.saturating_sub(last_pli_ms) >= min_interval_ms
}

#[inline]
#[cfg_attr(not(test), allow(dead_code))]
fn should_request_no_progress_pli(consecutive_no_progress: u32, stall_elapsed: Duration) -> bool {
    (consecutive_no_progress >= 3 && stall_elapsed >= Duration::from_millis(40))
        || stall_elapsed >= Duration::from_millis(250)
}

/// RTT- & in-flight-aware `no_progress` PLI trigger (`fb_94ee07d0`): on WAN (`>= 25ms` RTT) when
/// an older predecessor frame is still actively in-flight in `UdpVideoReassembler` awaiting NACK/RTX,
/// wait `>= 3 * RTT` (`220..600ms`) so NACK can complete before escalating to a full IDR PLI.
#[inline]
fn should_request_no_progress_pli_for_rtt(
    consecutive_no_progress: u32,
    stall_elapsed: Duration,
    eff_rtt_ms: u32,
    has_inflight_recovery: bool,
) -> bool {
    if eff_rtt_ms < 25 {
        return should_request_no_progress_pli(consecutive_no_progress, stall_elapsed);
    }
    let min_wait_ms = if has_inflight_recovery {
        u64::from(eff_rtt_ms).saturating_mul(3).clamp(220, 600)
    } else {
        u64::from(eff_rtt_ms).saturating_mul(2).clamp(160, 400)
    };
    (consecutive_no_progress >= 3 && stall_elapsed >= Duration::from_millis(min_wait_ms))
        || stall_elapsed >= Duration::from_millis(min_wait_ms.saturating_add(180))
}

fn compute_client_udp_demote_until_ms(via_relay: bool, now_ms: u64, next_round: u8) -> u64 {
    if via_relay {
        if next_round >= 2 {
            u64::MAX
        } else {
            now_ms.saturating_add(CLIENT_UDP_ROUND1_COOLDOWN_MS)
        }
    } else {
        match next_round {
            0 | 1 => now_ms.saturating_add(CLIENT_UDP_ROUND1_COOLDOWN_MS),
            2 => now_ms.saturating_add(60_000),
            3 => now_ms.saturating_add(120_000),
            4 => now_ms.saturating_add(300_000),
            5 => now_ms.saturating_add(600_000),
            _ => u64::MAX,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct UdpDemoteRecoveryTrack {
    demote_round: u8,
    healthy_since_ms: Option<u64>,
}

impl UdpDemoteRecoveryTrack {
    fn on_inactive(&mut self) {
        self.healthy_since_ms = None;
    }

    fn on_demote(&mut self, via_relay: bool, now_ms: u64) -> (u8, u64) {
        self.healthy_since_ms = None;
        self.demote_round = self.demote_round.saturating_add(1);
        let until_ms = compute_client_udp_demote_until_ms(via_relay, now_ms, self.demote_round);
        (self.demote_round, until_ms)
    }

    fn on_healthy_udp_frame(&mut self, now_ms: u64, last_v_ms: u64) -> bool {
        let since = *self.healthy_since_ms.get_or_insert(last_v_ms.max(1));
        if self.demote_round > 0
            && now_ms.saturating_sub(since) >= CLIENT_UDP_HEALTHY_RESET_MS
        {
            self.demote_round = 0;
            return true;
        }
        false
    }
}

#[inline]
fn is_udp_video_demoted_at(demoted_until_ms: u64, now_ms: u64) -> bool {
    now_ms < demoted_until_ms
}

#[inline]
fn should_skip_udp_rebind(demoted_until_ms: u64, now_ms: u64) -> bool {
    demoted_until_ms == u64::MAX || now_ms < demoted_until_ms
}

#[inline]
/// Records the earliest unanswered active input/keyframe request after `last_v_ms` so continuous
/// rapid scrolling does not indefinitely reset the `active_silence` UDP drought watchdog.
fn note_first_unanswered_req_ms(
    first_unanswered_req_ms: &AtomicU64,
    last_v_ms: u64,
    now_ms: u64,
) {
    if now_ms <= last_v_ms {
        return;
    }
    let mut cur = first_unanswered_req_ms.load(Ordering::Relaxed);
    while cur <= last_v_ms {
        match first_unanswered_req_ms.compare_exchange_weak(
            cur,
            now_ms,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => break,
            Err(next) => cur = next,
        }
    }
}

#[inline]
/// Updates `last_input_sent_ms` only for non-hover input so passive mouse movement over a
/// static desktop (where local-cursor mode emits 0 video frames) does not arm the UDP drought
/// watchdog and falsely demote healthy LAN UDP to TCP. Returns `(is_udp_hover, is_active_input)`.
fn update_input_activity_classify(
    packet: &KrpInputPacket,
    last_dispatched_mouse_buttons: &AtomicU8,
    last_input_sent_ms: &AtomicU64,
    now_ms: u64,
) -> (bool, bool) {
    let (is_udp_hover, is_passive_hover) =
        update_and_classify_hover_activity(packet, last_dispatched_mouse_buttons);
    let is_active_input = !is_passive_hover;
    if is_active_input {
        last_input_sent_ms.store(now_ms, Ordering::Relaxed);
    }
    (is_udp_hover, is_active_input)
}

#[cfg(test)]
#[inline]
fn update_input_activity_and_is_pure_hover(
    packet: &KrpInputPacket,
    last_dispatched_mouse_buttons: &AtomicU8,
    last_input_sent_ms: &AtomicU64,
    now_ms: u64,
) -> bool {
    update_input_activity_classify(packet, last_dispatched_mouse_buttons, last_input_sent_ms, now_ms).0
}

#[cfg(test)]
fn update_and_classify_pure_hover_input(
    packet: &KrpInputPacket,
    last_dispatched_mouse_buttons: &AtomicU8,
) -> bool {
    update_and_classify_hover_activity(packet, last_dispatched_mouse_buttons).0
}

/// Returns `(is_udp_hover, is_passive_hover)`:
/// - `is_udp_hover`: eligible for lossy UDP fast-path (absolute `relative: false`, `0 -> 0`).
/// - `is_passive_hover`: exempted from arming `last_input_sent_ms` / `active_silence` watchdog
///   (both absolute and relative hover when `buttons == 0 && prev_buttons == 0`).
fn update_and_classify_hover_activity(
    packet: &KrpInputPacket,
    last_dispatched_mouse_buttons: &AtomicU8,
) -> (bool, bool) {
    match packet {
        KrpInputPacket::PointerMouse {
            relative: false,
            buttons,
            ..
        } => {
            let prev = last_dispatched_mouse_buttons.swap(*buttons, Ordering::AcqRel);
            let is_hover = *buttons == 0 && prev == 0;
            (is_hover, is_hover)
        }
        KrpInputPacket::PointerMouse {
            relative: true,
            buttons,
            ..
        } => {
            let prev = last_dispatched_mouse_buttons.swap(*buttons, Ordering::AcqRel);
            // Relative hover stays on reliable TCP so deltas are never lost/reordered, yet must
            // not arm the `active_silence` UDP drought watchdog on a static desktop.
            (false, *buttons == 0 && prev == 0)
        }
        KrpInputPacket::ReleaseAll => {
            last_dispatched_mouse_buttons.store(0, Ordering::Release);
            (false, false)
        }
        _ => (false, false),
    }
}

#[inline]
fn can_use_udp_fast_path_for_hover(
    transport_kind: TransportPathKind,
    udp_active: bool,
    demoted_until_ms: u64,
    now_ms: u64,
) -> bool {
    transport_kind == TransportPathKind::DirectP2p
        && udp_active
        && !should_skip_udp_rebind(demoted_until_ms, now_ms)
}

#[inline]
fn should_attach_udp_loss_hint_for_keyframe(
    udp_active: bool,
    demoted_until_ms: u64,
    act_ms: u64,
    baseline_ms: u64,
    last_v_ms: u64,
    last_frag_ms: u64,
    now_ms: u64,
) -> bool {
    if !udp_active || should_skip_udp_rebind(demoted_until_ms, now_ms) {
        return false;
    }
    let pre_first_frame_loss = act_ms > 0
        && last_v_ms < baseline_ms
        && ((last_frag_ms >= baseline_ms && now_ms.saturating_sub(baseline_ms) >= 1_200)
            || now_ms.saturating_sub(baseline_ms) >= 2_200);
    let mid_stream_stall =
        last_v_ms >= baseline_ms && last_v_ms > 0 && now_ms.saturating_sub(last_v_ms) >= 1_500;
    pre_first_frame_loss || mid_stream_stall
}

#[inline]
fn should_attach_preconfirm_pli_loss_hint(
    is_shared_udp_session: bool,
    last_frag_ms: u64,
    baseline_ms: u64,
) -> bool {
    is_shared_udp_session && last_frag_ms > 0 && last_frag_ms >= baseline_ms
}

impl KrpRemoteClient {
    pub fn current_host_name(&self) -> String {
        self.live_host_name
            .read()
            .ok()
            .map(|g| g.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.host_name.clone())
    }

    pub fn host_info_revision(&self) -> u64 {
        self.host_info_rev.load(Ordering::SeqCst)
    }

    pub fn update_host_name(&self, next_name: &str) -> bool {
        let trimmed = next_name.trim();
        if trimmed.is_empty() {
            return false;
        }
        if let Ok(mut g) = self.live_host_name.write() {
            if *g == trimmed {
                return false;
            }
            *g = trimmed.to_owned();
            self.host_info_rev.fetch_add(1, Ordering::SeqCst);
            return true;
        }
        false
    }

    pub async fn connect(
        addr: &str,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
    ) -> Result<Arc<Self>, String> {
        Self::connect_with_account(
            addr,
            client_name,
            client_platform,
            security_pin,
            account_token,
            None,
        )
        .await
    }

    pub async fn connect_with_account(
        addr: &str,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
    ) -> Result<Arc<Self>, String> {
        Self::connect_internal(
            addr,
            false,
            TransportPathKind::DirectP2p,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
        )
        .await
    }

    pub async fn connect_with_pinned_host_key(
        addr: &str,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        expected_host_pubkey_hex: Option<&str>,
    ) -> Result<Arc<Self>, String> {
        let cli = Self::connect(addr, client_name, client_platform, security_pin, account_token).await?;
        if let Some(expected) = expected_host_pubkey_hex {
            let trimmed = expected.trim();
            if !trimmed.is_empty()
                && let Err(err) = cli.verify_pinned_host_identity(trimmed) {
                    cli.disconnect();
                    return Err(err);
                }
        }
        Ok(cli)
    }

    pub fn verify_pinned_host_identity(&self, expected_pubkey_hex: &str) -> Result<(), String> {
        let expected = expected_pubkey_hex.trim().to_ascii_lowercase();
        if expected.is_empty() {
            return Ok(());
        }
        match self.host_identity_pubkey_hex.as_deref() {
            Some(actual) if actual.trim().eq_ignore_ascii_case(&expected) => Ok(()),
            Some(actual) => Err(format!(
                "HOST_IDENTITY_MISMATCH: expected pinned host key {expected}, got {actual}"
            )),
            None => Err(
                "HOST_IDENTITY_MISMATCH: host did not present an Ed25519 identity signature".into(),
            ),
        }
    }

    /// Connects through a `KuKu Cloud` or self-hosted relay WebSocket URL (`ws://host:port/v1/relay/{id}?role=controller&token=...`).
    pub async fn connect_via_relay(
        relay_ws_url: &str,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
    ) -> Result<Arc<Self>, String> {
        Self::connect_via_relay_with_kind(
            relay_ws_url,
            TransportPathKind::OfficialRelay,
            client_name,
            client_platform,
            security_pin,
            account_token,
        )
        .await
    }

    pub async fn connect_via_relay_with_kind(
        relay_ws_url: &str,
        transport_kind: TransportPathKind,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
    ) -> Result<Arc<Self>, String> {
        Self::connect_via_relay_with_account(
            relay_ws_url,
            transport_kind,
            client_name,
            client_platform,
            security_pin,
            account_token,
            None,
        )
        .await
    }

    pub async fn connect_via_relay_with_account(
        relay_ws_url: &str,
        transport_kind: TransportPathKind,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
    ) -> Result<Arc<Self>, String> {
        Self::connect_internal(
            relay_ws_url,
            true,
            transport_kind,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
        )
        .await
    }

    pub(crate) async fn connect_probe_with_account(
        addr: &str,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
    ) -> Result<KrpProbeStage, String> {
        Box::pin(Self::connect_probe_internal_unboxed(
            addr,
            false,
            TransportPathKind::DirectP2p,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn connect_probe_over_ws_stream(
        addr: &str,
        ws_upgrade: crate::ws::WsUpgrade,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
    ) -> Result<KrpProbeStage, String> {
        Box::pin(Self::connect_probe_on_ws_upgrade_unboxed(
            addr,
            false,
            TransportPathKind::DirectP2p,
            ws_upgrade,
            false,
            None,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
            None,
            true,
            None,
            None,
        ))
        .await
    }

    pub(crate) async fn connect_probe_via_relay_with_account(
        relay_ws_url: &str,
        transport_kind: TransportPathKind,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
    ) -> Result<KrpProbeStage, String> {
        Self::connect_probe_via_relay_with_account_and_wait(
            relay_ws_url,
            transport_kind,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn connect_probe_via_relay_with_account_and_wait(
        relay_ws_url: &str,
        transport_kind: TransportPathKind,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
        e2ee_wait_override: Option<Duration>,
    ) -> Result<KrpProbeStage, String> {
        Box::pin(Self::connect_probe_with_options_unboxed(
            relay_ws_url,
            true,
            transport_kind,
            None,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
            None,
            true,
            None,
            e2ee_wait_override,
        ))
        .await
    }

    /// Connects directly or via relay with optional `HostUpdatingHandoff` single-use `handoff_token`
    /// resume (`v0.1.8.0071+`, `docs/18`).
    #[allow(clippy::too_many_arguments)]
    pub async fn connect_probe_with_handoff(
        endpoint: &str,
        host_id_hint: Option<&str>,
        client_id: &str,
        client_name: &str,
        security_pin: Option<&str>,
        account_token: Option<&str>,
        account_user_id: Option<&str>,
        account_lease: Option<&kuku_proto::DeviceMeshLease>,
        allow_pin_prompt_on_mismatch: bool,
        handoff_token: Option<&str>,
        timeout_secs: u64,
    ) -> Result<Arc<Self>, KrpError> {
        let ep = endpoint.trim().to_owned();
        let hint = host_id_hint
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let cid = client_id.to_owned();
        let cname = client_name.to_owned();
        let pin = security_pin.map(str::to_owned);
        let tok = account_token.map(str::to_owned);
        let uid = account_user_id.map(str::to_owned);
        let lease_owned = account_lease.cloned();
        let handoff_owned = handoff_token.map(str::to_owned);
        let wait_secs = timeout_secs.max(1);

        Box::pin(async move {
            let is_self_relay = ep.contains("/v1/self-relay");
            let is_official_relay = ep.contains("/v1/relay");
            let via_relay = is_self_relay || is_official_relay;
            let transport_kind = if is_self_relay {
                TransportPathKind::SelfHostedRelay
            } else if is_official_relay {
                TransportPathKind::OfficialRelay
            } else {
                TransportPathKind::DirectP2p
            };
            let client_platform = if cfg!(target_os = "ios") {
                "ios"
            } else if cfg!(target_os = "android") {
                "android"
            } else {
                std::env::consts::OS
            };

            let inner = async {
                let stage = Self::connect_probe_with_options_unboxed(
                    &ep,
                    via_relay,
                    transport_kind,
                    Some(&cid),
                    &cname,
                    client_platform,
                    pin,
                    tok,
                    uid,
                    lease_owned,
                    allow_pin_prompt_on_mismatch,
                    handoff_owned.as_deref(),
                    None,
                )
                .await?;

                let client = match stage {
                    KrpProbeStage::Ready(c) => c,
                    KrpProbeStage::AuthPending(p) => {
                        if !allow_pin_prompt_on_mismatch {
                            drop(p);
                            return Err(
                                "pin_or_token_required: handoff resume requires PIN verification"
                                    .to_owned(),
                            );
                        }
                        Box::pin(p.await_welcome()).await?
                    }
                };
                if let Some(ref exp_hid) = hint
                    && client.host_id != *exp_hid
                {
                    client.disconnect();
                    return Err(format!(
                        "HOST_IDENTITY_MISMATCH: expected {exp_hid}, got {}",
                        client.host_id
                    ));
                }
                Ok::<Arc<Self>, String>(client)
            };

            let scoped = Box::pin(crate::cloud::with_expected_target_host_id(
                hint.clone().unwrap_or_default(),
                inner,
            ));

            match tokio::time::timeout(Duration::from_secs(wait_secs), scoped).await {
                Ok(Ok(client)) => Ok(client),
                Ok(Err(err)) => Err(map_connect_error_to_krp_error(err)),
                Err(_) => Err(KrpError::Protocol(format!(
                    "KRP handoff connect timed out after {wait_secs}s"
                ))),
            }
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_internal(
        endpoint: &str,
        via_relay: bool,
        transport_kind: TransportPathKind,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
    ) -> Result<Arc<Self>, String> {
        // Heap-box the full KRP WebSocket + X25519 E2EE + RPC handshake state machine so
        // callers (`smart_connect_mesh_node`, relay failover, and Android's 1 MiB IPC thread)
        // never materialize large nested futures on the stack.
        Box::pin(async move {
            let stage = Self::connect_probe_internal_unboxed(
                endpoint,
                via_relay,
                transport_kind,
                client_name,
                client_platform,
                security_pin,
                account_token,
                account_user_id,
            )
            .await?;
            stage.finish().await
        })
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_probe_internal_unboxed(
        endpoint: &str,
        via_relay: bool,
        transport_kind: TransportPathKind,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
    ) -> Result<KrpProbeStage, String> {
        Self::connect_probe_with_options_unboxed(
            endpoint,
            via_relay,
            transport_kind,
            None,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
            None,
            true,
            None,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_probe_with_options_unboxed(
        endpoint: &str,
        via_relay: bool,
        transport_kind: TransportPathKind,
        client_id_override: Option<&str>,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
        account_lease_override: Option<kuku_proto::DeviceMeshLease>,
        interactive_auth: bool,
        handoff_token: Option<&str>,
        e2ee_wait_override: Option<Duration>,
    ) -> Result<KrpProbeStage, String> {
        let ws_pair = crate::ws::client_ws_connect_with_route(endpoint, "/krp", false)
            .await
            .map_err(|err| format!("failed to connect to {endpoint}: {err}"))?;
        Self::connect_probe_on_ws_upgrade_unboxed(
            endpoint,
            via_relay,
            transport_kind,
            ws_pair.0,
            ws_pair.1,
            client_id_override,
            client_name,
            client_platform,
            security_pin,
            account_token,
            account_user_id,
            account_lease_override,
            interactive_auth,
            handoff_token,
            e2ee_wait_override,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn connect_probe_on_ws_upgrade_unboxed(
        endpoint: &str,
        via_relay: bool,
        transport_kind: TransportPathKind,
        ws_upgrade: crate::ws::WsUpgrade,
        via_proxy: bool,
        client_id_override: Option<&str>,
        client_name: &str,
        client_platform: &str,
        security_pin: Option<String>,
        account_token: Option<String>,
        account_user_id: Option<String>,
        account_lease_override: Option<kuku_proto::DeviceMeshLease>,
        interactive_auth: bool,
        handoff_token: Option<&str>,
        e2ee_wait_override: Option<Duration>,
    ) -> Result<KrpProbeStage, String> {
        let attempt_id = current_connect_attempt_id().unwrap_or_else(|| {
            format!("att_{}", &uuid::Uuid::new_v4().simple().to_string()[..16])
        });
        let (stream, leftover, relay_caps) = ws_upgrade;
        let peer = ConnectedPeer {
            addr: ws_stream_peer_addr(&stream),
            local_ip: stream
                .local_addr()
                .map(|sa| sa.ip().to_canonical())
                .filter(|ip| !ip.is_unspecified()),
            via_proxy,
            peer_different_wan: AtomicBool::new(false),
            peer_same_wan: AtomicBool::new(false),
        };
        let shared_udp_transport = stream.shared_client_udp();
        let (mut reader, mut writer) = tokio::io::split(stream);

        let mut rx_buf = leftover;
        let mut rx_frag: Option<(u8, Vec<u8>)> = None;
        let mut chunk = vec![0u8; 65_536];
        let mut security_pin = security_pin;

        let host_str = endpoint
            .trim()
            .trim_start_matches("ws://")
            .trim_start_matches("wss://")
            .trim_start_matches("udp://")
            .trim_start_matches("tcp://")
            .split(['/', '?'])
            .next()
            .unwrap_or("");
        let is_physical_lan_endpoint = !via_relay && {
            let resolved_ip = peer.addr.map(|sa| sa.ip()).or_else(|| {
                host_str
                    .parse::<std::net::SocketAddr>()
                    .map(|sa| sa.ip())
                    .ok()
                    .or_else(|| host_str.parse::<std::net::IpAddr>().ok())
            });
            match resolved_ip {
                Some(std::net::IpAddr::V4(v4)) => {
                    v4.is_loopback() || crate::discovery::is_ipv4_on_local_lan(v4)
                }
                Some(std::net::IpAddr::V6(v6)) => {
                    if let Some(mapped_v4) = v6.to_ipv4_mapped() {
                        mapped_v4.is_loopback()
                            || crate::discovery::is_ipv4_on_local_lan(mapped_v4)
                    } else {
                        v6.is_loopback()
                            || crate::discovery::is_endpoint_on_local_lan(host_str, false)
                    }
                }
                None => crate::discovery::is_endpoint_on_local_lan(host_str, false),
            }
        };
        let is_lan_endpoint = is_physical_lan_endpoint;
        let is_relay_or_proxied =
            via_relay || transport_kind != TransportPathKind::DirectP2p || peer.via_proxy;
        let is_lan_direct_for_cipher = !is_relay_or_proxied
            && (peer
                .classify_direct_network(via_relay, transport_kind)
                .is_some_and(DirectNetwork::is_lan)
                || is_lan_endpoint);
        let p2p_cfg = crate::p2p_config::snapshot();
        let requested_direct_cipher = kuku_proto::DirectCipherMode::resolve_effective(
            is_relay_or_proxied,
            p2p_cfg.direct_encryption_mode,
            is_lan_direct_for_cipher,
            p2p_cfg.allow_wan_p2p_unencrypted,
            kuku_proto::DirectCipherMode::None,
        );
        let e2ee_wait = if let Some(custom) = e2ee_wait_override {
            custom
        } else if via_relay {
            Duration::from_secs(8)
        } else if is_lan_endpoint {
            Duration::from_secs(4)
        } else {
            Duration::from_secs(8)
        };
        let (mut e2ee_tx, mut e2ee_rx, e2ee_tid, tid_val) = {
            let (hs, init_frame) = crate::e2ee::E2eeClientHandshake::start()?;
            // S04: Bound E2EE handshake write with 5s timeout so a half-open TCP socket never hangs.
            tokio::time::timeout(
                Duration::from_secs(5),
                write_ws_frame(&mut writer, 0x2, &init_frame, true),
            )
            .await
            .map_err(|_| "E2EE handshake init send timeout".to_owned())?
            .map_err(|e| format!("E2EE handshake init send error: {e}"))?;
            let mut saw_any_peer_frame = false;
            let mut resent_init = false;
            let resend_at = tokio::time::Instant::now() + Duration::from_millis(1500);
            let wait_res = tokio::time::timeout(e2ee_wait, async {
                loop {
                    while let Some(frame) =
                        try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag).map_err(|e| e.to_string())?
                    {
                        match frame {
                            WsFrame::Binary(b) => {
                                saw_any_peer_frame = true;
                                return Ok::<Vec<u8>, String>(b);
                            }
                            WsFrame::Text(_) => {
                                return Err(
                                    "E2EE_REQUIRED: rejected unencrypted plaintext frame during E2EE handshake"
                                        .to_owned(),
                                );
                            }
                            WsFrame::Ping(p) => {
                                let _ = write_ws_frame(&mut writer, 0xA, &p, true).await;
                            }
                            WsFrame::Pong(_) => {}
                            WsFrame::Close(payload) => {
                                return Err(classify_ws_close_during_handshake(
                                    &payload,
                                    "E2EE handshake",
                                ));
                            }
                        }
                    }
                    // S04: If no peer frame arrived by t=1.5s (e.g. relay room pairing race where
                    // controller entered before host), idempotently resend `[0x7E, 0x01]` once.
                    let n = if !resent_init && !saw_any_peer_frame {
                        tokio::select! {
                            res = reader.read(&mut chunk) => res.map_err(|e| e.to_string())?,
                            _ = tokio::time::sleep_until(resend_at) => {
                                resent_init = true;
                                let _ = tokio::time::timeout(
                                    Duration::from_secs(2),
                                    write_ws_frame(&mut writer, 0x2, &init_frame, true),
                                )
                                .await;
                                continue;
                            }
                        }
                    } else {
                        reader.read(&mut chunk).await.map_err(|e| e.to_string())?
                    };
                    if n == 0 {
                        return Err("connection closed during E2EE handshake".into());
                    }
                    rx_buf.extend_from_slice(&chunk[..n]);
                }
            })
            .await;
            match wait_res {
                Ok(Ok(host_accept)) => {
                    let (mut tx_c, mut rx_c, tid) = hs.finish(&host_accept)?;
                    if is_relay_or_proxied {
                        tx_c.lock_relay_full_only();
                        rx_c.lock_relay_full_only();
                    }
                    (Some(tx_c), Some(rx_c), Some(tid), tid)
                }
                Ok(Err(err)) => {
                    if let Some(ref mut raw_secret) = security_pin {
                        crate::e2ee::zeroize_string(raw_secret);
                    }
                    return Err(err);
                }
                Err(_) => {
                    if let Some(ref mut raw_secret) = security_pin {
                        crate::e2ee::zeroize_string(raw_secret);
                    }
                    let saw_peer_traffic =
                        saw_any_peer_frame || rx_frag.is_some() || !rx_buf.is_empty();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "net.connect",
                        &format!(
                            "E2EE handshake wait expired via_relay={via_relay} saw_peer_frame={saw_peer_traffic} endpoint={host_str}"
                        ),
                    );
                    if !saw_peer_traffic {
                        if via_relay {
                            return Err(
                                "REMOTE_RPC_TIMED_OUT: waiting for remote host relay handshake timed out"
                                    .to_owned(),
                            );
                        }
                        return Err(
                            "REMOTE_RPC_TIMED_OUT: remote host did not respond to E2EE handshake"
                                .to_owned(),
                        );
                    }
                    return Err(
                        "E2EE_REQUIRED: E2EE handshake timed out after partial/non-handshake traffic (plaintext KRP fallback is strictly forbidden)"
                            .to_owned(),
                    );
                }
            }
        };

        let wire_account_token = if !via_relay && endpoint.trim().starts_with("wss://") {
            account_token
        } else {
            // Never transmit long-lived Cloud bearer tokens over LAN ws:// or across relay servers.
            None
        };
        let pin_channel_binding_hex = security_pin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| crate::e2ee::compute_pin_channel_binding(&tid_val, s));
        if let Some(ref mut raw_secret) = security_pin {
            crate::e2ee::zeroize_string(raw_secret);
        }
        let expected_target_hid = crate::cloud::current_expected_target_host_id();
        let cached_reconn = expected_target_hid
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|hid| lookup_cached_reconnect_ticket(&format!("hid:{hid}")))
            .or_else(|| {
                let clean_ep = endpoint.trim();
                if !via_relay && !clean_ep.is_empty() && !clean_ep.contains('?') {
                    lookup_cached_reconnect_ticket(&format!("ep:{clean_ep}"))
                } else {
                    None
                }
            });
        let probed_reconn_ticket = cached_reconn.clone();
        let wire_reconnect_ticket = cached_reconn.map(|raw_t| {
            let bound = crate::e2ee::compute_pin_channel_binding(&tid_val, &raw_t);
            format!("{raw_t}:{bound}")
        });
        let client_id = client_id_override
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(active_controller_device_id)
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let ctrl_kp = crate::e2ee::active_controller_identity();
        let controller_pubkey_hex = Some(ctrl_kp.pubkey_hex());
        let controller_transcript_sig_hex = Some(ctrl_kp.sign_transcript(&tid_val, &client_id));

        // Always attach `active_cloud_lease()` when valid at `now_epoch_ms()` — even on Self-Hosted
        // room or private Peer ID paths — upgrading `account_user_id` to `Some(lease.user_id)`!
        let valid_lease = account_lease_override
            .or_else(crate::cloud::active_cloud_lease)
            .filter(|l| l.is_valid_at(crate::cloud::now_epoch_ms()));
        let effective_account_uid = match (&valid_lease, account_user_id) {
            (Some(l), None) => Some(l.user_id.clone()),
            (Some(l), Some(ref u)) if u.starts_with("private:") || u == &l.user_id => {
                Some(l.user_id.clone())
            }
            (_, other) => other,
        };
        let account_lease = valid_lease
            .filter(|l| effective_account_uid.as_deref() == Some(l.user_id.as_str()))
            .map(Box::new);
        let clean_handoff_token = handoff_token
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let hello_flags = kuku_proto::KRP_HELLO_FLAG_SUPPORTS_HANDOFF
            | KRP_HELLO_FLAG_LARGE_UDP_FRAGS
            | kuku_proto::KRP_HELLO_FLAG_DIRECT_MULTI_LANE
            | kuku_proto::KRP_HELLO_FLAG_INBAND_PATH_MIGRATION
            | kuku_proto::KRP_HELLO_FLAG_COORDINATED_UDP_SYNC
            | if clean_handoff_token.is_some() {
                kuku_proto::KRP_HELLO_FLAG_HANDOFF_RESUME
            } else if is_current_connect_auto_reconnect() {
                KRP_HELLO_FLAG_AUTO_RECONNECT
            } else {
                KRP_HELLO_FLAG_USER_INITIATED
            };

        let has_sent_pin_proof = pin_channel_binding_hex.is_some();
        let hello = KrpRpcRequest::Hello {
            client_id,
            client_name: client_name.to_owned(),
            client_platform: client_platform.to_owned(),
            // Plaintext `security_pin` is NEVER transmitted over any KRP link; only `pin_channel_binding_hex` is sent.
            security_pin: None,
            account_token: wire_account_token,
            account_user_id: effective_account_uid,
            pin_channel_binding_hex,
            reconnect_ticket: wire_reconnect_ticket,
            controller_pubkey_hex,
            controller_transcript_sig_hex,
            trust_this_device: Some(true),
            account_lease,
            interactive_auth,
            hello_flags,
            handoff_token: clean_handoff_token,
            preferred_direct_cipher: Some(requested_direct_cipher),
            expected_host_id: expected_target_hid
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned),
            totp_channel_binding_hex: None,
        };
        let pin_hello_gate = if has_sent_pin_proof {
            current_explicit_pin_hello_gate()
        } else {
            None
        };
        let _pin_hello_permit = match pin_hello_gate.as_ref() {
            Some(gate) => {
                let permit = gate.sem.acquire().await.ok();
                if let Some(prev_err) = gate.take_fatal_auth_err() {
                    let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
                    return Err(prev_err);
                }
                permit
            }
            None => None,
        };
        let hello_json = serde_json::to_string(&hello).map_err(|e| e.to_string())?;
        let t_hello = std::time::Instant::now();
        if let Some(ref mut cipher) = e2ee_tx {
            let sealed = cipher.seal(crate::e2ee::E2EE_INNER_TEXT, hello_json.as_bytes())?;
            write_ws_frame(&mut writer, 0x2, &sealed, true)
                .await
                .map_err(|e| format!("encrypted handshake send error: {e}"))?;
        } else {
            write_ws_frame(&mut writer, 0x1, hello_json.as_bytes(), true)
                .await
                .map_err(|e| format!("handshake send error: {e}"))?;
        }

        let first_msg = tokio::time::timeout(Duration::from_secs(34), async {
            loop {
                while let Some(frame) =
                    try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag).map_err(|e| e.to_string())?
                {
                    match frame {
                        WsFrame::Ping(p) => {
                            let _ = write_ws_frame(&mut writer, 0xA, &p, true).await;
                        }
                        WsFrame::Close(payload) => {
                            return Err(classify_ws_close_during_handshake(
                                &payload,
                                "KRP handshake",
                            ));
                        }
                        WsFrame::Binary(b) if e2ee_rx.is_some() => {
                            let (inner_op, plain) = e2ee_rx
                                .as_mut()
                                .expect("e2ee_rx present")
                                .open(&b)?;
                            if inner_op == crate::e2ee::E2EE_INNER_TEXT {
                                let t = String::from_utf8(plain).map_err(|e| e.to_string())?;
                                let parsed: KrpRpcMessage =
                                    serde_json::from_str(&t).map_err(|e| e.to_string())?;
                                return Ok::<KrpRpcMessage, String>(parsed);
                            }
                        }
                        WsFrame::Text(_) => {
                            return Err(
                                "E2EE_REQUIRED: rejected unencrypted text frame on E2EE relay session"
                                    .into(),
                            );
                        }
                        _ => {}
                    }
                }
                let n = reader.read(&mut chunk).await.map_err(|e| e.to_string())?;
                if n == 0 {
                    return Err("connection closed during handshake".into());
                }
                rx_buf.extend_from_slice(&chunk[..n]);
            }
        })
        .await
        .map_err(|_| "REMOTE_RPC_TIMED_OUT: KRP handshake timed out".to_owned())??;
        let handshake_rtt_ms = t_hello.elapsed().as_millis().min(u32::MAX as u128) as u32;

        match first_msg {
            KrpRpcMessage::AuthPending {
                host_id,
                host_name,
                request_id,
                timeout_secs,
                credential_accepted,
                manual_approval_active,
                host_totp_mode,
            } => {
                if !credential_accepted {
                    clear_cached_reconnect_ticket_if_matches(
                        endpoint,
                        &host_id,
                        probed_reconn_ticket.as_deref(),
                    );
                    if let Some(ref exp_hid) = expected_target_hid {
                        clear_cached_reconnect_ticket_if_matches(
                            endpoint,
                            exp_hid,
                            probed_reconn_ticket.as_deref(),
                        );
                    }
                }
                if let Some(expected_hid) = expected_target_hid {
                    let clean_exp = expected_hid.trim();
                    if !clean_exp.is_empty() && host_id != clean_exp {
                        let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
                        return Err(format!(
                            "HOST_IDENTITY_MISMATCH: 目标设备标识不匹配（期望 {clean_exp}，实际 {host_id}）"
                        ));
                    }
                }
                Ok(KrpProbeStage::AuthPending(Box::new(PendingKrpHandshake {
                    attempt_id,
                    endpoint: endpoint.to_owned(),
                    via_relay,
                    is_lan_endpoint,
                    peer,
                    transport_kind,
                    requested_direct_cipher,
                    shared_udp_transport,
                    relay_caps,
                    reader,
                    writer,
                    rx_buf,
                    rx_frag,
                    chunk,
                    e2ee_tx,
                    e2ee_rx,
                    e2ee_tid,
                    tid_val,
                    handshake_rtt_ms,
                    host_id,
                    host_name,
                    request_id,
                    timeout_secs,
                    credential_accepted,
                    manual_approval_active,
                    host_totp_mode,
                })))
            }
            KrpRpcMessage::Error { code, message } => {
                if code == "pin_or_token_required"
                    || code == "invalid_pin_or_token"
                    || message.contains("pin_or_token_required")
                    || message.contains("invalid_pin_or_token")
                {
                    clear_cached_reconnect_ticket_if_matches(
                        endpoint,
                        expected_target_hid.as_deref().unwrap_or(""),
                        probed_reconn_ticket.as_deref(),
                    );
                }
                let formatted_err = format_handshake_rpc_error(&code, &message);
                if (via_relay || is_current_connect_identity_verified())
                    && let Some(ref gate) = pin_hello_gate
                    && (code == "invalid_pin_or_token"
                        || code == "rate_limited"
                        || message.contains("invalid_pin_or_token")
                        || message.contains("rate_limited"))
                {
                    gate.record_fatal_auth_err(formatted_err.clone());
                }
                let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
                Err(formatted_err)
            }
            welcome_msg => {
                let client = Self::finalize_connected_session(
                    endpoint,
                    via_relay,
                    is_lan_endpoint,
                    peer,
                    transport_kind,
                    requested_direct_cipher,
                    shared_udp_transport,
                    relay_caps,
                    reader,
                    writer,
                    rx_buf,
                    rx_frag,
                    chunk,
                    e2ee_tx,
                    e2ee_rx,
                    e2ee_tid,
                    tid_val,
                    handshake_rtt_ms,
                    welcome_msg,
                )?;
                Ok(KrpProbeStage::Ready(client))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn finalize_connected_session(
        endpoint: &str,
        via_relay: bool,
        is_lan_endpoint: bool,
        peer: ConnectedPeer,
        transport_kind: TransportPathKind,
        requested_direct_cipher: kuku_proto::DirectCipherMode,
        shared_udp_transport: Option<Arc<crate::udp_stream::SharedClientUdpTransport>>,
        relay_caps: Option<kuku_proto::RelayTransportCapabilities>,
        mut reader: tokio::io::ReadHalf<crate::ws::WsStream>,
        mut writer: tokio::io::WriteHalf<crate::ws::WsStream>,
        mut rx_buf: Vec<u8>,
        mut rx_frag: Option<(u8, Vec<u8>)>,
        mut chunk: Vec<u8>,
        mut e2ee_tx: Option<crate::e2ee::KrpE2eeHalfCipher>,
        mut e2ee_rx: Option<crate::e2ee::KrpE2eeHalfCipher>,
        e2ee_tid: Option<[u8; 32]>,
        tid_val: [u8; 32],
        handshake_rtt_ms: u32,
        welcome_msg: KrpRpcMessage,
    ) -> Result<Arc<Self>, String> {
        let is_relay_or_proxied =
            via_relay || transport_kind != TransportPathKind::DirectP2p || peer.via_proxy;

        let (
            host_id,
            host_name,
            host_platform,
            policy,
            targets,
            welcome_udp_port,
            welcome_udp_key,
            welcome_reconn_ticket,
            welcome_net_profile,
            welcome_host_pubkey,
            welcome_host_sig,
            welcome_trusted_enrolled,
            welcome_host_app_version,
            welcome_supports_remote_ota,
            selected_direct_cipher,
            welcome_candidate_addrs,
            welcome_flags,
        ) = match welcome_msg {
            KrpRpcMessage::Welcome {
                host_id,
                host_name,
                host_platform,
                policy,
                targets,
                udp_port,
                udp_key_hex,
                reconnect_ticket,
                network_profile,
                host_identity_pubkey_hex,
                host_transcript_sig_hex,
                trusted_device_enrolled,
                host_app_version,
                supports_remote_ota,
                selected_direct_cipher,
                candidate_addrs,
                welcome_flags,
                ..
            } => (
                host_id,
                host_name,
                host_platform,
                policy,
                targets,
                udp_port,
                udp_key_hex,
                reconnect_ticket,
                network_profile,
                host_identity_pubkey_hex,
                host_transcript_sig_hex,
                trusted_device_enrolled,
                host_app_version,
                supports_remote_ota,
                selected_direct_cipher,
                candidate_addrs,
                welcome_flags,
            ),
            KrpRpcMessage::Error { message, .. } => return Err(message),
            other => return Err(format!("unexpected handshake message: {other:?}")),
        };
        if is_relay_or_proxied && selected_direct_cipher != kuku_proto::DirectCipherMode::Full {
            return Err(
                "SECURITY_VIOLATION: relay or proxied host attempted to downgrade mandatory Full E2EE"
                    .to_owned(),
            );
        }
        if selected_direct_cipher.security_rank() < requested_direct_cipher.security_rank() {
            return Err(format!(
                "SECURITY_VIOLATION: host attempted to downgrade controller direct encryption floor (requested {}, selected {})",
                requested_direct_cipher.as_str(),
                selected_direct_cipher.as_str(),
            ));
        }
        if let Some(ref mut txc) = e2ee_tx {
            txc.set_direct_cipher_mode(selected_direct_cipher)?;
        }
        if let Some(ref mut rxc) = e2ee_rx {
            rxc.set_direct_cipher_mode(selected_direct_cipher)?;
        }
        let (Some(pk_hex), Some(sig_hex)) =
            (welcome_host_pubkey.as_deref(), welcome_host_sig.as_deref())
        else {
            return Err(
                "AUTH_HOST_KEY_MISMATCH: host did not provide a signed Ed25519 transcript attestation"
                    .to_owned(),
            );
        };
        if !crate::e2ee::verify_host_transcript_signature(pk_hex, &tid_val, sig_hex) {
            return Err(
                "AUTH_HOST_KEY_MISMATCH: Ed25519 host transcript signature verification failed"
                    .to_owned(),
            );
        }
        crate::e2ee::verify_or_pin_global_host_key(&host_id, pk_hex, None)?;
        if let Some(prof) = welcome_net_profile {
            let _ = crate::net_profile::apply_network_profile(prof, false);
        }
        if let Some(ref rtok) = welcome_reconn_ticket {
            store_cached_reconnect_ticket(endpoint, via_relay, &host_id, rtok);
        }

        let (high_tx, mut high_rx) = mpsc::unbounded_channel::<OutboundItem>();
        let (tx, mut rx) = mpsc::unbounded_channel::<OutboundItem>();
        let frames = Arc::new(LatestRemoteFrameStore::default());
        let connected = Arc::new(AtomicBool::new(true));
        let rpc_waiters: Arc<Mutex<HashMap<u64, oneshot::Sender<KrpRpcMessage>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (dead_tx, mut dead_rx_w) = watch::channel(false);
        let dead_rx_r = dead_tx.subscribe();
        let session_started_at = Instant::now();
        let last_rx_ms = Arc::new(AtomicU64::new(0));
        let last_pong_or_ctrl_rx_ms = Arc::new(AtomicU64::new(0));

        let connected_w = Arc::clone(&connected);
        let waiters_w = Arc::clone(&rpc_waiters);
        let dead_tx_w = dead_tx.clone();
        let last_rx_w = Arc::clone(&last_rx_ms);
        let last_pong_or_ctrl_w = Arc::clone(&last_pong_or_ctrl_rx_ms);
        let active_via_relay_flag = Arc::new(AtomicBool::new(via_relay));
        let active_via_relay_w = Arc::clone(&active_via_relay_flag);
        tokio::spawn(async move {
            const PING_INTERVAL: Duration = Duration::from_secs(2);
            let mut ping_interval = tokio::time::interval(PING_INTERVAL);
            ping_interval.tick().await;
            let mut first_ping_sent_ms: u64 = 0;
            let mut frame_sched: crate::p2p::scheduler::FrameScheduler<OutboundItem> =
                crate::p2p::scheduler::FrameScheduler::new();
            let enqueue_client_item =
                |sched: &mut crate::p2p::scheduler::FrameScheduler<OutboundItem>,
                 item: OutboundItem| {
                    use crate::p2p::scheduler::{
                        FramePriorityClass, MAX_FAIR_TUNNEL_QUANTUM_BYTES, classify_binary_frame,
                        slice_oversized_tunnel_data,
                    };
                    match item {
                        OutboundItem::SwitchLeg(_)
                        | OutboundItem::Ping(_)
                        | OutboundItem::Pong(_) => {
                            sched.push(FramePriorityClass::P0Critical, 64, item);
                        }
                        OutboundItem::Close => {
                            sched.request_close(OutboundItem::Close);
                        }
                        OutboundItem::Text(s) => {
                            let len = s.len();
                            sched.push(
                                FramePriorityClass::P2ControlAndAudio,
                                len,
                                OutboundItem::Text(s),
                            );
                        }
                        OutboundItem::BulkText(s) => {
                            let len = s.len();
                            sched.push(
                                FramePriorityClass::P4BulkTransfer,
                                len,
                                OutboundItem::BulkText(s),
                            );
                        }
                        OutboundItem::Binary(b) => {
                            let cls = classify_binary_frame(&b);
                            if cls == FramePriorityClass::P1InteractiveInput {
                                let blen = b.len();
                                sched.push_p1_coalescing(
                                    blen,
                                    OutboundItem::Binary(b),
                                    |penult, tail, next| {
                                        let (OutboundItem::Binary(tail_b), OutboundItem::Binary(next_b)) =
                                            (tail, next)
                                        else {
                                            return false;
                                        };
                                        if tail_b.len() == 11
                                            && tail_b[0] == OP_INPUT_POINTER_MOUSE
                                        {
                                            // Only coalesce in-place at push time when `penult`
                                            // already carries the exact same `(relative, buttons)`
                                            // state so the initial press/release coordinate is
                                            // never overwritten.
                                            let same_prev = matches!(
                                                penult,
                                                Some(OutboundItem::Binary(pb))
                                                    if pb.len() == 11
                                                        && pb[0] == OP_INPUT_POINTER_MOUSE
                                                        && pb[1] == tail_b[1]
                                                        && pb[2] == tail_b[2]
                                            );
                                            return same_prev
                                                && try_coalesce_pointer_mouse(tail_b, next_b);
                                        }
                                        if (tail_b.len() == 10 || tail_b.len() == 11)
                                            && tail_b[0] == kuku_proto::OP_INPUT_WHEEL_SCROLL
                                            && (tail_b.len() == 10 || tail_b[10] == 0)
                                        {
                                            return try_coalesce_wheel_scroll(tail_b, next_b);
                                        }
                                        false
                                    },
                                );
                            } else if cls == FramePriorityClass::P4BulkTransfer
                                && b.first().copied() == Some(kuku_proto::OP_TUNNEL_DATA)
                                && b.len() > 5 + MAX_FAIR_TUNNEL_QUANTUM_BYTES
                            {
                                for part in
                                    slice_oversized_tunnel_data(b, MAX_FAIR_TUNNEL_QUANTUM_BYTES)
                                {
                                    let plen = part.len();
                                    sched.push(
                                        FramePriorityClass::P4BulkTransfer,
                                        plen,
                                        OutboundItem::Binary(part),
                                    );
                                }
                            } else {
                                let blen = b.len();
                                sched.push(cls, blen, OutboundItem::Binary(b));
                            }
                        }
                    }
                };
            let mut last_pointer_state = None;
            let mut weak_head_buf = [0u8; crate::e2ee::WEAK_SPLIT_HEAD_BUF_LEN];
            let mut sealed_scratch = Vec::with_capacity(4096);
            let mut last_ping_tick_ms = 0u64;
            let mut wake_probe_grace_until_ms = 0u64;
            loop {
                while let Ok(ready_hi) = high_rx.try_recv() {
                    enqueue_client_item(&mut frame_sched, ready_hi);
                }
                while let Ok(ready_lo) = rx.try_recv() {
                    enqueue_client_item(&mut frame_sched, ready_lo);
                }
                let next_item = if let Some((_, scheduled)) = frame_sched.pop_next() {
                    Some(scheduled)
                } else {
                    tokio::select! {
                        biased;
                        _ = dead_rx_w.changed() => {
                            if *dead_rx_w.borrow() {
                                break;
                            }
                            None
                        }
                        hi = high_rx.recv() => match hi {
                            Some(item) => {
                                enqueue_client_item(&mut frame_sched, item);
                                while let Ok(more) = high_rx.try_recv() {
                                    enqueue_client_item(&mut frame_sched, more);
                                }
                                frame_sched.pop_next().map(|(_, it)| it)
                            }
                            None => break,
                        },
                        lo = rx.recv() => match lo {
                            Some(item) => {
                                enqueue_client_item(&mut frame_sched, item);
                                while let Ok(more_hi) = high_rx.try_recv() {
                                    enqueue_client_item(&mut frame_sched, more_hi);
                                }
                                frame_sched.pop_next().map(|(_, it)| it)
                            }
                            None => break,
                        },
                        _ = ping_interval.tick() => {
                            let elapsed_ms = session_started_at.elapsed().as_millis() as u64;
                            let seen_ms = last_rx_w.load(Ordering::Relaxed);
                            let ctrl_seen_ms = last_pong_or_ctrl_w.load(Ordering::Relaxed);
                            let via_relay_now = active_via_relay_w.load(Ordering::Relaxed);
                            let (heartbeat_timeout_ms, active_ping_pong_timeout_ms) =
                                heartbeat_timeouts_ms(via_relay_now);
                            // S15: On mobile background suspend/resume (>9.5s jump between ticks),
                            // do NOT immediately tear down a still-alive socket on the very first
                            // wakeup tick! Send a wake-probe Ping and grant a 2s grace window.
                            let tick_gap_ms = elapsed_ms.saturating_sub(last_ping_tick_ms);
                            last_ping_tick_ms = elapsed_ms;
                            if tick_gap_ms >= 5_000 && wake_probe_grace_until_ms == 0 {
                                wake_probe_grace_until_ms = elapsed_ms.saturating_add(2_000);
                                let ping_ts = encode_ws_ping_timestamp_ms(elapsed_ms);
                                if write_ws_frame(&mut writer, 0x9, &ping_ts, true).await.is_err() {
                                    break;
                                }
                                if via_relay_now
                                    && let Some(ref mut cipher) = e2ee_tx
                                {
                                    let e2e_ping = kuku_proto::wire::KeepalivePingFrame {
                                        sent_mono_ms: elapsed_ms,
                                    }
                                    .encode_ext_packet();
                                    if cipher
                                        .seal_into(
                                            crate::e2ee::E2EE_INNER_BINARY,
                                            &e2e_ping,
                                            &mut sealed_scratch,
                                        )
                                        .is_ok()
                                        && write_ws_frame(&mut writer, 0x2, &sealed_scratch, true)
                                            .await
                                            .is_err()
                                    {
                                        break;
                                    }
                                }
                                if first_ping_sent_ms == 0 {
                                    first_ping_sent_ms = elapsed_ms.max(1);
                                }
                                None
                            } else {
                                if wake_probe_grace_until_ms > 0
                                    && ctrl_seen_ms
                                        >= wake_probe_grace_until_ms.saturating_sub(2_000)
                                {
                                    wake_probe_grace_until_ms = 0;
                                }
                                let in_wake_grace = wake_probe_grace_until_ms > 0
                                    && elapsed_ms < wake_probe_grace_until_ms;
                                if !in_wake_grace
                                    && elapsed_ms.saturating_sub(seen_ms) >= heartbeat_timeout_ms
                                {
                                    break;
                                }
                                if !in_wake_grace
                                    && first_ping_sent_ms > 0
                                    && elapsed_ms >= active_ping_pong_timeout_ms
                                    && elapsed_ms.saturating_sub(ctrl_seen_ms)
                                        >= active_ping_pong_timeout_ms
                                {
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "net.ws",
                                        &format!(
                                            "active ping/pong liveness timeout (elapsed_ms={elapsed_ms}, last_ctrl_ms={ctrl_seen_ms}, last_rx_ms={seen_ms}, via_relay={via_relay_now}); disconnecting"
                                        ),
                                    );
                                    break;
                                }
                                let ping_ts = encode_ws_ping_timestamp_ms(elapsed_ms);
                                if write_ws_frame(&mut writer, 0x9, &ping_ts, true).await.is_err() {
                                    break;
                                }
                                // Issue #132: On TCP relays, WebSocket Ping/Pong is terminated at
                                // the relay server. Also emit a compact E2EE `KeepalivePingFrame`
                                // over `WsFrame::Binary` so it traverses the relay transparently,
                                // refreshes the Host's `last_inbound_at`, and measures true
                                // Controller <-> Host end-to-end RTT!
                                if via_relay_now
                                    && let Some(ref mut cipher) = e2ee_tx
                                {
                                    let e2e_ping = kuku_proto::wire::KeepalivePingFrame {
                                        sent_mono_ms: elapsed_ms,
                                    }
                                    .encode_ext_packet();
                                    if cipher
                                        .seal_into(
                                            crate::e2ee::E2EE_INNER_BINARY,
                                            &e2e_ping,
                                            &mut sealed_scratch,
                                        )
                                        .is_ok()
                                        && write_ws_frame(&mut writer, 0x2, &sealed_scratch, true)
                                            .await
                                            .is_err()
                                    {
                                        break;
                                    }
                                }
                                if first_ping_sent_ms == 0 {
                                    first_ping_sent_ms = elapsed_ms.max(1);
                                }
                                None
                            }
                        }
                    }
                };
                if let Some(item) = next_item {
                    let item = match item {
                        OutboundItem::Binary(b)
                            if b.len() == 11 && b[0] == OP_INPUT_POINTER_MOUSE =>
                        {
                            // Never replace the coordinates on the first packet of a drag
                            // (or its release) with a later move carrying the same mask.
                            let state = (b[1], b[2]);
                            let coalescible = last_pointer_state == Some(state);
                            last_pointer_state = Some(state);
                            if coalescible {
                                while let Ok(more) = high_rx.try_recv() {
                                    enqueue_client_item(&mut frame_sched, more);
                                }
                                let mut head = OutboundItem::Binary(b);
                                frame_sched.coalesce_p1_front_into(&mut head, |acc, next| {
                                    let (OutboundItem::Binary(acc_b), OutboundItem::Binary(next_b)) =
                                        (acc, next)
                                    else {
                                        return false;
                                    };
                                    try_coalesce_pointer_mouse(acc_b, next_b)
                                });
                                head
                            } else {
                                OutboundItem::Binary(b)
                            }
                        }
                        OutboundItem::Binary(b)
                            if (b.len() == 10 || b.len() == 11)
                                && b[0] == kuku_proto::OP_INPUT_WHEEL_SCROLL
                                && (b.len() == 10 || b[10] == 0) =>
                        {
                            while let Ok(more) = high_rx.try_recv() {
                                enqueue_client_item(&mut frame_sched, more);
                            }
                            let mut head = OutboundItem::Binary(b);
                            frame_sched.coalesce_p1_front_into(&mut head, |acc, next| {
                                let (OutboundItem::Binary(acc_b), OutboundItem::Binary(next_b)) =
                                    (acc, next)
                                else {
                                    return false;
                                };
                                try_coalesce_wheel_scroll(acc_b, next_b)
                            });
                            head
                        }
                        other => {
                            if let OutboundItem::Binary(ref b) = other
                                && matches!(
                                    b.first().copied(),
                                    Some(
                                        kuku_proto::OP_INPUT_RELEASE_ALL
                                            | kuku_proto::OP_INPUT_TARGET_BIND
                                    )
                                )
                            {
                                last_pointer_state = None;
                            }
                            other
                        }
                    };
                    let res = match item {
                        OutboundItem::SwitchLeg(mut sw) => {
                            if !sw.commit_plain.is_empty()
                                && let Some(ref mut old_cipher) = e2ee_tx
                                && old_cipher
                                    .seal_into(
                                        crate::e2ee::E2EE_INNER_BINARY,
                                        &sw.commit_plain,
                                        &mut sealed_scratch,
                                    )
                                    .is_ok()
                            {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(1200),
                                    write_ws_frame(&mut writer, 0x2, &sealed_scratch, true),
                                )
                                .await;
                            }
                            if !sw.commit_plain.is_empty() {
                                if let Err(err) = sw.e2ee_tx.seal_into(
                                    crate::e2ee::E2EE_INNER_BINARY,
                                    &sw.commit_plain,
                                    &mut sealed_scratch,
                                ) {
                                    let _ = sw.done_tx.send(Err(err));
                                    continue;
                                }
                                if let Err(err) =
                                    write_ws_frame(&mut sw.writer, 0x2, &sealed_scratch, true).await
                                {
                                    let _ = sw.done_tx.send(Err(format!(
                                        "failed writing commit sentinel on new leg: {err}"
                                    )));
                                    continue;
                                }
                            }
                            writer = sw.writer;
                            e2ee_tx = Some(sw.e2ee_tx);
                            let _ = sw.done_tx.send(Ok(()));
                            Ok(())
                        }
                        OutboundItem::Text(s) => {
                            if let Some(ref mut cipher) = e2ee_tx {
                                match cipher.seal_into(
                                    crate::e2ee::E2EE_INNER_TEXT,
                                    s.as_bytes(),
                                    &mut sealed_scratch,
                                ) {
                                    Ok(()) => {
                                        write_ws_frame(&mut writer, 0x2, &sealed_scratch, true).await
                                    }
                                    Err(_) => break,
                                }
                            } else {
                                write_ws_frame(&mut writer, 0x1, s.as_bytes(), true).await
                            }
                        }
                        OutboundItem::BulkText(s) => {
                            if let Some(ref mut cipher) = e2ee_tx {
                                if !cipher.is_relay_locked() {
                                    match cipher.seal_bulk_split(
                                        crate::e2ee::E2EE_INNER_TEXT,
                                        s.as_bytes(),
                                        &mut weak_head_buf,
                                        &mut sealed_scratch,
                                    ) {
                                        Ok((head, tail)) => {
                                            crate::ws::write_ws_frame_split(
                                                &mut writer,
                                                0x2,
                                                head,
                                                tail,
                                                true,
                                            )
                                            .await
                                        }
                                        Err(_) => break,
                                    }
                                } else {
                                    match cipher.seal_into(
                                        crate::e2ee::E2EE_INNER_TEXT,
                                        s.as_bytes(),
                                        &mut sealed_scratch,
                                    ) {
                                        Ok(()) => {
                                            write_ws_frame(&mut writer, 0x2, &sealed_scratch, true)
                                                .await
                                        }
                                        Err(_) => break,
                                    }
                                }
                            } else {
                                write_ws_frame(&mut writer, 0x1, s.as_bytes(), true).await
                            }
                        }
                        OutboundItem::Binary(b) => {
                            if let Some(ref mut cipher) = e2ee_tx {
                                match cipher.seal_into(
                                    crate::e2ee::E2EE_INNER_BINARY,
                                    &b,
                                    &mut sealed_scratch,
                                ) {
                                    Ok(()) => {
                                        write_ws_frame(&mut writer, 0x2, &sealed_scratch, true).await
                                    }
                                    Err(_) => break,
                                }
                            } else {
                                write_ws_frame(&mut writer, 0x2, &b, true).await
                            }
                        }
                        OutboundItem::Ping(p) => write_ws_frame(&mut writer, 0x9, &p, true).await,
                        OutboundItem::Pong(p) => write_ws_frame(&mut writer, 0xA, &p, true).await,
                        OutboundItem::Close => {
                            let _ = write_ws_frame(&mut writer, 0x8, &[], true).await;
                            break;
                        }
                    };
                    if res.is_err() {
                        break;
                    }
                }
            }
            connected_w.store(false, Ordering::SeqCst);
            if let Ok(mut q) = waiters_w.lock() {
                q.clear();
            }
            let _ = dead_tx_w.send(true);
        });

        let udp_active = Arc::new(AtomicBool::new(false));
        let viewer_sends_acks = Arc::new(AtomicBool::new(false));
        let mut udp_fast_tx: Option<Arc<UdpFastEndpoint>> = None;
        let relay_ctrl_bind_mac: Option<[u8; 16]> = if via_relay {
            crate::udp_fast::parse_relay_ws_info(endpoint).map(|(rsid, _, ctok)| {
                crate::udp_fast::derive_relay_udp_bind_mac(false, &rsid, &ctok)
            })
        } else {
            None
        };
        let mut udp_used_physical_bind = false;
        let mut udp_initial_allowed = false;
        let mut needs_nat44_stun_punch = false;
        let is_shared_udp_session = shared_udp_transport.is_some();
        let mut shared_udp_fast_rx: Option<mpsc::UnboundedReceiver<Vec<u8>>> = None;
        let relay_ctrl_meter: Option<Arc<crate::ws::RelayByteMeter>> = if via_relay {
            crate::udp_fast::parse_relay_ws_info(endpoint).and_then(|(rsid, _, _)| {
                let (base_sid, _) = kuku_proto::split_relay_substream_sid(&rsid);
                crate::ws::lookup_relay_byte_meter(base_sid, "controller")
            })
        } else {
            None
        };
        let relay_tcp_ws_only = via_relay
            && effective_relay_transport_mode() == crate::p2p_config::RelayTransportMode::TcpWsOnly;
        if let (Some(uport), Some(ukey_hex)) = (
            welcome_udp_port.filter(|&p| p > 0 && !relay_tcp_ws_only),
            welcome_udp_key.as_deref(),
        )
            && let Some((ukey, _)) = crate::udp_fast::parse_udp_session_key(ukey_hex)
                && let Ok(ucipher) = crate::udp_fast::KrpUdpCipher::new_with_mode(
                    &ukey,
                    selected_direct_cipher,
                    is_relay_or_proxied,
                ) {
                    if let Some(ref su) = shared_udp_transport {
                        udp_initial_allowed = true;
                        shared_udp_fast_rx = su.take_fast_rx();
                        let (rebind_tx, _) = watch::channel(0u64);
                        udp_fast_tx = Some(Arc::new(UdpFastEndpoint {
                            sock: RwLock::new(Arc::clone(&su.socket)),
                            cipher: Arc::new(ucipher),
                            peer_addr: RwLock::new(su.current_peer_addr()),
                            shared_udp: Some(Arc::clone(su)),
                            is_unconnected_mux: su.is_shared_mux,
                            is_shared_mux: su.is_shared_mux,
                            rebind_tx,
                            relay_meter: relay_ctrl_meter.clone(),
                        }));
                    } else if let Some(peer_sock) = peer.addr
                        .filter(|_| !via_relay)
                        .map(|sa| std::net::SocketAddr::new(sa.ip(), uport))
                        .or_else(|| crate::udp_fast::resolve_udp_endpoint_addr(endpoint, uport))
                        .filter(|sa| {
                            !crate::ws::is_marked_public_wan_relay_target(endpoint)
                                || !crate::ws::is_non_global_relay_ip(sa.ip())
                        })
                    {
                        udp_initial_allowed = crate::preflight::execute_udp_preflight().allows_peer(peer_sock);
                        // Always prefer binding to the physical egress NIC when a userspace TUN proxy
                        // is active on public unicast relay IPs or physical LAN subnets (with automatic
                        // 220ms fallback to the virtual/OS route below if unreachable), preventing
                        // 70-145 shard IDR bursts over Relay KRP-UDP from fragmenting/dropping in TUN.
                        needs_nat44_stun_punch = !via_relay
                            && !is_lan_endpoint
                            && shared_udp_transport.is_none()
                            && udp_initial_allowed
                            && peer_sock.is_ipv4();
                        let connect_sock = !peer_sock.is_ipv6() && !needs_nat44_stun_punch;
                        if let Some((tok_udp, used_phys)) =
                            bind_connected_client_udp_socket_with_mode(
                                peer_sock,
                                true,
                                connect_sock,
                            )
                        {
                            udp_used_physical_bind = used_phys;
                            let (rebind_tx, _) = watch::channel(0u64);
                            udp_fast_tx = Some(Arc::new(UdpFastEndpoint {
                                sock: RwLock::new(Arc::new(tok_udp)),
                                cipher: Arc::new(ucipher),
                                peer_addr: RwLock::new(peer_sock),
                                shared_udp: None,
                                is_unconnected_mux: !connect_sock,
                                is_shared_mux: false,
                                rebind_tx,
                                relay_meter: relay_ctrl_meter,
                            }));
                        }
                    }
                }

        let effective_relay_lanes = if via_relay && e2ee_tid.is_some() {
            let base_lanes = crate::net_profile::active_network_profile()
                .relay_parallel_lanes
                .clamp(1, 8);
            let desired_lanes = if relay_tcp_ws_only {
                base_lanes.max(4)
            } else {
                base_lanes
            };
            match relay_caps.as_ref() {
                Some(caps) if caps.protocol_version >= 2 => {
                    desired_lanes.min(caps.max_parallel_lanes.clamp(1, 8))
                }
                _ => 1,
            }
        } else {
            1
        };
        let initial_relay_lanes = if via_relay && e2ee_tid.is_some() {
            effective_relay_lanes.min(1)
        } else {
            0
        };
        let multi_lane_relay = should_enable_striped_tcp_mode(via_relay, initial_relay_lanes);
        frames.set_striped_tcp_mode(multi_lane_relay);

        let (term_notify_tx, _) = watch::channel(0u64);
        let (control_events_tx, _) = tokio::sync::broadcast::channel(32);
        let (reader_leg_switch_tx, mut reader_leg_switch_rx) =
            mpsc::unbounded_channel::<ClientReaderLegSwitch>();
        let (media_lane_epoch_tx, _) = watch::channel(1u64);
        let initial_direct_network = peer.classify_direct_network(via_relay, transport_kind);
        let initial_transport_snap = crate::p2p::path_manager::ActiveTransportSnapshot {
            leg_id: 1,
            addr: endpoint.to_owned(),
            peer_addr: peer.addr,
            local_ip: peer.local_ip,
            via_relay,
            via_proxy: peer.via_proxy,
            is_lan_endpoint,
            transport_kind,
            direct_network: initial_direct_network,
            effective_encryption_mode: selected_direct_cipher,
        };
        let client = Arc::new(Self {
            addr: endpoint.to_owned(),
            peer,
            via_relay,
            is_lan_endpoint,
            e2ee_active: e2ee_tid.is_some(),
            e2ee_transcript_id: e2ee_tid,
            peer_welcome_flags: welcome_flags,
            active_transport: crate::p2p::path_manager::ActiveTransportHandle::new(
                initial_transport_snap,
            ),
            active_via_relay_flag: Arc::clone(&active_via_relay_flag),
            e2e_relay_rtt_active: AtomicBool::new(false),
            next_migration_leg_id: AtomicU64::new(2),
            migration_lock: tokio::sync::Mutex::new(()),
            reader_leg_switch_tx,
            media_lane_epoch_tx: media_lane_epoch_tx.clone(),
            weak_self: std::sync::OnceLock::new(),
            last_rx_ms: Arc::clone(&last_rx_ms),
            last_pong_or_ctrl_rx_ms: Arc::clone(&last_pong_or_ctrl_rx_ms),
            effective_encryption_mode: selected_direct_cipher,
            transport_kind,
            handshake_rtt_ms,
            live_rtt_ms: AtomicU32::new(handshake_rtt_ms.clamp(1, 5000)),
            udp_active: Arc::clone(&udp_active),
            pure_tile_lite_active: Arc::new(AtomicBool::new(false)),
            viewer_sends_acks: Arc::clone(&viewer_sends_acks),
            udp_fast_tx: RwLock::new(udp_fast_tx.clone()),
            host_id,
            live_host_name: RwLock::new(host_name.clone()),
            host_info_rev: AtomicU64::new(0),
            host_name,
            host_platform,
            host_identity_pubkey_hex: welcome_host_pubkey,
            trusted_device_enrolled: welcome_trusted_enrolled,
            host_app_version: welcome_host_app_version,
            supports_remote_ota: welcome_supports_remote_ota,
            welcome_candidate_addrs,
            policy: RwLock::new(policy),
            targets: RwLock::new(targets),
            terminals: RwLock::new(Vec::new()),
            term_rx_buffers: Mutex::new(HashMap::new()),
            term_exits: Mutex::new(HashMap::new()),
            term_notify: term_notify_tx,
            audio_rx_ring: Mutex::new(VecDeque::with_capacity(24)),
            audio_notify: watch::channel(0u64).0,
            ws_pong_notify: watch::channel((0u64, 0u32)).0,
            next_audio_consumer_id: AtomicU64::new(0),
            audio_consumers: Mutex::new(Vec::new()),
            loopback_tunnel_rx: Mutex::new(HashMap::new()),
            next_tunnel_stream_id: AtomicU32::new(1),
            tunnel_streams: Mutex::new(HashMap::new()),
            local_forwards: Mutex::new(HashMap::new()),
            last_input_ack: RwLock::new(None),
            frames: Arc::clone(&frames),
            slot_frames: Mutex::new(HashMap::new()),
            slot_prev_rgb565: Mutex::new(HashMap::new()),
            target_slots: Mutex::new(HashMap::new()),
            extra_slot_subs: Mutex::new(HashMap::new()),
            last_bound_input_target: Mutex::new(None),
            multi_lane_relay,
            latest_cursor: RwLock::new(CursorShapeSync::default()),
            pushed_clipboard: RwLock::new((0, 0, String::new())),
            pushed_clipboard_bundle: RwLock::new((0, ClipboardBundle::default())),
            clipboard_bundle_callback: Mutex::new(None),
            connected: Arc::clone(&connected),
            kicked_by_host: AtomicBool::new(false),
            kicked_reason: RwLock::new(None),
            kicked_reason_code: RwLock::new(None),
            handoff_in_progress: AtomicBool::new(false),
            handoff_target_version: RwLock::new(None),
            last_ota_apply_mode: RwLock::new(None),
            control_events_tx,
            dead_tx: dead_tx.clone(),
            pending_ack_flags: AtomicU8::new(0),
            fec_recovered_count: AtomicU64::new(0),
            decode_tenths_ms: AtomicU16::new(0),
            session_started_at,
            udp_activated_at_ms: AtomicU64::new(0),
            last_stream_sub_ms: AtomicU64::new(0),
            last_udp_video_rx_ms: AtomicU64::new(0),
            last_udp_video_frag_rx_ms: AtomicU64::new(0),
            first_orphan_frag_ms: AtomicU64::new(0),
            last_input_sent_ms: AtomicU64::new(0),
            first_unanswered_req_ms: AtomicU64::new(0),
            last_keyframe_req_ms: AtomicU64::new(0),
            udp_video_demoted_until_ms: AtomicU64::new(0),
            udp_demote_breaker_epoch: AtomicU64::new(
                crate::p2p::env::NetworkEnvManager::global().current_epoch(),
            ),
            udp_demote_round: AtomicU32::new(0),
            udp_drought_grace_until_ms: AtomicU64::new(0),
            udp_loss_events_count: AtomicU64::new(0),
            udp_nack_sent_count: AtomicU64::new(0),
            udp_loss_pli_count: AtomicU64::new(0),
            udp_reasm_inflight_count: AtomicUsize::new(0),
            udp_reasm_oldest_inflight_seq: AtomicU32::new(0),
            udp_orphan_pkts_count: AtomicU64::new(0),
            udp_no_progress_frames_count: AtomicU64::new(0),
            last_reliable_hover_sync_ms: AtomicU64::new(0),
            last_mirrored_video_ack_ms: AtomicU64::new(0),
            frames_since_mirrored_ack: AtomicU32::new(0),
            last_viewer_video_ack_ms: AtomicU64::new(0),
            last_transport_fallback_ack_ms: AtomicU64::new(0),
            udp_circuit_breaker: crate::p2p::subtransport::UdpEpochCircuitBreaker::new(
                crate::p2p::env::NetworkEnvManager::global().current_epoch(),
            ),
            pending_trailing_hover: Mutex::new(None),
            tcp_video_frames_rx: AtomicU64::new(0),
            last_tcp_video_rx_ms: AtomicU64::new(0),
            last_tcp_takeover_ms: AtomicU64::new(0),
            last_legacy_udp_arq_video_warn_ms: AtomicU64::new(0),
            last_tile_rx_ms: AtomicU64::new(0),
            tcp_frames_at_udp_act: AtomicU64::new(0),
            latest_qos_telemetry: RwLock::new(QosPipelineTelemetry::default()),
            rx_arrival_stats: Mutex::new(ClientRxArrivalStats::default()),
            high_tx: high_tx.clone(),
            tx: tx.clone(),
            rpc_waiters: Arc::clone(&rpc_waiters),
            next_req_id: AtomicU64::new(1),
            prev_rgb565: Mutex::new(None),
            active_stream_sub: Mutex::new(None),
            active_quality: Mutex::new(None),
            active_cursor_capture: Mutex::new(None),
            active_host_cursor_hidden: Mutex::new(None),
            active_hybrid_gfx: Mutex::new(None),
            active_preferred_codec: Mutex::new(None),
            active_mic_uplink: Mutex::new(None),
            active_lock_on_disconnect: Mutex::new(None),
            active_attached_terminals: Mutex::new(HashMap::new()),
            auto_clipboard_enabled: AtomicBool::new(false),
            has_active_multitouch: AtomicBool::new(false),
            has_active_mouse_buttons: AtomicBool::new(false),
            last_dispatched_mouse_buttons: AtomicU8::new(0),
            has_active_modifiers: AtomicBool::new(false),
            active_file_transfers: std::sync::atomic::AtomicUsize::new(0),
            upload_abort_supported: tokio::sync::OnceCell::new(),
        });
        let _ = client.weak_self.set(Arc::downgrade(&client));

        if let Some(ref udp_ep) = udp_fast_tx {
            let cli_bh = Arc::clone(&client);
            let mut dead_rx_bh = dead_tx.subscribe();
            let mut epoch_rx_bh = media_lane_epoch_tx.subscribe();
            let bound_epoch_bh = *epoch_rx_bh.borrow();
            tokio::spawn(async move {
                // Dual-Mode UDP Blackhole Breaker:
                // 1) Pre-activation one-way blackhole (`udp_active == false`, 0 frames).
                // 2) Post-activation MTU/TUN burst blackhole (`udp_active == true` because tiny 45B
                //    `UDP_PKT_PROBE_ACK` / `UDP_PKT_CTRL_INPUT` datagrams succeed, while multi-packet
                //    IDR video bursts lose >24 shards and never complete a single UDP video frame!).
                let mut sub_track = UdpStallSubTrack::default();
                let mut demote_track = UdpDemoteRecoveryTrack::default();
                let mut preconfirm_no_idr_ticks = 0u8;
                let mut preconfirm_demoted = false;
                let mut udp_only_drought_last_pli_ms = 0u64;
                let mut udp_only_drought_pli_streak = 0u8;
                let mut check_tick = tokio::time::interval(Duration::from_millis(330));
                check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                check_tick.tick().await;
                loop {
                    tokio::select! {
                        _ = dead_rx_bh.changed() => break,
                        _ = epoch_rx_bh.changed() => {
                            if *epoch_rx_bh.borrow() != bound_epoch_bh {
                                break;
                            }
                        }
                        _ = check_tick.tick() => {
                            if !cli_bh.is_connected() {
                                break;
                            }
                            // Trailing-edge reliable TCP hover sync (`#101`): if a fast UDP hover
                            // settled without a subsequent click/sync, flush it over TCP so cursor
                            // position & host cursor shape always converge even after UDP loss.
                            let settle_now_ms =
                                session_started_at.elapsed().as_millis().max(1) as u64;
                            let trailing_hover = cli_bh
                                .pending_trailing_hover
                                .lock()
                                .ok()
                                .and_then(|mut g| {
                                    if let Some((ts_ms, _)) = g.as_ref()
                                        && settle_now_ms.saturating_sub(*ts_ms) >= 80
                                    {
                                        g.take().map(|(_, pkt)| pkt)
                                    } else {
                                        None
                                    }
                                });
                            if let Some(pkt) = trailing_hover {
                                cli_bh
                                    .last_reliable_hover_sync_ms
                                    .store(settle_now_ms, Ordering::Relaxed);
                                let _ = cli_bh.high_tx.send(OutboundItem::Binary(pkt));
                            }
                            let cur_sub = cli_bh
                                .active_stream_sub
                                .lock()
                                .ok()
                                .and_then(|g| g.as_ref().map(|(t, _, _)| t.clone()));
                            let sub_ms = cli_bh.last_stream_sub_ms.load(Ordering::Relaxed);
                            let last_v_ms = cli_bh.last_udp_video_rx_ms.load(Ordering::Relaxed);
                            if sub_track.on_tick(&cur_sub, sub_ms, last_v_ms) {
                                demote_track.on_inactive();
                                preconfirm_no_idr_ticks = 0;
                                preconfirm_demoted = false;
                                continue;
                            }
                            if cur_sub.is_none() {
                                demote_track.on_inactive();
                                preconfirm_no_idr_ticks = 0;
                                preconfirm_demoted = false;
                                continue;
                            }
                            if cli_bh.udp_active.load(Ordering::Relaxed) {
                                let now_ms = session_started_at.elapsed().as_millis().max(1) as u64;
                                let act_ms = cli_bh.udp_activated_at_ms.load(Ordering::Relaxed);
                                let last_frag_ms =
                                    cli_bh.last_udp_video_frag_rx_ms.load(Ordering::Relaxed);
                                let first_orphan_frag_ms =
                                    cli_bh.first_orphan_frag_ms.load(Ordering::Relaxed);
                                let tcp_frames_rx =
                                    cli_bh.tcp_video_frames_rx.load(Ordering::Relaxed);
                                let tcp_frames_at_act =
                                    cli_bh.tcp_frames_at_udp_act.load(Ordering::Relaxed);
                                let mut demote_reason: Option<String> = None;
                                if act_ms > 0 && last_v_ms < act_ms.max(sub_ms) {
                                    demote_track.on_inactive();
                                    if should_skip_pre_first_frame_stall_tick(
                                        act_ms,
                                        last_frag_ms,
                                        tcp_frames_rx,
                                        tcp_frames_at_act,
                                    ) {
                                        // Host is actively streaming over TCP (e.g. still exiting its
                                        // own UDP demotion window); do not count as a UDP blackhole.
                                        sub_track.udp_video_stall_ticks = 0;
                                    } else {
                                        // Zero complete video frames have reassembled since UDP activated or stream resubscribed!
                                        let bh_via_relay = cli_bh.active_via_relay();
                                        sub_track.udp_video_stall_ticks =
                                            sub_track.udp_video_stall_ticks.saturating_add(1);
                                        let required_ticks = pre_first_frame_stall_tick_limit(
                                            bh_via_relay,
                                            demote_track.demote_round,
                                            last_frag_ms,
                                            tcp_frames_rx,
                                            is_macos_host_platform(&cli_bh.host_platform),
                                        );
                                        if sub_track.udp_video_stall_ticks
                                            == required_ticks.saturating_sub(3)
                                        {
                                            if last_frag_ms > 0 {
                                                let _ = cli_bh.request_keyframe_with_loss_hint();
                                            } else {
                                                let _ = cli_bh.request_keyframe_with_flags(0);
                                            }
                                        }
                                        if sub_track.udp_video_stall_ticks >= required_ticks {
                                            if should_suppress_relay_pre_frame0_udp_blackhole_demote(
                                                bh_via_relay,
                                                last_frag_ms,
                                                tcp_frames_rx,
                                            ) {
                                                // On Relay, Host intentionally sends Frame-0 over
                                                // TCP/WS before enabling UDP video. While zero TCP
                                                // frames and zero UDP fragments have arrived yet,
                                                // do NOT demote UDP or send `explicit_client_demote`;
                                                // keep requesting a non-loss-hint keyframe so TCP
                                                // Frame-0 can arrive cleanly on high-RTT links.
                                                sub_track.udp_video_stall_ticks = 0;
                                                let _ = cli_bh.request_keyframe_with_flags(0);
                                            } else {
                                                let msg = if tcp_frames_rx > 0 {
                                                    "mid-session UDP recovery blackhole"
                                                } else {
                                                    "pre-first-frame UDP blackhole"
                                                };
                                                demote_reason = Some(msg.to_owned());
                                            }
                                        }
                                    }
                                } else if !cli_bh.pure_tile_lite_active.load(Ordering::Relaxed)
                                    && now_ms
                                        >= cli_bh
                                            .udp_drought_grace_until_ms
                                            .load(Ordering::Relaxed)
                                    && should_demote_udp_on_post_activation_drought_for_link(
                                    now_ms,
                                    act_ms,
                                    sub_ms,
                                    last_v_ms,
                                    last_frag_ms,
                                    first_orphan_frag_ms,
                                    cli_bh.last_input_sent_ms.load(Ordering::Relaxed),
                                    cli_bh.last_keyframe_req_ms.load(Ordering::Relaxed),
                                    cli_bh.first_unanswered_req_ms.load(Ordering::Relaxed),
                                    cli_bh.last_tcp_video_rx_ms.load(Ordering::Relaxed),
                                    cli_bh.last_tile_rx_ms.load(Ordering::Relaxed),
                                    cli_bh.active_via_relay(),
                                    cli_bh.udp_loss_events_count.load(Ordering::Relaxed),
                                ) {
                                    demote_reason = Some(format!(
                                        "post-activation UDP video drought ({}ms without complete frame, last_frag_ms={last_frag_ms} first_orphan_frag_ms={first_orphan_frag_ms} last_v_ms={last_v_ms})",
                                        now_ms.saturating_sub(last_v_ms),
                                    ));
                                } else {
                                    sub_track.udp_video_stall_ticks = 0;
                                    udp_only_drought_last_pli_ms = 0;
                                    udp_only_drought_pli_streak = 0;
                                    if act_ms > 0
                                        && last_v_ms >= act_ms.max(sub_ms)
                                        && demote_track.on_healthy_udp_frame(now_ms, last_v_ms)
                                    {
                                        cli_bh.udp_demote_round.store(0, Ordering::Relaxed);
                                    }
                                }
                                if let Some(reason) = demote_reason {
                                    if !crate::p2p::subtransport::allow_udp_video_demotion_to_reliable(
                                        is_shared_udp_session,
                                    ) {
                                        // Hard invariant (`C4.2` + `fb_94ee07d0`): on pure `udp://`
                                        // sessions, NEVER demote video into `UdpReliableStream` over
                                        // the same UDP 4-tuple, and NEVER spam PLIs on every 330ms
                                        // tick — throttle drought recovery PLIs exponentially so
                                        // QoS bitrate backoff + FEC can converge cleanly!
                                        sub_track.udp_video_stall_ticks = 0;
                                        if should_emit_udp_only_drought_pli(
                                            now_ms,
                                            udp_only_drought_last_pli_ms,
                                            udp_only_drought_pli_streak,
                                        ) {
                                            udp_only_drought_last_pli_ms = now_ms;
                                            udp_only_drought_pli_streak =
                                                udp_only_drought_pli_streak.saturating_add(1);
                                            cli_bh
                                                .udp_loss_pli_count
                                                .fetch_add(1, Ordering::Relaxed);
                                            let _ = cli_bh.request_keyframe_with_loss_hint();
                                        }
                                        continue;
                                    }
                                    sub_track.udp_video_stall_ticks = 0;
                                    preconfirm_demoted = true;
                                    preconfirm_no_idr_ticks = 0;
                                    let is_pre_frame0_cold =
                                        tcp_frames_rx == 0 && last_frag_ms == 0;
                                    let cur_ep =
                                        crate::p2p::env::NetworkEnvManager::global().current_epoch();
                                    let bh_via_relay = cli_bh.active_via_relay();
                                    let (udp_demote_round, demoted_until) = if is_pre_frame0_cold {
                                        // S19: Cold pre-first-frame capture startup must NEVER
                                        // consume a UdpEpochCircuitBreaker strike or lock UDP for 1h.
                                        (0u8, now_ms.saturating_add(15_000))
                                    } else {
                                        let (breaker_tripped, sync_wire) = cli_bh
                                            .udp_circuit_breaker
                                            .record_demotion_and_encode_sync(
                                                cur_ep,
                                                0,
                                                kuku_proto::UdpStateSyncFrame::REASON_SUSTAINED_LOSS_DEMOTE,
                                            );
                                        if !sync_wire.is_empty() {
                                            let _ =
                                                cli_bh.high_tx.send(OutboundItem::Binary(sync_wire));
                                        }
                                        let (round, mut until) =
                                            demote_track.on_demote(bh_via_relay, now_ms);
                                        if breaker_tripped {
                                            until = now_ms.saturating_add(300_000);
                                        }
                                        (round, until)
                                    };
                                    cli_bh
                                        .udp_demote_breaker_epoch
                                        .store(cur_ep, Ordering::Relaxed);
                                    cli_bh.udp_demote_round.store(
                                        u32::from(udp_demote_round),
                                        Ordering::Relaxed,
                                    );
                                    cli_bh.udp_video_demoted_until_ms.store(
                                        demoted_until,
                                        Ordering::Relaxed,
                                    );
                                    cli_bh.udp_active.store(false, Ordering::Relaxed);
                                    cli_bh.first_unanswered_req_ms.store(0, Ordering::Relaxed);
                                    cli_bh.set_all_stores_striped_tcp_mode(
                                        multi_lane_relay && bh_via_relay,
                                    );
                                    cli_bh.clear_all_stores_reasm_inflight();
                                    if is_pre_frame0_cold {
                                        // Send a single explicit `VIDEO_ACK_FLAG_DEMOTE_UDP`
                                        // (NO 4x45ms burst, NO loss hint) so modern hosts enter
                                        // the strike-free 15s TCP Frame-0 branch immediately
                                        // instead of waiting 2.0s for the unacked stall timer.
                                        let _ = cli_bh.request_keyframe_with_flags(
                                            kuku_proto::VIDEO_ACK_FLAG_DEMOTE_UDP,
                                        );
                                    } else {
                                        cli_bh.send_reliable_udp_demotion_signal();
                                    }
                                    let host_ver =
                                        cli_bh.host_app_version.as_deref().unwrap_or("unknown");
                                    let loss_cnt =
                                        cli_bh.udp_loss_events_count.load(Ordering::Relaxed);
                                    let nack_cnt =
                                        cli_bh.udp_nack_sent_count.load(Ordering::Relaxed);
                                    let pli_cnt =
                                        cli_bh.udp_loss_pli_count.load(Ordering::Relaxed);
                                    let inflight_count =
                                        cli_bh.udp_reasm_inflight_count.load(Ordering::Relaxed);
                                    let oldest_inflight_seq = cli_bh
                                        .udp_reasm_oldest_inflight_seq
                                        .load(Ordering::Relaxed);
                                    let orphan_pkts =
                                        cli_bh.udp_orphan_pkts_count.load(Ordering::Relaxed);
                                    let fec_recovered =
                                        cli_bh.fec_recovered_count.load(Ordering::Relaxed);
                                    let no_progress_frames =
                                        cli_bh.udp_no_progress_frames_count.load(Ordering::Relaxed);
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "net.udp",
                                        &format!(
                                            "{reason}; demoting UDP video to TCP (round={udp_demote_round} drought_streak={udp_demote_round} loss={loss_cnt} nack={nack_cnt} pli={pli_cnt} inflight_count={inflight_count} oldest_inflight_seq={oldest_inflight_seq} orphan_pkts={orphan_pkts} fec_recovered={fec_recovered} no_progress_frames={no_progress_frames} host_platform={} host_ver={host_ver} last_frag_ms={last_frag_ms} tcp_frames_rx={tcp_frames_rx} via_relay={bh_via_relay})",
                                            cli_bh.host_platform,
                                        ),
                                    );
                                }
                                continue;
                            }
                            demote_track.on_inactive();
                            let any_slot_decodable = cli_bh.frames.has_decodable_initial_frame()
                                || cli_bh
                                    .slot_frames
                                    .lock()
                                    .ok()
                                    .is_some_and(|slots| {
                                        slots.values().any(|st| st.has_decodable_initial_frame())
                                    });
                            let tcp_receiving_since_sub =
                                cli_bh.last_tcp_video_rx_ms.load(Ordering::Relaxed) >= sub_ms
                                    && sub_ms > 0;
                            if any_slot_decodable
                                || tcp_receiving_since_sub
                                || cli_bh.pure_tile_lite_active.load(Ordering::Relaxed)
                            {
                                preconfirm_no_idr_ticks = 0;
                                continue;
                            }
                            if is_shared_udp_session
                                && !preconfirm_demoted
                                && crate::p2p::subtransport::allow_udp_video_demotion_to_reliable(
                                    is_shared_udp_session,
                                )
                            {
                                preconfirm_no_idr_ticks = preconfirm_no_idr_ticks.saturating_add(1);
                                let bh_via_relay = cli_bh.active_via_relay();
                                let last_frag_ms =
                                    cli_bh.last_udp_video_frag_rx_ms.load(Ordering::Relaxed);
                                let tcp_frames_rx =
                                    cli_bh.tcp_video_frames_rx.load(Ordering::Relaxed);
                                let required_ticks = pre_first_frame_stall_tick_limit(
                                    bh_via_relay,
                                    demote_track.demote_round,
                                    last_frag_ms,
                                    tcp_frames_rx,
                                    is_macos_host_platform(&cli_bh.host_platform),
                                );
                                if preconfirm_no_idr_ticks >= required_ticks
                                    && !should_suppress_relay_pre_frame0_udp_blackhole_demote(
                                        bh_via_relay,
                                        last_frag_ms,
                                        tcp_frames_rx,
                                    )
                                {
                                    preconfirm_demoted = true;
                                    let now_ms =
                                        session_started_at.elapsed().as_millis().max(1) as u64;
                                    let (udp_demote_round, demoted_until) =
                                        demote_track.on_demote(bh_via_relay, now_ms);
                                    let cur_ep =
                                        crate::p2p::env::NetworkEnvManager::global().current_epoch();
                                    cli_bh
                                        .udp_demote_breaker_epoch
                                        .store(cur_ep, Ordering::Relaxed);
                                    cli_bh.udp_demote_round.store(
                                        u32::from(udp_demote_round),
                                        Ordering::Relaxed,
                                    );
                                    cli_bh
                                        .udp_video_demoted_until_ms
                                        .store(demoted_until, Ordering::Relaxed);
                                    cli_bh.first_unanswered_req_ms.store(0, Ordering::Relaxed);
                                    cli_bh.set_all_stores_striped_tcp_mode(
                                        multi_lane_relay && bh_via_relay,
                                    );
                                    cli_bh.clear_all_stores_reasm_inflight();
                                    cli_bh.send_reliable_udp_demotion_signal();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "net.udp",
                                        &format!(
                                            "pre-confirmed KRP-UDP produced no decodable initial frame after {}ms; demoting UDP video to reliable stream (round={udp_demote_round} host_platform={} via_relay={bh_via_relay})",
                                            u64::from(preconfirm_no_idr_ticks) * 330,
                                            cli_bh.host_platform,
                                        ),
                                    );
                                }
                            }
                            if cli_bh.frames.has_h264_frames()
                                || cli_bh.frames.latest().is_some()
                            {
                                continue;
                            }
                            if sub_track.strikes_for_sub < 5 {
                                sub_track.strikes_for_sub += 1;
                                // Throttle pre-first-frame PLI on relays to ~1.0s instead of 330ms
                                // so Frame-0 IDR isn't multiplied across 3M–5M pipes (`docs/33` §4).
                                if !cli_bh.active_via_relay() || sub_track.strikes_for_sub % 3 == 0 {
                                    let act_ms = cli_bh.udp_activated_at_ms.load(Ordering::Relaxed);
                                    let baseline_ms = act_ms.max(sub_ms);
                                    let last_frag_ms =
                                        cli_bh.last_udp_video_frag_rx_ms.load(Ordering::Relaxed);
                                    if should_attach_preconfirm_pli_loss_hint(
                                        is_shared_udp_session,
                                        last_frag_ms,
                                        baseline_ms,
                                    ) {
                                        let _ = cli_bh.request_keyframe_with_loss_hint();
                                    } else {
                                        let _ = cli_bh.request_keyframe_with_flags(0);
                                    }
                                }
                            }
                        }
                    }
                }
            });
            let cli_udp = Arc::clone(&client);
            let ep_rx = Arc::clone(udp_ep);
            let mut rebind_rx_reader = udp_ep.rebind_tx.subscribe();
            let mut dead_rx_udp = dead_tx.subscribe();
            let ep_probe = Arc::clone(udp_ep);
            let mut rebind_rx_probe = udp_ep.rebind_tx.subscribe();
            let cli_probe = Arc::clone(&client);
            let mut dead_rx_probe = dead_tx.subscribe();
            let mut epoch_rx_probe = media_lane_epoch_tx.subscribe();
            let bound_epoch_probe = *epoch_rx_probe.borrow();
            let mut epoch_rx_udp = media_lane_epoch_tx.subscribe();
            let bound_epoch_udp = *epoch_rx_udp.borrow();
            let last_rx_udp = Arc::clone(&last_rx_ms);
            tokio::spawn(async move {
                let mut bind_seq = 1u64;
                if udp_initial_allowed {
                    for fast_ms in [0u64, 140, 420] {
                        if fast_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(fast_ms)).await;
                        }
                        if !cli_probe.is_connected() {
                            return;
                        }
                        let cur_sock = ep_probe.sock.read().ok().map(|g| Arc::clone(&g));
                        let Some(sock_probe) = cur_sock else {
                            return;
                        };
                        if let Some(ref bmac) = relay_ctrl_bind_mac {
                            let bpkt = crate::udp_fast::build_relay_bind_datagram(
                                false,
                                ep_probe.cipher.session_id,
                                bind_seq,
                                bmac,
                            );
                            bind_seq = bind_seq.wrapping_add(1);
                            let _ = ep_probe.send_dgram(&sock_probe, &bpkt).await;
                        }
                        let now_us = session_started_at.elapsed().as_micros() as u64;
                        let rx_ok = cli_probe.udp_active.load(Ordering::Relaxed);
                        if let Ok(probe) = crate::udp_fast::seal_client_probe_with_rx_state(
                            &ep_probe.cipher,
                            now_us,
                            rx_ok,
                        )
                            && ep_probe.send_dgram(&sock_probe, &probe).await.is_ok()
                            && let Some(ref m) = ep_probe.relay_meter
                        {
                            m.tx_bytes.fetch_add(probe.len() as u64, Ordering::Relaxed);
                        }
                    }
                    // Automatic Virtual-NIC Fallback: if initial physical-NIC KRP-UDP probe did not
                    // activate within 220ms after the 3-burst handshake, seamlessly fall back to the
                    // virtual NIC / OS routing table so SD-WAN/VPN routes also achieve KRP-UDP P2P!
                    if udp_used_physical_bind && !cli_probe.udp_active.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(220)).await;
                        let cur_ms = session_started_at.elapsed().as_millis().max(1) as u64;
                        let demoted_until = cli_probe.effective_udp_demoted_until_ms();
                        if cli_probe.is_connected()
                            && !cli_probe.udp_active.load(Ordering::Relaxed)
                            && !should_skip_udp_rebind(demoted_until, cur_ms)
                            && let Some((fb_sock, _)) =
                                bind_connected_client_udp_socket_with_mode(
                                    ep_probe.current_peer_addr(),
                                    false,
                                    !ep_probe.is_unconnected_mux,
                                )
                                && let Ok(mut g) = ep_probe.sock.write() {
                                    *g = Arc::new(fb_sock);
                                    ep_probe.rebind_tx.send_modify(|v| *v = v.wrapping_add(1));
                                }
                    }
                }
                let mut unactivated_ticks = 0u32;
                let mut probe_unact_rebinds = 0u32;
                let mut logged_lan_udp_inactive = false;
                let mut ticker = tokio::time::interval(Duration::from_millis(1000));
                ticker.tick().await;
                loop {
                    tokio::select! {
                        _ = dead_rx_probe.changed() => break,
                        _ = epoch_rx_probe.changed() => {
                            if *epoch_rx_probe.borrow() != bound_epoch_probe {
                                break;
                            }
                        }
                        changed = rebind_rx_probe.changed() => {
                            if changed.is_err() || !cli_probe.is_connected() {
                                break;
                            }
                            let _ = rebind_rx_probe.borrow_and_update();
                            // Immediate 2-burst active migration bind + probe on new OS route (<10ms roaming!)
                            if let Some(sock_probe) = ep_probe.sock.read().ok().map(|g| Arc::clone(&g)) {
                                for burst_ms in [0u64, 65] {
                                    if burst_ms > 0 {
                                        tokio::time::sleep(Duration::from_millis(burst_ms)).await;
                                    }
                                    if let Some(ref bmac) = relay_ctrl_bind_mac {
                                        let bpkt = crate::udp_fast::build_relay_bind_datagram(
                                            false,
                                            ep_probe.cipher.session_id,
                                            bind_seq,
                                            bmac,
                                        );
                                        bind_seq = bind_seq.wrapping_add(1);
                                        let _ = ep_probe.send_dgram(&sock_probe, &bpkt).await;
                                    }
                                    let now_us = session_started_at.elapsed().as_micros() as u64;
                                    let rx_ok = cli_probe.udp_active.load(Ordering::Relaxed);
                                    if let Ok(probe) = crate::udp_fast::seal_client_probe_with_rx_state(
                                        &ep_probe.cipher,
                                        now_us,
                                        rx_ok,
                                    )
                                        && ep_probe.send_dgram(&sock_probe, &probe).await.is_ok()
                                        && let Some(ref m) = ep_probe.relay_meter
                                    {
                                        m.tx_bytes.fetch_add(probe.len() as u64, Ordering::Relaxed);
                                    }
                                }
                            }
                        }
                        _ = ticker.tick() => {
                            if !cli_probe.is_connected() {
                                break;
                            }
                            let rx_ok = cli_probe.udp_active.load(Ordering::Relaxed);
                            let mut reliable_active = false;
                            if rx_ok {
                                unactivated_ticks = 0;
                                probe_unact_rebinds = 0;
                            } else {
                                unactivated_ticks = unactivated_ticks.saturating_add(1);
                                if !logged_lan_udp_inactive
                                    && unactivated_ticks >= 3
                                    && !cli_probe.active_via_relay()
                                    && cli_probe.udp_activated_at_ms.load(Ordering::Relaxed) == 0
                                    && cli_probe
                                        .udp_video_demoted_until_ms
                                        .load(Ordering::Relaxed)
                                        == 0
                                {
                                    logged_lan_udp_inactive = true;
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Warn,
                                        "net.udp",
                                        &format!(
                                            "direct KRP-UDP failed to activate after initial probe burst + fallback window (peer={}, is_lan={}, phys_bind={}, initial_allowed={}); staying on TCP",
                                            ep_probe.current_peer_addr(),
                                            cli_probe.is_lan_endpoint,
                                            udp_used_physical_bind,
                                            udp_initial_allowed,
                                        ),
                                    );
                                }
                                // Silently retry rebinding onto fresh physical/virtual NIC routes every 4s
                                // when KRP-UDP is idle and not yet activated (capped at 3 attempts), and keep
                                // lightweight 2s recovery probes running whenever TCP reliable video is active
                                // (without rebinding) so post-cooldown Tailscale/NAT links re-confirm
                                // `rx_confirmed = true` on the host instead of deadlocking on TCP.
                                let now_ms = session_started_at.elapsed().as_millis().max(1) as u64;
                                let demoted_until = cli_probe.effective_udp_demoted_until_ms();
                                let act_ms = cli_probe.udp_activated_at_ms.load(Ordering::Relaxed);
                                let last_v_ms =
                                    cli_probe.last_udp_video_rx_ms.load(Ordering::Relaxed);
                                let last_tcp_v_ms =
                                    cli_probe.last_tcp_video_rx_ms.load(Ordering::Relaxed);
                                reliable_active = is_reliable_stream_video_active(
                                    now_ms,
                                    last_v_ms,
                                    last_tcp_v_ms,
                                );
                                if unactivated_ticks.is_multiple_of(4)
                                    && should_attempt_udp_rebind(
                                        act_ms,
                                        probe_unact_rebinds,
                                        reliable_active,
                                    )
                                    && !should_skip_udp_rebind(demoted_until, now_ms)
                                {
                                    let prefer_phys = !cli_probe.active_via_relay()
                                        && ((unactivated_ticks / 4) % 2 == 1);
                                    if act_ms == 0 {
                                        probe_unact_rebinds = probe_unact_rebinds.saturating_add(1);
                                    }
                                    let _ = cli_probe.rebind_udp_fast_path_with_mode(prefer_phys);
                                }
                                if !should_send_recovery_udp_probe(
                                    false,
                                    reliable_active,
                                    unactivated_ticks,
                                    demoted_until,
                                    now_ms,
                                ) {
                                    continue;
                                }
                            }
                            let Some(sock_probe) = ep_probe.sock.read().ok().map(|g| Arc::clone(&g)) else {
                                break;
                            };
                            if let Some(ref bmac) = relay_ctrl_bind_mac {
                                let bpkt = crate::udp_fast::build_relay_bind_datagram(
                                    false,
                                    ep_probe.cipher.session_id,
                                    bind_seq,
                                    bmac,
                                );
                                bind_seq = bind_seq.wrapping_add(1);
                                if ep_probe.send_dgram(&sock_probe, &bpkt).await.is_err() {
                                    let act_ms =
                                        cli_probe.udp_activated_at_ms.load(Ordering::Relaxed);
                                    if should_attempt_udp_rebind(
                                        act_ms,
                                        probe_unact_rebinds,
                                        reliable_active,
                                    ) {
                                        if act_ms == 0 {
                                            probe_unact_rebinds =
                                                probe_unact_rebinds.saturating_add(1);
                                        }
                                        cli_probe.rebind_udp_fast_path();
                                    }
                                    continue;
                                }
                            }
                            let burst_n = if !rx_ok
                                && cli_probe.udp_demote_round.load(Ordering::Relaxed) > 0
                            {
                                crate::p2p::subtransport::FULL_MTU_BURST_PROBE_COUNT
                            } else {
                                1
                            };
                            for _ in 0..burst_n {
                                let now_us = session_started_at.elapsed().as_micros() as u64;
                                if let Ok(probe) = crate::udp_fast::seal_client_probe_with_rx_state(
                                    &ep_probe.cipher,
                                    now_us,
                                    rx_ok,
                                ) {
                                    if ep_probe.send_dgram(&sock_probe, &probe).await.is_ok() {
                                        if let Some(ref m) = ep_probe.relay_meter {
                                            m.tx_bytes
                                                .fetch_add(probe.len() as u64, Ordering::Relaxed);
                                        }
                                    } else {
                                        let act_ms =
                                            cli_probe.udp_activated_at_ms.load(Ordering::Relaxed);
                                        if should_attempt_udp_rebind(
                                            act_ms,
                                            probe_unact_rebinds,
                                            reliable_active,
                                        ) {
                                            if act_ms == 0 {
                                                probe_unact_rebinds =
                                                    probe_unact_rebinds.saturating_add(1);
                                            }
                                            cli_probe.rebind_udp_fast_path();
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            });
            tokio::spawn(async move {
                let mut buf = vec![0u8; 2048];
                let mut reasm = crate::udp_fast::UdpVideoReassembler::default();
                let mut rtt_filter = UdpRttMedianFilter::default();
                let mut observed_reasm_epoch = cli_udp.frames.stream_epoch();
                let mut last_udp_rx = Instant::now();
                let mut last_pli_at = Instant::now() - Duration::from_secs(2);
                let mut no_progress_streak = 0u32;
                let mut first_no_progress_at: Option<Instant> = None;
                let mut unreach_backoff_step = 0u32;
                let mut unactivated_rebind_attempts = 0u32;
                let mut last_rebind_at: Option<Instant> = None;
                let mut tlp_tick = tokio::time::interval(Duration::from_millis(14));
                tlp_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut shared_silence_tick = tokio::time::interval(Duration::from_secs(2));
                shared_silence_tick
                    .set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut cur_sock = match ep_rx.sock.read().ok() {
                    Some(g) => Arc::clone(&g),
                    None => return,
                };
                let run_nat44_stun_punch = |sock_p: Arc<tokio::net::UdpSocket>,
                                            cli_p: Arc<KrpRemoteClient>,
                                            ep_p: Arc<UdpFastEndpoint>,
                                            mut dead_p: watch::Receiver<bool>| async move {
                    let stun_report = tokio::select! {
                        _ = dead_p.changed() => return,
                        r = crate::preflight::discover_stun_report_on_udp_socket_with_extra(
                            &sock_p,
                            None,
                            Duration::from_millis(180),
                        ) => r,
                    };
                    let local_port = sock_p.local_addr().map(|a| a.port()).unwrap_or(0);
                    let stun_ports: Vec<u16> =
                        stun_report.mapped_addrs.iter().map(|sa| sa.port()).collect();
                    if stun_ports.iter().any(|&p| p >= 1024) {
                        let ports = build_nat44_udp_punch_ports(local_port, &stun_ports);
                        if !ports.is_empty()
                            && let Ok(payload) = kuku_proto::KrpExtPayload::try_new(
                                serde_json::json!({ "ports": ports }),
                            )
                        {
                            let cli_rpc = Arc::clone(&cli_p);
                            tokio::spawn(async move {
                                let _ = cli_rpc
                                    .call_rpc(
                                        KrpRpcRequest::KrpExtension {
                                            target_id: None,
                                            schema: "krp.udp.punch.v1".to_owned(),
                                            must_understand: false,
                                            payload,
                                        },
                                        3,
                                    )
                                    .await;
                            });
                            let cli_burst = Arc::clone(&cli_p);
                            let ep_burst = Arc::clone(&ep_p);
                            let mut dead_rx_burst = dead_p.clone();
                            tokio::spawn(async move {
                                for delay_ms in [0u64, 60, 160] {
                                    if delay_ms > 0 {
                                        tokio::select! {
                                            _ = dead_rx_burst.changed() => return,
                                            _ = tokio::time::sleep(Duration::from_millis(delay_ms)) => {}
                                        }
                                    }
                                    if !cli_burst.is_connected() {
                                        return;
                                    }
                                    let Some(sock_b) =
                                        ep_burst.sock.read().ok().map(|g| Arc::clone(&g))
                                    else {
                                        return;
                                    };
                                    let now_us = session_started_at.elapsed().as_micros() as u64;
                                    let rx_ok = cli_burst.udp_active.load(Ordering::Relaxed);
                                    if let Ok(probe) =
                                        crate::udp_fast::seal_client_probe_with_rx_state(
                                            &ep_burst.cipher,
                                            now_us,
                                            rx_ok,
                                        )
                                        && ep_burst.send_dgram(&sock_b, &probe).await.is_ok()
                                        && let Some(ref m) = ep_burst.relay_meter
                                    {
                                        m.tx_bytes
                                            .fetch_add(probe.len() as u64, Ordering::Relaxed);
                                    }
                                }
                            });
                        }
                    }
                };
                if needs_nat44_stun_punch && shared_udp_fast_rx.is_none() {
                    run_nat44_stun_punch(
                        Arc::clone(&cur_sock),
                        Arc::clone(&cli_udp),
                        Arc::clone(&ep_rx),
                        dead_rx_udp.clone(),
                    )
                    .await;
                }
                let mtu_burst_tracker =
                    Mutex::new(crate::p2p::subtransport::MtuBurstProbeTracker::new());
                let last_probe_ack_confirm_ms = std::sync::atomic::AtomicU64::new(0);
                let loss_pli_streak = AtomicU8::new(0);
                let try_activate_udp = |is_confirmed_video_pkt: bool,
                                        cur_mono_ms: u64,
                                        demoted_until: u64,
                                        cur_sock: &Arc<tokio::net::UdpSocket>| {
                    let cur_net_ep =
                        crate::p2p::env::NetworkEnvManager::global().current_epoch();
                    if !cli_udp.udp_circuit_breaker.is_udp_permitted(cur_net_ep) {
                        return;
                    }
                    let act_ms = cli_udp.udp_activated_at_ms.load(Ordering::Relaxed);
                    let last_v_ms = cli_udp.last_udp_video_rx_ms.load(Ordering::Relaxed);
                    let last_tcp_v_ms = cli_udp.last_tcp_video_rx_ms.load(Ordering::Relaxed);
                    let last_tcp_takeover_ms = cli_udp.last_tcp_takeover_ms.load(Ordering::Relaxed);
                    let is_udp_only_leg = cli_udp.active_addr().starts_with("udp://");
                    let demote_round = cli_udp.udp_demote_round.load(Ordering::Relaxed);
                    let burst_verified = mtu_burst_tracker
                        .lock()
                        .ok()
                        .is_some_and(|t| t.is_verified_for_round(demote_round));
                    if !is_udp_only_leg
                        && !is_confirmed_video_pkt
                        && ((demote_round > 0 && !burst_verified)
                            || (last_tcp_takeover_ms > 0 && last_tcp_takeover_ms >= last_v_ms))
                    {
                        return;
                    }
                    let newly_activated = if can_activate_udp_on_packet_for_transport(
                        is_confirmed_video_pkt,
                        cur_mono_ms,
                        demoted_until,
                        act_ms,
                        last_v_ms,
                        last_tcp_v_ms,
                        last_tcp_takeover_ms,
                        demote_round,
                        is_udp_only_leg,
                    ) {
                        !cli_udp.udp_active.swap(true, Ordering::Relaxed)
                    } else {
                        false
                    };
                    if newly_activated {
                        cli_udp
                            .udp_activated_at_ms
                            .store(cur_mono_ms, Ordering::Relaxed);
                        cli_udp.tcp_frames_at_udp_act.store(
                            cli_udp.tcp_video_frames_rx.load(Ordering::Relaxed),
                            Ordering::Relaxed,
                        );
                        cli_udp.set_all_stores_striped_tcp_mode(false);
                        let confirm_us = session_started_at.elapsed().as_micros() as u64;
                        if let Ok(confirm_pkt) = crate::udp_fast::seal_client_probe_with_rx_state(
                            &ep_rx.cipher,
                            confirm_us,
                            true,
                        )
                            && ep_rx.try_send_dgram(cur_sock, &confirm_pkt).is_ok()
                            && let Some(ref m) = ep_rx.relay_meter
                        {
                            m.tx_bytes
                                .fetch_add(confirm_pkt.len() as u64, Ordering::Relaxed);
                        }
                    }
                    if cli_udp.udp_active.load(Ordering::Relaxed) {
                        last_rx_udp.store(cur_mono_ms, Ordering::Relaxed);
                    }
                };
                let process_one_fast_pkt = |pkt: &mut [u8],
                                                peer_src: Option<std::net::SocketAddr>,
                                                deferred_v6_probe_check: bool,
                                                reasm: &mut crate::udp_fast::UdpVideoReassembler,
                                                rtt_filter: &mut UdpRttMedianFilter,
                                                observed_reasm_epoch: &mut u64,
                                                last_udp_rx: &mut Instant,
                                                last_pli_at: &mut Instant,
                                                no_progress_streak: &mut u32,
                                                first_no_progress_at: &mut Option<Instant>,
                                                unreach_backoff_step: &mut u32,
                                                cur_sock: &Arc<tokio::net::UdpSocket>| {
                    let n = pkt.len();
                    if n >= 20
                        && pkt[0..2] == crate::udp_fast::KRP_UDP_MAGIC
                        && pkt[2] == crate::udp_fast::UDP_PKT_RELAY_BIND_ACK
                    {
                        return;
                    }
                    let Some((kind, plain, is_authenticated_udp)) =
                        crate::udp_fast::open_host_datagram_in_place_with_auth(&ep_rx.cipher, pkt)
                    else {
                        return;
                    };
                    if deferred_v6_probe_check {
                        let Some(src_addr) = peer_src else {
                            return;
                        };
                        if kind != crate::udp_fast::UDP_PKT_PROBE_ACK
                            || plain.len() < 8
                            || !should_accept_verified_probe_ack_peer(
                                ep_rx.current_peer_addr(),
                                src_addr,
                                is_authenticated_udp,
                            )
                        {
                            return;
                        }
                        ep_rx.update_peer_addr(src_addr);
                    }
                    if let Some(ref m) = ep_rx.relay_meter {
                        m.rx_bytes.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    let cur_mono_ms = session_started_at.elapsed().as_millis().max(1) as u64;
                    let demoted_until =
                        cli_udp.udp_video_demoted_until_ms.load(Ordering::Relaxed);
                    if is_authenticated_udp {
                        *last_udp_rx = Instant::now();
                        *unreach_backoff_step = 0;
                        let is_udp_video_pkt = matches!(
                            kind,
                            crate::udp_fast::UDP_PKT_VIDEO_FRAG
                                | crate::udp_fast::UDP_PKT_VIDEO_RTX
                                | crate::udp_fast::UDP_PKT_VIDEO_FEC_PARITY
                        );
                        let demote_round = cli_udp.udp_demote_round.load(Ordering::Relaxed);
                        if kind == crate::udp_fast::UDP_PKT_PROBE_ACK
                            && let Ok(mut bt) = mtu_burst_tracker.lock()
                        {
                            let _ = bt.record_probe_ack_and_check_ready(
                                demote_round,
                                demote_round > 0,
                                Instant::now(),
                            );
                        }
                        // After a prior UDP demotion (`demote_round >= 1`), a single stray or
                        // orphan fragment must NOT immediately flip `udp_active = true`, clear
                        // `striped_tcp_mode`, or send `rx_confirmed = true`. Defer promotion until
                        // reassembly yields a complete decodable frame (`did_progress`).
                        if !is_udp_video_pkt || demote_round == 0 {
                            try_activate_udp(is_udp_video_pkt, cur_mono_ms, demoted_until, cur_sock);
                        } else if cli_udp.udp_active.load(Ordering::Relaxed) {
                            last_rx_udp.store(cur_mono_ms, Ordering::Relaxed);
                        }
                    }
                    match kind {
                        crate::udp_fast::UDP_PKT_PROBE_ACK if plain.len() >= 8 => {
                            if let Ok(raw8) = plain[..8].try_into() {
                                let sent_us = u64::from_le_bytes(raw8);
                                let cur_us = session_started_at.elapsed().as_micros() as u64;
                                let udp_active_now = cli_udp.udp_active.load(Ordering::Relaxed);
                                let last_udp_v_ms =
                                    cli_udp.last_udp_video_rx_ms.load(Ordering::Relaxed);
                                let last_tcp_v_ms =
                                    cli_udp.last_tcp_video_rx_ms.load(Ordering::Relaxed);
                                if cur_us >= sent_us {
                                    let rtt = rtt_filter.record_rtt_us(cur_us - sent_us);
                                    if should_udp_probe_ack_write_live_rtt(
                                        udp_active_now,
                                        cli_udp.active_via_relay(),
                                        demoted_until,
                                        cur_mono_ms,
                                        last_udp_v_ms,
                                        last_tcp_v_ms,
                                    ) {
                                        cli_udp.live_rtt_ms.store(rtt, Ordering::Relaxed);
                                        cli_udp.frames.set_live_rtt_ms(rtt);
                                    }
                                }
                                let prev_confirm =
                                    last_probe_ack_confirm_ms.load(Ordering::Relaxed);
                                let reliable_active = is_reliable_stream_video_active(
                                    cur_mono_ms,
                                    last_udp_v_ms,
                                    last_tcp_v_ms,
                                );
                                if should_send_probe_ack_rx_confirm(
                                    udp_active_now,
                                    reliable_active,
                                    is_udp_video_demoted_at(demoted_until, cur_mono_ms),
                                    cur_mono_ms,
                                    prev_confirm,
                                ) && let Ok(confirm_pkt) =
                                    crate::udp_fast::seal_client_probe_with_rx_state(
                                        &ep_rx.cipher,
                                        cur_us,
                                        true,
                                    )
                                {
                                    last_probe_ack_confirm_ms
                                        .store(cur_mono_ms, Ordering::Relaxed);
                                    if ep_rx.try_send_dgram(cur_sock, &confirm_pkt).is_ok()
                                        && let Some(ref m) = ep_rx.relay_meter
                                    {
                                        m.tx_bytes
                                            .fetch_add(confirm_pkt.len() as u64, Ordering::Relaxed);
                                    }
                                }
                            }
                        }
                        crate::udp_fast::UDP_PKT_AUDIO_FRAME => {
                            ingest_inbound_audio_packet(&cli_udp, plain);
                        }
                        crate::udp_fast::UDP_PKT_VIDEO_FRAG
                        | crate::udp_fast::UDP_PKT_VIDEO_RTX
                        | crate::udp_fast::UDP_PKT_VIDEO_FEC_PARITY => {
                            if is_udp_video_demoted_at(demoted_until, cur_mono_ms)
                                && is_reliable_stream_video_active(
                                    cur_mono_ms,
                                    cli_udp.last_udp_video_rx_ms.load(Ordering::Relaxed),
                                    cli_udp.last_tcp_video_rx_ms.load(Ordering::Relaxed),
                                )
                            {
                                if reasm.has_inflight() {
                                    reasm.reset();
                                    *no_progress_streak = 0;
                                    *first_no_progress_at = None;
                                    cli_udp.first_orphan_frag_ms.store(0, Ordering::Relaxed);
                                    cli_udp.udp_reasm_inflight_count.store(0, Ordering::Relaxed);
                                    cli_udp.udp_reasm_oldest_inflight_seq.store(0, Ordering::Relaxed);
                                    cli_udp.frames.set_reasm_oldest_inflight_seq(0);
                                }
                                return;
                            }
                            let cur_epoch = cli_udp.frames.stream_epoch();
                            if cur_epoch != *observed_reasm_epoch {
                                *observed_reasm_epoch = cur_epoch;
                                reasm.reset();
                                *no_progress_streak = 0;
                                *first_no_progress_at = None;
                                cli_udp.first_orphan_frag_ms.store(0, Ordering::Relaxed);
                                cli_udp.udp_reasm_inflight_count.store(0, Ordering::Relaxed);
                                cli_udp.udp_reasm_oldest_inflight_seq.store(0, Ordering::Relaxed);
                                cli_udp.frames.set_reasm_oldest_inflight_seq(0);
                            }
                            let outcome = reasm.push_datagram(kind, plain, Instant::now());
                            let oldest_inflight_seq = reasm.oldest_inflight_seq();
                            cli_udp
                                .udp_reasm_inflight_count
                                .store(reasm.inflight_count(), Ordering::Relaxed);
                            cli_udp
                                .udp_reasm_oldest_inflight_seq
                                .store(oldest_inflight_seq, Ordering::Relaxed);
                            cli_udp
                                .frames
                                .set_reasm_oldest_inflight_seq(oldest_inflight_seq);
                            let has_nack_requests = !outcome.nack_requests.is_empty();
                            for (nack_seq, missing_idxs) in outcome.nack_requests {
                                if let Ok(nack_pkt) = crate::udp_fast::seal_client_video_nack(
                                    &ep_rx.cipher,
                                    nack_seq,
                                    &missing_idxs,
                                )
                                    && ep_rx.try_send_dgram(cur_sock, &nack_pkt).is_ok()
                                {
                                    cli_udp.udp_nack_sent_count.fetch_add(1, Ordering::Relaxed);
                                    if let Some(ref m) = ep_rx.relay_meter {
                                        m.tx_bytes
                                            .fetch_add(nack_pkt.len() as u64, Ordering::Relaxed);
                                    }
                                }
                            }
                            if outcome.fec_recovered || outcome.rtx_recovered {
                                cli_udp.fec_recovered_count.fetch_add(1, Ordering::Relaxed);
                                cli_udp
                                    .pending_ack_flags
                                    .fetch_or(VIDEO_ACK_FLAG_FEC_RECOVERED, Ordering::Relaxed);
                            }
                            let eff_rtt_ms = cli_udp.live_rtt_ms.load(Ordering::Relaxed);
                            if outcome.loss_detected {
                                cli_udp.udp_loss_events_count.fetch_add(1, Ordering::Relaxed);
                                cli_udp
                                    .pending_ack_flags
                                    .fetch_or(VIDEO_ACK_FLAG_UDP_LOSS_HINT, Ordering::Relaxed);
                                let streak = loss_pli_streak.load(Ordering::Relaxed);
                                let min_pli_ms =
                                    udp_loss_pli_interval_ms_for_rtt(streak, eff_rtt_ms);
                                if last_pli_at.elapsed() >= Duration::from_millis(min_pli_ms) {
                                    *last_pli_at = Instant::now();
                                    loss_pli_streak.store(streak.saturating_add(1), Ordering::Relaxed);
                                    cli_udp.udp_loss_pli_count.fetch_add(1, Ordering::Relaxed);
                                    let _ = cli_udp.request_keyframe_with_loss_hint();
                                }
                            } else if last_pli_at.elapsed() >= Duration::from_secs(3) {
                                loss_pli_streak.store(0, Ordering::Relaxed);
                            }
                            if let Some(full_pkt) = outcome.completed_frame {
                                let did_progress =
                                    ingest_inbound_video_packet(&cli_udp, &full_pkt, true);
                                if did_progress {
                                    if is_authenticated_udp
                                        && cli_udp.udp_demote_round.load(Ordering::Relaxed) >= 1
                                    {
                                        try_activate_udp(true, cur_mono_ms, demoted_until, cur_sock);
                                    }
                                    *no_progress_streak = 0;
                                    *first_no_progress_at = None;
                                    if !outcome.loss_detected
                                        && last_pli_at.elapsed() >= Duration::from_secs(3)
                                    {
                                        loss_pli_streak.store(0, Ordering::Relaxed);
                                    }
                                    cli_udp
                                        .last_udp_video_rx_ms
                                        .store(cur_mono_ms, Ordering::Relaxed);
                                    cli_udp.first_unanswered_req_ms.store(0, Ordering::Relaxed);
                                    cli_udp.first_orphan_frag_ms.store(0, Ordering::Relaxed);
                                } else {
                                    // Orphan pre-IDR or post-gap P-frames do not produce decodable
                                    // video; keep tracking them as orphan activity so UDP drought /
                                    // blackhole breakers still fire when IDR bursts keep dropping.
                                    cli_udp
                                        .udp_no_progress_frames_count
                                        .fetch_add(1, Ordering::Relaxed);
                                    cli_udp
                                        .udp_orphan_pkts_count
                                        .fetch_add(1, Ordering::Relaxed);
                                    let last_v =
                                        cli_udp.last_udp_video_rx_ms.load(Ordering::Relaxed);
                                    cli_udp
                                        .last_udp_video_frag_rx_ms
                                        .store(cur_mono_ms, Ordering::Relaxed);
                                    let cur_first =
                                        cli_udp.first_orphan_frag_ms.load(Ordering::Relaxed);
                                    if cur_first == 0 || cur_first < last_v {
                                        let _ = cli_udp.first_orphan_frag_ms.compare_exchange(
                                            cur_first,
                                            cur_mono_ms,
                                            Ordering::Relaxed,
                                            Ordering::Relaxed,
                                        );
                                    }
                                    if VideoFrameHeader::decode_packet_with_hybrid(&full_pkt)
                                        .is_ok_and(|(hdr, _, _)| !hdr.keyframe)
                                    {
                                        let now = Instant::now();
                                        *no_progress_streak =
                                            no_progress_streak.saturating_add(1);
                                        let stall_since = *first_no_progress_at.get_or_insert(now);
                                        if should_request_no_progress_pli_for_rtt(
                                            *no_progress_streak,
                                            now.saturating_duration_since(stall_since),
                                            eff_rtt_ms,
                                            reasm.has_inflight(),
                                        ) {
                                            let streak = loss_pli_streak.load(Ordering::Relaxed);
                                            let min_pli_ms = udp_loss_pli_interval_ms_for_rtt(
                                                streak, eff_rtt_ms,
                                            );
                                            if last_pli_at.elapsed()
                                                >= Duration::from_millis(min_pli_ms)
                                            {
                                                *last_pli_at = now;
                                                loss_pli_streak.store(
                                                    streak.saturating_add(1),
                                                    Ordering::Relaxed,
                                                );
                                                cli_udp
                                                    .udp_loss_pli_count
                                                    .fetch_add(1, Ordering::Relaxed);
                                                let _ = cli_udp.request_keyframe_with_loss_hint();
                                            }
                                        }
                                    }
                                }
                            } else if reasm.has_inflight() {
                                let prev_frag_ms = cli_udp
                                    .last_udp_video_frag_rx_ms
                                    .swap(cur_mono_ms, Ordering::Relaxed);
                                let last_v = cli_udp.last_udp_video_rx_ms.load(Ordering::Relaxed);
                                let cur_first =
                                    cli_udp.first_orphan_frag_ms.load(Ordering::Relaxed);
                                let effective_first = if cur_first == 0
                                    || cur_first < last_v
                                    || cur_mono_ms.saturating_sub(prev_frag_ms) > 2_500
                                {
                                    let _ = cli_udp.first_orphan_frag_ms.compare_exchange(
                                        cur_first,
                                        cur_mono_ms,
                                        Ordering::Relaxed,
                                        Ordering::Relaxed,
                                    );
                                    cur_mono_ms
                                } else {
                                    cur_first
                                };
                                if should_count_inflight_udp_orphan_pkt(
                                    outcome.loss_detected,
                                    has_nack_requests,
                                    reasm.inflight_count(),
                                    cur_mono_ms,
                                    effective_first,
                                    last_v,
                                ) {
                                    cli_udp
                                        .udp_orphan_pkts_count
                                        .fetch_add(1, Ordering::Relaxed);
                                }
                            }
                        }
                        _ => {}
                    }
                };

                loop {
                    tokio::select! {
                        _ = dead_rx_udp.changed() => break,
                        _ = epoch_rx_udp.changed() => {
                            if *epoch_rx_udp.borrow() != bound_epoch_udp {
                                break;
                            }
                        }
                        changed = rebind_rx_reader.changed() => {
                            if changed.is_err() {
                                break;
                            }
                            let _ = rebind_rx_reader.borrow_and_update();
                            no_progress_streak = 0;
                            first_no_progress_at = None;
                            if let Ok(g) = ep_rx.sock.read() {
                                cur_sock = Arc::clone(&g);
                            }
                            if needs_nat44_stun_punch && shared_udp_fast_rx.is_none() {
                                tokio::spawn(run_nat44_stun_punch(
                                    Arc::clone(&cur_sock),
                                    Arc::clone(&cli_udp),
                                    Arc::clone(&ep_rx),
                                    dead_rx_udp.clone(),
                                ));
                            }
                        }
                        _ = tlp_tick.tick(), if reasm.has_inflight() => {
                            let cur_mono_ms = session_started_at.elapsed().as_millis().max(1) as u64;
                            let demoted_until =
                                cli_udp.udp_video_demoted_until_ms.load(Ordering::Relaxed);
                            if is_udp_video_demoted_at(demoted_until, cur_mono_ms) {
                                reasm.reset();
                                no_progress_streak = 0;
                                first_no_progress_at = None;
                                cli_udp.first_orphan_frag_ms.store(0, Ordering::Relaxed);
                                cli_udp.udp_reasm_inflight_count.store(0, Ordering::Relaxed);
                                cli_udp.udp_reasm_oldest_inflight_seq.store(0, Ordering::Relaxed);
                                cli_udp.frames.set_reasm_oldest_inflight_seq(0);
                                continue;
                            }
                            let rtt = cli_udp.live_rtt_ms.load(Ordering::Relaxed);
                            let tlp_nacks = reasm.poll_tail_loss_nacks(Instant::now(), rtt);
                            if !reasm.has_inflight() {
                                cli_udp.first_orphan_frag_ms.store(0, Ordering::Relaxed);
                            }
                            let oldest_inflight_seq = reasm.oldest_inflight_seq();
                            cli_udp
                                .udp_reasm_inflight_count
                                .store(reasm.inflight_count(), Ordering::Relaxed);
                            cli_udp
                                .udp_reasm_oldest_inflight_seq
                                .store(oldest_inflight_seq, Ordering::Relaxed);
                            cli_udp
                                .frames
                                .set_reasm_oldest_inflight_seq(oldest_inflight_seq);
                            for (nack_seq, missing_idxs) in tlp_nacks {
                                if let Ok(nack_pkt) = crate::udp_fast::seal_client_video_nack(
                                    &ep_rx.cipher,
                                    nack_seq,
                                    &missing_idxs,
                                )
                                    && ep_rx.try_send_dgram(&cur_sock, &nack_pkt).is_ok()
                                    && let Some(ref m) = ep_rx.relay_meter
                                {
                                    m.tx_bytes
                                        .fetch_add(nack_pkt.len() as u64, Ordering::Relaxed);
                                }
                            }
                        }
                        shared_pkt = async {
                            match shared_udp_fast_rx.as_mut() {
                                Some(rx) => rx.recv().await,
                                None => std::future::pending().await,
                            }
                        }, if shared_udp_fast_rx.is_some() => {
                            let Some(mut first_pkt) = shared_pkt else {
                                break;
                            };
                            process_one_fast_pkt(&mut first_pkt, None, false, &mut reasm, &mut rtt_filter, &mut observed_reasm_epoch, &mut last_udp_rx, &mut last_pli_at, &mut no_progress_streak, &mut first_no_progress_at, &mut unreach_backoff_step, &cur_sock);
                            if let Some(ref mut rx) = shared_udp_fast_rx {
                                for _ in 0..31 {
                                    let Ok(mut next_pkt) = rx.try_recv() else {
                                        break;
                                    };
                                    process_one_fast_pkt(&mut next_pkt, None, false, &mut reasm, &mut rtt_filter, &mut observed_reasm_epoch, &mut last_udp_rx, &mut last_pli_at, &mut no_progress_streak, &mut first_no_progress_at, &mut unreach_backoff_step, &cur_sock);
                                }
                            }
                        }
                        _ = shared_silence_tick.tick(), if shared_udp_fast_rx.is_some() => {
                            if last_udp_rx.elapsed() >= Duration::from_millis(4500)
                                && cli_udp.udp_active.load(Ordering::Relaxed)
                            {
                                no_progress_streak = 0;
                                first_no_progress_at = None;
                                cli_udp.udp_active.store(false, Ordering::Relaxed);
                                cli_udp.set_all_stores_striped_tcp_mode(multi_lane_relay);
                                cli_udp.clear_all_stores_reasm_inflight();
                                let _ = cli_udp.rebind_udp_fast_path();
                            }
                        }
                        res = tokio::time::timeout(Duration::from_secs(2), async {
                            if ep_rx.is_unconnected_mux {
                                cur_sock
                                    .recv_from(&mut buf)
                                    .await
                                    .map(|(n, src)| (n, Some(src)))
                            } else {
                                cur_sock.recv(&mut buf).await.map(|n| (n, None))
                            }
                        }), if shared_udp_fast_rx.is_none() => {
                            match res {
                                Ok(Ok((mut n, mut src))) if n > 0 => {
                                    for batch_i in 0..32usize {
                                        if batch_i > 0 {
                                            if ep_rx.is_unconnected_mux {
                                                match cur_sock.try_recv_from(&mut buf) {
                                                    Ok((next_n, next_src)) if next_n > 0 => {
                                                        n = next_n;
                                                        src = Some(next_src);
                                                    }
                                                    _ => break,
                                                }
                                            } else {
                                                match cur_sock.try_recv(&mut buf) {
                                                    Ok(next_n) if next_n > 0 => {
                                                        n = next_n;
                                                        src = None;
                                                    }
                                                    _ => break,
                                                }
                                            }
                                        }
                                        let mut deferred_v6_probe_check = false;
                                        if let Some(peer_src) = src {
                                            let expected_peer = ep_rx.current_peer_addr();
                                            if !should_accept_unconnected_udp_peer(
                                                peer_src,
                                                expected_peer,
                                            ) {
                                                if should_accept_verified_probe_ack_peer(
                                                    expected_peer,
                                                    peer_src,
                                                    true,
                                                ) {
                                                    deferred_v6_probe_check = true;
                                                } else {
                                                    continue;
                                                }
                                            }
                                        }
                                        process_one_fast_pkt(&mut buf[..n], src, deferred_v6_probe_check, &mut reasm, &mut rtt_filter, &mut observed_reasm_epoch, &mut last_udp_rx, &mut last_pli_at, &mut no_progress_streak, &mut first_no_progress_at, &mut unreach_backoff_step, &cur_sock);
                                    }
                                }
                                Ok(Err(e))
                                    if e.kind() == std::io::ErrorKind::ConnectionReset
                                        || e.raw_os_error() == Some(10054) =>
                                {
                                    // Transient Windows Winsock ICMP Port Unreachable: ignore without tearing down fast-path
                                }
                                Ok(Err(e)) if is_udp_unreachable_or_refused(&e) => {
                                    no_progress_streak = 0;
                                    first_no_progress_at = None;
                                    cli_udp.udp_active.store(false, Ordering::Relaxed);
                                    cli_udp.set_all_stores_striped_tcp_mode(multi_lane_relay);
                                    cli_udp.clear_all_stores_reasm_inflight();
                                    let backoff_ms = next_udp_rebind_backoff_ms(unreach_backoff_step);
                                    unreach_backoff_step = unreach_backoff_step.saturating_add(1);
                                    tokio::select! {
                                        _ = dead_rx_udp.changed() => break,
                                        changed = rebind_rx_reader.changed() => {
                                            if changed.is_err() || !cli_udp.is_connected() {
                                                break;
                                            }
                                            let _ = rebind_rx_reader.borrow_and_update();
                                            if let Ok(g) = ep_rx.sock.read() {
                                                cur_sock = Arc::clone(&g);
                                            }
                                            continue;
                                        }
                                        _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                                    }
                                    let act_ms =
                                        cli_udp.udp_activated_at_ms.load(Ordering::Relaxed);
                                    let tcp_video_flowing =
                                        cli_udp.last_tcp_video_rx_ms.load(Ordering::Relaxed) > 0;
                                    if should_attempt_udp_rebind(
                                        act_ms,
                                        unactivated_rebind_attempts,
                                        tcp_video_flowing,
                                    ) && last_rebind_at
                                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(1_500))
                                    {
                                        if act_ms == 0 {
                                            unactivated_rebind_attempts =
                                                unactivated_rebind_attempts.saturating_add(1);
                                        }
                                        last_rebind_at = Some(Instant::now());
                                        last_udp_rx = Instant::now();
                                        let _ = cli_udp.rebind_udp_fast_path();
                                    }
                                }
                                Ok(Err(_)) => {
                                    // OS interface switch invalidated previous UDP socket: self-heal with backoff guard.
                                    no_progress_streak = 0;
                                    first_no_progress_at = None;
                                    cli_udp.udp_active.store(false, Ordering::Relaxed);
                                    cli_udp.set_all_stores_striped_tcp_mode(multi_lane_relay);
                                    cli_udp.clear_all_stores_reasm_inflight();
                                    let backoff_ms = next_udp_rebind_backoff_ms(unreach_backoff_step);
                                    unreach_backoff_step = unreach_backoff_step.saturating_add(1);
                                    tokio::select! {
                                        _ = dead_rx_udp.changed() => break,
                                        changed = rebind_rx_reader.changed() => {
                                            if changed.is_err() || !cli_udp.is_connected() {
                                                break;
                                            }
                                            let _ = rebind_rx_reader.borrow_and_update();
                                            if let Ok(g) = ep_rx.sock.read() {
                                                cur_sock = Arc::clone(&g);
                                            }
                                            continue;
                                        }
                                        _ = tokio::time::sleep(Duration::from_millis(backoff_ms)) => {}
                                    }
                                    let act_ms =
                                        cli_udp.udp_activated_at_ms.load(Ordering::Relaxed);
                                    let tcp_video_flowing =
                                        cli_udp.last_tcp_video_rx_ms.load(Ordering::Relaxed) > 0;
                                    if should_attempt_udp_rebind(
                                        act_ms,
                                        unactivated_rebind_attempts,
                                        tcp_video_flowing,
                                    ) {
                                        if act_ms == 0 {
                                            unactivated_rebind_attempts =
                                                unactivated_rebind_attempts.saturating_add(1);
                                        }
                                        last_rebind_at = Some(Instant::now());
                                        last_udp_rx = Instant::now();
                                        let _ = cli_udp.rebind_udp_fast_path();
                                    }
                                }
                                _ => {
                                    if last_udp_rx.elapsed() >= Duration::from_millis(4500) {
                                        cli_udp.udp_active.store(false, Ordering::Relaxed);
                                        cli_udp.set_all_stores_striped_tcp_mode(multi_lane_relay);
                                        cli_udp.clear_all_stores_reasm_inflight();
                                        let act_ms =
                                            cli_udp.udp_activated_at_ms.load(Ordering::Relaxed);
                                        let tcp_video_flowing =
                                            cli_udp.last_tcp_video_rx_ms.load(Ordering::Relaxed)
                                                > 0;
                                        let cooldown_ok = last_rebind_at.is_none_or(|t| {
                                            t.elapsed() >= UDP_RECV_TIMEOUT_REBIND_COOLDOWN
                                        });
                                        if cooldown_ok
                                            && should_attempt_udp_rebind(
                                                act_ms,
                                                unactivated_rebind_attempts,
                                                tcp_video_flowing,
                                            )
                                        {
                                            if act_ms == 0 {
                                                unactivated_rebind_attempts =
                                                    unactivated_rebind_attempts.saturating_add(1);
                                            }
                                            last_rebind_at = Some(Instant::now());
                                            last_udp_rx = Instant::now();
                                            let _ = cli_udp.rebind_udp_fast_path();
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            });
        }

        let client_reader = Arc::clone(&client);
        let high_tx_reader = high_tx.clone();
        let dead_tx_r = dead_tx.clone();
        let mut dead_rx_r = dead_rx_r;
        let last_rx_r = Arc::clone(&last_rx_ms);
        let last_pong_or_ctrl_r = Arc::clone(&last_pong_or_ctrl_rx_ms);

        // Adaptive Single-Lane-First Striped Relay Media Pool (`docs/33` §4):
        // Open ONLY lane `0` (`__media`) at session start so 3M–5M narrowband relays avoid
        // 10-socket TLS/TCP contention & 4× CWND overshoot while keeping video isolated from
        // the control WebSocket. Spillover lanes `__media_1..N` can be spawned when throughput grows.
        if via_relay
            && let Some(tid) = e2ee_tid
        {
            for lane_idx in 0..initial_relay_lanes {
                let Some(media_url) =
                    crate::e2ee::derive_media_relay_lane_ws_url(endpoint, lane_idx)
                else {
                    continue;
                };
                let Ok((cbind, expected_hbind, _, mut media_rx_cipher)) =
                    crate::e2ee::derive_media_lane_ciphers(&tid, lane_idx)
                else {
                    continue;
                };
                let cli_media = Arc::clone(&client);
                let mut dead_rx_media = dead_tx.subscribe();
                let mut epoch_rx_media = media_lane_epoch_tx.subscribe();
                let bound_epoch = *epoch_rx_media.borrow_and_update();
                let last_rx_media = Arc::clone(&last_rx_ms);
                tokio::spawn(async move {
                    let Ok(Ok((m_stream, mut m_rx_buf, _))) = tokio::time::timeout(
                        Duration::from_secs(6),
                        client_ws_connect_with_caps(&media_url, "/krp"),
                    )
                    .await
                    else {
                        return;
                    };
                    if *epoch_rx_media.borrow() != bound_epoch {
                        return;
                    }
                    let (mut m_reader, mut m_writer) = tokio::io::split(m_stream);
                    if write_ws_frame(&mut m_writer, 0x2, &cbind, true)
                        .await
                        .is_err()
                    {
                        return;
                    }
                    let mut m_frag: Option<(u8, Vec<u8>)> = None;
                    let mut m_chunk = vec![0u8; 65_536];
                    let verified = tokio::time::timeout(Duration::from_secs(8), async {
                        loop {
                            while let Ok(Some(f)) =
                                try_pop_ws_frame_stateful(&mut m_rx_buf, &mut m_frag)
                            {
                                match f {
                                    WsFrame::Binary(b) => {
                                        return crate::e2ee::constant_time_eq_34(
                                            &b,
                                            &expected_hbind,
                                        );
                                    }
                                    WsFrame::Ping(p) => {
                                        if write_ws_frame(&mut m_writer, 0xA, &p, true)
                                            .await
                                            .is_err()
                                        {
                                            return false;
                                        }
                                    }
                                    WsFrame::Close(_) => return false,
                                    _ => {}
                                }
                            }
                            let Ok(n) = m_reader.read(&mut m_chunk).await else {
                                return false;
                            };
                            if n == 0 {
                                return false;
                            }
                            m_rx_buf.extend_from_slice(&m_chunk[..n]);
                        }
                    })
                    .await
                    .unwrap_or(false);
                    if !verified || *epoch_rx_media.borrow() != bound_epoch {
                        return;
                    }

                    let mut saw_host_ping = false;
                    loop {
                        loop {
                            if *epoch_rx_media.borrow() != bound_epoch {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(250),
                                    write_ws_frame(&mut m_writer, 0x8, &[], true),
                                )
                                .await;
                                return;
                            }
                            let raw_f = match try_pop_ws_frame_stateful(&mut m_rx_buf, &mut m_frag) {
                                Ok(Some(f)) => f,
                                Ok(None) => break,
                                Err(_) => return,
                            };
                            last_rx_media.store(
                                session_started_at.elapsed().as_millis() as u64,
                                Ordering::Relaxed,
                            );
                            match raw_f {
                                WsFrame::Close(_) => return,
                                WsFrame::Ping(p) => {
                                    saw_host_ping = true;
                                    let pong_ok = tokio::time::timeout(
                                        Duration::from_secs(5),
                                        write_ws_frame(&mut m_writer, 0xA, &p, true),
                                    )
                                    .await
                                    .is_ok_and(|res| res.is_ok());
                                    if !pong_ok {
                                        return;
                                    }
                                }
                                WsFrame::Binary(mut sealed) => {
                                    let Ok((inner_op, plain)) =
                                        media_rx_cipher.open_full_in_place(&mut sealed)
                                    else {
                                        return;
                                    };
                                    if inner_op == crate::e2ee::E2EE_INNER_BINARY
                                        && plain.first() == Some(&OP_VIDEO_FRAME)
                                    {
                                        cli_media.record_reliable_stream_video_frame();
                                        ingest_inbound_video_packet(&cli_media, plain, false);
                                    }
                                }
                                _ => {}
                            }
                        }
                        tokio::select! {
                            biased;
                            _ = epoch_rx_media.changed() => {
                                if *epoch_rx_media.borrow() != bound_epoch {
                                    let _ = tokio::time::timeout(
                                        Duration::from_millis(400),
                                        write_ws_frame(&mut m_writer, 0x8, &[], true),
                                    )
                                    .await;
                                    break;
                                }
                            }
                            _ = dead_rx_media.changed() => {
                                if *dead_rx_media.borrow() {
                                    let _ = tokio::time::timeout(
                                        Duration::from_secs(2),
                                        write_ws_frame(&mut m_writer, 0x8, &[], true),
                                    )
                                    .await;
                                    break;
                                }
                            }
                            r = tokio::time::timeout(
                                Duration::from_secs(20),
                                m_reader.read(&mut m_chunk),
                            ) => {
                                match r {
                                    Ok(Ok(n)) if n > 0 => {
                                        m_rx_buf.extend_from_slice(&m_chunk[..n]);
                                    }
                                    Ok(_) => break,
                                    Err(_) => {
                                        // Host's 5s `__media` Ping/Pong watchdog has been seen;
                                        // 20s with zero incoming frames means the media lane is
                                        // dead/stalled — close cleanly without hanging.
                                        if saw_host_ping || !cli_media.is_connected() {
                                            break;
                                        }
                                        // Older host without 5s Ping: probe TCP liveness with a
                                        // bounded empty Ping so a half-open socket errors out cleanly.
                                        let probe_ok = tokio::time::timeout(
                                            Duration::from_secs(5),
                                            write_ws_frame(&mut m_writer, 0x9, &[], true),
                                        )
                                        .await
                                        .is_ok_and(|res| res.is_ok());
                                        if !probe_ok {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                });
            }
        } else if !via_relay
            && !is_shared_udp_session
            && (welcome_flags & kuku_proto::KRP_HELLO_FLAG_DIRECT_MULTI_LANE) != 0
            && let Some(tid) = e2ee_tid
            && let Some(direct_sa) = client.peer.addr
            && let Ok((cbind, expected_hbind, _, mut media_rx_cipher)) =
                crate::e2ee::derive_media_lane_ciphers(&tid, 0)
        {
            // Negotiated Direct TCP `/krp/__media` dual-lane (`KRP_HELLO_FLAG_DIRECT_MULTI_LANE`):
            // isolates TCP fallback video onto a second authenticated direct TCP socket so control
            // RPCs, terminal, file transfers, and TCP port mapping experience 0 HOL stall!
            let media_url = format!("ws://{direct_sa}/krp/__media");
            let cli_media = Arc::clone(&client);
            let mut dead_rx_media = dead_tx.subscribe();
            let mut epoch_rx_media = media_lane_epoch_tx.subscribe();
            let bound_epoch = *epoch_rx_media.borrow();
            let last_rx_media = Arc::clone(&last_rx_ms);
            let last_ctrl_media = Arc::clone(&last_pong_or_ctrl_rx_ms);
            tokio::spawn(async move {
                let Ok(Ok((m_stream, mut m_rx_buf, _))) = tokio::time::timeout(
                    Duration::from_secs(3),
                    client_ws_connect_with_caps(&media_url, "/krp/__media"),
                )
                .await
                else {
                    return;
                };
                let (mut m_reader, mut m_writer) = tokio::io::split(m_stream);
                if write_ws_frame(&mut m_writer, 0x2, &cbind, true)
                    .await
                    .is_err()
                {
                    return;
                }
                let mut m_frag: Option<(u8, Vec<u8>)> = None;
                let mut m_chunk = vec![0u8; 65_536];
                let verified = tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        while let Ok(Some(f)) =
                            try_pop_ws_frame_stateful(&mut m_rx_buf, &mut m_frag)
                        {
                            match f {
                                WsFrame::Binary(b) => {
                                    return crate::e2ee::constant_time_eq_34(&b, &expected_hbind);
                                }
                                WsFrame::Ping(p) => {
                                    if write_ws_frame(&mut m_writer, 0xA, &p, true)
                                        .await
                                        .is_err()
                                    {
                                        return false;
                                    }
                                }
                                WsFrame::Close(_) => return false,
                                _ => {}
                            }
                        }
                        let Ok(n) = m_reader.read(&mut m_chunk).await else {
                            return false;
                        };
                        if n == 0 {
                            return false;
                        }
                        m_rx_buf.extend_from_slice(&m_chunk[..n]);
                    }
                })
                .await
                .unwrap_or(false);
                if !verified {
                    return;
                }
                loop {
                    loop {
                        let raw_f = match try_pop_ws_frame_stateful(&mut m_rx_buf, &mut m_frag) {
                            Ok(Some(f)) => f,
                            Ok(None) => break,
                            Err(_) => return,
                        };
                        let now_ms = session_started_at.elapsed().as_millis() as u64;
                        last_rx_media.store(now_ms, Ordering::Relaxed);
                        match raw_f {
                            WsFrame::Close(_) => return,
                            WsFrame::Ping(p) => {
                                last_ctrl_media.store(now_ms, Ordering::Relaxed);
                                if write_ws_frame(&mut m_writer, 0xA, &p, true)
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            WsFrame::Binary(mut sealed) => {
                                let Ok((inner_op, plain)) =
                                    media_rx_cipher.open_full_in_place(&mut sealed)
                                else {
                                    return;
                                };
                                last_ctrl_media.store(now_ms, Ordering::Relaxed);
                                if inner_op == crate::e2ee::E2EE_INNER_BINARY
                                    && plain.first() == Some(&OP_VIDEO_FRAME)
                                {
                                    cli_media.record_reliable_stream_video_frame();
                                    ingest_inbound_video_packet(&cli_media, plain, false);
                                }
                            }
                            _ => {}
                        }
                    }
                    tokio::select! {
                        biased;
                        _ = epoch_rx_media.changed() => {
                            if *epoch_rx_media.borrow() != bound_epoch {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(400),
                                    write_ws_frame(&mut m_writer, 0x8, &[], true),
                                )
                                .await;
                                break;
                            }
                        }
                        _ = dead_rx_media.changed() => {
                            if *dead_rx_media.borrow() {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(500),
                                    write_ws_frame(&mut m_writer, 0x8, &[], true),
                                )
                                .await;
                                break;
                            }
                        }
                        r = m_reader.read(&mut m_chunk) => {
                            match r {
                                Ok(n) if n > 0 => m_rx_buf.extend_from_slice(&m_chunk[..n]),
                                _ => break,
                            }
                        }
                    }
                }
            });
        }
        tokio::spawn(async move {
            let mut current_reader_leg_id: u64 = 1;
            let mut saw_host_commit_leg_id: u64 = 1;
            let mut pending_leg_switch: Option<ClientReaderLegSwitch> = None;
            let mut pending_leg_deadline: Option<tokio::time::Instant> = None;
            let mut pending_leg_old_eof = false;
            loop {
                if let Some(ref sw) = pending_leg_switch {
                    let ready = saw_host_commit_leg_id >= sw.leg_id
                        || pending_leg_old_eof
                        || pending_leg_deadline
                            .is_some_and(|dl| tokio::time::Instant::now() >= dl);
                    if ready && let Some(sw) = pending_leg_switch.take() {
                        pending_leg_deadline = None;
                        pending_leg_old_eof = false;
                        current_reader_leg_id = sw.leg_id;
                        saw_host_commit_leg_id = saw_host_commit_leg_id.max(sw.leg_id);
                        reader = sw.reader;
                        rx_buf = sw.rx_buf;
                        rx_frag = sw.rx_frag;
                        e2ee_rx = Some(sw.e2ee_rx);
                        let now_ms = session_started_at.elapsed().as_millis() as u64;
                        last_rx_r.store(now_ms, Ordering::Relaxed);
                        last_pong_or_ctrl_r.store(now_ms, Ordering::Relaxed);
                        let _ = sw.switched_tx.send(());
                    }
                }
                loop {
                    let raw_ws_frame = match try_pop_ws_frame_stateful(&mut rx_buf, &mut rx_frag) {
                        Ok(Some(f)) => f,
                        Ok(None) => break,
                        Err(_) => {
                            client_reader.connected.store(false, Ordering::SeqCst);
                            let _ = client_reader.close_local_port_forward(None);
                            client_reader.abort_all_tunnel_streams();
                            if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                q.clear();
                            }
                            let _ = dead_tx_r.send(true);
                            let _ = high_tx_reader.send(OutboundItem::Close);
                            return;
                        }
                    };
                    last_rx_r.store(session_started_at.elapsed().as_millis() as u64, Ordering::Relaxed);
                    enum ClientInboundDecrypted<'a> {
                        Binary(&'a [u8]),
                        Text(&'a str),
                    }
                    let mut sealed_backing: Vec<u8>;
                    let plain_bin_backing: Vec<u8>;
                    let plain_text_backing: String;
                    let mut frame_is_full_aead = true;
                    let ws_payload = match raw_ws_frame {
                        WsFrame::Close(_) => {
                            if pending_leg_switch.is_some() {
                                pending_leg_old_eof = true;
                                break;
                            }
                            client_reader.connected.store(false, Ordering::SeqCst);
                            let _ = client_reader.close_local_port_forward(None);
                            client_reader.abort_all_tunnel_streams();
                            if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                q.clear();
                            }
                            let _ = dead_tx_r.send(true);
                            return;
                        }
                        WsFrame::Ping(p) => {
                            last_pong_or_ctrl_r.store(
                                session_started_at.elapsed().as_millis() as u64,
                                Ordering::Relaxed,
                            );
                            let _ = high_tx_reader.send(OutboundItem::Pong(p));
                            continue;
                        }
                        WsFrame::Pong(payload) => {
                            let now_ms = session_started_at.elapsed().as_millis() as u64;
                            last_pong_or_ctrl_r.store(now_ms, Ordering::Relaxed);
                            if let Some(rtt_ms) = decode_ws_pong_rtt_ms(&payload, now_ms) {
                                let demoted_until_ms = client_reader
                                    .udp_video_demoted_until_ms
                                    .load(Ordering::Relaxed);
                                let ws_owns_live_rtt = !should_udp_probe_ack_write_live_rtt(
                                    client_reader.udp_active.load(Ordering::Relaxed),
                                    client_reader.active_via_relay(),
                                    demoted_until_ms,
                                    now_ms,
                                    client_reader.last_udp_video_rx_ms.load(Ordering::Relaxed),
                                    client_reader.last_tcp_video_rx_ms.load(Ordering::Relaxed),
                                );
                                if should_ws_pong_write_live_rtt(
                                    ws_owns_live_rtt,
                                    client_reader.active_via_relay(),
                                    client_reader.e2e_relay_rtt_active.load(Ordering::Relaxed),
                                ) {
                                    let prev = client_reader.live_rtt_ms.load(Ordering::Relaxed);
                                    let smoothed = smooth_ws_pong_rtt_ms(prev, rtt_ms);
                                    client_reader
                                        .live_rtt_ms
                                        .store(smoothed, Ordering::Relaxed);
                                    client_reader.frames.set_live_rtt_ms(smoothed);
                                }
                                let (prev_seq, _) = *client_reader.ws_pong_notify.borrow();
                                let _ = client_reader
                                    .ws_pong_notify
                                    .send((prev_seq.wrapping_add(1), rtt_ms));
                            }
                            continue;
                        }
                        other => {
                            if let Some(ref mut cipher) = e2ee_rx {
                                let WsFrame::Binary(sealed) = other else {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                };
                                sealed_backing = sealed;
                                let Ok((inner_op, plain, is_full_aead)) =
                                    cipher.open_in_place_with_auth_tier(&mut sealed_backing)
                                else {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                };
                                frame_is_full_aead = is_full_aead;
                                // Refresh active liveness watermark on EVERY cryptographically
                                // verified E2EE frame (`C6.1`) so sustained file/portmap/video
                                // streams never trigger false 12s `active ping/pong liveness timeout`!
                                last_pong_or_ctrl_r.store(
                                    session_started_at.elapsed().as_millis() as u64,
                                    Ordering::Relaxed,
                                );
                                match inner_op {
                                    crate::e2ee::E2EE_INNER_TEXT => match std::str::from_utf8(plain) {
                                        Ok(s) => ClientInboundDecrypted::Text(s),
                                        Err(_) => {
                                            if !is_full_aead {
                                                client_reader.connected.store(false, Ordering::SeqCst);
                                                let _ = client_reader.close_local_port_forward(None);
                                                client_reader.abort_all_tunnel_streams();
                                                if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                                    q.clear();
                                                }
                                                let _ = dead_tx_r.send(true);
                                                return;
                                            }
                                            continue;
                                        }
                                    },
                                    crate::e2ee::E2EE_INNER_BINARY => ClientInboundDecrypted::Binary(plain),
                                    _ => {
                                        if !is_full_aead {
                                            client_reader.connected.store(false, Ordering::SeqCst);
                                            let _ = client_reader.close_local_port_forward(None);
                                            client_reader.abort_all_tunnel_streams();
                                            if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                                q.clear();
                                            }
                                            let _ = dead_tx_r.send(true);
                                            return;
                                        }
                                        continue;
                                    }
                                }
                            } else {
                                match other {
                                    WsFrame::Binary(b) => {
                                        plain_bin_backing = b;
                                        ClientInboundDecrypted::Binary(&plain_bin_backing)
                                    }
                                    WsFrame::Text(t) => {
                                        plain_text_backing = t;
                                        ClientInboundDecrypted::Text(&plain_text_backing)
                                    }
                                    _ => continue,
                                }
                            }
                        }
                    };
                    match ws_payload {
                        ClientInboundDecrypted::Binary(bin) => {
                            if bin.first() == Some(&OP_CURSOR_SHAPE_SYNC) {
                                if let Ok(cur) = CursorShapeSync::decode(bin) {
                                    let mut changed = false;
                                    if let Ok(mut g) = client_reader.latest_cursor.write()
                                        && *g != cur
                                    {
                                        *g = cur;
                                        changed = true;
                                    }
                                    if changed {
                                        client_reader
                                            .frames
                                            .seq_tx
                                            .send_modify(|v| *v = v.wrapping_add(1));
                                        if let Ok(stores) = client_reader.slot_frames.lock() {
                                            for store in stores.values() {
                                                store
                                                    .seq_tx
                                                    .send_modify(|v| *v = v.wrapping_add(1));
                                            }
                                        }
                                    }
                                }
                            } else if bin.first() == Some(&OP_INPUT_ACK) {
                                if !frame_is_full_aead {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let Ok(ack) = InputAckPacket::decode(bin)
                                    && let Ok(mut g) = client_reader.last_input_ack.write() {
                                        let next_gen = g.map(|(n, _)| n + 1).unwrap_or(1);
                                        *g = Some((next_gen, ack));
                                    }
                            } else if bin.first() == Some(&OP_TERM_DATA) {
                                if !frame_is_full_aead {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let Ok((term_num, stream_offset, raw)) = decode_term_data(bin) {
                                    let next_off = stream_offset.saturating_add(raw.len() as u64);
                                    if let Ok(mut map) = client_reader.term_rx_buffers.lock() {
                                        let q = map.entry(term_num).or_default();
                                        if q.len() >= 1024 {
                                            q.pop_front();
                                        }
                                        q.push_back((stream_offset, raw.to_vec()));
                                    }
                                    if let Ok(mut att) =
                                        client_reader.active_attached_terminals.lock()
                                    {
                                        for entry in att.values_mut() {
                                            if entry.term_num == term_num
                                                && next_off > entry.last_offset
                                            {
                                                entry.last_offset = next_off;
                                            }
                                        }
                                    }
                                    client_reader
                                        .term_notify
                                        .send_modify(|v| *v = v.wrapping_add(1));
                                }
                            } else if bin.first() == Some(&OP_TUNNEL_DATA) {
                                if !frame_is_full_aead {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let Ok((stream_id, raw)) = decode_tunnel_data(bin) {
                                    client_reader.handle_inbound_tunnel_data(stream_id, raw);
                                }
                            } else if bin.first() == Some(&OP_TUNNEL_ACK) {
                                if !frame_is_full_aead {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let Ok(ack) = TunnelAckPacket::decode(bin) {
                                    client_reader.handle_inbound_tunnel_ack(ack);
                                }
                            } else if bin.first() == Some(&OP_TUNNEL_CLOSE) {
                                if !frame_is_full_aead {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let Ok(close_pkt) = TunnelClosePacket::decode(bin) {
                                    client_reader.handle_inbound_tunnel_close(close_pkt);
                                }
                            } else if bin.first() == Some(&OP_QOS_TELEMETRY) {
                                if !frame_is_full_aead {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let Ok(telem) = QosPipelineTelemetry::decode(bin)
                                    && let Ok(mut g) = client_reader.latest_qos_telemetry.write() {
                                        *g = telem;
                                    }
                            } else if bin.first() == Some(&OP_AUDIO_FRAME) {
                                ingest_inbound_audio_packet(&client_reader, bin);
                            } else if bin.first() == Some(&OP_VIDEO_FRAME) {
                                client_reader.record_reliable_stream_video_frame();
                                ingest_inbound_video_packet(&client_reader, bin, false);
                            } else if bin.first() == Some(&kuku_proto::OP_EXT_ENVELOPE) {
                                if !frame_is_full_aead {
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let Ok(ext_pkt) = kuku_proto::KrpBinaryExtPacket::decode(bin) {
                                    if ext_pkt.ext_id == kuku_proto::wire::EXT_ID_KEEPALIVE_PONG_V1
                                        && let Ok(pong) =
                                            kuku_proto::wire::KeepalivePongFrame::decode_payload(
                                                &ext_pkt.payload,
                                            )
                                    {
                                        let now_ms = client_reader
                                            .session_started_at
                                            .elapsed()
                                            .as_millis() as u64;
                                        if now_ms >= pong.sent_mono_ms {
                                            let rtt_ms = now_ms
                                                .saturating_sub(pong.sent_mono_ms)
                                                .clamp(1, 5000) as u32;
                                            let was_active = client_reader
                                                .e2e_relay_rtt_active
                                                .swap(true, Ordering::Relaxed);
                                            let demoted_until_ms = client_reader
                                                .udp_video_demoted_until_ms
                                                .load(Ordering::Relaxed);
                                            let tcp_owns_live_rtt =
                                                !should_udp_probe_ack_write_live_rtt(
                                                    client_reader
                                                        .udp_active
                                                        .load(Ordering::Relaxed),
                                                    client_reader.active_via_relay(),
                                                    demoted_until_ms,
                                                    now_ms,
                                                    client_reader
                                                        .last_udp_video_rx_ms
                                                        .load(Ordering::Relaxed),
                                                    client_reader
                                                        .last_tcp_video_rx_ms
                                                        .load(Ordering::Relaxed),
                                                );
                                            if tcp_owns_live_rtt {
                                                let smoothed = if !was_active {
                                                    rtt_ms
                                                } else {
                                                    let prev = client_reader
                                                        .live_rtt_ms
                                                        .load(Ordering::Relaxed);
                                                    smooth_ws_pong_rtt_ms(prev, rtt_ms)
                                                };
                                                client_reader
                                                    .live_rtt_ms
                                                    .store(smoothed, Ordering::Relaxed);
                                                client_reader.frames.set_live_rtt_ms(smoothed);
                                            }
                                        }
                                        continue;
                                    }
                                    if ext_pkt.ext_id == kuku_proto::EXT_ID_UDP_STATE_SYNC_V1
                                        && let Ok(sync) =
                                            kuku_proto::UdpStateSyncFrame::decode_payload(
                                                &ext_pkt.payload,
                                            )
                                    {
                                        let cur_ep =
                                            crate::p2p::env::NetworkEnvManager::global()
                                                .current_epoch();
                                        let (peer_demoted, tripped) = client_reader
                                            .udp_circuit_breaker
                                            .apply_peer_sync_state(cur_ep, &sync);
                                        let is_udp_only_leg =
                                            client_reader.active_addr().starts_with("udp://");
                                        if peer_demoted
                                            && crate::p2p::subtransport::allow_udp_video_demotion_to_reliable(
                                                is_udp_only_leg,
                                            )
                                        {
                                            let now_ms = client_reader
                                                .session_started_at
                                                .elapsed()
                                                .as_millis()
                                                .max(1)
                                                as u64;
                                            let cooldown_ms = if tripped {
                                                300_000
                                            } else {
                                                CLIENT_UDP_ROUND1_COOLDOWN_MS
                                            };
                                            apply_udp_demotion_cooldown_for_epoch(
                                                &client_reader.udp_demote_breaker_epoch,
                                                &client_reader.udp_video_demoted_until_ms,
                                                &client_reader.udp_demote_round,
                                                cur_ep,
                                                now_ms,
                                                cooldown_ms,
                                            );
                                            client_reader
                                                .udp_active
                                                .store(false, Ordering::Relaxed);
                                            client_reader.clear_all_stores_reasm_inflight();
                                            kuku_proto::record_diag(
                                                kuku_proto::DiagLevel::Info,
                                                "net.udp",
                                                &format!(
                                                    "applied peer UdpStateSyncFrame demotion (tripped={tripped} reason_code={} cooldown_ms={cooldown_ms})",
                                                    sync.reason_code,
                                                ),
                                            );
                                        }
                                        continue;
                                    }
                                    if ext_pkt.ext_id == kuku_proto::EXT_ID_PATH_COMMIT_V1
                                        && let Some(tid) = client_reader.e2ee_transcript_id
                                        && let Ok(commit) =
                                            kuku_proto::PathCommitFrame::decode_payload(
                                                &ext_pkt.payload,
                                            )
                                        && commit.verify(&tid)
                                    {
                                        saw_host_commit_leg_id =
                                            saw_host_commit_leg_id.max(commit.new_leg_id);
                                        if commit.new_leg_id > current_reader_leg_id {
                                            if pending_leg_switch.is_none()
                                                && let Ok(sw) = reader_leg_switch_rx.try_recv()
                                                && sw.leg_id > current_reader_leg_id
                                            {
                                                pending_leg_deadline = Some(
                                                    tokio::time::Instant::now()
                                                        + crate::p2p::path_manager::compute_old_leg_commit_drain_timeout(
                                                            client_reader.live_rtt_ms(),
                                                        ),
                                                );
                                                pending_leg_old_eof = false;
                                                pending_leg_switch = Some(sw);
                                            }
                                            break;
                                        }
                                        continue;
                                    }
                                    let is_tile = (ext_pkt.ext_id
                                        == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V1
                                        && ext_pkt.payload.len() >= 14)
                                        || (ext_pkt.ext_id
                                            == kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2
                                            && ext_pkt.payload.len() >= 20);
                                    let is_cursor = ext_pkt.ext_id
                                        == kuku_proto::EXT_ID_GFX_CURSOR_BITMAP_V1
                                        && ext_pkt.payload.len() >= 20;
                                    if is_tile {
                                        let now_ms = client_reader
                                            .session_started_at
                                            .elapsed()
                                            .as_millis()
                                            .max(1) as u64;
                                        client_reader
                                            .last_tile_rx_ms
                                            .store(now_ms, Ordering::Relaxed);
                                    }
                                    if is_tile || is_cursor {
                                        let source_id = u16::from_le_bytes([
                                            ext_pkt.payload[0],
                                            ext_pkt.payload[1],
                                        ]);
                                        if source_id == 0 {
                                            client_reader.frames.push_live_tile_ext_packet(
                                                ext_pkt.ext_id,
                                                &ext_pkt.payload,
                                            );
                                        } else if let Some(slot_store) =
                                            client_reader.frames_for_slot(source_id)
                                        {
                                            slot_store.push_live_tile_ext_packet(
                                                ext_pkt.ext_id,
                                                &ext_pkt.payload,
                                            );
                                        }
                                    }
                                }
                            } else if !frame_is_full_aead {
                                client_reader.connected.store(false, Ordering::SeqCst);
                                let _ = client_reader.close_local_port_forward(None);
                                client_reader.abort_all_tunnel_streams();
                                if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                    q.clear();
                                }
                                let _ = dead_tx_r.send(true);
                                return;
                            }
                        }
                        ClientInboundDecrypted::Text(txt) => {
                            let resp_id = serde_json::from_str::<serde_json::Value>(txt)
                                .ok()
                                .and_then(|v| v.get("req_id").and_then(|n| n.as_u64()));
                            match serde_json::from_str::<KrpRpcMessage>(txt) {
                                Err(_) => {
                                    if !frame_is_full_aead {
                                        client_reader.connected.store(false, Ordering::SeqCst);
                                        let _ = client_reader.close_local_port_forward(None);
                                        client_reader.abort_all_tunnel_streams();
                                        if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                            q.clear();
                                        }
                                        let _ = dead_tx_r.send(true);
                                        return;
                                    }
                                    let probe = kuku_proto::inspect_unrecognized_tagged_json(txt);
                                    let id_opt = probe.as_ref().and_then(|p| p.req_id).or(resp_id);
                                    if let Some(id) = id_opt
                                        && let Ok(mut q) = client_reader.rpc_waiters.lock()
                                        && let Some(waiter) = q.remove(&id)
                                    {
                                        let tag = probe
                                            .as_ref()
                                            .map(|p| p.tag.as_str())
                                            .unwrap_or("unknown");
                                        let _ = waiter.send(KrpRpcMessage::Error {
                                            code: "unsupported_rpc_event".into(),
                                            message: format!(
                                                "peer returned unrecognized KRP event '{tag}'"
                                            ),
                                        });
                                    }
                                }
                                Ok(msg) => {
                                    last_pong_or_ctrl_r.store(
                                        session_started_at.elapsed().as_millis() as u64,
                                        Ordering::Relaxed,
                                    );
                                    if !frame_is_full_aead
                                        && !matches!(msg, KrpRpcMessage::DownloadChunk { .. })
                                    {
                                        client_reader.connected.store(false, Ordering::SeqCst);
                                        let _ = client_reader.close_local_port_forward(None);
                                        client_reader.abort_all_tunnel_streams();
                                        if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                            q.clear();
                                        }
                                        let _ = dead_tx_r.send(true);
                                        return;
                                    }
                                if let KrpRpcMessage::SessionKicked {
                                    reason_code,
                                    message,
                                } = msg
                                {
                                    let active_reader_addr = client_reader.active_addr();
                                    clear_cached_reconnect_ticket(
                                        &active_reader_addr,
                                        &client_reader.host_id,
                                    );
                                    client_reader.kicked_by_host.store(true, Ordering::SeqCst);
                                    if let Ok(mut g) = client_reader.kicked_reason.write() {
                                        *g = Some(message.clone());
                                    }
                                    if let Ok(mut g) = client_reader.kicked_reason_code.write() {
                                        *g = Some(reason_code.clone());
                                    }
                                    client_reader.connected.store(false, Ordering::SeqCst);
                                    let _ = client_reader.control_events_tx.send(
                                        KrpRpcMessage::SessionKicked {
                                            reason_code,
                                            message,
                                        },
                                    );
                                    let _ = client_reader.close_local_port_forward(None);
                                    client_reader.abort_all_tunnel_streams();
                                    if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        q.clear();
                                    }
                                    let _ = dead_tx_r.send(true);
                                    return;
                                }
                                if let KrpRpcMessage::TargetsSnapshot { ref targets } = msg
                                    && let Ok(mut g) = client_reader.targets.write() {
                                        *g = targets.clone();
                                    }
                                if let KrpRpcMessage::HostIdentityUpdated {
                                    ref host_id,
                                    ref host_name,
                                } = msg
                                    && (host_id.trim().is_empty()
                                        || host_id == &client_reader.host_id)
                                {
                                    client_reader.update_host_name(host_name);
                                }
                                if let KrpRpcMessage::TerminalsSnapshot { ref sessions, .. } = msg {
                                    if let Ok(mut g) = client_reader.terminals.write() {
                                        *g = sessions.clone();
                                    }
                                    client_reader
                                        .term_notify
                                        .send_modify(|v| *v = v.wrapping_add(1));
                                }
                                if let KrpRpcMessage::TerminalExited {
                                    term_num,
                                    exit_code,
                                    ref reason,
                                    ..
                                } = msg
                                {
                                    if let Ok(mut g) = client_reader.term_exits.lock() {
                                        g.insert(term_num, (exit_code, reason.clone()));
                                    }
                                    client_reader
                                        .term_notify
                                        .send_modify(|v| *v = v.wrapping_add(1));
                                }
                                if let KrpRpcMessage::LoopbackTunnelData {
                                    ref tunnel_id,
                                    ref data_base64,
                                    ..
                                } = msg
                                    && let Some(bytes) = base64_decode(data_base64)
                                        && !bytes.is_empty()
                                            && let Ok(mut g) = client_reader.loopback_tunnel_rx.lock() {
                                                let entry = g.entry(tunnel_id.clone()).or_default();
                                                if entry.len() + bytes.len() <= 1024 * 1024 {
                                                    entry.extend_from_slice(&bytes);
                                                }
                                            }
                                if let KrpRpcMessage::HostUpdatingHandoff {
                                    ref new_version, ..
                                } = msg
                                {
                                    client_reader
                                        .handoff_in_progress
                                        .store(true, Ordering::SeqCst);
                                    if !new_version.trim().is_empty()
                                        && let Ok(mut g) =
                                            client_reader.handoff_target_version.write()
                                    {
                                        *g = Some(new_version.trim().to_owned());
                                    }
                                    let _ = client_reader.control_events_tx.send(msg.clone());
                                    if resp_id.is_none() {
                                        continue;
                                    }
                                }
                                if let KrpRpcMessage::RemoteSelfUpdateStatus {
                                    ref stage,
                                    ref update_mode,
                                    ref latest_version,
                                    ..
                                } = msg
                                {
                                    let st_lower = stage.trim().to_ascii_lowercase();
                                    let mode_clean = update_mode.trim().to_ascii_lowercase();
                                    if matches!(
                                        st_lower.as_str(),
                                        "applying"
                                            | "installing"
                                            | "handoff_ready"
                                            | "restarting"
                                            | "handoff"
                                    ) && matches!(
                                        mode_clean.as_str(),
                                        "core_silent" | "full_installer"
                                    ) {
                                        if let Ok(mut g) =
                                            client_reader.last_ota_apply_mode.write()
                                        {
                                            *g = Some(mode_clean);
                                        }
                                        if let Some(lv) = latest_version
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            && let Ok(mut g) =
                                                client_reader.handoff_target_version.write()
                                        {
                                            *g = Some(lv.to_owned());
                                        }
                                    } else if matches!(
                                        st_lower.as_str(),
                                        "error"
                                            | "failed"
                                            | "done"
                                            | "applied"
                                            | "available"
                                            | "none"
                                            | "checking"
                                            | "downloading"
                                    ) {
                                        if let Ok(mut g) =
                                            client_reader.last_ota_apply_mode.write()
                                        {
                                            *g = None;
                                        }
                                        if !client_reader.is_handoff_in_progress()
                                            && let Ok(mut g) =
                                                client_reader.handoff_target_version.write()
                                        {
                                            *g = None;
                                        }
                                    }
                                    let _ = client_reader.control_events_tx.send(msg.clone());
                                    if resp_id.is_none() {
                                        continue;
                                    }
                                }
                                if matches!(msg, KrpRpcMessage::MicUplinkStateChanged { .. })
                                    && resp_id.is_none()
                                {
                                    let _ = client_reader.control_events_tx.send(msg);
                                    continue;
                                }
                                if let KrpRpcMessage::HybridGfxModeAck {
                                    target_id,
                                    stream_slot,
                                    active_pipeline,
                                    fallback_reason,
                                    ..
                                } = &msg
                                    && *stream_slot == 0
                                {
                                    client_reader.pure_tile_lite_active.store(
                                        *active_pipeline
                                            == kuku_proto::HybridGfxPipelineMode::PureTileLite,
                                        Ordering::Relaxed,
                                    );
                                    if resp_id.is_none()
                                        && *active_pipeline
                                            == kuku_proto::HybridGfxPipelineMode::ClassicVideo
                                        && let Ok(mut hg) = client_reader.active_hybrid_gfx.lock()
                                        && hg
                                            .as_ref()
                                            .is_some_and(|c| c.stream_slot.unwrap_or(0) == 0)
                                    {
                                        *hg = None;
                                    }
                                    if resp_id.is_none() {
                                        kuku_proto::record_diag(
                                            kuku_proto::DiagLevel::Warn,
                                            "client.gfx",
                                            &format!(
                                                "unsolicited_ack host={} target={} slot={} active={:?} reason={:?}",
                                                client_reader.host_id,
                                                target_id,
                                                stream_slot,
                                                active_pipeline,
                                                fallback_reason,
                                            ),
                                        );
                                    }
                                }
                                if matches!(msg, KrpRpcMessage::HybridGfxModeAck { .. })
                                    && resp_id.is_none()
                                {
                                    let _ = client_reader.control_events_tx.send(msg);
                                    continue;
                                }
                                if resp_id.is_none() {
                                    if let KrpRpcMessage::KrpExtension {
                                        ref schema,
                                        must_understand,
                                        ..
                                    } = msg
                                    {
                                        if must_understand {
                                            tracing::warn!(
                                                schema = %schema,
                                                "ignoring unsupported unsolicited must_understand KrpRpcMessage::KrpExtension"
                                            );
                                        }
                                        let _ = client_reader.control_events_tx.send(msg);
                                        continue;
                                    }
                                    if matches!(
                                        msg,
                                        KrpRpcMessage::HostIdentityUpdated { .. }
                                            | KrpRpcMessage::TerminalsSnapshot { .. }
                                            | KrpRpcMessage::TerminalExited { .. }
                                            | KrpRpcMessage::LoopbackTunnelData { .. }
                                            | KrpRpcMessage::LoopbackTunnelClosed { .. }
                                    ) {
                                        continue;
                                    }
                                    if let KrpRpcMessage::ClipboardData {
                                        ref text,
                                        ref files,
                                        ref kind,
                                        seq,
                                        updated_at_ms,
                                        age_ms,
                                        ref image_png_base64,
                                        ..
                                    } = msg
                                    {
                                        if let Ok(mut g) = client_reader.pushed_clipboard.write() {
                                            record_pushed_clipboard_slot(&mut g, text, seq);
                                        }
                                        let valid_image_b64 = image_png_base64.as_ref().and_then(|s| {
                                            let trimmed = s.trim();
                                            (!trimmed.is_empty()
                                                && trimmed.len()
                                                    <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN)
                                                .then(|| trimmed.to_owned())
                                        });
                                        let has_image = valid_image_b64.is_some();
                                        let resolved_kind = kind
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned)
                                            .unwrap_or_else(|| {
                                                infer_clipboard_kind(text, files, has_image)
                                            });
                                        let bundle = ClipboardBundle {
                                            kind: resolved_kind,
                                            text: text.clone(),
                                            files: files.clone(),
                                            seq,
                                            updated_at_ms,
                                            age_ms,
                                            image_png_base64: valid_image_b64,
                                        };
                                        let bundle_changed = if let Ok(mut g) =
                                            client_reader.pushed_clipboard_bundle.write()
                                        {
                                            let content_differs = g.1.kind != bundle.kind
                                                || g.1.text != bundle.text
                                                || g.1.files != bundle.files
                                                || g.1.image_png_base64 != bundle.image_png_base64
                                                || (bundle.seq != 0 && g.1.seq != bundle.seq);
                                            if (!bundle.text.is_empty()
                                                || !bundle.files.is_empty()
                                                || has_image)
                                                && content_differs
                                            {
                                                g.0 = g.0.saturating_add(1);
                                                g.1 = bundle.clone();
                                                true
                                            } else {
                                                false
                                            }
                                        } else {
                                            false
                                        };
                                        if bundle_changed {
                                            let _ = client_reader
                                                .control_events_tx
                                                .send(msg.clone());
                                            let cb_opt = client_reader
                                                .clipboard_bundle_callback
                                                .lock()
                                                .ok()
                                                .and_then(|g| g.clone());
                                            if let Some(cb) = cb_opt {
                                                cb(bundle);
                                            }
                                        }
                                        continue;
                                    }
                                }
                                // Intermediate `AppLaunchProgress` stages (< 100%) are informational;
                                // resolve RPC waiter on terminal message.
                                let is_intermediate = matches!(
                                    msg,
                                    KrpRpcMessage::AppLaunchProgress { progress_pct, .. } if progress_pct < 100
                                );
                                if !is_intermediate
                                    && let Ok(mut q) = client_reader.rpc_waiters.lock() {
                                        let matched = if let Some(id) = resp_id {
                                            q.remove(&id)
                                        } else if !matches!(
                                            msg,
                                            KrpRpcMessage::TargetsSnapshot { .. }
                                                | KrpRpcMessage::HostIdentityUpdated { .. }
                                                | KrpRpcMessage::HostUpdatingHandoff { .. }
                                                | KrpRpcMessage::RemoteSelfUpdateStatus { .. }
                                                | KrpRpcMessage::MicUplinkStateChanged { .. }
                                        )
                                            && q.len() == 1
                                        {
                                            q.keys().next().copied().and_then(|k| q.remove(&k))
                                        } else {
                                            None
                                        };
                                        if let Some(waiter) = matched {
                                            let _ = waiter.send(msg);
                                        }
                                    }
                                }
                            }
                        }
                    }
                }

                if pending_leg_switch.is_some()
                    && (saw_host_commit_leg_id
                        >= pending_leg_switch.as_ref().map_or(u64::MAX, |s| s.leg_id)
                        || pending_leg_old_eof)
                {
                    continue;
                }

                let read_step = tokio::select! {
                    biased;
                    _ = dead_rx_r.changed() => {
                        if *dead_rx_r.borrow() {
                            Err(())
                        } else {
                            Ok(None)
                        }
                    }
                    sw = reader_leg_switch_rx.recv(), if pending_leg_switch.is_none() => {
                        if let Some(sw) = sw
                            && sw.leg_id > current_reader_leg_id
                        {
                            let drain_wait =
                                crate::p2p::path_manager::compute_old_leg_commit_drain_timeout(
                                    client_reader.live_rtt_ms(),
                                );
                            pending_leg_deadline =
                                Some(tokio::time::Instant::now() + drain_wait);
                            pending_leg_old_eof = false;
                            pending_leg_switch = Some(sw);
                        }
                        Ok(None)
                    }
                    _ = async {
                        match pending_leg_deadline {
                            Some(dl) => tokio::time::sleep_until(dl).await,
                            None => std::future::pending().await,
                        }
                    }, if pending_leg_switch.is_some() => {
                        Ok(None)
                    }
                    r = tokio::time::timeout(Duration::from_secs(11), reader.read(&mut chunk)) => {
                        match r {
                            Ok(Ok(n)) if n > 0 => Ok(Some(n)),
                            Ok(_) if pending_leg_switch.is_some() => {
                                pending_leg_old_eof = true;
                                Ok(None)
                            }
                            Ok(_) => Err(()),
                            Err(_) if pending_leg_switch.is_some() => {
                                pending_leg_old_eof = true;
                                Ok(None)
                            }
                            Err(_) => {
                                let now_ms = session_started_at.elapsed().as_millis() as u64;
                                let seen_ms = last_rx_r.load(Ordering::Relaxed);
                                if client_reader.udp_active.load(Ordering::Relaxed)
                                    && now_ms.saturating_sub(seen_ms) < 11_000
                                {
                                    Ok(None)
                                } else {
                                    Err(())
                                }
                            }
                        }
                    }
                };
                match read_step {
                    Ok(Some(n)) => {
                        last_rx_r.store(
                            session_started_at.elapsed().as_millis() as u64,
                            Ordering::Relaxed,
                        );
                        rx_buf.extend_from_slice(&chunk[..n]);
                    }
                    Ok(None) => {}
                    Err(()) => {
                        client_reader.connected.store(false, Ordering::SeqCst);
                        let _ = client_reader.close_local_port_forward(None);
                        client_reader.abort_all_tunnel_streams();
                        if let Ok(mut q) = client_reader.rpc_waiters.lock() {
                            q.clear();
                        }
                        let _ = dead_tx_r.send(true);
                        let _ = high_tx_reader.send(OutboundItem::Close);
                        break;
                    }
                }
            }
        });

        Ok(client)
    }

    pub fn is_connected(&self) -> bool {
        self.connected.load(Ordering::SeqCst)
    }

    /// Returns `true` if this KRP session completed X25519 + ChaCha20-Poly1305 E2EE negotiation.
    pub fn is_e2ee(&self) -> bool {
        self.e2ee_active
    }

    /// Returns `true` when this direct session resolved to a host-local/RFC1918/ULA/link-local LAN IP
    /// (including mDNS `.local` and NetBIOS/DNS LAN hostnames).
    pub fn is_lan_direct(&self) -> bool {
        let snap = self.active_transport.snapshot();
        !snap.via_relay
            && (snap.is_lan_endpoint
                || crate::discovery::is_endpoint_on_local_lan(&snap.addr, false))
    }

    /// Returns `true` when both endpoints negotiated zero-disconnect in-session transport leg
    /// migration (`KRP_HELLO_FLAG_INBAND_PATH_MIGRATION`).
    #[inline]
    pub fn supports_inband_path_migration(&self) -> bool {
        (self.peer_welcome_flags & kuku_proto::KRP_HELLO_FLAG_INBAND_PATH_MIGRATION) != 0
            && self.e2ee_transcript_id.is_some()
    }

    /// Returns a coherent snapshot of the currently active transport leg.
    #[inline]
    pub fn active_transport_snapshot(&self) -> crate::p2p::path_manager::ActiveTransportSnapshot {
        self.active_transport.snapshot()
    }

    #[inline]
    pub fn active_addr(&self) -> String {
        self.active_transport.snapshot().addr
    }

    #[inline]
    pub fn active_transport_kind(&self) -> TransportPathKind {
        self.active_transport.snapshot().transport_kind
    }

    #[inline]
    pub fn active_via_relay(&self) -> bool {
        self.active_transport.snapshot().via_relay
    }

    #[inline]
    pub fn is_e2e_relay_rtt_active(&self) -> bool {
        self.e2e_relay_rtt_active.load(Ordering::Relaxed)
    }

    #[inline]
    pub fn active_direct_network(&self) -> Option<DirectNetwork> {
        self.direct_network()
    }

    #[inline]
    pub fn active_effective_encryption_mode(&self) -> kuku_proto::DirectCipherMode {
        self.active_transport.snapshot().effective_encryption_mode
    }

    #[inline]
    pub fn active_leg_id(&self) -> u64 {
        self.active_transport.snapshot().leg_id
    }

    /// Subscribes to live in-session transport leg updates (`< 1ms` notification on cutover).
    pub fn subscribe_transport_leg_updates(&self) -> watch::Receiver<u64> {
        self.active_transport.subscribe()
    }

    #[inline]
    fn current_udp_fast_tx(&self) -> Option<Arc<UdpFastEndpoint>> {
        self.udp_fast_tx.read().ok().and_then(|g| g.clone())
    }

    /// Marks whether cloud locality detected distinct WAN egress IPs for controller and host,
    /// preventing VPN/overlapping private IPs from being misclassified as local LAN.
    pub(crate) fn set_peer_different_wan(&self, different_wan: bool) {
        self.peer
            .peer_different_wan
            .store(different_wan, Ordering::Relaxed);
    }

    /// Marks whether `smart_connect` verified `PeerLanLocality::SameLan` (same public WAN IP /
    /// verified LAN locality) so local VPN TUN interception of a physical-LAN peer does not
    /// downgrade the HUD classification to `"跨子网"` (`DirectNetwork::RoutedLan`).
    pub(crate) fn set_peer_same_wan(&self, same: bool) {
        self.peer.peer_same_wan.store(same, Ordering::Relaxed);
    }

    /// Returns `true` when a non-LAN Direct-P2P session terminated unexpectedly within `45s`
    /// while either failing to deliver any decodable video frame or suffering sustained UDP loss
    /// (`>= 15` loss events + `>= 8` PLIs), so `silent_upgrade` backs off instead of ping-ponging
    /// back into a collapsing WAN P2P link every few seconds (`fb_94ee07d0`).
    pub fn is_short_lived_wan_p2p_collapse(&self) -> bool {
        let snap = self.active_transport.snapshot();
        if snap.via_relay
            || snap.transport_kind != TransportPathKind::DirectP2p
            || snap.is_lan_endpoint
            || self.direct_network().is_some_and(DirectNetwork::is_lan)
        {
            return false;
        }
        if self.session_started_at.elapsed() > Duration::from_secs(45) {
            return false;
        }
        let no_decodable = self.frames.last_delivered_h264_seq() == 0
            && !self.frames.has_decodable_initial_frame()
            && self.tcp_video_frames_rx.load(Ordering::Relaxed) == 0;
        let severe_udp_loss = self.udp_loss_events_count.load(Ordering::Relaxed) >= 15
            && self.udp_loss_pli_count.load(Ordering::Relaxed) >= 8;
        no_decodable || severe_udp_loss
    }

    /// Returns a concise, PII-free single-line diagnostic summary of the session's transport
    /// and UDP media health (suitable for disconnect / feedback telemetry logs).
    pub fn session_media_diag_summary(&self) -> String {
        let snap = self.active_transport.snapshot();
        let net = if snap.via_relay || snap.transport_kind != TransportPathKind::DirectP2p {
            "relay"
        } else {
            self.direct_network().map_or("other", DirectNetwork::as_str)
        };
        format_session_media_diag_summary(
            net,
            self.udp_active.load(Ordering::Relaxed),
            self.udp_demote_round.load(Ordering::Relaxed),
            self.live_rtt_ms(),
            self.udp_loss_events_count.load(Ordering::Relaxed),
            self.udp_nack_sent_count.load(Ordering::Relaxed),
            self.udp_loss_pli_count.load(Ordering::Relaxed),
            self.fec_recovered_count.load(Ordering::Relaxed),
            self.udp_orphan_pkts_count.load(Ordering::Relaxed),
            self.udp_no_progress_frames_count.load(Ordering::Relaxed),
            self.tcp_video_frames_rx.load(Ordering::Relaxed),
            snap.local_ip
                .is_some_and(crate::discovery::is_local_tun_interface_ip),
        )
    }

    /// Returns candidate LAN & overlay addresses advertised by the host in `Welcome`.
    pub fn peer_candidate_addrs(&self) -> &[String] {
        &self.welcome_candidate_addrs
    }

    /// Returns the resolved remote socket address observed at transport connect time, if any.
    pub fn resolved_peer_addr(&self) -> Option<std::net::SocketAddr> {
        self.active_transport.snapshot().peer_addr
    }

    /// Recheck the socket peer against current interfaces for the controller HUD.
    /// With HTTP CONNECT the socket terminates at the proxy, so its IP cannot
    /// establish the remote host's network.
    pub fn direct_network(&self) -> Option<DirectNetwork> {
        let snap = self.active_transport.snapshot();
        if snap.leg_id == 1 {
            return self
                .peer
                .classify_direct_network(snap.via_relay, snap.transport_kind);
        }
        let temp_peer = ConnectedPeer {
            addr: snap.peer_addr,
            local_ip: snap.local_ip,
            via_proxy: snap.via_proxy,
            peer_different_wan: AtomicBool::new(false),
            peer_same_wan: AtomicBool::new(snap.is_lan_endpoint),
        };
        temp_peer.classify_direct_network(snap.via_relay, snap.transport_kind)
    }

    /// Returns `true` when this session runs over local physical LAN (excluding Official/Self-Hosted
    /// Relays, `100.64.0.0/10` CGNAT, and `fd7a:115c::/32` SD-WAN overlays, while honoring both
    /// resolved LAN hostnames and same-`/64` on-link Global IPv6).
    pub fn is_local_lan_session(&self) -> bool {
        let snap = self.active_transport.snapshot();
        let via_relay = snap.transport_kind != TransportPathKind::DirectP2p || snap.via_relay;
        if via_relay {
            return false;
        }
        if crate::discovery::is_endpoint_on_local_lan(&snap.addr, false) {
            return true;
        }
        snap.is_lan_endpoint && !snap.addr.to_ascii_lowercase().contains("fd7a:115c:")
    }

    fn set_all_stores_striped_tcp_mode(&self, striped: bool) {
        self.frames.set_striped_tcp_mode(striped);
        if let Ok(map) = self.slot_frames.lock() {
            for store in map.values() {
                store.set_striped_tcp_mode(striped);
            }
        }
    }

    fn clear_all_stores_reasm_inflight(&self) {
        self.first_orphan_frag_ms.store(0, Ordering::Relaxed);
        self.frames.set_reasm_oldest_inflight_seq(0);
        if let Ok(map) = self.slot_frames.lock() {
            for store in map.values() {
                store.set_reasm_oldest_inflight_seq(0);
            }
        }
    }

    /// Returns `true` when the remote desktop host advertises concurrent multi-display stream slots.
    pub fn supports_multi_display_streams(&self) -> bool {
        self.targets.read().ok().is_some_and(|targets| {
            targets.iter().any(|t| {
                t.capabilities
                    .desktop
                    .as_ref()
                    .is_some_and(|d| d.supports_multi_display_streams)
            })
        })
    }

    /// Returns the [`LatestRemoteFrameStore`] for `slot` (`slot == 0` returns primary `self.frames`;
    /// `slot` in `1..=15` returns or creates the secondary slot store on demand).
    pub fn frames_for_slot(&self, slot: u16) -> Option<Arc<LatestRemoteFrameStore>> {
        if slot == 0 {
            return Some(Arc::clone(&self.frames));
        }
        if !(1..=15).contains(&slot) {
            return None;
        }
        let mut guard = self.slot_frames.lock().ok()?;
        if let Some(existing) = guard.get(&slot) {
            return Some(Arc::clone(existing));
        }
        let store = Arc::new(LatestRemoteFrameStore::default());
        store.set_striped_tcp_mode(
            self.multi_lane_relay && self.active_via_relay() && !self.is_udp_active(),
        );
        guard.insert(slot, Arc::clone(&store));
        Some(store)
    }

    fn slot_prev_rgb565_for(&self, slot: u16) -> Option<Arc<Rgb565DeltaState>> {
        if !(1..=15).contains(&slot) {
            return None;
        }
        let mut guard = self.slot_prev_rgb565.lock().ok()?;
        Some(Arc::clone(
            guard.entry(slot).or_insert_with(|| Arc::new(Mutex::new(None))),
        ))
    }

    /// Allocates an unused secondary stream slot (`1..=15`) for `target_id` or returns its existing slot.
    pub fn allocate_or_get_target_slot(&self, target_id: &str) -> u16 {
        let chosen = if let Ok(mut map) = self.target_slots.lock() {
            if let Some(&existing) = map.get(target_id) {
                existing
            } else {
                let mut picked = 15u16;
                let mut found_free = false;
                for candidate in 1..=15u16 {
                    if !map.values().any(|&s| s == candidate) {
                        picked = candidate;
                        found_free = true;
                        break;
                    }
                }
                if !found_free {
                    map.retain(|_, &mut s| s != picked);
                }
                map.insert(target_id.to_owned(), picked);
                picked
            }
        } else {
            1
        };
        let _ = self.frames_for_slot(chosen);
        chosen
    }

    /// Releases any secondary stream slot mapped to `target_id`, removing its mapping and slot store.
    pub fn release_target_slot(&self, target_id: &str) -> Option<u16> {
        let slot = self.target_slots.lock().ok()?.remove(target_id)?;
        if let Ok(mut stores) = self.slot_frames.lock() {
            stores.remove(&slot);
        }
        if let Ok(mut prevs) = self.slot_prev_rgb565.lock() {
            prevs.remove(&slot);
        }
        if let Ok(mut subs) = self.extra_slot_subs.lock() {
            subs.remove(&slot);
        }
        Some(slot)
    }

    fn local_direct_udp_port(&self) -> Option<u16> {
        let snap = self.active_transport.snapshot();
        if snap.via_relay || snap.addr.trim().starts_with("udp://") {
            return None;
        }
        let ep = self.current_udp_fast_tx()?;
        if ep.is_shared_mux {
            return None;
        }
        ep.sock
            .read()
            .ok()?
            .local_addr()
            .ok()
            .map(|a| a.port())
            .filter(|&p| p >= 1024)
    }

    fn trigger_post_subscribe_udp_probe(&self) {
        let snap = self.active_transport.snapshot();
        if snap.via_relay
            || snap.addr.trim().starts_with("udp://")
            || self.udp_active.load(Ordering::Relaxed)
        {
            return;
        }
        let Some(ep) = self.current_udp_fast_tx() else {
            return;
        };
        if ep.is_shared_mux {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let connected = Arc::clone(&self.connected);
        let udp_active = Arc::clone(&self.udp_active);
        let started_at = self.session_started_at;
        handle.spawn(async move {
            for delay_ms in [0u64, 120u64] {
                if delay_ms > 0 {
                    tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                }
                if !connected.load(Ordering::Relaxed) || udp_active.load(Ordering::Relaxed) {
                    return;
                }
                let Some(sock) = ep.sock.read().ok().map(|g| Arc::clone(&g)) else {
                    return;
                };
                let now_us = started_at.elapsed().as_micros() as u64;
                if let Ok(probe) = crate::udp_fast::seal_client_probe_with_rx_state(
                    &ep.cipher,
                    now_us,
                    false,
                ) {
                    let _ = ep.send_dgram(&sock, &probe).await;
                }
            }
        });
    }

    /// Subscribes `target_id` on primary slot (`None` / `Some(0)`) or a secondary display slot (`1..=15`)
    /// with an optional preferred codec override (`Auto` / `H264` / `Hevc` / `Av1` / `Vp9`).
    pub async fn subscribe_stream_for_slot_with_pref(
        &self,
        target_id: &str,
        max_fps: u32,
        mut accepted_codecs: Vec<VideoFrameCodec>,
        slot: Option<u16>,
        preferred_codec: Option<kuku_proto::PreferredVideoCodec>,
    ) -> Result<(), String> {
        if accepted_codecs.contains(&VideoFrameCodec::H264AnnexB)
            && !accepted_codecs.contains(&VideoFrameCodec::H264Yuv444Dual)
        {
            accepted_codecs.push(VideoFrameCodec::H264Yuv444Dual);
        }
        let wire_pref = preferred_codec.filter(|p| !matches!(p, kuku_proto::PreferredVideoCodec::Auto));
        if matches!(slot, None | Some(0))
            && let Some(pref) = preferred_codec
            && let Ok(mut g) = self.active_preferred_codec.lock()
        {
            *g = Some(pref);
        }
        let client_udp_port = self.local_direct_udp_port();
        match slot {
            None | Some(0) => {
                let sub_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
                self.last_stream_sub_ms.store(sub_ms, Ordering::Relaxed);
                self.first_orphan_frag_ms.store(0, Ordering::Relaxed);
                self.clear_hybrid_gfx_if_target_changed(target_id);
                if let Ok(mut lb) = self.last_bound_input_target.lock() {
                    *lb = None;
                }
                if let Ok(mut sub) = self.active_stream_sub.lock() {
                    *sub = Some((target_id.to_owned(), max_fps, accepted_codecs.clone()));
                }
                let expects_hw = accepted_codecs.iter().any(|c| c.is_compressed_bitstream());
                self.frames.prepare_for_resubscribe(expects_hw);
                let is_lan_or_private = self.is_local_lan_session()
                    || self.active_transport_kind() == TransportPathKind::SelfHostedRelay;
                let clamped_fps = self
                    .cached_policy()
                    .effective_fps(max_fps, is_lan_or_private);
                let res = self
                    .call_rpc(
                        KrpRpcRequest::SubscribeStream {
                            target_id: target_id.to_owned(),
                            max_fps: clamped_fps,
                            accepted_codecs: accepted_codecs.clone(),
                            stream_slot: None,
                            preferred_codec: wire_pref,
                            hybrid_gfx: None,
                            max_patch_kbps: None,
                            client_udp_port,
                        },
                        10,
                    )
                    .await;
                if let Err(err) = res {
                    if (wire_pref.is_some() || client_udp_port.is_some())
                        && (err.contains("unknown field")
                            || err.contains("preferred_codec")
                            || err.contains("client_udp_port"))
                    {
                        let _ = self
                            .call_rpc(
                                KrpRpcRequest::SubscribeStream {
                                    target_id: target_id.to_owned(),
                                    max_fps: clamped_fps,
                                    accepted_codecs,
                                    stream_slot: None,
                                    preferred_codec: None,
                                    hybrid_gfx: None,
                                    max_patch_kbps: None,
                                    client_udp_port: None,
                                },
                                10,
                            )
                            .await?;
                    } else {
                        return Err(err);
                    }
                }
                self.trigger_post_subscribe_udp_probe();
                Ok(())
            }
            Some(s) if (1..=15).contains(&s) => {
                if let Ok(mut map) = self.target_slots.lock() {
                    map.insert(target_id.to_owned(), s);
                }
                if let Ok(mut subs) = self.extra_slot_subs.lock() {
                    subs.insert(s, (target_id.to_owned(), max_fps, accepted_codecs.clone()));
                }
                let expects_hw = accepted_codecs.iter().any(|c| c.is_compressed_bitstream());
                let multi_supported = self.supports_multi_display_streams();
                if multi_supported {
                    if let Some(store) = self.frames_for_slot(s) {
                        store.prepare_for_resubscribe(expects_hw);
                    }
                    if let Some(prev_mtx) = self.slot_prev_rgb565_for(s)
                        && let Ok(mut g) = prev_mtx.lock()
                    {
                        *g = None;
                    }
                } else {
                    let sub_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
                    self.last_stream_sub_ms.store(sub_ms, Ordering::Relaxed);
                    self.first_orphan_frag_ms.store(0, Ordering::Relaxed);
                    self.clear_hybrid_gfx_if_target_changed(target_id);
                    if let Ok(mut lb) = self.last_bound_input_target.lock() {
                        *lb = None;
                    }
                    if let Ok(mut sub) = self.active_stream_sub.lock() {
                        *sub = Some((target_id.to_owned(), max_fps, accepted_codecs.clone()));
                    }
                    self.frames.prepare_for_resubscribe(expects_hw);
                }
                let is_lan_or_private = self.is_local_lan_session()
                    || self.active_transport_kind() == TransportPathKind::SelfHostedRelay;
                let clamped_fps = self
                    .cached_policy()
                    .effective_fps(max_fps, is_lan_or_private);
                let res = self
                    .call_rpc(
                        KrpRpcRequest::SubscribeStream {
                            target_id: target_id.to_owned(),
                            max_fps: clamped_fps,
                            accepted_codecs: accepted_codecs.clone(),
                            stream_slot: if multi_supported { Some(s) } else { None },
                            preferred_codec: wire_pref,
                            hybrid_gfx: None,
                            max_patch_kbps: None,
                            client_udp_port,
                        },
                        10,
                    )
                    .await;
                if let Err(err) = res {
                    if (wire_pref.is_some() || client_udp_port.is_some())
                        && (err.contains("unknown field")
                            || err.contains("preferred_codec")
                            || err.contains("client_udp_port"))
                    {
                        let _ = self
                            .call_rpc(
                                KrpRpcRequest::SubscribeStream {
                                    target_id: target_id.to_owned(),
                                    max_fps: clamped_fps,
                                    accepted_codecs,
                                    stream_slot: if multi_supported { Some(s) } else { None },
                                    preferred_codec: None,
                                    hybrid_gfx: None,
                                    max_patch_kbps: None,
                                    client_udp_port: None,
                                },
                                10,
                            )
                            .await?;
                    } else {
                        return Err(err);
                    }
                }
                self.trigger_post_subscribe_udp_probe();
                Ok(())
            }
            Some(s) => Err(format!("stream slot {s} out of range (0..=15)")),
        }
    }

    /// Subscribes `target_id` on primary slot (`None` / `Some(0)`) or a secondary display slot (`1..=15`).
    pub async fn subscribe_stream_for_slot(
        &self,
        target_id: &str,
        max_fps: u32,
        accepted_codecs: Vec<VideoFrameCodec>,
        slot: Option<u16>,
    ) -> Result<(), String> {
        self.subscribe_stream_for_slot_with_pref(target_id, max_fps, accepted_codecs, slot, None)
            .await
    }

    /// Unsubscribes `slot` (`slot == 0` delegates to `unsubscribe_stream`; `slot >= 1` removes the
    /// slot store and sends `UnsubscribeStreamSlot` when supported by the host).
    pub async fn unsubscribe_stream_slot(&self, slot: u16) -> Result<(), String> {
        if slot == 0 {
            return self.unsubscribe_stream().await;
        }
        if let Ok(mut stores) = self.slot_frames.lock() {
            stores.remove(&slot);
        }
        if let Ok(mut prevs) = self.slot_prev_rgb565.lock() {
            prevs.remove(&slot);
        }
        if let Ok(mut subs) = self.extra_slot_subs.lock() {
            subs.remove(&slot);
        }
        if let Ok(mut map) = self.target_slots.lock() {
            map.retain(|_, &mut s| s != slot);
        }
        if self.supports_multi_display_streams() {
            let _ = self
                .call_rpc(
                    KrpRpcRequest::UnsubscribeStreamSlot { stream_slot: slot },
                    5,
                )
                .await?;
        }
        Ok(())
    }

    /// Ensures the host's input dispatcher is bound to `target_id` before forwarding binary input
    /// frames from a multi-display window (`OP_INPUT_TARGET_BIND = 0x0C`).
    pub fn ensure_input_target_bound(&self, target_id: Option<&str>) {
        let Some(raw_tid) = target_id else {
            return;
        };
        let tid = raw_tid.trim();
        if tid.is_empty() || tid.len() > 128 || !self.is_connected() {
            return;
        }
        if !self.supports_multi_display_streams() {
            return;
        }
        if let Ok(mut guard) = self.last_bound_input_target.lock() {
            if guard.as_deref() == Some(tid) {
                return;
            }
            *guard = Some(tid.to_owned());
        } else {
            return;
        }
        let encoded = KrpInputPacket::TargetBind {
            target_id: tid.to_owned(),
        }
        .encode();
        if should_send_target_bind_via_udp(self.has_active_mouse_buttons.load(Ordering::Acquire)) {
            let _ = self.try_send_udp_ctrl_now(&encoded);
        }
        let _ = self.high_tx.send(OutboundItem::Binary(encoded));
    }

    pub fn live_rtt_ms(&self) -> u32 {
        let r = self.live_rtt_ms.load(Ordering::Relaxed);
        if r > 0 { r } else { self.handshake_rtt_ms }
    }

    /// S01: Returns age in ms since the last control-plane Pong/RPC response on this session.
    pub fn last_pong_age_ms(&self) -> Option<u64> {
        let last_ms = self.last_pong_or_ctrl_rx_ms.load(Ordering::Relaxed);
        if last_ms == 0 {
            return None;
        }
        let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        Some(now_ms.saturating_sub(last_ms))
    }

    /// S19: Reads `udp_video_demoted_until_ms` while auto-clearing any stale epoch lock when
    /// `NetworkEnvManager::current_epoch()` has advanced (e.g. VPN toggled off or Wi-Fi switched).
    pub(crate) fn effective_udp_demoted_until_ms(&self) -> u64 {
        let cur_ep = crate::p2p::env::NetworkEnvManager::global().current_epoch();
        read_effective_udp_demoted_until_ms(
            &self.udp_demote_breaker_epoch,
            &self.udp_video_demoted_until_ms,
            &self.udp_demote_round,
            cur_ep,
        )
    }

    /// Sends a lightweight WebSocket Ping and awaits a fresh steady-state Pong RTT sample
    /// (bounded by `max_wait`), falling back to `live_rtt_ms()` if the probe fails or times out.
    /// Avoids cold `handshake_rtt_ms` (E2EE/Hello/Welcome + NAT punch wakeup) causing false
    /// silent P2P upgrade rejections right after `smart_connect`.
    pub async fn probe_steady_rtt_ms(&self, max_wait: Duration) -> Option<u32> {
        let fallback = || {
            let r = self.live_rtt_ms();
            (r > 0).then_some(r)
        };
        if !self.is_connected() || max_wait.is_zero() {
            return fallback();
        }
        let mut rx = self.ws_pong_notify.subscribe();
        let start_seq = rx.borrow_and_update().0;
        let sent_ms = self.session_started_at.elapsed().as_millis() as u64;
        let ping_ts = encode_ws_ping_timestamp_ms(sent_ms).to_vec();
        if self.high_tx.send(OutboundItem::Ping(ping_ts)).is_err() {
            return fallback();
        }
        let mut dead_rx = self.dead_tx.subscribe();
        let deadline = tokio::time::Instant::now() + max_wait;
        loop {
            if *dead_rx.borrow() || !self.is_connected() {
                return fallback();
            }
            tokio::select! {
                biased;
                _ = dead_rx.changed() => {
                    if *dead_rx.borrow() {
                        return fallback();
                    }
                }
                res = tokio::time::timeout_at(deadline, rx.changed()) => {
                    match res {
                        Ok(Ok(())) => {
                            let (seq, sample_ms) = *rx.borrow_and_update();
                            if seq != start_seq && sample_ms > 0 {
                                if self.last_udp_video_rx_ms.load(Ordering::Relaxed) == 0
                                    && self.last_tcp_video_rx_ms.load(Ordering::Relaxed) == 0
                                {
                                    self.live_rtt_ms.store(sample_ms, Ordering::Relaxed);
                                    self.frames.set_live_rtt_ms(sample_ms);
                                }
                                return Some(sample_ms);
                            }
                        }
                        _ => return fallback(),
                    }
                }
            }
        }
    }

    pub fn is_udp_active(&self) -> bool {
        self.udp_active.load(Ordering::Relaxed)
    }

    pub fn has_udp_fast_endpoint(&self) -> bool {
        self.udp_fast_tx.read().ok().is_some_and(|g| g.is_some())
    }

    pub fn reliable_stream_video_frames_rx(&self) -> u64 {
        self.tcp_video_frames_rx.load(Ordering::Relaxed)
    }

    pub fn pipeline_telemetry(&self) -> ClientPipelineTelemetry {
        let host_telem = self
            .latest_qos_telemetry
            .read()
            .map(|g| *g)
            .unwrap_or_default();
        let dec_tenths = self.decode_tenths_ms.load(Ordering::Relaxed);
        ClientPipelineTelemetry {
            capture_ms: f32::from(host_telem.capture_tenths_ms) / 10.0,
            encode_ms: f32::from(host_telem.encode_tenths_ms) / 10.0,
            pacer_ms: f32::from(host_telem.pacer_tenths_ms) / 10.0,
            decode_ms: f32::from(dec_tenths) / 10.0,
            quality_tier: host_telem.quality_tier,
            fec_active: host_telem.fec_active(),
            fec_group_size: host_telem.fec_group_size,
            fec_recovered: self.fec_recovered_count.load(Ordering::Relaxed),
            degraded: host_telem.is_degraded(),
            still_mode: host_telem.is_still_mode(),
            rtx_debt_kb: host_telem.rtx_debt_kb,
        }
    }

    fn enrich_ack(&self, mut ack: VideoFrameAck) -> VideoFrameAck {
        ack.flags |= self.pending_ack_flags.swap(0, Ordering::Relaxed);
        if ack.jitter_ms == 0 && ack.rx_kbps_div8 == 0
            && let Ok(stats) = self.rx_arrival_stats.lock() {
                ack.jitter_ms = stats.jitter_ewma_ms.round().clamp(0.0, 65_535.0) as u16;
                ack.rx_kbps_div8 = stats.last_kbps_div8;
            }
        ack
    }

    fn record_inbound_arrival(&self, byte_len: usize, now: Instant) {
        let Ok(mut stats) = self.rx_arrival_stats.lock() else {
            return;
        };
        stats.record(byte_len, now);
    }

    pub fn cached_targets(&self) -> Vec<RemoteTargetSummary> {
        self.targets.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn cached_policy(&self) -> EntitlementPolicy {
        self.policy.read().map(|g| g.clone()).unwrap_or_default()
    }

    /// Rebinds the `KRP-UDP` socket onto the newly active OS network route (e.g. Wi-Fi <-> 5G
    /// switch) and triggers an immediate `UDP_PKT_RELAY_BIND` + `UDP_PKT_PROBE` migration burst.
    pub fn rebind_udp_fast_path(&self) -> bool {
        self.rebind_udp_fast_path_with_mode(true)
    }

    pub fn rebind_udp_fast_path_with_mode(&self, prefer_physical_nic: bool) -> bool {
        let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        let demoted_until = self.udp_video_demoted_until_ms.load(Ordering::Relaxed);
        if !self.is_connected() || should_skip_udp_rebind(demoted_until, now_ms) {
            return false;
        }
        let Some(ep) = self.current_udp_fast_tx() else {
            return false;
        };
        if self.active_addr().trim().starts_with("udp://") || ep.is_shared_mux {
            ep.rebind_tx.send_modify(|v| *v = v.wrapping_add(1));
            return true;
        }
        // Use the cached UDP preflight report here instead of synchronously invalidating and
        // re-probing on a Tokio worker thread during routine/unactivated retries.
        let target_peer = ep.current_peer_addr();
        if !crate::preflight::execute_udp_preflight().allows_peer(target_peer) {
            return false;
        }
        let Some((next_sock, _)) = bind_connected_client_udp_socket_with_mode(
            target_peer,
            prefer_physical_nic,
            !ep.is_unconnected_mux,
        ) else {
            return false;
        };
        if let Ok(mut g) = ep.sock.write() {
            *g = Arc::new(next_sock);
        } else {
            return false;
        }
        ep.rebind_tx.send_modify(|v| *v = v.wrapping_add(1));
        true
    }

    fn try_send_udp_ctrl_now(&self, raw: &[u8]) -> bool {
        if !self.udp_active.load(Ordering::Relaxed) {
            return false;
        }
        let Some(ep) = self.current_udp_fast_tx() else {
            return false;
        };
        let Ok(dgram) = crate::udp_fast::seal_client_input_or_ack(&ep.cipher, raw) else {
            return false;
        };
        let Ok(sock) = ep.sock.read() else {
            return false;
        };
        let sent = ep.try_send_dgram(&sock, &dgram).is_ok();
        if sent
            && let Some(ref m) = ep.relay_meter
        {
            m.tx_bytes.fetch_add(dgram.len() as u64, Ordering::Relaxed);
        }
        sent
    }

    /// Non-blocking binary input dispatch: routes consecutive pure mouse hover (`!relative`,
    /// `buttons == 0`, `prev_buttons == 0`) over `DirectP2p` UDP fast-path when active and not
    /// demoted so WAN TCP loss/HoL never stalls cursor movement, while keeping clicks, drags,
    /// button press/release transitions, relative deltas, wheel/touch, and keys strictly on
    /// reliable ordered `TCP_NODELAY` `high_tx`.
    pub fn send_input_now(&self, packet: &KrpInputPacket) -> Result<(), String> {
        if !self.is_connected() {
            return Err("remote peer disconnected".into());
        }
        let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        let (is_pure_hover, is_active_input) = update_input_activity_classify(
            packet,
            &self.last_dispatched_mouse_buttons,
            &self.last_input_sent_ms,
            now_ms,
        );
        if is_active_input {
            note_first_unanswered_req_ms(
                &self.first_unanswered_req_ms,
                self.last_udp_video_rx_ms.load(Ordering::Relaxed),
                now_ms,
            );
        }
        let encoded = packet.encode();
        if is_pure_hover
            && can_use_udp_fast_path_for_hover(
                self.active_transport_kind(),
                self.udp_active.load(Ordering::Relaxed),
                self.udp_video_demoted_until_ms.load(Ordering::Relaxed),
                now_ms,
            )
            && self.try_send_udp_ctrl_now(&encoded)
        {
            // Keep UDP fast-path for low-latency hover, and sync reliably over TCP at least every
            // ~150ms while moving (or on settle via `pending_trailing_hover`) so UDP loss never
            // leaves cursor position or shape stale (`#101`).
            let last_sync = self.last_reliable_hover_sync_ms.load(Ordering::Relaxed);
            if now_ms.saturating_sub(last_sync) >= 150 {
                self.last_reliable_hover_sync_ms
                    .store(now_ms, Ordering::Relaxed);
                if let Ok(mut g) = self.pending_trailing_hover.lock() {
                    *g = None;
                }
                let _ = self.high_tx.send(OutboundItem::Binary(encoded));
            } else if let Ok(mut g) = self.pending_trailing_hover.lock() {
                *g = Some((now_ms, encoded));
            }
            return Ok(());
        }
        if let Ok(mut g) = self.pending_trailing_hover.lock() {
            *g = None;
        }
        self.high_tx
            .send(OutboundItem::Binary(encoded))
            .map_err(|_| "remote send channel closed".to_owned())
    }

    pub fn send_multitouch(&self, slots: &[TouchSlotCommand], normalized: bool) -> Result<(), String> {
        let any_down = slots.iter().any(|s| s.tracking_id >= 0 && s.pressure > 0);
        self.has_active_multitouch.store(any_down, Ordering::Release);
        self.send_input_now(&KrpInputPacket::Multitouch {
            normalized,
            slots: slots.to_vec(),
        })
    }

    pub fn send_nav_action(&self, code: NavActionCode) -> Result<(), String> {
        self.send_input_now(&KrpInputPacket::NavAction(code))
    }

    pub async fn call_rpc(&self, req: KrpRpcRequest, timeout_secs: u64) -> Result<KrpRpcMessage, String> {
        if !self.is_connected() {
            return Err("remote peer disconnected".to_owned());
        }
        let is_bulk_chunk = matches!(req, KrpRpcRequest::UploadPackageChunk { .. });
        let req_id = self.next_req_id.fetch_add(1, Ordering::Relaxed);
        let mut val = serde_json::to_value(&req).map_err(|e| e.to_string())?;
        let rpc_method = val
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_owned();
        if let Some(obj) = val.as_object_mut() {
            obj.insert("req_id".to_owned(), serde_json::json!(req_id));
        }
        let json = serde_json::to_string(&val).map_err(|e| e.to_string())?;
        let (wait_tx, wait_rx) = oneshot::channel();
        {
            let mut q = self
                .rpc_waiters
                .lock()
                .map_err(|_| "rpc_waiters poisoned".to_owned())?;
            q.insert(req_id, wait_tx);
        }
        let item = if is_bulk_chunk {
            OutboundItem::BulkText(json)
        } else {
            OutboundItem::Text(json)
        };
        if self.tx.send(item).is_err() {
            if let Ok(mut q) = self.rpc_waiters.lock() {
                q.remove(&req_id);
            }
            return Err("remote connection closed".to_owned());
        }

        let eff_timeout_secs = timeout_secs.max(1);
        let wait_result =
            tokio::time::timeout(Duration::from_secs(eff_timeout_secs), wait_rx).await;
        let msg = match wait_result {
            Ok(Ok(m)) => m,
            Ok(Err(_)) => return Err("remote connection closed while awaiting RPC".to_owned()),
            Err(_) => {
                if let Ok(mut q) = self.rpc_waiters.lock() {
                    q.remove(&req_id);
                }
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.rpc",
                    &format!(
                        "rpc timeout method={rpc_method} req_id={req_id} timeout_secs={eff_timeout_secs}"
                    ),
                );
                return Err("remote RPC timed out".to_owned());
            }
        };

        if let KrpRpcMessage::Error { code, message } = msg {
            if code.is_empty() || message.starts_with(&code) {
                return Err(message);
            }
            return Err(format!("{code}: {message}"));
        }
        Ok(msg)
    }

    pub async fn refresh_targets(&self) -> Result<Vec<RemoteTargetSummary>, String> {
        match self.call_rpc(KrpRpcRequest::ListTargets, 10).await? {
            KrpRpcMessage::TargetsSnapshot { targets } => Ok(targets),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    pub async fn subscribe_stream(&self, target_id: &str, max_fps: u32) -> Result<(), String> {
        self.subscribe_stream_with_codecs(target_id, max_fps, Vec::new())
            .await
    }

    pub async fn subscribe_stream_with_codecs(
        &self,
        target_id: &str,
        max_fps: u32,
        mut accepted_codecs: Vec<VideoFrameCodec>,
    ) -> Result<(), String> {
        if accepted_codecs.contains(&VideoFrameCodec::H264AnnexB)
            && !accepted_codecs.contains(&VideoFrameCodec::H264Yuv444Dual)
        {
            accepted_codecs.push(VideoFrameCodec::H264Yuv444Dual);
        }
        let sub_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        self.last_stream_sub_ms.store(sub_ms, Ordering::Relaxed);
        self.first_orphan_frag_ms.store(0, Ordering::Relaxed);
        self.clear_hybrid_gfx_if_target_changed(target_id);
        if let Ok(mut lb) = self.last_bound_input_target.lock() {
            *lb = None;
        }
        if let Ok(mut sub) = self.active_stream_sub.lock() {
            *sub = Some((target_id.to_owned(), max_fps, accepted_codecs.clone()));
        }
        let expects_hw = accepted_codecs.iter().any(|c| c.is_compressed_bitstream());
        self.frames.prepare_for_resubscribe(expects_hw);
        let is_lan_or_private = self.is_local_lan_session()
            || self.active_transport_kind() == TransportPathKind::SelfHostedRelay;
        let clamped_fps = self
            .cached_policy()
            .effective_fps(max_fps, is_lan_or_private);
        let client_udp_port = self.local_direct_udp_port();
        let res = self
            .call_rpc(
                KrpRpcRequest::SubscribeStream {
                    target_id: target_id.to_owned(),
                    max_fps: clamped_fps,
                    accepted_codecs: accepted_codecs.clone(),
                    stream_slot: None,
                    preferred_codec: None,
                    hybrid_gfx: None,
                    max_patch_kbps: None,
                    client_udp_port,
                },
                10,
            )
            .await;
        if let Err(err) = res {
            if client_udp_port.is_some()
                && (err.contains("unknown field") || err.contains("client_udp_port"))
            {
                let _ = self
                    .call_rpc(
                        KrpRpcRequest::SubscribeStream {
                            target_id: target_id.to_owned(),
                            max_fps: clamped_fps,
                            accepted_codecs,
                            stream_slot: None,
                            preferred_codec: None,
                            hybrid_gfx: None,
                            max_patch_kbps: None,
                            client_udp_port: None,
                        },
                        10,
                    )
                    .await?;
            } else {
                return Err(err);
            }
        }
        self.trigger_post_subscribe_udp_probe();
        Ok(())
    }

    /// Returns `true` while a continuous video stream subscription is active on this connection.
    pub fn is_stream_subscribed(&self) -> bool {
        self.active_stream_sub
            .lock()
            .ok()
            .is_some_and(|sub| sub.is_some())
    }

    /// Returns `true` while `slot` (`0` for primary, `1..=15` for secondary displays) has an active stream subscription.
    pub fn is_slot_subscribed(&self, slot: u16) -> bool {
        if slot == 0 {
            self.is_stream_subscribed()
        } else {
            self.extra_slot_subs
                .lock()
                .ok()
                .is_some_and(|subs| subs.contains_key(&slot))
        }
    }

    /// Returns `(current_frame_age_ms, p95_interval_ms)` ONLY when a continuous video stream is
    /// actively subscribed; returns `None` in zero-video on-demand snapshot mode (`docs/11` §14 T4).
    pub fn live_stream_frame_age_and_p95_ms(&self) -> Option<(u64, u64)> {
        if self.is_stream_subscribed() {
            self.frames.frame_age_and_p95_interval_ms()
        } else {
            None
        }
    }

    /// Pauses live frame transmission while keeping the authenticated KRP session warm in the
    /// background (`0 KB/s` idle traffic, `0ms` instant re-entry on next `subscribe_stream`).
    pub async fn unsubscribe_stream(&self) -> Result<(), String> {
        if let Ok(mut sub) = self.active_stream_sub.lock() {
            *sub = None;
        }
        if let Ok(mut hg) = self.active_hybrid_gfx.lock() {
            *hg = None;
        }
        self.pure_tile_lite_active.store(false, Ordering::Relaxed);
        self.frames.clear_h264();
        self.frames.reset_arrival();
        if let Ok(mut prev) = self.prev_rgb565.lock() {
            *prev = None;
        }
        let _ = self.call_rpc(KrpRpcRequest::UnsubscribeStream, 5).await?;
        Ok(())
    }

    fn clear_hybrid_gfx_if_target_changed(&self, new_target_id: &str) {
        let keep_same_target = if let Ok(mut hg) = self.active_hybrid_gfx.lock() {
            if hg
                .as_ref()
                .is_some_and(|cfg| cfg.target_id != new_target_id)
            {
                *hg = None;
                false
            } else {
                hg.is_some()
            }
        } else {
            false
        };
        if !keep_same_target {
            self.pure_tile_lite_active.store(false, Ordering::Relaxed);
        }
    }

    #[inline]
    fn has_decodable_initial_stream_payload(&self) -> bool {
        self.frames.has_decodable_initial_frame()
            || (self.pure_tile_lite_active.load(Ordering::Relaxed)
                && self.last_tile_rx_ms.load(Ordering::Relaxed) > 0)
    }

    pub fn send_video_ack(&self, ack: VideoFrameAck) -> Result<(), String> {
        if !self.is_connected() {
            return Err("remote peer disconnected".into());
        }
        let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        // Only mark the viewer as actively emitting real post-decode ACKs once it acknowledges
        // an actual decoded frame (`acked_seq > 0` without `REQUEST_KEYFRAME`). Pure PLI requests
        // sent before the first frame decodes must not silence fallback socket-level ACKs.
        if ack.acked_seq > 0 && !ack.requests_keyframe() {
            self.viewer_sends_acks.store(true, Ordering::Relaxed);
            self.last_viewer_video_ack_ms
                .store(now_ms, Ordering::Relaxed);
        }
        let sample_tenths = ack.render_delay_ms.saturating_mul(10);
        let prev_tenths = self.decode_tenths_ms.load(Ordering::Relaxed);
        let smoothed_tenths = if prev_tenths == 0 {
            sample_tenths
        } else {
            ((u32::from(prev_tenths) * 3 + u32::from(sample_tenths) + 2) / 4)
                .min(u32::from(u16::MAX)) as u16
        };
        self.decode_tenths_ms
            .store(smoothed_tenths, Ordering::Relaxed);
        self.send_video_ack_internal(ack, now_ms)
    }

    fn send_video_ack_internal(&self, ack: VideoFrameAck, now_ms: u64) -> Result<(), String> {
        let enriched = self.enrich_ack(ack);
        let raw = enriched.encode_auto();
        let is_keyframe_ack = ack.requests_keyframe()
            || (ack.acked_seq > 0 && ack.acked_seq == self.frames.last_h264_keyframe_seq());
        let sent_udp = self.try_send_udp_ctrl_now(&raw);
        let last_mirrored = self.last_mirrored_video_ack_ms.load(Ordering::Relaxed);
        let frames_since = self.frames_since_mirrored_ack.fetch_add(1, Ordering::Relaxed) + 1;
        let should_mirror = crate::p2p::subtransport::should_mirror_periodic_video_ack_to_reliable(
            is_keyframe_ack,
            self.udp_active.load(Ordering::Relaxed),
            now_ms,
            last_mirrored,
            frames_since,
        );
        if sent_udp && !should_mirror {
            return Ok(());
        }
        self.last_mirrored_video_ack_ms
            .store(now_ms, Ordering::Relaxed);
        self.frames_since_mirrored_ack.store(0, Ordering::Relaxed);
        // Mirror keyframe ACKs over the reliable TCP/WS lane too (`server.rs` handles
        // `OP_VIDEO_ACK` on TCP identically and deduplicates in-flight entries), preventing
        // dropped Frame-0/IDR UDP ACKs from triggering false `UDP video unacked` demotions.
        let tcp_res = self
            .high_tx
            .send(OutboundItem::Binary(raw))
            .map_err(|_| "remote send channel closed".to_owned());
        if sent_udp { Ok(()) } else { tcp_res }
    }

    /// Sends a compact 8-byte `OP_VIDEO_ACK` with `VIDEO_ACK_FLAG_REQUEST_KEYFRAME` so the host
    /// emits a fresh IDR/keyframe immediately (zero RPC latency).
    fn record_reliable_stream_video_frame(&self) {
        let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        let tcp_frames_rx = self.tcp_video_frames_rx.fetch_add(1, Ordering::Relaxed) + 1;
        self.last_tcp_video_rx_ms.store(now_ms, Ordering::Relaxed);
        let is_udp_only_leg = self.active_addr().starts_with("udp://");
        if !crate::p2p::subtransport::allow_udp_video_demotion_to_reliable(is_udp_only_leg) {
            // Cross-version `C4.2` guard: when running over `proto=udp` (`UdpReliableStream` on
            // the same UDP 4-tuple) against an older pre-C4.2 host (e.g. `0.1.9.040`) that
            // unilaterally fell back to ARQ video without `UdpStateSyncFrame`, NEVER lock
            // `udp_active = false` or arm a long demotion cooldown — keep KRP-UDP control/probe
            // active (`rx_ok = true`) so ACKs avoid ARQ HOL blocking and the host recovers back
            // to fast KRP-UDP video immediately once its temporary fallback expires.
            if self.udp_demote_round.load(Ordering::Relaxed) != 0 {
                self.udp_demote_round.store(0, Ordering::Relaxed);
            }
            if self.udp_video_demoted_until_ms.load(Ordering::Relaxed) != 0 {
                self.udp_video_demoted_until_ms.store(0, Ordering::Relaxed);
            }
            self.clear_all_stores_reasm_inflight();
            let last_warn = self
                .last_legacy_udp_arq_video_warn_ms
                .load(Ordering::Relaxed);
            if (last_warn == 0 || now_ms.saturating_sub(last_warn) >= 10_000)
                && self
                    .last_legacy_udp_arq_video_warn_ms
                    .compare_exchange(last_warn, now_ms, Ordering::Relaxed, Ordering::Relaxed)
                    .is_ok()
            {
                let host_ver = self.host_app_version.as_deref().unwrap_or("unknown");
                let supports_sync =
                    (self.peer_welcome_flags & kuku_proto::KRP_HELLO_FLAG_INBAND_PATH_MIGRATION)
                        != 0;
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.udp",
                    &format!(
                        "legacy peer sent OP_VIDEO_FRAME over UdpReliableStream on udp:// session without UdpStateSyncFrame (C4.2 compat: host_ver={host_ver} supports_sync={supports_sync} udp_active={} tcp_frames_rx={tcp_frames_rx} now_ms={now_ms}); keeping KRP-UDP active for fast recovery",
                        self.udp_active.load(Ordering::Relaxed),
                    ),
                );
            }
            return;
        }
        if self.udp_active.load(Ordering::Relaxed) {
            let act_ms = self.udp_activated_at_ms.load(Ordering::Relaxed);
            let sub_ms = self.last_stream_sub_ms.load(Ordering::Relaxed);
            let last_v_ms = self.last_udp_video_rx_ms.load(Ordering::Relaxed);
            let active_via_relay = self.active_via_relay();
            if should_clear_udp_active_on_reliable_video_for_transport(
                now_ms,
                act_ms,
                sub_ms,
                last_v_ms,
                active_via_relay,
                tcp_frames_rx,
                is_udp_only_leg,
            ) {
                let was_active = self.udp_active.swap(false, Ordering::Relaxed);
                self.last_tcp_takeover_ms.store(now_ms, Ordering::Relaxed);
                let prev_round = self
                    .udp_demote_round
                    .compare_exchange(0, 1, Ordering::Relaxed, Ordering::Relaxed)
                    .unwrap_or_else(|v| v);
                if was_active {
                    let round = self.udp_demote_round.load(Ordering::Relaxed);
                    let demoted_until = self.udp_video_demoted_until_ms.load(Ordering::Relaxed);
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "net.udp",
                        &format!(
                            "reliable TCP video took over stream; clearing udp_active (prev_round={prev_round} round={round} now_ms={now_ms} act_ms={act_ms} sub_ms={sub_ms} last_udp_v_ms={last_v_ms} tcp_frames_rx={tcp_frames_rx} demoted_until_ms={demoted_until} via_relay={active_via_relay})",
                        ),
                    );
                }
                self.set_all_stores_striped_tcp_mode(self.multi_lane_relay && active_via_relay);
                self.clear_all_stores_reasm_inflight();
            }
        }
    }

    pub fn request_keyframe(&self) -> Result<(), String> {
        let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        let act_ms = self.udp_activated_at_ms.load(Ordering::Relaxed);
        let sub_ms = self.last_stream_sub_ms.load(Ordering::Relaxed);
        let baseline_ms = act_ms.max(sub_ms);
        let last_v_ms = self.last_udp_video_rx_ms.load(Ordering::Relaxed);
        let last_frag_ms = self.last_udp_video_frag_rx_ms.load(Ordering::Relaxed);
        let last_tcp_v_ms = self.last_tcp_video_rx_ms.load(Ordering::Relaxed);
        let demoted_ms = self.udp_video_demoted_until_ms.load(Ordering::Relaxed);
        let flags = if !is_reliable_stream_video_active(now_ms, last_v_ms, last_tcp_v_ms)
            && should_attach_udp_loss_hint_for_keyframe(
                self.udp_active.load(Ordering::Relaxed),
                demoted_ms,
                act_ms,
                baseline_ms,
                last_v_ms,
                last_frag_ms,
                now_ms,
            ) {
            VIDEO_ACK_FLAG_UDP_LOSS_HINT
        } else {
            0
        };
        self.request_keyframe_with_flags(flags)
    }

    pub fn request_keyframe_with_loss_hint(&self) -> Result<(), String> {
        self.request_keyframe_with_flags(VIDEO_ACK_FLAG_UDP_LOSS_HINT)
    }

    fn send_reliable_udp_demotion_signal(self: &Arc<Self>) {
        if !self.is_connected() {
            return;
        }
        // S19 / RISK-01: Modern hosts that support `OP_EXT_ENVELOPE` / `UdpStateSyncFrame`
        // (signaled via `KRP_HELLO_FLAG_INBAND_PATH_MIGRATION`) already received the bilateral
        // `UdpStateSyncFrame`; only send a single clean TCP keyframe request (NO 4x45ms
        // `VIDEO_ACK_FLAG_DEMOTE_UDP` burst!). Legacy hosts still receive the 4-packet fallback.
        if (self.peer_welcome_flags & kuku_proto::KRP_HELLO_FLAG_INBAND_PATH_MIGRATION) != 0 {
            let _ = self.request_keyframe_with_flags(0);
            return;
        }
        let tcp_rx_at_demote = self.tcp_video_frames_rx.load(Ordering::Relaxed);
        let flags = VIDEO_ACK_FLAG_REQUEST_KEYFRAME
            | VIDEO_ACK_FLAG_UDP_LOSS_HINT
            | kuku_proto::VIDEO_ACK_FLAG_DEMOTE_UDP;
        let send_once = move |cli: &Self| {
            if !cli.is_connected() {
                return;
            }
            let now_ms = cli.session_started_at.elapsed().as_millis().max(1) as u64;
            cli.last_keyframe_req_ms.store(now_ms, Ordering::Relaxed);
            note_first_unanswered_req_ms(
                &cli.first_unanswered_req_ms,
                cli.last_udp_video_rx_ms.load(Ordering::Relaxed),
                now_ms,
            );
            let ack = VideoFrameAck {
                acked_seq: cli.frames.last_delivered_h264_seq(),
                flags,
                render_delay_ms: 0,
                ..Default::default()
            };
            let _ = cli.high_tx.send(OutboundItem::Binary(ack.encode().to_vec()));
        };
        send_once(self);
        // Send up to 3 follow-up reliable demotion ACKs spaced 45ms apart so legacy hosts that
        // do not yet recognize `VIDEO_ACK_FLAG_DEMOTE_UDP` still hit their strike threshold quickly.
        let cli = Arc::clone(self);
        tokio::spawn(async move {
            for _ in 0..3u8 {
                tokio::time::sleep(Duration::from_millis(45)).await;
                if !cli.is_connected()
                    || cli.tcp_video_frames_rx.load(Ordering::Relaxed) > tcp_rx_at_demote
                {
                    break;
                }
                send_once(&cli);
            }
        });
    }

    fn request_keyframe_with_flags(&self, extra_flags: u8) -> Result<(), String> {
        if !self.is_connected() {
            return Err("remote peer disconnected".into());
        }
        let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        self.last_keyframe_req_ms.store(now_ms, Ordering::Relaxed);
        note_first_unanswered_req_ms(
            &self.first_unanswered_req_ms,
            self.last_udp_video_rx_ms.load(Ordering::Relaxed),
            now_ms,
        );
        let acked_seq = self.frames.last_delivered_h264_seq();
        let ack = VideoFrameAck {
            acked_seq,
            flags: VIDEO_ACK_FLAG_REQUEST_KEYFRAME | extra_flags,
            render_delay_ms: 0,
            ..Default::default()
        };
        let raw = ack.encode().to_vec();
        let _ = self.try_send_udp_ctrl_now(&raw);
        self.high_tx
            .send(OutboundItem::Binary(raw))
            .map_err(|_| "remote send channel closed".to_owned())
    }

    pub async fn list_apps(&self, target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
        match self
            .call_rpc(
                KrpRpcRequest::ListApps {
                    target_id: target_id.to_owned(),
                },
                30,
            )
            .await?
        {
            KrpRpcMessage::AppsList { apps, .. } => Ok(apps),
            other => Err(format!("unexpected response: {other:?}")),
        }
    }

    pub async fn ensure_app_ready(
        &self,
        target_id: &str,
        package_name: &str,
        orientation: Option<String>,
    ) -> Result<(), String> {
        let _ = self
            .call_rpc(
                KrpRpcRequest::EnsureAppReady {
                    target_id: target_id.to_owned(),
                    package_name: package_name.to_owned(),
                    orientation,
                },
                90,
            )
            .await?;
        Ok(())
    }

    /// Streams a local `.apk` or `.apks` file in 256 KiB chunks with SHA-256 instant deduplication
    /// (`docs/08` §5.2) and installs it on `target_id`.
    pub async fn upload_and_install_package(
        &self,
        package_path: &Path,
        target_id: &str,
        auto_launch: bool,
    ) -> Result<(Option<String>, String, bool), String> {
        self.upload_and_install_package_with_progress(package_path, target_id, auto_launch, None)
            .await
    }

    /// Streams a local `.apk` or `.apks` file in 256 KiB chunks with SHA-256 instant deduplication
    /// and invokes `on_progress(uploaded_bytes, total_bytes)` while preparing, chunking, and committing.
    pub async fn upload_and_install_package_with_progress(
        &self,
        package_path: &Path,
        target_id: &str,
        auto_launch: bool,
        on_progress: Option<&mut (dyn FnMut(u64, u64) + Send)>,
    ) -> Result<(Option<String>, String, bool), String> {
        self.upload_chunked_internal(
            package_path,
            target_id,
            auto_launch,
            None,
            None,
            None,
            false,
            on_progress,
            None,
        )
        .await
    }

    /// Remotely signs out a desktop host's account (permitted only from a same-account mobile client).
    pub async fn sign_out_host_account(&self) -> Result<(), String> {
        match self.call_rpc(KrpRpcRequest::SignOutHostAccount, 8).await? {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected signout reply: {other:?}")),
        }
    }

    pub fn was_kicked_by_host(&self) -> bool {
        self.kicked_by_host.load(Ordering::SeqCst)
    }

    pub fn kicked_by_host_reason(&self) -> Option<String> {
        self.kicked_reason.read().ok().and_then(|g| g.clone())
    }

    pub fn kicked_by_host_reason_code(&self) -> Option<String> {
        self.kicked_reason_code.read().ok().and_then(|g| g.clone())
    }

    pub fn host_app_version(&self) -> Option<String> {
        self.host_app_version.clone()
    }

    pub fn supports_remote_ota(&self) -> bool {
        self.supports_remote_ota
    }

    pub fn subscribe_control_events(&self) -> tokio::sync::broadcast::Receiver<KrpRpcMessage> {
        self.control_events_tx.subscribe()
    }

    pub fn is_handoff_in_progress(&self) -> bool {
        self.handoff_in_progress.load(Ordering::SeqCst)
    }

    pub async fn check_remote_self_update(&self) -> Result<KrpRpcMessage, String> {
        match self.call_rpc(KrpRpcRequest::CheckRemoteSelfUpdate, 20).await? {
            msg @ KrpRpcMessage::RemoteSelfUpdateStatus { .. } => Ok(msg),
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected remote self-update reply: {other:?}")),
        }
    }

    pub async fn trigger_remote_self_update(
        &self,
        target_version: Option<String>,
        allow_restart: bool,
    ) -> Result<KrpRpcMessage, String> {
        let req_target = target_version.clone();
        if let Ok(mut g) = self.last_ota_apply_mode.write() {
            *g = None;
        }
        let res = self
            .call_rpc(
                KrpRpcRequest::TriggerRemoteSelfUpdate {
                    target_version,
                    allow_restart,
                },
                180,
            )
            .await;
        match res {
            Ok(
                msg @ KrpRpcMessage::RemoteSelfUpdateStatus { .. }
                | msg @ KrpRpcMessage::HostUpdatingHandoff { .. }
                | msg @ KrpRpcMessage::ActionOk { .. },
            ) => Ok(msg),
            Ok(KrpRpcMessage::Error { code, message }) => Err(format!("{code}: {message}")),
            Ok(other) => Err(format!(
                "unexpected remote self-update trigger reply: {other:?}"
            )),
            Err(err) => {
                let lower = err.to_ascii_lowercase();
                let is_disconnect = lower.contains("connection closed")
                    || lower.contains("awaiting rpc")
                    || lower.contains("broken pipe")
                    || lower.contains("reset by peer")
                    || lower.contains("disconnected");
                let applied_mode = self
                    .last_ota_apply_mode
                    .read()
                    .ok()
                    .and_then(|g| g.clone());
                if is_disconnect && (self.is_handoff_in_progress() || applied_mode.is_some()) {
                    let handoff_ver = self
                        .handoff_target_version
                        .read()
                        .ok()
                        .and_then(|g| g.clone());
                    return Ok(KrpRpcMessage::RemoteSelfUpdateStatus {
                        current_version: self.host_app_version().unwrap_or_default(),
                        latest_version: handoff_ver.or(req_target),
                        update_mode: applied_mode.unwrap_or_else(|| "core_silent".to_owned()),
                        stage: "handoff_ready".to_owned(),
                        percent: 100,
                        file_size_bytes: 0,
                        changelog: None,
                        detail: String::new(),
                    });
                }
                Err(err)
            }
        }
    }

    /// Queries supported OS display modes and HiDPI scaling snapshot for `target_id`.
    pub async fn list_display_modes(
        &self,
        target_id: &str,
    ) -> Result<kuku_proto::DisplayModesSnapshot, String> {
        match self
            .call_rpc(
                KrpRpcRequest::ListDisplayModes {
                    target_id: target_id.to_owned(),
                },
                6,
            )
            .await?
        {
            KrpRpcMessage::DisplayModes {
                current,
                original,
                modes,
                current_hi_dpi,
                supports_hi_dpi,
                current_scale_percent,
                recommended_scale_percent,
                scale_options,
                ..
            } => Ok(kuku_proto::DisplayModesSnapshot {
                current,
                original,
                modes,
                current_hi_dpi,
                supports_hi_dpi,
                current_scale_percent,
                recommended_scale_percent,
                scale_options,
            }),
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected display modes reply: {other:?}")),
        }
    }

    /// Switches the controlled host's physical/virtual display resolution (`0, 0` = restore original)
    /// and optional HiDPI scaling mode (`hi_dpi`) for the current session.
    pub async fn set_display_resolution(
        &self,
        target_id: &str,
        width: u32,
        height: u32,
        hi_dpi: Option<bool>,
    ) -> Result<String, String> {
        self.set_display_resolution_with_options(target_id, width, height, hi_dpi, false, None)
            .await
    }

    /// Switches the controlled host's physical/virtual display resolution (`0, 0` = restore original)
    /// with optional permanent OS persistence (`permanent = true` skips disconnect rollback).
    pub async fn set_display_resolution_with_scope(
        &self,
        target_id: &str,
        width: u32,
        height: u32,
        hi_dpi: Option<bool>,
        permanent: bool,
    ) -> Result<String, String> {
        self.set_display_resolution_with_options(target_id, width, height, hi_dpi, permanent, None)
            .await
    }

    /// Switches the controlled host's physical/virtual display resolution and/or OS-level system
    /// DPI scale percentage (`scale_percent`, e.g. `100`, `125`, `150`, `200`).
    pub async fn set_display_resolution_with_options(
        &self,
        target_id: &str,
        width: u32,
        height: u32,
        hi_dpi: Option<bool>,
        permanent: bool,
        scale_percent: Option<u32>,
    ) -> Result<String, String> {
        match self
            .call_rpc(
                KrpRpcRequest::SetDisplayResolution {
                    target_id: target_id.to_owned(),
                    width,
                    height,
                    hi_dpi,
                    permanent,
                    scale_percent,
                },
                10,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { detail, .. } => Ok(detail),
            KrpRpcMessage::TargetsSnapshot { targets } => {
                let matched = targets
                    .iter()
                    .find(|tg| tg.id == target_id)
                    .map(|tg| format!("{}x{}", tg.resolution.0, tg.resolution.1));
                if let Ok(mut g) = self.targets.write() {
                    *g = targets;
                }
                Ok(matched.unwrap_or_else(|| format!("{width}x{height}")))
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected set display resolution reply: {other:?}")),
        }
    }

    /// Streams any local file in 256 KiB chunks with SHA-256 deduplication to `target_id`'s
    /// shared directory (`/sdcard/Download/KukuShare/` on VMs, `Download/KuKuShare` on Android).
    pub async fn upload_and_push_file(
        &self,
        file_path: &Path,
        target_id: &str,
    ) -> Result<(String, bool), String> {
        self.upload_and_push_file_to(file_path, target_id, None)
            .await
    }

    /// Streams any local file in 256 KiB chunks with SHA-256 deduplication into a specific
    /// `dest_dir` on `target_id` (falling back to the default shared directory when `None`).
    pub async fn upload_and_push_file_to(
        &self,
        file_path: &Path,
        target_id: &str,
        dest_dir: Option<&str>,
    ) -> Result<(String, bool), String> {
        self.upload_and_push_file_as(file_path, target_id, dest_dir, None)
            .await
    }

    /// Streams any local file in 256 KiB chunks with SHA-256 deduplication into `dest_dir` under
    /// an optional custom `remote_file_name` (enabling single-pass `kuku remote cp` & `kuku_fs_upload(remote_path=...)` rename).
    pub async fn upload_and_push_file_as(
        &self,
        file_path: &Path,
        target_id: &str,
        dest_dir: Option<&str>,
        remote_file_name: Option<&str>,
    ) -> Result<(String, bool), String> {
        self.upload_and_push_file_as_with_origin(
            file_path,
            target_id,
            dest_dir,
            remote_file_name,
            false,
        )
        .await
    }

    pub async fn upload_and_push_file_as_with_origin(
        &self,
        file_path: &Path,
        target_id: &str,
        dest_dir: Option<&str>,
        remote_file_name: Option<&str>,
        mcp_origin: bool,
    ) -> Result<(String, bool), String> {
        self.upload_and_push_file_to_with_progress(
            file_path,
            target_id,
            dest_dir,
            remote_file_name,
            mcp_origin,
            None,
        )
        .await
    }

    pub async fn upload_and_push_file_to_with_progress(
        &self,
        file_path: &Path,
        target_id: &str,
        dest_dir: Option<&str>,
        remote_file_name: Option<&str>,
        mcp_origin: bool,
        on_progress: Option<&mut (dyn FnMut(u64, u64) + Send)>,
    ) -> Result<(String, bool), String> {
        let (_pkg, detail, dedup) = self
            .upload_chunked_internal(
                file_path,
                target_id,
                false,
                Some("file"),
                dest_dir,
                remote_file_name,
                mcp_origin,
                on_progress,
                None,
            )
            .await?;
        Ok((detail, dedup))
    }

    pub async fn upload_file_controlled(
        &self,
        file_path: &Path,
        target_id: &str,
        dest_dir: Option<&str>,
        control: &TransferControl,
        on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<(String, bool), String> {
        let (_, detail, dedup) = self
            .upload_chunked_internal(
                file_path,
                target_id,
                false,
                Some("file"),
                dest_dir,
                None,
                false,
                Some(on_progress),
                Some(control),
            )
            .await?;
        Ok((detail, dedup))
    }

    async fn file_transfer_rpc(&self, request: TransferRequest) -> Result<KrpRpcMessage, String> {
        let value = serde_json::to_value(request).map_err(|e| e.to_string())?;
        let payload = kuku_proto::KrpExtPayload::try_new(value).map_err(|e| e.to_string())?;
        self.call_rpc(
            KrpRpcRequest::KrpExtension {
                schema: CONTROL_SCHEMA.into(),
                must_understand: true,
                target_id: None,
                payload,
            },
            5,
        )
        .await
    }

    /// The capability belongs to this authenticated connection, never to a host ID
    /// re-used after reconnect. Unknown extensions fall back to legacy behavior;
    /// transient RPC timeouts are left uncached so subsequent uploads can re-probe.
    pub async fn supports_upload_abort(&self) -> bool {
        self.upload_abort_supported
            .get_or_try_init(|| async {
                let res = self.file_transfer_rpc(TransferRequest::Capabilities).await;
                classify_upload_abort_probe_result(&res)
            })
            .await
            .copied()
            .unwrap_or(false)
    }

    async fn abort_upload(&self, upload_id: String) -> Result<(), String> {
        let request = TransferRequest::AbortUpload { upload_id: upload_id.clone() };
        match self.file_transfer_rpc(request).await? {
            KrpRpcMessage::ActionOk { action, detail }
                if action == "upload_aborted" && detail == upload_id => Ok(()),
            _ => Err("unexpected upload abort reply".into()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_chunked_internal(
        &self,
        package_path: &Path,
        target_id: &str,
        auto_launch: bool,
        transfer_kind: Option<&str>,
        dest_dir: Option<&str>,
        override_file_name: Option<&str>,
        mcp_origin: bool,
        on_progress: Option<&mut (dyn FnMut(u64, u64) + Send)>,
        control: Option<&TransferControl>,
    ) -> Result<(Option<String>, String, bool), String> {
        Box::pin(self.upload_chunked_internal_unboxed(
            package_path,
            target_id,
            auto_launch,
            transfer_kind,
            dest_dir,
            override_file_name,
            mcp_origin,
            on_progress,
            control,
        ))
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn upload_chunked_internal_unboxed(
        &self,
        package_path: &Path,
        target_id: &str,
        auto_launch: bool,
        transfer_kind: Option<&str>,
        dest_dir: Option<&str>,
        override_file_name: Option<&str>,
        mcp_origin: bool,
        mut on_progress: Option<&mut (dyn FnMut(u64, u64) + Send)>,
        control: Option<&TransferControl>,
    ) -> Result<(Option<String>, String, bool), String> {
        self.active_file_transfers.fetch_add(1, Ordering::Relaxed);
        let _xfer_guard = ActiveFileTransferGuard(&self.active_file_transfers);
        let meta = fs::metadata(package_path)
            .map_err(|e| format!("unable to stat {}: {e}", package_path.display()))?;
        let total_bytes = meta.len();
        if let Some(cb) = on_progress.as_deref_mut() {
            cb(0, total_bytes);
        }
        let file_name = override_file_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                package_path
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "upload.bin".to_owned());
        let sha256 = hash_file(package_path, control).await?;
        let can_abort = if let Some(control) = control {
            let supported = self.supports_upload_abort().await;
            control.set_upload_abort_supported(supported);
            control.checkpoint().await?;
            supported
        } else {
            false
        };
        let upload_id = uuid::Uuid::new_v4().to_string();

        // From Init until Commit the peer owns a slot, even when Init timed out
        // after the host had already opened its staging file.
        let staged = async {
            let init_resp = self.call_rpc(
                KrpRpcRequest::UploadPackageInit {
                    upload_id: upload_id.clone(),
                    target_id: target_id.to_owned(),
                    file_name,
                    total_bytes,
                    sha256,
                    auto_launch,
                    transfer_kind: transfer_kind.map(str::to_owned),
                    dest_dir: dest_dir.map(str::to_owned),
                    mcp_origin,
                },
                15,
            )
            .await?;
            let dedup_hit = match init_resp {
                KrpRpcMessage::UploadReady { instant_dedup_hit, .. } => instant_dedup_hit,
                other => return Err(format!("unexpected UploadPackageInit reply: {other:?}")),
            };

            if !dedup_hit {
                let mut file = fs::File::open(package_path)
                    .map_err(|e| format!("unable to open {}: {e}", package_path.display()))?;
                let mut buf = vec![0u8; APK_UPLOAD_CHUNK_BYTES];
                let mut offset = 0u64;
                loop {
                    if let Some(control) = control {
                        control.checkpoint().await?;
                    }
                    let n = file.read(&mut buf).map_err(|e| format!("chunk read failed: {e}"))?;
                    if n == 0 {
                        break;
                    }
                    self.call_rpc(
                        KrpRpcRequest::UploadPackageChunk {
                            upload_id: upload_id.clone(),
                            offset,
                            data_base64: base64_encode(&buf[..n]),
                        },
                        30,
                    ).await?;
                    offset = offset.saturating_add(n as u64);
                    if let Some(cb) = on_progress.as_deref_mut() {
                        cb(offset, total_bytes);
                    }
                }
            }
            if let Some(control) = control {
                control.begin_commit().await?;
            }
            Ok(dedup_hit)
        }.await;
        let dedup_hit = match staged {
            Ok(hit) => hit,
            Err(error) => {
                if can_abort && self.is_connected() {
                    self.abort_upload(upload_id).await
                        .map_err(|e| format!("upload_cleanup_failed: {e} ({error})"))?;
                }
                return Err(error);
            }
        };

        // The peer may already have placed the file. A lost commit reply must not
        // be interpreted as a cancelled upload or retried on the next connection.
        match self
            .call_rpc(KrpRpcRequest::UploadPackageCommit { upload_id }, 120)
            .await
            .map_err(|error| {
                if control.is_some() {
                    format!("upload_commit: {error}")
                } else {
                    error
                }
            })?
        {
            KrpRpcMessage::InstallStatus {
                package_name,
                status,
                detail,
                ..
            } => {
                if status == "succeeded" || status == "user_confirm_required" {
                    if let Some(cb) = on_progress {
                        cb(total_bytes, total_bytes);
                    }
                    Ok((package_name, detail, dedup_hit))
                } else {
                    Err(detail)
                }
            }
            other => Err(format!("unexpected commit reply: {other:?}")),
        }
    }

    pub fn disconnect(&self) {
        self.connected.store(false, Ordering::SeqCst);
        self.udp_active.store(false, Ordering::Relaxed);
        self.first_orphan_frag_ms.store(0, Ordering::Relaxed);
        let _ = self.close_local_port_forward(None);
        self.abort_all_tunnel_streams();
        if let Ok(mut q) = self.rpc_waiters.lock() {
            q.clear();
        }
        let _ = self.high_tx.send(OutboundItem::Close);
        let _ = self.dead_tx.send(true);
    }

    #[inline]
    pub fn is_via_proxy(&self) -> bool {
        self.active_transport.snapshot().via_proxy
    }

    /// Returns `true` when closing/swapping this session would disrupt an interactive PTY shell,
    /// an active TCP port-mapping stream, or an in-flight chunked file upload/download.
    pub fn has_disruptive_live_workloads(&self) -> bool {
        if self.active_file_transfers.load(Ordering::Relaxed) > 0 {
            return true;
        }
        if self
            .term_rx_buffers
            .lock()
            .ok()
            .is_some_and(|m| !m.is_empty())
        {
            return true;
        }
        if self.terminals.read().ok().is_some_and(|t| !t.is_empty()) {
            return true;
        }
        if self
            .tunnel_streams
            .lock()
            .ok()
            .is_some_and(|m| !m.is_empty())
        {
            return true;
        }
        false
    }

    pub fn subscribe_disconnect(&self) -> watch::Receiver<bool> {
        self.dead_tx.subscribe()
    }

    pub fn send_hid_key_with_locks(
        &self,
        usb_hid_usage: u16,
        pressed: bool,
        modifiers: u8,
        lock_flags: u8,
    ) -> Result<(), String> {
        if (pressed && (0xE0..=0xE7).contains(&usb_hid_usage)) || modifiers != 0 {
            self.has_active_modifiers.store(true, Ordering::Release);
        }
        let encoded = KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed,
            modifiers,
            lock_flags,
        }
        .encode();
        self.high_tx
            .send(OutboundItem::Binary(encoded))
            .map_err(|_| "remote connection closed".to_owned())
    }

    pub fn send_hid_key_with_modifiers(
        &self,
        usb_hid_usage: u16,
        pressed: bool,
        modifiers: u8,
    ) -> Result<(), String> {
        self.send_hid_key_with_locks(usb_hid_usage, pressed, modifiers, 0)
    }

    pub fn send_hid_key(&self, usb_hid_usage: u16, pressed: bool) -> Result<(), String> {
        self.send_hid_key_with_modifiers(usb_hid_usage, pressed, 0)
    }

    pub fn send_pointer_mouse(
        &self,
        relative: bool,
        buttons: u8,
        x_or_dx: i32,
        y_or_dy: i32,
    ) -> Result<(), String> {
        self.has_active_mouse_buttons
            .store(buttons != 0, Ordering::Release);
        self.send_input_now(&KrpInputPacket::PointerMouse {
            relative,
            buttons,
            x_or_dx,
            y_or_dy,
        })
    }

    pub fn send_wheel_scroll(&self, line_units: bool, dx: f32, dy: f32) -> Result<(), String> {
        self.send_wheel_scroll_with_phase(line_units, dx, dy, 0)
    }

    pub fn send_wheel_scroll_with_phase(
        &self,
        line_units: bool,
        dx: f32,
        dy: f32,
        phase_flags: u8,
    ) -> Result<(), String> {
        self.send_input_now(&KrpInputPacket::WheelScroll {
            line_units,
            dx,
            dy,
            phase_flags,
        })
    }

    pub fn send_trackpad_gesture(
        &self,
        kind: kuku_proto::TrackpadGestureKind,
        phase: kuku_proto::TrackpadGesturePhase,
        value: f32,
        aux_value: f32,
    ) -> Result<(), String> {
        self.send_input_now(&KrpInputPacket::TrackpadGesture {
            kind,
            phase,
            value,
            aux_value,
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn send_gamepad(
        &self,
        buttons: u32,
        lx: i16,
        ly: i16,
        rx: i16,
        ry: i16,
        lt: u16,
        rt: u16,
    ) -> Result<(), String> {
        self.send_input_now(&KrpInputPacket::Gamepad {
            buttons,
            lx,
            ly,
            rx,
            ry,
            lt,
            rt,
        })
    }

    pub fn latest_cursor_shape(&self) -> CursorShapeSync {
        self.latest_cursor
            .read()
            .map(|g| *g)
            .unwrap_or_default()
    }

    pub fn subscribe_audio(&self) -> watch::Receiver<u64> {
        self.audio_notify.subscribe()
    }

    pub fn register_frame_ws_audio_candidate(
        self: &Arc<Self>,
        slot: u16,
    ) -> FrameWsAudioCandidateGuard {
        let id = self
            .next_audio_consumer_id
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(1);
        if let Ok(mut list) = self.audio_consumers.lock() {
            list.push((id, slot));
        }
        self.audio_notify.send_modify(|v| *v = v.wrapping_add(1));
        FrameWsAudioCandidateGuard {
            client: Arc::downgrade(self),
            consumer_id: id,
        }
    }

    pub fn is_designated_audio_consumer(&self, consumer_id: u64) -> bool {
        let Ok(list) = self.audio_consumers.lock() else {
            return false;
        };
        list.iter()
            .min_by_key(|(id, slot)| (*slot, *id))
            .is_some_and(|(id, _)| *id == consumer_id)
    }

    pub fn drain_audio_packets(&self, after_seq: u32) -> (u32, Vec<Arc<Vec<u8>>>) {
        let Ok(mut q) = self.audio_rx_ring.lock() else {
            return (after_seq, Vec::new());
        };
        if q.is_empty() {
            return (after_seq, Vec::new());
        }
        let mut cur_seq = after_seq;
        let mut out = Vec::new();
        while let Some((seq, pkt)) = q.pop_front() {
            if cur_seq == 0 || seq.wrapping_sub(cur_seq) < 0x8000_0000 && seq != cur_seq {
                cur_seq = seq;
                out.push(pkt);
            }
        }
        (cur_seq, out)
    }

    pub fn pushed_clipboard_since(&self, since_seq: u64) -> Option<(u64, String)> {
        let guard = self.pushed_clipboard.read().ok()?;
        read_pushed_clipboard_since(&guard, since_seq)
    }

    pub fn set_clipboard_bundle_callback(
        &self,
        cb: Option<Arc<dyn Fn(ClipboardBundle) + Send + Sync>>,
    ) {
        if let Ok(mut g) = self.clipboard_bundle_callback.lock() {
            *g = cb;
        }
    }

    pub fn latest_clipboard_bundle(&self) -> Option<ClipboardBundle> {
        let guard = self.pushed_clipboard_bundle.read().ok()?;
        if guard.0 > 0 {
            Some(guard.1.clone())
        } else {
            None
        }
    }

    pub fn pushed_clipboard_bundle_since(&self, since_seq: u64) -> Option<(u64, ClipboardBundle)> {
        let guard = self.pushed_clipboard_bundle.read().ok()?;
        if guard.0 > since_seq {
            Some((guard.0, guard.1.clone()))
        } else {
            None
        }
    }

    pub async fn set_hybrid_gfx_mode(
        &self,
        target_id: &str,
        stream_slot: Option<u16>,
        enable_hybrid: bool,
        request_idr: bool,
        max_patch_kbps: Option<u32>,
        allow_pure_tile_lite: bool,
    ) -> Result<
        (
            kuku_proto::HybridGfxPipelineMode,
            Option<kuku_proto::HybridGfxFallbackReason>,
        ),
        String,
    > {
        let req_slot = stream_slot;
        match self
            .call_rpc(
                KrpRpcRequest::SetHybridGfxMode {
                    target_id: target_id.to_owned(),
                    stream_slot,
                    enable_hybrid,
                    request_idr,
                    max_patch_kbps: max_patch_kbps.unwrap_or(12_000),
                    allow_pure_tile_lite,
                    accepts_tile_batch_v2: true,
                    accepts_tile_history_cache: true,
                },
                6,
            )
            .await?
        {
            KrpRpcMessage::HybridGfxModeAck {
                stream_slot: ack_slot,
                active_pipeline,
                fallback_reason,
                ..
            } => {
                if ack_slot == 0 {
                    self.pure_tile_lite_active.store(
                        active_pipeline == kuku_proto::HybridGfxPipelineMode::PureTileLite,
                        Ordering::Relaxed,
                    );
                }
                if let Ok(mut hg) = self.active_hybrid_gfx.lock() {
                    if enable_hybrid
                        && active_pipeline != kuku_proto::HybridGfxPipelineMode::ClassicVideo
                    {
                        *hg = Some(ActiveHybridGfxConfig {
                            target_id: target_id.to_owned(),
                            stream_slot: req_slot,
                            max_patch_kbps,
                            allow_pure_tile_lite,
                        });
                    } else if hg
                        .as_ref()
                        .is_none_or(|c| c.stream_slot.unwrap_or(0) == ack_slot)
                    {
                        *hg = None;
                    }
                }
                kuku_proto::record_diag(
                    if enable_hybrid
                        && active_pipeline == kuku_proto::HybridGfxPipelineMode::ClassicVideo
                    {
                        kuku_proto::DiagLevel::Warn
                    } else {
                        kuku_proto::DiagLevel::Info
                    },
                    "client.gfx",
                    &format!(
                        "ack host={} target={} slot={} req_enable={} allow_pure={} max_kbps={} active={:?} reason={:?} transport={:?} udp_active={}",
                        self.host_id,
                        target_id,
                        ack_slot,
                        enable_hybrid,
                        allow_pure_tile_lite,
                        max_patch_kbps.unwrap_or(12_000),
                        active_pipeline,
                        fallback_reason,
                        self.active_transport_kind(),
                        self.udp_active.load(Ordering::Relaxed),
                    ),
                );
                Ok((active_pipeline, fallback_reason))
            }
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected hybrid gfx ack: {other:?}")),
        }
    }

    pub async fn set_stream_quality(
        &self,
        target_id: &str,
        preset: StreamQualityPreset,
        max_fps: Option<u32>,
        max_height_px: Option<u32>,
        bitrate_kbps: Option<u32>,
    ) -> Result<(), String> {
        self.set_stream_quality_ex(target_id, preset, max_fps, max_height_px, bitrate_kbps, None)
            .await
    }

    pub async fn set_stream_quality_ex(
        &self,
        target_id: &str,
        preset: StreamQualityPreset,
        max_fps: Option<u32>,
        max_height_px: Option<u32>,
        bitrate_kbps: Option<u32>,
        dynamic_fps: Option<bool>,
    ) -> Result<(), String> {
        self.set_stream_quality_full(
            target_id,
            preset,
            max_fps,
            max_height_px,
            bitrate_kbps,
            dynamic_fps,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_stream_quality_full(
        &self,
        target_id: &str,
        preset: StreamQualityPreset,
        max_fps: Option<u32>,
        max_height_px: Option<u32>,
        bitrate_kbps: Option<u32>,
        dynamic_fps: Option<bool>,
        yuv444: Option<bool>,
    ) -> Result<(), String> {
        self.set_stream_quality_with_saver(
            target_id,
            preset,
            max_fps,
            max_height_px,
            bitrate_kbps,
            dynamic_fps,
            yuv444,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_stream_quality_with_saver(
        &self,
        target_id: &str,
        preset: StreamQualityPreset,
        max_fps: Option<u32>,
        max_height_px: Option<u32>,
        bitrate_kbps: Option<u32>,
        dynamic_fps: Option<bool>,
        yuv444: Option<bool>,
        data_saver: Option<bool>,
    ) -> Result<(), String> {
        self.set_stream_quality_with_codec(
            target_id,
            preset,
            max_fps,
            max_height_px,
            bitrate_kbps,
            dynamic_fps,
            yuv444,
            data_saver,
            None,
        )
        .await
    }

    fn effective_controller_bitrate_cap_kbps(&self, requested_kbps: Option<u32>) -> Option<u32> {
        let ov = crate::net_profile::get_local_network_profile_override();
        let local_ctrl_cap = match self.active_transport_kind() {
            TransportPathKind::OfficialRelay => ov.relay_auto_bitrate_kbps,
            TransportPathKind::SelfHostedRelay => ov.lan_auto_bitrate_kbps,
            TransportPathKind::DirectP2p => {
                if self.is_local_lan_session() {
                    ov.lan_auto_bitrate_kbps
                } else {
                    ov.wan_p2p_auto_bitrate_kbps
                }
            }
        };
        match (
            requested_kbps.filter(|&k| k > 0),
            local_ctrl_cap.filter(|&k| k > 0),
        ) {
            (Some(req), Some(cap)) => Some(req.min(cap)),
            (Some(req), None) => Some(req),
            (None, Some(cap)) => Some(cap),
            (None, None) => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn set_stream_quality_with_codec(
        &self,
        target_id: &str,
        preset: StreamQualityPreset,
        max_fps: Option<u32>,
        max_height_px: Option<u32>,
        bitrate_kbps: Option<u32>,
        dynamic_fps: Option<bool>,
        yuv444: Option<bool>,
        data_saver: Option<bool>,
        preferred_codec: Option<kuku_proto::PreferredVideoCodec>,
    ) -> Result<(), String> {
        let clean_height = max_height_px.filter(|&h| h > 0).map(|h| h.clamp(720, 4320));
        let mut eff_saver = data_saver;
        if let Ok(mut q) = self.active_quality.lock() {
            let eff_yuv = yuv444.or_else(|| q.as_ref().and_then(|prev| prev.6));
            eff_saver = data_saver.or_else(|| q.as_ref().and_then(|prev| prev.7));
            *q = Some((
                target_id.to_owned(),
                preset,
                max_fps,
                clean_height,
                bitrate_kbps,
                dynamic_fps,
                eff_yuv,
                eff_saver,
            ));
        }
        let is_lan_or_private = self.is_local_lan_session()
            || self.active_transport_kind() == TransportPathKind::SelfHostedRelay;
        let eff_bitrate_kbps = self.effective_controller_bitrate_cap_kbps(bitrate_kbps);
        let clamped_fps = max_fps
            .filter(|&f| f > 0)
            .map(|f| self.cached_policy().effective_fps(f, is_lan_or_private));
        let wire_saver = match eff_saver {
            Some(true) => Some(true),
            Some(false) if data_saver == Some(false) => Some(false),
            _ => None,
        };
        let wire_pref = preferred_codec.filter(|p| !matches!(p, kuku_proto::PreferredVideoCodec::Auto));
        if let Some(pref) = preferred_codec
            && let Ok(mut g) = self.active_preferred_codec.lock()
        {
            *g = Some(pref);
        }
        let first_reply = self
            .call_rpc(
                KrpRpcRequest::SetStreamQuality {
                    target_id: target_id.to_owned(),
                    preset,
                    max_fps: clamped_fps,
                    max_height_px: clean_height,
                    bitrate_kbps: eff_bitrate_kbps,
                    dynamic_fps,
                    yuv444,
                    data_saver: wire_saver,
                    preferred_codec: wire_pref,
                    hybrid_gfx: None,
                    max_patch_kbps: None,
                },
                5,
            )
            .await;
        let first_reply = match first_reply {
            Err(err)
                if wire_pref.is_some()
                    && (err.contains("unknown field") || err.contains("preferred_codec")) =>
            {
                self.call_rpc(
                    KrpRpcRequest::SetStreamQuality {
                        target_id: target_id.to_owned(),
                        preset,
                        max_fps: clamped_fps,
                        max_height_px: clean_height,
                        bitrate_kbps: eff_bitrate_kbps,
                        dynamic_fps,
                        yuv444,
                        data_saver: wire_saver,
                        preferred_codec: None,
                        hybrid_gfx: None,
                        max_patch_kbps: None,
                    },
                    5,
                )
                .await
            }
            other => other,
        };
        let reply = match first_reply {
            Ok(msg) => msg,
            Err(err)
                if preset == StreamQualityPreset::Original
                    && (err.contains("unknown variant")
                        || err.contains("invalid_rpc")
                        || err.contains("Original")
                        || err.contains("original")) =>
            {
                let fallback_h = clean_height.or(Some(2160));
                let fallback_br = eff_bitrate_kbps.or(Some(45_000));
                if let Ok(mut q) = self.active_quality.lock() {
                    let eff_yuv = yuv444.or_else(|| q.as_ref().and_then(|prev| prev.6));
                    let prev_saver = eff_saver.or_else(|| q.as_ref().and_then(|prev| prev.7));
                    *q = Some((
                        target_id.to_owned(),
                        StreamQualityPreset::Ultra,
                        max_fps,
                        fallback_h,
                        bitrate_kbps,
                        dynamic_fps,
                        eff_yuv,
                        prev_saver,
                    ));
                }
                let retry_res = self
                    .call_rpc(
                        KrpRpcRequest::SetStreamQuality {
                            target_id: target_id.to_owned(),
                            preset: StreamQualityPreset::Ultra,
                            max_fps: clamped_fps,
                            max_height_px: fallback_h,
                            bitrate_kbps: fallback_br,
                            dynamic_fps,
                            yuv444,
                            data_saver: None,
                            preferred_codec: None,
                            hybrid_gfx: None,
                            max_patch_kbps: None,
                        },
                        5,
                    )
                    .await;
                match retry_res {
                    Ok(m) => m,
                    Err(e2)
                        if yuv444.is_some()
                            && (e2.contains("unknown field") || e2.contains("yuv444")) =>
                    {
                        self.call_rpc(
                            KrpRpcRequest::SetStreamQuality {
                                target_id: target_id.to_owned(),
                                preset: StreamQualityPreset::Ultra,
                                max_fps: clamped_fps,
                                max_height_px: fallback_h,
                                bitrate_kbps: fallback_br,
                                dynamic_fps,
                                yuv444: None,
                                data_saver: None,
                                preferred_codec: None,
                                hybrid_gfx: None,
                                max_patch_kbps: None,
                            },
                            5,
                        )
                        .await?
                    }
                    Err(e2) => return Err(e2),
                }
            }
            Err(err)
                if (yuv444.is_some() || wire_saver.is_some())
                    && (err.contains("unknown field")
                        || err.contains("yuv444")
                        || err.contains("data_saver")) =>
            {
                let (fb_preset, fb_fps, fb_h, fb_br, fb_yuv) = if eff_saver == Some(true) {
                    (
                        if preset == StreamQualityPreset::Auto {
                            StreamQualityPreset::Smooth
                        } else {
                            preset
                        },
                        Some(clamped_fps.unwrap_or(30).min(30)),
                        Some(clean_height.unwrap_or(1080).min(1080)),
                        Some(eff_bitrate_kbps.unwrap_or(2_200).min(3_500)),
                        None,
                    )
                } else {
                    (preset, clamped_fps, clean_height, eff_bitrate_kbps, None)
                };
                self.call_rpc(
                    KrpRpcRequest::SetStreamQuality {
                        target_id: target_id.to_owned(),
                        preset: fb_preset,
                        max_fps: fb_fps,
                        max_height_px: fb_h,
                        bitrate_kbps: fb_br,
                        dynamic_fps,
                        yuv444: fb_yuv,
                        data_saver: None,
                        preferred_codec: None,
                        hybrid_gfx: None,
                        max_patch_kbps: None,
                    },
                    5,
                )
                .await?
            }
            Err(err) => return Err(err),
        };
        match reply {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            other => Err(format!("unexpected SetStreamQuality reply: {other:?}")),
        }
    }

    /// Clones active stream subscription (`target_id`, `max_fps`, `prefer_h264`/`prefer_hevc`),
    /// stream quality (`preset`, `max_fps`, `max_height_px`, `bitrate_kbps`), `cursor_capture`,
    /// and `auto_clipboard` from `prev` onto `self`, then waits briefly (up to `120ms`) for
    /// `self.frames` to receive its initial IDR keyframe so hot-swapping from Relay to Direct P2P
    /// experiences `0ms` video freeze.
    pub async fn clone_stream_state_from(&self, prev: &KrpRemoteClient) {
        if let Ok(mut cur) = self.latest_cursor.write() {
            *cur = prev.latest_cursor_shape();
        }
        if prev.viewer_sends_acks.load(Ordering::Relaxed) {
            self.viewer_sends_acks.store(true, Ordering::Relaxed);
            if prev.last_viewer_video_ack_ms.load(Ordering::Relaxed) > 0 {
                let now_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
                self.last_viewer_video_ack_ms
                    .store(now_ms, Ordering::Relaxed);
            }
        }
        let prev_clip_opt = prev.pushed_clipboard.read().ok().map(|g| g.clone());
        if let Some(clip) = prev_clip_opt
            && let Ok(mut dst_clip) = self.pushed_clipboard.write()
        {
            *dst_clip = clip;
        }
        let prev_bundle_opt = prev.pushed_clipboard_bundle.read().ok().map(|g| g.clone());
        if let Some(bundle) = prev_bundle_opt
            && let Ok(mut dst_bundle) = self.pushed_clipboard_bundle.write()
        {
            *dst_bundle = bundle;
        }
        let prev_cb_opt = prev.clipboard_bundle_callback.lock().ok().map(|g| g.clone());
        if let Some(cb) = prev_cb_opt
            && let Ok(mut dst_cb) = self.clipboard_bundle_callback.lock()
        {
            *dst_cb = cb;
        }
        let want_auto_clipboard = prev.auto_clipboard_enabled.load(Ordering::Relaxed);
        let cursor_opt = prev
            .active_cursor_capture
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let upgraded_off_official_relay = prev.active_transport_kind()
            == TransportPathKind::OfficialRelay
            && self.active_transport_kind() != TransportPathKind::OfficialRelay;
        let target_snap = self.active_transport.snapshot();
        let target_is_lan = !target_snap.via_relay
            && (target_snap.is_lan_endpoint
                || self.direct_network().is_some_and(DirectNetwork::is_lan));
        let prev_qual = prev.active_quality.lock().ok().and_then(|g| g.clone());
        let prev_pref_codec = prev
            .active_preferred_codec
            .lock()
            .ok()
            .and_then(|g| *g);
        let prev_hybrid = prev.active_hybrid_gfx.lock().ok().and_then(|g| g.clone());
        let sub_opt = prev.active_stream_sub.lock().ok().and_then(|g| g.clone());
        if let Some((tid, max_fps, codecs)) = sub_opt {
            let allow_high_fps_lift = prev_qual
                .as_ref()
                .is_some_and(|q| q.5 != Some(false) && q.7 != Some(true));
            let lifted_sub_fps = compute_cloned_stream_fps_for_upgrade(
                max_fps,
                upgraded_off_official_relay,
                allow_high_fps_lift,
                target_is_lan,
            );
            let mut seq_rx = self.frames.subscribe_seq();
            if self
                .subscribe_stream_for_slot_with_pref(
                    &tid,
                    lifted_sub_fps,
                    codecs,
                    None,
                    prev_pref_codec,
                )
                .await
                .is_ok()
            {
                if want_auto_clipboard {
                    let _ = self.set_auto_clipboard(true).await;
                }
                if let Some((q_tid, preset, q_fps, q_h, q_br, q_dyn, q_yuv, q_saver)) =
                    prev_qual.clone()
                    && q_tid == tid
                {
                    let allow_q_lift = q_dyn != Some(false) && q_saver != Some(true);
                    let lifted_q_fps = q_fps.map(|f| {
                        compute_cloned_stream_fps_for_upgrade(
                            f,
                            upgraded_off_official_relay,
                            allow_q_lift,
                            target_is_lan,
                        )
                    });
                    let _ = self
                        .set_stream_quality_with_codec(
                            &tid,
                            preset,
                            lifted_q_fps,
                            q_h,
                            q_br,
                            q_dyn,
                            q_yuv,
                            q_saver,
                            prev_pref_codec,
                        )
                        .await;
                }
                if let Some((ref cc_tid, capture_cursor)) = cursor_opt {
                    let _ = self.set_cursor_capture(cc_tid, capture_cursor).await;
                }
                if let Some(ref cfg) = prev_hybrid
                    && cfg.target_id == tid
                {
                    let _ = self
                        .set_hybrid_gfx_mode(
                            &cfg.target_id,
                            cfg.stream_slot,
                            true,
                            true,
                            cfg.max_patch_kbps,
                            cfg.allow_pure_tile_lite,
                        )
                        .await;
                }
                if !self.has_decodable_initial_stream_payload() {
                    let _ = self.request_keyframe();
                }
                let deadline = tokio::time::Instant::now() + Duration::from_millis(120);
                while !self.has_decodable_initial_stream_payload() {
                    if tokio::time::timeout_at(deadline, seq_rx.changed())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            } else {
                if want_auto_clipboard {
                    let _ = self.set_auto_clipboard(true).await;
                }
                if let Some((ref cc_tid, capture_cursor)) = cursor_opt {
                    let _ = self.set_cursor_capture(cc_tid, capture_cursor).await;
                }
            }
        } else {
            if want_auto_clipboard {
                let _ = self.set_auto_clipboard(true).await;
            }
            if let Some((q_tid, preset, q_fps, q_h, q_br, q_dyn, q_yuv, q_saver)) = prev_qual {
                let allow_q_lift = q_dyn != Some(false) && q_saver != Some(true);
                let lifted_q_fps = q_fps.map(|f| {
                    compute_cloned_stream_fps_for_upgrade(
                        f,
                        upgraded_off_official_relay,
                        allow_q_lift,
                        target_is_lan,
                    )
                });
                let _ = self
                    .set_stream_quality_with_codec(
                        &q_tid,
                        preset,
                        lifted_q_fps,
                        q_h,
                        q_br,
                        q_dyn,
                        q_yuv,
                        q_saver,
                        prev_pref_codec,
                    )
                    .await;
            }
            if let Some((cc_tid, capture_cursor)) = cursor_opt {
                let _ = self.set_cursor_capture(&cc_tid, capture_cursor).await;
            }
            if let Some(cfg) = prev_hybrid {
                let _ = self
                    .set_hybrid_gfx_mode(
                        &cfg.target_id,
                        cfg.stream_slot,
                        true,
                        true,
                        cfg.max_patch_kbps,
                        cfg.allow_pure_tile_lite,
                    )
                    .await;
            }
        }
        if let Some((hc_tid, true)) = prev
            .active_host_cursor_hidden
            .lock()
            .ok()
            .and_then(|g| g.clone())
        {
            let _ = self.set_host_cursor_hidden(&hc_tid, true).await;
        }
        let prev_slots: Vec<(String, u16)> = prev
            .target_slots
            .lock()
            .ok()
            .map(|m| m.iter().map(|(tid, &slot)| (tid.clone(), slot)).collect())
            .unwrap_or_default();
        if !prev_slots.is_empty()
            && let Ok(mut my_map) = self.target_slots.lock()
        {
            for (tid, slot) in prev_slots {
                my_map.insert(tid, slot);
            }
        }
        let extra_subs: Vec<(u16, String, u32, Vec<VideoFrameCodec>)> = prev
            .extra_slot_subs
            .lock()
            .ok()
            .map(|m| {
                m.iter()
                    .map(|(&s, (t, f, c))| (s, t.clone(), *f, c.clone()))
                    .collect()
            })
            .unwrap_or_default();
        for (slot, tid, fps, codecs) in extra_subs {
            let _ = self
                .subscribe_stream_for_slot(&tid, fps, codecs, Some(slot))
                .await;
        }
        if let Some(bound_tid) = prev
            .last_bound_input_target
            .lock()
            .ok()
            .and_then(|g| g.clone())
        {
            self.ensure_input_target_bound(Some(&bound_tid));
        }
        // Replay active microphone uplink (`SetMicUplink`), `SetLockOnDisconnect`, and persistent
        // `AttachTerminal` bindings for legacy hosts without in-band path migration.
        if let Some(mic_cfg) = prev.active_mic_uplink.lock().ok().and_then(|g| g.clone()) {
            let _ = self
                .set_mic_uplink(
                    &mic_cfg.target_id,
                    true,
                    mic_cfg.sample_rate_hz,
                    mic_cfg.channels,
                    mic_cfg.mode,
                )
                .await;
        }
        if let Some(lock_enabled) = prev.active_lock_on_disconnect.lock().ok().and_then(|g| *g) {
            let _ = self.set_lock_on_disconnect(lock_enabled).await;
        }
        let attached_terms: Vec<ActiveAttachedTerminal> = prev
            .active_attached_terminals
            .lock()
            .ok()
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        for term in attached_terms {
            let _ = self
                .attach_terminal(
                    &term.target_id,
                    &term.term_id,
                    term.cols,
                    term.rows,
                    Some(term.last_offset),
                )
                .await;
        }
    }

    /// Exchanges an in-band `"krp.p2p.ice.v2"` candidate offer over the established `0x7F` Full
    /// AEAD control channel, arming a host-side migration slot without relying on external signaling.
    pub async fn negotiate_inband_migration_offer(
        &self,
        target_kind: TransportPathKind,
        extra_candidates: &[String],
    ) -> Result<crate::p2p::path_manager::InbandMigrationReadyV2, String> {
        self.negotiate_inband_migration_offer_with_token(target_kind, extra_candidates, None)
            .await
    }

    pub async fn negotiate_inband_migration_offer_with_token(
        &self,
        target_kind: TransportPathKind,
        extra_candidates: &[String],
        explicit_punch_token: Option<u64>,
    ) -> Result<crate::p2p::path_manager::InbandMigrationReadyV2, String> {
        if !self.is_connected() {
            return Err("session disconnected".into());
        }
        if !self.supports_inband_path_migration() {
            return Err("remote host does not advertise KRP_HELLO_FLAG_INBAND_PATH_MIGRATION".into());
        }
        let leg_id = self.next_migration_leg_id.fetch_add(1, Ordering::Relaxed);
        let snap = crate::p2p::env::NetworkEnvManager::global().current_snapshot();
        let mut cands = crate::p2p::candidate::gather_local_candidates(
            &snap,
            0,
            self.local_direct_udp_port().unwrap_or(0),
            true,
            false,
            &[],
            &[],
            extra_candidates,
            &[],
        );
        cands.truncate(16);
        let punch_token = Some(
            explicit_punch_token
                .filter(|&t| t != 0)
                .unwrap_or_else(|| rand::random::<u64>().max(1)),
        );
        let ice = crate::p2p::candidate::build_ice_envelope_v2(
            &snap,
            punch_token,
            crate::preflight::NatBehaviorKind::Unknown,
            0,
            crate::preflight::HairpinSupport::Unknown,
            &cands,
        );
        let offer = crate::p2p::path_manager::InbandMigrationOfferV2 {
            leg_id,
            epoch: snap.epoch,
            target_kind,
            requested_direct_cipher: crate::p2p_config::snapshot().direct_encryption_mode,
            ice: Some(ice),
        };
        let offer_val = serde_json::to_value(&offer)
            .map_err(|e| format!("failed to encode InbandMigrationOfferV2: {e}"))?;
        let payload = kuku_proto::KrpExtPayload::try_new(offer_val)
            .map_err(|e| format!("InbandMigrationOfferV2 payload budget error: {e}"))?;
        let reply = self
            .call_rpc(
                KrpRpcRequest::KrpExtension {
                    schema: kuku_proto::EXT_SCHEMA_P2P_ICE_V2.into(),
                    must_understand: true,
                    target_id: None,
                    payload,
                },
                4,
            )
            .await?;
        match reply {
            KrpRpcMessage::KrpExtension {
                schema, payload, ..
            } if schema == kuku_proto::EXT_SCHEMA_P2P_ICE_V2 => {
                serde_json::from_value(payload.into_value())
                    .map_err(|e| format!("invalid InbandMigrationReadyV2 reply: {e}"))
            }
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected krp.p2p.ice.v2 reply: {other:?}")),
        }
    }

    fn reset_per_leg_media_stats(&self) {
        self.udp_active.store(false, Ordering::Relaxed);
        self.udp_demote_breaker_epoch.store(
            crate::p2p::env::NetworkEnvManager::global().current_epoch(),
            Ordering::Relaxed,
        );
        self.udp_video_demoted_until_ms.store(0, Ordering::Relaxed);
        self.udp_demote_round.store(0, Ordering::Relaxed);
        self.udp_activated_at_ms.store(0, Ordering::Relaxed);
        self.udp_drought_grace_until_ms.store(0, Ordering::Relaxed);
        self.last_udp_video_frag_rx_ms.store(0, Ordering::Relaxed);
        self.first_orphan_frag_ms.store(0, Ordering::Relaxed);
        self.tcp_video_frames_rx.store(0, Ordering::Relaxed);
        self.tcp_frames_at_udp_act.store(0, Ordering::Relaxed);
        self.last_tcp_video_rx_ms.store(0, Ordering::Relaxed);
        self.udp_loss_events_count.store(0, Ordering::Relaxed);
        self.udp_nack_sent_count.store(0, Ordering::Relaxed);
        self.udp_loss_pli_count.store(0, Ordering::Relaxed);
        self.fec_recovered_count.store(0, Ordering::Relaxed);
        self.udp_orphan_pkts_count.store(0, Ordering::Relaxed);
        self.udp_no_progress_frames_count.store(0, Ordering::Relaxed);
        self.udp_reasm_inflight_count.store(0, Ordering::Relaxed);
        self.udp_reasm_oldest_inflight_seq
            .store(0, Ordering::Relaxed);
    }

    /// Performs a zero-disconnect make-before-break transport leg migration underneath this running
    /// `KrpRemoteClient` (`Relay <-> Direct P2P <-> LAN`), preserving `session_id`, all active TCP
    /// port-mapping streams (`0 RST`), `kuku-mux` PTY terminals, microphone uplink, file transfers,
    /// `preferred_codec`, `KuKu-GFX`, and `SetLockOnDisconnect`.
    pub async fn migrate_to_endpoint_inband(
        &self,
        endpoint_override: Option<&str>,
        target_kind: TransportPathKind,
        enforce_rtt_improvement: bool,
    ) -> Result<crate::p2p::path_manager::ActiveTransportSnapshot, String> {
        let _mig_guard = self.migration_lock.lock().await;
        let mig_started = Instant::now();
        if !self.is_connected() {
            return Err("session disconnected".into());
        }
        let Some(tid) = self.e2ee_transcript_id else {
            return Err("in-band migration requires E2EE transcript_id".into());
        };
        if !self.supports_inband_path_migration() {
            return Err("peer does not support in-band path migration".into());
        }
        let prev_snap = self.active_transport.snapshot();
        let prev_net_label = if prev_snap.via_relay
            || prev_snap.transport_kind != TransportPathKind::DirectP2p
        {
            "relay"
        } else {
            prev_snap
                .direct_network
                .map_or("other", DirectNetwork::as_str)
        };
        let target_via_relay = target_kind != TransportPathKind::DirectP2p;
        let punch_token = rand::random::<u64>().max(1);
        let override_is_local = endpoint_override.is_some_and(|ep| {
            let bare = ep
                .trim()
                .trim_start_matches("udp://")
                .trim_start_matches("ws://")
                .trim_start_matches("tcp://");
            bare.parse::<SocketAddr>()
                .is_ok_and(|sa| sa.ip().is_loopback() || crate::ws::is_private_lan_ip(&sa.ip()))
                || crate::discovery::is_endpoint_on_local_lan(ep, false)
                || crate::is_overlay_peer_desc(ep)
        });
        let mut ctrl_mig_punch_sock: Option<Arc<tokio::net::UdpSocket>> = None;
        let mut extra_offer_cands: Vec<String> = Vec::new();
        let mut ctrl_nat_behavior = crate::preflight::NatBehaviorKind::Unknown;
        if !target_via_relay
            && !override_is_local
            && let Some(psock) = crate::preflight::bind_physical_or_any_v4_udp_socket(0)
        {
            let psock = Arc::new(psock);
            let nat_rep = crate::preflight::discover_stun_report_on_udp_socket_with_extra(
                &psock,
                None,
                Duration::from_millis(160),
            )
            .await;
            ctrl_nat_behavior = nat_rep.behavior;
            for mapped in nat_rep.mapped_addrs.into_iter().take(2) {
                let cand = format!("udp://{mapped}");
                if !extra_offer_cands.contains(&cand) {
                    extra_offer_cands.push(cand);
                }
            }
            ctrl_mig_punch_sock = Some(psock);
        }

        let ready = match self
            .negotiate_inband_migration_offer_with_token(
                target_kind,
                &extra_offer_cands,
                Some(punch_token),
            )
            .await
        {
            Ok(r) => r,
            Err(err) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.p2p",
                    &format!(
                        "inband_migration offer failed: from={prev_net_label} target_kind={target_kind:?} elapsed_ms={} err={err}",
                        mig_started.elapsed().as_millis()
                    ),
                );
                return Err(err);
            }
        };

        let mut dial_targets: Vec<String> = Vec::new();
        if let Some(ep) = endpoint_override.map(str::trim).filter(|s| !s.is_empty()) {
            dial_targets.push(ep.to_owned());
        }
        if !target_via_relay {
            let mut lan_first = Vec::new();
            let mut wan_rest = Vec::new();
            for addr in &ready.host_addrs {
                if dial_targets.iter().any(|d| d.eq_ignore_ascii_case(addr)) {
                    continue;
                }
                if crate::discovery::is_endpoint_on_local_lan(addr, false)
                    || crate::is_overlay_peer_desc(addr)
                {
                    lan_first.push(addr.clone());
                } else {
                    wan_rest.push(addr.clone());
                }
            }
            dial_targets.extend(lan_first);
            dial_targets.extend(wan_rest);
        }
        if dial_targets.is_empty() {
            let err = "no candidate endpoints available for in-band migration".to_owned();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "net.p2p",
                &format!(
                    "inband_migration aborted: from={prev_net_label} target_kind={target_kind:?} elapsed_ms={} err={err}",
                    mig_started.elapsed().as_millis()
                ),
            );
            return Err(err);
        }

        let verified_udp_store = Arc::new(crate::p2p::candidate::VerifiedUdpPathStore::new());
        if !target_via_relay
            && let Some(psock) = ctrl_mig_punch_sock
        {
            let udp_punch_targets: Vec<SocketAddr> = dial_targets
                .iter()
                .filter_map(|ep| ep.strip_prefix("udp://")?.parse::<SocketAddr>().ok())
                .filter(|sa| {
                    !sa.ip().is_loopback()
                        && !crate::ws::is_private_lan_ip(&sa.ip())
                        && !crate::is_overlay_ip(sa.ip())
                })
                .take(4)
                .collect();
            if !udp_punch_targets.is_empty() {
                let peer_nat = crate::preflight::NatBehaviorKind::from_wire_str(
                    &ready.ice.nat.nat_kind,
                );
                if let Some(vpath) = crate::p2p::puncher::punch_single_socket_verified_path(
                    Arc::clone(&psock),
                    crate::p2p::puncher::SingleSocketPunchParams {
                        primary_targets: &udp_punch_targets,
                        punch_token,
                        local_nat: ctrl_nat_behavior,
                        peer_nat,
                        peer_stride: ready.ice.nat.stride.unwrap_or(0),
                        route_class: kuku_proto::P2pRouteClassWire::PhysicalWan,
                        timeout: Duration::from_millis(220),
                    },
                )
                .await
                {
                    let punched_ep = format!("udp://{}", vpath.remote_addr);
                    if !dial_targets.iter().any(|d| d == &punched_ep) {
                        dial_targets.insert(0, punched_ep);
                    }
                    verified_udp_store.insert_path(vpath);
                } else {
                    for &target_sa in &udp_punch_targets {
                        let siblings: Vec<SocketAddr> = udp_punch_targets
                            .iter()
                            .copied()
                            .filter(|&sa| sa != target_sa)
                            .collect();
                        verified_udp_store.insert_path(
                            crate::p2p::candidate::VerifiedUdpPath::new(
                                Arc::clone(&psock),
                                target_sa,
                                Some(punch_token),
                                kuku_proto::P2pRouteClassWire::PhysicalWan,
                            )
                            .with_siblings_and_stride(
                                siblings,
                                ready.ice.nat.stride.filter(|&s| s != 0),
                            ),
                        );
                    }
                }
            }
        }

        let race_targets: Vec<String> = dial_targets.into_iter().take(6).collect();
        let target_count = race_targets.len();
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.p2p",
            &format!(
                "inband_migration start: from={prev_net_label} target_kind={target_kind:?} leg_id={} candidates={target_count} host_nat={}",
                ready.leg_id, ready.ice.nat.nat_kind
            ),
        );

        let mut dial_set = tokio::task::JoinSet::new();
        for ep in race_targets {
            let udp_store_opt = (!target_via_relay).then(|| Arc::clone(&verified_udp_store));
            let leg_id = ready.leg_id;
            let epoch = ready.epoch;
            let cipher = ready.selected_direct_cipher;
            dial_set.spawn(async move {
                crate::p2p::path_manager::dial_and_validate_client_migration_leg_with_udp_store(
                    &ep,
                    target_via_relay,
                    target_kind,
                    &tid,
                    leg_id,
                    epoch,
                    cipher,
                    Duration::from_millis(1600),
                    udp_store_opt,
                )
                .await
            });
        }
        let mut validated_opt = None;
        let mut last_err = String::from("no candidate succeeded");
        while let Some(res) = dial_set.join_next().await {
            match res {
                Ok(Ok(v)) => {
                    dial_set.abort_all();
                    validated_opt = Some(v);
                    break;
                }
                Ok(Err(e)) => {
                    last_err = e;
                }
                Err(join_err) => {
                    last_err = format!("migration dial task aborted: {join_err}");
                }
            }
        }
        let validated = match validated_opt {
            Some(v) => v,
            None => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.p2p",
                    &format!(
                        "inband_migration dial failed: from={prev_net_label} target_kind={target_kind:?} candidates={target_count} elapsed_ms={} err={last_err}",
                        mig_started.elapsed().as_millis()
                    ),
                );
                return Err(last_err);
            }
        };

        if enforce_rtt_improvement
            && prev_snap.transport_kind != TransportPathKind::DirectP2p
            && !target_via_relay
        {
            let prev_rtt = (self.live_rtt_ms() > 0).then_some(self.live_rtt_ms());
            if !crate::cloud::should_accept_silent_p2p_upgrade(
                prev_snap.transport_kind,
                prev_rtt,
                Some(validated.measured_rtt_ms),
            ) {
                let err = format!(
                    "rejected degraded P2P leg RTT ({}ms vs relay {:?}ms)",
                    validated.measured_rtt_ms, prev_rtt
                );
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.p2p",
                    &format!(
                        "inband_migration rejected: from={prev_net_label} elapsed_ms={} err={err}",
                        mig_started.elapsed().as_millis()
                    ),
                );
                return Err(err);
            }
        }

        let temp_peer = ConnectedPeer {
            addr: validated.peer_addr,
            local_ip: validated.local_ip,
            via_proxy: validated.via_proxy,
            peer_different_wan: AtomicBool::new(false),
            peer_same_wan: AtomicBool::new(validated.is_lan_endpoint),
        };
        let next_direct_net =
            temp_peer.classify_direct_network(validated.via_relay, validated.transport_kind);
        let net_label = match next_direct_net {
            Some(DirectNetwork::Lan) => "lan",
            Some(DirectNetwork::RoutedLan) => "routed_lan",
            Some(DirectNetwork::Overlay) => "overlay",
            Some(DirectNetwork::Wan) => "wan",
            Some(DirectNetwork::Other) => "other",
            None => "relay",
        };
        let winner_proto = if validated.shared_udp_transport.is_some()
            || validated.endpoint.starts_with("udp://")
        {
            "udp"
        } else if validated.via_relay {
            "relay"
        } else {
            "tcp"
        };
        let commit_plain = kuku_proto::PathCommitFrame::signed(
            &tid,
            validated.leg_id,
            prev_snap.leg_id,
            validated.epoch,
            0,
            net_label,
        )
        .encode_ext_packet()?;

        let (reader_done_tx, reader_done_rx) = oneshot::channel();
        self.reader_leg_switch_tx
            .send(ClientReaderLegSwitch {
                leg_id: validated.leg_id,
                reader: validated.reader,
                rx_buf: validated.rx_buf,
                rx_frag: validated.rx_frag,
                e2ee_rx: validated.client_rx,
                switched_tx: reader_done_tx,
            })
            .map_err(|_| "client reader task closed before cutover".to_owned())?;

        let (writer_done_tx, writer_done_rx) = oneshot::channel();
        self.high_tx
            .send(OutboundItem::SwitchLeg(Box::new(ClientWriterLegSwitch {
                writer: validated.writer,
                e2ee_tx: validated.client_tx,
                commit_plain,
                done_tx: writer_done_tx,
            })))
            .map_err(|_| "client writer task closed before cutover".to_owned())?;

        let prev_rtt_for_drain = self.live_rtt_ms();
        let drain_wait =
            crate::p2p::path_manager::compute_old_leg_commit_drain_timeout(prev_rtt_for_drain);

        let writer_res = match tokio::time::timeout(Duration::from_millis(2500), writer_done_rx)
            .await
            .map_err(|_| "client writer cutover timed out".to_owned())
            .and_then(|r| r.map_err(|_| "client writer cutover channel dropped".to_owned()))
            .and_then(|r| r)
        {
            Ok(()) => Ok(()),
            Err(err) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.p2p",
                    &format!(
                        "inband_migration cutover failed: from={prev_net_label} to={net_label} proto={winner_proto} elapsed_ms={} err={err}",
                        mig_started.elapsed().as_millis()
                    ),
                );
                Err(err)
            }
        };
        writer_res?;
        let _ = tokio::time::timeout(drain_wait + Duration::from_millis(600), reader_done_rx).await;

        self.media_lane_epoch_tx
            .send_modify(|v| *v = v.wrapping_add(1));
        self.set_all_stores_striped_tcp_mode(false);
        self.reset_per_leg_media_stats();
        if let Ok(mut g) = self.udp_fast_tx.write() {
            *g = None;
        }

        let shared_udp_for_media = validated.shared_udp_transport.clone();
        let next_snap = crate::p2p::path_manager::ActiveTransportSnapshot {
            leg_id: validated.leg_id,
            addr: validated.endpoint,
            peer_addr: validated.peer_addr,
            local_ip: validated.local_ip,
            via_relay: validated.via_relay,
            via_proxy: validated.via_proxy,
            is_lan_endpoint: validated.is_lan_endpoint,
            transport_kind: validated.transport_kind,
            direct_network: next_direct_net,
            effective_encryption_mode: validated.effective_encryption_mode,
        };
        self.live_rtt_ms
            .store(validated.measured_rtt_ms.clamp(1, 5000), Ordering::Relaxed);
        self.active_via_relay_flag
            .store(next_snap.via_relay, Ordering::Relaxed);
        if !next_snap.via_relay {
            self.e2e_relay_rtt_active.store(false, Ordering::Relaxed);
        }
        self.active_transport.update(next_snap.clone());
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.p2p",
            &format!(
                "inband_migration ok: from={prev_net_label} to={net_label} proto={winner_proto} leg_id={} rtt_ms={} elapsed_ms={} candidates={target_count}",
                next_snap.leg_id,
                validated.measured_rtt_ms,
                mig_started.elapsed().as_millis()
            ),
        );
        if !next_snap.via_relay {
            self.attach_migrated_direct_media_transports(
                &tid,
                &ready,
                &next_snap,
                shared_udp_for_media,
            );
        }
        if self.is_stream_subscribed() {
            let _ = self.request_keyframe();
        }
        Ok(next_snap)
    }

    fn attach_migrated_direct_media_transports(
        &self,
        tid: &[u8; 32],
        ready: &crate::p2p::path_manager::InbandMigrationReadyV2,
        snap: &crate::p2p::path_manager::ActiveTransportSnapshot,
        shared_udp_transport: Option<Arc<crate::udp_stream::SharedClientUdpTransport>>,
    ) {
        let Some(cli_arc) = self.weak_self.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let is_loopback = snap
            .peer_addr
            .is_some_and(|sa| sa.ip().to_canonical().is_loopback());
        let is_relay_or_proxied =
            snap.via_relay || snap.via_proxy || (!cfg!(test) && is_loopback);

        // 1. Re-establish `KRP-UDP` fast media endpoint (`WsStream::Udp` shared 4-tuple OR dedicated
        //    Direct UDP socket paired with the migrated Direct TCP leg).
        if let (Some(uport), Some(ukey_hex)) = (ready.udp_port, ready.udp_key_hex.as_deref())
            && let Some((ukey, _)) = crate::udp_fast::parse_udp_session_key(ukey_hex)
            && let Ok(ucipher) = crate::udp_fast::KrpUdpCipher::new_with_mode(
                &ukey,
                snap.effective_encryption_mode,
                is_relay_or_proxied,
            )
        {
            let mut shared_udp_fast_rx = None;
            let mut new_udp_ep: Option<Arc<UdpFastEndpoint>> = None;
            if let Some(su) = shared_udp_transport.as_ref() {
                shared_udp_fast_rx = su.take_fast_rx();
                let (rebind_tx, _) = watch::channel(0u64);
                new_udp_ep = Some(Arc::new(UdpFastEndpoint {
                    sock: RwLock::new(Arc::clone(&su.socket)),
                    cipher: Arc::new(ucipher),
                    peer_addr: RwLock::new(su.current_peer_addr()),
                    shared_udp: Some(Arc::clone(su)),
                    is_unconnected_mux: su.is_shared_mux,
                    is_shared_mux: su.is_shared_mux,
                    rebind_tx,
                    relay_meter: None,
                }));
            } else if let Some(peer_sock) = snap
                .peer_addr
                .map(|sa| SocketAddr::new(sa.ip(), uport))
                .or_else(|| crate::udp_fast::resolve_udp_endpoint_addr(&snap.addr, uport))
                && crate::preflight::execute_udp_preflight().allows_peer(peer_sock)
            {
                let needs_stun_punch = !snap.is_lan_endpoint && peer_sock.is_ipv4();
                let connect_sock = !peer_sock.is_ipv6() && !needs_stun_punch;
                if let Some((tok_udp, _)) =
                    bind_connected_client_udp_socket_with_mode(peer_sock, true, connect_sock)
                {
                    let (rebind_tx, _) = watch::channel(0u64);
                    new_udp_ep = Some(Arc::new(UdpFastEndpoint {
                        sock: RwLock::new(Arc::new(tok_udp)),
                        cipher: Arc::new(ucipher),
                        peer_addr: RwLock::new(peer_sock),
                        shared_udp: None,
                        is_unconnected_mux: !connect_sock,
                        is_shared_mux: false,
                        rebind_tx,
                        relay_meter: None,
                    }));
                }
            }

            if let Some(udp_ep) = new_udp_ep {
                if let Ok(mut g) = self.udp_fast_tx.write() {
                    *g = Some(Arc::clone(&udp_ep));
                }
                if shared_udp_transport.is_some() {
                    let cur_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
                    self.udp_activated_at_ms.store(cur_ms, Ordering::Relaxed);
                    self.udp_active.store(true, Ordering::Relaxed);
                }

                let ep_probe = Arc::clone(&udp_ep);
                let cli_probe = Arc::clone(&cli_arc);
                let mut dead_rx_probe = self.dead_tx.subscribe();
                let mut epoch_rx_probe = self.media_lane_epoch_tx.subscribe();
                let bound_epoch = *epoch_rx_probe.borrow();
                tokio::spawn(async move {
                    for fast_ms in [0u64, 90, 260] {
                        if fast_ms > 0 {
                            tokio::select! {
                                _ = dead_rx_probe.changed() => return,
                                _ = epoch_rx_probe.changed() => {
                                    if *epoch_rx_probe.borrow() != bound_epoch {
                                        return;
                                    }
                                }
                                _ = tokio::time::sleep(Duration::from_millis(fast_ms)) => {}
                            }
                        }
                        if !cli_probe.is_connected() || *epoch_rx_probe.borrow() != bound_epoch {
                            return;
                        }
                        let Some(sock_probe) = ep_probe.sock.read().ok().map(|g| Arc::clone(&g))
                        else {
                            return;
                        };
                        let now_us = cli_probe.session_started_at.elapsed().as_micros() as u64;
                        let rx_ok = cli_probe.udp_active.load(Ordering::Relaxed);
                        if let Ok(probe) = crate::udp_fast::seal_client_probe_with_rx_state(
                            &ep_probe.cipher,
                            now_us,
                            rx_ok,
                        ) {
                            let _ = ep_probe.send_dgram(&sock_probe, &probe).await;
                        }
                    }
                    let mut ticker = tokio::time::interval(Duration::from_millis(1000));
                    ticker.tick().await;
                    loop {
                        tokio::select! {
                            _ = dead_rx_probe.changed() => break,
                            _ = epoch_rx_probe.changed() => {
                                if *epoch_rx_probe.borrow() != bound_epoch {
                                    break;
                                }
                            }
                            _ = ticker.tick() => {
                                if !cli_probe.is_connected() {
                                    break;
                                }
                                let Some(sock_probe) =
                                    ep_probe.sock.read().ok().map(|g| Arc::clone(&g))
                                else {
                                    break;
                                };
                                let now_us =
                                    cli_probe.session_started_at.elapsed().as_micros() as u64;
                                let rx_ok = cli_probe.udp_active.load(Ordering::Relaxed);
                                if let Ok(probe) =
                                    crate::udp_fast::seal_client_probe_with_rx_state(
                                        &ep_probe.cipher,
                                        now_us,
                                        rx_ok,
                                    )
                                {
                                    let _ = ep_probe.send_dgram(&sock_probe, &probe).await;
                                }
                            }
                        }
                    }
                });

                let ep_rx = Arc::clone(&udp_ep);
                let cli_udp = Arc::clone(&cli_arc);
                let mut dead_rx_udp = self.dead_tx.subscribe();
                let mut epoch_rx_udp = self.media_lane_epoch_tx.subscribe();
                let mut rebind_rx_reader = udp_ep.rebind_tx.subscribe();
                let last_rx_udp = Arc::clone(&self.last_rx_ms);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 2048];
                    let mut reasm = crate::udp_fast::UdpVideoReassembler::default();
                    let mut rtt_filter = UdpRttMedianFilter::default();
                    let mut observed_reasm_epoch = cli_udp.frames.stream_epoch();
                    let mut last_pli_at = Instant::now() - Duration::from_secs(10);
                    let mut loss_pli_streak = 0u8;
                    let mut no_progress_streak = 0u32;
                    let mut first_no_progress_at: Option<Instant> = None;
                    let mut tlp_tick = tokio::time::interval(Duration::from_millis(14));
                    tlp_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    let mut cur_sock = match ep_rx.sock.read().ok() {
                        Some(g) => Arc::clone(&g),
                        None => return,
                    };
                    let mut handle_migrated_pkt =
                        |pkt: &mut [u8],
                         reasm: &mut crate::udp_fast::UdpVideoReassembler,
                         rtt_filter: &mut UdpRttMedianFilter,
                         observed_reasm_epoch: &mut u64,
                         cur_sock: &Arc<tokio::net::UdpSocket>| {
                            let Some((kind, plain, is_auth)) =
                                crate::udp_fast::open_host_datagram_in_place_with_auth(
                                    &ep_rx.cipher,
                                    pkt,
                                )
                            else {
                                return;
                            };
                            let cur_mono_ms =
                                cli_udp.session_started_at.elapsed().as_millis().max(1) as u64;
                            last_rx_udp.store(cur_mono_ms, Ordering::Relaxed);
                            let cur_net_ep =
                                crate::p2p::env::NetworkEnvManager::global().current_epoch();
                            if is_auth
                                && cli_udp.udp_circuit_breaker.is_udp_permitted(cur_net_ep)
                                && !cli_udp.udp_active.swap(true, Ordering::Relaxed)
                            {
                                cli_udp
                                    .udp_activated_at_ms
                                    .store(cur_mono_ms, Ordering::Relaxed);
                                let confirm_us =
                                    cli_udp.session_started_at.elapsed().as_micros() as u64;
                                if let Ok(confirm_pkt) =
                                    crate::udp_fast::seal_client_probe_with_rx_state(
                                        &ep_rx.cipher,
                                        confirm_us,
                                        true,
                                    )
                                {
                                    let _ = ep_rx.try_send_dgram(cur_sock, &confirm_pkt);
                                }
                            }
                            match kind {
                                crate::udp_fast::UDP_PKT_PROBE_ACK if plain.len() >= 8 => {
                                    if let Ok(raw8) = plain[..8].try_into() {
                                        let sent_us = u64::from_le_bytes(raw8);
                                        let cur_us =
                                            cli_udp.session_started_at.elapsed().as_micros() as u64;
                                        if cur_us >= sent_us {
                                            let rtt = rtt_filter.record_rtt_us(cur_us - sent_us);
                                            cli_udp.live_rtt_ms.store(rtt, Ordering::Relaxed);
                                        cli_udp.frames.set_live_rtt_ms(rtt);
                                        }
                                    }
                                }
                                crate::udp_fast::UDP_PKT_AUDIO_FRAME => {
                                    ingest_inbound_audio_packet(&cli_udp, plain);
                                }
                                crate::udp_fast::UDP_PKT_VIDEO_FRAG
                                | crate::udp_fast::UDP_PKT_VIDEO_RTX
                                | crate::udp_fast::UDP_PKT_VIDEO_FEC_PARITY => {
                                    let cur_epoch = cli_udp.frames.stream_epoch();
                                    if cur_epoch != *observed_reasm_epoch {
                                        *observed_reasm_epoch = cur_epoch;
                                        reasm.reset();
                                        no_progress_streak = 0;
                                        first_no_progress_at = None;
                                    }
                                    let outcome =
                                        reasm.push_datagram(kind, plain, Instant::now());
                                    let oldest_inflight_seq = reasm.oldest_inflight_seq();
                                    cli_udp
                                        .udp_reasm_inflight_count
                                        .store(reasm.inflight_count(), Ordering::Relaxed);
                                    cli_udp
                                        .udp_reasm_oldest_inflight_seq
                                        .store(oldest_inflight_seq, Ordering::Relaxed);
                                    cli_udp
                                        .frames
                                        .set_reasm_oldest_inflight_seq(oldest_inflight_seq);
                                    for (nack_seq, missing_idxs) in outcome.nack_requests {
                                        if let Ok(nack_pkt) =
                                            crate::udp_fast::seal_client_video_nack(
                                                &ep_rx.cipher,
                                                nack_seq,
                                                &missing_idxs,
                                            )
                                            && ep_rx.try_send_dgram(cur_sock, &nack_pkt).is_ok()
                                        {
                                            cli_udp
                                                .udp_nack_sent_count
                                                .fetch_add(1, Ordering::Relaxed);
                                        }
                                    }
                                    if outcome.fec_recovered || outcome.rtx_recovered {
                                        cli_udp
                                            .fec_recovered_count
                                            .fetch_add(1, Ordering::Relaxed);
                                        cli_udp
                                            .pending_ack_flags
                                            .fetch_or(VIDEO_ACK_FLAG_FEC_RECOVERED, Ordering::Relaxed);
                                    }
                                    let eff_rtt_ms = cli_udp.live_rtt_ms.load(Ordering::Relaxed);
                                    if outcome.loss_detected {
                                        cli_udp
                                            .udp_loss_events_count
                                            .fetch_add(1, Ordering::Relaxed);
                                        cli_udp
                                            .pending_ack_flags
                                            .fetch_or(VIDEO_ACK_FLAG_UDP_LOSS_HINT, Ordering::Relaxed);
                                        let min_pli_ms = udp_loss_pli_interval_ms_for_rtt(
                                            loss_pli_streak,
                                            eff_rtt_ms,
                                        );
                                        if last_pli_at.elapsed() >= Duration::from_millis(min_pli_ms) {
                                            last_pli_at = Instant::now();
                                            loss_pli_streak = loss_pli_streak.saturating_add(1);
                                            cli_udp
                                                .udp_loss_pli_count
                                                .fetch_add(1, Ordering::Relaxed);
                                            let _ = cli_udp.request_keyframe_with_loss_hint();
                                        }
                                    } else if last_pli_at.elapsed() >= Duration::from_secs(3) {
                                        loss_pli_streak = 0;
                                    }
                                    if let Some(full_pkt) = outcome.completed_frame {
                                        if ingest_inbound_video_packet(&cli_udp, &full_pkt, true) {
                                            no_progress_streak = 0;
                                            first_no_progress_at = None;
                                            if !outcome.loss_detected
                                                && last_pli_at.elapsed() >= Duration::from_secs(3)
                                            {
                                                loss_pli_streak = 0;
                                            }
                                            cli_udp
                                                .last_udp_video_rx_ms
                                                .store(cur_mono_ms, Ordering::Relaxed);
                                        } else {
                                            cli_udp
                                                .udp_no_progress_frames_count
                                                .fetch_add(1, Ordering::Relaxed);
                                            cli_udp
                                                .udp_orphan_pkts_count
                                                .fetch_add(1, Ordering::Relaxed);
                                            if VideoFrameHeader::decode_packet_with_hybrid(&full_pkt)
                                                .is_ok_and(|(hdr, _, _)| !hdr.keyframe)
                                            {
                                                let now = Instant::now();
                                                no_progress_streak =
                                                    no_progress_streak.saturating_add(1);
                                                let stall_since =
                                                    *first_no_progress_at.get_or_insert(now);
                                                if should_request_no_progress_pli_for_rtt(
                                                    no_progress_streak,
                                                    now.saturating_duration_since(stall_since),
                                                    eff_rtt_ms,
                                                    reasm.has_inflight(),
                                                ) {
                                                    let min_pli_ms =
                                                        udp_loss_pli_interval_ms_for_rtt(
                                                            loss_pli_streak,
                                                            eff_rtt_ms,
                                                        );
                                                    if last_pli_at.elapsed()
                                                        >= Duration::from_millis(min_pli_ms)
                                                    {
                                                        last_pli_at = now;
                                                        loss_pli_streak =
                                                            loss_pli_streak.saturating_add(1);
                                                        cli_udp
                                                            .udp_loss_pli_count
                                                            .fetch_add(1, Ordering::Relaxed);
                                                        let _ =
                                                            cli_udp.request_keyframe_with_loss_hint();
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                _ => {}
                            }
                        };

                    loop {
                        tokio::select! {
                            _ = dead_rx_udp.changed() => break,
                            _ = epoch_rx_udp.changed() => {
                                if *epoch_rx_udp.borrow() != bound_epoch {
                                    break;
                                }
                            }
                            changed = rebind_rx_reader.changed() => {
                                if changed.is_err() {
                                    break;
                                }
                                let _ = rebind_rx_reader.borrow_and_update();
                                if let Ok(g) = ep_rx.sock.read() {
                                    cur_sock = Arc::clone(&g);
                                }
                            }
                            _ = tlp_tick.tick(), if reasm.has_inflight() => {
                                let rtt = cli_udp.live_rtt_ms.load(Ordering::Relaxed);
                                for (nack_seq, missing_idxs) in
                                    reasm.poll_tail_loss_nacks(Instant::now(), rtt)
                                {
                                    if let Ok(nack_pkt) = crate::udp_fast::seal_client_video_nack(
                                        &ep_rx.cipher,
                                        nack_seq,
                                        &missing_idxs,
                                    ) {
                                        let _ = ep_rx.try_send_dgram(&cur_sock, &nack_pkt);
                                    }
                                }
                            }
                            shared_pkt = async {
                                match shared_udp_fast_rx.as_mut() {
                                    Some(rx) => rx.recv().await,
                                    None => std::future::pending().await,
                                }
                            }, if shared_udp_fast_rx.is_some() => {
                                let Some(mut first_pkt) = shared_pkt else {
                                    break;
                                };
                                handle_migrated_pkt(
                                    &mut first_pkt,
                                    &mut reasm,
                                    &mut rtt_filter,
                                    &mut observed_reasm_epoch,
                                    &cur_sock,
                                );
                            }
                            res = async {
                                if ep_rx.is_unconnected_mux {
                                    cur_sock
                                        .recv_from(&mut buf)
                                        .await
                                        .map(|(n, src)| (n, Some(src)))
                                } else {
                                    cur_sock.recv(&mut buf).await.map(|n| (n, None))
                                }
                            }, if shared_udp_fast_rx.is_none() => {
                                if let Ok((n, src)) = res
                                    && n > 0
                                {
                                    if let Some(peer_src) = src {
                                        let expected_peer = ep_rx.current_peer_addr();
                                        if !should_accept_unconnected_udp_peer(
                                            peer_src,
                                            expected_peer,
                                        ) && !should_accept_verified_probe_ack_peer(
                                            expected_peer,
                                            peer_src,
                                            true,
                                        ) {
                                            continue;
                                        }
                                    }
                                    handle_migrated_pkt(
                                        &mut buf[..n],
                                        &mut reasm,
                                        &mut rtt_filter,
                                        &mut observed_reasm_epoch,
                                        &cur_sock,
                                    );
                                }
                            }
                        }
                    }
                });
            }
        }

        // 2. Re-establish Direct TCP `/krp/__media` dual-lane (`KRP_HELLO_FLAG_DIRECT_MULTI_LANE`)
        //    whenever the migrated leg is Direct TCP (not `WsStream::Udp`).
        if shared_udp_transport.is_none()
            && (self.peer_welcome_flags & kuku_proto::KRP_HELLO_FLAG_DIRECT_MULTI_LANE) != 0
            && let Some(direct_sa) = snap.peer_addr
            && let Ok((cbind, expected_hbind, _, mut media_rx_cipher)) =
                crate::p2p::subtransport::derive_direct_tcp_media_lane_ciphers_for_leg(
                    tid,
                    snap.leg_id,
                )
        {
            let media_url = format!("ws://{direct_sa}/krp/__media");
            let cli_media = Arc::clone(&cli_arc);
            let mut dead_rx_media = self.dead_tx.subscribe();
            let mut epoch_rx_media = self.media_lane_epoch_tx.subscribe();
            let bound_epoch = *epoch_rx_media.borrow_and_update();
            let last_rx_media = Arc::clone(&self.last_rx_ms);
            let last_ctrl_media = Arc::clone(&self.last_pong_or_ctrl_rx_ms);
            tokio::spawn(async move {
                let Ok(Ok((m_stream, mut m_rx_buf, _))) = tokio::time::timeout(
                    Duration::from_secs(3),
                    client_ws_connect_with_caps(&media_url, "/krp/__media"),
                )
                .await
                else {
                    return;
                };
                if *epoch_rx_media.borrow() != bound_epoch {
                    return;
                }
                let (mut m_reader, mut m_writer) = tokio::io::split(m_stream);
                if write_ws_frame(&mut m_writer, 0x2, &cbind, true)
                    .await
                    .is_err()
                {
                    return;
                }
                let mut m_frag: Option<(u8, Vec<u8>)> = None;
                let mut m_chunk = vec![0u8; 65_536];
                let verified = tokio::time::timeout(Duration::from_secs(3), async {
                    loop {
                        while let Ok(Some(f)) =
                            try_pop_ws_frame_stateful(&mut m_rx_buf, &mut m_frag)
                        {
                            match f {
                                WsFrame::Binary(b) => {
                                    return crate::e2ee::constant_time_eq_34(&b, &expected_hbind);
                                }
                                WsFrame::Ping(p) => {
                                    if write_ws_frame(&mut m_writer, 0xA, &p, true)
                                        .await
                                        .is_err()
                                    {
                                        return false;
                                    }
                                }
                                WsFrame::Close(_) => return false,
                                _ => {}
                            }
                        }
                        let Ok(n) = m_reader.read(&mut m_chunk).await else {
                            return false;
                        };
                        if n == 0 {
                            return false;
                        }
                        m_rx_buf.extend_from_slice(&m_chunk[..n]);
                    }
                })
                .await
                .unwrap_or(false);
                if !verified || *epoch_rx_media.borrow() != bound_epoch {
                    return;
                }
                loop {
                    loop {
                        if *epoch_rx_media.borrow() != bound_epoch {
                            let _ = tokio::time::timeout(
                                Duration::from_millis(250),
                                write_ws_frame(&mut m_writer, 0x8, &[], true),
                            )
                            .await;
                            return;
                        }
                        let raw_f = match try_pop_ws_frame_stateful(&mut m_rx_buf, &mut m_frag) {
                            Ok(Some(f)) => f,
                            Ok(None) => break,
                            Err(_) => return,
                        };
                        let now_ms = cli_media.session_started_at.elapsed().as_millis() as u64;
                        last_rx_media.store(now_ms, Ordering::Relaxed);
                        match raw_f {
                            WsFrame::Close(_) => return,
                            WsFrame::Ping(p) => {
                                last_ctrl_media.store(now_ms, Ordering::Relaxed);
                                if write_ws_frame(&mut m_writer, 0xA, &p, true)
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                            WsFrame::Binary(mut sealed) => {
                                let Ok((inner_op, plain)) =
                                    media_rx_cipher.open_full_in_place(&mut sealed)
                                else {
                                    return;
                                };
                                last_ctrl_media.store(now_ms, Ordering::Relaxed);
                                if inner_op == crate::e2ee::E2EE_INNER_BINARY
                                    && plain.first() == Some(&OP_VIDEO_FRAME)
                                {
                                    cli_media.record_reliable_stream_video_frame();
                                    ingest_inbound_video_packet(&cli_media, plain, false);
                                }
                            }
                            _ => {}
                        }
                    }
                    tokio::select! {
                        biased;
                        _ = epoch_rx_media.changed() => {
                            if *epoch_rx_media.borrow() != bound_epoch {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(400),
                                    write_ws_frame(&mut m_writer, 0x8, &[], true),
                                )
                                .await;
                                break;
                            }
                        }
                        _ = dead_rx_media.changed() => {
                            if *dead_rx_media.borrow() {
                                let _ = tokio::time::timeout(
                                    Duration::from_millis(500),
                                    write_ws_frame(&mut m_writer, 0x8, &[], true),
                                )
                                .await;
                                break;
                            }
                        }
                        r = m_reader.read(&mut m_chunk) => {
                            match r {
                                Ok(n) if n > 0 => m_rx_buf.extend_from_slice(&m_chunk[..n]),
                                _ => break,
                            }
                        }
                    }
                }
            });
        }
    }

    /// Waits up to `timeout` for at least one decodable initial video frame (contiguous IDR-anchored
    /// H.264/HEVC GOP or decoded RGBA frame) to arrive in [`Self::frames`], periodically nudging PLI
    /// at an RTT-aware cadence (`>= 650ms` LAN, `850..1400ms` WAN) so NACK/RTX finishes recovering
    /// transient UDP packet loss before silent Direct-P2P cutover commits.
    pub async fn wait_for_initial_video_frame(&self, timeout: Duration) -> bool {
        if self.has_decodable_initial_stream_payload() {
            return true;
        }
        let mut seq_rx = self.frames.subscribe_seq();
        if self.has_decodable_initial_stream_payload() {
            return true;
        }
        let snap = self.active_transport.snapshot();
        let is_wan = snap.via_relay
            || (!snap.is_lan_endpoint
                && !self.direct_network().is_some_and(DirectNetwork::is_lan));
        let pli_interval_ms =
            silent_upgrade_initial_frame_pli_interval_ms(self.live_rtt_ms(), is_wan);
        let pli_interval = Duration::from_millis(pli_interval_ms);
        let mut last_pli_at = tokio::time::Instant::now();
        let now_mono_ms = self.session_started_at.elapsed().as_millis().max(1) as u64;
        let prev_kf_ms = self.last_keyframe_req_ms.load(Ordering::Relaxed);
        if prev_kf_ms == 0 || now_mono_ms.saturating_sub(prev_kf_ms) >= pli_interval_ms {
            let _ = self.request_keyframe();
        }
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.has_decodable_initial_stream_payload() {
                return true;
            }
            if !self.is_connected() {
                return false;
            }
            let now = tokio::time::Instant::now();
            if now >= deadline {
                break;
            }
            let next_pli_at = last_pli_at + pli_interval;
            let wait_until = deadline.min(next_pli_at);
            match tokio::time::timeout_at(wait_until, seq_rx.changed()).await {
                Ok(Ok(())) => {
                    if self.has_decodable_initial_stream_payload() {
                        return true;
                    }
                }
                Ok(Err(_)) => break,
                Err(_) => {
                    let now2 = tokio::time::Instant::now();
                    if now2 >= deadline {
                        break;
                    }
                    if now2 >= next_pli_at && !self.has_decodable_initial_stream_payload() {
                        last_pli_at = now2;
                        let _ = self.request_keyframe();
                    }
                }
            }
        }
        self.has_decodable_initial_stream_payload()
    }

    pub async fn send_key_combo(&self, target_id: &str, combo: &str) -> Result<String, String> {
        match self
            .call_rpc(
                KrpRpcRequest::SendKeyCombo {
                    target_id: target_id.to_owned(),
                    combo: combo.to_owned(),
                },
                5,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { detail, .. } => Ok(detail),
            other => Err(format!("unexpected SendKeyCombo reply: {other:?}")),
        }
    }

    pub async fn host_power_control(
        &self,
        target_id: &str,
        action: &str,
    ) -> Result<String, String> {
        match self
            .call_rpc(
                KrpRpcRequest::HostPowerControl {
                    target_id: target_id.to_owned(),
                    action: action.to_owned(),
                },
                6,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { detail, .. } => Ok(detail),
            other => Err(format!("unexpected HostPowerControl reply: {other:?}")),
        }
    }

    /// Sends a single encrypted `OP_AUDIO_UPLINK_FRAME` (`0x14`) mono microphone packet (`docs/29`).
    /// Always travels inside Full AEAD (`0x7F` WS or `b"KU"` `UDP_PKT_CTRL_INPUT`).
    pub fn send_mic_uplink_frame(&self, frame: &[u8]) -> Result<(), String> {
        if !self.is_connected() {
            return Err("remote peer disconnected".into());
        }
        if frame.first().copied() != Some(OP_AUDIO_UPLINK_FRAME) {
            return Err("invalid mic uplink opcode".into());
        }
        AudioUplinkHeader::decode(frame).map_err(|e| e.to_string())?;
        if frame.len() <= crate::udp_fast::MAX_UDP_VIDEO_CHUNK
            && self.try_send_udp_ctrl_now(frame)
        {
            return Ok(());
        }
        self.high_tx
            .send(OutboundItem::Binary(frame.to_vec()))
            .map_err(|_| "remote send channel closed".to_owned())
    }

    /// Requests enabling or disabling controller microphone uplink on the remote host (`docs/29` §3.2).
    /// Returns `(active, muted_by_host, reason)`.
    pub async fn set_mic_uplink(
        &self,
        target_id: &str,
        enabled: bool,
        sample_rate_hz: u32,
        channels: u8,
        mode: MicUplinkMode,
    ) -> Result<(bool, bool, Option<String>), String> {
        let reply = self
            .call_rpc(
                KrpRpcRequest::SetMicUplink {
                    target_id: target_id.to_owned(),
                    enabled,
                    sample_rate_hz,
                    channels,
                    mode,
                },
                5,
            )
            .await?;
        match reply {
            KrpRpcMessage::MicUplinkStateChanged {
                active,
                muted_by_host,
                reason,
                ..
            } => {
                if let Ok(mut g) = self.active_mic_uplink.lock() {
                    *g = if enabled && active {
                        Some(ActiveMicUplinkConfig {
                            target_id: target_id.to_owned(),
                            sample_rate_hz,
                            channels,
                            mode,
                        })
                    } else {
                        None
                    };
                }
                Ok((active, muted_by_host, reason))
            }
            KrpRpcMessage::ActionOk { .. } => {
                if let Ok(mut g) = self.active_mic_uplink.lock() {
                    *g = if enabled {
                        Some(ActiveMicUplinkConfig {
                            target_id: target_id.to_owned(),
                            sample_rate_hz,
                            channels,
                            mode,
                        })
                    } else {
                        None
                    };
                }
                Ok((enabled, false, None))
            }
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected SetMicUplink reply: {other:?}")),
        }
    }

    pub async fn set_cursor_capture(
        &self,
        target_id: &str,
        capture_cursor: bool,
    ) -> Result<(), String> {
        if let Ok(mut g) = self.active_cursor_capture.lock() {
            *g = Some((target_id.to_owned(), capture_cursor));
        }
        match self
            .call_rpc(
                KrpRpcRequest::SetCursorCapture {
                    target_id: target_id.to_owned(),
                    capture_cursor,
                },
                5,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            other => Err(format!("unexpected SetCursorCapture reply: {other:?}")),
        }
    }

    pub async fn set_host_cursor_hidden(
        &self,
        target_id: &str,
        hidden: bool,
    ) -> Result<String, String> {
        match self
            .call_rpc(
                KrpRpcRequest::SetHostCursorHidden {
                    target_id: target_id.to_owned(),
                    hidden,
                },
                5,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { detail, .. } => {
                if let Ok(mut g) = self.active_host_cursor_hidden.lock() {
                    *g = if hidden {
                        Some((target_id.to_owned(), true))
                    } else {
                        None
                    };
                }
                Ok(detail)
            }
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected SetHostCursorHidden reply: {other:?}")),
        }
    }

    /// Releases all held pointer buttons, modifiers, and touch slots locally and dispatches
    /// `KrpInputPacket::ReleaseAll` + `SendKeyCombo("release_all_modifiers")` to the host.
    pub async fn release_all_modifiers_and_inputs(&self, target_id: &str) -> Result<(), String> {
        if !self.is_connected() {
            return Ok(());
        }
        self.release_held_inputs_now();
        let _ = self.send_input_now(&KrpInputPacket::ReleaseAll);
        let _ = self.send_key_combo(target_id, "release_all_modifiers").await;
        Ok(())
    }

    pub async fn set_auto_clipboard(&self, enabled: bool) -> Result<(), String> {
        self.auto_clipboard_enabled.store(enabled, Ordering::Relaxed);
        match self
            .call_rpc(KrpRpcRequest::SetAutoClipboard { enabled }, 5)
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            other => Err(format!("unexpected SetAutoClipboard reply: {other:?}")),
        }
    }

    /// Requests the controlled host to export its redacted diagnostic logs (+ optional crash reports)
    /// as a bounded `.zip` archive (`#82`).
    pub async fn export_remote_diagnostic_logs(
        &self,
        include_crash_reports: bool,
    ) -> Result<crate::server::RemoteDiagLogsBundle, String> {
        let reply = match self
            .call_rpc(
                KrpRpcRequest::ExportDiagnosticLogs {
                    include_crash_reports,
                },
                20,
            )
            .await
        {
            Ok(msg) => msg,
            Err(err) => {
                let lower = err.to_ascii_lowercase();
                if lower.contains("bad_request") && lower.contains("unknown variant") {
                    return Err(
                        "remote_diag_export_unsupported: remote host version does not support remote diagnostic log export"
                            .to_owned(),
                    );
                }
                return Err(err);
            }
        };

        match reply {
            KrpRpcMessage::DiagnosticLogsBundle {
                file_name,
                zip_base64,
                size_bytes: _,
                entries_count,
                host_version,
                host_os,
                host_arch,
                total_lines,
                warn_error_count,
            } => {
                if zip_base64.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BASE64_LEN {
                    return Err(format!(
                        "diag_export_too_large: base64 payload exceeds {} chars",
                        kuku_proto::MAX_REMOTE_DIAG_ZIP_BASE64_LEN
                    ));
                }
                let zip_bytes = base64_decode(&zip_base64).ok_or_else(|| {
                    "diag_export_invalid_base64: failed to decode diagnostic zip payload".to_owned()
                })?;
                if zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
                    return Err(format!(
                        "diag_export_too_large: decoded archive exceeds {} bytes",
                        kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES
                    ));
                }
                if !zip_bytes.starts_with(b"PK\x03\x04") {
                    return Err(
                        "diag_export_invalid_zip: decoded archive does not start with PK\\x03\\x04"
                            .to_owned(),
                    );
                }
                let safe_name = kuku_proto::sanitize_remote_diag_zip_file_name(&file_name);
                Ok(crate::server::RemoteDiagLogsBundle {
                    file_name: safe_name,
                    zip_bytes,
                    entries_count,
                    host_version,
                    host_os,
                    host_arch,
                    total_lines,
                    warn_error_count,
                })
            }
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected ExportDiagnosticLogs reply: {other:?}")),
        }
    }

    pub async fn prompt_gamepad_driver_install(
        &self,
        controller_name: Option<String>,
    ) -> Result<KrpRpcMessage, String> {
        match self
            .call_rpc(
                KrpRpcRequest::PromptGamepadDriverInstall { controller_name },
                15,
            )
            .await?
        {
            msg @ KrpRpcMessage::GamepadDriverInstallPromptResult { .. } => Ok(msg),
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!(
                "unexpected PromptGamepadDriverInstall reply: {other:?}"
            )),
        }
    }

    pub async fn set_lock_on_disconnect(&self, enabled: bool) -> Result<(), String> {
        match self
            .call_rpc(KrpRpcRequest::SetLockOnDisconnect { enabled }, 5)
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => {
                if let Ok(mut g) = self.active_lock_on_disconnect.lock() {
                    *g = Some(enabled);
                }
                Ok(())
            }
            other => Err(format!("unexpected SetLockOnDisconnect reply: {other:?}")),
        }
    }

    pub fn send_text_commit(&self, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Ok(());
        }
        let encoded = KrpInputPacket::TextCommit(text.to_owned()).encode();
        self.high_tx
            .send(OutboundItem::Binary(encoded))
            .map_err(|_| "remote connection closed".to_owned())
    }

    pub async fn get_clipboard(&self, target_id: &str) -> Result<String, String> {
        match self
            .call_rpc(
                KrpRpcRequest::GetClipboard {
                    target_id: target_id.to_owned(),
                },
                5,
            )
            .await?
        {
            KrpRpcMessage::ClipboardData { text, .. } => Ok(text),
            other => Err(format!("unexpected GetClipboard reply: {other:?}")),
        }
    }

    pub async fn set_clipboard(&self, target_id: &str, text: &str) -> Result<(), String> {
        match self
            .call_rpc(
                KrpRpcRequest::SetClipboard {
                    target_id: target_id.to_owned(),
                    text: text.to_owned(),
                },
                5,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            other => Err(format!("unexpected SetClipboard reply: {other:?}")),
        }
    }

    pub async fn set_clipboard_image(
        &self,
        target_id: &str,
        image_png_base64: &str,
    ) -> Result<(), String> {
        let trimmed = image_png_base64.trim();
        if trimmed.is_empty() {
            return Err("EMPTY_CLIPBOARD_IMAGE".into());
        }
        if trimmed.len() > kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN {
            return Err(format!(
                "CLIPBOARD_IMAGE_TOO_LARGE: encoded clipboard image exceeds {} bytes",
                kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES
            ));
        }
        match self
            .call_rpc(
                KrpRpcRequest::SetClipboardImage {
                    target_id: target_id.to_owned(),
                    image_png_base64: trimmed.to_owned(),
                },
                12,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected SetClipboardImage reply: {other:?}")),
        }
    }

    pub async fn get_clipboard_bundle(&self, target_id: &str) -> Result<ClipboardBundle, String> {
        self.get_clipboard_bundle_ex(target_id, None).await
    }

    pub async fn get_clipboard_bundle_ex(
        &self,
        target_id: &str,
        include_files: Option<bool>,
    ) -> Result<ClipboardBundle, String> {
        match self
            .call_rpc(
                KrpRpcRequest::GetClipboardBundle {
                    target_id: target_id.to_owned(),
                    include_files,
                },
                10,
            )
            .await?
        {
            KrpRpcMessage::ClipboardData {
                text,
                files,
                kind,
                seq,
                updated_at_ms,
                age_ms,
                image_png_base64,
                ..
            } => {
                let valid_image_b64 = image_png_base64.as_ref().and_then(|s| {
                    let trimmed = s.trim();
                    (!trimmed.is_empty()
                        && trimmed.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN)
                        .then(|| trimmed.to_owned())
                });
                let has_image = valid_image_b64.is_some();
                let resolved_kind = kind
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| infer_clipboard_kind(&text, &files, has_image));
                Ok(ClipboardBundle {
                    kind: resolved_kind,
                    text,
                    files,
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: valid_image_b64,
                })
            }
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected GetClipboardBundle reply: {other:?}")),
        }
    }

    pub async fn stage_clipboard_files(
        &self,
        target_id: &str,
        remote_paths: Vec<String>,
    ) -> Result<String, String> {
        match self
            .call_rpc(
                KrpRpcRequest::StageClipboardFiles {
                    target_id: target_id.to_owned(),
                    remote_paths,
                },
                10,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { detail, .. } => Ok(detail),
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected StageClipboardFiles reply: {other:?}")),
        }
    }

    pub async fn resolve_drop_target(
        &self,
        target_id: &str,
        norm_x: u16,
        norm_y: u16,
    ) -> Result<kuku_proto::ResolvedDropTarget, String> {
        match self
            .call_rpc(
                KrpRpcRequest::ResolveDropTarget {
                    target_id: target_id.to_owned(),
                    norm_x,
                    norm_y,
                },
                4,
            )
            .await?
        {
            KrpRpcMessage::DropTargetResolved {
                target_kind,
                target_dir,
                display_label,
                prefer_clipboard_paste,
                ..
            } => Ok(kuku_proto::ResolvedDropTarget {
                target_kind,
                target_dir,
                display_label,
                prefer_clipboard_paste,
            }),
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected ResolveDropTarget reply: {other:?}")),
        }
    }

    pub async fn inspect_active_file_drag(
        &self,
        target_id: &str,
    ) -> Result<ActiveFileDragBundle, String> {
        match self
            .call_rpc(
                KrpRpcRequest::InspectActiveFileDrag {
                    target_id: target_id.to_owned(),
                },
                3,
            )
            .await?
        {
            KrpRpcMessage::ActiveFileDragData {
                active,
                files,
                seq,
                ..
            } => Ok(ActiveFileDragBundle { active, files, seq }),
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected InspectActiveFileDrag reply: {other:?}")),
        }
    }

    pub async fn set_blackout_keepawake(&self, target_id: &str, enabled: bool) -> Result<(), String> {
        match self
            .call_rpc(
                KrpRpcRequest::SetBlackoutKeepAwake {
                    target_id: target_id.to_owned(),
                    enabled,
                },
                5,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            other => Err(format!("unexpected SetBlackoutKeepAwake reply: {other:?}")),
        }
    }

    pub async fn capture_thumbnail(&self, target_id: &str, max_width: u32) -> Result<String, String> {
        let (_, _, png_base64) = self.capture_snapshot_png(target_id, max_width).await?;
        Ok(format!("data:image/png;base64,{png_base64}"))
    }

    /// Captures an on-demand PNG snapshot directly on the remote host (`120..=2560` px width) and
    /// returns `(snapshot_width, snapshot_height, png_base64)` without starting continuous 60fps streaming.
    pub async fn capture_snapshot_png(
        &self,
        target_id: &str,
        max_width: u32,
    ) -> Result<(u32, u32, String), String> {
        let snap = self
            .capture_snapshot_png_ex(target_id, max_width, None, false)
            .await?;
        Ok((snap.width, snap.height, snap.png_base64))
    }

    /// Extended on-demand snapshot capture supporting region-of-interest `crop`, `mcp_origin` permission
    /// enforcement, exact `(source_width, source_height)`, `frame_seq`, and 64-bit perceptual `dhash64`.
    pub async fn capture_snapshot_png_ex(
        &self,
        target_id: &str,
        max_width: u32,
        crop: Option<kuku_proto::CropRect>,
        mcp_origin: bool,
    ) -> Result<RemoteCapturedSnapshot, String> {
        self.capture_snapshot_png_ex_with_dhash(target_id, max_width, crop, mcp_origin, None)
            .await
    }

    /// Captures a snapshot PNG only when its perceptual `dhash64` differs from `known_dhash64`.
    /// When unchanged, `png_base64` is empty and `dhash64` equals `known_dhash64`.
    pub async fn capture_snapshot_png_if_changed(
        &self,
        target_id: &str,
        max_width: u32,
        known_dhash64: Option<u64>,
    ) -> Result<RemoteCapturedSnapshot, String> {
        self.capture_snapshot_png_ex_with_dhash(target_id, max_width, None, false, known_dhash64)
            .await
    }

    async fn capture_snapshot_png_ex_with_dhash(
        &self,
        target_id: &str,
        max_width: u32,
        crop: Option<kuku_proto::CropRect>,
        mcp_origin: bool,
        known_dhash64: Option<u64>,
    ) -> Result<RemoteCapturedSnapshot, String> {
        match self
            .call_rpc(
                KrpRpcRequest::CaptureThumbnail {
                    target_id: target_id.to_owned(),
                    max_width,
                    crop,
                    mcp_origin,
                    known_dhash64,
                },
                8,
            )
            .await?
        {
            KrpRpcMessage::ThumbnailFrame {
                width,
                height,
                png_base64,
                source_width,
                source_height,
                frame_seq,
                dhash64,
                ..
            } => {
                // Cure static-desktop `FRAME_STALE` deadlock: refreshing an on-demand snapshot via
                // `kuku_screen_capture` updates live arrival freshness even when a subscribed video
                // stream is idling at 0 KB/s on a motionless desktop!
                self.frames.record_arrival_now();
                Ok(RemoteCapturedSnapshot {
                    width,
                    height,
                    source_width: if source_width > 0 { source_width } else { width },
                    source_height: if source_height > 0 { source_height } else { height },
                    frame_seq,
                    dhash64,
                    png_base64,
                })
            }
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected CaptureThumbnail reply: {other:?}")),
        }
    }

    /// Queries the semantic accessibility / window UI tree (`kuku_ui_tree`, `docs/11` §10.1 & §14 `T4`).
    pub async fn inspect_ui_tree(
        &self,
        target_id: &str,
        max_depth: u8,
        max_nodes: u16,
        clickable_only: bool,
        mcp_origin: bool,
    ) -> Result<(String, u32, u32, Vec<kuku_proto::UiNodeSummary>, bool), String> {
        match self
            .call_rpc(
                KrpRpcRequest::InspectUiTree {
                    target_id: target_id.to_owned(),
                    max_depth,
                    max_nodes,
                    clickable_only,
                    mcp_origin,
                },
                8,
            )
            .await?
        {
            KrpRpcMessage::UiTreeSnapshot {
                root_window,
                monitor_width,
                monitor_height,
                nodes,
                truncated,
                ..
            } => Ok((root_window, monitor_width, monitor_height, nodes, truncated)),
            KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
            other => Err(format!("unexpected InspectUiTree reply: {other:?}")),
        }
    }

    /// Releases any pressed mouse buttons, modifier keys, and touch slots immediately (`docs/11` §8.4).
    ///
    /// Only emits synthetic button-up, modifier-up, or 10-slot multitouch-lift packets for input
    /// channels that actually had an active press on this session so routine state cleanups never
    /// inject `(0, 0)` touch lifts that snap a desktop host's physical mouse cursor!
    pub fn release_held_inputs_now(&self) {
        if self.has_active_mouse_buttons.swap(false, Ordering::AcqRel) {
            let _ = self.send_input_now(&KrpInputPacket::PointerMouse {
                relative: true,
                buttons: 0,
                x_or_dx: 0,
                y_or_dy: 0,
            });
        }
        if self.has_active_modifiers.swap(false, Ordering::AcqRel) {
            for modifier_usage in [0xE0u16, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6, 0xE7] {
                let _ = self.send_input_now(&KrpInputPacket::HidKey {
                    usb_hid_usage: modifier_usage,
                    pressed: false,
                    modifiers: 0,
                    lock_flags: 0,
                });
            }
        }
        if self.has_active_multitouch.swap(false, Ordering::AcqRel) {
            let mut release_slots = Vec::with_capacity(10);
            for slot in 0..10u32 {
                release_slots.push(TouchSlotCommand {
                    slot,
                    tracking_id: -1,
                    x: 0,
                    y: 0,
                    pressure: 0,
                });
            }
            let _ = self.send_input_now(&KrpInputPacket::Multitouch {
                normalized: true,
                slots: release_slots,
            });
        }
    }

    pub async fn list_files(
        &self,
        target_id: &str,
        path: Option<&str>,
    ) -> Result<RemoteFilesListing, String> {
        self.list_files_with_origin(target_id, path, false).await
    }

    pub async fn list_files_with_origin(
        &self,
        target_id: &str,
        path: Option<&str>,
        mcp_origin: bool,
    ) -> Result<RemoteFilesListing, String> {
        match self
            .call_rpc(
                KrpRpcRequest::ListFiles {
                    target_id: target_id.to_owned(),
                    path: path.map(str::to_owned),
                    mcp_origin,
                },
                15,
            )
            .await?
        {
            KrpRpcMessage::FilesList {
                target_id,
                current_path,
                parent_path,
                entries,
            } => Ok(RemoteFilesListing {
                target_id,
                current_path,
                parent_path,
                entries,
            }),
            other => Err(format!("unexpected ListFiles reply: {other:?}")),
        }
    }

    pub async fn create_dir(&self, target_id: &str, path: &str) -> Result<(), String> {
        self.create_dir_with_origin(target_id, path, false).await
    }

    pub async fn create_dir_with_origin(
        &self,
        target_id: &str,
        path: &str,
        mcp_origin: bool,
    ) -> Result<(), String> {
        match self
            .call_rpc(
                KrpRpcRequest::CreateDir {
                    target_id: target_id.to_owned(),
                    path: path.to_owned(),
                    mcp_origin,
                },
                15,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            other => Err(format!("unexpected CreateDir reply: {other:?}")),
        }
    }

    pub async fn delete_file(&self, target_id: &str, path: &str) -> Result<(), String> {
        self.delete_file_with_origin(target_id, path, false).await
    }

    pub async fn delete_file_with_origin(
        &self,
        target_id: &str,
        path: &str,
        mcp_origin: bool,
    ) -> Result<(), String> {
        match self
            .call_rpc(
                KrpRpcRequest::DeleteFile {
                    target_id: target_id.to_owned(),
                    path: path.to_owned(),
                    mcp_origin,
                },
                15,
            )
            .await?
        {
            KrpRpcMessage::ActionOk { .. } => Ok(()),
            other => Err(format!("unexpected DeleteFile reply: {other:?}")),
        }
    }

    pub async fn stat_file(
        &self,
        target_id: &str,
        path: &str,
    ) -> Result<Option<RemoteFileEntry>, String> {
        self.stat_file_with_origin(target_id, path, false).await
    }

    pub async fn stat_file_with_origin(
        &self,
        target_id: &str,
        path: &str,
        mcp_origin: bool,
    ) -> Result<Option<RemoteFileEntry>, String> {
        match self
            .call_rpc(
                KrpRpcRequest::StatFile {
                    target_id: target_id.to_owned(),
                    path: path.to_owned(),
                    mcp_origin,
                },
                15,
            )
            .await?
        {
            KrpRpcMessage::FileStat { entry, .. } => Ok(entry),
            other => Err(format!("unexpected StatFile reply: {other:?}")),
        }
    }

    /// Downloads a remote file in 256 KiB chunks to `local_dir/<remote_file_name>` and verifies SHA-256.
    pub async fn download_remote_file_to_dir(
        &self,
        target_id: &str,
        remote_path: &str,
        local_dir: &Path,
    ) -> Result<(String, u64), String> {
        self.download_remote_file_to_dir_with_origin(target_id, remote_path, local_dir, false)
            .await
    }

    pub async fn download_remote_file_to_dir_with_origin(
        &self,
        target_id: &str,
        remote_path: &str,
        local_dir: &Path,
        mcp_origin: bool,
    ) -> Result<(String, u64), String> {
        Box::pin(self.download_remote_file_unboxed(
            target_id,
            remote_path,
            DownloadDestination::Directory(local_dir),
            mcp_origin,
            None,
            None,
        ))
        .await
    }

    /// Downloads a remote file in 256 KiB chunks to `local_dir/<remote_file_name>`, invoking
    /// `on_progress(written_bytes, total_bytes)` on init, after each chunk, and at completion.
    pub async fn download_remote_file_to_dir_with_progress<F>(
        &self,
        target_id: &str,
        remote_path: &str,
        local_dir: &Path,
        mut on_progress: F,
    ) -> Result<(String, u64), String>
    where
        F: FnMut(u64, u64) + Send,
    {
        Box::pin(self.download_remote_file_unboxed(
            target_id,
            remote_path,
            DownloadDestination::Directory(local_dir),
            false,
            None,
            Some(&mut on_progress),
        ))
        .await
    }

    /// Downloads a remote file in 256 KiB chunks directly to an exact `local_file_path` (creating parent dirs) and verifies SHA-256.
    pub async fn download_remote_file_to_path(
        &self,
        target_id: &str,
        remote_path: &str,
        local_file_path: &Path,
    ) -> Result<(String, u64), String> {
        self.download_remote_file_to_path_with_origin(
            target_id,
            remote_path,
            local_file_path,
            false,
        )
        .await
    }

    pub async fn download_remote_file_to_path_with_origin(
        &self,
        target_id: &str,
        remote_path: &str,
        local_file_path: &Path,
        mcp_origin: bool,
    ) -> Result<(String, u64), String> {
        Box::pin(self.download_remote_file_unboxed(
            target_id,
            remote_path,
            DownloadDestination::TreeEntry { path: local_file_path, last: true },
            mcp_origin,
            None,
            None,
        ))
        .await
    }

    /// Downloads a remote file in 256 KiB chunks directly to `local_file_path`, invoking
    /// `on_progress(written_bytes, total_bytes)` after each chunk is written and at completion.
    pub async fn download_remote_file_to_path_with_progress<F>(
        &self,
        target_id: &str,
        remote_path: &str,
        local_file_path: &Path,
        mut on_progress: F,
    ) -> Result<(String, u64), String>
    where
        F: FnMut(u64, u64) + Send,
    {
        self.download_file_controlled(
            target_id,
            remote_path,
            DownloadDestination::TreeEntry { path: local_file_path, last: true },
            None,
            &mut on_progress,
        )
        .await
    }

    pub async fn download_file_controlled(
        &self,
        target_id: &str,
        remote_path: &str,
        destination: DownloadDestination<'_>,
        control: Option<&TransferControl>,
        on_progress: &mut (dyn FnMut(u64, u64) + Send),
    ) -> Result<(String, u64), String> {
        Box::pin(self.download_remote_file_unboxed(
            target_id,
            remote_path,
            destination,
            false,
            control,
            Some(on_progress),
        ))
        .await
    }

    async fn download_remote_file_unboxed(
        &self,
        target_id: &str,
        remote_path: &str,
        destination: DownloadDestination<'_>,
        mcp_origin: bool,
        control: Option<&TransferControl>,
        mut on_progress: Option<&mut (dyn FnMut(u64, u64) + Send)>,
    ) -> Result<(String, u64), String> {
        self.active_file_transfers.fetch_add(1, Ordering::Relaxed);
        let _xfer_guard = ActiveFileTransferGuard(&self.active_file_transfers);
        if let Some(control) = control {
            control.checkpoint().await?;
        }
        let (local_dir, override_local_name, last) = match destination {
            DownloadDestination::Directory(dir) => (dir, None, true),
            DownloadDestination::TreeEntry { path, last } => {
                let parent = path.parent().filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or_else(|| Path::new("."));
                (parent, path.file_name().and_then(|s| s.to_str()), last)
            }
        };
        let transfer_id = uuid::Uuid::new_v4().to_string();
        let init_resp = self
            .call_rpc(
                KrpRpcRequest::DownloadFileInit {
                    transfer_id: transfer_id.clone(),
                    target_id: target_id.to_owned(),
                    remote_path: remote_path.to_owned(),
                    mcp_origin,
                },
                60,
            )
            .await;

        let (file_name, total_bytes, expected_sha) = match init_resp {
            Ok(KrpRpcMessage::DownloadReady {
                file_name,
                total_bytes,
                sha256,
                ..
            }) => (file_name, total_bytes, sha256),
            other => {
                let _ = self.call_rpc(KrpRpcRequest::DownloadFileClose { transfer_id }, 5).await;
                return Err(format!("unexpected DownloadFileInit reply: {:?}", other?));
            }
        };

        const MAX_DOWNLOAD_BYTES: u64 = 16 * 1024 * 1024 * 1024;
        if total_bytes > MAX_DOWNLOAD_BYTES {
            let _ = self
                .call_rpc(KrpRpcRequest::DownloadFileClose { transfer_id }, 5)
                .await;
            return Err("remote file exceeds 16 GiB safety limit".into());
        }

        let chosen_name = override_local_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&file_name);
        let safe_name = Path::new(chosen_name)
            .file_name()
            .and_then(|s| s.to_str())
            .map(|s| {
                s.chars()
                    .map(|c| if c.is_control() || matches!(c, '/' | '\\' | ':' | '\0') { '_' } else { c })
                    .collect::<String>()
            })
            .map(|s| s.trim().trim_matches('.').to_owned())
            .filter(|s| !s.is_empty() && s != "." && s != "..")
            .unwrap_or_else(|| "download.bin".to_owned());
        if let Err(e) = fs::create_dir_all(local_dir) {
            let _ = self
                .call_rpc(KrpRpcRequest::DownloadFileClose { transfer_id }, 5)
                .await;
            return Err(format!("cannot create local directory: {e}"));
        }
        let final_dest = local_dir.join(&safe_name);
        let temp_dest = local_dir.join(format!(".{safe_name}.{transfer_id}.part"));

        if let Some(cb) = on_progress.as_deref_mut() {
            cb(0, total_bytes);
        }

        let res = async {
            if let Some(control) = control {
                control.checkpoint().await?;
            }
            let mut out = fs::File::create(&temp_dest)
                .map_err(|e| format!("unable to create local file {}: {e}", temp_dest.display()))?;
            let mut offset = 0u64;
            while offset < total_bytes {
                if let Some(control) = control {
                    control.checkpoint().await?;
                }
                let len = ((total_bytes - offset).min(APK_UPLOAD_CHUNK_BYTES as u64)) as u32;
                let msg = self
                    .call_rpc(
                        KrpRpcRequest::DownloadFileChunk {
                            transfer_id: transfer_id.clone(),
                            offset,
                            length: len,
                        },
                        30,
                    )
                    .await?;
                match msg {
                    KrpRpcMessage::DownloadChunk {
                        eof,
                        data_base64,
                        ..
                    } => {
                        let bytes = base64_decode(&data_base64)
                            .ok_or_else(|| "invalid base64 in download chunk".to_owned())?;
                        if !bytes.is_empty() {
                            out.write_all(&bytes)
                                .map_err(|e| format!("local write failed: {e}"))?;
                            offset = offset.saturating_add(bytes.len() as u64);
                            if let Some(cb) = on_progress.as_deref_mut() {
                                cb(offset, total_bytes);
                            }
                        }
                        if eof || bytes.is_empty() {
                            break;
                        }
                    }
                    other => return Err(format!("unexpected DownloadFileChunk reply: {other:?}")),
                }
            }
            drop(out);
            let actual_sha = hash_file(&temp_dest, control).await?;
            if actual_sha != expected_sha {
                return Err(format!(
                    "SHA-256 mismatch (expected {expected_sha}, got {actual_sha})"
                ));
            }
            if let Some(control) = control {
                if last {
                    control.begin_commit().await?;
                } else {
                    control.checkpoint().await?;
                }
            }
            fs::rename(&temp_dest, &final_dest)
                .map_err(|e| format!("unable to save {}: {e}", final_dest.display()))?;
            if let Some(cb) = on_progress.as_deref_mut() {
                cb(total_bytes, total_bytes);
            }
            Ok((final_dest.to_string_lossy().into_owned(), total_bytes))
        }
        .await;

        let local_cleanup = if res.is_err() {
            fs::remove_file(&temp_dest)
        } else {
            Ok(())
        };
        let close = self
            .call_rpc(KrpRpcRequest::DownloadFileClose { transfer_id }, 5)
            .await;
        if matches!(&res, Err(error) if error == crate::file_transfer::CANCELLED) {
            if let Err(e) = local_cleanup && e.kind() != std::io::ErrorKind::NotFound {
                return Err(format!("download_cleanup_failed: {e}"));
            }
            if self.is_connected() {
                close.map_err(|e| format!("download_cleanup_failed: {e}"))?;
            }
        }
        res
    }

    pub fn cached_terminals(&self) -> Vec<RemoteTerminalSummary> {
        self.terminals
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn subscribe_terminal_events(&self) -> watch::Receiver<u64> {
        self.term_notify.subscribe()
    }

    pub fn latest_input_ack(&self) -> Option<(u64, InputAckPacket)> {
        self.last_input_ack.read().ok().and_then(|g| *g)
    }

    pub async fn list_terminals(&self, target_id: &str) -> Result<Vec<RemoteTerminalSummary>, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::ListTerminals {
                    target_id: target_id.to_owned(),
                },
                10,
            )
            .await?;
        match resp {
            KrpRpcMessage::TerminalsSnapshot { sessions, .. } => {
                if let Ok(mut g) = self.terminals.write() {
                    *g = sessions.clone();
                }
                Ok(sessions)
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected list_terminals reply: {other:?}")),
        }
    }

    pub async fn check_terminal_environment(&self, target_id: &str) -> Result<KrpRpcMessage, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::CheckTerminalEnvironment {
                    target_id: target_id.to_owned(),
                },
                10,
            )
            .await?;
        match resp {
            env @ KrpRpcMessage::TerminalEnvironment { .. } => Ok(env),
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected check_terminal_environment reply: {other:?}")),
        }
    }

    pub async fn verify_terminal_access(
        &self,
        target_id: &str,
        credential: &str,
        unlock_desktop: bool,
    ) -> Result<(bool, u8, u8, String), String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::VerifyTerminalAccess {
                    target_id: target_id.to_owned(),
                    credential: credential.to_owned(),
                    unlock_desktop,
                },
                12,
            )
            .await?;
        match resp {
            KrpRpcMessage::TerminalAccessResult {
                verified,
                attempts_used,
                max_attempts,
                message,
                ..
            } => Ok((verified, attempts_used, max_attempts, message)),
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected verify_terminal_access reply: {other:?}")),
        }
    }

    pub async fn open_local_terminal_co_view(
        &self,
        target_id: &str,
        term_id: &str,
    ) -> Result<String, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::OpenLocalTerminalCoView {
                    target_id: target_id.to_owned(),
                    term_id: term_id.to_owned(),
                },
                12,
            )
            .await?;
        match resp {
            KrpRpcMessage::ActionOk { detail, .. } => Ok(detail),
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected open_local_terminal_co_view reply: {other:?}")),
        }
    }

    pub async fn create_virtual_display(
        &self,
        width: u32,
        height: u32,
        refresh_rate: u32,
        hi_dpi: bool,
        name: Option<String>,
    ) -> Result<Vec<RemoteTargetSummary>, String> {
        self.create_virtual_display_with_scale(width, height, refresh_rate, hi_dpi, name, None)
            .await
    }

    pub async fn create_virtual_display_with_scale(
        &self,
        width: u32,
        height: u32,
        refresh_rate: u32,
        hi_dpi: bool,
        name: Option<String>,
        scale_percent: Option<u32>,
    ) -> Result<Vec<RemoteTargetSummary>, String> {
        let now_ms = self.session_started_at.elapsed().as_millis() as u64;
        self.udp_drought_grace_until_ms
            .store(now_ms.saturating_add(50_000), Ordering::Relaxed);
        let resp = self
            .call_rpc(
                KrpRpcRequest::CreateVirtualDisplay {
                    width,
                    height,
                    refresh_rate,
                    hi_dpi,
                    name,
                    scale_percent,
                },
                45,
            )
            .await;
        let done_ms = self.session_started_at.elapsed().as_millis() as u64;
        self.udp_drought_grace_until_ms
            .store(done_ms.saturating_add(8_000), Ordering::Relaxed);
        let resp = resp?;
        match resp {
            KrpRpcMessage::TargetsSnapshot { targets } => {
                if let Ok(mut g) = self.targets.write() {
                    *g = targets.clone();
                }
                Ok(targets)
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected create_virtual_display reply: {other:?}")),
        }
    }

    pub async fn remove_virtual_display(
        &self,
        target_id: &str,
    ) -> Result<Vec<RemoteTargetSummary>, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::RemoveVirtualDisplay {
                    target_id: target_id.to_owned(),
                },
                12,
            )
            .await?;
        match resp {
            KrpRpcMessage::TargetsSnapshot { targets } => {
                if let Ok(mut g) = self.targets.write() {
                    *g = targets.clone();
                }
                Ok(targets)
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected remove_virtual_display reply: {other:?}")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open_terminal(
        &self,
        target_id: &str,
        custom_title: Option<String>,
        shell: Option<String>,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
        persistent: bool,
        mcp_origin: bool,
    ) -> Result<(RemoteTerminalSummary, u16, String, Vec<u8>), String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::OpenTerminal {
                    target_id: target_id.to_owned(),
                    custom_title,
                    shell,
                    cols,
                    rows,
                    cwd,
                    env: HashMap::new(),
                    persistent,
                    mcp_origin,
                },
                15,
            )
            .await?;
        match resp {
            KrpRpcMessage::TerminalAttached {
                summary,
                term_num,
                hydrate_mode,
                payload_base64,
                ..
            } => {
                let payload = base64_decode(&payload_base64).unwrap_or_default();
                let init_off = payload.len() as u64;
                if let Ok(mut g) = self.terminals.write() {
                    if let Some(existing) = g.iter_mut().find(|s| s.term_id == summary.term_id) {
                        *existing = summary.clone();
                    } else {
                        g.push(summary.clone());
                    }
                }
                if let Ok(mut att) = self.active_attached_terminals.lock() {
                    att.insert(
                        summary.term_id.clone(),
                        ActiveAttachedTerminal {
                            target_id: target_id.to_owned(),
                            term_id: summary.term_id.clone(),
                            term_num,
                            cols,
                            rows,
                            last_offset: init_off,
                        },
                    );
                }
                Ok((summary, term_num, hydrate_mode, payload))
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected open_terminal reply: {other:?}")),
        }
    }

    pub async fn attach_terminal(
        &self,
        target_id: &str,
        term_id: &str,
        cols: u16,
        rows: u16,
        known_offset: Option<u64>,
    ) -> Result<(RemoteTerminalSummary, u16, String, Vec<u8>), String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::AttachTerminal {
                    target_id: target_id.to_owned(),
                    term_id: term_id.to_owned(),
                    cols,
                    rows,
                    known_offset,
                },
                15,
            )
            .await?;
        match resp {
            KrpRpcMessage::TerminalAttached {
                summary,
                term_num,
                hydrate_mode,
                payload_base64,
                ..
            } => {
                let payload = base64_decode(&payload_base64).unwrap_or_default();
                let init_off = payload.len() as u64;
                if let Ok(mut g) = self.terminals.write() {
                    if let Some(existing) = g.iter_mut().find(|s| s.term_id == summary.term_id) {
                        *existing = summary.clone();
                    } else {
                        g.push(summary.clone());
                    }
                }
                if let Ok(mut att) = self.active_attached_terminals.lock() {
                    att.insert(
                        summary.term_id.clone(),
                        ActiveAttachedTerminal {
                            target_id: target_id.to_owned(),
                            term_id: summary.term_id.clone(),
                            term_num,
                            cols,
                            rows,
                            last_offset: init_off,
                        },
                    );
                }
                Ok((summary, term_num, hydrate_mode, payload))
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected attach_terminal reply: {other:?}")),
        }
    }

    pub async fn detach_terminal(
        &self,
        target_id: &str,
        term_id: &str,
    ) -> Result<Vec<RemoteTerminalSummary>, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::DetachTerminal {
                    target_id: target_id.to_owned(),
                    term_id: term_id.to_owned(),
                },
                10,
            )
            .await?;
        match resp {
            KrpRpcMessage::TerminalsSnapshot { sessions, .. } => {
                if let Ok(mut att) = self.active_attached_terminals.lock() {
                    att.remove(term_id);
                }
                if let Ok(mut g) = self.terminals.write() {
                    *g = sessions.clone();
                }
                Ok(sessions)
            }
            KrpRpcMessage::ActionOk { .. } => {
                if let Ok(mut att) = self.active_attached_terminals.lock() {
                    att.remove(term_id);
                }
                Ok(self.cached_terminals())
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected detach_terminal reply: {other:?}")),
        }
    }

    pub async fn rename_terminal(
        &self,
        target_id: &str,
        term_id: &str,
        custom_title: Option<String>,
    ) -> Result<Vec<RemoteTerminalSummary>, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::RenameTerminal {
                    target_id: target_id.to_owned(),
                    term_id: term_id.to_owned(),
                    custom_title,
                },
                10,
            )
            .await?;
        match resp {
            KrpRpcMessage::TerminalsSnapshot { sessions, .. } => {
                if let Ok(mut g) = self.terminals.write() {
                    *g = sessions.clone();
                }
                Ok(sessions)
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected rename_terminal reply: {other:?}")),
        }
    }

    pub async fn close_terminal(
        &self,
        target_id: &str,
        term_id: &str,
        force_kill: bool,
    ) -> Result<Vec<RemoteTerminalSummary>, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::CloseTerminal {
                    target_id: target_id.to_owned(),
                    term_id: term_id.to_owned(),
                    force_kill,
                },
                10,
            )
            .await?;
        match resp {
            KrpRpcMessage::TerminalsSnapshot { sessions, .. } => {
                if let Ok(mut att) = self.active_attached_terminals.lock() {
                    att.remove(term_id);
                }
                if let Ok(mut g) = self.terminals.write() {
                    *g = sessions.clone();
                }
                Ok(sessions)
            }
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected close_terminal reply: {other:?}")),
        }
    }

    pub fn send_terminal_input(&self, term_num: u16, data: &[u8]) -> Result<(), String> {
        if !self.is_connected() {
            return Err("disconnected".into());
        }
        let mut offset = 0usize;
        while offset < data.len() {
            let end = (offset + kuku_proto::MAX_TERM_DATA_CHUNK).min(data.len());
            let pkt = encode_term_data(term_num, 0, &data[offset..end]);
            self.high_tx
                .send(OutboundItem::Binary(pkt))
                .map_err(|_| "disconnected".to_owned())?;
            offset = end;
        }
        Ok(())
    }

    pub fn send_terminal_resize(
        &self,
        term_num: u16,
        cols: u16,
        rows: u16,
        pixel_width: u16,
        pixel_height: u16,
    ) -> Result<(), String> {
        if !self.is_connected() {
            return Err("disconnected".into());
        }
        let pkt = TermResizePacket {
            term_num,
            cols,
            rows,
            pixel_width,
            pixel_height,
        };
        self.high_tx
            .send(OutboundItem::Binary(pkt.encode().to_vec()))
            .map_err(|_| "disconnected".to_owned())
    }

    pub fn send_terminal_ack(
        &self,
        term_num: u16,
        consumed_offset: u64,
        window_bytes: u32,
    ) -> Result<(), String> {
        if !self.is_connected() {
            return Err("disconnected".into());
        }
        let pkt = TermAckPacket {
            term_num,
            consumed_offset,
            window_bytes,
        };
        self.high_tx
            .send(OutboundItem::Binary(pkt.encode().to_vec()))
            .map_err(|_| "disconnected".to_owned())
    }

    pub fn send_terminal_signal(&self, term_num: u16, signal: TermSignalCode) -> Result<(), String> {
        if !self.is_connected() {
            return Err("disconnected".into());
        }
        let pkt = TermSignalPacket { term_num, signal };
        self.high_tx
            .send(OutboundItem::Binary(pkt.encode().to_vec()))
            .map_err(|_| "disconnected".to_owned())
    }

    /// Drains queued PTY output for `term_num`, automatically emitting an `OP_TERM_ACK` (`256 KiB` window)
    /// when bytes are consumed so credit-based flow control stays smooth!
    #[allow(clippy::type_complexity)]
    pub fn drain_terminal_output(
        &self,
        term_num: u16,
    ) -> (Vec<u8>, Option<u64>, Option<(Option<i32>, String)>) {
        let mut combined = Vec::new();
        let mut latest_end_offset = None;
        if let Ok(mut map) = self.term_rx_buffers.lock()
            && let Some(q) = map.get_mut(&term_num) {
                while let Some((off, bytes)) = q.pop_front() {
                    latest_end_offset = Some(off.saturating_add(bytes.len() as u64));
                    combined.extend_from_slice(&bytes);
                }
            }
        if let Some(consumed) = latest_end_offset {
            let _ = self.send_terminal_ack(term_num, consumed, DEFAULT_TERM_WINDOW_BYTES);
        }
        let exit_info = self
            .term_exits
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&term_num));
        (combined, latest_end_offset, exit_info)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn exec_command(
        &self,
        target_id: &str,
        command: &str,
        shell: Option<String>,
        cwd: Option<String>,
        env: HashMap<String, String>,
        timeout_ms: Option<u64>,
        max_output_bytes: Option<u32>,
        mcp_origin: bool,
    ) -> Result<crate::pty::ExecCommandOutcome, String> {
        self.exec_command_ext(
            target_id,
            command,
            Vec::new(),
            None,
            shell,
            cwd,
            env,
            timeout_ms,
            max_output_bytes,
            mcp_origin,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn exec_command_ext(
        &self,
        target_id: &str,
        command: &str,
        args: Vec<String>,
        stdin: Option<String>,
        shell: Option<String>,
        cwd: Option<String>,
        env: HashMap<String, String>,
        timeout_ms: Option<u64>,
        max_output_bytes: Option<u32>,
        mcp_origin: bool,
    ) -> Result<crate::pty::ExecCommandOutcome, String> {
        let req_tag = uuid::Uuid::new_v4().simple().to_string();
        let wait_secs = (timeout_ms.unwrap_or(30_000) / 1000).saturating_add(8).clamp(10, 310);
        let resp = self
            .call_rpc(
                KrpRpcRequest::ExecCommand {
                    req_tag,
                    target_id: target_id.to_owned(),
                    command: command.to_owned(),
                    args,
                    stdin,
                    shell,
                    cwd,
                    env,
                    timeout_ms,
                    max_output_bytes,
                    mcp_origin,
                },
                wait_secs,
            )
            .await?;
        match resp {
            KrpRpcMessage::ExecCommandResult {
                exit_code,
                timed_out,
                stdout,
                stderr,
                truncated,
                duration_ms,
                ..
            } => Ok(crate::pty::ExecCommandOutcome {
                exit_code,
                timed_out,
                stdout,
                stderr,
                truncated,
                duration_ms,
            }),
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected exec_command reply: {other:?}")),
        }
    }

    fn alloc_next_tunnel_stream_id(&self) -> u32 {
        loop {
            let id = self.next_tunnel_stream_id.fetch_add(1, Ordering::Relaxed);
            if id != 0 {
                return id;
            }
        }
    }

    fn handle_inbound_tunnel_data(&self, stream_id: u32, raw: &[u8]) {
        if raw.is_empty() {
            return;
        }
        let mut overflow_entry = None;
        if let Ok(mut map) = self.tunnel_streams.lock()
            && let Some(entry) = map.get(&stream_id)
        {
            let accounted = raw.len().max(CLIENT_TUNNEL_FRAME_FLOOR_BYTES);
            let prev = entry
                .credit
                .inflight_rx
                .fetch_add(accounted, Ordering::AcqRel);
            if prev.saturating_add(accounted) > CLIENT_MAX_TUNNEL_INFLIGHT_RX_BYTES {
                overflow_entry = map.remove(&stream_id);
            } else {
                entry
                    .forward_state
                    .bytes_rx
                    .fetch_add(raw.len() as u64, Ordering::Relaxed);
                let _ = entry.in_tx.send(ClientTunnelInbound::Data(raw.to_vec()));
            }
        }
        if let Some(doomed) = overflow_entry {
            doomed.credit.mark_closed(false);
            let _ = doomed.in_tx.send(ClientTunnelInbound::Reset);
            let rst = TunnelClosePacket::reset(stream_id).encode().to_vec();
            let _ = self.tx.send(OutboundItem::Binary(rst));
        }
    }

    fn handle_inbound_tunnel_ack(&self, ack: TunnelAckPacket) {
        if ack.credit_bytes == 0 {
            return;
        }
        if let Ok(map) = self.tunnel_streams.lock()
            && let Some(entry) = map.get(&ack.stream_id)
        {
            let add = ack.credit_bytes as usize;
            let _ = crate::atomic_usize_update(
                &entry.credit.available,
                Ordering::AcqRel,
                Ordering::Acquire,
                |cur| Some(cur.saturating_add(add).min(CLIENT_MAX_TUNNEL_CREDIT_BYTES)),
            );
            entry.credit.notify.notify_one();
        }
    }

    fn handle_inbound_tunnel_close(&self, pkt: TunnelClosePacket) {
        if pkt.is_reset() {
            let removed = self
                .tunnel_streams
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&pkt.stream_id));
            if let Some(entry) = removed {
                entry.credit.mark_closed(true);
                let _ = entry.in_tx.send(ClientTunnelInbound::Reset);
            }
        } else if pkt.is_eof()
            && let Ok(map) = self.tunnel_streams.lock()
            && let Some(entry) = map.get(&pkt.stream_id)
        {
            let _ = entry.in_tx.send(ClientTunnelInbound::Eof);
        }
    }

    fn abort_all_tunnel_streams(&self) {
        let drained: Vec<ClientTunnelStreamEntry> = self
            .tunnel_streams
            .lock()
            .map(|mut map| map.drain().map(|(_, v)| v).collect())
            .unwrap_or_default();
        for entry in drained {
            entry.credit.mark_closed(true);
            let _ = entry.in_tx.send(ClientTunnelInbound::Reset);
        }
    }

    fn close_forward_state_streams(&self, state: &LocalForwardState) {
        let _ = state.cancel_tx.send(true);
        let sids: Vec<u32> = state
            .stream_ids
            .lock()
            .map(|mut v| std::mem::take(&mut *v))
            .unwrap_or_default();
        let send_rst = self.is_connected();
        for sid in sids {
            let removed = self
                .tunnel_streams
                .lock()
                .ok()
                .and_then(|mut map| map.remove(&sid));
            if let Some(entry) = removed {
                entry.credit.mark_closed(true);
                let _ = entry.in_tx.send(ClientTunnelInbound::Reset);
                if send_rst {
                    let rst = TunnelClosePacket::reset(sid).encode().to_vec();
                    let _ = self.tx.send(OutboundItem::Binary(rst));
                }
            }
        }
    }

    fn prune_closed_or_expired_local_forwards(&self, now_ms: u64) -> usize {
        let mut doomed = Vec::new();
        let remaining = if let Ok(mut map) = self.local_forwards.lock() {
            map.retain(|_, st| {
                let is_closed = *st.cancel_tx.borrow();
                let is_expired = st.expires_at_ms.is_some_and(|exp| exp <= now_ms);
                if is_closed || is_expired {
                    doomed.push(Arc::clone(st));
                    false
                } else {
                    true
                }
            });
            map.len()
        } else {
            0
        };
        for st in doomed {
            self.close_forward_state_streams(&st);
        }
        remaining
    }

    /// Binds a local TCP listener (`<bind_ip>:<local_port>`, default `127.0.0.1:0`) and multiplexes
    /// each accepted connection across this KRP E2EE session to `<remote_host>:<remote_port>`.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_local_port_forward(
        self: &Arc<Self>,
        target_id: &str,
        bind_ip: &str,
        local_port: u16,
        remote_host: &str,
        remote_port: u16,
        label: Option<String>,
        ttl_secs: Option<u64>,
    ) -> Result<LocalPortForwardInfo, String> {
        self.open_local_port_forward_with_origin(
            target_id,
            bind_ip,
            local_port,
            remote_host,
            remote_port,
            label,
            ttl_secs,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open_local_port_forward_with_origin(
        self: &Arc<Self>,
        target_id: &str,
        bind_ip: &str,
        local_port: u16,
        remote_host: &str,
        remote_port: u16,
        label: Option<String>,
        ttl_secs: Option<u64>,
        mcp_origin: bool,
    ) -> Result<LocalPortForwardInfo, String> {
        let origin = if mcp_origin {
            TunnelOrigin::Mcp
        } else {
            TunnelOrigin::Cli
        };
        self.open_local_port_forward_ext(
            target_id,
            bind_ip,
            local_port,
            remote_host,
            remote_port,
            label,
            ttl_secs,
            PortForwardMode::Tcp,
            origin,
            32,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn open_local_port_forward_ext(
        self: &Arc<Self>,
        target_id: &str,
        bind_ip: &str,
        local_port: u16,
        remote_host: &str,
        remote_port: u16,
        label: Option<String>,
        ttl_secs: Option<u64>,
        mode: PortForwardMode,
        origin: TunnelOrigin,
        max_streams: usize,
        on_state_change: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<LocalPortForwardInfo, String> {
        if !self.is_connected() {
            return Err("SESSION_LOST: remote peer disconnected".into());
        }
        if !self.is_e2ee() {
            return Err(
                "E2EE_REQUIRED: TCP port forwarding requires an end-to-end encrypted KRP session"
                    .into(),
            );
        }
        let clean_remote_host = match mode {
            PortForwardMode::Tcp => {
                let h = remote_host.trim();
                if h.is_empty() || remote_port == 0 {
                    return Err(
                        "INVALID_ARGUMENT: remote_host must be non-empty and remote_port must be in 1..=65535"
                            .into(),
                    );
                }
                h.to_owned()
            }
            PortForwardMode::Socks5 => {
                let h = remote_host.trim();
                if h.is_empty() {
                    "socks5-dynamic".to_owned()
                } else {
                    h.to_owned()
                }
            }
        };
        let eff_remote_port = match mode {
            PortForwardMode::Tcp => remote_port,
            PortForwardMode::Socks5 => 0,
        };
        let eff_max_streams = if max_streams == 0 {
            32
        } else {
            max_streams.min(MAX_CLIENT_TUNNEL_STREAMS)
        };
        let parsed_bind_ip = parse_loopback_forward_bind_ip(bind_ip)?;
        let now_check_ms = crate::cloud::now_epoch_ms();
        if self.prune_closed_or_expired_local_forwards(now_check_ms) >= MAX_LOCAL_PORT_FORWARDS {
            return Err(format!(
                "SESSION_LIMIT: maximum concurrent local port forwards ({MAX_LOCAL_PORT_FORWARDS}) reached"
            ));
        }
        let eff_target_id = {
            let trimmed = target_id.trim();
            if !trimmed.is_empty() {
                trimmed.to_owned()
            } else {
                self.cached_targets()
                    .into_iter()
                    .next()
                    .map(|t| t.id)
                    .unwrap_or_else(|| "primary".to_owned())
            }
        };

        let bind_sock = std::net::SocketAddr::new(parsed_bind_ip, local_port);
        let listener = bind_loopback_tcp_listener(bind_sock)?;
        let bound_addr = listener
            .local_addr()
            .map_err(|e| format!("IO_ERROR: local_addr failed: {e}"))?;
        let actual_port = bound_addr.port();
        let tunnel_id = format!("fwd-{}", &uuid::Uuid::new_v4().simple().to_string()[..10]);
        let created_at_ms = crate::cloud::now_epoch_ms();
        let clean_ttl = ttl_secs.filter(|&s| s > 0);
        let expires_at_ms = clean_ttl.map(|s| created_at_ms.saturating_add(s.saturating_mul(1000)));
        let (cancel_tx, mut cancel_rx) = watch::channel(false);

        let state = Arc::new(LocalForwardState {
            tunnel_id: tunnel_id.clone(),
            host_id: self.host_id.clone(),
            target_id: eff_target_id,
            local_addr: bound_addr.to_string(),
            local_port: actual_port,
            remote_host: clean_remote_host,
            remote_port: eff_remote_port,
            label: label.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()),
            mode,
            origin,
            max_streams: eff_max_streams,
            created_at_ms,
            expires_at_ms,
            active_streams: AtomicUsize::new(0),
            total_connections: AtomicU64::new(0),
            bytes_tx: AtomicU64::new(0),
            bytes_rx: AtomicU64::new(0),
            last_error: Mutex::new(None),
            on_state_change,
            cancel_tx,
            stream_ids: Mutex::new(Vec::new()),
        });

        let info = state.snapshot();
        {
            let mut doomed = Vec::new();
            if let Ok(mut map) = self.local_forwards.lock() {
                map.retain(|_, st| {
                    let dead = *st.cancel_tx.borrow()
                        || st.expires_at_ms.is_some_and(|exp| exp <= created_at_ms);
                    if dead {
                        doomed.push(Arc::clone(st));
                        false
                    } else {
                        true
                    }
                });
                if map.len() >= MAX_LOCAL_PORT_FORWARDS {
                    drop(map);
                    for st in doomed {
                        self.close_forward_state_streams(&st);
                    }
                    return Err(format!(
                        "SESSION_LIMIT: maximum concurrent local port forwards ({MAX_LOCAL_PORT_FORWARDS}) reached"
                    ));
                }
                map.insert(tunnel_id.clone(), Arc::clone(&state));
            }
            for st in doomed {
                self.close_forward_state_streams(&st);
            }
        }

        let weak_cli = Arc::downgrade(self);
        let mut dead_rx = self.dead_tx.subscribe();
        let ttl_deadline = clean_ttl.map(|s| tokio::time::Instant::now() + Duration::from_secs(s));
        let state_loop = Arc::clone(&state);

        tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    biased;
                    _ = dead_rx.changed() => {
                        if *dead_rx.borrow() {
                            break;
                        }
                        None
                    }
                    _ = cancel_rx.changed() => {
                        if *cancel_rx.borrow() {
                            break;
                        }
                        None
                    }
                    _ = async {
                        match ttl_deadline {
                            Some(dl) => tokio::time::sleep_until(dl).await,
                            None => std::future::pending().await,
                        }
                    }, if ttl_deadline.is_some() => {
                        break;
                    }
                    acc = listener.accept() => match acc {
                        Ok((sock, _)) => Some(sock),
                        Err(_) => break,
                    }
                };

                let Some(local_tcp) = accepted else {
                    continue;
                };
                let Some(cli) = weak_cli.upgrade() else {
                    break;
                };
                if !cli.is_connected() {
                    break;
                }
                if state_loop.active_streams.load(Ordering::Acquire) >= state_loop.max_streams
                    || cli
                        .tunnel_streams
                        .lock()
                        .map(|m| m.len() >= MAX_CLIENT_TUNNEL_STREAMS)
                        .unwrap_or(true)
                {
                    drop(local_tcp);
                    continue;
                }
                let _ = local_tcp.set_nodelay(true);
                let stream_id = cli.alloc_next_tunnel_stream_id();
                let st_conn = Arc::clone(&state_loop);
                tokio::spawn(async move {
                    match st_conn.mode {
                        PortForwardMode::Tcp => {
                            bridge_client_tunnel_stream(cli, st_conn, stream_id, local_tcp).await;
                        }
                        PortForwardMode::Socks5 => {
                            bridge_client_socks5_stream(cli, st_conn, stream_id, local_tcp).await;
                        }
                    }
                });
            }

            let _ = state_loop.cancel_tx.send(true);
            if let Some(cli) = weak_cli.upgrade() {
                if let Ok(mut map) = cli.local_forwards.lock() {
                    map.remove(&state_loop.tunnel_id);
                }
                cli.close_forward_state_streams(&state_loop);
            }
            state_loop.emit_state_change();
        });

        Ok(info)
    }

    /// Probes TCP reachability from the connected remote host to `<remote_host>:<remote_port>`
    /// without allocating a local listener or multiplexed tunnel stream.
    pub async fn probe_tcp_tunnel(
        &self,
        target_id: &str,
        remote_host: &str,
        remote_port: u16,
    ) -> Result<TcpTunnelProbeOutcome, String> {
        if !self.is_connected() {
            return Err("SESSION_LOST: remote peer disconnected".into());
        }
        if !self.is_e2ee() {
            return Err(
                "E2EE_REQUIRED: TCP port mapping requires an end-to-end encrypted KRP session"
                    .into(),
            );
        }
        let eff_target_id = {
            let trimmed = target_id.trim();
            if !trimmed.is_empty() {
                trimmed.to_owned()
            } else {
                self.cached_targets()
                    .into_iter()
                    .next()
                    .map(|t| t.id)
                    .unwrap_or_else(|| "primary".to_owned())
            }
        };
        let resp = self
            .call_rpc(
                KrpRpcRequest::ProbeTcpTunnel {
                    target_id: eff_target_id,
                    remote_host: remote_host.trim().to_owned(),
                    remote_port,
                },
                10,
            )
            .await?;
        match resp {
            KrpRpcMessage::TcpTunnelProbeResult {
                reachable,
                resolved_addr,
                latency_ms,
                error_code,
                error_message,
            } => Ok(TcpTunnelProbeOutcome {
                reachable,
                resolved_addr,
                latency_ms,
                error_code,
                error_message,
            }),
            other => Err(format!("unexpected probe reply: {other:?}")),
        }
    }

    /// Lists all active local TCP port-forward listeners bound to this `KrpRemoteClient`.
    pub fn list_local_port_forwards(&self) -> Vec<LocalPortForwardInfo> {
        let mut out: Vec<LocalPortForwardInfo> = self
            .local_forwards
            .lock()
            .map(|map| map.values().map(|s| s.snapshot()).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.tunnel_id.cmp(&b.tunnel_id))
        });
        out
    }

    /// Closes a specific local TCP port-forward listener (or all listeners when `tunnel_id` is `None`).
    /// Returns the number of closed listeners.
    pub fn close_local_port_forward(&self, tunnel_id: Option<&str>) -> usize {
        let removed: Vec<Arc<LocalForwardState>> = match tunnel_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(id) => self
                .local_forwards
                .lock()
                .ok()
                .and_then(|mut map| map.remove(id))
                .into_iter()
                .collect(),
            None => self
                .local_forwards
                .lock()
                .map(|mut map| map.drain().map(|(_, v)| v).collect())
                .unwrap_or_default(),
        };
        let count = removed.len();
        for st in removed {
            self.close_forward_state_streams(&st);
        }
        count
    }

    pub async fn get_system_telemetry(&self, target_id: &str) -> Result<RemoteSystemTelemetry, String> {
        let resp = self
            .call_rpc(
                KrpRpcRequest::GetSystemTelemetry {
                    target_id: target_id.to_owned(),
                },
                10,
            )
            .await?;
        match resp {
            KrpRpcMessage::SystemTelemetry { telemetry, .. } => Ok(telemetry),
            KrpRpcMessage::Error { message, .. } => Err(message),
            other => Err(format!("unexpected telemetry reply: {other:?}")),
        }
    }

    /// Forwards an OAuth browser callback request (`http://localhost:<port>/callback?...`) across the E2EE KRP tunnel
    /// into the remote host's `127.0.0.1:<port>` listener and returns the HTTP response bytes (`docs/11` §6.4.1).
    pub async fn forward_oauth_callback_once(
        &self,
        target_id: &str,
        remote_loopback_port: u16,
        http_request_bytes: &[u8],
    ) -> Result<Vec<u8>, String> {
        let tunnel_id = format!("tun-{}", &uuid::Uuid::new_v4().simple().to_string()[..12]);
        let open_resp = self
            .call_rpc(
                KrpRpcRequest::OpenLoopbackTunnel {
                    tunnel_id: tunnel_id.clone(),
                    target_id: target_id.to_owned(),
                    remote_loopback_port,
                    ttl_secs: Some(30),
                    mcp_origin: false,
                },
                8,
            )
            .await?;
        if let KrpRpcMessage::Error { message, .. } = open_resp {
            return Err(message);
        }
        let _ = self
            .call_rpc(
                KrpRpcRequest::LoopbackTunnelWrite {
                    tunnel_id: tunnel_id.clone(),
                    data_base64: base64_encode(http_request_bytes),
                    eof: true,
                },
                8,
            )
            .await?;
        let deadline = tokio::time::Instant::now() + Duration::from_millis(1200);
        while tokio::time::Instant::now() < deadline {
            if let Ok(g) = self.loopback_tunnel_rx.lock()
                && let Some(buf) = g.get(&tunnel_id)
                    && !buf.is_empty() {
                        break;
                    }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let resp_bytes = self
            .loopback_tunnel_rx
            .lock()
            .ok()
            .and_then(|mut g| g.remove(&tunnel_id))
            .unwrap_or_else(|| {
                b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 32\r\n\r\nKuKu Remote OAuth callback sent.".to_vec()
            });
        let _ = self
            .call_rpc(
                KrpRpcRequest::CloseLoopbackTunnel {
                    tunnel_id,
                },
                4,
            )
            .await;
        Ok(resp_bytes)
    }
}

fn parse_loopback_forward_bind_ip(bind_ip: &str) -> Result<std::net::IpAddr, String> {
    const ERR_MSG: &str =
        "INVALID_ARGUMENT: local port forward bind_ip must be a loopback address (127.0.0.1 or ::1)";
    let trimmed = bind_ip.trim();
    let stripped = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed)
        .trim();
    if stripped.contains('[') || stripped.contains(']') {
        return Err(ERR_MSG.to_owned());
    }
    let raw_ip = if stripped.is_empty() || stripped.eq_ignore_ascii_case("localhost") {
        std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
    } else {
        stripped
            .parse::<std::net::IpAddr>()
            .map_err(|_| ERR_MSG.to_owned())?
    };
    let canonical = if let std::net::IpAddr::V6(v6) = raw_ip
        && let Some(v4) = v6.to_ipv4_mapped()
    {
        std::net::IpAddr::V4(v4)
    } else {
        raw_ip
    };
    if !canonical.is_loopback() {
        return Err(ERR_MSG.to_owned());
    }
    Ok(canonical)
}

fn bind_loopback_tcp_listener(
    addr: std::net::SocketAddr,
) -> Result<tokio::net::TcpListener, String> {
    let domain = socket2::Domain::for_address(addr);
    let sock = socket2::Socket::new(domain, socket2::Type::STREAM, Some(socket2::Protocol::TCP))
        .map_err(|e| format!("IO_ERROR: failed to create TCP socket for {addr}: {e}"))?;
    #[cfg(unix)]
    {
        let _ = sock.set_reuse_address(true);
    }
    let sock_addr = socket2::SockAddr::from(addr);
    sock.bind(&sock_addr).map_err(|e| match e.kind() {
        std::io::ErrorKind::AddrInUse => format!(
            "LOCAL_PORT_OCCUPIED: local port {} is already in use ({e})",
            addr.port()
        ),
        std::io::ErrorKind::PermissionDenied => format!(
            "LOCAL_PORT_PRIVILEGED: permission denied binding local port {} ({e})",
            addr.port()
        ),
        _ => format!("IO_ERROR: failed to bind local TCP forward listener {addr}: {e}"),
    })?;
    sock.listen(128).map_err(|e| {
        format!("IO_ERROR: failed to listen on local TCP forward listener {addr}: {e}")
    })?;
    sock.set_nonblocking(true)
        .map_err(|e| format!("IO_ERROR: set_nonblocking failed for {addr}: {e}"))?;
    let std_listener: std::net::TcpListener = sock.into();
    tokio::net::TcpListener::from_std(std_listener)
        .map_err(|e| format!("IO_ERROR: tokio TcpListener::from_std failed for {addr}: {e}"))
}

fn parse_port_forward_error(err: &str) -> (String, String) {
    let trimmed = err.trim();
    if let Some((prefix, _)) = trimmed.split_once(':') {
        let code = prefix.trim();
        if !code.is_empty()
            && code
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        {
            return (code.to_owned(), trimmed.to_owned());
        }
    }
    let lower = trimmed.to_ascii_lowercase();
    let code = if lower.contains("timed out") {
        "TUNNEL_CONNECT_TIMEOUT"
    } else if lower.contains("connection refused") {
        "TARGET_CONNECT_REFUSED"
    } else if lower.contains("disconnected") || lower.contains("closed") {
        "SESSION_LOST"
    } else {
        "TUNNEL_CONNECT_FAILED"
    };
    (code.to_owned(), trimmed.to_owned())
}

fn socks5_reply_code_for_tunnel_error(code: &str, message: &str) -> u8 {
    match code {
        "HOST_GUEST_BLOCKED" | "HOST_POLICY_DISABLED" | "HOST_SCREEN_LOCKED" => 0x02,
        c if c.starts_with("PERM_") || c.starts_with("SCOPE_DENIED") => 0x02,
        "TARGET_CONNECT_REFUSED" => 0x05,
        "TUNNEL_RESOLVE_FAILED" | "TUNNEL_CONNECT_TIMEOUT" => 0x04,
        "TUNNEL_CONNECT_FAILED"
            if message
                .to_ascii_lowercase()
                .contains("connection refused") =>
        {
            0x05
        }
        _ => 0x01,
    }
}

struct ClientStreamCleanupGuard {
    cli: Arc<KrpRemoteClient>,
    state: Arc<LocalForwardState>,
    stream_id: u32,
}

impl Drop for ClientStreamCleanupGuard {
    fn drop(&mut self) {
        self.state.active_streams.fetch_sub(1, Ordering::AcqRel);
        if let Ok(mut map) = self.cli.tunnel_streams.lock() {
            map.remove(&self.stream_id);
        }
        if let Ok(mut ids) = self.state.stream_ids.lock() {
            ids.retain(|&id| id != self.stream_id);
        }
        self.state.emit_state_change();
    }
}

struct ReservedClientTunnelSlot {
    in_rx: mpsc::UnboundedReceiver<ClientTunnelInbound>,
    credit: Arc<ClientTunnelCredit>,
    abort_rx_seed: watch::Receiver<bool>,
    _cleanup: ClientStreamCleanupGuard,
}

fn reserve_client_tunnel_slot(
    cli: &Arc<KrpRemoteClient>,
    state: &Arc<LocalForwardState>,
    stream_id: u32,
) -> Option<ReservedClientTunnelSlot> {
    if *state.cancel_tx.borrow() || !cli.is_connected() {
        return None;
    }
    let mut cur = state.active_streams.load(Ordering::Acquire);
    loop {
        if cur >= state.max_streams {
            return None;
        }
        match state.active_streams.compare_exchange_weak(
            cur,
            cur + 1,
            Ordering::AcqRel,
            Ordering::Acquire,
        ) {
            Ok(_) => break,
            Err(observed) => cur = observed,
        }
    }

    let (in_tx, in_rx) = mpsc::unbounded_channel::<ClientTunnelInbound>();
    let (abort_tx, abort_rx_seed) = watch::channel(false);
    let credit = Arc::new(ClientTunnelCredit {
        available: AtomicUsize::new(DEFAULT_TUNNEL_WINDOW_BYTES as usize),
        inflight_rx: AtomicUsize::new(0),
        closed: AtomicBool::new(false),
        peer_reset: AtomicBool::new(false),
        abort_tx,
        notify: tokio::sync::Notify::new(),
    });

    {
        let Ok(mut map) = cli.tunnel_streams.lock() else {
            state.active_streams.fetch_sub(1, Ordering::AcqRel);
            return None;
        };
        if map.len() >= MAX_CLIENT_TUNNEL_STREAMS {
            state.active_streams.fetch_sub(1, Ordering::AcqRel);
            return None;
        }
        map.insert(
            stream_id,
            ClientTunnelStreamEntry {
                in_tx,
                credit: Arc::clone(&credit),
                forward_state: Arc::clone(state),
            },
        );
    }
    state.total_connections.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut ids) = state.stream_ids.lock() {
        ids.push(stream_id);
    }
    let cleanup = ClientStreamCleanupGuard {
        cli: Arc::clone(cli),
        state: Arc::clone(state),
        stream_id,
    };
    state.emit_state_change();
    Some(ReservedClientTunnelSlot {
        in_rx,
        credit,
        abort_rx_seed,
        _cleanup: cleanup,
    })
}

async fn open_and_verify_remote_tunnel(
    cli: &Arc<KrpRemoteClient>,
    state: &Arc<LocalForwardState>,
    stream_id: u32,
    remote_host: String,
    remote_port: u16,
    credit: &Arc<ClientTunnelCredit>,
) -> Result<(), (String, String)> {
    let open_res = cli
        .call_rpc(
            KrpRpcRequest::OpenTcpTunnel {
                stream_id,
                target_id: state.target_id.clone(),
                remote_host,
                remote_port,
                mcp_origin: state.origin.is_mcp(),
            },
            15,
        )
        .await;
    match open_res {
        Ok(KrpRpcMessage::TcpTunnelOpened {
            stream_id: opened_id,
            ..
        }) if opened_id == stream_id => {
            state.clear_error_if_any();
            if *state.cancel_tx.borrow() || credit.closed.load(Ordering::Acquire) {
                if !credit.peer_reset.load(Ordering::Acquire) {
                    let rst = TunnelClosePacket::reset(stream_id).encode().to_vec();
                    let _ = cli.tx.send(OutboundItem::Binary(rst));
                }
                return Err((
                    "SESSION_LOST".to_owned(),
                    "local port forward cancelled while opening stream".to_owned(),
                ));
            }
            Ok(())
        }
        Ok(KrpRpcMessage::Error { code, message }) => {
            let eff_code = if code.trim().is_empty() {
                "TUNNEL_CONNECT_FAILED".to_owned()
            } else {
                code
            };
            state.record_error(eff_code.clone(), message.clone());
            Err((eff_code, message))
        }
        Ok(other) => {
            let msg = format!("unexpected OpenTcpTunnel reply: {other:?}");
            state.record_error("TUNNEL_CONNECT_FAILED", msg.clone());
            Err(("TUNNEL_CONNECT_FAILED".to_owned(), msg))
        }
        Err(err) => {
            let (code, message) = parse_port_forward_error(&err);
            state.record_error(code.clone(), message.clone());
            Err((code, message))
        }
    }
}

async fn bridge_client_tunnel_stream(
    cli: Arc<KrpRemoteClient>,
    state: Arc<LocalForwardState>,
    stream_id: u32,
    local_tcp: tokio::net::TcpStream,
) {
    // Pre-register in `tunnel_streams` BEFORE issuing `OpenTcpTunnel` so immediate server-first
    // banners (such as SSH `:22` greeting lines sent right after `TcpTunnelOpened`) never race,
    // while enforcing both per-rule `max_streams` and global `MAX_CLIENT_TUNNEL_STREAMS` (128).
    let Some(slot) = reserve_client_tunnel_slot(&cli, &state, stream_id) else {
        return;
    };
    if open_and_verify_remote_tunnel(
        &cli,
        &state,
        stream_id,
        state.remote_host.clone(),
        state.remote_port,
        &slot.credit,
    )
    .await
    .is_err()
    {
        return;
    }
    pump_client_tunnel_stream(
        cli,
        state,
        stream_id,
        local_tcp,
        slot.in_rx,
        slot.credit,
        slot.abort_rx_seed,
    )
    .await;
}

async fn send_socks5_reply(sock: &mut tokio::net::TcpStream, rep: u8) {
    use tokio::io::AsyncWriteExt;
    let reply = [0x05u8, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
    let _ = sock.write_all(&reply).await;
    let _ = sock.flush().await;
}

async fn bridge_client_socks5_stream(
    cli: Arc<KrpRemoteClient>,
    state: Arc<LocalForwardState>,
    stream_id: u32,
    mut local_tcp: tokio::net::TcpStream,
) {
    use tokio::io::AsyncWriteExt;

    let parse_res: Result<(String, u16), Option<u8>> =
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut greeting = [0u8; 2];
            local_tcp
                .read_exact(&mut greeting)
                .await
                .map_err(|_| None)?;
            if greeting[0] != 0x05 || greeting[1] == 0 {
                return Err(None);
            }
            let mut methods = vec![0u8; usize::from(greeting[1])];
            local_tcp
                .read_exact(&mut methods)
                .await
                .map_err(|_| None)?;
            if !methods.contains(&0x00) {
                let _ = local_tcp.write_all(&[0x05, 0xFF]).await;
                let _ = local_tcp.flush().await;
                return Err(None);
            }
            local_tcp
                .write_all(&[0x05, 0x00])
                .await
                .map_err(|_| None)?;
            local_tcp.flush().await.map_err(|_| None)?;

            let mut req_hdr = [0u8; 4];
            local_tcp
                .read_exact(&mut req_hdr)
                .await
                .map_err(|_| None)?;
            if req_hdr[0] != 0x05 {
                return Err(None);
            }
            let cmd = req_hdr[1];
            let atyp = req_hdr[3];
            if cmd != 0x01 {
                return Err(Some(0x07)); // Command not supported
            }
            let host = match atyp {
                0x01 => {
                    let mut ip4 = [0u8; 4];
                    local_tcp.read_exact(&mut ip4).await.map_err(|_| None)?;
                    std::net::Ipv4Addr::from(ip4).to_string()
                }
                0x03 => {
                    let mut len_buf = [0u8; 1];
                    local_tcp
                        .read_exact(&mut len_buf)
                        .await
                        .map_err(|_| None)?;
                    let domain_len = usize::from(len_buf[0]);
                    if domain_len == 0 {
                        return Err(Some(0x01));
                    }
                    let mut domain_bytes = vec![0u8; domain_len];
                    local_tcp
                        .read_exact(&mut domain_bytes)
                        .await
                        .map_err(|_| None)?;
                    String::from_utf8(domain_bytes).map_err(|_| Some(0x01))?
                }
                0x04 => {
                    let mut ip6 = [0u8; 16];
                    local_tcp.read_exact(&mut ip6).await.map_err(|_| None)?;
                    std::net::Ipv6Addr::from(ip6).to_string()
                }
                _ => return Err(Some(0x08)), // Address type not supported
            };
            let mut port_be = [0u8; 2];
            local_tcp
                .read_exact(&mut port_be)
                .await
                .map_err(|_| None)?;
            let port = u16::from_be_bytes(port_be);
            if host.trim().is_empty() || port == 0 {
                return Err(Some(0x01));
            }
            Ok((host, port))
        })
        .await
        .unwrap_or(Err(None));

    let (remote_host, remote_port) = match parse_res {
        Ok(pair) => pair,
        Err(Some(rep)) => {
            send_socks5_reply(&mut local_tcp, rep).await;
            return;
        }
        Err(None) => return,
    };

    let Some(slot) = reserve_client_tunnel_slot(&cli, &state, stream_id) else {
        send_socks5_reply(&mut local_tcp, 0x01).await;
        return;
    };

    if let Err((code, msg)) = open_and_verify_remote_tunnel(
        &cli,
        &state,
        stream_id,
        remote_host,
        remote_port,
        &slot.credit,
    )
    .await
    {
        let rep = socks5_reply_code_for_tunnel_error(&code, &msg);
        send_socks5_reply(&mut local_tcp, rep).await;
        return;
    }

    let ok_reply = [0x05u8, 0x00, 0x00, 0x01, 0, 0, 0, 0, 0, 0];
    if local_tcp.write_all(&ok_reply).await.is_err() || local_tcp.flush().await.is_err() {
        if !slot.credit.peer_reset.load(Ordering::Acquire) {
            let rst = TunnelClosePacket::reset(stream_id).encode().to_vec();
            let _ = cli.tx.send(OutboundItem::Binary(rst));
        }
        return;
    }

    pump_client_tunnel_stream(
        cli,
        state,
        stream_id,
        local_tcp,
        slot.in_rx,
        slot.credit,
        slot.abort_rx_seed,
    )
    .await;
}

async fn pump_client_tunnel_stream(
    cli: Arc<KrpRemoteClient>,
    state: Arc<LocalForwardState>,
    stream_id: u32,
    local_tcp: tokio::net::TcpStream,
    mut in_rx: mpsc::UnboundedReceiver<ClientTunnelInbound>,
    credit: Arc<ClientTunnelCredit>,
    abort_rx_seed: watch::Receiver<bool>,
) {
    use tokio::io::AsyncWriteExt;

    let (mut local_read, mut local_write) = tokio::io::split(local_tcp);
    let rst_sent = Arc::new(AtomicBool::new(false));

    let credit_r = Arc::clone(&credit);
    let cli_r = Arc::clone(&cli);
    let state_r = Arc::clone(&state);
    let rst_r = Arc::clone(&rst_sent);
    let mut cancel_r = state.cancel_tx.subscribe();
    let mut dead_r = cli.dead_tx.subscribe();
    let mut abort_r = abort_rx_seed.clone();
    let reader_fut = async move {
        let mut buf = vec![0u8; MAX_TUNNEL_DATA_CHUNK];
        loop {
            let budget = loop {
                let notified = credit_r.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if credit_r.closed.load(Ordering::Acquire)
                    || *abort_r.borrow()
                    || *cancel_r.borrow()
                    || *dead_r.borrow()
                {
                    return;
                }
                let avail = credit_r.available.load(Ordering::Acquire);
                if avail > 0 {
                    break avail.min(MAX_TUNNEL_DATA_CHUNK);
                }
                tokio::select! {
                    biased;
                    _ = abort_r.changed() => {
                        if *abort_r.borrow() {
                            return;
                        }
                    }
                    _ = cancel_r.changed() => {
                        if *cancel_r.borrow() {
                            return;
                        }
                    }
                    _ = dead_r.changed() => {
                        if *dead_r.borrow() {
                            return;
                        }
                    }
                    _ = notified => {}
                }
            };

            let read_res = tokio::select! {
                biased;
                _ = abort_r.changed() => {
                    if *abort_r.borrow() {
                        return;
                    }
                    continue;
                }
                _ = cancel_r.changed() => {
                    if *cancel_r.borrow() {
                        return;
                    }
                    continue;
                }
                _ = dead_r.changed() => {
                    if *dead_r.borrow() {
                        return;
                    }
                    continue;
                }
                r = local_read.read(&mut buf[..budget]) => r,
            };

            match read_res {
                Ok(0) => {
                    // Half-close (FIN): keep `writer_fut` alive so response bytes from the
                    // remote peer continue streaming back to `local_write` until remote EOF/RST!
                    if !credit_r.peer_reset.load(Ordering::Acquire)
                        && !credit_r.closed.load(Ordering::Acquire)
                    {
                        let eof_pkt = TunnelClosePacket::eof(stream_id).encode().to_vec();
                        let _ = cli_r.tx.send(OutboundItem::Binary(eof_pkt));
                    }
                    break;
                }
                Ok(n) => {
                    let _ = crate::atomic_usize_update(
                        &credit_r.available,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                        |cur| Some(cur.saturating_sub(n)),
                    );
                    state_r.bytes_tx.fetch_add(n as u64, Ordering::Relaxed);
                    let pkt = encode_tunnel_data(stream_id, &buf[..n]);
                    if cli_r.tx.send(OutboundItem::Binary(pkt)).is_err() {
                        credit_r.mark_closed(false);
                        break;
                    }
                }
                Err(_) => {
                    credit_r.mark_closed(false);
                    if !credit_r.peer_reset.load(Ordering::Acquire)
                        && !rst_r.swap(true, Ordering::AcqRel)
                    {
                        let rst_pkt = TunnelClosePacket::reset(stream_id).encode().to_vec();
                        let _ = cli_r.tx.send(OutboundItem::Binary(rst_pkt));
                    }
                    break;
                }
            }
        }
    };

    let credit_w = Arc::clone(&credit);
    let cli_w = Arc::clone(&cli);
    let rst_w = Arc::clone(&rst_sent);
    let mut cancel_w = state.cancel_tx.subscribe();
    let mut dead_w = cli.dead_tx.subscribe();
    let mut abort_w = abort_rx_seed;
    let writer_fut = async move {
        loop {
            let next_msg = tokio::select! {
                biased;
                _ = abort_w.changed() => {
                    if *abort_w.borrow() {
                        break;
                    }
                    continue;
                }
                _ = cancel_w.changed() => {
                    if *cancel_w.borrow() {
                        break;
                    }
                    continue;
                }
                _ = dead_w.changed() => {
                    if *dead_w.borrow() {
                        break;
                    }
                    continue;
                }
                m = in_rx.recv() => m,
            };
            let Some(msg) = next_msg else {
                break;
            };
            match msg {
                ClientTunnelInbound::Data(first) => {
                    let mut flushed_bytes = 0usize;
                    let mut accounted_bytes = 0usize;
                    let mut write_failed = local_write.write_all(&first).await.is_err();
                    flushed_bytes += first.len();
                    accounted_bytes += first.len().max(CLIENT_TUNNEL_FRAME_FLOOR_BYTES);
                    let mut deferred_terminal: Option<ClientTunnelInbound> = None;
                    while !write_failed && flushed_bytes < 128 * 1024 {
                        match in_rx.try_recv() {
                            Ok(ClientTunnelInbound::Data(more)) => {
                                if local_write.write_all(&more).await.is_err() {
                                    write_failed = true;
                                }
                                flushed_bytes += more.len();
                                accounted_bytes += more.len().max(CLIENT_TUNNEL_FRAME_FLOOR_BYTES);
                            }
                            Ok(other) => {
                                deferred_terminal = Some(other);
                                break;
                            }
                            Err(_) => break,
                        }
                    }
                    let _ = crate::atomic_usize_update(
                        &credit_w.inflight_rx,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                        |cur| Some(cur.saturating_sub(accounted_bytes)),
                    );
                    if write_failed || local_write.flush().await.is_err() {
                        credit_w.mark_closed(false);
                        if !credit_w.peer_reset.load(Ordering::Acquire)
                            && !rst_w.swap(true, Ordering::AcqRel)
                        {
                            let rst_pkt = TunnelClosePacket::reset(stream_id).encode().to_vec();
                            let _ = cli_w.tx.send(OutboundItem::Binary(rst_pkt));
                        }
                        break;
                    }
                    if flushed_bytes > 0 {
                        let ack = TunnelAckPacket {
                            stream_id,
                            credit_bytes: flushed_bytes as u32,
                        };
                        if cli_w
                            .high_tx
                            .send(OutboundItem::Binary(ack.encode().to_vec()))
                            .is_err()
                        {
                            credit_w.mark_closed(false);
                            break;
                        }
                    }
                    if let Some(term_msg) = deferred_terminal {
                        match term_msg {
                            ClientTunnelInbound::Eof => {
                                let _ = local_write.shutdown().await;
                                break;
                            }
                            ClientTunnelInbound::Reset => {
                                credit_w.mark_closed(true);
                                break;
                            }
                            ClientTunnelInbound::Data(_) => unreachable!(),
                        }
                    }
                }
                ClientTunnelInbound::Eof => {
                    let _ = local_write.shutdown().await;
                    break;
                }
                ClientTunnelInbound::Reset => {
                    credit_w.mark_closed(true);
                    break;
                }
            }
        }
    };

    tokio::join!(reader_fut, writer_fut);
}

fn bind_connected_client_udp_socket_with_mode(
    peer_sock: std::net::SocketAddr,
    prefer_physical_nic: bool,
    connect_socket: bool,
) -> Option<(tokio::net::UdpSocket, bool)> {
    let tun_active = crate::discovery::is_any_tun_adapter_active();
    let has_android_net = !crate::p2p::android_net::current_android_networks().is_empty();
    let allow_phys_pin = !cfg!(target_os = "android") || has_android_net || !tun_active;
    let allow_os_if_pin = !cfg!(target_os = "android") || !tun_active;
    let prefer_android_wan_bypass = match peer_sock.ip() {
        std::net::IpAddr::V4(v4) => crate::discovery::should_bypass_tun_for_v4(v4),
        std::net::IpAddr::V6(v6) => crate::discovery::is_global_unicast_ipv6(v6),
    };
    let try_build = |nic_bind: Option<(std::net::IpAddr, Option<u32>)>,
                     android_physical_bypass: bool|
     -> Option<std::net::UdpSocket> {
        let domain = if peer_sock.is_ipv6() {
            socket2::Domain::IPV6
        } else {
            socket2::Domain::IPV4
        };
        let raw_sock = socket2::Socket::new(
            domain,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::UDP),
        )
        .ok()?;
        let sref = socket2::SockRef::from(&raw_sock);
        crate::discovery::disable_windows_udp_connreset_raw(&sref);
        let _ = sref.set_send_buffer_size(4 * 1024 * 1024);
        let _ = sref.set_recv_buffer_size(4 * 1024 * 1024);
        if let Some((local_ip, if_idx)) = nic_bind {
            let android_net_bound = if android_physical_bypass {
                crate::p2p::android_net::bind_sockref_to_android_network(
                    &sref,
                    Some(local_ip),
                    Some(peer_sock.ip()),
                    prefer_android_wan_bypass,
                )
            } else {
                false
            };
            if cfg!(target_os = "android")
                && tun_active
                && android_physical_bypass
                && !android_net_bound
            {
                return None;
            }
            if allow_os_if_pin && !android_net_bound {
                match local_ip {
                    std::net::IpAddr::V4(_) => {
                        crate::discovery::bind_ipv4_socket_to_interface(&sref, if_idx);
                    }
                    std::net::IpAddr::V6(_) => {
                        crate::discovery::bind_ipv6_socket_to_interface(&sref, if_idx);
                    }
                }
            }
            let bind_sa = std::net::SocketAddr::new(local_ip, 0);
            if raw_sock.bind(&bind_sa.into()).is_err() {
                if allow_os_if_pin && !android_net_bound && local_ip.is_ipv6() {
                    crate::discovery::bind_ipv6_socket_to_interface(&sref, None);
                }
                return None;
            }
        } else {
            if android_physical_bypass
                && !crate::p2p::android_net::bind_sockref_to_android_network(
                    &sref,
                    None,
                    Some(peer_sock.ip()),
                    prefer_android_wan_bypass,
                )
            {
                return None;
            }
            let bind_any: std::net::SocketAddr = if peer_sock.is_ipv6() {
                ([0u16; 8], 0).into()
            } else {
                ([0, 0, 0, 0], 0).into()
            };
            raw_sock.bind(&bind_any.into()).ok()?;
        }
        let std_udp: std::net::UdpSocket = raw_sock.into();
        let _ = std_udp.set_nonblocking(true);
        // Keep IPv6 client UDP sockets unconnected so SLAAC temporary/privacy addresses on the
        // same `/64` can deliver replies via `recv_from()` without `ECONNREFUSED` or silent
        // source-IP mismatch drops. IPv4 keeps connected UDP semantics unchanged.
        if connect_socket && !peer_sock.is_ipv6() {
            std_udp.connect(peer_sock).ok()?;
        }
        Some(std_udp)
    };

    let v4_bind = |(ip, idx): (std::net::Ipv4Addr, Option<u32>)| (std::net::IpAddr::V4(ip), idx);
    let v6_bind = |(ip, idx): (std::net::Ipv6Addr, Option<u32>)| (std::net::IpAddr::V6(ip), idx);

    let (std_udp, used_phys) = match peer_sock.ip() {
        std::net::IpAddr::V4(v4) if prefer_physical_nic => {
            let phys_cand = if allow_phys_pin {
                crate::discovery::find_local_physical_lan_bind_v4(v4).or_else(|| {
                    if crate::discovery::should_bypass_tun_for_v4(v4) {
                        crate::discovery::find_primary_physical_egress_v4_for_target_if_tun_active(
                            v4,
                        )
                    } else {
                        None
                    }
                })
            } else {
                None
            };
            let phys_udp = phys_cand
                .and_then(|phys_bind| try_build(Some(v4_bind(phys_bind)), true))
                .or_else(|| {
                    if cfg!(target_os = "android") && has_android_net {
                        try_build(None, true)
                    } else {
                        None
                    }
                });
            if let Some(u) = phys_udp {
                (u, true)
            } else {
                let virt = if allow_os_if_pin {
                    crate::discovery::find_local_virtual_nic_bind_v4(v4)
                } else {
                    None
                };
                let u = virt
                    .and_then(|vb| try_build(Some(v4_bind(vb)), false))
                    .or_else(|| try_build(None, false))?;
                (u, false)
            }
        }
        std::net::IpAddr::V4(v4) => {
            let virt = if allow_os_if_pin {
                crate::discovery::find_local_virtual_nic_bind_v4(v4)
            } else {
                None
            };
            let u = virt
                .and_then(|vb| try_build(Some(v4_bind(vb)), false))
                .or_else(|| try_build(None, false))?;
            (u, false)
        }
        std::net::IpAddr::V6(v6) if prefer_physical_nic => {
            let phys_v6_cand = if allow_phys_pin && crate::discovery::is_global_unicast_ipv6(v6) {
                crate::discovery::find_primary_physical_egress_v6_if_tun_active()
            } else {
                None
            };
            let phys_udp = phys_v6_cand
                .and_then(|phys_bind| try_build(Some(v6_bind(phys_bind)), true))
                .or_else(|| {
                    if cfg!(target_os = "android") && has_android_net {
                        try_build(None, true)
                    } else {
                        None
                    }
                });
            if let Some(u) = phys_udp {
                (u, true)
            } else {
                (try_build(None, false)?, false)
            }
        }
        std::net::IpAddr::V6(_) => (try_build(None, false)?, false),
    };

    let tok_sock = if let Ok(handle) = tokio::runtime::Handle::try_current() {
        let _enter = handle.enter();
        tokio::net::UdpSocket::from_std(std_udp).ok()?
    } else {
        tokio::net::UdpSocket::from_std(std_udp).ok()?
    };
    Some((tok_sock, used_phys))
}

#[allow(dead_code)]
fn resolve_udp_peer_addr(endpoint: &str, udp_port: u16) -> Option<std::net::SocketAddr> {
    crate::udp_fast::resolve_udp_endpoint_addr(endpoint, udp_port)
}

fn ingest_inbound_audio_packet(client: &KrpRemoteClient, bin: &[u8]) {
    let Ok(hdr) = kuku_proto::AudioFrameHeader::decode(bin) else {
        return;
    };
    let total_len = kuku_proto::AUDIO_HEADER_LEN + usize::from(hdr.payload_len);
    let Some(trimmed) = bin.get(..total_len) else {
        return;
    };
    if let Ok(mut q) = client.audio_rx_ring.lock() {
        if q.iter().any(|(s, _)| *s == hdr.seq) {
            return;
        }
        while q.len() >= 18 {
            q.pop_front();
        }
        q.push_back((hdr.seq, Arc::new(trimmed.to_vec())));
    }
    client.audio_notify.send_modify(|v| *v = v.wrapping_add(1));
}

fn classify_ws_close_during_handshake(payload: &[u8], phase: &str) -> String {
    if let Some((code, reason)) = crate::ws::parse_ws_close_payload(payload) {
        let lower = reason.to_ascii_lowercase();
        if code == 4402 || lower.contains("points") || lower.contains("quota") {
            let detail = if reason.is_empty() {
                "relay_points_exhausted"
            } else {
                reason.as_str()
            };
            return format!("RELAY_QUOTA_EXCEEDED: {detail}");
        }
        if code == 4408 || lower.contains("relay_host_join_timeout") {
            return "REMOTE_RPC_TIMED_OUT: waiting for remote host relay handshake timed out"
                .to_owned();
        }
        if reason.is_empty() {
            return format!("peer closed before {phase} completed (code {code})");
        }
        return format!("peer closed before {phase} completed (code {code}: {reason})");
    }
    format!("peer closed before {phase} completed")
}

fn ws_stream_peer_addr(stream: &crate::ws::WsStream) -> Option<std::net::SocketAddr> {
    stream.peer_addr()
}

fn ingest_inbound_video_packet(client: &KrpRemoteClient, bin: &[u8], via_udp: bool) -> bool {
    let t_dec = Instant::now();
    client.record_inbound_arrival(bin.len(), t_dec);
    let Ok((hdr, hybrid_opt, body)) = VideoFrameHeader::decode_packet_with_hybrid(bin) else {
        return false;
    };
    let hybrid_prefix = hybrid_opt.map(crate::gfx_hybrid::OwnedHybridVideoPrefix::from_wire);
    if hdr.source_id >= 1 {
        let Some(slot_store) = client.frames_for_slot(hdr.source_id) else {
            return false;
        };
        if matches!(
            hdr.codec,
            VideoFrameCodec::H264AnnexB
                | VideoFrameCodec::HevcAnnexB
                | VideoFrameCodec::H264Yuv444Dual
                | VideoFrameCodec::Av1
                | VideoFrameCodec::Vp9
        ) {
            let is_hevc = hdr.codec == VideoFrameCodec::HevcAnnexB;
            let is_av1 = hdr.codec == VideoFrameCodec::Av1;
            let is_vp9 = hdr.codec == VideoFrameCodec::Vp9;
            let yuv444 = hdr.yuv444 || hdr.codec == VideoFrameCodec::H264Yuv444Dual;
            let stored = slot_store.store_h264(EncodedH264Frame {
                width: hdr.width,
                height: hdr.height,
                seq: hdr.seq,
                rotation_deg: hdr.rotation_deg,
                keyframe: hdr.keyframe,
                is_hevc,
                is_av1,
                is_vp9,
                yuv444,
                hybrid_prefix,
                annex_b: Arc::new(body.to_vec()),
            });
            return stored
                && (hdr.keyframe
                    || (slot_store.has_decodable_initial_frame()
                        && !slot_store
                            .has_pending_h264_gap_after(slot_store.last_delivered_h264_seq())));
        } else {
            let slot_prev = client.slot_prev_rgb565_for(hdr.source_id);
            if let Some(decoded) =
                decode_video_packet_with_state(bin, slot_prev.as_ref().map(|a| a.as_ref()))
            {
                slot_store.store(decoded);
                return true;
            } else if matches!(
                hdr.codec,
                VideoFrameCodec::ZlibRgb565Delta
                    | VideoFrameCodec::ZlibRgb565
                    | VideoFrameCodec::ZlibRgba
            ) {
                let ack = client.enrich_ack(VideoFrameAck {
                    acked_seq: 0,
                    flags: VIDEO_ACK_FLAG_REQUEST_KEYFRAME,
                    render_delay_ms: 0,
                    ..Default::default()
                });
                let raw = ack.encode_auto();
                let _ = client.try_send_udp_ctrl_now(&raw);
                let _ = client.high_tx.send(OutboundItem::Binary(raw));
            }
        }
        return false;
    }
    if matches!(
        hdr.codec,
        VideoFrameCodec::H264AnnexB
            | VideoFrameCodec::HevcAnnexB
            | VideoFrameCodec::H264Yuv444Dual
            | VideoFrameCodec::Av1
            | VideoFrameCodec::Vp9
    ) {
        let is_hevc = hdr.codec == VideoFrameCodec::HevcAnnexB;
        let is_av1 = hdr.codec == VideoFrameCodec::Av1;
        let is_vp9 = hdr.codec == VideoFrameCodec::Vp9;
        let yuv444 = hdr.yuv444 || hdr.codec == VideoFrameCodec::H264Yuv444Dual;
        let stored = client.frames.store_h264(EncodedH264Frame {
            width: hdr.width,
            height: hdr.height,
            seq: hdr.seq,
            rotation_deg: hdr.rotation_deg,
            keyframe: hdr.keyframe,
            is_hevc,
            is_av1,
            is_vp9,
            yuv444,
            hybrid_prefix,
            annex_b: Arc::new(body.to_vec()),
        });
        let did_progress = stored
            && (hdr.keyframe
                || (client.frames.has_decodable_initial_frame()
                    && !client
                        .frames
                        .has_pending_h264_gap_after(client.frames.last_delivered_h264_seq())));
        // Only emit immediate 0ms socket-level ACKs if no WebCodecs viewer (`frame_ws`) has
        // started sending real post-decode ACKs yet. Once `viewer_sends_acks == true`, if the
        // frontend decoder momentarily stalls (`>= 1200ms` without calling `send_video_ack()`,
        // e.g. resolution/SPS reconfigure or iOS 16.4 error recovery) while complete UDP frames
        // keep arriving, emit a throttled (`>= 250ms`) transport-level fallback `OP_VIDEO_ACK`
        // with synthetic `render_delay_ms = 250` (WITHOUT overwriting `last_viewer_video_ack_ms`)
        // so Host QoS sees decoder pressure without falsely demoting a healthy UDP link!
        if !client.viewer_sends_acks.load(Ordering::Relaxed) && hdr.seq > 0 {
            let dec_tenths = (t_dec.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
            client.decode_tenths_ms.store(dec_tenths, Ordering::Relaxed);
            let ack = client.enrich_ack(VideoFrameAck {
                acked_seq: hdr.seq,
                flags: 0,
                render_delay_ms: t_dec.elapsed().as_millis().min(u16::MAX as u128) as u16,
                ..Default::default()
            });
            let raw = ack.encode_auto();
            if !client.try_send_udp_ctrl_now(&raw) || hdr.keyframe {
                let _ = client.high_tx.send(OutboundItem::Binary(raw));
            }
        } else if stored && hdr.seq > 0 {
            let now_ms = client.session_started_at.elapsed().as_millis().max(1) as u64;
            let last_viewer_ms = client.last_viewer_video_ack_ms.load(Ordering::Relaxed);
            let last_fallback_ms = client.last_transport_fallback_ack_ms.load(Ordering::Relaxed);
            let udp_path = via_udp || client.udp_active.load(Ordering::Relaxed);
            if should_emit_transport_fallback_video_ack(
                udp_path,
                true,
                last_viewer_ms,
                last_fallback_ms,
                now_ms,
            ) && client
                .last_transport_fallback_ack_ms
                .compare_exchange(
                    last_fallback_ms,
                    now_ms,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                )
                .is_ok()
            {
                let _ = client.send_video_ack_internal(
                    VideoFrameAck {
                        acked_seq: hdr.seq,
                        flags: 0,
                        render_delay_ms: TRANSPORT_FALLBACK_ACK_DECODE_MS,
                        ..Default::default()
                    },
                    now_ms,
                );
            }
        }
        did_progress
    } else if let Some(decoded) = decode_video_packet_with_state(bin, Some(&client.prev_rgb565)) {
        let dec_tenths = (t_dec.elapsed().as_micros() / 100).min(u16::MAX as u128) as u16;
        client.decode_tenths_ms.store(dec_tenths, Ordering::Relaxed);
        client.frames.store(decoded);
        let ack = client.enrich_ack(VideoFrameAck {
            acked_seq: hdr.seq,
            flags: 0,
            render_delay_ms: t_dec.elapsed().as_millis().min(u16::MAX as u128) as u16,
            ..Default::default()
        });
        let raw = ack.encode_auto();
        if !client.try_send_udp_ctrl_now(&raw) {
            let _ = client.high_tx.send(OutboundItem::Binary(raw));
        }
        true
    } else if matches!(
        hdr.codec,
        VideoFrameCodec::ZlibRgb565Delta | VideoFrameCodec::ZlibRgb565 | VideoFrameCodec::ZlibRgba
    ) {
        let ack = client.enrich_ack(VideoFrameAck {
            acked_seq: hdr.seq,
            flags: VIDEO_ACK_FLAG_REQUEST_KEYFRAME,
            render_delay_ms: 0,
            ..Default::default()
        });
        let raw = ack.encode_auto();
        let _ = client.try_send_udp_ctrl_now(&raw);
        let _ = client.high_tx.send(OutboundItem::Binary(raw));
        false
    } else {
        false
    }
}

fn rgb565_to_rgba(rgb565: &[u8], expected_rgba_len: usize) -> Option<Vec<u8>> {
    if rgb565.len() * 2 != expected_rgba_len {
        return None;
    }
    let mut out = vec![0u8; expected_rgba_len];
    for (&pair, dst) in rgb565.as_chunks::<2>().0.iter().zip(out.as_chunks_mut::<4>().0.iter_mut()) {
        let px = u16::from_le_bytes(pair);
        let r5 = ((px >> 11) & 0x1f) as u8;
        let g6 = ((px >> 5) & 0x3f) as u8;
        let b5 = (px & 0x1f) as u8;
        let r = u32::from((r5 << 3) | (r5 >> 2));
        let g = u32::from((g6 << 2) | (g6 >> 4));
        let b = u32::from((b5 << 3) | (b5 >> 2));
        let rgba32 = r | (g << 8) | (b << 16) | 0xFF00_0000;
        *dst = rgba32.to_le_bytes();
    }
    Some(out)
}

#[allow(clippy::type_complexity)]
pub(crate) fn decode_video_packet_with_state(
    packet: &[u8],
    prev_rgb565_state: Option<&Mutex<Option<(u32, u32, Vec<u8>)>>>,
) -> Option<DecodedRemoteFrame> {
    let (hdr, _hybrid_opt, body) = VideoFrameHeader::decode_packet_with_hybrid(packet).ok()?;
    if hdr.width == 0 || hdr.height == 0 || hdr.width > 8192 || hdr.height > 8192 {
        return None;
    }
    let expected_len = (hdr.width as usize)
        .checked_mul(hdr.height as usize)?
        .checked_mul(4)?;
    let rgba = match hdr.codec {
        VideoFrameCodec::RawRgba => {
            if body.len() < expected_len {
                return None;
            }
            body[..expected_len].to_vec()
        }
        VideoFrameCodec::ZlibRgba => {
            let mut out = Vec::with_capacity(expected_len);
            ZlibDecoder::new(body)
                .take((expected_len as u64) + 1)
                .read_to_end(&mut out)
                .ok()?;
            if out.len() != expected_len {
                return None;
            }
            out
        }
        VideoFrameCodec::ZlibRgb565 => {
            let expected_565 = expected_len / 2;
            let mut buf565 = Vec::with_capacity(expected_565);
            ZlibDecoder::new(body)
                .take((expected_565 as u64) + 1)
                .read_to_end(&mut buf565)
                .ok()?;
            if buf565.len() != expected_565 {
                return None;
            }
            let rgba = rgb565_to_rgba(&buf565, expected_len)?;
            if let Some(mtx) = prev_rgb565_state
                && let Ok(mut g) = mtx.lock() {
                    *g = Some((hdr.width, hdr.height, buf565));
                }
            rgba
        }
        VideoFrameCodec::ZlibRgb565Delta => {
            let expected_565 = expected_len / 2;
            let mut delta = Vec::with_capacity(expected_565);
            ZlibDecoder::new(body)
                .take((expected_565 as u64) + 1)
                .read_to_end(&mut delta)
                .ok()?;
            if delta.len() != expected_565 {
                return None;
            }
            let mtx = prev_rgb565_state?;
            let mut g = mtx.lock().ok()?;
            let (pw, ph, prev) = g.as_mut()?;
            if *pw != hdr.width || *ph != hdr.height || prev.len() != delta.len() {
                return None;
            }
            let (prev_chunks, prev_rem) = prev.as_chunks_mut::<8>();
            let (delta_chunks, delta_rem) = delta.as_chunks::<8>();
            for (p, d) in prev_chunks.iter_mut().zip(delta_chunks.iter()) {
                let vp = u64::from_ne_bytes(*p);
                let vd = u64::from_ne_bytes(*d);
                *p = (vp ^ vd).to_ne_bytes();
            }
            for (dst, &d) in prev_rem.iter_mut().zip(delta_rem.iter()) {
                *dst ^= d;
            }
            rgb565_to_rgba(prev, expected_len)?
        }
        _ => return None,
    };

    Some(DecodedRemoteFrame {
        width: hdr.width,
        height: hdr.height,
        seq: hdr.seq,
        rotation_deg: hdr.rotation_deg,
        rgba: Arc::new(rgba),
    })
}

/// Classifies a `TransferRequest::Capabilities` RPC outcome into a cacheable capability
/// decision (`Ok(true)` / `Ok(false)`) or a transient failure (`Err(())`) that must NOT
/// be cached by `OnceCell::get_or_try_init`.
fn classify_upload_abort_probe_result(res: &Result<KrpRpcMessage, String>) -> Result<bool, ()> {
    match res {
        Ok(KrpRpcMessage::ActionOk { action, .. }) if action == "upload_abort_supported" => {
            Ok(true)
        }
        Ok(KrpRpcMessage::Error { code, .. })
            if matches!(
                code.as_str(),
                "unsupported_extension" | "scope_denied" | "bad_request" | "unknown_action"
            ) =>
        {
            Ok(false)
        }
        // Any other definitive RPC reply from the peer indicates the extension is not supported.
        Ok(_) => Ok(false),
        // Transient RPC timeout / transport hiccup: leave uncached so later transfers re-probe.
        Err(_) => Err(()),
    }
}

fn record_pushed_clipboard_slot(slot: &mut (u64, u64, String), text: &str, seq: u64) -> bool {
    if (seq != 0 && slot.1 != seq) || slot.2 != text {
        slot.0 = slot.0.saturating_add(1);
        slot.1 = seq;
        slot.2.clear();
        slot.2.push_str(text);
        true
    } else {
        false
    }
}

fn read_pushed_clipboard_since(
    slot: &(u64, u64, String),
    since_seq: u64,
) -> Option<(u64, String)> {
    if slot.0 > since_seq && !slot.2.is_empty() {
        Some((slot.0, slot.2.clone()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_same_mode_same_button_mouse_moves_without_dropping_clicks() {
        // Absolute moves with same button mask -> keep latest (x, y)
        let mut abs_a = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0x00,
            x_or_dx: 1000,
            y_or_dy: 2000,
        }
        .encode();
        let abs_b = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0x00,
            x_or_dx: 3456,
            y_or_dy: 7890,
        }
        .encode();
        assert!(try_coalesce_pointer_mouse(&mut abs_a, &abs_b));
        assert_eq!(
            KrpInputPacket::decode(&abs_a).unwrap(),
            KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x00,
                x_or_dx: 3456,
                y_or_dy: 7890,
            }
        );

        // Button press change MUST NOT coalesce
        let abs_click = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0x01,
            x_or_dx: 3456,
            y_or_dy: 7890,
        }
        .encode();
        assert!(!try_coalesce_pointer_mouse(&mut abs_a, &abs_click));

        // Relative FPS moves with same button mask -> accumulate (dx, dy)
        let mut rel_a = KrpInputPacket::PointerMouse {
            relative: true,
            buttons: 0x01,
            x_or_dx: 12,
            y_or_dy: -5,
        }
        .encode();
        let rel_b = KrpInputPacket::PointerMouse {
            relative: true,
            buttons: 0x01,
            x_or_dx: -4,
            y_or_dy: 19,
        }
        .encode();
        assert!(try_coalesce_pointer_mouse(&mut rel_a, &rel_b));
        assert_eq!(
            KrpInputPacket::decode(&rel_a).unwrap(),
            KrpInputPacket::PointerMouse {
                relative: true,
                buttons: 0x01,
                x_or_dx: 8,
                y_or_dy: 14,
            }
        );

        // Mode switch (relative vs absolute) MUST NOT coalesce
        assert!(!try_coalesce_pointer_mouse(&mut rel_a, &abs_click));
    }

    #[test]
    fn h264_store_jumps_to_newest_idr_when_consumer_falls_behind() {
        let store = LatestRemoteFrameStore::default();
        store.store_h264(EncodedH264Frame {
            width: 1280,
            height: 720,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65]),
        });
        store.store_h264(EncodedH264Frame {
            width: 1280,
            height: 720,
            seq: 2,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41]),
        });
        store.store_h264(EncodedH264Frame {
            width: 1280,
            height: 720,
            seq: 3,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65, 0xaa]),
        });
        store.store_h264(EncodedH264Frame {
            width: 1280,
            height: 720,
            seq: 4,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 0xbb]),
        });

        let (pkt, seq, needs_kf) = store.encode_next_h264_packet(1);
        assert!(!needs_kf);
        assert_eq!(seq, 3, "must jump directly to newer IDR seq=3 instead of stale seq=2");
        assert!(!pkt.is_empty());

        let (_, next_seq, _) = store.encode_next_h264_packet(3);
        assert_eq!(next_seq, 4);
    }

    #[test]
    fn h264_store_retries_pli_after_cooldown_instead_of_permanently_deadlocking() {
        let store = LatestRemoteFrameStore::default();
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 10,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65]),
        });
        let (_, delivered, _) = store.encode_next_h264_packet(0);
        assert_eq!(delivered, 10);

        // seq=11 dropped; seq=12 P-frame arrives and ages past STRIPED_REORDER_GRACE
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 12,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41]),
        });
        if let Ok(mut hq) = store.h264_queue.lock() {
            for (f, ts) in hq.iter_mut() {
                if f.seq > 10 {
                    *ts = Instant::now() - Duration::from_millis(300);
                }
            }
        }

        let (pkt1, seq1, pli1) = store.encode_next_h264_packet(10);
        assert!(pkt1.is_empty());
        assert_eq!(seq1, 10);
        assert!(pli1, "first expired gap must emit PLI");

        // Immediate follow-up within 200ms cooldown does not spam PLI
        let (_, _, pli2) = store.encode_next_h264_packet(10);
        assert!(!pli2, "immediate follow-up within 200ms should be rate-limited");

        // Backdate last_pli_gap past 200ms -> MUST re-emit PLI so stream can never deadlock!
        if let Ok(mut g) = store.last_pli_gap.lock() {
            *g = Some((10, Instant::now() - Duration::from_millis(250)));
        }
        let (_, _, pli3) = store.encode_next_h264_packet(10);
        assert!(pli3, "persistent gap after 200ms MUST retry PLI instead of deadlocking");
    }

    #[test]
    fn h264_store_sub10ms_udp_single_packet_pli_and_multipacket_reasm_grace() {
        let store = LatestRemoteFrameStore::default();
        assert!(!store.is_striped_tcp_mode());
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 20,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65]),
        });
        let (_, delivered, _) = store.encode_next_h264_packet(0);
        assert_eq!(delivered, 20);
        assert_eq!(store.last_delivered_h264_seq(), 20);

        // Case 1: Single-packet P-frame seq=21 dropped, seq=22 arrives (`hq.len() == 1`, `reasm == 0`).
        // Fresh arrival (<10ms) holds briefly; at >=10ms emits PLI without blanking last_seq=20.
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 22,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 22]),
        });
        let (_, hold_seq, early_pli) = store.encode_next_h264_packet(20);
        assert_eq!(hold_seq, 20);
        assert!(!early_pli);

        // Once a second newer P-frame seq=23 arrives (`hq.len() >= 2`, `reasm == 0`), 0ms immediate PLI fires!
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 23,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 23]),
        });
        let (empty_pkt, kept_seq, imm_pli) = store.encode_next_h264_packet(20);
        assert!(empty_pkt.is_empty());
        assert_eq!(kept_seq, 20);
        assert!(imm_pli, "2 newer frames with 0 reassembly state must trigger 0ms immediate PLI");

        // Case 2: Multi-packet frame seq=25 actively reassembling (`reasm_oldest_inflight_seq == 25`)
        // must wait 35ms for 1-RTT NACK/RTX even when `hq.len() >= 2`!
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 24,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65]),
        });
        let (_, d24, _) = store.encode_next_h264_packet(20);
        assert_eq!(d24, 24);
        store.set_reasm_oldest_inflight_seq(25);
        for s in [26u32, 27] {
            store.store_h264(EncodedH264Frame {
                width: 1920,
                height: 1080,
                seq: s,
                rotation_deg: 0,
                keyframe: false,
                is_hevc: false,
                is_av1: false,
                is_vp9: false,
                yuv444: false,
                hybrid_prefix: None,
                annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, s as u8]),
            });
        }
        if let Ok(mut hq) = store.h264_queue.lock() {
            for (f, ts) in hq.iter_mut() {
                if f.seq > 24 {
                    *ts = Instant::now() - Duration::from_millis(18);
                }
            }
        }
        let (_, _, reasm_wait_pli) = store.encode_next_h264_packet(24);
        assert!(!reasm_wait_pli, "active multi-packet reassembly within 35ms must not emit PLI");
        if let Ok(mut hq) = store.h264_queue.lock() {
            for (f, ts) in hq.iter_mut() {
                if f.seq > 24 {
                    *ts = Instant::now() - Duration::from_millis(40);
                }
            }
        }
        let (_, _, reasm_exp_pli) = store.encode_next_h264_packet(24);
        assert!(reasm_exp_pli, "multi-packet reassembly exceeding 35ms must emit PLI");

        // Case 3: Striped TCP mode holds for 160ms across parallel TCP lanes
        store.set_reasm_oldest_inflight_seq(0);
        store.set_striped_tcp_mode(true);
        if let Ok(mut g) = store.last_pli_gap.lock() {
            *g = None;
        }
        if let Ok(mut hq) = store.h264_queue.lock() {
            for (f, ts) in hq.iter_mut() {
                if f.seq > 24 {
                    *ts = Instant::now() - Duration::from_millis(60);
                }
            }
        }
        let (_, _, tcp_hold_pli) = store.encode_next_h264_packet(24);
        assert!(!tcp_hold_pli, "striped TCP mode must wait 160ms before PLI");
    }

    #[test]
    fn h264_store_bypass_bridge_delivers_only_when_tile_seqs_are_contiguous() {
        let store = LatestRemoteFrameStore::default();
        store.set_striped_tcp_mode(true);

        let make_tile_payload = |ref_seq: u32| -> Vec<u8> {
            let mut p = vec![0u8; 8];
            p[2..6].copy_from_slice(&ref_seq.to_le_bytes());
            p
        };

        // Case 1: Keyframe seq=1 -> tile bypass seq=2, 3 -> P-frame seq=4 with HYBRID_COLOR_FLAG_BYPASS_BRIDGE.
        // Every intervening sequence number is accounted for, so seq=4 delivers immediately with 0 PLI.
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65]),
        });
        let (_, d1, pli1) = store.encode_next_h264_packet(0);
        assert_eq!(d1, 1);
        assert!(!pli1);

        store.push_live_tile_ext_packet(
            kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2,
            &make_tile_payload(2),
        );
        store.push_live_tile_ext_packet(
            kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2,
            &make_tile_payload(3),
        );
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 4,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: Some(crate::gfx_hybrid::OwnedHybridVideoPrefix {
                color_flags: kuku_proto::HYBRID_COLOR_FLAG_BYPASS_BRIDGE,
                grid_cols: 4,
                dirty_tile_bitmap: vec![0x01],
            }),
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 4]),
        });
        let (pkt4, d4, pli4) = store.encode_next_h264_packet(1);
        assert!(!pkt4.is_empty(), "contiguous bypass bridge must deliver P-frame immediately");
        assert_eq!(d4, 4);
        assert!(!pli4, "contiguous bypass bridge must not trigger PLI");

        // Case 2: seq=5 missing (real dropped P-frame), only tile seq=6 arrives -> P-frame seq=7 MUST withhold & emit PLI.
        store.push_live_tile_ext_packet(
            kuku_proto::EXT_ID_GFX_TILE_PATCH_BATCH_V2,
            &make_tile_payload(6),
        );
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 7,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: Some(crate::gfx_hybrid::OwnedHybridVideoPrefix {
                color_flags: kuku_proto::HYBRID_COLOR_FLAG_BYPASS_BRIDGE,
                grid_cols: 4,
                dirty_tile_bitmap: vec![0x01],
            }),
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 7]),
        });
        if let Ok(mut hq) = store.h264_queue.lock() {
            for (f, ts) in hq.iter_mut() {
                if f.seq == 7 {
                    *ts = Instant::now() - Duration::from_millis(200);
                }
            }
        }
        let (pkt7, kept7, pli7) = store.encode_next_h264_packet(4);
        assert!(pkt7.is_empty(), "real dropped P-frame must still be withheld even with bypass flag");
        assert_eq!(kept7, 4);
        assert!(pli7, "real dropped P-frame past reorder grace must emit PLI");
    }

    #[test]
    fn non_destructive_h264_ring_serves_concurrent_readers_and_injects_cached_sps_pps_on_resubscribe() {
        let store = LatestRemoteFrameStore::default();
        let idr_with_sps_pps = vec![
            0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28, // SPS (nal_type = 7)
            0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80, // PPS (nal_type = 8)
            0, 0, 0, 1, 0x65, 0x88, 0x84, 0x21, // IDR (nal_type = 5)
        ];
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(idr_with_sps_pps),
        });
        for seq in 2..=41u32 {
            store.store_h264(EncodedH264Frame {
                width: 1920,
                height: 1080,
                seq,
                rotation_deg: 0,
                keyframe: false,
                is_hevc: false,
                is_av1: false,
                is_vp9: false,
                yuv444: false,
                hybrid_prefix: None,
                annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, seq as u8]),
            });
        }

        // Reader 1 drains seq=1..=41
        let mut r1_seq = 0u32;
        for expected in 1..=41u32 {
            let (pkt, next_seq, needs_kf) = store.encode_next_h264_packet(r1_seq);
            assert!(!needs_kf);
            assert!(!pkt.is_empty());
            assert_eq!(next_seq, expected);
            if expected == 1 {
                let flags = u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]);
                assert_eq!(flags & 1, 1, "first packet must be marked keyframe");
            }
            r1_seq = next_seq;
        }
        assert_eq!(r1_seq, 41);

        // Reader 2 (second window / reconnected frame_ws at last_seq=0) reads the exact same GOP
        // non-destructively with 0 P-frame gaps!
        let mut r2_seq = 0u32;
        for expected in 1..=41u32 {
            let (pkt, next_seq, needs_kf) = store.encode_next_h264_packet(r2_seq);
            assert!(!needs_kf, "non-destructive GOP must not report missing keyframe at {expected}");
            assert!(!pkt.is_empty());
            assert_eq!(next_seq, expected, "Reader 2 must see 0 P-frame gaps");
            r2_seq = next_seq;
        }

        // Evict initial IDR past MAX_NON_DESTRUCTIVE_H264_RING (96): fresh reader at last_seq=0
        // MUST NOT receive an orphan P-frame and MUST request a keyframe immediately, while
        // existing Reader 1 continues seamlessly.
        for seq in 42..=145u32 {
            store.store_h264(EncodedH264Frame {
                width: 1920,
                height: 1080,
                seq,
                rotation_deg: 0,
                keyframe: false,
                is_hevc: false,
                is_av1: false,
                is_vp9: false,
                yuv444: false,
                hybrid_prefix: None,
                annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, (seq & 0xff) as u8]),
            });
            let (pkt, next_seq, needs_kf) = store.encode_next_h264_packet(r1_seq);
            assert!(!needs_kf);
            assert!(!pkt.is_empty());
            assert_eq!(next_seq, seq);
            r1_seq = next_seq;
        }
        let (orphan_pkt, boot_seq, boot_needs_kf) = store.encode_next_h264_packet(0);
        assert!(orphan_pkt.is_empty(), "must NEVER feed orphan P-frame to fresh VideoDecoder");
        assert_eq!(boot_seq, 0);
        assert!(boot_needs_kf, "evicted IDR must immediately request a fresh keyframe");

        // Re-subscribe clears stale P-frames while preserving cached SPS/PPS so even a bare IDR
        // slice (without inline SPS/PPS) is automatically enriched with SPS+PPS!
        store.prepare_for_resubscribe(true);
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65, 0x99, 0xaa]),
        });
        let (kf_pkt, kf_seq, kf_pli) = store.encode_next_h264_packet(0);
        assert!(!kf_pli);
        assert_eq!(kf_seq, 1);
        let nalus = split_annex_b_nalus(&kf_pkt[20..]);
        let nal_types: Vec<u8> = nalus.iter().map(|n| n[0] & 0x1f).collect();
        assert_eq!(
            nal_types,
            vec![7, 8, 5],
            "re-subscribed IDR must carry cached SPS (7) + PPS (8) + IDR (5)"
        );
    }

    #[test]
    fn frame_store_stream_epoch_and_restarted_keyframe_recover_from_high_prior_seq() {
        let store = LatestRemoteFrameStore::default();
        let epoch0 = store.stream_epoch();

        // Seed initial high-sequence GOP (`14_999`, `15_000`)
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 14_999,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![
                0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0, 0, 0, 1, 0x68, 0xee, 0x3c, 0x80, 0, 0, 0,
                1, 0x65, 0x11,
            ]),
        });
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 15_000,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 0x22]),
        });

        let (_, s1, _) = store.encode_next_h264_packet(0);
        assert_eq!(s1, 14_999);
        let (_, s2, _) = store.encode_next_h264_packet(s1);
        assert_eq!(s2, 15_000);

        // Spontaneous host encoder restart (`seq = 1` IDR + `seq = 2` P-frame) without client clear:
        // must evict stale `15_000` (never poisoned by `15_000 >= 1`), advance `stream_epoch`, and
        // deliver `seq = 1, 2` even when caller passes stale `last_seq = 15_000`!
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65, 0x33]),
        });
        assert!(
            store.stream_epoch() > epoch0,
            "spontaneous sequence-restart IDR must bump stream_epoch"
        );
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 2,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 0x44]),
        });

        assert!(store.has_ready_h264_after(15_000));
        let (pkt1, next1, pli1) = store.encode_next_h264_packet(15_000);
        assert!(!pli1);
        assert!(!pkt1.is_empty());
        assert_eq!(next1, 1);

        let (pkt2, next2, pli2) = store.encode_next_h264_packet(next1);
        assert!(!pli2);
        assert!(!pkt2.is_empty());
        assert_eq!(next2, 2);

        // Explicit `prepare_for_resubscribe` also advances `stream_epoch` deterministically
        let prev_epoch = store.stream_epoch();
        store.prepare_for_resubscribe(true);
        assert_eq!(store.stream_epoch(), prev_epoch + 1);
    }

    #[test]
    fn parse_loopback_forward_bind_ip_enforces_strict_loopback_redline() {
        for valid in [
            "",
            "localhost",
            "LOCALHOST",
            "[localhost]",
            "127.0.0.1",
            "127.0.0.42",
            "::1",
            "[::1]",
            "::ffff:127.0.0.1",
            "[::ffff:127.0.0.1]",
        ] {
            let ip = parse_loopback_forward_bind_ip(valid)
                .unwrap_or_else(|e| panic!("expected {valid:?} to parse as loopback: {e}"));
            assert!(ip.is_loopback(), "{valid:?} must canonicalize to loopback");
        }

        for blocked in [
            "0.0.0.0",
            "::",
            "[::]",
            "::ffff:0.0.0.0",
            "::ffff:192.168.1.5",
            "192.168.1.5",
            "10.0.0.1",
            "8.8.8.8",
            "evil.example.com",
            "[::1",
        ] {
            let err = parse_loopback_forward_bind_ip(blocked)
                .expect_err("non-loopback bind_ip must be rejected");
            assert_eq!(
                err,
                "INVALID_ARGUMENT: local port forward bind_ip must be a loopback address (127.0.0.1 or ::1)"
            );
        }
    }

    #[tokio::test]
    async fn connect_probe_with_handoff_validates_token_and_forwards_control_events() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct HandoffClientTestHost {
            host_id: String,
            staging: std::path::PathBuf,
            token_consumed: AtomicBool,
        }

        impl crate::server::RemoteHostBackend for HandoffClientTestHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "ClientHandoffHost".into(), "macos".into())
            }
            fn host_app_version(&self) -> Option<String> {
                Some("0.1.8.0071".into())
            }
            fn supports_remote_ota(&self) -> bool {
                true
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("112233")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "112233",
                ))
            }
            fn verify_and_consume_handoff_token(
                &self,
                token: &str,
                controller_pubkey_hex: Option<&str>,
                client_id: &str,
            ) -> bool {
                token == "valid_handoff_once"
                    && client_id == "ctrl-client-test"
                    && controller_pubkey_hex.is_some()
                    && !self.token_consumed.swap(true, Ordering::SeqCst)
            }
            fn enqueue_check_remote_self_update(
                &self,
            ) -> Option<tokio::sync::oneshot::Receiver<Result<KrpRpcMessage, (String, String)>>> {
                let (tx, rx) = tokio::sync::oneshot::channel();
                let _ = tx.send(Ok(KrpRpcMessage::RemoteSelfUpdateStatus {
                    current_version: "0.1.8.0071".into(),
                    latest_version: Some("0.1.8.0072".into()),
                    update_mode: "ui_hot".into(),
                    stage: "available".into(),
                    percent: 0,
                    file_size_bytes: 512_000,
                    changelog: None,
                    detail: String::new(),
                }));
                Some(rx)
            }
            fn staging_dir(&self) -> std::path::PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![]
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Ok("c".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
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
                _: &str,
            ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        let stage_dir = std::env::temp_dir().join(format!(
            "kuku_cli_hoff_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&stage_dir);
        let host_id = format!("host-cli-hoff-{}", uuid::Uuid::new_v4().simple());
        let backend: Arc<dyn crate::server::RemoteHostBackend> = Arc::new(HandoffClientTestHost {
            host_id: host_id.clone(),
            staging: stage_dir.clone(),
            token_consumed: AtomicBool::new(false),
        });
        let (shut_tx, shut_rx) = watch::channel(false);
        let krp_port =
            crate::server::spawn_krp_host_server("127.0.0.1:0", backend, shut_rx).unwrap();
        let endpoint = format!("127.0.0.1:{krp_port}");

        // Invalid token with allow_pin_prompt_on_mismatch=false must fail as KrpError::Unauthorized
        let bad_err = match KrpRemoteClient::connect_probe_with_handoff(
            &endpoint,
            Some(&host_id),
            "ctrl-client-test",
            "CliHandoff",
            None,
            None,
            None,
            None,
            false,
            Some("wrong_tok"),
            5,
        )
        .await
        {
            Ok(_) => panic!("wrong handoff token without PIN must fail"),
            Err(e) => e,
        };
        assert!(
            matches!(bad_err, KrpError::Unauthorized(_)),
            "expected KrpError::Unauthorized, got {bad_err:?}"
        );

        // Valid single-use token bypasses PIN completely
        let cli = KrpRemoteClient::connect_probe_with_handoff(
            &endpoint,
            Some(&host_id),
            "ctrl-client-test",
            "CliHandoff",
            None,
            None,
            None,
            None,
            false,
            Some("valid_handoff_once"),
            5,
        )
        .await
        .expect("valid handoff token must bypass PIN");
        assert_eq!(cli.host_app_version().as_deref(), Some("0.1.8.0071"));
        assert!(cli.supports_remote_ota());

        let mut ev_rx = cli.subscribe_control_events();
        let res = cli
            .check_remote_self_update()
            .await
            .expect("check_remote_self_update");
        assert!(matches!(
            res,
            KrpRpcMessage::RemoteSelfUpdateStatus {
                ref update_mode,
                ..
            } if update_mode == "ui_hot"
        ));
        let forwarded = tokio::time::timeout(Duration::from_secs(2), ev_rx.recv())
            .await
            .expect("RemoteSelfUpdateStatus forwarded to control_events_tx")
            .expect("broadcast recv ok");
        assert!(matches!(
            forwarded,
            KrpRpcMessage::RemoteSelfUpdateStatus {
                ref update_mode,
                ..
            } if update_mode == "ui_hot"
        ));

        cli.disconnect();
        let _ = shut_tx.send(true);
        let _ = fs::remove_dir_all(&stage_dir);
    }

    #[test]
    fn bounded_annex_b_scanner_and_zero_copy_magic_parts_preserve_inline_param_sets_and_arc_identity() {
        let store = LatestRemoteFrameStore::default();

        // 1. Standalone CODEC_CONFIG (SPS + PPS, no VCL) is cached without queuing a frame
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 1,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![
                0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x1f, 0, 0, 0, 1, 0x68, 0xce, 0x3c, 0x80,
            ]),
        });
        assert!(store.take_latest_magic_h264_parts(0).is_none());

        // 2. Bare IDR slice auto-injects cached SPS/PPS
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 2,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65, 0x88, 0x10]),
        });
        let (seq_idr, hdr_idr, payload_idr) =
            store.take_latest_magic_h264_parts(0).expect("IDR parts");
        assert_eq!(seq_idr, 2);
        let (legacy_pkt, legacy_seq, _) = store.encode_next_h264_packet(0);
        assert_eq!(legacy_seq, 2);
        assert_eq!(&legacy_pkt[..20], &hdr_idr[..]);
        assert_eq!(&legacy_pkt[20..], payload_idr.as_slice());

        // 3. P-frame with >2048B SEI prefix is retained with zero-copy Arc identity
        let mut large_sei_p = vec![0, 0, 0, 1, 0x06, 0x05];
        large_sei_p.resize(2600, 0xaa);
        large_sei_p.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x99]);
        let p_arc = Arc::new(large_sei_p);
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 3,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::clone(&p_arc),
        });
        let (seq_p, _hdr_p, got_arc) = store
            .take_latest_magic_h264_parts(2)
            .expect("P-frame parts");
        assert_eq!(seq_p, 3);
        assert!(
            Arc::ptr_eq(&p_arc, &got_arc),
            "zero-copy P-frame parts must share the exact underlying Arc<Vec<u8>>"
        );

        // 4. Inline mid-stream SPS/PPS update on non-keyframe refreshes cached SPS/PPS for next bare IDR
        store.store_h264(EncodedH264Frame {
            width: 2560,
            height: 1440,
            seq: 4,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![
                0, 0, 0, 1, 0x67, 0x64, 0x00, 0x32, // updated SPS
                0, 0, 0, 1, 0x68, 0xee, 0x06, 0xf2, // updated PPS
                0, 0, 0, 1, 0x41, 0x77,
            ]),
        });
        store.store_h264(EncodedH264Frame {
            width: 2560,
            height: 1440,
            seq: 5,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65, 0x55]),
        });
        let (seq5, _hdr5, payload5) = store
            .take_latest_magic_h264_parts(4)
            .expect("updated IDR parts");
        assert_eq!(seq5, 5);
        let nalus5 = split_annex_b_nalus(&payload5);
        assert_eq!(nalus5[0], &[0x67, 0x64, 0x00, 0x32]);
        assert_eq!(nalus5[1], &[0x68, 0xee, 0x06, 0xf2]);
    }

    #[tokio::test]
    async fn e2ee_handshake_fails_fast_on_plaintext_and_classifies_close_4402_4408() {
        // 1. Unit verify close code classification
        let mut p_4402 = 4402u16.to_be_bytes().to_vec();
        p_4402.extend_from_slice(b"relay_points_exhausted");
        assert_eq!(
            classify_ws_close_during_handshake(&p_4402, "E2EE handshake"),
            "RELAY_QUOTA_EXCEEDED: relay_points_exhausted"
        );

        let mut p_4408 = 4408u16.to_be_bytes().to_vec();
        p_4408.extend_from_slice(b"relay_host_join_timeout");
        assert_eq!(
            classify_ws_close_during_handshake(&p_4408, "E2EE handshake"),
            "REMOTE_RPC_TIMED_OUT: waiting for remote host relay handshake timed out"
        );

        // 2. Live fail-fast rejection (0ms, << 1s) if a misbehaving peer sends plaintext Text during E2EE wait
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let (sock, _) = listener.accept().await.unwrap();
            let (_path, mut raw, _leftover) =
                crate::ws::accept_ws_upgrade_with_leftover(sock).await.unwrap();
            let _ = crate::ws::write_ws_frame(&mut raw, 0x1, b"{\"type\":\"welcome\"}", false).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        });

        let t0 = Instant::now();
        let err = KrpRemoteClient::connect_with_account(
            &addr.to_string(),
            "TestCtrl",
            "macos",
            None,
            None,
            None,
        )
        .await
        .err()
        .expect("plaintext frame during E2EE handshake must fail immediately");
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "plaintext downgrade attempt must fail fast without waiting for timeout"
        );
        assert!(
            err.contains("E2EE_REQUIRED: rejected unencrypted plaintext frame during E2EE handshake"),
            "unexpected error: {err}"
        );
        srv.abort();
    }

    #[test]
    fn latest_seq_stops_at_gop_gap_and_post_activation_udp_drought_ignores_idle_silence() {
        let store = LatestRemoteFrameStore::default();
        store.store_h264(EncodedH264Frame {
            width: 1280,
            height: 720,
            seq: 7368,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![
                0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28, 0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80, 0, 0, 0, 1,
                0x65, 0x88,
            ]),
        });
        for seq in [7369u32, 7370] {
            store.store_h264(EncodedH264Frame {
                width: 1280,
                height: 720,
                seq,
                rotation_deg: 0,
                keyframe: false,
                is_hevc: false,
                is_av1: false,
                is_vp9: false,
                yuv444: false,
                hybrid_prefix: None,
                annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, seq as u8]),
            });
        }
        let mut cursor = 0u32;
        for expected in 7368..=7370u32 {
            let (pkt, next_seq, _) = store.encode_next_h264_packet(cursor);
            assert!(!pkt.is_empty());
            assert_eq!(next_seq, expected);
            cursor = next_seq;
        }
        assert_eq!(store.latest_seq(), Some(7370));

        // Drop P-frame 7371 and buffer orphan P-frames 7372..=7387:
        // `latest_seq()` MUST stay at deliverable frontier `7370` (not `7387`!).
        for seq in 7372..=7387u32 {
            store.store_h264(EncodedH264Frame {
                width: 1280,
                height: 720,
                seq,
                rotation_deg: 0,
                keyframe: false,
                is_hevc: false,
                is_av1: false,
                is_vp9: false,
                yuv444: false,
                hybrid_prefix: None,
                annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, (seq & 0xff) as u8]),
            });
        }
        assert_eq!(
            store.latest_seq(),
            Some(7370),
            "orphan P-frames behind GOP gap must not inflate latest_seq above deliverable frontier"
        );

        // Once missing frame 7371 arrives, the whole contiguous run 7370..=7387 becomes deliverable
        store.store_h264(EncodedH264Frame {
            width: 1280,
            height: 720,
            seq: 7371,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 0x71]),
        });
        assert_eq!(store.latest_seq(), Some(7387));

        // Post-activation UDP drought breaker: idle silence and a single isolated fragment
        // followed by a static desktop must NOT demote, while continuous partial fragments
        // spanning >= 1.0s since `first_orphan_frag_ms` and still arriving within 1.2s MUST demote.
        assert!(!should_demote_udp_on_post_activation_drought(
            5_000, 500, 500, 1_000, 1_000, 0, 0, 0
        ));
        assert!(!should_demote_udp_on_post_activation_drought(
            3_400, 500, 500, 1_000, 2_500, 2_500, 0, 0
        ));
        assert!(should_demote_udp_on_post_activation_drought(
            3_500, 500, 500, 1_000, 2_500, 1_500, 0, 0
        ));
        assert!(!should_demote_udp_on_post_activation_drought(
            102_700, 50_000, 50_000, 100_000, 100_024, 100_024, 0, 0
        ));
        assert!(!should_demote_udp_on_post_activation_drought(
            102_600, 50_000, 50_000, 100_000, 101_200, 100_100, 0, 0
        ));
        assert!(should_demote_udp_on_post_activation_drought(
            102_600, 50_000, 50_000, 100_000, 102_400, 101_400, 0, 0
        ));
        // Regression (fb_c490d30b / fb_60069de3): after a 15s idle desktop pause, receiving the
        // first fragment of a new frame does NOT trigger `frag_drought`; only sustained incomplete
        // fragments >= 1s after `first_orphan_frag_ms` trigger it. Stale `first_orphan_frag_ms < last_v_ms`
        // must also never trigger demotion.
        assert!(!should_demote_udp_on_post_activation_drought(
            16_050, 500, 500, 1_000, 16_000, 16_000, 0, 0
        ));
        assert!(!should_demote_udp_on_post_activation_drought(
            17_000, 500, 500, 1_000, 16_900, 16_000, 0, 0
        ));
        assert!(should_demote_udp_on_post_activation_drought(
            17_100, 500, 500, 1_000, 17_000, 16_000, 0, 0
        ));
        assert!(!should_demote_udp_on_post_activation_drought(
            16_100, 500, 500, 1_000, 16_000, 800, 0, 0
        ));
        // Healthy UDP reset window is 60s so flapping VPN/TUN links back off round=1 -> 2 -> 3.
        assert_eq!(CLIENT_UDP_HEALTHY_RESET_MS, 60_000);
        let mut dt = UdpDemoteRecoveryTrack::default();
        let (r1, _) = dt.on_demote(false, 1_000);
        assert_eq!(r1, 1);
        assert!(!dt.on_healthy_udp_frame(16_000, 2_000));
        assert_eq!(dt.demote_round, 1);
        assert!(!dt.on_healthy_udp_frame(61_999, 2_000));
        assert!(dt.on_healthy_udp_frame(62_000, 2_000));
        assert_eq!(dt.demote_round, 0);
        // Sustained post-activation UDP silence (`now - last_v >= 3000ms`) with active input/PLI
        // requests after `last_v_ms` MUST demote, while idle silence (`last_req_ms <= last_v_ms`) does not.
        assert!(!should_demote_udp_on_post_activation_drought(
            5_000, 500, 500, 1_000, 1_000, 0, 900, 0
        ));
        assert!(should_demote_udp_on_post_activation_drought(
            4_100, 500, 500, 1_000, 1_000, 0, 2_200, 0
        ));
        // Fresh input/PLI (`now - last_req < 1500ms`) on an otherwise static desktop must NOT
        // trigger spurious `active_silence` UDP->TCP demotion (regression for fb_17b474b3).
        assert!(!should_demote_udp_on_post_activation_drought(
            6_280, 500, 500, 2_338, 2_240, 0, 6_200, 0
        ));
        assert!(should_demote_udp_on_post_activation_drought(
            7_800, 500, 500, 2_338, 2_240, 0, 6_200, 0
        ));
        // Once host moves video onto the reliable stream (`last_tcp_v_ms > last_v_ms` and recent),
        // client must NOT trigger spurious `active_silence` drought or loss-hint PLIs!
        assert!(!should_demote_udp_on_post_activation_drought(
            4_100, 500, 500, 1_000, 1_000, 0, 2_200, 4_050
        ));
        // Once reliable-stream frames arrive while UDP video has been silent >= 1s, clear `udp_active`.
        assert!(!should_clear_udp_active_on_reliable_video(
            1_500, 500, 0, 1_000, false, 1
        ));
        assert!(should_clear_udp_active_on_reliable_video(
            2_000, 500, 0, 1_000, false, 1
        ));
        assert!(should_clear_udp_active_on_reliable_video(
            2_000, 500, 0, 0, false, 1
        ));
        // `UDP_PKT_PROBE_ACK` must NOT flip `udp_active` back to `true` while reliable-stream
        // video is active or after a prior demote while TCP has delivered frames and UDP has not;
        // real UDP video packets or initial connect (`demote_round == 0 && last_tcp_v_ms == 0`) do.
        assert!(can_activate_udp_on_packet(false, 100, 0, 0, 0, 0, 0));
        assert!(can_activate_udp_on_packet(false, 100, 0, 0, 0, 80, 0));
        assert!(!can_activate_udp_on_packet(false, 10_000, 0, 0, 0, 80, 1));
        assert!(!can_activate_udp_on_packet(false, 4_100, 0, 500, 1_000, 4_050, 0));
        assert!(!can_activate_udp_on_packet(false, 4_100, 0, 0, 1_000, 4_050, 1));
        assert!(can_activate_udp_on_packet(true, 4_100, 0, 500, 1_000, 4_050, 1));
        assert!(can_activate_udp_on_packet(true, 10_000, 0, 0, 0, 80, 1));
        assert!(!can_activate_udp_on_packet(true, 4_100, 5_000, 500, 1_000, 4_050, 1));

        // When reliable TCP video is active after cooldown expires, lightweight recovery probes run
        // every 2s so Host clears any stale `rx_confirmed=false`, while cooldown / permanent demote
        // (`u64::MAX`) suppresses probes completely.
        assert!(!should_send_recovery_udp_probe(true, true, 2, 0, 4_000));
        assert!(!should_send_recovery_udp_probe(false, true, 2, 5_000, 4_000));
        assert!(!should_send_recovery_udp_probe(false, true, 2, u64::MAX, 4_000));
        assert!(should_send_recovery_udp_probe(false, true, 2, 3_000, 4_000));
        assert!(!should_send_recovery_udp_probe(false, true, 3, 3_000, 4_000));
        // When TCP reliable video is inactive, fill odd 1s/3s ticks between 4s rebinds.
        assert!(should_send_recovery_udp_probe(false, false, 1, 0, 4_000));
        assert!(!should_send_recovery_udp_probe(false, false, 2, 0, 4_000));

        // Receiving `UDP_PKT_PROBE_ACK` sends periodic `plain[8]=1` keepalive confirms while
        // `udp_active && !is_demoted` (>= 1s throttle), and also sends throttled (>= 2s)
        // recovery confirms while `!udp_active && reliable_active && !is_demoted` so a
        // host-initiated UDP demotion can recover after cooldown without deadlocking on
        // `slot.rx_confirmed = false`.
        assert!(should_send_probe_ack_rx_confirm(true, false, false, 2_000, 0));
        assert!(!should_send_probe_ack_rx_confirm(true, false, false, 2_500, 2_000));
        assert!(should_send_probe_ack_rx_confirm(true, false, false, 3_000, 2_000));
        assert!(!should_send_probe_ack_rx_confirm(false, false, false, 3_000, 0));
        assert!(should_send_probe_ack_rx_confirm(false, true, false, 3_000, 0));
        assert!(!should_send_probe_ack_rx_confirm(false, true, false, 4_500, 3_000));
        assert!(should_send_probe_ack_rx_confirm(false, true, false, 5_000, 3_000));
        assert!(!should_send_probe_ack_rx_confirm(true, false, true, 3_000, 0));
        assert!(!should_send_probe_ack_rx_confirm(false, true, true, 3_000, 0));
        assert!(!should_send_probe_ack_rx_confirm(false, false, true, 3_000, 0));
    }

    #[test]
    fn same_target_resubscribe_with_zero_frames_preserves_udp_stall_ticks() {
        let mut track = UdpStallSubTrack::default();
        let disp0 = Some("display:0".to_owned());
        let disp1 = Some("display:1".to_owned());

        // Initial subscribe to display:0 resets & skips first tick
        assert!(track.on_tick(&disp0, 100, 0));
        assert_eq!(track.udp_video_stall_ticks, 0);

        // Simulate 3 stall ticks with zero UDP video frames received (`last_v_ms == 0`)
        assert!(!track.on_tick(&disp0, 100, 0));
        track.udp_video_stall_ticks = 3;
        track.strikes_for_sub = 3;

        // Re-subscribing to the SAME target (`display:0`) while `last_v_ms == 0` advances `sub_ms`,
        // which MUST NOT reset `udp_video_stall_ticks` or skip the tick.
        assert!(!track.on_tick(&disp0, 950, 0));
        assert_eq!(track.udp_video_stall_ticks, 3);
        assert_eq!(track.strikes_for_sub, 3);

        // Once frames have actually been received (`last_v_ms > 0`), a same-target resubscribe resets.
        assert!(track.on_tick(&disp0, 1400, 800));
        assert_eq!(track.udp_video_stall_ticks, 0);
        assert_eq!(track.strikes_for_sub, 0);

        // Switching to a different target (`display:1`) also resets even when `last_v_ms == 0`.
        track.udp_video_stall_ticks = 4;
        assert!(track.on_tick(&disp1, 1800, 0));
        assert_eq!(track.udp_video_stall_ticks, 0);
    }

    #[test]
    fn ws_ping_pong_timestamp_roundtrip_and_clamp() {
        let payload = encode_ws_ping_timestamp_ms(1_250);
        assert_eq!(payload.len(), 8);
        assert_eq!(decode_ws_pong_rtt_ms(&payload, 1_292), Some(42));
        // Sub-millisecond echo clamps up to 1ms
        assert_eq!(decode_ws_pong_rtt_ms(&payload, 1_250), Some(1));
        // Long stall clamps down to 5000ms
        assert_eq!(decode_ws_pong_rtt_ms(&payload, 15_000), Some(5000));
        // Non-8-byte or future-timestamp payloads are ignored
        assert_eq!(decode_ws_pong_rtt_ms(b"kp", 1_300), None);
        assert_eq!(decode_ws_pong_rtt_ms(&payload, 1_200), None);
    }

    #[tokio::test]
    async fn bind_loopback_tcp_listener_maps_addr_in_use_and_roundtrips_forward_info() {
        let first = bind_loopback_tcp_listener("127.0.0.1:0".parse().unwrap())
            .expect("ephemeral loopback bind must succeed");
        let port = first.local_addr().unwrap().port();
        let conflict = bind_loopback_tcp_listener(
            std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), port),
        )
        .expect_err("binding occupied port must fail");
        assert!(
            conflict.starts_with("LOCAL_PORT_OCCUPIED:"),
            "expected LOCAL_PORT_OCCUPIED, got: {conflict}"
        );
        drop(first);

        assert_eq!(
            parse_port_forward_error("TARGET_CONNECT_REFUSED: refused"),
            (
                "TARGET_CONNECT_REFUSED".to_owned(),
                "TARGET_CONNECT_REFUSED: refused".to_owned()
            )
        );
        assert_eq!(
            socks5_reply_code_for_tunnel_error("HOST_GUEST_BLOCKED", ""),
            0x02
        );
        assert_eq!(
            socks5_reply_code_for_tunnel_error("TARGET_CONNECT_REFUSED", ""),
            0x05
        );
        assert_eq!(
            socks5_reply_code_for_tunnel_error("TUNNEL_RESOLVE_FAILED", ""),
            0x04
        );

        let legacy_json = r#"{
            "tunnel_id":"fwd-1",
            "host_id":"h1",
            "target_id":"primary",
            "local_addr":"127.0.0.1:8080",
            "local_port":8080,
            "remote_host":"127.0.0.1",
            "remote_port":80,
            "active_streams":0,
            "total_connections":0,
            "bytes_tx":0,
            "bytes_rx":0,
            "created_at_ms":100
        }"#;
        let info: LocalPortForwardInfo = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(info.mode, "tcp");
        assert_eq!(info.origin, "cli");
        assert_eq!(info.max_streams, 32);
        assert!(info.rule_id.is_none());
        assert!(info.last_error_code.is_none());
    }

    #[test]
    fn initial_idr_delivered_even_when_trailing_pframe_has_gap() {
        let store = LatestRemoteFrameStore::default();
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 10,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x67, 0x42, 0x00, 0x1e, 0, 0, 0, 1, 0x65, 0x11]),
        });
        // Trailing P-frame `seq = 12` skips `seq = 11` (in-flight on another lane/UDP).
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 12,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x41, 0x22]),
        });

        assert!(
            store.has_ready_h264_after(0),
            "initial viewer must see ready IDR even if trailing P-frame has a gap"
        );
        let (pkt, next_seq, needs_kf) = store.encode_next_h264_packet(0);
        assert!(!needs_kf);
        assert!(!pkt.is_empty());
        assert_eq!(next_seq, 10);
    }

    #[test]
    fn udp_demotion_helpers_guard_rebind_and_drop() {
        assert!(!is_udp_video_demoted_at(0, 1_000));
        assert!(!should_skip_udp_rebind(0, 1_000));

        assert!(is_udp_video_demoted_at(21_000, 1_000));
        assert!(should_skip_udp_rebind(21_000, 1_000));
        assert!(!is_udp_video_demoted_at(21_000, 21_000));
        assert!(!should_skip_udp_rebind(21_000, 21_000));

        assert!(is_udp_video_demoted_at(u64::MAX, 9_999_999));
        assert!(should_skip_udp_rebind(u64::MAX, 9_999_999));
    }

    #[test]
    fn ever_received_decodable_frame_survives_prepare_for_resubscribe() {
        let store = LatestRemoteFrameStore::default();
        assert!(!store.ever_received_decodable_frame());

        // Parameter-set-only AU (no VCL) must NOT mark decodable frame received.
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 1,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28]),
        });
        assert!(!store.ever_received_decodable_frame());

        // Valid IDR marks ever_received_decodable_frame = true and survives resubscribe clear.
        store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 2,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0, 0, 0, 1, 0x65, 0x88, 0x84]),
        });
        assert!(store.ever_received_decodable_frame());
        store.prepare_for_resubscribe(true);
        assert!(!store.has_ready_h264_after(0));
        assert!(
            store.ever_received_decodable_frame(),
            "prepare_for_resubscribe(true) must NOT clear ever_received_decodable_frame"
        );

        // RGBA frame ingestion also marks ever_received_decodable_frame = true.
        let rgba_store = LatestRemoteFrameStore::default();
        assert!(!rgba_store.ever_received_decodable_frame());
        rgba_store.store(DecodedRemoteFrame {
            seq: 1,
            width: 2,
            height: 2,
            rotation_deg: 0,
            rgba: Arc::new(vec![255; 16]),
        });
        assert!(rgba_store.ever_received_decodable_frame());
    }

    #[test]
    fn client_udp_demote_cooldown_aligns_above_host_and_resets_after_healthy_udp() {
        // Host round-1 cooldown is 20s (secondary 25s); client round-1 is 30s so host exits first.
        let host_round1_ms = 20_000u64;
        let host_secondary_ms = 25_000u64;
        let client_r1 = compute_client_udp_demote_until_ms(false, 1_000, 1);
        assert_eq!(client_r1 - 1_000, 30_000);
        assert!(client_r1 - 1_000 > host_round1_ms);
        assert!(client_r1 - 1_000 > host_secondary_ms);

        // DirectP2p (!via_relay) escalates 30s -> 60s -> 120s -> 300s -> 600s -> latched u64::MAX.
        let mut track = UdpDemoteRecoveryTrack::default();
        let (r1, u1) = track.on_demote(false, 1_000);
        assert_eq!((r1, u1), (1, 31_000));
        let (r2, u2) = track.on_demote(false, 35_000);
        assert_eq!((r2, u2), (2, 95_000));
        let (r3, u3) = track.on_demote(false, 100_000);
        assert_eq!((r3, u3), (3, 220_000));
        let (r4, u4) = track.on_demote(false, 250_000);
        assert_eq!((r4, u4), (4, 550_000));
        let (r5, u5) = track.on_demote(false, 600_000);
        assert_eq!((r5, u5), (5, 1_200_000));
        let (r6, u6) = track.on_demote(false, 1_300_000);
        assert_eq!((r6, u6), (6, u64::MAX));

        // Consecutive UDP-loss PLI cadence backs off 180ms -> 400ms -> 800ms (`fb_23221c62`).
        assert_eq!(udp_loss_pli_interval_ms(0), 180);
        assert_eq!(udp_loss_pli_interval_ms(1), 400);
        assert_eq!(udp_loss_pli_interval_ms(2), 800);
        assert_eq!(udp_loss_pli_interval_ms(10), 800);
        assert!(!should_request_no_progress_pli(0, Duration::from_millis(0)));
        assert!(!should_request_no_progress_pli(2, Duration::from_millis(249)));
        assert!(!should_request_no_progress_pli(3, Duration::from_millis(39)));
        assert!(should_request_no_progress_pli(3, Duration::from_millis(40)));
        assert!(should_request_no_progress_pli(1, Duration::from_millis(250)));

        // WAN P2P (`fb_94ee07d0`, 70ms RTT): PLI interval scales with RTT and `no_progress`
        // waits for in-flight NACK/RTX (`>= 3 * RTT`) instead of firing at 40ms.
        assert_eq!(udp_loss_pli_interval_ms_for_rtt(0, 10), 180);
        assert_eq!(udp_loss_pli_interval_ms_for_rtt(0, 70), 450);
        assert_eq!(udp_loss_pli_interval_ms_for_rtt(1, 70), 900);
        assert_eq!(udp_loss_pli_interval_ms_for_rtt(2, 70), 1_600);
        assert!(!should_request_no_progress_pli_for_rtt(
            3,
            Duration::from_millis(120),
            70,
            true
        ));
        assert!(should_request_no_progress_pli_for_rtt(
            3,
            Duration::from_millis(220),
            70,
            true
        ));
        assert_eq!(LatestRemoteFrameStore::effective_udp_multipacket_reasm_grace_ms(10), 35);
        assert_eq!(LatestRemoteFrameStore::effective_udp_single_pkt_drop_grace_ms(10), 10);
        assert_eq!(LatestRemoteFrameStore::effective_pli_rate_limit_ms(10), 180);
        assert_eq!(LatestRemoteFrameStore::effective_udp_multipacket_reasm_grace_ms(60), 220);
        assert_eq!(LatestRemoteFrameStore::effective_udp_single_pkt_drop_grace_ms(60), 145);
        assert_eq!(LatestRemoteFrameStore::effective_pli_rate_limit_ms(60), 450);

        // Healthy continuous UDP frames < 60s keep demote_round; >= 60s reset demote_round to 0.
        assert!(!track.on_healthy_udp_frame(1_301_000, 1_300_500));
        assert_eq!(track.demote_round, 6);
        assert!(!track.on_healthy_udp_frame(1_359_000, 1_358_800));
        assert_eq!(track.demote_round, 6);
        assert!(track.on_healthy_udp_frame(1_360_500, 1_360_400));
        assert_eq!(track.demote_round, 0);

        // Next demotion after healthy reset starts at round 1 (30s) again.
        let (r_after_reset, u_after_reset) = track.on_demote(false, 450_000);
        assert_eq!((r_after_reset, u_after_reset), (1, 480_000));

        // Relay still demotes permanently on round 2.
        assert_eq!(compute_client_udp_demote_until_ms(true, 1_000, 1), 31_000);
        assert_eq!(compute_client_udp_demote_until_ms(true, 35_000, 2), u64::MAX);

        // Cold startup requires 10 ticks on non-macOS DirectP2p (~3.3s), 18 ticks on macOS DirectP2p
        // (~5.94s for CGVirtualDisplay + ScreenCaptureKit cold start), or 9 ticks on Relay (~3.0s);
        // otherwise 5 ticks.
        assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 0, 0, false), 10);
        assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 0, 0, true), 18);
        assert_eq!(pre_first_frame_stall_tick_limit(false, 1, 0, 0, false), 5);
        assert_eq!(pre_first_frame_stall_tick_limit(false, 1, 0, 0, true), 5);
        assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 10, 0, false), 5);
        assert_eq!(pre_first_frame_stall_tick_limit(false, 0, 10, 0, true), 5);
        assert_eq!(pre_first_frame_stall_tick_limit(true, 0, 0, 0, false), 9);
        assert_eq!(pre_first_frame_stall_tick_limit(true, 0, 0, 0, true), 9);
        assert_eq!(pre_first_frame_stall_tick_limit(true, 1, 0, 0, false), 5);
        assert!(should_skip_pre_first_frame_stall_tick(5_000, 4_000, 12, 10));
        assert!(!should_skip_pre_first_frame_stall_tick(5_000, 5_100, 12, 10));
        assert!(!should_skip_pre_first_frame_stall_tick(5_000, 4_000, 10, 10));
    }

    #[test]
    fn udp_demoted_to_tcp_never_sets_udp_loss_hint_on_keyframe_and_arrival_ignores_idle_pauses() {
        // 1. Demoted / inactive UDP must NEVER attach VIDEO_ACK_FLAG_UDP_LOSS_HINT
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            false, 0, 1_000, 1_000, 500, 1_200, 3_000
        ));
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            false, 31_000, 1_000, 1_000, 500, 1_200, 3_000
        ));
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            false, u64::MAX, 1_000, 1_000, 500, 1_200, 50_000
        ));
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 31_000, 1_000, 1_000, 500, 1_200, 3_000
        ));
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, u64::MAX, 1_000, 1_000, 500, 1_200, 50_000
        ));

        // Normal async capture warmup (< 1200ms) must NOT attach loss hint even if fragments started;
        // once fragments are observed >= 1200ms or after a 2200ms blackhole window, loss hint attaches.
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 500, 1_200, 1_300
        ));
        assert!(should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 500, 1_200, 2_200
        ));
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 500, 0, 2_200
        ));
        assert!(should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 500, 0, 3_200
        ));
        assert!(should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 2_000, 2_000, 3_600
        ));

        // 2. ClientRxArrivalStats accumulates bounded active inter-frame intervals (`gap_ms.min(80.0)`)
        //    so a 10-second static desktop pause does not collapse goodput to ~200 kbps.
        let mut stats = ClientRxArrivalStats::default();
        let t0 = Instant::now();
        let mut t = t0;
        for _ in 0..20 {
            stats.record(10_000, t); // 10 KB every 20ms = 4.0 Mbps active stream
            t += Duration::from_millis(20);
        }
        // Pause for 10 seconds (static screen), then receive one more 10 KB frame
        t += Duration::from_secs(10);
        stats.record(10_000, t);
        // Active duration was 19*20ms + 80ms = 460ms (>= 450ms); 210_000 bytes / 0.46s = ~3.65 Mbps!
        let est_bps = u64::from(stats.last_kbps_div8) * 8 * 1000;
        assert!(
            est_bps >= 3_000_000,
            "10s static pause must not drag rx goodput down to ~200 kbps (got {est_bps} bps)"
        );
    }

    #[test]
    fn dual_yuv444_frame_store_preserves_length_prefix_and_sets_magic_flag_0x04() {
        let store = LatestRemoteFrameStore::default();
        let main_au = [
            0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28, 0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80, 0, 0, 0, 1,
            0x65, 0x88, 0x84,
        ];
        let aux_au = [
            0, 0, 0, 1, 0x67, 0x42, 0xe0, 0x28, 0, 0, 0, 1, 0x68, 0xce, 0x38, 0x80, 0, 0, 0, 1,
            0x65, 0x99, 0xaa,
        ];
        let mut payload = Vec::new();
        payload.extend_from_slice(&(main_au.len() as u32).to_le_bytes());
        payload.extend_from_slice(&main_au);
        payload.extend_from_slice(&aux_au);

        store.store_h264(EncodedH264Frame {
            width: 2560,
            height: 1440,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: true,
            hybrid_prefix: None,
            annex_b: Arc::new(payload.clone()),
        });

        let (pkt, next_seq, needs_kf) = store.encode_next_h264_packet(0);
        assert!(!needs_kf);
        assert_eq!(next_seq, 1);
        let magic = u32::from_le_bytes([pkt[0], pkt[1], pkt[2], pkt[3]]);
        assert_eq!(magic, LIVE_H264_PACKET_MAGIC);
        let flags = u32::from_le_bytes([pkt[16], pkt[17], pkt[18], pkt[19]]);
        assert_eq!(flags & 0x01, 0x01, "keyframe bit must be set");
        assert_eq!(flags & 0x02, 0x00, "is_hevc bit must be clear");
        assert_eq!(flags & 0x04, 0x04, "yuv444 bit 0x04 must be set");
        assert_eq!(&pkt[20..], payload.as_slice(), "dual payload prefix must stay intact");
        let (parsed_m, parsed_a) =
            crate::h264_vt::parse_dual_yuv444_packet(&pkt[20..]).expect("dual packet must parse");
        assert_eq!(parsed_m, &main_au);
        assert_eq!(parsed_a, &aux_au);
    }

    #[test]
    fn udp_rtt_median_filter_rejects_single_spike_and_tracks_sustained_change() {
        let mut f = UdpRttMedianFilter::default();
        assert_eq!(f.record_rtt_us(600), 1);
        assert_eq!(f.record_rtt_us(3200), 2);
        assert_eq!(f.record_rtt_us(700), 1);
        // Sustained higher RTT shifts median once >= 2 samples reflect it
        assert_eq!(f.record_rtt_us(15_400), 3);
        assert_eq!(f.record_rtt_us(15_600), 15);
        assert_eq!(f.record_rtt_us(15_600), 16);
    }

    #[test]
    fn pushed_clipboard_bumps_on_new_remote_seq_even_with_identical_text() {
        let mut slot = (0u64, 0u64, String::new());
        assert!(record_pushed_clipboard_slot(&mut slot, "abc", 1));
        assert_eq!(read_pushed_clipboard_since(&slot, 0), Some((1, "abc".to_owned())));

        // Duplicate notification with same seq and same text must not bump.
        assert!(!record_pushed_clipboard_slot(&mut slot, "abc", 1));
        assert_eq!(read_pushed_clipboard_since(&slot, 1), None);

        // Re-copying identical text "abc" with a new remote seq=2 MUST bump pushed_clipboard_since.
        assert!(record_pushed_clipboard_slot(&mut slot, "abc", 2));
        assert_eq!(read_pushed_clipboard_since(&slot, 1), Some((2, "abc".to_owned())));

        // Legacy seq=0 updates still trigger when text changes, and ignore identical text.
        assert!(record_pushed_clipboard_slot(&mut slot, "xyz", 0));
        assert_eq!(read_pushed_clipboard_since(&slot, 2), Some((3, "xyz".to_owned())));
        assert!(!record_pushed_clipboard_slot(&mut slot, "xyz", 0));
        assert_eq!(read_pushed_clipboard_since(&slot, 3), None);
    }

    #[test]
    fn classify_direct_network_marks_virtual_and_different_wan_private_ips_as_non_lan() {
        let make_peer = |addr: &str, local_ip: Option<&str>, different_wan: bool| ConnectedPeer {
            addr: Some(addr.parse().expect("valid SocketAddr")),
            local_ip: local_ip.map(|s| s.parse().expect("valid IpAddr")),
            via_proxy: false,
            peer_different_wan: AtomicBool::new(different_wan),
            peer_same_wan: AtomicBool::new(false),
        };

        // NAT1 / VPN peer on a different WAN with private IP 192.168.20.240 must be Other (non-LAN),
        // even if the controller happens to have a colliding 192.168.20.x local IP.
        let diff_wan_priv = make_peer("192.168.20.240:17582", Some("192.168.20.10"), true);
        assert_eq!(
            diff_wan_priv.classify_direct_network(false, TransportPathKind::DirectP2p),
            Some(DirectNetwork::Other)
        );
        assert!(!DirectNetwork::Other.is_lan());

        // Different WAN peer over public unicast IPv4 remains DirectNetwork::Wan.
        let diff_wan_pub = make_peer("114.240.10.20:54321", Some("192.168.20.10"), true);
        assert_eq!(
            diff_wan_pub.classify_direct_network(false, TransportPathKind::DirectP2p),
            Some(DirectNetwork::Wan)
        );

        // Overlay mesh pools (`100.64.0.0/10`, `26.0.0.0/8`, `fd7a:115c::/32`) classify as DirectNetwork::Overlay;
        // Clash/Fake-IP and generic non-mesh ULAs classify as DirectNetwork::Other.
        for overlay_addr in [
            "100.64.12.9:17582",
            "26.12.34.56:17582",
            "[fd7a:115c:a1e0::12]:17582",
        ] {
            let p = make_peer(overlay_addr, None, false);
            let net = p.classify_direct_network(false, TransportPathKind::DirectP2p);
            assert_eq!(
                net,
                Some(DirectNetwork::Overlay),
                "overlay address {overlay_addr} must classify as DirectNetwork::Overlay"
            );
            assert_eq!(net.unwrap().as_str(), "overlay");
            assert!(!net.unwrap().is_lan());
        }
        for other_addr in ["198.18.0.2:17582", "[fd12:3456::1]:17582"] {
            let p = make_peer(other_addr, None, false);
            let net = p.classify_direct_network(false, TransportPathKind::DirectP2p);
            assert_eq!(
                net,
                Some(DirectNetwork::Other),
                "non-overlay virtual address {other_addr} must classify as DirectNetwork::Other"
            );
            assert!(!net.unwrap().is_lan());
        }

        // Loopback remains DirectNetwork::Lan; relay & proxy return None.
        let loopback = make_peer("127.0.0.1:17582", Some("127.0.0.1"), false);
        assert_eq!(
            loopback.classify_direct_network(false, TransportPathKind::DirectP2p),
            Some(DirectNetwork::Lan)
        );
        assert_eq!(
            loopback.classify_direct_network(true, TransportPathKind::OfficialRelay),
            None
        );
    }

    #[test]
    fn classify_direct_network_allows_verified_same_lan_via_local_tun_only_when_peer_same_wan() {
        let wlan_ip: IpAddr = "192.168.1.50".parse().unwrap();
        let fake_is_local_socket_peer = |peer: IpAddr, local: Option<IpAddr>| {
            let on_wlan_subnet = matches!(
                peer,
                IpAddr::V4(v4) if v4.octets()[0] == 192 && v4.octets()[1] == 168 && v4.octets()[2] == 1
            );
            on_wlan_subnet && local.is_none_or(|src| src == wlan_ip)
        };
        let fake_is_tun_ip = |ip: IpAddr| {
            crate::discovery::is_local_tun_interface_ip_with(
                ip,
                true,
                &["10.0.0.2".parse().unwrap()],
                &[std::net::Ipv4Addr::new(192, 168, 1, 50)],
            )
        };

        // Verified SameLan peer (`peer_same_wan = true`) forwarded through Android/desktop TUN
        // (`172.19.0.1`, `198.18.0.1`, or explicit `10.0.0.2` tun0) classifies as DirectNetwork::Lan.
        for tun_local in ["172.19.0.1", "198.18.0.1", "10.0.0.2"] {
            let peer = ConnectedPeer {
                addr: Some("192.168.1.100:17582".parse().unwrap()),
                local_ip: Some(tun_local.parse().unwrap()),
                via_proxy: false,
                peer_different_wan: AtomicBool::new(false),
                peer_same_wan: AtomicBool::new(true),
            };
            assert_eq!(
                peer.classify_direct_network_with(
                    false,
                    TransportPathKind::DirectP2p,
                    fake_is_local_socket_peer,
                    fake_is_tun_ip,
                ),
                Some(DirectNetwork::Lan),
                "verified SameLan peer via local TUN {tun_local} must classify as DirectNetwork::Lan"
            );
        }

        // Unverified / overlapping corporate VPN peer (`peer_same_wan = false`) through TUN MUST NOT
        // inherit DirectNetwork::Lan and stays DirectNetwork::RoutedLan.
        let unverified_vpn = ConnectedPeer {
            addr: Some("192.168.1.100:17582".parse().unwrap()),
            local_ip: Some("172.19.0.1".parse().unwrap()),
            via_proxy: false,
            peer_different_wan: AtomicBool::new(false),
            peer_same_wan: AtomicBool::new(false),
        };
        assert_eq!(
            unverified_vpn.classify_direct_network_with(
                false,
                TransportPathKind::DirectP2p,
                fake_is_local_socket_peer,
                fake_is_tun_ip,
            ),
            Some(DirectNetwork::RoutedLan)
        );

        // Verified SameLan flag with a peer on a genuinely different subnet still classifies as RoutedLan.
        let diff_subnet = ConnectedPeer {
            addr: Some("192.168.99.20:17582".parse().unwrap()),
            local_ip: Some("172.19.0.1".parse().unwrap()),
            via_proxy: false,
            peer_different_wan: AtomicBool::new(false),
            peer_same_wan: AtomicBool::new(true),
        };
        assert_eq!(
            diff_subnet.classify_direct_network_with(
                false,
                TransportPathKind::DirectP2p,
                fake_is_local_socket_peer,
                fake_is_tun_ip,
            ),
            Some(DirectNetwork::RoutedLan)
        );
    }

    #[test]
    fn session_media_diag_summary_formats_exact_pii_free_fields() {
        let line = format_session_media_diag_summary(
            "lan", true, 1, 18, 42, 12, 3, 7, 229, 28, 14, true,
        );
        assert_eq!(
            line,
            "net=lan udp_active=true udp_demote_round=1 live_rtt_ms=18 loss=42 nack=12 pli=3 fec_rec=7 orphan=229 no_prog=28 tcp_frames=14 via_tun=true"
        );
        let relay_line = format_session_media_diag_summary(
            "relay", false, 0, 45, 0, 0, 0, 0, 0, 0, 600, false,
        );
        assert_eq!(
            relay_line,
            "net=relay udp_active=false udp_demote_round=0 live_rtt_ms=45 loss=0 nack=0 pli=0 fec_rec=0 orphan=0 no_prog=0 tcp_frames=600 via_tun=false"
        );
    }

    #[test]
    fn pure_hover_udp_fast_path_keeps_clicks_drags_releases_and_relative_moves_reliable() {
        let last_buttons = AtomicU8::new(0);
        let hover_a = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0,
            x_or_dx: 100,
            y_or_dy: 200,
        };
        let hover_b = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 0,
            x_or_dx: 120,
            y_or_dy: 210,
        };
        let press_left = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 1,
            x_or_dx: 120,
            y_or_dy: 210,
        };
        let drag_left = KrpInputPacket::PointerMouse {
            relative: false,
            buttons: 1,
            x_or_dx: 140,
            y_or_dy: 230,
        };
        let rel_move = KrpInputPacket::PointerMouse {
            relative: true,
            buttons: 0,
            x_or_dx: 4,
            y_or_dy: -3,
        };

        assert!(update_and_classify_pure_hover_input(&hover_a, &last_buttons));
        assert!(update_and_classify_pure_hover_input(&hover_b, &last_buttons));
        assert!(!update_and_classify_pure_hover_input(&press_left, &last_buttons));
        assert!(!update_and_classify_pure_hover_input(&drag_left, &last_buttons));
        // Button release (1 -> 0) MUST stay on reliable TCP, never UDP.
        assert!(!update_and_classify_pure_hover_input(&hover_a, &last_buttons));
        // Subsequent hover (0 -> 0) returns to pure-hover UDP eligibility.
        assert!(update_and_classify_pure_hover_input(&hover_b, &last_buttons));
        // Relative deltas, ReleaseAll, and keyboard events stay on reliable TCP.
        assert!(!update_and_classify_pure_hover_input(&rel_move, &last_buttons));
        assert!(!update_and_classify_pure_hover_input(
            &KrpInputPacket::HidKey {
                usb_hid_usage: 0x04,
                pressed: true,
                modifiers: 0,
                lock_flags: 0,
            },
            &last_buttons
        ));
        assert!(!update_and_classify_pure_hover_input(
            &KrpInputPacket::ReleaseAll,
            &last_buttons
        ));
        assert!(update_and_classify_pure_hover_input(&hover_a, &last_buttons));

        assert!(can_use_udp_fast_path_for_hover(
            TransportPathKind::DirectP2p,
            true,
            0,
            1_000
        ));
        assert!(!can_use_udp_fast_path_for_hover(
            TransportPathKind::OfficialRelay,
            true,
            0,
            1_000
        ));
        assert!(!can_use_udp_fast_path_for_hover(
            TransportPathKind::SelfHostedRelay,
            true,
            0,
            1_000
        ));
        assert!(!can_use_udp_fast_path_for_hover(
            TransportPathKind::DirectP2p,
            false,
            0,
            1_000
        ));
        assert!(!can_use_udp_fast_path_for_hover(
            TransportPathKind::DirectP2p,
            true,
            5_000,
            1_000
        ));
        assert!(can_use_udp_fast_path_for_hover(
            TransportPathKind::DirectP2p,
            true,
            5_000,
            5_000
        ));
        assert!(!can_use_udp_fast_path_for_hover(
            TransportPathKind::DirectP2p,
            true,
            u64::MAX,
            9_999_999
        ));

        let activity_buttons = AtomicU8::new(0);
        let last_input_sent_ms = AtomicU64::new(0);
        assert!(update_input_activity_and_is_pure_hover(
            &hover_a,
            &activity_buttons,
            &last_input_sent_ms,
            1_200
        ));
        assert_eq!(last_input_sent_ms.load(Ordering::Relaxed), 0);
        assert!(!update_input_activity_and_is_pure_hover(
            &press_left,
            &activity_buttons,
            &last_input_sent_ms,
            2_400
        ));
        assert_eq!(last_input_sent_ms.load(Ordering::Relaxed), 2_400);
        // Button release (1 -> 0) counts as active input; subsequent hover does not advance it.
        assert!(!update_input_activity_and_is_pure_hover(
            &hover_a,
            &activity_buttons,
            &last_input_sent_ms,
            3_000
        ));
        assert_eq!(last_input_sent_ms.load(Ordering::Relaxed), 3_000);
        assert!(update_input_activity_and_is_pure_hover(
            &hover_b,
            &activity_buttons,
            &last_input_sent_ms,
            9_999
        ));
        assert_eq!(last_input_sent_ms.load(Ordering::Relaxed), 3_000);
        // Relative hover (0 -> 0) stays on reliable TCP (`is_pure_hover == false`) yet does NOT
        // arm `last_input_sent_ms` / the `active_silence` UDP drought watchdog.
        assert!(!update_input_activity_and_is_pure_hover(
            &rel_move,
            &activity_buttons,
            &last_input_sent_ms,
            12_000
        ));
        assert_eq!(last_input_sent_ms.load(Ordering::Relaxed), 3_000);
        // Relative move with button pressed DOES arm `last_input_sent_ms`.
        let rel_drag = KrpInputPacket::PointerMouse {
            relative: true,
            buttons: 1,
            x_or_dx: 4,
            y_or_dy: -3,
        };
        assert!(!update_input_activity_and_is_pure_hover(
            &rel_drag,
            &activity_buttons,
            &last_input_sent_ms,
            13_000
        ));
        assert_eq!(last_input_sent_ms.load(Ordering::Relaxed), 13_000);
        // Relative release (1 -> 0) counts as active input.
        assert!(!update_input_activity_and_is_pure_hover(
            &rel_move,
            &activity_buttons,
            &last_input_sent_ms,
            14_000
        ));
        assert_eq!(last_input_sent_ms.load(Ordering::Relaxed), 14_000);
    }

    #[test]
    fn udp_demote_suppressed_by_recent_or_post_req_tile_activity() {
        // Without tile activity, active_silence demotes at 4100ms after req at 2200ms.
        assert!(should_demote_udp_on_post_activation_drought_with_tiles(
            4_100, 500, 500, 1_000, 1_000, 0, 2_200, 0, 0
        ));
        // Tile arriving after last_req_ms suppresses active_silence demotion.
        assert!(!should_demote_udp_on_post_activation_drought_with_tiles(
            4_100, 500, 500, 1_000, 1_000, 0, 2_200, 0, 2_500
        ));
        // Tile arriving within 3500ms of now suppresses active_silence demotion even if before last_req_ms.
        assert!(!should_demote_udp_on_post_activation_drought_with_tiles(
            4_100, 500, 500, 1_000, 1_000, 0, 2_200, 0, 700
        ));
        // Stale tile (>3500ms old and before last_req_ms) must NOT suppress demotion.
        assert!(should_demote_udp_on_post_activation_drought_with_tiles(
            8_000, 500, 500, 1_000, 1_000, 0, 6_000, 0, 4_000
        ));
        // Real partial-fragment drought MUST still demote even with active tiles.
        assert!(should_demote_udp_on_post_activation_drought_with_tiles(
            3_500, 500, 500, 1_000, 2_500, 1_500, 0, 0, 3_400
        ));
    }

    #[test]
    fn continuous_scroll_does_not_blind_udp_active_silence_drought() {
        let first_unanswered = AtomicU64::new(0);
        // Earlier request before latest UDP frame is ignored.
        note_first_unanswered_req_ms(&first_unanswered, 25_206, 25_100);
        assert_eq!(first_unanswered.load(Ordering::Relaxed), 0);
        // First unanswered scroll event after last_v_ms=25_206 is preserved across rapid scrolling.
        note_first_unanswered_req_ms(&first_unanswered, 25_206, 25_300);
        note_first_unanswered_req_ms(&first_unanswered, 25_206, 26_100);
        note_first_unanswered_req_ms(&first_unanswered, 25_206, 28_200);
        assert_eq!(first_unanswered.load(Ordering::Relaxed), 25_300);
        // Continuous scrolling (last_req_age=50ms) MUST still demote immediately once
        // now - last_v >= 3000ms and now - first_unanswered >= 1500ms.
        assert!(should_demote_udp_on_post_activation_drought_with_first_req(
            28_250,
            500,
            500,
            25_206,
            25_206,
            0,
            28_200,
            first_unanswered.load(Ordering::Relaxed),
            0,
            0,
        ));
        // Once a fresh UDP frame arrives (last_v_ms=29_000), a new request cleanly re-arms.
        note_first_unanswered_req_ms(&first_unanswered, 29_000, 29_150);
        assert_eq!(first_unanswered.load(Ordering::Relaxed), 29_150);
        // Single fresh click after idle (fb_17b474b3) must still NOT falsely demote.
        assert!(!should_demote_udp_on_post_activation_drought_with_first_req(
            6_280, 500, 500, 2_338, 2_240, 0, 6_200, 6_200, 0, 0,
        ));
    }

    #[test]
    fn udp_rebind_backoff_and_unactivated_cap() {
        assert_eq!(next_udp_rebind_backoff_ms(0), 2_000);
        assert_eq!(next_udp_rebind_backoff_ms(1), 5_000);
        assert_eq!(next_udp_rebind_backoff_ms(2), 15_000);
        assert_eq!(next_udp_rebind_backoff_ms(3), 30_000);
        assert_eq!(next_udp_rebind_backoff_ms(99), 30_000);

        assert!(should_attempt_udp_rebind(0, 0, false));
        assert!(should_attempt_udp_rebind(0, 2, false));
        assert!(!should_attempt_udp_rebind(0, 3, false));
        assert!(!should_attempt_udp_rebind(0, 0, true));
        assert!(should_attempt_udp_rebind(1_200, 10, true));

        assert!(is_udp_unreachable_or_refused(&std::io::Error::from(
            std::io::ErrorKind::ConnectionRefused
        )));
        assert!(is_udp_unreachable_or_refused(&std::io::Error::from(
            std::io::ErrorKind::HostUnreachable
        )));
        assert!(is_udp_unreachable_or_refused(&std::io::Error::from(
            std::io::ErrorKind::NetworkUnreachable
        )));
        assert!(is_udp_unreachable_or_refused(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
        assert!(is_udp_unreachable_or_refused(
            &std::io::Error::from_raw_os_error(111)
        ));
        assert!(is_udp_unreachable_or_refused(
            &std::io::Error::from_raw_os_error(113)
        ));
        assert!(is_udp_unreachable_or_refused(
            &std::io::Error::from_raw_os_error(101)
        ));
        assert!(!is_udp_unreachable_or_refused(&std::io::Error::from(
            std::io::ErrorKind::TimedOut
        )));
    }

    #[test]
    fn should_accept_unconnected_udp_peer_filters_port_and_v6_prefix() {
        let exp_v6: std::net::SocketAddr = "[2409:8a34:1122:3344::10]:17582".parse().unwrap();
        // Exact match accepted.
        assert!(should_accept_unconnected_udp_peer(exp_v6, exp_v6));
        // Same /64 global IPv6 + same port (SLAAC temp addr) accepted.
        let same_64: std::net::SocketAddr = "[2409:8a34:1122:3344:abcd:ef01:2345:6789]:17582"
            .parse()
            .unwrap();
        assert!(should_accept_unconnected_udp_peer(same_64, exp_v6));
        // Different port rejected.
        let diff_port: std::net::SocketAddr = "[2409:8a34:1122:3344::10]:17583".parse().unwrap();
        assert!(!should_accept_unconnected_udp_peer(diff_port, exp_v6));
        // Different /64 rejected.
        let diff_64: std::net::SocketAddr = "[2409:8a34:1122:3345::10]:17582".parse().unwrap();
        assert!(!should_accept_unconnected_udp_peer(diff_64, exp_v6));
        // Same /64 non-Tailscale ULA (fd00::/8) + same port accepted.
        let exp_ula: std::net::SocketAddr = "[fd12:3456:789a:bcde::10]:17582".parse().unwrap();
        let same_ula_64: std::net::SocketAddr =
            "[fd12:3456:789a:bcde:abcd:ef01:2345:6789]:17582"
                .parse()
                .unwrap();
        assert!(should_accept_unconnected_udp_peer(same_ula_64, exp_ula));
        let diff_ula_64: std::net::SocketAddr = "[fd12:3456:789a:bcdf::10]:17582".parse().unwrap();
        assert!(!should_accept_unconnected_udp_peer(diff_ula_64, exp_ula));
        // Tailscale ULA (fd7a:115c::/32): exact match accepted, different IID rejected.
        let exp_ts: std::net::SocketAddr = "[fd7a:115c:a1e0::10]:17582".parse().unwrap();
        let other_ts: std::net::SocketAddr = "[fd7a:115c:a1e0::20]:17582".parse().unwrap();
        assert!(should_accept_unconnected_udp_peer(exp_ts, exp_ts));
        assert!(!should_accept_unconnected_udp_peer(other_ts, exp_ts));
        // Family mismatch rejected.
        let v4_same_port: std::net::SocketAddr = "192.168.1.10:17582".parse().unwrap();
        assert!(!should_accept_unconnected_udp_peer(v4_same_port, exp_v6));
        // IPv4 exact match + canonical IPv4-mapped match accepted.
        let exp_v4: std::net::SocketAddr = "192.168.1.10:17582".parse().unwrap();
        let mapped_v4: std::net::SocketAddr = "[::ffff:192.168.1.10]:17582".parse().unwrap();
        assert!(should_accept_unconnected_udp_peer(mapped_v4, exp_v4));
        let other_v4: std::net::SocketAddr = "192.168.1.11:17582".parse().unwrap();
        assert!(!should_accept_unconnected_udp_peer(other_v4, exp_v4));
    }

    #[test]
    fn build_nat44_udp_punch_ports_filters_dedupes_and_caps() {
        assert_eq!(
            build_nat44_udp_punch_ports(50000, &[40001, 40002, 40001, 80, 0, 1023, 50000]),
            vec![40001, 40002, 50000]
        );
        assert_eq!(
            build_nat44_udp_punch_ports(
                51000,
                &[40001, 40002, 40003, 40004, 40005, 40006, 40007]
            ),
            vec![40001, 40002, 40003, 40004, 40005, 40006]
        );
        assert_eq!(
            build_nat44_udp_punch_ports(500, &[0, 443, 1023]),
            Vec::<u16>::new()
        );
        assert_eq!(build_nat44_udp_punch_ports(45000, &[]), vec![45000]);
    }

    #[test]
    fn should_accept_verified_probe_ack_peer_gates_aead_and_address_class() {
        let exp_v6: std::net::SocketAddr = "[2409:8a34:1122:3344::10]:17582".parse().unwrap();
        let diff_prefix_v6: std::net::SocketAddr =
            "[240e:3b1:abcd:ef01::20]:17583".parse().unwrap();
        // AEAD-verified probe-ack from a different global unicast /64 is accepted.
        assert!(should_accept_verified_probe_ack_peer(
            exp_v6,
            diff_prefix_v6,
            true
        ));
        // Unauthenticated packet from different /64 (or even exact peer) is dropped.
        assert!(!should_accept_verified_probe_ack_peer(
            exp_v6,
            diff_prefix_v6,
            false
        ));
        assert!(!should_accept_verified_probe_ack_peer(exp_v6, exp_v6, false));
        // Port < 1024 is rejected even when AEAD-verified.
        let low_port_v6: std::net::SocketAddr = "[240e:3b1:abcd:ef01::20]:53".parse().unwrap();
        assert!(!should_accept_verified_probe_ack_peer(
            exp_v6,
            low_port_v6,
            true
        ));
        // Non-global IPv6 mismatches (loopback, unspecified, multicast, link-local, ULA) rejected.
        for bad in [
            "[::1]:17582",
            "[::]:17582",
            "[ff02::1]:17582",
            "[fe80::1]:17582",
            "[fd12:3456:789a::1]:17582",
        ] {
            let src: std::net::SocketAddr = bad.parse().unwrap();
            assert!(
                !should_accept_verified_probe_ack_peer(exp_v6, src, true),
                "should reject non-global IPv6 mismatch {bad}"
            );
        }
        // Mismatched IPv4 rejected even when AEAD-verified; matching canonical IPv4 accepted.
        let exp_v4: std::net::SocketAddr = "203.0.113.10:17582".parse().unwrap();
        let other_v4: std::net::SocketAddr = "203.0.113.11:17582".parse().unwrap();
        let mapped_v4: std::net::SocketAddr = "[::ffff:203.0.113.10]:17583".parse().unwrap();
        assert!(!should_accept_verified_probe_ack_peer(
            exp_v4, other_v4, true
        ));
        assert!(should_accept_verified_probe_ack_peer(
            exp_v4, mapped_v4, true
        ));
        assert!(!should_accept_verified_probe_ack_peer(
            exp_v4, exp_v6, true
        ));
    }

    #[test]
    fn coalesce_wheel_scroll_sums_matching_mouse_wheel_and_preserves_phase_boundaries() {
        let mk10 = |line_units: u8, dx: f32, dy: f32| {
            let mut b = vec![kuku_proto::OP_INPUT_WHEEL_SCROLL, line_units];
            b.extend_from_slice(&dx.to_le_bytes());
            b.extend_from_slice(&dy.to_le_bytes());
            b
        };
        let mk11 = |line_units: u8, dx: f32, dy: f32, phase: u8| {
            let mut b = mk10(line_units, dx, dy);
            b.push(phase);
            b
        };
        let read_dx_dy = |b: &[u8]| {
            (
                f32::from_le_bytes([b[2], b[3], b[4], b[5]]),
                f32::from_le_bytes([b[6], b[7], b[8], b[9]]),
            )
        };

        // 10-byte matching line_units sum deltas and refuse to exceed ±20.0 (lines)
        let mut a = mk10(1, 1.5, -3.0);
        let b = mk10(1, 2.5, -4.5);
        assert!(try_coalesce_wheel_scroll(&mut a, &b));
        assert_eq!(read_dx_dy(&a), (4.0, -7.5));
        let ok_line_edge = mk10(1, 16.0, -12.5);
        assert!(try_coalesce_wheel_scroll(&mut a, &ok_line_edge));
        assert_eq!(read_dx_dy(&a), (20.0, -20.0));
        let over_line = mk10(1, 1.0, 0.0);
        assert!(!try_coalesce_wheel_scroll(&mut a, &over_line));
        assert_eq!(read_dx_dy(&a), (20.0, -20.0));

        // 11-byte pixel mode (line_units == 0) caps coalescing at ±480.0 so stalls never bundle 12 detents
        let mut p0 = mk11(0, 120.0, -120.0, 0);
        assert!(try_coalesce_wheel_scroll(&mut p0, &mk11(0, 120.0, -120.0, 0)));
        assert!(try_coalesce_wheel_scroll(&mut p0, &mk11(0, 120.0, -120.0, 0)));
        assert!(try_coalesce_wheel_scroll(&mut p0, &mk11(0, 120.0, -120.0, 0)));
        assert_eq!(read_dx_dy(&p0), (480.0, -480.0));
        assert!(!try_coalesce_wheel_scroll(&mut p0, &mk11(0, 120.0, -120.0, 0)));
        assert_eq!(read_dx_dy(&p0), (480.0, -480.0));
        assert!(!try_coalesce_wheel_scroll(&mut p0, &mk11(0, 1.0, 1.0, 1)));
        let mut p1 = mk11(0, 1.0, 1.0, 1);
        assert!(!try_coalesce_wheel_scroll(&mut p1, &mk11(0, 1.0, 1.0, 0)));

        // Mismatched line_units, length, opcode, and non-finite floats rejected
        assert!(!try_coalesce_wheel_scroll(&mut a, &mk10(0, 1.0, 1.0)));
        assert!(!try_coalesce_wheel_scroll(&mut a, &mk11(1, 1.0, 1.0, 0)));
        let mut bad_op = mk10(1, 1.0, 1.0);
        bad_op[0] = OP_INPUT_POINTER_MOUSE;
        assert!(!try_coalesce_wheel_scroll(&mut a, &bad_op));
        assert!(!try_coalesce_wheel_scroll(&mut a, &mk10(1, f32::NAN, 1.0)));
        assert!(!try_coalesce_wheel_scroll(&mut a, &mk10(1, 1.0, f32::INFINITY)));
    }

    #[test]
    fn target_bind_skips_udp_while_mouse_button_is_held() {
        assert!(should_send_target_bind_via_udp(false));
        assert!(!should_send_target_bind_via_udp(true));
    }

    #[test]
    fn store_h264_accepts_av1_and_vp9_without_annex_b_or_h264_sps_prepend() {
        let store = LatestRemoteFrameStore::default();
        // Seed cached H.264 SPS/PPS on the store first (simulating switching from H.264 -> AV1/VP9).
        let h264_kf = vec![
            0, 0, 0, 1, 0x67, 0x64, 0x00, 0x28, 0, 0, 0, 1, 0x68, 0xee, 0x3c, 0x80, 0, 0, 0, 1,
            0x65, 0x88, 0x84, 0x01,
        ];
        assert!(store.store_h264(EncodedH264Frame {
            width: 2560,
            height: 1440,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(h264_kf),
        }));
        store.prepare_for_resubscribe(true);

        // Raw AV1 OBU keyframe (no Annex-B start codes!) must be accepted verbatim.
        let av1_kf = vec![0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x02, 0x11, 0x22];
        assert!(store.store_h264(EncodedH264Frame {
            width: 2560,
            height: 1440,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: true,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(av1_kf.clone()),
        }));
        assert!(store.has_decodable_initial_frame());
        let (out_av1, next_seq, _) = store.select_next_h264_frame(0);
        assert_eq!(next_seq, 1);
        let out_av1 = out_av1.expect("AV1 keyframe must not be dropped");
        assert!(out_av1.is_av1);
        assert_eq!(out_av1.annex_b.as_slice(), av1_kf.as_slice());

        // Raw VP9 keyframe (no Annex-B start codes!) must also be accepted verbatim.
        store.prepare_for_resubscribe(true);
        let vp9_kf = vec![0x80, 0x49, 0x83, 0x42, 0x00, 0x9f, 0x05, 0x9f];
        assert!(store.store_h264(EncodedH264Frame {
            width: 2560,
            height: 1440,
            seq: 1,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: false,
            is_vp9: true,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vp9_kf.clone()),
        }));
        let (out_vp9, next_seq, _) = store.select_next_h264_frame(0);
        assert_eq!(next_seq, 1);
        let out_vp9 = out_vp9.expect("VP9 keyframe must not be dropped");
        assert!(out_vp9.is_vp9);
        assert_eq!(out_vp9.annex_b.as_slice(), vp9_kf.as_slice());

        // Empty AV1/VP9 payload must be rejected.
        assert!(!store.store_h264(EncodedH264Frame {
            width: 2560,
            height: 1440,
            seq: 2,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: true,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(Vec::new()),
        }));
    }

    #[test]
    fn orphan_av1_pframes_do_not_report_decodable_or_contiguous_progress() {
        let store = LatestRemoteFrameStore::default();
        // Pre-IDR orphan P-frame must NOT mark initial frame as decodable.
        assert!(store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 2,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: true,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0x32, 0x02, 0x01, 0x02]),
        }));
        assert!(!store.has_decodable_initial_frame());

        // After IDR seq=10 is delivered, contiguous seq=11 has no gap; seq=13 creates a gap.
        assert!(store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 10,
            rotation_deg: 0,
            keyframe: true,
            is_hevc: false,
            is_av1: true,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x02, 0x03, 0x04]),
        }));
        let (_, delivered, _) = store.select_next_h264_frame(0);
        assert_eq!(delivered, 10);
        assert!(!store.has_pending_h264_gap_after(10));

        assert!(store.store_h264(EncodedH264Frame {
            width: 1920,
            height: 1080,
            seq: 13,
            rotation_deg: 0,
            keyframe: false,
            is_hevc: false,
            is_av1: true,
            is_vp9: false,
            yuv444: false,
            hybrid_prefix: None,
            annex_b: Arc::new(vec![0x32, 0x02, 0x05, 0x06]),
        }));
        assert!(store.has_pending_h264_gap_after(10));
    }

    #[test]
    fn pli_only_ack_does_not_flip_viewer_sends_acks() {
        let pli = VideoFrameAck {
            acked_seq: 0,
            flags: VIDEO_ACK_FLAG_REQUEST_KEYFRAME,
            render_delay_ms: 0,
            ..Default::default()
        };
        assert!(pli.acked_seq == 0 || pli.requests_keyframe());

        let real_ack = VideoFrameAck {
            acked_seq: 42,
            flags: 0,
            render_delay_ms: 4,
            ..Default::default()
        };
        assert!(real_ack.acked_seq > 0 && !real_ack.requests_keyframe());
    }

    #[tokio::test]
    async fn clone_stream_state_from_replays_active_hybrid_gfx_onto_upgraded_client() {
        use std::path::{Path, PathBuf};
        use kuku_proto::{
            HybridGfxFallbackReason, HybridGfxPipelineMode, RemoteAppEntry, RemoteNodeKind,
            TargetCapabilities,
        };
        use crate::server::{RemoteHostBackend, spawn_krp_host_server};

        struct HybridReplayHost {
            host_id: String,
            staging: PathBuf,
            seq: AtomicU32,
            rgba: Mutex<Arc<Vec<u8>>>,
        }

        impl RemoteHostBackend for HybridReplayHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "HybridReplayHost".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("246810")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "246810",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                let mut caps = TargetCapabilities::for_desktop_host(
                    RemoteNodeKind::MacOsDesktop,
                    1,
                    60,
                );
                caps.media.supports_hybrid_gfx_v1 = true;
                caps.media.supports_pure_tile_lite = true;
                vec![RemoteTargetSummary {
                    id: "primary".into(),
                    name: "Primary".into(),
                    status: "online".into(),
                    resolution: (320, 240),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: caps,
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
                Ok("c".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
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
                Some(self.seq.load(Ordering::Acquire))
            }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                let s = self.seq.load(Ordering::Acquire);
                let frame = self.rgba.lock().ok()?.clone();
                Some((320, 240, s, 0, frame))
            }
            fn has_native_h264_ring(&self, _: &str) -> bool {
                true
            }
            fn latest_h264_frame(
                &self,
                _: &str,
                after_seq: u32,
            ) -> Option<(u32, u32, u32, u16, bool, Arc<Vec<u8>>)> {
                let s = self.seq.load(Ordering::Acquire);
                if s > after_seq {
                    Some((
                        320,
                        240,
                        s,
                        0,
                        true,
                        Arc::new(vec![0, 0, 0, 1, 0x67, 0x64, 0, 0x28, 0, 0, 0, 1, 0x65, 0x88]),
                    ))
                } else {
                    None
                }
            }
            fn request_h264_keyframe(&self, _: &str) {
                self.seq.fetch_add(1, Ordering::AcqRel);
            }
            fn lazy_idle_rgba_frame(&self, tid: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                self.latest_rgba_frame(tid)
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        crate::gfx_hybrid::set_host_allows_hybrid_gfx(true);
        let stage_dir = std::env::temp_dir().join(format!(
            "kuku_gfx_clone_replay_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&stage_dir);

        let mut base = vec![40u8; 320 * 240 * 4];
        for (i, px) in base.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            px[0] = ((i % 251) as u8).saturating_add(4);
            px[3] = 255;
        }
        let host = Arc::new(HybridReplayHost {
            host_id: format!("host-gfx-replay-{}", uuid::Uuid::new_v4().simple()),
            staging: stage_dir.clone(),
            seq: AtomicU32::new(1),
            rgba: Mutex::new(Arc::new(base)),
        });
        let (shut_tx, shut_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&host) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();

        let c1 = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "Relay-C1",
            "macos",
            Some("246810".into()),
            None,
        )
        .await
        .unwrap();
        c1.subscribe_stream_with_codecs(
            "primary",
            60,
            vec![VideoFrameCodec::H264AnnexB, VideoFrameCodec::RawRgba],
        )
        .await
        .unwrap();

        // Guard against a concurrent test briefly toggling the global host policy atomic.
        let mut ack = (HybridGfxPipelineMode::ClassicVideo, None);
        for _ in 0..5 {
            crate::gfx_hybrid::set_host_allows_hybrid_gfx(true);
            ack = c1
                .set_hybrid_gfx_mode("primary", None, true, true, Some(9_600), false)
                .await
                .unwrap();
            if ack.1 != Some(HybridGfxFallbackReason::HostPolicyDisabled) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(ack, (HybridGfxPipelineMode::HybridGfxV1, None));
        let expected_cfg = ActiveHybridGfxConfig {
            target_id: "primary".to_owned(),
            stream_slot: None,
            max_patch_kbps: Some(9_600),
            allow_pure_tile_lite: false,
        };
        assert_eq!(
            c1.active_hybrid_gfx.lock().unwrap().clone(),
            Some(expected_cfg.clone())
        );

        // Simulate silent Relay -> Direct P2P upgrade (`c2.clone_stream_state_from(&c1)`).
        let c2 = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "Direct-C2",
            "macos",
            Some("246810".into()),
            None,
        )
        .await
        .unwrap();
        for _ in 0..5 {
            crate::gfx_hybrid::set_host_allows_hybrid_gfx(true);
            c2.clone_stream_state_from(&c1).await;
            if c2.active_hybrid_gfx.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(
            c2.active_hybrid_gfx.lock().unwrap().clone(),
            Some(expected_cfg),
            "clone_stream_state_from must replay active_hybrid_gfx onto upgraded client"
        );
        assert!(
            c2.wait_for_initial_video_frame(Duration::from_millis(800))
                .await
        );

        // Mutate 1 tile so the host emits a `HybridGfxV1` micro-bypass tile packet on `c2`.
        {
            let mut next = host.rgba.lock().unwrap().as_ref().clone();
            next[0] = 240;
            next[1] = 12;
            *host.rgba.lock().unwrap() = Arc::new(next);
            host.seq.store(2, Ordering::Release);
        }
        let mut saw_tile_on_c2 = false;
        let mut last_tseq = 0u32;
        for _ in 0..20 {
            let (nseq, pkts) = c2.frames.drain_tile_packets(last_tseq);
            last_tseq = nseq;
            if !pkts.is_empty() {
                saw_tile_on_c2 = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(
            saw_tile_on_c2,
            "upgraded client c2 must actively receive KuKu-GFX lossless tile patches"
        );

        // Disabling hybrid gfx or unsubscribing must clear `active_hybrid_gfx`.
        let (off_mode, _) = c1
            .set_hybrid_gfx_mode("primary", None, false, true, None, false)
            .await
            .unwrap();
        assert_eq!(off_mode, HybridGfxPipelineMode::ClassicVideo);
        assert!(c1.active_hybrid_gfx.lock().unwrap().is_none());

        c2.unsubscribe_stream().await.unwrap();
        assert!(c2.active_hybrid_gfx.lock().unwrap().is_none());

        c1.disconnect();
        c2.disconnect();
        let _ = shut_tx.send(true);
        let _ = std::fs::remove_dir_all(&stage_dir);
    }

    #[test]
    fn single_writer_live_rtt_ownership_and_ws_pong_spike_damping() {
        // When UDP is inactive (e.g. host or client demoted video to TCP), `UDP_PKT_PROBE_ACK`
        // MUST NOT overwrite `live_rtt_ms`; `WsFrame::Pong` is the sole writer.
        assert!(!should_udp_probe_ack_write_live_rtt(
            false, false, 0, 10_000, 1_000, 9_900
        ));
        // Even on idle pure TCP before any video arrives, `WsFrame::Pong` owns `live_rtt_ms`.
        assert!(!should_udp_probe_ack_write_live_rtt(
            false, false, 0, 10_000, 0, 0
        ));
        // During the brief window where `udp_active` is still true while host has autonomously
        // switched to reliable TCP video, `UDP_PKT_PROBE_ACK` yields ownership to `WsFrame::Pong`.
        assert!(!should_udp_probe_ack_write_live_rtt(
            true, false, 0, 10_000, 5_000, 9_900
        ));
        // During relay demotion cooldown, `WsFrame::Pong` owns `live_rtt_ms`.
        assert!(!should_udp_probe_ack_write_live_rtt(
            true, true, 20_000, 10_000, 9_900, 1_000
        ));
        // On a healthy active UDP session, `UDP_PKT_PROBE_ACK` is the sole writer.
        assert!(should_udp_probe_ack_write_live_rtt(
            true, false, 0, 10_000, 9_900, 1_000
        ));
        assert!(should_udp_probe_ack_write_live_rtt(
            true, true, 5_000, 10_000, 9_900, 1_000
        ));

        // Single TCP-HoL spike (`10ms -> 180ms`) is damped smoothly instead of jumping straight
        // into orange/red in one Pong sample, and decay is also smooth.
        assert_eq!(smooth_ws_pong_rtt_ms(0, 14), 14);
        assert_eq!(smooth_ws_pong_rtt_ms(10, 180), 44);
        assert_eq!(smooth_ws_pong_rtt_ms(44, 12), 36);
        assert_eq!(smooth_ws_pong_rtt_ms(1, 0), 1);
    }

    #[test]
    fn pre_frame0_loss_hint_requires_fragments_or_blackhole_and_preconfirm_pli_gate() {
        // Pre-Frame-0 (`last_v_ms == 0`) during capture warmup (0..1199ms) never sets loss hint.
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 0, 0, 1_250
        ));
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 0, 1_500, 2_199
        ));
        // With observed post-baseline UDP fragments, >= 1200ms attaches loss hint.
        assert!(should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 0, 1_500, 2_200
        ));
        // Without observed post-baseline UDP fragments (stale or 0), wait for 2200ms blackhole.
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 0, 900, 3_199
        ));
        assert!(should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 1_000, 0, 900, 3_200
        ));
        // Monitor resubscribe (`last_v_ms < baseline_ms`) does not falsely trigger mid-stream stall.
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 10_000, 5_000, 0, 10_300
        ));
        // Once a post-baseline frame is received, 1500ms stall attaches loss hint.
        assert!(!should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 10_000, 10_200, 10_200, 11_699
        ));
        assert!(should_attach_udp_loss_hint_for_keyframe(
            true, 0, 1_000, 10_000, 10_200, 10_200, 11_700
        ));

        // Pre-confirm (`udp_active == false`) PLI loop only attaches loss hint when shared UDP
        // session has observed fragments at or after baseline.
        assert!(!should_attach_preconfirm_pli_loss_hint(false, 2_000, 1_000));
        assert!(!should_attach_preconfirm_pli_loss_hint(true, 0, 0));
        assert!(!should_attach_preconfirm_pli_loss_hint(true, 900, 1_000));
        assert!(should_attach_preconfirm_pli_loss_hint(true, 1_000, 1_000));
        assert!(should_attach_preconfirm_pli_loss_hint(true, 1_500, 1_000));
    }

    #[test]
    fn host_demoted_tcp_probe_ack_breaks_rx_confirmed_deadlock_without_activating_udp() {
        let now_ms = 10_500;
        let act_ms = 1_000;
        let last_udp_v_ms = 5_000;
        let last_tcp_v_ms = 10_000;
        let demoted_until_ms = 0; // host-initiated demotion; client cooldown is clear
        let demote_round = 1;

        let reliable_active =
            is_reliable_stream_video_active(now_ms, last_udp_v_ms, last_tcp_v_ms);
        assert!(reliable_active);

        // 1. PROBE_ACK must NOT prematurely flip `udp_active = true`.
        assert!(!can_activate_udp_on_packet(
            false,
            now_ms,
            demoted_until_ms,
            act_ms,
            last_udp_v_ms,
            last_tcp_v_ms,
            demote_round,
        ));
        // 2. PROBE_ACK must NOT overwrite `live_rtt_ms` while TCP owns the video stream.
        assert!(!should_udp_probe_ack_write_live_rtt(
            false,
            false,
            demoted_until_ms,
            now_ms,
            last_udp_v_ms,
            last_tcp_v_ms,
        ));
        // 3. PROBE_ACK DOES send throttled (>= 2000ms) `plain[8] = 1` confirm so host keeps
        //    `slot.rx_confirmed = true` and can resume UDP immediately when host cooldown expires.
        assert!(should_send_probe_ack_rx_confirm(
            false,
            reliable_active,
            false,
            now_ms,
            0,
        ));
        assert!(!should_send_probe_ack_rx_confirm(
            false,
            reliable_active,
            false,
            now_ms + 1_999,
            now_ms,
        ));
        assert!(should_send_probe_ack_rx_confirm(
            false,
            reliable_active,
            false,
            now_ms + 2_000,
            now_ms,
        ));
        // 4. Client's own active demotion cooldown suppresses `rx_confirm`.
        assert!(!should_send_probe_ack_rx_confirm(
            false,
            reliable_active,
            true,
            now_ms + 2_000,
            0,
        ));
    }

    #[test]
    fn relay_frame0_bootstrap_does_not_clear_udp_active_prematurely() {
        // Relay Frame-0 bootstrap (`via_relay=true`, `last_v_ms=0`):
        // Anchored to `max(last_v_ms, act_ms, sub_ms) = sub_ms (1_200)`.
        // Frames 1..3 MUST NOT clear `udp_active` even after >= 2.5s.
        assert!(!should_clear_udp_active_on_reliable_video(
            5_000, 150, 1_200, 0, true, 1
        ));
        assert!(!should_clear_udp_active_on_reliable_video(
            5_000, 150, 1_200, 0, true, 3
        ));
        // Frame 4 arriving < 2.5s after `sub_ms` MUST NOT clear `udp_active`.
        assert!(!should_clear_udp_active_on_reliable_video(
            3_699, 150, 1_200, 0, true, 4
        ));
        // Frame 4 arriving >= 2.5s after `sub_ms` DOES clear `udp_active`.
        assert!(should_clear_udp_active_on_reliable_video(
            3_700, 150, 1_200, 0, true, 4
        ));
        // Once UDP has actually delivered at least one frame (`last_v_ms > 0`), Relay keeps
        // the normal >= 1.0s takeover threshold.
        assert!(!should_clear_udp_active_on_reliable_video(
            2_999, 150, 1_200, 2_000, true, 1
        ));
        assert!(should_clear_udp_active_on_reliable_video(
            3_000, 150, 1_200, 2_000, true, 1
        ));
        // Direct P2P preserves the >= 1.0s threshold anchored to `max(act_ms, sub_ms, last_v_ms)`.
        assert!(!should_clear_udp_active_on_reliable_video(
            2_199, 150, 1_200, 0, false, 1
        ));
        assert!(should_clear_udp_active_on_reliable_video(
            2_200, 150, 1_200, 0, false, 1
        ));
        // C4.2 cross-version compat: on pure `udp://` (`is_udp_control_transport=true`),
        // legacy ARQ video frames NEVER clear `udp_active` or lock out PROBE_ACK reactivation!
        assert!(!should_clear_udp_active_on_reliable_video_for_transport(
            10_000, 150, 1_200, 2_000, false, 50, true
        ));
        assert!(should_clear_udp_active_on_reliable_video_for_transport(
            10_000, 150, 1_200, 2_000, false, 50, false
        ));
        assert!(can_activate_udp_on_packet_for_transport(
            false, 10_000, 30_000, 500, 1_000, 9_950, 0, 1, true
        ));
        assert!(!can_activate_udp_on_packet_for_transport(
            false, 10_000, 30_000, 500, 1_000, 9_950, 0, 1, false
        ));
    }

    #[test]
    fn relay_pre_frame0_guard_suppresses_false_udp_blackhole_demotion() {
        // Relay waiting for TCP Frame-0 (`last_frag_ms == 0 && tcp_frames_rx == 0`) must NOT
        // demote UDP as a pre-first-frame UDP blackhole.
        assert!(should_suppress_relay_pre_frame0_udp_blackhole_demote(
            true, 0, 0
        ));
        // Once Host actually sends UDP fragments (`last_frag_ms > 0`) or has delivered TCP
        // Frame-0 (`tcp_frames_rx > 0`), normal blackhole detection applies.
        assert!(!should_suppress_relay_pre_frame0_udp_blackhole_demote(
            true, 1_500, 0
        ));
        assert!(!should_suppress_relay_pre_frame0_udp_blackhole_demote(
            true, 0, 1
        ));
        // Direct P2P keeps normal pre-first-frame UDP blackhole demotion.
        assert!(!should_suppress_relay_pre_frame0_udp_blackhole_demote(
            false, 0, 0
        ));
    }

    #[test]
    fn single_lane_relay_disables_striped_tcp_mode() {
        assert!(!should_enable_striped_tcp_mode(true, 0));
        assert!(!should_enable_striped_tcp_mode(true, 1));
        assert!(should_enable_striped_tcp_mode(true, 2));
        assert!(!should_enable_striped_tcp_mode(false, 4));
    }

    #[tokio::test]
    async fn decodable_initial_frame_and_ingest_progress_survive_ring_eviction_of_initial_idr() {
        use std::path::{Path, PathBuf};
        use kuku_proto::{RemoteAppEntry, RemoteNodeKind, TargetCapabilities};
        use crate::server::{RemoteHostBackend, spawn_krp_host_server};

        struct SilentHost {
            host_id: String,
            staging: PathBuf,
        }
        impl RemoteHostBackend for SilentHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "SilentHost".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("135790")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "135790",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "primary".into(),
                    name: "Primary".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_desktop_host(
                        RemoteNodeKind::MacOsDesktop,
                        1,
                        60,
                    ),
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
                Ok("c".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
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
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        let stage_dir = std::env::temp_dir().join(format!(
            "kuku_idr_ring_evict_{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&stage_dir);
        let host = Arc::new(SilentHost {
            host_id: format!("host-ring-evict-{}", uuid::Uuid::new_v4().simple()),
            staging: stage_dir.clone(),
        });
        let (shut_tx, shut_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&host) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();
        let client = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "RingEvictTest",
            "macos",
            Some("135790".into()),
            None,
        )
        .await
        .unwrap();

        let make_av1_pkt = |seq: u32, keyframe: bool| -> Vec<u8> {
            let body: &[u8] = if keyframe {
                &[0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x02, 0x01, 0x02]
            } else {
                &[0x32, 0x02, 0x03, 0x04]
            };
            let hdr = VideoFrameHeader {
                width: 1920,
                height: 1080,
                seq,
                codec: VideoFrameCodec::Av1,
                rotation_deg: 0,
                keyframe,
                yuv444: false,
                source_id: 0,
                payload_len: body.len() as u32,
            };
            hdr.encode_with_payload(body)
        };

        // Frame #1: IDR keyframe.
        assert!(ingest_inbound_video_packet(&client, &make_av1_pkt(1, true), false));
        assert!(client.frames.has_decodable_initial_frame());
        let (delivered_frame, mut last_seq, needs_kf) = client.frames.select_next_h264_frame(0);
        assert!(delivered_frame.is_some());
        assert_eq!(last_seq, 1);
        assert!(!needs_kf);

        // Frames #2..=#111 (110 contiguous P-frames): initial IDR is evicted after 96 frames.
        for seq in 2u32..=111u32 {
            let did_progress =
                ingest_inbound_video_packet(&client, &make_av1_pkt(seq, false), false);
            assert!(
                did_progress,
                "ingest_inbound_video_packet must keep reporting did_progress=true at frame #{seq}"
            );
            assert!(
                client.frames.has_decodable_initial_frame(),
                "has_decodable_initial_frame must stay true at frame #{seq} (even after initial IDR leaves 96-frame ring)"
            );
            let (next_frame, next_seq, pli) = client.frames.select_next_h264_frame(last_seq);
            assert!(next_frame.is_some(), "expected contiguous frame #{seq}");
            assert_eq!(next_seq, seq);
            assert!(!pli);
            last_seq = next_seq;
        }
        assert!(
            !client.frames.has_ready_h264_after(0),
            "initial IDR should have been evicted from the 96-frame ring by frame #111"
        );
        assert!(client.frames.has_decodable_initial_frame());

        // After `clear_h264()`, orphan P-frames before any new IDR must NOT mark initial frame decodable.
        client.frames.clear_h264();
        assert!(!client.frames.has_decodable_initial_frame());
        assert!(!ingest_inbound_video_packet(&client, &make_av1_pkt(112, false), false));
        assert!(!client.frames.has_decodable_initial_frame());

        // Same after `prepare_for_resubscribe(true)`.
        client.frames.prepare_for_resubscribe(true);
        assert!(!client.frames.has_decodable_initial_frame());
        assert!(!ingest_inbound_video_packet(&client, &make_av1_pkt(113, false), false));
        assert!(!client.frames.has_decodable_initial_frame());

        client.disconnect();
        let _ = shut_tx.send(true);
        let _ = std::fs::remove_dir_all(&stage_dir);
    }

    #[test]
    fn fb_94ee07d0_udp_only_drought_pli_is_exponentially_throttled() {
        // First drought PLI fires immediately when `last_pli_ms == 0`.
        assert!(should_emit_udp_only_drought_pli(1_000, 0, 0));
        // Streak 0 -> 1200ms floor (330ms / 660ms / 990ms watchdog ticks must NOT spam PLIs).
        assert!(!should_emit_udp_only_drought_pli(1_330, 1_000, 0));
        assert!(!should_emit_udp_only_drought_pli(2_199, 1_000, 0));
        assert!(should_emit_udp_only_drought_pli(2_200, 1_000, 0));
        // Streak 1 -> 2000ms floor.
        assert!(!should_emit_udp_only_drought_pli(4_199, 2_200, 1));
        assert!(should_emit_udp_only_drought_pli(4_200, 2_200, 1));
        // Streak >= 2 -> 3000ms cap.
        assert!(!should_emit_udp_only_drought_pli(7_199, 4_200, 2));
        assert!(should_emit_udp_only_drought_pli(7_200, 4_200, 2));
        assert!(should_emit_udp_only_drought_pli(10_200, 7_200, 9));
    }

    #[test]
    fn fb_7b04c0e6_transport_fallback_video_ack_gating_and_throttle() {
        // Must stay off when not on UDP, before viewer has sent real ACKs, or before first viewer ACK timestamp.
        assert!(!should_emit_transport_fallback_video_ack(false, true, 1_000, 0, 5_000));
        assert!(!should_emit_transport_fallback_video_ack(true, false, 1_000, 0, 5_000));
        assert!(!should_emit_transport_fallback_video_ack(true, true, 0, 0, 5_000));

        // Healthy viewer ACKs (< 1200ms since last frontend send_video_ack): NEVER emit fallback ACK.
        assert!(!should_emit_transport_fallback_video_ack(true, true, 1_000, 0, 1_016));
        assert!(!should_emit_transport_fallback_video_ack(true, true, 1_000, 0, 2_199));

        // Transient frontend decoder stall (>= 1200ms): emit first fallback ACK immediately...
        assert!(should_emit_transport_fallback_video_ack(true, true, 1_000, 0, 2_200));
        // ...then throttle subsequent fallback ACKs to >= 250ms!
        assert!(!should_emit_transport_fallback_video_ack(true, true, 1_000, 2_200, 2_300));
        assert!(!should_emit_transport_fallback_video_ack(true, true, 1_000, 2_200, 2_449));
        assert!(should_emit_transport_fallback_video_ack(true, true, 1_000, 2_200, 2_450));

        // As soon as a fresh frontend viewer ACK arrives (e.g. at 2_500ms), fallback turns back off!
        assert!(!should_emit_transport_fallback_video_ack(true, true, 2_500, 2_450, 2_750));
        assert!(!should_emit_transport_fallback_video_ack(true, true, 2_500, 2_450, 3_699));
        assert!(should_emit_transport_fallback_video_ack(true, true, 2_500, 2_450, 3_700));
    }

    #[tokio::test]
    async fn fb_7b04c0e6_ingest_udp_emits_throttled_fallback_ack_without_overwriting_viewer_ts() {
        use std::path::{Path, PathBuf};
        use kuku_proto::{RemoteAppEntry, RemoteNodeKind, TargetCapabilities};
        use crate::server::{RemoteHostBackend, spawn_krp_host_server};

        struct FallbackAckSilentHost {
            host_id: String,
            staging: PathBuf,
        }
        impl RemoteHostBackend for FallbackAckSilentHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "FallbackAckHost".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("246810")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(crate::e2ee::verify_exact_pin_channel_binding(
                    tid, proof, "246810",
                ))
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "primary".into(),
                    name: "Primary".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_desktop_host(
                        RemoteNodeKind::MacOsDesktop,
                        1,
                        60,
                    ),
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
                Ok("c".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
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
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
        }

        let stage_dir = std::env::temp_dir().join(format!(
            "kuku-fb7b04c0e6-fallback-ack-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&stage_dir);
        let host = Arc::new(FallbackAckSilentHost {
            host_id: format!("host-fb7b04c0e6-{}", uuid::Uuid::new_v4().simple()),
            staging: stage_dir.clone(),
        });
        let (shut_tx, shut_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&host) as Arc<dyn RemoteHostBackend>,
            shut_rx,
        )
        .unwrap();
        let client = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "FallbackAckTest",
            "ios",
            Some("246810".into()),
            None,
        )
        .await
        .unwrap();

        let make_av1_pkt = |seq: u32, keyframe: bool| -> Vec<u8> {
            let body: &[u8] = if keyframe {
                &[0x0a, 0x02, 0xaa, 0xbb, 0x32, 0x02, 0x01, 0x02]
            } else {
                &[0x32, 0x02, 0x03, 0x04]
            };
            VideoFrameHeader {
                width: 1920,
                height: 1080,
                seq,
                codec: VideoFrameCodec::Av1,
                rotation_deg: 0,
                keyframe,
                yuv444: false,
                source_id: 0,
                payload_len: body.len() as u32,
            }
            .encode_with_payload(body)
        };

        // Frame 1 arrives and frontend viewer sends a real post-decode ACK -> sets viewer_sends_acks & timestamp.
        assert!(ingest_inbound_video_packet(&client, &make_av1_pkt(1, true), true));
        client
            .send_video_ack(VideoFrameAck {
                acked_seq: 1,
                flags: 0,
                render_delay_ms: 4,
                ..Default::default()
            })
            .expect("real viewer ACK");
        assert!(client.viewer_sends_acks.load(Ordering::Relaxed));
        let real_viewer_ts = client.last_viewer_video_ack_ms.load(Ordering::Relaxed);
        assert!(real_viewer_ts > 0);

        // Immediately receiving Frame 2 (< 1200ms since viewer ACK) must NOT trigger transport fallback.
        assert!(ingest_inbound_video_packet(&client, &make_av1_pkt(2, false), true));
        assert_eq!(client.last_transport_fallback_ack_ms.load(Ordering::Relaxed), 0);

        // Simulate >= 1200ms frontend stall by rewinding `last_viewer_video_ack_ms` past threshold.
        tokio::time::sleep(Duration::from_millis(20)).await;
        let now_ms = client.session_started_at.elapsed().as_millis().max(1) as u64;
        // Ensure elapsed >= 1250ms by storing `1` and waiting if session elapsed < 1250ms?
        // Wait: instead of sleeping 1.2s, check only when session_started_at >= 1250ms OR use
        // `tokio::time::sleep` of 1250ms! 1.25s in one async test is fast and completely real.
        let wait_ms = VIEWER_ACK_STALL_FALLBACK_THRESHOLD_MS
            .saturating_add(30)
            .saturating_sub(now_ms.saturating_sub(real_viewer_ts));
        if wait_ms > 0 {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        }

        // Complete UDP Frame 3 arrives during decoder stall -> MUST emit fallback ACK without
        // overwriting `last_viewer_video_ack_ms`!
        assert!(ingest_inbound_video_packet(&client, &make_av1_pkt(3, false), true));
        let fb_ts1 = client.last_transport_fallback_ack_ms.load(Ordering::Relaxed);
        assert!(fb_ts1 > 0, "expected transport fallback ACK after >= 1200ms stall");
        assert_eq!(
            client.last_viewer_video_ack_ms.load(Ordering::Relaxed),
            real_viewer_ts,
            "transport fallback ACK must NEVER overwrite last_viewer_video_ack_ms"
        );

        // Frame 4 arriving 5ms later (< 250ms throttle) must NOT advance fallback timestamp.
        assert!(ingest_inbound_video_packet(&client, &make_av1_pkt(4, false), true));
        assert_eq!(
            client.last_transport_fallback_ack_ms.load(Ordering::Relaxed),
            fb_ts1,
            "transport fallback ACK must be throttled to >= 250ms"
        );

        // Frontend recovers and sends a real ACK -> advances `last_viewer_video_ack_ms` and
        // immediately suppresses further fallback ACKs even after >= 250ms!
        tokio::time::sleep(Duration::from_millis(260)).await;
        client
            .send_video_ack(VideoFrameAck {
                acked_seq: 4,
                flags: 0,
                render_delay_ms: 5,
                ..Default::default()
            })
            .expect("recovered viewer ACK");
        let recovered_viewer_ts = client.last_viewer_video_ack_ms.load(Ordering::Relaxed);
        assert!(recovered_viewer_ts > real_viewer_ts);
        assert!(ingest_inbound_video_packet(&client, &make_av1_pkt(5, false), true));
        assert_eq!(
            client.last_transport_fallback_ack_ms.load(Ordering::Relaxed),
            fb_ts1,
            "once frontend decoder resumes send_video_ack(), fallback ACKs must stop immediately"
        );

        client.disconnect();
        let _ = shut_tx.send(true);
        let _ = std::fs::remove_dir_all(&stage_dir);
    }

    #[tokio::test]
    async fn classify_upload_abort_probe_result_only_caches_definitive_peer_replies() {
        let supported = Ok(KrpRpcMessage::ActionOk {
            action: "upload_abort_supported".into(),
            detail: String::new(),
        });
        assert_eq!(classify_upload_abort_probe_result(&supported), Ok(true));

        for code in [
            "unsupported_extension",
            "scope_denied",
            "bad_request",
            "unknown_action",
        ] {
            let rejected = Ok(KrpRpcMessage::Error {
                code: code.into(),
                message: "not supported".into(),
            });
            assert_eq!(classify_upload_abort_probe_result(&rejected), Ok(false));
        }

        let other_action = Ok(KrpRpcMessage::ActionOk {
            action: "other".into(),
            detail: String::new(),
        });
        assert_eq!(classify_upload_abort_probe_result(&other_action), Ok(false));

        let timeout = Err("remote RPC timed out".to_owned());
        assert_eq!(classify_upload_abort_probe_result(&timeout), Err(()));

        // Verify OnceCell::get_or_try_init leaves transient timeouts uncached so a later probe
        // can still cache `true`, while a definitive rejection caches `false`.
        let cell: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::new();
        let first = cell
            .get_or_try_init(|| async { classify_upload_abort_probe_result(&timeout) })
            .await
            .copied()
            .unwrap_or(false);
        assert!(!first);
        assert!(!cell.initialized(), "transient timeout must not be cached");

        let second = cell
            .get_or_try_init(|| async { classify_upload_abort_probe_result(&supported) })
            .await
            .copied()
            .unwrap_or(false);
        assert!(second);
        assert_eq!(cell.get(), Some(&true));

        let rejected_cell: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::new();
        let unsupported = Ok(KrpRpcMessage::Error {
            code: "unsupported_extension".into(),
            message: "unknown schema".into(),
        });
        let probe = rejected_cell
            .get_or_try_init(|| async { classify_upload_abort_probe_result(&unsupported) })
            .await
            .copied()
            .unwrap_or(false);
        assert!(!probe);
        assert_eq!(rejected_cell.get(), Some(&false));
    }
}
