//! Pure-Rust `zbus` client for `org.freedesktop.portal.RemoteDesktop` + `ScreenCast`
//! (`ConnectToEIS` + `OpenPipeWireRemote` + `RestoreToken` rotation).
//!
//! Strictly follows freedesktop xdg-desktop-portal specification:
//! - In combined `RemoteDesktop + ScreenCast` sessions, `persist_mode = 2` and `restore_token`
//!   are passed ONLY to `RemoteDesktop.SelectDevices` (never to `ScreenCast.SelectSources`).
//! - When `RemoteDesktop` is unavailable (e.g. wlroots / Sway / Hyprland `xdg-desktop-portal-wlr`),
//!   automatically degrades to `ScreenCast`-only session with `persist_mode` on `SelectSources`.
//! - Pre-subscribes to `org.freedesktop.portal.Request::Response` before invoking Portal methods
//!   to avoid D-Bus signal race conditions.
//! - Rotates and AEAD-seals every returned `restore_token` immediately on `Start()` success.

#[cfg(target_os = "linux")]
use std::collections::HashMap;
#[cfg(target_os = "linux")]
use std::future::poll_fn;
#[cfg(target_os = "linux")]
use std::os::fd::OwnedFd;
#[cfg(target_os = "linux")]
use std::pin::Pin;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex, OnceLock};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

#[cfg(target_os = "linux")]
use zbus::export::futures_core::Stream;
#[cfg(target_os = "linux")]
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

#[cfg(target_os = "linux")]
use super::portal_token_store;

#[cfg(target_os = "linux")]
pub const PORTAL_BUS_NAME: &str = "org.freedesktop.portal.Desktop";
#[cfg(target_os = "linux")]
pub const PORTAL_OBJECT_PATH: &str = "/org/freedesktop/portal/desktop";
#[cfg(target_os = "linux")]
pub const IFACE_REMOTE_DESKTOP: &str = "org.freedesktop.portal.RemoteDesktop";
#[cfg(target_os = "linux")]
pub const IFACE_SCREENCAST: &str = "org.freedesktop.portal.ScreenCast";
#[cfg(target_os = "linux")]
pub const IFACE_REQUEST: &str = "org.freedesktop.portal.Request";
#[cfg(target_os = "linux")]
pub const IFACE_SESSION: &str = "org.freedesktop.portal.Session";

#[cfg(target_os = "linux")]
pub const PORTAL_DEVICE_KEYBOARD: u32 = 1;
#[cfg(target_os = "linux")]
pub const PORTAL_DEVICE_POINTER: u32 = 2;
pub const PORTAL_SOURCE_MONITOR: u32 = 1;
#[cfg(target_os = "linux")]
pub const PORTAL_PERSIST_PERSISTENT: u32 = 2;
pub const PORTAL_CURSOR_HIDDEN: u32 = 1;
pub const PORTAL_CURSOR_EMBEDDED: u32 = 2;
pub const PORTAL_CURSOR_METADATA: u32 = 4;

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortalSessionKind {
    CombinedRemoteDesktop,
    ScreenCastOnly,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortalStreamInfo {
    pub node_id: u32,
    pub logical_x: i32,
    pub logical_y: i32,
    pub logical_w: u32,
    pub logical_h: u32,
    pub position_reported: bool,
    pub size_reported: bool,
    pub source_type: u32,
    pub mapping_id: Option<String>,
}

#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Default)]
pub struct PortalProbeInfo {
    pub dbus_reachable: bool,
    pub screencast_available: bool,
    pub screencast_version: u32,
    pub remote_desktop_available: bool,
    pub remote_desktop_version: u32,
    pub available_cursor_modes: u32,
}

#[cfg(target_os = "linux")]
static CONSECUTIVE_SILENT_RESTORE_FAILS: AtomicU32 = AtomicU32::new(0);

#[cfg(any(target_os = "linux", test))]
#[inline]
fn next_silent_restore_fail_state(prev_fails: u32, explicit_reject: bool) -> (u32, bool) {
    if explicit_reject {
        let next = prev_fails.saturating_add(1);
        (next, next >= 2)
    } else {
        (0, false)
    }
}

#[cfg(target_os = "linux")]
fn record_silent_restore_outcome(explicit_reject: bool) -> (u32, bool) {
    if explicit_reject {
        let prev = CONSECUTIVE_SILENT_RESTORE_FAILS.fetch_add(1, Ordering::AcqRel);
        next_silent_restore_fail_state(prev, true)
    } else {
        CONSECUTIVE_SILENT_RESTORE_FAILS.store(0, Ordering::Release);
        (0, false)
    }
}

/// Returns `true` only when the portal explicitly rejected, revoked, or invalidated the saved
/// `restore_token` (`PORTAL_START_DECLINED:1`, non-`CreateSession` `response=1`, or explicit
/// invalid/revoked/expired/cancelled token error).
/// `CreateSession` failures (it does not accept `restore_token`), generic `response=2` errors,
/// transient D-Bus, timeout, service-unavailable, or lockscreen errors preserve the token.
#[cfg(any(target_os = "linux", test))]
fn should_clear_portal_restore_token(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    if lower.contains("createsession")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("noreply")
        || lower.contains("serviceunknown")
        || lower.contains("unavailable")
        || lower.contains("disconnected")
        || lower.contains("connection reset")
        || lower.contains("stream closed unexpectedly")
        || lower.contains("locked")
        || lower.contains("portal_unsupported:")
    {
        return false;
    }
    if let Some(rest) = err.strip_prefix("PORTAL_START_DECLINED:")
        && rest.trim() == "1"
    {
        return true;
    }
    if lower.contains("failed with response=1") {
        let needle = "failed with response=1";
        let has_exact_code_1 = lower.match_indices(needle).any(|(idx, _)| {
            let after = &lower[idx + needle.len()..];
            after.is_empty() || !after.as_bytes()[0].is_ascii_digit()
        });
        if has_exact_code_1 {
            return true;
        }
    }
    lower.contains("invalid token")
        || lower.contains("invalid restore_token")
        || lower.contains("token revoked")
        || lower.contains("token expired")
        || lower.contains("revoked")
        || lower.contains("cancelled")
        || lower.contains("canceled")
}

/// Returns `true` when a failed `CombinedRemoteDesktop` portal session should automatically fall
/// back to a `ScreenCast`-only session. Only explicit user cancellation (`PORTAL_START_DECLINED:1`)
/// aborts without falling back.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn should_fallback_combined_to_screencast(err: &str) -> bool {
    let Some(rest) = err.strip_prefix("PORTAL_START_DECLINED:1") else {
        return true;
    };
    !rest.is_empty() && rest.as_bytes()[0].is_ascii_digit()
}

#[cfg(target_os = "linux")]
pub struct PortalNegotiatedSession {
    pub kind: PortalSessionKind,
    pub session_handle: String,
    pub streams: Vec<PortalStreamInfo>,
    pub granted_devices: u32,
    pub pipewire_fd: OwnedFd,
    pub eis_fd: Option<OwnedFd>,
    pub eis_connected: bool,
    pub cursor_mode_used: u32,
    /// `true` iff `Start()` returned a fresh `restore_token` that can be used to reopen silently.
    pub has_rotated_restore_token: bool,
    pub session_alive: Arc<AtomicBool>,
    pub conn: zbus::Connection,
}

