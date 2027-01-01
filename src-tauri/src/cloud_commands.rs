//! Compile-time gated KuKu Cloud Tauri IPC commands and background watchers.
//!
//! When the `cloud` Cargo feature is enabled (default), every command forwards to the live
//! `KuKu Cloud` client / mesh runtime. When `cloud` is disabled (`--no-default-features`),
//! minimal stub commands keep `tauri::generate_handler![]` intact while stripping all
//! cloud client, OAuth/SSO, QR login, OTA, announcement, changelog, feedback, and crash
//! upload code at compile time.

use std::collections::HashMap;
#[cfg(feature = "cloud")]
use std::sync::Arc;

#[cfg(feature = "cloud")]
use kuku_proto::{MeshNodeSummary, TransportPathKind};
#[cfg(feature = "cloud")]
use kuku_remote::{CloudClient, KrpRemoteClient};
use tauri::{AppHandle, State};
#[cfg(feature = "cloud")]
use tauri::{Emitter, Manager};

#[cfg(feature = "cloud")]
use crate::commands::{
    build_connected_host_view, ensure_active_cloud_lease_synced, force_sign_out_state,
    install_connected_client, persist_account_respecting_trust_mode,
    relaunch_clean_main_executable,
};
#[cfg(feature = "cloud")]
use crate::{AccountSessionView, ConnectedHostView, current_os_label};
use crate::RemoteAppState;

// ---------------------------------------------------------------------------
// Background Cloud Handle Sync Helpers & Watcher Cursor
// ---------------------------------------------------------------------------