#[cfg(target_os = "linux")]
pub async fn build_uncached_portal_proxy<'a>(
    conn: &'a zbus::Connection,
    path: &'a str,
    iface: &'a str,
) -> Result<zbus::Proxy<'a>, zbus::Error> {
    zbus::proxy::Builder::<zbus::Proxy<'a>>::new(conn)
        .destination(PORTAL_BUS_NAME)?
        .path(path)?
        .interface(iface)?
        .cache_properties(zbus::proxy::CacheProperties::No)
        .build()
        .await
}

#[cfg(target_os = "linux")]
async fn close_portal_session_async(conn: &zbus::Connection, session_handle: &str) {
    if let Ok(proxy) = build_uncached_portal_proxy(conn, session_handle, IFACE_SESSION).await {
        let _ = tokio::time::timeout(Duration::from_millis(500), proxy.call_method("Close", &()))
            .await;
    }
}

#[cfg(target_os = "linux")]
pub fn block_on_portal_safe<F: std::future::Future>(fut: F) -> F::Output {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::task::block_in_place(|| crate::runtime_handle().block_on(fut))
    } else {
        crate::runtime_handle().block_on(fut)
    }
}

#[cfg(target_os = "linux")]
impl PortalNegotiatedSession {
    pub fn close_session_sync(&self) {
        self.session_alive.store(false, Ordering::Release);
        let conn = self.conn.clone();
        let path = self.session_handle.clone();
        // Wait (bounded at 500ms in `close_portal_session_async`) even when called from a Tokio
        // worker so `org.freedesktop.portal.Session.Close` completes before any subsequent
        // `open_portal_session_blocking()` races against it on GNOME/Mutter.
        block_on_portal_safe(async move {
            close_portal_session_async(&conn, &path).await;
        });
    }
}

/// Computes the deterministic xdg-desktop-portal request object path from the caller's unique
/// D-Bus name (`:1.234` -> `1_234`) and `handle_token`.
pub fn portal_request_object_path(unique_name: &str, handle_token: &str) -> String {
    let sanitized = unique_name
        .trim()
        .trim_start_matches(':')
        .replace('.', "_");
    format!("/org/freedesktop/portal/desktop/request/{sanitized}/{handle_token}")
}

/// Picks the optimal cursor mode bit from `AvailableCursorModes` (Metadata=4 preferred over Embedded=2).
pub fn choose_portal_cursor_mode(available_modes: u32) -> u32 {
    if (available_modes & PORTAL_CURSOR_METADATA) != 0 {
        PORTAL_CURSOR_METADATA
    } else if (available_modes & PORTAL_CURSOR_EMBEDDED) != 0 {
        PORTAL_CURSOR_EMBEDDED
    } else {
        PORTAL_CURSOR_HIDDEN
    }
}

/// Parses `(i32, i32)` pair stored as either a D-Bus tuple `(ii)` or `[i32, i32]` array.
#[cfg(target_os = "linux")]
fn extract_i32_pair(val: &OwnedValue) -> Option<(i32, i32)> {
    match &**val {
        Value::Structure(st) => {
            let fields = st.fields();
            if fields.len() >= 2 {
                let a = value_as_i32(&fields[0])?;
                let b = value_as_i32(&fields[1])?;
                return Some((a, b));
            }
            None
        }
        Value::Array(arr) => {
            if arr.len() >= 2 {
                let a = value_as_i32(&arr[0])?;
                let b = value_as_i32(&arr[1])?;
                return Some((a, b));
            }
            None
        }
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn value_as_i32(v: &Value<'_>) -> Option<i32> {
    match v {
        Value::I32(n) => Some(*n),
        Value::U32(n) => i32::try_from(*n).ok(),
        Value::I64(n) => i32::try_from(*n).ok(),
        Value::U64(n) => i32::try_from(*n).ok(),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn value_as_u32(v: &Value<'_>) -> Option<u32> {
    match v {
        Value::U32(n) => Some(*n),
        Value::I32(n) if *n >= 0 => Some(*n as u32),
        Value::U64(n) => u32::try_from(*n).ok(),
        _ => None,
    }
}

/// Normalizes raw parsed portal stream metadata into `PortalStreamInfo`.
pub fn build_portal_stream_info(
    node_id: u32,
    pos: Option<(i32, i32)>,
    size: Option<(i32, i32)>,
    source_type: Option<u32>,
    mapping_id: Option<String>,
) -> PortalStreamInfo {
    let (logical_x, logical_y) = pos.unwrap_or((0, 0));
    let (raw_w, raw_h) = size.unwrap_or((1920, 1080));
    PortalStreamInfo {
        node_id,
        logical_x,
        logical_y,
        logical_w: u32::try_from(raw_w.max(1)).unwrap_or(1920),
        logical_h: u32::try_from(raw_h.max(1)).unwrap_or(1080),
        position_reported: pos.is_some(),
        size_reported: size.is_some_and(|(w, h)| w > 0 && h > 0),
        source_type: source_type.unwrap_or(PORTAL_SOURCE_MONITOR),
        mapping_id: mapping_id.filter(|s| !s.trim().is_empty()),
    }
}

#[cfg(target_os = "linux")]
static PORTAL_PROBE_CACHE: OnceLock<Mutex<(Option<Instant>, PortalProbeInfo)>> = OnceLock::new();

#[cfg(target_os = "linux")]
pub fn invalidate_portal_probe_cache() {
    if let Some(lk) = PORTAL_PROBE_CACHE.get()
        && let Ok(mut g) = lk.lock()
    {
        g.0 = None;
    }
}

#[cfg(target_os = "linux")]
async fn query_u32_prop(proxy: &zbus::Proxy<'_>, prop: &str) -> Option<u32> {
    proxy.get_property::<u32>(prop).await.ok()
}

#[cfg(target_os = "linux")]
async fn run_portal_probe_async(interactive: bool) -> PortalProbeInfo {
    let connect_timeout = if interactive {
        Duration::from_millis(3_000)
    } else {
        Duration::from_millis(800)
    };
    let prop_timeout = if interactive {
        Duration::from_millis(2_500)
    } else {
        Duration::from_millis(700)
    };
    let Ok(Ok(conn)) = tokio::time::timeout(connect_timeout, zbus::Connection::session()).await
    else {
        return PortalProbeInfo::default();
    };

    let sc_proxy = build_uncached_portal_proxy(&conn, PORTAL_OBJECT_PATH, IFACE_SCREENCAST)
        .await
        .ok();
    let rd_proxy = build_uncached_portal_proxy(&conn, PORTAL_OBJECT_PATH, IFACE_REMOTE_DESKTOP)
        .await
        .ok();

    let (sc_ver, sc_cursor) = if let Some(ref sc) = sc_proxy {
        let ver = tokio::time::timeout(prop_timeout, query_u32_prop(sc, "version"))
            .await
            .ok()
            .flatten()
            .unwrap_or(0);
        let curs = tokio::time::timeout(prop_timeout, query_u32_prop(sc, "AvailableCursorModes"))
            .await
            .ok()
            .flatten()
            .unwrap_or(0);
        (ver, curs)
    } else {
        (0, 0)
    };

    let rd_ver = if let Some(ref rd) = rd_proxy {
        tokio::time::timeout(prop_timeout, query_u32_prop(rd, "version"))
            .await
            .ok()
            .flatten()
            .unwrap_or(0)
    } else {
        0
    };

    PortalProbeInfo {
        dbus_reachable: true,
        screencast_available: sc_ver > 0,
        screencast_version: sc_ver,
        remote_desktop_available: rd_ver > 0,
        remote_desktop_version: rd_ver,
        available_cursor_modes: sc_cursor,
    }
}

#[cfg(target_os = "linux")]
fn run_portal_probe_in_helper_thread(interactive: bool) -> PortalProbeInfo {
    let handle = std::thread::Builder::new()
        .name("kuku-portal-probe".to_owned())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                return PortalProbeInfo::default();
            };
            rt.block_on(run_portal_probe_async(interactive))
        });
    match handle {
        Ok(jh) => jh.join().unwrap_or_default(),
        Err(_) => PortalProbeInfo::default(),
    }
}

#[cfg(target_os = "linux")]
pub fn probe_portal_desktop_available_interactive() -> PortalProbeInfo {
    let cell = PORTAL_PROBE_CACHE.get_or_init(|| Mutex::new((None, PortalProbeInfo::default())));
    let probed = if tokio::runtime::Handle::try_current().is_ok() {
        run_portal_probe_in_helper_thread(true)
    } else {
        block_on_portal_safe(run_portal_probe_async(true))
    };
    if let Ok(mut g) = cell.lock() {
        *g = (Some(Instant::now()), probed.clone());
    }
    probed
}

#[cfg(target_os = "linux")]
pub fn probe_portal_desktop_available() -> PortalProbeInfo {
    let cell = PORTAL_PROBE_CACHE.get_or_init(|| Mutex::new((None, PortalProbeInfo::default())));
    if let Ok(g) = cell.lock()
        && let Some(ts) = g.0
    {
        let ttl = if g.1.dbus_reachable && g.1.screencast_available {
            Duration::from_secs(5)
        } else {
            Duration::from_secs(1)
        };
        if ts.elapsed() < ttl {
            return g.1.clone();
        }
    }

    // Use a dedicated helper OS thread + current_thread Tokio runtime whenever called from a
    // Tokio thread (e.g. `spawn_blocking` or async worker) so cold/expired probes never return
    // stale defaults and never panic with "Cannot start a runtime from within a runtime".
    let probed = if tokio::runtime::Handle::try_current().is_ok() {
        run_portal_probe_in_helper_thread(false)
    } else {
        block_on_portal_safe(run_portal_probe_async(false))
    };
    if let Ok(mut g) = cell.lock() {
        *g = (Some(Instant::now()), probed.clone());
    }
    probed
}

#[cfg(target_os = "linux")]
async fn next_signal(stream: &mut zbus::proxy::SignalStream<'_>) -> Option<zbus::Message> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

#[cfg(target_os = "linux")]
fn next_token(prefix: &str) -> String {
    let raw = uuid::Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &raw[..12])
}

#[cfg(target_os = "linux")]
fn is_dbus_unsupported_err(err: &zbus::Error) -> bool {
    let msg = err.to_string().to_ascii_lowercase();
    msg.contains("unknownmethod")
        || msg.contains("unknowninterface")
        || msg.contains("notsupported")
        || msg.contains("serviceunknown")
        || msg.contains("unknownobject")
}

#[cfg(target_os = "linux")]
async fn call_portal_request<B>(
    conn: &zbus::Connection,
    proxy: &zbus::Proxy<'_>,
    method: &str,
    build_body: impl FnOnce(&str) -> B,
    handle_token: &str,
    timeout: Duration,
) -> Result<(u32, HashMap<String, OwnedValue>), String>
where
    B: serde::Serialize + zbus::zvariant::DynamicType,
{
    let unique = conn
        .unique_name()
        .ok_or_else(|| "D-Bus session connection has no unique name".to_owned())?
        .as_str();
    let req_path = portal_request_object_path(unique, handle_token);
    let req_proxy = build_uncached_portal_proxy(conn, req_path.as_str(), IFACE_REQUEST)
        .await
        .map_err(|e| format!("failed to build Portal Request proxy: {e}"))?;
    let mut sig_stream = req_proxy
        .receive_signal("Response")
        .await
        .map_err(|e| format!("failed to subscribe Portal Request::Response: {e}"))?;

    let body = build_body(handle_token);
    let reply = proxy
        .call_method(method, &body)
        .await
        .map_err(|e| {
            if is_dbus_unsupported_err(&e) {
                format!("PORTAL_UNSUPPORTED:{e}")
            } else {
                format!("Portal {method} call failed: {e}")
            }
        })?;

    let returned_path: Option<OwnedObjectPath> = reply.body().deserialize().ok();
    let alt_proxy = if let Some(ref rp) = returned_path
        && rp.as_str() != req_path
    {
        build_uncached_portal_proxy(conn, rp.as_str(), IFACE_REQUEST)
            .await
            .ok()
    } else {
        None
    };
    let mut alt_stream = if let Some(ref ap) = alt_proxy {
        ap.receive_signal("Response").await.ok()
    } else {
        None
    };

    let msg_res = tokio::time::timeout(timeout, async {
        if let Some(ref mut alt) = alt_stream {
            tokio::select! {
                m = next_signal(&mut sig_stream) => m,
                m = next_signal(alt) => m,
            }
        } else {
            next_signal(&mut sig_stream).await
        }
    })
    .await;

    let msg = match msg_res {
        Ok(Some(m)) => m,
        Ok(None) => return Err(format!("Portal {method} Response stream closed unexpectedly")),
        Err(_) => {
            if let Some(ref ap) = alt_proxy {
                let _ = tokio::time::timeout(Duration::from_millis(300), ap.call_method("Close", &())).await;
            }
            let _ = tokio::time::timeout(Duration::from_millis(300), req_proxy.call_method("Close", &())).await;
            return Err(format!("Portal {method} timed out waiting for user/compositor response"));
        }
    };

    let (code, results): (u32, HashMap<String, OwnedValue>) = msg
        .body()
        .deserialize()
        .map_err(|e| format!("Portal {method} Response decode failed: {e}"))?;
    Ok((code, results))
}

#[cfg(target_os = "linux")]
fn parse_start_results(
    results: &HashMap<String, OwnedValue>,
) -> (Vec<PortalStreamInfo>, u32, Option<String>) {
    let granted_devices = results
        .get("devices")
        .and_then(|v| value_as_u32(v))
        .unwrap_or(0);
    let restore_token = results
        .get("restore_token")
        .and_then(|v| match &**v {
            Value::Str(s) => Some(s.as_str().trim().to_owned()),
            _ => None,
        })
        .filter(|s| !s.is_empty());

    let mut streams = Vec::new();
    if let Some(raw_streams) = results.get("streams")
        && let Ok(parsed) = <Vec<(u32, HashMap<String, OwnedValue>)>>::try_from(raw_streams.clone())
    {
        for (node_id, props) in parsed {
            let pos = props.get("position").and_then(extract_i32_pair);
            let size = props.get("size").and_then(extract_i32_pair);
            let source_type = props.get("source_type").and_then(|v| value_as_u32(v));
            let mapping_id = props.get("mapping_id").and_then(|v| match &**v {
                Value::Str(s) => Some(s.as_str().to_owned()),
                _ => None,
            });
            streams.push(build_portal_stream_info(
                node_id,
                pos,
                size,
                source_type,
                mapping_id,
            ));
        }
    }
    (streams, granted_devices, restore_token)
}

#[cfg(target_os = "linux")]
fn spawn_session_closed_watcher(
    conn: zbus::Connection,
    session_handle: String,
    alive: Arc<AtomicBool>,
) {
    drop(crate::spawn_bg(async move {
        let Ok(proxy) = build_uncached_portal_proxy(&conn, session_handle.as_str(), IFACE_SESSION).await
        else {
            return;
        };
        let Ok(mut stream) = proxy.receive_signal("Closed").await else {
            return;
        };
        let _ = next_signal(&mut stream).await;
        alive.store(false, Ordering::Release);
        tracing::info!(%session_handle, "Wayland Portal Session::Closed signal received");
    }));
}

#[cfg(target_os = "linux")]
async fn negotiate_combined_session_once(
    conn: &zbus::Connection,
    cursor_mode: u32,
    available_cursor_modes: u32,
    remote_desktop_version: u32,
    restore_token: Option<&str>,
    interactive: bool,
) -> Result<(PortalNegotiatedSession, Option<String>), String> {
    let rd_proxy = build_uncached_portal_proxy(conn, PORTAL_OBJECT_PATH, IFACE_REMOTE_DESKTOP)
        .await
        .map_err(|e| format!("RemoteDesktop proxy error: {e}"))?;
    let sc_proxy = build_uncached_portal_proxy(conn, PORTAL_OBJECT_PATH, IFACE_SCREENCAST)
        .await
        .map_err(|e| format!("ScreenCast proxy error: {e}"))?;

    let sess_tok = next_token("kuku_sess");
    let h1 = next_token("kuku_cs");
    let (code, res) = call_portal_request(
        conn,
        &rd_proxy,
        "CreateSession",
        |ht| {
            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("handle_token", Value::from(ht.to_owned()));
            opts.insert("session_handle_token", Value::from(sess_tok.as_str()));
            (opts,)
        },
        &h1,
        Duration::from_secs(8),
    )
    .await?;
    if code != 0 {
        return Err(format!("RemoteDesktop.CreateSession failed with response={code}"));
    }
    let session_handle = res
        .get("session_handle")
        .and_then(|v| match &**v {
            Value::Str(s) => Some(s.as_str().to_owned()),
            Value::ObjectPath(p) => Some(p.as_str().to_owned()),
            _ => None,
        })
        .ok_or_else(|| "RemoteDesktop.CreateSession returned no session_handle".to_owned())?;

    let alive = Arc::new(AtomicBool::new(true));
    spawn_session_closed_watcher(conn.clone(), session_handle.clone(), Arc::clone(&alive));

    let sess_obj_path = match OwnedObjectPath::try_from(session_handle.as_str()) {
        Ok(p) => p,
        Err(e) => {
            alive.store(false, Ordering::Release);
            close_portal_session_async(conn, &session_handle).await;
            return Err(format!("invalid session_handle {session_handle}: {e}"));
        }
    };

    let outcome: Result<(PortalNegotiatedSession, Option<String>), String> = async {
        let h2 = next_token("kuku_sd");
        let sent_persist = remote_desktop_version >= 2;
        let sd_res = call_portal_request(
            conn,
            &rd_proxy,
            "SelectDevices",
            |ht| {
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("handle_token", Value::from(ht.to_owned()));
                opts.insert(
                    "types",
                    Value::U32(PORTAL_DEVICE_KEYBOARD | PORTAL_DEVICE_POINTER),
                );
                if sent_persist {
                    opts.insert("persist_mode", Value::U32(PORTAL_PERSIST_PERSISTENT));
                    if let Some(tok) = restore_token {
                        opts.insert("restore_token", Value::from(tok));
                    }
                }
                (sess_obj_path.clone(), opts)
            },
            &h2,
            Duration::from_secs(8),
        )
        .await;
        let sd_first_err = match sd_res {
            Ok((0, _)) => None,
            Ok((1, _)) => return Err("RemoteDesktop.SelectDevices failed with response=1".to_owned()),
            Ok((code2, _)) => Some(format!("RemoteDesktop.SelectDevices failed with response={code2}")),
            Err(e) if e.starts_with("PORTAL_UNSUPPORTED:") => return Err(e),
            Err(e) => Some(e),
        };
        if let Some(first_err) = sd_first_err {
            if sent_persist && (interactive || restore_token.is_none()) {
                let msg = format!(
                    "RemoteDesktop.SelectDevices with persist_mode=2 failed ({first_err}); retrying without persist_mode/restore_token"
                );
                tracing::warn!("{msg}");
                kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                let h2_retry = next_token("kuku_sd_r");
                let (code2_retry, _) = call_portal_request(
                    conn,
                    &rd_proxy,
                    "SelectDevices",
                    |ht| {
                        let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                        opts.insert("handle_token", Value::from(ht.to_owned()));
                        opts.insert(
                            "types",
                            Value::U32(PORTAL_DEVICE_KEYBOARD | PORTAL_DEVICE_POINTER),
                        );
                        (sess_obj_path.clone(), opts)
                    },
                    &h2_retry,
                    Duration::from_secs(8),
                )
                .await?;
                if code2_retry != 0 {
                    return Err(format!(
                        "RemoteDesktop.SelectDevices retry failed with response={code2_retry} (first={first_err})"
                    ));
                }
            } else {
                return Err(first_err);
            }
        }

        let mut actual_cursor_mode = cursor_mode;
        let h3 = next_token("kuku_ss");
        let ss_res = call_portal_request(
            conn,
            &sc_proxy,
            "SelectSources",
            |ht| {
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("handle_token", Value::from(ht.to_owned()));
                opts.insert("types", Value::U32(PORTAL_SOURCE_MONITOR));
                opts.insert("multiple", Value::Bool(true));
                if cursor_mode != 0 {
                    opts.insert("cursor_mode", Value::U32(cursor_mode));
                }
                (sess_obj_path.clone(), opts)
            },
            &h3,
            Duration::from_secs(8),
        )
        .await;
        let ss_first_err = match ss_res {
            Ok((0, _)) => None,
            Ok((1, _)) => return Err("ScreenCast.SelectSources failed with response=1".to_owned()),
            Ok((code3, _)) => Some(format!("ScreenCast.SelectSources failed with response={code3}")),
            Err(e) if e.starts_with("PORTAL_UNSUPPORTED:") => return Err(e),
            Err(e) => Some(e),
        };
        if let Some(first_err) = ss_first_err {
            let fallback_cursor_mode = if (available_cursor_modes & PORTAL_CURSOR_EMBEDDED) != 0 {
                PORTAL_CURSOR_EMBEDDED
            } else {
                0
            };
            let msg = format!(
                "ScreenCast.SelectSources (combined) failed ({first_err}); retrying with multiple=false cursor_mode={fallback_cursor_mode}"
            );
            tracing::warn!("{msg}");
            kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
            let h3_retry = next_token("kuku_ss_r");
            let (code3_retry, _) = call_portal_request(
                conn,
                &sc_proxy,
                "SelectSources",
                |ht| {
                    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                    opts.insert("handle_token", Value::from(ht.to_owned()));
                    opts.insert("types", Value::U32(PORTAL_SOURCE_MONITOR));
                    opts.insert("multiple", Value::Bool(false));
                    if fallback_cursor_mode != 0 {
                        opts.insert("cursor_mode", Value::U32(fallback_cursor_mode));
                    }
                    (sess_obj_path.clone(), opts)
                },
                &h3_retry,
                Duration::from_secs(8),
            )
            .await?;
            if code3_retry != 0 {
                return Err(format!(
                    "ScreenCast.SelectSources retry failed with response={code3_retry} (first={first_err})"
                ));
            }
            actual_cursor_mode = fallback_cursor_mode;
        }

        let h4 = next_token("kuku_st");
        let start_timeout = if restore_token.is_some() {
            if interactive {
                Duration::from_secs(12)
            } else {
                // Silent restore completes in <500ms on compositors that honor the token;
                // cancel any unexpected unattended modal at 4s before controller watchdog failover.
                Duration::from_secs(4)
            }
        } else {
            Duration::from_secs(60)
        };
        let (code4, start_res) = call_portal_request(
            conn,
            &rd_proxy,
            "Start",
            |ht| {
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("handle_token", Value::from(ht.to_owned()));
                (sess_obj_path.clone(), "", opts)
            },
            &h4,
            start_timeout,
        )
        .await?;
        if code4 != 0 {
            return Err(format!("PORTAL_START_DECLINED:{code4}"));
        }

        let (streams, granted_devices, new_token) = parse_start_results(&start_res);
        if streams.is_empty() {
            return Err("RemoteDesktop.Start returned zero streams".to_owned());
        }

        let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
        let pw_reply = sc_proxy
            .call_method("OpenPipeWireRemote", &(sess_obj_path.clone(), empty_opts.clone()))
            .await
            .map_err(|e| format!("ScreenCast.OpenPipeWireRemote failed: {e}"))?;
        let pw_zv_fd: zbus::zvariant::OwnedFd = pw_reply
            .body()
            .deserialize()
            .map_err(|e| format!("OpenPipeWireRemote fd decode failed: {e}"))?;
        let pipewire_fd = OwnedFd::from(pw_zv_fd);

        let (eis_fd, eis_connected) =
            if remote_desktop_version >= 2 && super::portal_input::is_libei_available() {
                match rd_proxy
                    .call_method("ConnectToEIS", &(sess_obj_path, empty_opts))
                    .await
                {
                    Ok(msg) => match msg.body().deserialize::<zbus::zvariant::OwnedFd>() {
                        Ok(fd) => (Some(OwnedFd::from(fd)), true),
                        Err(_) => (None, true),
                    },
                    Err(e) => {
                        tracing::debug!(error = %e, "ConnectToEIS unavailable on this compositor/portal; using Notify* fallback");
                        (None, false)
                    }
                }
            } else {
                (None, false)
            };

        Ok((
            PortalNegotiatedSession {
                kind: PortalSessionKind::CombinedRemoteDesktop,
                session_handle: session_handle.clone(),
                streams,
                granted_devices,
                pipewire_fd,
                eis_fd,
                eis_connected,
                cursor_mode_used: actual_cursor_mode,
                has_rotated_restore_token: new_token.is_some(),
                session_alive: Arc::clone(&alive),
                conn: conn.clone(),
            },
            new_token,
        ))
    }
    .await;

    if outcome.is_err() {
        alive.store(false, Ordering::Release);
        close_portal_session_async(conn, &session_handle).await;
    }
    outcome
}

#[cfg(target_os = "linux")]
async fn negotiate_screencast_only_once(
    conn: &zbus::Connection,
    cursor_mode: u32,
    available_cursor_modes: u32,
    screencast_version: u32,
    restore_token: Option<&str>,
    interactive: bool,
) -> Result<(PortalNegotiatedSession, Option<String>), String> {
    let sc_proxy = build_uncached_portal_proxy(conn, PORTAL_OBJECT_PATH, IFACE_SCREENCAST)
        .await
        .map_err(|e| format!("ScreenCast proxy error: {e}"))?;

    let sess_tok = next_token("kuku_sc_sess");
    let h1 = next_token("kuku_sc_cs");
    let (code, res) = call_portal_request(
        conn,
        &sc_proxy,
        "CreateSession",
        |ht| {
            let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
            opts.insert("handle_token", Value::from(ht.to_owned()));
            opts.insert("session_handle_token", Value::from(sess_tok.as_str()));
            (opts,)
        },
        &h1,
        Duration::from_secs(8),
    )
    .await?;
    if code != 0 {
        return Err(format!("ScreenCast.CreateSession failed with response={code}"));
    }
    let session_handle = res
        .get("session_handle")
        .and_then(|v| match &**v {
            Value::Str(s) => Some(s.as_str().to_owned()),
            Value::ObjectPath(p) => Some(p.as_str().to_owned()),
            _ => None,
        })
        .ok_or_else(|| "ScreenCast.CreateSession returned no session_handle".to_owned())?;

    let alive = Arc::new(AtomicBool::new(true));
    spawn_session_closed_watcher(conn.clone(), session_handle.clone(), Arc::clone(&alive));

    let sess_obj_path = match OwnedObjectPath::try_from(session_handle.as_str()) {
        Ok(p) => p,
        Err(e) => {
            alive.store(false, Ordering::Release);
            close_portal_session_async(conn, &session_handle).await;
            return Err(format!("invalid session_handle {session_handle}: {e}"));
        }
    };

    let outcome: Result<(PortalNegotiatedSession, Option<String>), String> = async {
        let mut actual_cursor_mode = cursor_mode;
        let h2 = next_token("kuku_sc_ss");
        let ss_res = call_portal_request(
            conn,
            &sc_proxy,
            "SelectSources",
            |ht| {
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("handle_token", Value::from(ht.to_owned()));
                opts.insert("types", Value::U32(PORTAL_SOURCE_MONITOR));
                opts.insert("multiple", Value::Bool(true));
                if cursor_mode != 0 {
                    opts.insert("cursor_mode", Value::U32(cursor_mode));
                }
                if screencast_version >= 4 {
                    opts.insert("persist_mode", Value::U32(PORTAL_PERSIST_PERSISTENT));
                    if let Some(tok) = restore_token {
                        opts.insert("restore_token", Value::from(tok));
                    }
                }
                (sess_obj_path.clone(), opts)
            },
            &h2,
            Duration::from_secs(8),
        )
        .await;
        let ss_first_err = match ss_res {
            Ok((0, _)) => None,
            Ok((1, _)) => return Err("ScreenCast.SelectSources failed with response=1".to_owned()),
            Ok((code2, _)) => Some(format!("ScreenCast.SelectSources failed with response={code2}")),
            Err(e) if e.starts_with("PORTAL_UNSUPPORTED:") => return Err(e),
            Err(e) => Some(e),
        };
        if let Some(first_err) = ss_first_err {
            let fallback_cursor_mode = if (available_cursor_modes & PORTAL_CURSOR_EMBEDDED) != 0 {
                PORTAL_CURSOR_EMBEDDED
            } else {
                0
            };
            let msg = format!(
                "ScreenCast.SelectSources (screencast-only) failed ({first_err}); retrying with multiple=false cursor_mode={fallback_cursor_mode}"
            );
            tracing::warn!("{msg}");
            kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
            let h2_retry = next_token("kuku_sc_ss_r");
            let (code2_retry, _) = call_portal_request(
                conn,
                &sc_proxy,
                "SelectSources",
                |ht| {
                    let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                    opts.insert("handle_token", Value::from(ht.to_owned()));
                    opts.insert("types", Value::U32(PORTAL_SOURCE_MONITOR));
                    opts.insert("multiple", Value::Bool(false));
                    if fallback_cursor_mode != 0 {
                        opts.insert("cursor_mode", Value::U32(fallback_cursor_mode));
                    }
                    if screencast_version >= 4 {
                        opts.insert("persist_mode", Value::U32(PORTAL_PERSIST_PERSISTENT));
                        if let Some(tok) = restore_token {
                            opts.insert("restore_token", Value::from(tok));
                        }
                    }
                    (sess_obj_path.clone(), opts)
                },
                &h2_retry,
                Duration::from_secs(8),
            )
            .await?;
            if code2_retry != 0 {
                return Err(format!(
                    "ScreenCast.SelectSources retry failed with response={code2_retry} (first={first_err})"
                ));
            }
            actual_cursor_mode = fallback_cursor_mode;
        }

        let h3 = next_token("kuku_sc_st");
        let start_timeout = if restore_token.is_some() {
            if interactive {
                Duration::from_secs(12)
            } else {
                Duration::from_secs(4)
            }
        } else {
            Duration::from_secs(60)
        };
        let (code3, start_res) = call_portal_request(
            conn,
            &sc_proxy,
            "Start",
            |ht| {
                let mut opts: HashMap<&str, Value<'_>> = HashMap::new();
                opts.insert("handle_token", Value::from(ht.to_owned()));
                (sess_obj_path.clone(), "", opts)
            },
            &h3,
            start_timeout,
        )
        .await?;
        if code3 != 0 {
            return Err(format!("PORTAL_START_DECLINED:{code3}"));
        }

        let (streams, _devices, new_token) = parse_start_results(&start_res);
        if streams.is_empty() {
            return Err("ScreenCast.Start returned zero streams".to_owned());
        }

        let empty_opts: HashMap<&str, Value<'_>> = HashMap::new();
        let pw_reply = sc_proxy
            .call_method("OpenPipeWireRemote", &(sess_obj_path, empty_opts))
            .await
            .map_err(|e| format!("ScreenCast.OpenPipeWireRemote failed: {e}"))?;
        let pw_zv_fd: zbus::zvariant::OwnedFd = pw_reply
            .body()
            .deserialize()
            .map_err(|e| format!("OpenPipeWireRemote fd decode failed: {e}"))?;

        Ok((
            PortalNegotiatedSession {
                kind: PortalSessionKind::ScreenCastOnly,
                session_handle: session_handle.clone(),
                streams,
                granted_devices: 0,
                pipewire_fd: OwnedFd::from(pw_zv_fd),
                eis_fd: None,
                eis_connected: false,
                cursor_mode_used: actual_cursor_mode,
                has_rotated_restore_token: new_token.is_some(),
                session_alive: Arc::clone(&alive),
                conn: conn.clone(),
            },
            new_token,
        ))
    }
    .await;

    if outcome.is_err() {
        alive.store(false, Ordering::Release);
        close_portal_session_async(conn, &session_handle).await;
    }
    outcome
}

/// Negotiates a Wayland `xdg-desktop-portal` session synchronously (blocking on the backend Tokio
/// runtime), automatically handling `RemoteDesktop+ScreenCast` vs `ScreenCast`-only fallback and
/// single-use `restore_token` rotation.
///
/// When `interactive == false`, never triggers an unsolicited OS popup if no saved `restore_token`
/// exists, and clears any stale token if the silent restore is declined.
#[cfg(target_os = "linux")]
pub fn open_portal_session_blocking(
    interactive: bool,
) -> Result<PortalNegotiatedSession, String> {
    let data_dir = kuku_remote::portable::resolve_remote_data_dir();
    let tok_key = portal_token_store::current_portal_token_key();
    let saved = portal_token_store::load_restore_token(&data_dir, &tok_key);

    if !interactive && saved.is_none() {
        return Err("portal_no_restore_token_for_silent_start".to_owned());
    }

    let probe = if interactive {
        probe_portal_desktop_available_interactive()
    } else {
        probe_portal_desktop_available()
    };
    if !probe.dbus_reachable {
        return Err("portal_dbus_session_unreachable".to_owned());
    }
    if !interactive && !probe.screencast_available {
        return Err("portal_screencast_unavailable".to_owned());
    }
    let cursor_mode = if probe.available_cursor_modes == 0 {
        0
    } else {
        choose_portal_cursor_mode(probe.available_cursor_modes)
    };

    let session_locked = crate::desktop_host::platform::is_session_locked_fast();

    block_on_portal_safe(async {
        let conn = zbus::Connection::session()
            .await
            .map_err(|e| format!("D-Bus session connect failed: {e}"))?;

        let (saved_tok, saved_was_combined) = match saved {
            Some((t, c)) => (Some(t), c),
            None => (None, true),
        };
        let mut sc_restore_token = saved_tok.clone();
        let mut combined_fallback_err: Option<String> = None;

        let try_combined =
            probe.remote_desktop_available && (saved_was_combined || (interactive && saved_tok.is_none()));
        if try_combined {
            match negotiate_combined_session_once(
                &conn,
                cursor_mode,
                probe.available_cursor_modes,
                probe.remote_desktop_version,
                saved_tok.as_deref(),
                interactive,
            )
            .await
            {
                Ok((sess, new_tok)) => {
                    CONSECUTIVE_SILENT_RESTORE_FAILS.store(0, Ordering::Release);
                    if let Some(nt) = new_tok {
                        if let Err(e) = portal_token_store::save_restore_token(
                            &data_dir,
                            &tok_key,
                            "combined",
                            &nt,
                        ) {
                            let msg = format!(
                                "failed to persist Wayland portal restore_token (combined, rd_ver={}, sc_ver={}): {e}",
                                probe.remote_desktop_version, probe.screencast_version
                            );
                            tracing::warn!("{msg}");
                            kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                        }
                    } else {
                        let msg = format!(
                            "Wayland portal Start succeeded without restore_token (kind=combined, rd_ver={}, sc_ver={})",
                            probe.remote_desktop_version, probe.screencast_version
                        );
                        tracing::warn!("{msg}");
                        kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                    }
                    return Ok(sess);
                }
                Err(err) => {
                    if !should_fallback_combined_to_screencast(&err) {
                        if !interactive && saved_tok.is_some() {
                            if !session_locked && should_clear_portal_restore_token(&err) {
                                let (fails, should_clear) = record_silent_restore_outcome(true);
                                if should_clear {
                                    tracing::warn!(
                                        fails,
                                        error = %err,
                                        "portal explicitly rejected saved restore_token; clearing token"
                                    );
                                    let _ =
                                        portal_token_store::clear_restore_token(&data_dir, &tok_key);
                                }
                            } else {
                                let _ = record_silent_restore_outcome(false);
                                tracing::warn!(
                                    session_locked,
                                    error = %err,
                                    "portal Start declined while locked or non-revocation; preserving restore_token"
                                );
                            }
                        }
                        return Err(err);
                    }
                    if interactive {
                        let mut fallback_err = err;
                        if saved_tok.is_some()
                            && !fallback_err.starts_with("PORTAL_UNSUPPORTED:")
                            && !session_locked
                            && should_clear_portal_restore_token(&fallback_err)
                        {
                            let _ = portal_token_store::clear_restore_token(&data_dir, &tok_key);
                            match negotiate_combined_session_once(
                                &conn,
                                cursor_mode,
                                probe.available_cursor_modes,
                                probe.remote_desktop_version,
                                None,
                                true,
                            )
                            .await
                            {
                                Ok((sess, new_tok)) => {
                                    CONSECUTIVE_SILENT_RESTORE_FAILS.store(0, Ordering::Release);
                                    if let Some(nt) = new_tok {
                                        if let Err(e) = portal_token_store::save_restore_token(
                                            &data_dir,
                                            &tok_key,
                                            "combined",
                                            &nt,
                                        ) {
                                            let msg = format!(
                                                "failed to persist Wayland portal restore_token (combined-reauth, rd_ver={}, sc_ver={}): {e}",
                                                probe.remote_desktop_version, probe.screencast_version
                                            );
                                            tracing::warn!("{msg}");
                                            kuku_proto::record_diag(
                                                kuku_proto::DiagLevel::Warn,
                                                "host.perm",
                                                &msg,
                                            );
                                        }
                                    } else {
                                        let msg = format!(
                                            "Wayland portal Start succeeded without restore_token (kind=combined-reauth, rd_ver={}, sc_ver={})",
                                            probe.remote_desktop_version, probe.screencast_version
                                        );
                                        tracing::warn!("{msg}");
                                        kuku_proto::record_diag(
                                            kuku_proto::DiagLevel::Warn,
                                            "host.perm",
                                            &msg,
                                        );
                                    }
                                    return Ok(sess);
                                }
                                Err(err2) => {
                                    if !should_fallback_combined_to_screencast(&err2) {
                                        return Err(err2);
                                    }
                                    fallback_err = err2;
                                }
                            }
                        }
                        let msg = format!(
                            "Wayland CombinedRemoteDesktop portal failed ({fallback_err}); falling back to ScreenCast-only (rd_ver={}, sc_ver={})",
                            probe.remote_desktop_version, probe.screencast_version
                        );
                        tracing::warn!("{msg}");
                        kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                        combined_fallback_err = Some(fallback_err);
                        sc_restore_token = None;
                    } else if err.starts_with("PORTAL_UNSUPPORTED:") {
                        let msg = format!(
                            "RemoteDesktop portal unsupported during silent restore ({err}); falling back to ScreenCast-only"
                        );
                        tracing::info!("{msg}");
                        kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                    } else if saved_tok.is_some() {
                        let explicit_reject =
                            !session_locked && should_clear_portal_restore_token(&err);
                        let (fails, should_clear) = record_silent_restore_outcome(explicit_reject);
                        if should_clear {
                            tracing::warn!(
                                fails,
                                error = %err,
                                "portal explicitly rejected/invalidated restore_token; clearing token"
                            );
                            let _ = portal_token_store::clear_restore_token(&data_dir, &tok_key);
                        } else if explicit_reject {
                            tracing::warn!(
                                fails,
                                error = %err,
                                "portal rejected silent restore_token; keeping for retry"
                            );
                        } else {
                            tracing::warn!(
                                session_locked,
                                error = %err,
                                "transient Wayland silent portal restore failure; keeping restore_token intact"
                            );
                        }
                        return Err(if explicit_reject {
                            "portal_token_revoked_or_stale".to_owned()
                        } else {
                            err
                        });
                    } else {
                        return Err(err);
                    }
                }
            }
        }

        // ScreenCast-only fallback (e.g. Hyprland / Sway, KDE Plasma 6 RemoteDesktop quirks, or
        // saved ScreenCast-only token)
        match negotiate_screencast_only_once(
            &conn,
            cursor_mode,
            probe.available_cursor_modes,
            probe.screencast_version,
            sc_restore_token.as_deref(),
            interactive,
        )
        .await
        {
            Ok((sess, new_tok)) => {
                CONSECUTIVE_SILENT_RESTORE_FAILS.store(0, Ordering::Release);
                if let Some(nt) = new_tok {
                    if let Err(e) = portal_token_store::save_restore_token(
                        &data_dir,
                        &tok_key,
                        "screencast_only",
                        &nt,
                    ) {
                        let msg = format!(
                            "failed to persist Wayland portal restore_token (screencast_only, rd_ver={}, sc_ver={}): {e}",
                            probe.remote_desktop_version, probe.screencast_version
                        );
                        tracing::warn!("{msg}");
                        kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                    }
                } else {
                    let msg = format!(
                        "Wayland portal Start succeeded without restore_token (kind=screencast_only, rd_ver={}, sc_ver={})",
                        probe.remote_desktop_version, probe.screencast_version
                    );
                    tracing::warn!("{msg}");
                    kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "host.perm", &msg);
                }
                Ok(sess)
            }
            Err(err) => {
                if !should_fallback_combined_to_screencast(&err) {
                    if !interactive && sc_restore_token.is_some() {
                        if !session_locked && should_clear_portal_restore_token(&err) {
                            let (fails, should_clear) = record_silent_restore_outcome(true);
                            if should_clear {
                                tracing::warn!(
                                    fails,
                                    error = %err,
                                    "portal explicitly rejected saved ScreenCast restore_token; clearing token"
                                );
                                let _ = portal_token_store::clear_restore_token(&data_dir, &tok_key);
                            }
                        } else {
                            let _ = record_silent_restore_outcome(false);
                            tracing::warn!(
                                session_locked,
                                error = %err,
                                "ScreenCast portal Start declined while locked or non-revocation; preserving restore_token"
                            );
                        }
                    }
                    return Err(err);
                }
                if sc_restore_token.is_some() {
                    let explicit_reject =
                        !session_locked && should_clear_portal_restore_token(&err);
                    if interactive {
                        if !explicit_reject {
                            tracing::warn!(
                                session_locked,
                                error = %err,
                                "transient Wayland ScreenCast error during interactive restore; preserving restore_token"
                            );
                            return Err(err);
                        }
                        let _ = portal_token_store::clear_restore_token(&data_dir, &tok_key);
                        let (sess, new_tok) = negotiate_screencast_only_once(
                            &conn,
                            cursor_mode,
                            probe.available_cursor_modes,
                            probe.screencast_version,
                            None,
                            true,
                        )
                        .await?;
                        CONSECUTIVE_SILENT_RESTORE_FAILS.store(0, Ordering::Release);
                        if let Some(nt) = new_tok {
                            if let Err(e) = portal_token_store::save_restore_token(
                                &data_dir,
                                &tok_key,
                                "screencast_only",
                                &nt,
                            ) {
                                let msg = format!(
                                    "failed to persist Wayland portal restore_token (screencast_only-reauth, rd_ver={}, sc_ver={}): {e}",
                                    probe.remote_desktop_version, probe.screencast_version
                                );
                                tracing::warn!("{msg}");
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "host.perm",
                                    &msg,
                                );
                            }
                        } else {
                            let msg = format!(
                                "Wayland portal Start succeeded without restore_token (kind=screencast_only-reauth, rd_ver={}, sc_ver={})",
                                probe.remote_desktop_version, probe.screencast_version
                            );
                            tracing::warn!("{msg}");
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "host.perm",
                                &msg,
                            );
                        }
                        return Ok(sess);
                    }
                    let (fails, should_clear) = record_silent_restore_outcome(explicit_reject);
                    if should_clear {
                        tracing::warn!(
                            fails,
                            error = %err,
                            "portal explicitly rejected/invalidated ScreenCast restore_token; clearing token"
                        );
                        let _ = portal_token_store::clear_restore_token(&data_dir, &tok_key);
                    } else if explicit_reject {
                        tracing::warn!(
                            fails,
                            error = %err,
                            "portal rejected silent ScreenCast restore_token; keeping for retry"
                        );
                    } else {
                        tracing::warn!(
                            session_locked,
                            error = %err,
                            "transient Wayland silent ScreenCast restore failure; keeping restore_token intact"
                        );
                    }
                    return Err(if explicit_reject {
                        "portal_token_revoked_or_stale".to_owned()
                    } else {
                        err
                    });
                }
                if let Some(ce) = combined_fallback_err {
                    Err(format!("combined={ce}; screencast={err}"))
                } else {
                    Err(err)
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_object_path_sanitizes_sender_name() {
        assert_eq!(
            portal_request_object_path(":1.234", "kuku_req_abc"),
            "/org/freedesktop/portal/desktop/request/1_234/kuku_req_abc"
        );
        assert_eq!(
            portal_request_object_path("1.99", "tok"),
            "/org/freedesktop/portal/desktop/request/1_99/tok"
        );
    }

    #[test]
    fn cursor_mode_prefers_metadata_then_embedded() {
        assert_eq!(
            choose_portal_cursor_mode(PORTAL_CURSOR_HIDDEN | PORTAL_CURSOR_EMBEDDED | PORTAL_CURSOR_METADATA),
            PORTAL_CURSOR_METADATA
        );
        assert_eq!(
            choose_portal_cursor_mode(PORTAL_CURSOR_HIDDEN | PORTAL_CURSOR_EMBEDDED),
            PORTAL_CURSOR_EMBEDDED
        );
        assert_eq!(choose_portal_cursor_mode(0), PORTAL_CURSOR_HIDDEN);
    }

    #[test]
    fn stream_info_clamps_invalid_dimensions() {
        let info = build_portal_stream_info(
            42,
            Some((-1920, 0)),
            Some((0, -5)),
            Some(PORTAL_SOURCE_MONITOR),
            Some("DP-1".into()),
        );
        assert_eq!(info.node_id, 42);
        assert_eq!((info.logical_x, info.logical_y), (-1920, 0));
        assert_eq!((info.logical_w, info.logical_h), (1, 1));
        assert_eq!(info.mapping_id.as_deref(), Some("DP-1"));
    }

    #[test]
    fn should_clear_portal_restore_token_preserves_on_transient_errors() {
        // Explicit rejection / revocation / cancellation clears token.
        assert!(should_clear_portal_restore_token("PORTAL_START_DECLINED:1"));
        assert!(should_clear_portal_restore_token(
            "ScreenCast.SelectSources failed with response=1"
        ));
        assert!(should_clear_portal_restore_token("invalid restore_token"));
        assert!(should_clear_portal_restore_token("token expired"));
        assert!(should_clear_portal_restore_token("token revoked"));
        assert!(should_clear_portal_restore_token("session cancelled by user"));

        // CreateSession (never accepts restore_token), generic response=2, transient D-Bus,
        // timeout, unavailable, lockscreen, and non-matching errors preserve token.
        assert!(!should_clear_portal_restore_token(
            "RemoteDesktop.CreateSession failed with response=2"
        ));
        assert!(!should_clear_portal_restore_token(
            "ScreenCast.CreateSession failed with response=2"
        ));
        assert!(!should_clear_portal_restore_token(
            "RemoteDesktop.CreateSession failed with response=1"
        ));
        assert!(!should_clear_portal_restore_token("PORTAL_START_DECLINED:2"));
        assert!(!should_clear_portal_restore_token(
            "RemoteDesktop.SelectDevices failed with response=2"
        ));
        assert!(!should_clear_portal_restore_token(
            "Portal Start timed out waiting for user/compositor response"
        ));
        assert!(!should_clear_portal_restore_token(
            "Portal SelectDevices call failed: org.freedesktop.DBus.Error.NoReply"
        ));
        assert!(!should_clear_portal_restore_token(
            "Portal CreateSession call failed: org.freedesktop.DBus.Error.ServiceUnknown"
        ));
        assert!(!should_clear_portal_restore_token(
            "D-Bus session connect failed: connection reset by peer"
        ));
        assert!(!should_clear_portal_restore_token(
            "Portal Start Response stream closed unexpectedly"
        ));
        assert!(!should_clear_portal_restore_token(
            "compositor session locked; portal unavailable"
        ));
        assert!(!should_clear_portal_restore_token(
            "ScreenCast.SelectSources failed with response=10"
        ));
        assert!(!should_clear_portal_restore_token(
            "PORTAL_UNSUPPORTED: Method not found"
        ));
        assert!(!should_clear_portal_restore_token(
            "ScreenCast.Start returned zero streams"
        ));
    }

    #[test]
    fn silent_restore_fail_state_increments_only_on_explicit_reject_and_resets_otherwise() {
        assert_eq!(next_silent_restore_fail_state(0, false), (0, false));
        assert_eq!(next_silent_restore_fail_state(1, false), (0, false));
        assert_eq!(next_silent_restore_fail_state(0, true), (1, false));
        assert_eq!(next_silent_restore_fail_state(1, true), (2, true));
    }

    #[test]
    fn should_fallback_combined_to_screencast_only_blocks_user_cancel() {
        // Explicit user cancellation (`response=1`) must NOT pop up a second ScreenCast dialog.
        assert!(!should_fallback_combined_to_screencast(
            "PORTAL_START_DECLINED:1"
        ));
        assert!(!should_fallback_combined_to_screencast(
            "PORTAL_START_DECLINED:1 (user cancelled)"
        ));

        // Any other combined-session failure must fall back to ScreenCast-only.
        assert!(should_fallback_combined_to_screencast(
            "PORTAL_UNSUPPORTED: org.freedesktop.DBus.Error.UnknownMethod"
        ));
        assert!(should_fallback_combined_to_screencast(
            "PORTAL_START_DECLINED:2"
        ));
        assert!(should_fallback_combined_to_screencast(
            "PORTAL_START_DECLINED:10"
        ));
        assert!(should_fallback_combined_to_screencast(
            "RemoteDesktop.Start returned zero streams"
        ));
        assert!(should_fallback_combined_to_screencast(
            "RemoteDesktop.SelectDevices failed with response=2"
        ));
        assert!(should_fallback_combined_to_screencast(
            "ScreenCast.SelectSources failed with response=2"
        ));
        assert!(should_fallback_combined_to_screencast(
            "Portal SelectDevices call failed: org.freedesktop.DBus.Error.InvalidArgs"
        ));
    }
}