#[cfg(feature = "cloud")]
pub(crate) fn poll_feedback_update_from_cloud_handle(
    state: &RemoteAppState,
    last_rev: &mut u64,
) -> Option<serde_json::Value> {
    let ch = state.cloud.handle.lock().ok()?;
    let handle = ch.as_ref()?;
    let (rev, ev_opt) = handle.feedback_event_snapshot();
    if rev > *last_rev {
        *last_rev = rev;
        return ev_opt;
    }
    None
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CloudNodesWatchCursor {
    pub handle_gen: u64,
    pub handle_ptr: usize,
    pub nodes_rev: u64,
}

#[cfg(feature = "cloud")]
pub(crate) fn sync_remote_host_identities_tick(
    state: &RemoteAppState,
    cursor: &mut CloudNodesWatchCursor,
    client_name_revs: &mut HashMap<String, u64>,
) -> (Option<Vec<MeshNodeSummary>>, bool) {
    let cur_gen = state.cloud.handle_gen_value();
    let cloud_nodes_update = {
        let ch = state.cloud.handle.lock().ok();
        ch.and_then(|guard| {
            guard.as_ref().and_then(|handle| {
                let cur_ptr = Arc::as_ptr(&handle.nodes) as usize;
                let (cur_rev, nodes) = handle.latest_nodes();
                let handle_changed =
                    cur_gen != cursor.handle_gen || cur_ptr != cursor.handle_ptr;
                if cur_rev == 0 {
                    if handle_changed {
                        cursor.handle_gen = cur_gen;
                        cursor.handle_ptr = cur_ptr;
                        cursor.nodes_rev = 0;
                    }
                    None
                } else if handle_changed || cur_rev != cursor.nodes_rev {
                    cursor.handle_gen = cur_gen;
                    cursor.handle_ptr = cur_ptr;
                    cursor.nodes_rev = cur_rev;
                    Some(nodes)
                } else {
                    None
                }
            })
        })
    };

    let mut hosts_changed = false;
    let mut name_updates: HashMap<String, String> = HashMap::new();
    let mut node_by_id: HashMap<String, MeshNodeSummary> = HashMap::new();

    if let Some(ref nodes) = cloud_nodes_update {
        for n in nodes {
            let trimmed = n.display_name.trim();
            if !trimmed.is_empty() {
                name_updates.insert(n.device_id.clone(), trimmed.to_owned());
            }
            node_by_id.insert(n.device_id.clone(), n.clone());
        }
    }

    if let Ok(map) = state.clients.lock() {
        let mut live_ids = std::collections::HashSet::with_capacity(map.len());
        for c in map.values() {
            if !c.is_connected() {
                continue;
            }
            live_ids.insert(c.host_id.clone());
            if let Some(next_name) = name_updates.get(&c.host_id)
                && c.update_host_name(next_name)
            {
                hosts_changed = true;
            }
            let cur_rev = c.host_info_revision();
            let prev_rev = client_name_revs.get(&c.host_id).copied().unwrap_or(0);
            if cur_rev != prev_rev {
                client_name_revs.insert(c.host_id.clone(), cur_rev);
                if prev_rev > 0 || cur_rev > 0 {
                    hosts_changed = true;
                    name_updates.insert(c.host_id.clone(), c.current_host_name());
                }
            }
        }
        client_name_revs.retain(|id, _| live_ids.contains(id));
    }

    if !name_updates.is_empty() {
        if let Ok(mut leases) = state.authorized_leases.write() {
            for lease in leases.values_mut() {
                if let Some(next_name) = name_updates.get(&lease.host_id) {
                    lease.host_name = next_name.clone();
                }
                if let Some(fresh_node) = node_by_id.get(&lease.host_id) {
                    lease.mesh_node = Some(fresh_node.clone());
                }
            }
        }
        let bm_dirty = if let Ok(mut bms) = state.bookmarks.write() {
            let mut dirty = false;
            for bm in bms.iter_mut() {
                if let Some(next_name) = name_updates.get(&bm.host_id)
                    && bm.host_name != *next_name
                {
                    bm.host_name = next_name.clone();
                    dirty = true;
                }
            }
            dirty
        } else {
            false
        };
        if bm_dirty {
            let _ = kuku_remote_backend::persist_bookmarks_in_state(state);
        }
    }

    (cloud_nodes_update, hosts_changed)
}

#[cfg(not(feature = "cloud"))]
pub(crate) fn sync_local_host_identities_tick(
    state: &RemoteAppState,
    client_name_revs: &mut HashMap<String, u64>,
) -> bool {
    let mut hosts_changed = false;
    let mut name_updates: HashMap<String, String> = HashMap::new();

    if let Ok(map) = state.clients.lock() {
        let mut live_ids = std::collections::HashSet::with_capacity(map.len());
        for c in map.values() {
            if !c.is_connected() {
                continue;
            }
            live_ids.insert(c.host_id.clone());
            let cur_rev = c.host_info_revision();
            let prev_rev = client_name_revs.get(&c.host_id).copied().unwrap_or(0);
            if cur_rev != prev_rev {
                client_name_revs.insert(c.host_id.clone(), cur_rev);
                if prev_rev > 0 || cur_rev > 0 {
                    hosts_changed = true;
                    name_updates.insert(c.host_id.clone(), c.current_host_name());
                }
            }
        }
        client_name_revs.retain(|id, _| live_ids.contains(id));
    }

    if !name_updates.is_empty() {
        if let Ok(mut leases) = state.authorized_leases.write() {
            for lease in leases.values_mut() {
                if let Some(next_name) = name_updates.get(&lease.host_id) {
                    lease.host_name = next_name.clone();
                }
            }
        }
        let bm_dirty = if let Ok(mut bms) = state.bookmarks.write() {
            let mut dirty = false;
            for bm in bms.iter_mut() {
                if let Some(next_name) = name_updates.get(&bm.host_id)
                    && bm.host_name != *next_name
                {
                    bm.host_name = next_name.clone();
                    dirty = true;
                }
            }
            dirty
        } else {
            false
        };
        if bm_dirty {
            let _ = kuku_remote_backend::persist_bookmarks_in_state(state);
        }
    }

    hosts_changed
}

/// Runs periodic cloud watchers during the main background tick loop (no-op when `!cloud`).
pub(crate) fn tick_cloud_watchers(
    st: &RemoteAppState,
    watcher_app: &AppHandle,
    tick: u32,
    cloud_nodes_cursor: &mut CloudNodesWatchCursor,
    last_feedback_rev: &mut u64,
    client_name_revs: &mut HashMap<String, u64>,
) {
    #[cfg(feature = "cloud")]
    {
        if let Some(updated_acc) = crate::commands::sync_account_from_cloud_handle(st) {
            let _ = watcher_app.emit("account-profile-updated", &updated_acc);
        }
        if let Some(fb_ev) = poll_feedback_update_from_cloud_handle(st, last_feedback_rev) {
            let _ = watcher_app.emit("feedback-updated", &fb_ev);
        }
        let (nodes_opt, hosts_changed) =
            sync_remote_host_identities_tick(st, cloud_nodes_cursor, client_name_revs);
        if let Some(updated_nodes) = nodes_opt {
            if kuku_remote_backend::ops::sync_self_device_name_from_cloud_nodes(st, &updated_nodes) {
                let host_status = kuku_remote_backend::ops::get_agent_host_status_inner(st);
                let _ = watcher_app.emit("agent-host-status-updated", &host_status);
            }
            let _ = watcher_app.emit("cloud-nodes-updated", &updated_nodes);
        }
        if hosts_changed {
            let _ = watcher_app.emit("connected-hosts-updated", ());
        }
        if tick.is_multiple_of(4)
            && kuku_remote_backend::ops::cloud_session_needs_maintenance(st)
            && let Some(maint_guard) = st.cloud.try_begin_session_maintenance()
        {
            let app_for_maint = watcher_app.clone();
            tauri::async_runtime::spawn(async move {
                let _guard = maint_guard;
                let Some(st) = app_for_maint.try_state::<RemoteAppState>() else {
                    return;
                };
                match kuku_remote_backend::ops::maintain_cloud_session_health(&st).await {
                    kuku_remote_backend::ops::CloudSessionHealthAction::Refreshed(acc) => {
                        let _ = app_for_maint.emit("account-profile-updated", &acc);
                    }
                    kuku_remote_backend::ops::CloudSessionHealthAction::SignedOut(_) => {
                        let _ = app_for_maint.emit(
                            "account-remotely-signed-out",
                            serde_json::json!({ "by": "cloud" }),
                        );
                    }
                    kuku_remote_backend::ops::CloudSessionHealthAction::Unchanged
                    | kuku_remote_backend::ops::CloudSessionHealthAction::TransientFailure(_) => {}
                }
            });
        }
    }

    #[cfg(not(feature = "cloud"))]
    {
        let _ = (tick, cloud_nodes_cursor, last_feedback_rev);
        if sync_local_host_identities_tick(st, client_name_revs) {
            use tauri::Emitter;
            let _ = watcher_app.emit("connected-hosts-updated", ());
        }
    }
}

#[cfg(feature = "cloud")]
fn purge_device_from_local_caches(state: &RemoteAppState, target_device_id: &str) {
    if let Ok(guard) = state.cloud.handle.lock()
        && let Some(ref handle) = *guard
    {
        handle.remove_cached_node(target_device_id);
    }
    if !kuku_remote::portable::is_portable_mode()
        && !kuku_remote::portable::is_read_only_portable()
    {
        let cache_path = state.data_dir.join("mesh_peers_cache.json");
        if let Ok(raw) = std::fs::read(&cache_path)
            && let Ok(mut cached) = serde_json::from_slice::<Vec<MeshNodeSummary>>(&raw)
        {
            let before = cached.len();
            cached.retain(|n| n.device_id != target_device_id);
            if cached.len() != before
                && let Ok(bytes) = serde_json::to_vec(&cached)
            {
                let _ = std::fs::write(&cache_path, bytes);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cloud Authentication, SSO, QR, Mesh, Relay, Profile, Feedback & OTA Commands
// ---------------------------------------------------------------------------

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn get_cloud_auth_context(
    cloud_url: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudAuthContextResponse, String> {
    Box::pin(kuku_remote_backend::ops::get_cloud_auth_context(
        cloud_url, &state,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn get_cloud_auth_context(
    cloud_url: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = cloud_url;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn get_cloud_auth_captcha(
    cloud_url: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudAuthCaptchaResponse, String> {
    Box::pin(kuku_remote_backend::ops::get_cloud_auth_captcha(
        cloud_url, &state,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn get_cloud_auth_captcha(
    cloud_url: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = cloud_url;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn send_cloud_auth_email_code(
    purpose: String,
    email: String,
    captcha_id: Option<String>,
    captcha_code: Option<String>,
    turnstile_token: Option<String>,
    locale: Option<String>,
    cloud_url: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudSendAuthEmailCodeResponse, String> {
    Box::pin(kuku_remote_backend::ops::send_cloud_auth_email_code(
        purpose,
        email,
        captcha_id,
        captcha_code,
        turnstile_token,
        locale,
        cloud_url,
        &state,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn send_cloud_auth_email_code(
    purpose: String,
    email: String,
    captcha_id: Option<String>,
    captcha_code: Option<String>,
    turnstile_token: Option<String>,
    locale: Option<String>,
    cloud_url: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (
        purpose,
        email,
        captcha_id,
        captcha_code,
        turnstile_token,
        locale,
        cloud_url,
    );
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn sign_in_pioneer_account(
    email: String,
    password: Option<String>,
    display_name: Option<String>,
    mode: Option<String>,
    cloud_url: Option<String>,
    email_code: Option<String>,
    turnstile_token: Option<String>,
    login_method: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AccountSessionView, String> {
    Box::pin(
        kuku_remote_backend::ops::sign_in_pioneer_account_with_verification(
            email,
            password,
            display_name,
            mode,
            cloud_url,
            email_code,
            turnstile_token,
            login_method,
            &state,
        ),
    )
    .await
}

#[cfg(not(feature = "cloud"))]
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn sign_in_pioneer_account(
    email: String,
    password: Option<String>,
    display_name: Option<String>,
    mode: Option<String>,
    cloud_url: Option<String>,
    email_code: Option<String>,
    turnstile_token: Option<String>,
    login_method: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (
        email,
        password,
        display_name,
        mode,
        cloud_url,
        email_code,
        turnstile_token,
        login_method,
    );
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn start_desktop_qr_login(
    cloud_url: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::qr_login::DesktopQrLoginChallengeView, String> {
    Box::pin(kuku_remote_backend::ops::start_desktop_qr_login(cloud_url, &state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn start_desktop_qr_login(
    cloud_url: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = cloud_url;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn list_control_oauth_providers(
    cloud_url: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::PublicOAuthProviderBrief>, String> {
    Box::pin(kuku_remote_backend::ops::list_control_oauth_providers(cloud_url, &state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn list_control_oauth_providers(
    cloud_url: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    let _ = cloud_url;
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn start_control_app_sso_login(
    _app: AppHandle,
    provider_hint: Option<String>,
    cloud_url: Option<String>,
    auth_scope: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::app_sso::AppSsoChallengeView, String> {
    Box::pin(kuku_remote_backend::ops::start_control_app_sso_login(
        provider_hint,
        cloud_url,
        auth_scope,
        &state,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn start_control_app_sso_login(
    _app: AppHandle,
    provider_hint: Option<String>,
    cloud_url: Option<String>,
    auth_scope: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (provider_hint, cloud_url, auth_scope);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn poll_control_app_sso_login(
    _app: AppHandle,
    ticket_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<crate::app_sso::AppSsoChallengeView, String> {
    Box::pin(kuku_remote_backend::ops::poll_control_app_sso_login(ticket_id, &state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn poll_control_app_sso_login(
    _app: AppHandle,
    ticket_id: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = ticket_id;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub fn cancel_control_app_sso_login() {
    kuku_remote_backend::ops::cancel_control_app_sso_login();
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub fn cancel_control_app_sso_login() {}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn list_my_oauth_identities(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::app_sso::OAuthIdentitiesSnapshot, String> {
    Box::pin(kuku_remote_backend::ops::list_my_oauth_identities(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn list_my_oauth_identities(
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn start_oauth_bind_flow(
    provider_code: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::app_sso::OAuthBindStartResult, String> {
    Box::pin(kuku_remote_backend::ops::start_oauth_bind_flow(provider_code, &state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn start_oauth_bind_flow(
    provider_code: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = provider_code;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn poll_oauth_bind_status(
    oauth_state: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::app_sso::OAuthBindStatusResult, String> {
    Box::pin(kuku_remote_backend::ops::poll_oauth_bind_status(oauth_state, &state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn poll_oauth_bind_status(
    oauth_state: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = oauth_state;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn unbind_oauth_provider(
    provider_code: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(kuku_remote_backend::ops::unbind_oauth_provider(provider_code, &state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn unbind_oauth_provider(
    provider_code: String,
    _state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let _ = provider_code;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn poll_desktop_qr_login(
    qr_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<crate::qr_login::DesktopQrLoginChallengeView, String> {
    Box::pin(kuku_remote_backend::ops::poll_desktop_qr_login(qr_id, &state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn poll_desktop_qr_login(
    qr_id: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = qr_id;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn scan_qr_login_uri(
    qr_uri: String,
    state: State<'_, RemoteAppState>,
) -> Result<crate::qr_login::ScannedQrLoginInfo, String> {
    crate::qr_login::scan_qr_login_from_mobile(&qr_uri, &state).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn scan_qr_login_uri(
    qr_uri: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = qr_uri;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn confirm_qr_login_uri(
    qr_uri: String,
    trust_mode: String,
    idle_timeout_mins: Option<u32>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(async move {
        crate::qr_login::confirm_qr_login_from_mobile(
            &qr_uri,
            &trust_mode,
            idle_timeout_mins.unwrap_or(30),
            &state,
        )
        .await
    })
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn confirm_qr_login_uri(
    qr_uri: String,
    trust_mode: String,
    idle_timeout_mins: Option<u32>,
    _state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let _ = (qr_uri, trust_mode, idle_timeout_mins);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn remote_sign_out_desktop_device(
    target_device_id: String,
    lan_addrs: Option<Vec<String>>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    if target_device_id.trim() == state.device_id {
        return Err("本机请直接使用账号卡片中的退出按钮".into());
    }
    let caller_os = current_os_label();

    ensure_active_cloud_lease_synced(&state);
    let (acc_url, acc_tok, acc_uid) = state
        .account
        .read()
        .map(|a| {
            (
                a.cloud_url.clone().filter(|s| !s.trim().is_empty()),
                a.access_token.clone().filter(|s| !s.trim().is_empty()),
                a.lease.as_ref().map(|l| l.user_id.clone()),
            )
        })
        .unwrap_or((None, None, None));

    let connected_client = state
        .clients
        .lock()
        .ok()
        .and_then(|map| map.get(&target_device_id).cloned())
        .filter(|c| c.is_connected());

    if let (Some(url), Some(tok)) = (acc_url, acc_tok) {
        let cli = CloudClient::new(&url);
        let mut cloud_res = cli
            .sign_out_remote_device(&tok, caller_os, &target_device_id)
            .await;
        if let Err(ref err_msg) = cloud_res
            && err_msg.contains("desktop_signout_forbidden")
            && !matches!(caller_os, "android" | "ios")
        {
            cloud_res = cli
                .sign_out_remote_device(&tok, "android", &target_device_id)
                .await;
        }
        cloud_res?;

        purge_device_from_local_caches(&state, &target_device_id);
        #[cfg(feature = "role-agent")]
        state.agent_backend.revoke_peer_controller(
            &target_device_id,
            None,
            "signed_out_remotely",
            kuku_remote::now_epoch_ms(),
        );
        if let Some(ref krp_cli) = connected_client {
            if matches!(caller_os, "android" | "ios") {
                let _ = krp_cli.sign_out_host_account().await;
            }
            krp_cli.disconnect();
        } else if matches!(caller_os, "android" | "ios")
            && let Some(addrs) = lan_addrs
        {
            for addr in addrs {
                if addr.trim().is_empty() || addr.ends_with(":0") {
                    continue;
                }
                if let Ok(Ok(krp_cli)) = tokio::time::timeout(
                    std::time::Duration::from_millis(1200),
                    KrpRemoteClient::connect_with_account(
                        &addr,
                        "KuKu-Mobile-Admin",
                        caller_os,
                        None,
                        Some(tok.clone()),
                        acc_uid.clone(),
                    ),
                )
                .await
                {
                    let ok = krp_cli.sign_out_host_account().await.is_ok();
                    krp_cli.disconnect();
                    if ok {
                        break;
                    }
                }
            }
        }
        if let Ok(mut map) = state.clients.lock()
            && let Some(removed) = map.remove(&target_device_id)
        {
            removed.disconnect();
        }
        state
            .port_mapping
            .on_host_disconnected(&target_device_id, None);
        return Ok(());
    }

    // Pure-LAN fallback when not signed into KuKu Cloud.
    let mut succeeded = false;
    let mut last_err = String::new();
    if let Some(cli) = connected_client {
        match cli.sign_out_host_account().await {
            Ok(()) => {
                cli.disconnect();
                if let Ok(mut map) = state.clients.lock() {
                    map.remove(&target_device_id);
                }
                state
                    .port_mapping
                    .on_host_disconnected(&target_device_id, None);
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
                std::time::Duration::from_millis(1500),
                KrpRemoteClient::connect(&addr, "KuKu-Controller", caller_os, None, None),
            )
            .await
            {
                match cli.sign_out_host_account().await {
                    Ok(()) => {
                        cli.disconnect();
                        succeeded = true;
                        break;
                    }
                    Err(e) => {
                        cli.disconnect();
                        last_err = e;
                    }
                }
            }
        }
    }
    if !succeeded {
        return Err(if last_err.is_empty() {
            "当前未连接该设备或未登录云端账号，无法远程退出".into()
        } else {
            last_err
        });
    }
    Ok(())
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn remote_sign_out_desktop_device(
    target_device_id: String,
    lan_addrs: Option<Vec<String>>,
    _state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let _ = (target_device_id, lan_addrs);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn list_cloud_mesh_nodes(
    state: State<'_, RemoteAppState>,
) -> Result<Vec<MeshNodeSummary>, String> {
    Box::pin(kuku_remote_backend::ops::list_cloud_mesh_nodes(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn list_cloud_mesh_nodes(
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn create_device_enroll_token(
    preset_name: Option<String>,
    allow_mcp: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudDeviceEnrollCreateResponse, String> {
    Box::pin(create_device_enroll_token_inner(
        preset_name,
        allow_mcp.unwrap_or(false),
        state,
    ))
    .await
}

#[cfg(feature = "cloud")]
async fn create_device_enroll_token_inner(
    preset_name: Option<String>,
    allow_mcp: bool,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudDeviceEnrollCreateResponse, String> {
    let (url_opt, token_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Err("请先登录 KuKu 云端账号后再生成一键接入命令".into());
    };
    let req = kuku_proto::CloudDeviceEnrollCreateRequest {
        preset_name: preset_name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        ttl_secs: Some(1800),
        allow_mcp,
    };
    CloudClient::new(&url)
        .create_device_enroll_token(&tok, &req)
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn create_device_enroll_token(
    preset_name: Option<String>,
    allow_mcp: Option<bool>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (preset_name, allow_mcp);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn rename_mesh_device(
    device_id: String,
    display_name: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudRenameMeshDeviceResponse, String> {
    Box::pin(kuku_remote_backend::ops::rename_mesh_device(
        device_id,
        display_name,
        &state,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn rename_mesh_device(
    device_id: String,
    display_name: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (device_id, display_name);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn refresh_cloud_policy(
    state: State<'_, RemoteAppState>,
) -> Result<AccountSessionView, String> {
    Box::pin(kuku_remote_backend::ops::refresh_cloud_policy(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn refresh_cloud_policy(
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn refresh_cloud_session(
    state: State<'_, RemoteAppState>,
) -> Result<AccountSessionView, String> {
    Box::pin(kuku_remote_backend::ops::refresh_cloud_session(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn refresh_cloud_session(
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn update_account_profile(
    display_name: Option<String>,
    avatar: Option<String>,
    client_prefs_json: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AccountSessionView, String> {
    Box::pin(update_account_profile_inner(
        display_name,
        avatar,
        client_prefs_json,
        state,
    ))
    .await
}

#[cfg(feature = "cloud")]
async fn update_account_profile_inner(
    display_name: Option<String>,
    avatar: Option<String>,
    client_prefs_json: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AccountSessionView, String> {
    let (url_opt, token_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    if let (Some(url), Some(tok)) = (url_opt, token_opt) {
        let req = kuku_proto::CloudUpdateProfileRequest {
            display_name: display_name.clone(),
            avatar: avatar.clone(),
            client_prefs_json: client_prefs_json.clone(),
        };
        let profile = CloudClient::new(&url).update_profile(&tok, &req).await?;
        let mut updated = state.account.read().map(|g| g.clone()).unwrap_or_default();
        updated.display_name = Some(profile.display_name.clone());
        updated.avatar = Some(profile.avatar.clone()).filter(|s| !s.is_empty());
        if let Some(cp) = profile.client_prefs_json.or(client_prefs_json) {
            updated.client_prefs_json = if cp.trim().is_empty() { None } else { Some(cp) };
        }
        if let Ok(mut g) = state.account.write() {
            *g = updated.clone();
        }
        state.cloud.record_local_profile_update(
            &profile.display_name,
            &profile.avatar,
            updated.client_prefs_json.as_deref(),
        );
        persist_account_respecting_trust_mode(&state.data_dir, &updated);
        return Ok(kuku_remote_backend::ops::get_account_session(&state));
    }
    let mut updated = state.account.read().map(|g| g.clone()).unwrap_or_default();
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
    if let Some(cp) = client_prefs_json {
        let clean = cp.trim().to_owned();
        updated.client_prefs_json = if clean.is_empty() { None } else { Some(clean) };
    }
    if let Ok(mut g) = state.account.write() {
        *g = updated.clone();
    }
    persist_account_respecting_trust_mode(&state.data_dir, &updated);
    Ok(updated)
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn update_account_profile(
    display_name: Option<String>,
    avatar: Option<String>,
    client_prefs_json: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (display_name, avatar, client_prefs_json);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn change_cloud_password(
    current_password: String,
    new_password: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    if new_password.chars().count() < 6 {
        return Err("new password must be at least 6 characters".into());
    }
    let (url_opt, token_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Err("not signed in to KuKu Cloud".into());
    };
    CloudClient::new(&url)
        .change_password(&tok, &current_password, &new_password)
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn change_cloud_password(
    current_password: String,
    new_password: String,
    _state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let _ = (current_password, new_password);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[tauri::command]
pub fn get_ios_webcontent_crash_count() -> Result<u32, String> {
    Ok(kuku_remote_backend::ios_webcontent_crash_count())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn send_account_email_change_code(
    new_email: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::cloud::AccountEmailChangeCodeResponse, String> {
    Box::pin(kuku_remote_backend::ops::send_account_email_change_code(
        &state, new_email,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn send_account_email_change_code(
    new_email: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = new_email;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn change_account_email(
    app: AppHandle,
    new_email: String,
    code: Option<String>,
    current_password: Option<String>,
    set_password: Option<String>,
    totp_code: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::cloud::AccountEmailChangeResponse, String> {
    let res = Box::pin(kuku_remote_backend::ops::change_account_email(
        &state,
        new_email,
        code,
        current_password,
        set_password,
        totp_code,
    ))
    .await?;
    let updated = kuku_remote_backend::ops::get_account_session(&state);
    let _ = app.emit("account-profile-updated", &updated);
    Ok(res)
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn change_account_email(
    _app: AppHandle,
    new_email: String,
    code: Option<String>,
    current_password: Option<String>,
    set_password: Option<String>,
    totp_code: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (new_email, code, current_password, set_password, totp_code);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn request_cloud_password_reset(
    email: String,
    locale: Option<String>,
    cloud_url: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<u32, String> {
    let base_url = cloud_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            state
                .account
                .read()
                .ok()
                .and_then(|a| a.cloud_url.clone())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    let res = CloudClient::new(&base_url)
        .request_password_reset(&email, locale.as_deref().unwrap_or("en"))
        .await?;
    Ok(res.cooldown_secs)
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn request_cloud_password_reset(
    email: String,
    locale: Option<String>,
    cloud_url: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<u32, String> {
    let _ = (email, locale, cloud_url);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn confirm_cloud_password_reset(
    email: String,
    code: String,
    new_password: String,
    cloud_url: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    if new_password.trim().chars().count() < 6 {
        return Err("new password must be at least 6 characters".into());
    }
    let base_url = cloud_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| {
            state
                .account
                .read()
                .ok()
                .and_then(|a| a.cloud_url.clone())
                .filter(|s| !s.trim().is_empty())
        })
        .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    CloudClient::new(&base_url)
        .confirm_password_reset(&email, &code, &new_password)
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn confirm_cloud_password_reset(
    email: String,
    code: String,
    new_password: String,
    cloud_url: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let _ = (email, code, new_password, cloud_url);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn fetch_app_changelogs(
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::PublicChangelogEntry>, String> {
    let base_url = state
        .account
        .read()
        .ok()
        .and_then(|a| a.cloud_url.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    CloudClient::new(&base_url)
        .fetch_public_changelogs("kuku-remote")
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn fetch_app_changelogs(
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn submit_app_feedback(
    payload: kuku_proto::CloudFeedbackSubmitRequest,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudFeedbackSubmitResponse, String> {
    let (base_url, tok_opt) = state
        .account
        .read()
        .ok()
        .map(|a| {
            let u = a
                .cloud_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
            (u, a.access_token.clone())
        })
        .unwrap_or_else(|| (kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned(), None));
    let effective_tok = if payload.bind_account == Some(false) {
        None
    } else {
        tok_opt.as_deref()
    };
    CloudClient::new(&base_url)
        .submit_feedback(effective_tok, &payload)
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn submit_app_feedback(
    payload: serde_json::Value,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = payload;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
fn build_plugin_market_http_client(bypass_proxy: bool) -> Result<reqwest::Client, String> {
    let tls = kuku_remote::rustls_http_client_config()
        .map_err(|e| format!("tls config init failed: {e}"))?;
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .connect_timeout(std::time::Duration::from_millis(4500))
        .timeout(std::time::Duration::from_secs(15))
        .tcp_nodelay(true)
        .user_agent(concat!("KuKuRemote/", env!("CARGO_PKG_VERSION")));
    if bypass_proxy {
        builder = builder.no_proxy();
    } else {
        builder = builder.proxy(reqwest::Proxy::custom(
            kuku_remote::system_proxy::resolve_http_proxy_for_url,
        ));
    }
    builder
        .build()
        .map_err(|e| format!("http client init failed: {e}"))
}

#[cfg(feature = "cloud")]
fn plugin_market_candidate_origins(requested_base_url: &str) -> Vec<String> {
    let trimmed = requested_base_url.trim().trim_end_matches('/');
    let (primary, fallbacks) = kuku_remote::cloud::resolve_effective_cloud_base_url(trimmed);
    let mut out = Vec::with_capacity(1 + fallbacks.len());
    let mut seen = std::collections::HashSet::with_capacity(1 + fallbacks.len());
    for candidate in std::iter::once(primary).chain(fallbacks) {
        let clean = candidate.trim().trim_end_matches('/');
        if clean.is_empty() {
            continue;
        }
        let key = clean.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(clean.to_owned());
        }
    }
    out
}

#[cfg(feature = "cloud")]
fn sanitize_plugin_market_diag_path(path: &str) -> &str {
    path.split('?').next().unwrap_or(path)
}

#[cfg(feature = "cloud")]
fn extract_plugin_market_host(origin: &str) -> String {
    reqwest::Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "<invalid-host>".to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn cloud_plugin_market_api(
    method: String,
    path: String,
    body_json: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    if !kuku_remote_backend::plugin_host::is_dynamic_plugins_allowed() {
        return Err("dynamic plugin marketplace is disabled in this channel".to_owned());
    }
    let clean_method = method.trim().to_ascii_uppercase();
    if clean_method != "GET" && clean_method != "POST" {
        return Err("unsupported HTTP method".to_owned());
    }
    let clean_path = path.trim();
    if !clean_path.starts_with("/v1/plugins/")
        || clean_path.len() > 256
        || clean_path.contains("..")
        || clean_path.contains("://")
        || clean_path.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("invalid plugin marketplace path".to_owned());
    }
    let (base_url, tok_opt) = state
        .account
        .read()
        .ok()
        .map(|a| {
            let u = a
                .cloud_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
            (u.trim_end_matches('/').to_owned(), a.access_token.clone())
        })
        .unwrap_or_else(|| {
            (
                kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL
                    .trim_end_matches('/')
                    .to_owned(),
                None,
            )
        });
    let origins = plugin_market_candidate_origins(&base_url);
    if origins.is_empty() {
        return Err("cloud base URL missing".to_owned());
    }
    let diag_path = sanitize_plugin_market_diag_path(clean_path);
    let request_body = if clean_method == "POST" {
        Some(body_json.unwrap_or_else(|| "{}".to_owned()))
    } else {
        None
    };
    let mut proxied_client: Option<reqwest::Client> = None;
    let mut direct_client: Option<reqwest::Client> = None;
    let mut last_err = String::from("network error");

    let mut resp_opt = None;
    let mut active_host = String::new();
    'attempts: for origin in &origins {
        let host = extract_plugin_market_host(origin);
        let url = format!("{origin}{clean_path}");
        for bypass_proxy in [false, true] {
            let client = if bypass_proxy {
                if direct_client.is_none() {
                    match build_plugin_market_http_client(true) {
                        Ok(c) => direct_client = Some(c),
                        Err(e) => {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "plugins.market",
                                &format!(
                                    "method={clean_method} path={diag_path} host={host} bypass_proxy=true client_init_err={e}"
                                ),
                            );
                            return Err(e);
                        }
                    }
                }
                direct_client.as_ref().expect("direct client initialized")
            } else {
                if proxied_client.is_none() {
                    match build_plugin_market_http_client(false) {
                        Ok(c) => proxied_client = Some(c),
                        Err(e) => {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "plugins.market",
                                &format!(
                                    "method={clean_method} path={diag_path} host={host} bypass_proxy=false client_init_err={e}"
                                ),
                            );
                            return Err(e);
                        }
                    }
                }
                proxied_client.as_ref().expect("proxied client initialized")
            };
            let mut req = if let Some(ref body) = request_body {
                client
                    .post(&url)
                    .header(reqwest::header::CONTENT_TYPE, "application/json")
                    .body(body.clone())
            } else {
                client.get(&url)
            };
            if let Some(tok) = tok_opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                req = req.bearer_auth(tok);
            }
            match req.send().await {
                Ok(resp) => {
                    resp_opt = Some(resp);
                    active_host = host;
                    break 'attempts;
                }
                Err(e) => {
                    let is_connect_err = e.is_connect();
                    let sanitized = e.without_url().to_string();
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "plugins.market",
                        &format!(
                            "method={clean_method} path={diag_path} host={host} bypass_proxy={bypass_proxy} connect_err={is_connect_err} transport_err={sanitized}"
                        ),
                    );
                    last_err = format!("network error: {sanitized}");
                    // Never retry non-idempotent POST after connect succeeded (request may already be committed).
                    if request_body.is_some() && !is_connect_err {
                        break 'attempts;
                    }
                }
            }
        }
    }
    let Some(mut resp) = resp_opt else {
        return Err(last_err);
    };
    const MAX_PLUGIN_MARKET_RESPONSE_BYTES: usize = 4 * 1024 * 1024;
    let status = resp.status();
    if let Some(len) = resp.content_length()
        && len > MAX_PLUGIN_MARKET_RESPONSE_BYTES as u64
    {
        return Err(format!(
            "response too large ({len} bytes > {MAX_PLUGIN_MARKET_RESPONSE_BYTES})"
        ));
    }
    let mut body_bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("response read error: {}", e.without_url()))?
    {
        if body_bytes.len().saturating_add(chunk.len()) > MAX_PLUGIN_MARKET_RESPONSE_BYTES {
            return Err(format!(
                "response too large (> {MAX_PLUGIN_MARKET_RESPONSE_BYTES} bytes)"
            ));
        }
        body_bytes.extend_from_slice(&chunk);
    }
    let text = String::from_utf8_lossy(&body_bytes).into_owned();
    if !status.is_success() {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "plugins.market",
            &format!(
                "method={clean_method} path={diag_path} host={active_host} http_status={}",
                status.as_u16()
            ),
        );
        let detail = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|v| {
                v.get("error")
                    .or_else(|| v.get("message"))
                    .and_then(|x| x.as_str())
                    .map(ToOwned::to_owned)
            })
            .unwrap_or_else(|| text.chars().take(160).collect());
        return Err(format!("HTTP {}: {}", status.as_u16(), detail));
    }
    if text.trim().is_empty() {
        return Ok(serde_json::json!({ "ok": true }));
    }
    serde_json::from_str::<serde_json::Value>(&text)
        .map_err(|e| format!("invalid json response: {e}"))
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn cloud_plugin_market_api(
    _method: String,
    _path: String,
    _body_json: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn lookup_app_feedback_tickets(
    tickets: Vec<kuku_proto::CloudFeedbackLookupTicket>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::CloudFeedbackStatusItem>, String> {
    let (base_url, tok_opt) = state
        .account
        .read()
        .ok()
        .map(|a| {
            let u = a
                .cloud_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
            (u, a.access_token.clone())
        })
        .unwrap_or_else(|| (kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned(), None));
    CloudClient::new(&base_url)
        .lookup_feedback_tickets(tok_opt.as_deref(), tickets, None)
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn lookup_app_feedback_tickets(
    tickets: Vec<serde_json::Value>,
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    let _ = tickets;
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn followup_app_feedback(
    feedback_id: String,
    payload: kuku_proto::CloudFeedbackFollowUpRequest,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudFeedbackFollowUpResponse, String> {
    let (base_url, tok_opt) = state
        .account
        .read()
        .ok()
        .map(|a| {
            let u = a
                .cloud_url
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
            (u, a.access_token.clone())
        })
        .unwrap_or_else(|| (kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned(), None));
    CloudClient::new(&base_url)
        .submit_feedback_followup(tok_opt.as_deref(), &feedback_id, &payload)
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn followup_app_feedback(
    feedback_id: String,
    payload: serde_json::Value,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (feedback_id, payload);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn delete_cloud_account(
    password: String,
    state: State<'_, RemoteAppState>,
) -> Result<AccountSessionView, String> {
    let (url_opt, token_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Err("not signed in to KuKu Cloud".into());
    };
    CloudClient::new(&url).delete_account(&tok, &password).await?;
    Ok(force_sign_out_state(&state, "account_deleted"))
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn delete_cloud_account(
    password: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = password;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn connect_cloud_relay_node(
    target_device_id: String,
    security_pin: Option<String>,
    preferred_official_node_id: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    let diag_target = target_device_id.trim().to_owned();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.connect",
        &format!(
            "connect_cloud_relay_node start target={diag_target} pref_node={preferred_official_node_id:?}"
        ),
    );
    let res = Box::pin(connect_cloud_relay_node_inner(
        target_device_id,
        security_pin,
        preferred_official_node_id,
        state,
        app,
    ))
    .await;
    if let Err(ref err) = res {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "net.connect",
            &format!("connect_cloud_relay_node failed target={diag_target}: {err}"),
        );
    }
    res
}

#[cfg(feature = "cloud")]
async fn connect_cloud_relay_node_inner(
    target_device_id: String,
    security_pin: Option<String>,
    preferred_official_node_id: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    if target_device_id.trim() == state.device_id {
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &target_device_id)?;
    ensure_active_cloud_lease_synced(&state);
    let (url_opt, token_opt, uid_opt) = state
        .account
        .read()
        .map(|a| {
            (
                a.cloud_url.clone(),
                a.access_token.clone(),
                a.lease.as_ref().map(|l| l.user_id.clone()),
            )
        })
        .unwrap_or((None, None, None));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Err("sign in to KuKu Cloud first to open a Relay session".into());
    };

    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    let ticket = CloudClient::new(&url)
        .open_relay_session_with_controller(
            &tok,
            Some(&state.device_id),
            Some(&local_client_name),
            Some(current_os_label()),
            &target_device_id,
            preferred_official_node_id.as_deref(),
        )
        .await?;

    let mut clean_pin = security_pin
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let connect_res = KrpRemoteClient::connect_via_relay_with_account(
        &ticket.controller_ws_url(),
        TransportPathKind::OfficialRelay,
        &local_client_name,
        current_os_label(),
        clean_pin.clone(),
        Some(tok),
        uid_opt,
    )
    .await;
    let client = match connect_res {
        Ok(c) => c,
        Err(err) => {
            if let Some(ref mut p) = clean_pin {
                kuku_remote::zeroize_string(p);
            }
            return Err(err);
        }
    };
    if client.host_id == state.device_id {
        client.disconnect();
        if let Some(ref mut p) = clean_pin {
            kuku_remote::zeroize_string(p);
        }
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    if let Err(err) =
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &client.host_id)
    {
        client.disconnect();
        if let Some(ref mut p) = clean_pin {
            kuku_remote::zeroize_string(p);
        }
        return Err(err);
    }

    let view = build_connected_host_view(
        &client,
        format!("relay://{}", target_device_id),
        client.is_connected(),
        client.active_transport_kind(),
        ticket.policy,
    );
    state.record_authorized_session_lease(&client, None, None, None, clean_pin.as_deref());
    if let Some(ref mut p) = clean_pin {
        kuku_remote::zeroize_string(p);
    }
    state.clear_silent_upgrade_backoff(&client.host_id);
    install_connected_client(&state, &app, &client);
    Ok(view)
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn connect_cloud_relay_node(
    target_device_id: String,
    security_pin: Option<String>,
    preferred_official_node_id: Option<String>,
    _state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<serde_json::Value, String> {
    let _ = (target_device_id, security_pin, preferred_official_node_id);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn list_official_relay_nodes(
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_remote_backend::ops::OfficialRelayNodeView>, String> {
    Box::pin(kuku_remote_backend::ops::list_official_relay_nodes_with_meta(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn list_official_relay_nodes(
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn sync_dynamic_network_profile(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::DynamicNetworkProfile, String> {
    let base_url = state
        .account
        .read()
        .ok()
        .and_then(|a| a.cloud_url.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    kuku_remote::refresh_network_profile_from_cloud(&base_url).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn sync_dynamic_network_profile(
    _state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::DynamicNetworkProfile, String> {
    Ok(kuku_remote::active_network_profile())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn flush_pending_rollback_feedback(
    state: State<'_, RemoteAppState>,
) -> Result<Option<kuku_proto::CloudFeedbackSubmitResponse>, String> {
    Box::pin(kuku_remote_backend::ops::flush_pending_rollback_feedback(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn flush_pending_rollback_feedback(
    _state: State<'_, RemoteAppState>,
) -> Result<Option<serde_json::Value>, String> {
    Ok(None)
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn submit_auto_rollback_feedback(
    input: kuku_remote_backend::ota_rollback::RollbackFeedbackInput,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::CloudFeedbackSubmitResponse, String> {
    Box::pin(kuku_remote_backend::ops::submit_auto_rollback_feedback(
        input, &state,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn submit_auto_rollback_feedback(
    input: serde_json::Value,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = input;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn check_app_update(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::AppUpdateCheckView, String> {
    Box::pin(kuku_remote_backend::ops::check_app_update(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn check_app_update(
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn force_official_update_check(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::AppUpdateCheckView, String> {
    Box::pin(kuku_remote_backend::ops::force_official_update_check(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn force_official_update_check(
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn download_and_install_app_update(
    _app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Box::pin(kuku_remote_backend::ops::download_and_install_app_update(&state)).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn download_and_install_app_update(
    _app: AppHandle,
    _state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn fetch_official_announcements(
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_remote::ClientAnnouncementItem>, String> {
    if kuku_remote_backend::ops::is_pure_self_hosted_or_community_mode(&state) {
        return Ok(Vec::new());
    }
    let base = kuku_remote_backend::ops::active_cloud_base_url(&state);
    CloudClient::new(&base)
        .fetch_public_announcements("kuku-remote")
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn fetch_official_announcements(
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn submit_anonymous_crash_report(
    report_id: String,
    consented_fields: Vec<String>,
    user_note: Option<String>,
    relaunch_after: Option<bool>,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::AnonymousCrashReportResponse, String> {
    Box::pin(submit_anonymous_crash_report_inner(
        report_id,
        consented_fields,
        user_note,
        relaunch_after,
        app,
        state,
    ))
    .await
}

#[cfg(feature = "cloud")]
async fn submit_anonymous_crash_report_inner(
    report_id: String,
    consented_fields: Vec<String>,
    user_note: Option<String>,
    relaunch_after: Option<bool>,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::AnonymousCrashReportResponse, String> {
    let explicit = crate::explicit_crash_dialog_file();
    let pending = kuku_proto::load_pending_crash_report(explicit.as_deref(), &state.data_dir)
        .filter(|r| r.report_id == report_id || explicit.is_some())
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

    let p_override = pending
        .pending_file_path
        .as_deref()
        .map(std::path::PathBuf::from)
        .or(explicit.clone());
    kuku_proto::remove_pending_crash_report(
        &pending.report_id,
        &state.data_dir,
        p_override.as_deref(),
    );

    if relaunch_after.unwrap_or(false) {
        relaunch_clean_main_executable();
    }
    if crate::is_crash_dialog_mode() {
        crate::desktop_tray::mark_quitting();
        app.exit(0);
    }
    Ok(res)
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn submit_anonymous_crash_report(
    report_id: String,
    consented_fields: Vec<String>,
    user_note: Option<String>,
    relaunch_after: Option<bool>,
    _app: AppHandle,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (report_id, consented_fields, user_note, relaunch_after);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn provision_portable_usb(
    req: kuku_remote_backend::piv_auth::PivProvisionRequest,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Box::pin(kuku_remote_backend::piv_auth::provision_portable_usb(
        &state, req,
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn provision_portable_usb(
    req: serde_json::Value,
    _state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let _ = req;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn trigger_two_plane_sync(
    passphrase: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::piv_auth::PivSyncOutcome, String> {
    Box::pin(kuku_remote_backend::piv_auth::trigger_two_plane_sync(
        &state,
        passphrase.as_deref(),
    ))
    .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn trigger_two_plane_sync(
    passphrase: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = passphrase;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

// ---------------------------------------------------------------------------
// Authenticator TOTP 2FA Commands (Issue #39 / docs/30)
// ---------------------------------------------------------------------------

#[cfg(feature = "cloud")]
fn active_totp_cloud_session(state: &RemoteAppState) -> Result<(String, String), String> {
    let (url_opt, token_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    match (url_opt, token_opt) {
        (Some(url), Some(tok)) if !url.trim().is_empty() && !tok.trim().is_empty() => Ok((url, tok)),
        _ => Err("请先登录 KuKu 云端账号".into()),
    }
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_status(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::TotpStatusResponse, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    CloudClient::new(&url).totp_status(&tok).await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_status(
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_setup(
    password: Option<String>,
    piv_step_up_token: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::TotpSetupResponse, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    CloudClient::new(&url)
        .totp_setup(
            &tok,
            &kuku_proto::cloud::TotpSetupRequest {
                password,
                piv_step_up_token,
            },
        )
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_setup(
    password: Option<String>,
    piv_step_up_token: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (password, piv_step_up_token);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_confirm(
    code: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::TotpConfirmResponse, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    CloudClient::new(&url)
        .totp_confirm(&tok, &kuku_proto::cloud::TotpConfirmRequest { code })
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_confirm(
    code: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = code;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_verify_step_up(
    code: Option<String>,
    recovery_code: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::TotpStepUpVerifyResponse, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    CloudClient::new(&url)
        .totp_verify_step_up(
            &tok,
            &kuku_proto::cloud::TotpVerifyRequest {
                mfa_challenge_token: None,
                code,
                recovery_code,
            },
        )
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_verify_step_up(
    code: Option<String>,
    recovery_code: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (code, recovery_code);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_verify_login(
    cloud_url: Option<String>,
    mfa_challenge_token: String,
    code: Option<String>,
    recovery_code: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AccountSessionView, String> {
    let url = cloud_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    let resp = CloudClient::new(&url)
        .totp_verify_login(&kuku_proto::cloud::TotpVerifyRequest {
            mfa_challenge_token: Some(mfa_challenge_token),
            code,
            recovery_code,
        })
        .await?;
    let trust_mode = if resp.access_token.starts_with("ku_piv_") {
        kuku_proto::DeviceTrustMode::PivPortable
    } else {
        kuku_proto::DeviceTrustMode::Trusted
    };
    Ok(kuku_remote_backend::ops::activate_logged_in_session(
        &state,
        resp,
        Some(url),
        trust_mode,
        30,
    ))
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_verify_login(
    cloud_url: Option<String>,
    mfa_challenge_token: String,
    code: Option<String>,
    recovery_code: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = (cloud_url, mfa_challenge_token, code, recovery_code);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_disable(
    password: Option<String>,
    code: Option<String>,
    recovery_code: Option<String>,
    piv_step_up_token: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    CloudClient::new(&url)
        .totp_disable(
            &tok,
            &kuku_proto::cloud::TotpDisableRequest {
                password,
                code,
                recovery_code,
                piv_step_up_token,
            },
        )
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_disable(
    password: Option<String>,
    code: Option<String>,
    recovery_code: Option<String>,
    piv_step_up_token: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let _ = (password, code, recovery_code, piv_step_up_token);
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_regenerate_recovery(
    code: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::TotpRecoveryCodesResponse, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    CloudClient::new(&url)
        .totp_regenerate_recovery(&tok, &kuku_proto::cloud::TotpRegenerateRecoveryRequest { code })
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_regenerate_recovery(
    code: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = code;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn totp_2fa_set_policy(
    require_totp_even_with_piv: bool,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::TotpPolicyResponse, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    CloudClient::new(&url)
        .totp_set_policy(
            &tok,
            &kuku_proto::cloud::TotpPolicyRequest {
                require_totp_even_with_piv,
            },
        )
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn totp_2fa_set_policy(
    require_totp_even_with_piv: bool,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = require_totp_even_with_piv;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

// ---------------------------------------------------------------------------
// Touch Virtual Key Mapping Cloud Library, Roaming & Short Share Codes
// ---------------------------------------------------------------------------

#[cfg(feature = "cloud")]
fn is_auth_expired_err(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("401")
        || lower.contains("unauthorized")
        || lower.contains("invalid or expired user token")
}

#[cfg(feature = "cloud")]
fn active_keymap_cloud_url(state: &RemoteAppState) -> (String, Option<String>) {
    let (url_opt, tok_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    let url = url_opt
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    let tok = tok_opt.filter(|t| !t.trim().is_empty());
    (url, tok)
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn list_cloud_official_keymap_plans(
    category: Option<String>,
    target_os: Option<String>,
    query: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::cloud::CloudKeymapPlanSummary>, String> {
    let (url, _) = active_keymap_cloud_url(&state);
    CloudClient::new(&url)
        .list_official_keymap_plans(
            category.as_deref(),
            target_os.as_deref(),
            query.as_deref(),
        )
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn list_cloud_official_keymap_plans(
    category: Option<String>,
    target_os: Option<String>,
    query: Option<String>,
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    let _ = (category, target_os, query);
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn list_cloud_user_keymap_plans(
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::cloud::CloudKeymapPlanSummary>, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    let res = CloudClient::new(&url).list_user_keymap_plans(&tok).await;
    match res {
        Err(ref e) if is_auth_expired_err(e) => {
            if kuku_remote_backend::ops::refresh_cloud_session(&state)
                .await
                .is_ok()
            {
                let (url2, tok2) = active_totp_cloud_session(&state)?;
                return CloudClient::new(&url2).list_user_keymap_plans(&tok2).await;
            }
            res
        }
        other => other,
    }
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn list_cloud_user_keymap_plans(
    _state: State<'_, RemoteAppState>,
) -> Result<Vec<serde_json::Value>, String> {
    Ok(Vec::new())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn get_cloud_keymap_plan_content(
    plan_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::CloudKeymapPlanDetail, String> {
    let (url, tok_opt) = active_keymap_cloud_url(&state);
    let res = CloudClient::new(&url)
        .get_keymap_plan_content(&plan_id, tok_opt.as_deref())
        .await;
    match res {
        Err(ref e) if tok_opt.is_some() && is_auth_expired_err(e) => {
            if kuku_remote_backend::ops::refresh_cloud_session(&state)
                .await
                .is_ok()
            {
                let (url2, tok2_opt) = active_keymap_cloud_url(&state);
                return CloudClient::new(&url2)
                    .get_keymap_plan_content(&plan_id, tok2_opt.as_deref())
                    .await;
            }
            res
        }
        other => other,
    }
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn get_cloud_keymap_plan_content(
    plan_id: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = plan_id;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn upsert_cloud_user_keymap_plan(
    payload: kuku_proto::cloud::CloudKeymapPlanUpsertRequest,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::CloudKeymapPlanDetail, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    let res = CloudClient::new(&url)
        .upsert_user_keymap_plan(&tok, &payload)
        .await;
    match res {
        Err(ref e) if is_auth_expired_err(e) => {
            if kuku_remote_backend::ops::refresh_cloud_session(&state)
                .await
                .is_ok()
            {
                let (url2, tok2) = active_totp_cloud_session(&state)?;
                return CloudClient::new(&url2)
                    .upsert_user_keymap_plan(&tok2, &payload)
                    .await;
            }
            res
        }
        other => other,
    }
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn upsert_cloud_user_keymap_plan(
    payload: serde_json::Value,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = payload;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn delete_cloud_user_keymap_plan(
    plan_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    let res = CloudClient::new(&url)
        .delete_user_keymap_plan(&tok, &plan_id)
        .await;
    match res {
        Err(ref e) if is_auth_expired_err(e) => {
            if kuku_remote_backend::ops::refresh_cloud_session(&state)
                .await
                .is_ok()
            {
                let (url2, tok2) = active_totp_cloud_session(&state)?;
                return CloudClient::new(&url2)
                    .delete_user_keymap_plan(&tok2, &plan_id)
                    .await;
            }
            res
        }
        other => other,
    }
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn delete_cloud_user_keymap_plan(
    plan_id: String,
    _state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let _ = plan_id;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn create_cloud_keymap_share_code(
    payload: kuku_proto::cloud::CloudKeymapShareRequest,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::CloudKeymapShareResponse, String> {
    let (url, tok) = active_totp_cloud_session(&state)?;
    let res = CloudClient::new(&url)
        .create_keymap_share_code(&tok, &payload)
        .await;
    match res {
        Err(ref e) if is_auth_expired_err(e) => {
            if kuku_remote_backend::ops::refresh_cloud_session(&state)
                .await
                .is_ok()
            {
                let (url2, tok2) = active_totp_cloud_session(&state)?;
                return CloudClient::new(&url2)
                    .create_keymap_share_code(&tok2, &payload)
                    .await;
            }
            res
        }
        other => other,
    }
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn create_cloud_keymap_share_code(
    payload: serde_json::Value,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = payload;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
#[tauri::command]
pub async fn import_cloud_keymap_share_code(
    share_code: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::cloud::CloudKeymapImportResponse, String> {
    let (url, _) = active_keymap_cloud_url(&state);
    CloudClient::new(&url)
        .import_keymap_by_share_code(&share_code)
        .await
}

#[cfg(not(feature = "cloud"))]
#[tauri::command]
pub async fn import_cloud_keymap_share_code(
    share_code: String,
    _state: State<'_, RemoteAppState>,
) -> Result<serde_json::Value, String> {
    let _ = share_code;
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(all(test, feature = "cloud"))]
mod tests {
    use super::{
        build_plugin_market_http_client, extract_plugin_market_host,
        plugin_market_candidate_origins, sanitize_plugin_market_diag_path,
    };

    #[test]
    fn plugin_market_http_client_builds_with_preconfigured_tls() {
        assert!(build_plugin_market_http_client(false).is_ok());
        assert!(build_plugin_market_http_client(true).is_ok());
    }

    #[test]
    fn plugin_market_candidate_origins_dedups_official_and_preserves_custom() {
        let official = plugin_market_candidate_origins("https://API.KUKUVM.COM/");
        let lowered: Vec<String> = official.iter().map(|s| s.to_ascii_lowercase()).collect();
        let unique: std::collections::HashSet<&str> = lowered.iter().map(String::as_str).collect();
        assert_eq!(lowered.len(), unique.len(), "origins must be deduplicated: {official:?}");
        for expected in [
            "https://control-remote.kukuvm.com",
            "https://cloud.kukuvm.com",
            "https://api.kukuvm.com",
        ] {
            assert!(
                lowered.iter().any(|s| s == expected),
                "missing official origin {expected} in {official:?}"
            );
        }

        let custom = plugin_market_candidate_origins("https://plugins.example.internal/");
        assert_eq!(custom, vec!["https://plugins.example.internal".to_owned()]);
    }

    #[test]
    fn plugin_market_diag_helpers_strip_query_and_extract_host() {
        assert_eq!(
            sanitize_plugin_market_diag_path("/v1/plugins/my-feedback?token=secret"),
            "/v1/plugins/my-feedback"
        );
        assert_eq!(
            extract_plugin_market_host("https://api.kukuvm.com"),
            "api.kukuvm.com"
        );
    }
}
