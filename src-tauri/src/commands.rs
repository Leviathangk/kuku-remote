use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kuku_core::{BUILTIN_PROFILES, InputDomainEvent, KeymapProfile, TouchSlotCommand, builtin_profile};
use kuku_remote::file_transfer::{DownloadDestination, TransferControl};
use kuku_proto::{
    DEFAULT_DISCOVERY_UDP_PORT, EntitlementPolicy, KrpRpcRequest, MeshNodeSummary, NavActionCode,
    RemoteAppEntry, RemoteAppLaunchUri, RemoteFileEntry, RemoteFilesListing, RemoteNodeKind,
    RemoteTargetSummary, SelfHostedRelayNode, TransportPathKind,
};
#[cfg(feature = "cloud")]
use kuku_remote::{
    CloudClient, probe_direct_p2p_only_with_self_hosted,
    smart_connect_mesh_node as core_smart_connect,
    smart_connect_mesh_node_with_options as core_smart_connect_with_options,
};
use kuku_remote::{
    CreatedShortcutArtifact, KrpRemoteClient, OFFICIAL_RELAY_OVERRIDE_ID, RemoteShortcutRequest,
    SELF_HOSTED_FALLBACK_CONSENT_PREFIX, SelfHostedRelayProbeResult, base64_encode,
    build_ios_webclip_html, connect_self_hosted_room_relay_only, create_native_remote_shortcut,
    is_mobile_mesh_target, smart_connect_self_hosted_peer_with_mode,
};
#[cfg(not(feature = "cloud"))]
use kuku_remote::{probe_direct_p2p_local, smart_connect_local_peer};
#[cfg(all(test, feature = "cloud"))]
use kuku_remote::{PersistedCloudSession, save_cloud_session};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::file_transfer::{TransferRegistration, TransferRegistry};
use crate::{
    AccountSessionView, AgentHostStatusView, BuildFlavorInfo, BuiltinKeymapSummary,
    ConnectedHostView, LocalPackagePreview, RemoteAppState, RemoteInstallOutcome,
    SavedHostBookmark, StageTabDropActionResult, StageTabDropProbeResult, StageWindowSummary,
    StageWindowTabsPayload, active_apk_flavor, close_remote_windows_for_host, current_os_label,
    get_client, spawn_settings_window, spawn_standalone_remote_window,
    spawn_vm_remote_window,
};
#[cfg(not(mobile))]
use crate::{UntrackedWindowHost, untrack_remote_vm_window};

#[cfg(feature = "cloud")]
pub use kuku_remote_backend::ops::{activate_logged_in_session, live_cloud_mesh_nodes_snapshot};
pub use kuku_remote_backend::ops::{
    NetworkProxySettingsView, NetworkProxyTestResult, PrivateCloudStatusView,
    WakeRemoteDeviceResult, active_cloud_base_url, apply_effective_cloud_base_url,
    compute_local_nic_hash_cached, compute_local_nic_hash_uncached, current_node_kind,
    current_update_platform_slot, disconnect_active_agent_sessions_inner,
    ensure_active_cloud_lease_synced, force_sign_out_state, force_start_loginwindow_hosting,
    get_agent_host_status_inner, is_pure_self_hosted_or_community_mode,
    linux_update_platform_slot_for_arch, macos_update_platform_slot_for_arch,
    official_update_cloud_base_url, persist_account_respecting_trust_mode,
    reconfigure_private_cloud_standby, resolve_preferred_self_hosted_relay,
    resolve_preferred_self_hosted_relay_from_parts, stop_all_agent_sessions_inner,
    sync_account_from_cloud_handle, sync_cloud_mesh_registration_inner,
    try_auto_restore_agent_hosting,
};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub use kuku_remote_backend::ops::is_non_recoverable_ota_security_error;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteHostUpdateStatusDto {
    pub host_id: String,
    pub current_version: String,
    #[serde(default)]
    pub latest_version: Option<String>,
    pub update_mode: String,
    pub stage: String,
    #[serde(default)]
    pub percent: u8,
    #[serde(default)]
    pub file_size_bytes: u64,
    #[serde(default)]
    pub changelog: Option<String>,
    #[serde(default)]
    pub detail: String,
}

pub(crate) fn build_connected_host_view(
    client: &KrpRemoteClient,
    addr: String,
    connected: bool,
    transport_kind: TransportPathKind,
    policy: EntitlementPolicy,
) -> ConnectedHostView {
    kuku_remote_backend::session_orchestrator::build_live_connected_host_view(
        client,
        Some(addr),
        connected,
        Some(transport_kind),
        policy,
    )
}

fn spawn_client_control_event_forwarder(app: &AppHandle, client: &Arc<KrpRemoteClient>) {
    let mut rx = client.subscribe_control_events();
    let hid = client.host_id.clone();
    let app_handle = app.clone();
    tauri::async_runtime::spawn(async move {
        use tauri::Manager as _;
        loop {
            match rx.recv().await {
                Ok(kuku_proto::KrpRpcMessage::HostUpdatingHandoff {
                    new_version,
                    estimated_handoff_ms,
                    handoff_token,
                    preferred_endpoints,
                    monitor_id,
                }) => {
                    if let Some(st) = app_handle.try_state::<RemoteAppState>() {
                        let current_cli = st.clients.lock().ok().and_then(|m| m.get(&hid).cloned());
                        st.record_handoff_grace(
                            &hid,
                            handoff_token.clone(),
                            preferred_endpoints.clone(),
                            monitor_id.clone(),
                            current_cli,
                            15_000,
                        );
                    }
                    let _ = app_handle.emit(
                        "remote-host-updating-handoff",
                        serde_json::json!({
                            "host_id": hid,
                            "new_version": new_version,
                            "estimated_handoff_ms": estimated_handoff_ms,
                            "handoff_token": handoff_token,
                            "preferred_endpoints": preferred_endpoints,
                            "monitor_id": monitor_id,
                        }),
                    );
                }
                Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                    current_version,
                    latest_version,
                    update_mode,
                    stage,
                    percent,
                    file_size_bytes,
                    changelog,
                    detail,
                }) => {
                    let _ = app_handle.emit(
                        "remote-host-update-status",
                        serde_json::json!({
                            "host_id": hid,
                            "current_version": current_version,
                            "latest_version": latest_version,
                            "update_mode": update_mode,
                            "stage": stage,
                            "percent": percent,
                            "file_size_bytes": file_size_bytes,
                            "changelog": changelog,
                            "detail": detail,
                        }),
                    );
                }
                Ok(kuku_proto::KrpRpcMessage::MicUplinkStateChanged {
                    target_id,
                    active,
                    muted_by_host,
                    reason,
                }) => {
                    let _ = app_handle.emit(
                        "remote-mic-uplink-state-changed",
                        serde_json::json!({
                            "host_id": hid,
                            "target_id": target_id,
                            "active": active,
                            "muted_by_host": muted_by_host,
                            "reason": reason,
                        }),
                    );
                }
                Ok(kuku_proto::KrpRpcMessage::HybridGfxModeAck {
                    target_id,
                    stream_slot,
                    active_pipeline,
                    fallback_reason,
                }) => {
                    let _ = app_handle.emit(
                        "remote-hybrid-gfx-ack",
                        serde_json::json!({
                            "host_id": hid,
                            "target_id": target_id,
                            "stream_slot": stream_slot,
                            "active_pipeline": active_pipeline,
                            "fallback_reason": fallback_reason,
                        }),
                    );
                }
                Ok(kuku_proto::KrpRpcMessage::ClipboardData {
                    target_id,
                    text,
                    files,
                    kind,
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64,
                }) => {
                    let has_image = image_png_base64
                        .as_deref()
                        .is_some_and(|s| !s.is_empty());
                    let resolved_kind = kind
                        .filter(|k| !k.trim().is_empty())
                        .unwrap_or_else(|| {
                            if !files.is_empty() {
                                "files".to_owned()
                            } else if !text.is_empty() {
                                "text".to_owned()
                            } else if has_image {
                                "image".to_owned()
                            } else {
                                "empty".to_owned()
                            }
                        });
                    let _ = app_handle.emit(
                        "remote-clipboard-updated",
                        serde_json::json!({
                            "host_id": hid,
                            "target_id": target_id,
                            "kind": resolved_kind,
                            "text": text,
                            "files": files,
                            "seq": seq,
                            "updated_at_ms": updated_at_ms,
                            "age_ms": age_ms,
                            "image_png_base64": image_png_base64,
                        }),
                    );
                }
                Ok(kuku_proto::KrpRpcMessage::SessionKicked { .. }) => {
                    if let Some(st) = app_handle.try_state::<RemoteAppState>() {
                        evict_kicked_remote_hosts(&st, &app_handle);
                    }
                    break;
                }
                Ok(kuku_proto::KrpRpcMessage::TargetsSnapshot { targets }) => {
                    let _ = app_handle.emit(
                        "remote-host-targets-updated",
                        serde_json::json!({
                            "host_id": hid,
                            "targets": targets,
                        }),
                    );
                    if let Some(st) = app_handle.try_state::<RemoteAppState>()
                        && let Some(cli) = st
                            .clients
                            .lock()
                            .ok()
                            .and_then(|m| m.get(&hid).cloned())
                            .filter(|c| c.is_connected())
                    {
                        let policy = st
                            .account
                            .read()
                            .map(|a| a.policy.clone())
                            .unwrap_or_else(|_| EntitlementPolicy::pioneer_free());
                        let app_reconcile = app_handle.clone();
                        let hid_reconcile = hid.clone();
                        tauri::async_runtime::spawn(async move {
                            if let Some(st_inner) = app_reconcile.try_state::<RemoteAppState>() {
                                let _ = st_inner
                                    .port_mapping
                                    .reconcile_host_with_trigger(
                                        &hid_reconcile,
                                        Some(cli),
                                        &policy,
                                        Some(&st_inner.ui_port()),
                                        true,
                                    )
                                    .await;
                            }
                        });
                    }
                }
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

fn emit_hosts_transport_updated(
    app: &AppHandle,
    client: &KrpRemoteClient,
    promoted_from: Option<TransportPathKind>,
) {
    use tauri::Emitter as _;
    let direct_network = client.active_direct_network();
    let _ = app.emit(
        "remote-hosts-transport-updated",
        serde_json::json!({
            "host_id": client.host_id,
            "transport_kind": client.active_transport_kind(),
            "is_lan": direct_network.is_some_and(kuku_remote::DirectNetwork::is_lan),
            "direct_network": direct_network,
            "effective_encryption_mode": client.active_effective_encryption_mode(),
            "addr": client.active_addr(),
            "promoted_from": promoted_from,
        }),
    );
}

fn spawn_port_mapping_reconcile_and_disconnect_watch(
    app: &AppHandle,
    client: &Arc<KrpRemoteClient>,
) {
    let app_reconcile = app.clone();
    let cli_reconcile = Arc::clone(client);
    tauri::async_runtime::spawn(async move {
        use tauri::Manager as _;
        if let Some(st) = app_reconcile.try_state::<RemoteAppState>() {
            let policy = st
                .account
                .read()
                .map(|a| a.policy.clone())
                .unwrap_or_else(|_| EntitlementPolicy::pioneer_free());
            let hid = cli_reconcile.host_id.clone();
            let _ = st
                .port_mapping
                .reconcile_host_with_trigger(
                    &hid,
                    Some(cli_reconcile),
                    &policy,
                    Some(&st.ui_port()),
                    true,
                )
                .await;
        }
    });

    let app_watch = app.clone();
    let weak_cli = Arc::downgrade(client);
    let hid = client.host_id.clone();
    let mut dead_rx = client.subscribe_disconnect();
    tauri::async_runtime::spawn(async move {
        use tauri::Manager as _;
        loop {
            if *dead_rx.borrow() {
                break;
            }
            if dead_rx.changed().await.is_err() {
                break;
            }
        }
        if let Some(st) = app_watch.try_state::<RemoteAppState>() {
            let replaced_by_newer_connected = st
                .clients
                .lock()
                .ok()
                .and_then(|m| m.get(&hid).cloned())
                .is_some_and(|cur| {
                    cur.is_connected()
                        && weak_cli
                            .upgrade()
                            .is_none_or(|old| !Arc::ptr_eq(&cur, &old))
                });
            if !replaced_by_newer_connected {
                if let Some(old_cli) = weak_cli.upgrade()
                    && old_cli.is_short_lived_wan_p2p_collapse()
                {
                    record_silent_upgrade_failure_with_locality(&st, &hid, false);
                }
                st.port_mapping.on_host_disconnected(&hid, Some(&st.ui_port()));
            }
        }
    });
}

pub(crate) fn install_connected_client(
    state: &RemoteAppState,
    app: &AppHandle,
    client: &Arc<KrpRemoteClient>,
) {
    state.clear_handoff_grace(&client.host_id);
    if let Ok(mut map) = state.clients.lock()
        && let Some(prev) = map.insert(client.host_id.clone(), Arc::clone(client))
        && !Arc::ptr_eq(&prev, client)
    {
        prev.disconnect();
    }
    spawn_client_control_event_forwarder(app, client);
    spawn_port_mapping_reconcile_and_disconnect_watch(app, client);
    emit_hosts_transport_updated(app, client, None);
}

#[tauri::command]
pub fn get_build_flavor_info(state: State<'_, RemoteAppState>) -> BuildFlavorInfo {
    let flavor = active_apk_flavor();
    let policy = state
        .account
        .read()
        .map(|a| a.policy.clone())
        .unwrap_or_else(|_| EntitlementPolicy::pioneer_free());
    BuildFlavorInfo {
        app_version: kuku_proto::app_display_version(),
        flavor,
        application_id: flavor.application_id().to_owned(),
        supports_controller_ui: flavor.supports_controller_ui(),
        supports_agent_target: flavor.supports_agent_target(),
        os_platform: current_os_label().to_owned(),
        cpu_arch: std::env::consts::ARCH.to_owned(),
        policy,
        is_community_build: crate::ota_updater::is_community_build(),
        supports_cloud: cfg!(feature = "cloud"),
        supports_trackpad_gestures: true,
    }
}

// Cloud-only IPC commands & watchers are hosted in `crate::cloud_commands`.

#[tauri::command]
pub fn get_account_session(state: State<'_, RemoteAppState>) -> AccountSessionView {
    kuku_remote_backend::ops::get_account_session(&state)
}

#[tauri::command]
pub async fn sign_out_account(
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<AccountSessionView, String> {
    Box::pin(kuku_remote_backend::ops::sign_out_account(&state)).await
}

#[tauri::command]
pub fn expire_temporary_session(state: State<'_, RemoteAppState>) -> AccountSessionView {
    kuku_remote_backend::ops::expire_temporary_session(&state)
}

#[tauri::command]
pub fn list_self_hosted_relays(state: State<'_, RemoteAppState>) -> Vec<SelfHostedRelayNode> {
    kuku_remote_backend::ops::list_self_hosted_relays(&state)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn add_self_hosted_relay(
    name: String,
    ws_url: String,
    access_token: Option<String>,
    server_pubkey_hex: Option<String>,
    connection_mode: Option<String>,
    link_mode: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    kuku_remote_backend::ops::add_self_hosted_relay(
        name,
        ws_url,
        access_token,
        server_pubkey_hex,
        connection_mode,
        link_mode,
        &state,
    )
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn update_self_hosted_relay(
    id: String,
    name: Option<String>,
    ws_url: Option<String>,
    access_token: Option<String>,
    clear_access_token: Option<bool>,
    server_pubkey_hex: Option<String>,
    connection_mode: Option<String>,
    link_mode: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    kuku_remote_backend::ops::update_self_hosted_relay(
        id,
        name,
        ws_url,
        access_token,
        clear_access_token,
        server_pubkey_hex,
        connection_mode,
        link_mode,
        &state,
    )
}

#[tauri::command]
pub fn update_self_hosted_relay_link_mode(
    id: String,
    link_mode: String,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    kuku_remote_backend::ops::update_self_hosted_relay_link_mode(id, link_mode, &state)
}

#[tauri::command]
pub fn export_self_hosted_relay_code(
    ids: Option<Vec<String>>,
    passphrase: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    kuku_remote_backend::ops::export_self_hosted_relay_code(ids, passphrase, &state)
}

#[tauri::command]
pub fn import_self_hosted_relay_code(
    code: String,
    passphrase: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    kuku_remote_backend::ops::import_self_hosted_relay_code(code, passphrase, &state)
}

#[tauri::command]
pub fn get_relay_sync_passphrase(state: State<'_, RemoteAppState>) -> Option<String> {
    kuku_remote_backend::ops::get_relay_sync_passphrase(&state)
}

#[tauri::command]
pub fn set_relay_sync_passphrase(
    passphrase: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    kuku_remote_backend::ops::set_relay_sync_passphrase(passphrase, &state)
}

#[tauri::command]
pub fn get_session_prefs_sync_passphrase(state: State<'_, RemoteAppState>) -> Option<String> {
    kuku_remote_backend::ops::get_session_prefs_sync_passphrase(&state)
}

#[tauri::command]
pub fn set_session_prefs_sync_passphrase(
    passphrase: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    kuku_remote_backend::ops::set_session_prefs_sync_passphrase(passphrase, &state)
}

#[tauri::command]
pub fn replace_self_hosted_relays(
    nodes: Vec<SelfHostedRelayNode>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    kuku_remote_backend::ops::replace_self_hosted_relays(nodes, &state)
}

#[tauri::command]
pub fn remove_self_hosted_relay(
    id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    kuku_remote_backend::ops::remove_self_hosted_relay(id, &state)
}
#[tauri::command]
pub async fn connect_self_hosted_room_node(
    ws_url: String,
    room_id: String,
    access_token: Option<String>,
    security_pin: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    let diag_ws = ws_url.trim().split('?').next().unwrap_or("").to_owned();
    let diag_room = room_id.trim().to_owned();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.connect",
        &format!("connect_self_hosted_room_node start relay={diag_ws} room={diag_room}"),
    );
    let res = Box::pin(connect_self_hosted_room_node_inner(
        ws_url,
        room_id,
        access_token,
        security_pin,
        state,
        app,
    ))
    .await;
    if let Err(ref err) = res {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "net.connect",
            &format!(
                "connect_self_hosted_room_node failed relay={diag_ws} room={diag_room}: {err}"
            ),
        );
    }
    res
}

async fn connect_self_hosted_room_node_inner(
    ws_url: String,
    room_id: String,
    access_token: Option<String>,
    security_pin: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    ensure_active_cloud_lease_synced(&state);
    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    let mut clean_pin = security_pin
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    if room_id.trim() == state.device_id {
        if let Some(ref mut p) = clean_pin {
            kuku_remote::zeroize_string(p);
        }
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    if let Err(err) =
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &room_id)
    {
        if let Some(ref mut p) = clean_pin {
            kuku_remote::zeroize_string(p);
        }
        return Err(err);
    }
    let clean_target_ws = kuku_proto::normalize_private_node_ws_url(&ws_url)
        .unwrap_or_else(|_| ws_url.trim().to_owned());
    let matched_saved_relay = state
        .self_hosted_relays
        .read()
        .ok()
        .and_then(|g| {
            g.iter()
                .find(|n| {
                    kuku_proto::normalize_private_node_ws_url(&n.ws_url)
                        .unwrap_or_else(|_| n.ws_url.trim().to_owned())
                        == clean_target_ws
                })
                .cloned()
        });
    let connect_res = smart_connect_self_hosted_peer_with_mode(
        &clean_target_ws,
        &room_id,
        access_token.as_deref(),
        matched_saved_relay
            .as_ref()
            .and_then(|r| r.server_pubkey_hex.as_deref()),
        matched_saved_relay
            .as_ref()
            .and_then(|r| r.connection_mode.as_deref()),
        &state.device_id,
        &local_client_name,
        current_os_label(),
        clean_pin.clone(),
    )
    .await;
    let (client, transport_kind) = match connect_res {
        Ok(pair) => pair,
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
        client.active_addr(),
        client.is_connected(),
        transport_kind,
        client.cached_policy(),
    );
    state.record_authorized_session_lease(
        &client,
        None,
        None,
        Some(room_id),
        clean_pin.as_deref(),
    );
    if let Some(ref mut p) = clean_pin {
        kuku_remote::zeroize_string(p);
    }
    state.clear_silent_upgrade_backoff(&client.host_id);
    install_connected_client(&state, &app, &client);
    Ok(view)
}

#[tauri::command]
pub fn get_private_cloud_config(state: State<'_, RemoteAppState>) -> PrivateCloudStatusView {
    kuku_remote_backend::ops::get_private_cloud_config(&state)
}

#[tauri::command]
pub async fn set_private_cloud_config(
    node_addr: String,
    access_key: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<PrivateCloudStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_private_cloud_config(
        node_addr,
        access_key,
        &state,
    ))
    .await
}

#[tauri::command]
pub fn clear_private_cloud_config(state: State<'_, RemoteAppState>) -> PrivateCloudStatusView {
    kuku_remote_backend::ops::clear_private_cloud_config(&state)
}

#[tauri::command]
pub async fn list_private_cloud_peers(
    state: State<'_, RemoteAppState>,
) -> Result<Vec<MeshNodeSummary>, String> {
    Box::pin(kuku_remote_backend::ops::list_private_cloud_peers(&state)).await
}

#[tauri::command]
pub async fn probe_self_hosted_relay(
    id: Option<String>,
    ws_url: Option<String>,
    access_token: Option<String>,
    server_pubkey_hex: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<SelfHostedRelayProbeResult, String> {
    Box::pin(kuku_remote_backend::ops::probe_self_hosted_relay(
        id,
        ws_url,
        access_token,
        server_pubkey_hex,
        &state,
    ))
    .await
}

fn collect_known_lan_unicast_hints(state: &RemoteAppState) -> Vec<String> {
    kuku_remote_backend::ops::collect_known_lan_unicast_hints(state)
}

fn format_bookmark_addr_for_connection(
    _transport_kind: TransportPathKind,
    client_addr: &str,
    effective_code: &str,
) -> String {
    let clean_code = effective_code.trim();
    if !clean_code.is_empty() {
        format!("peer:{clean_code}")
    } else {
        client_addr.trim().to_owned()
    }
}

fn is_terminal_or_auth_connect_error(err: &str) -> bool {
    if is_peer_connect_auth_error(err) {
        return true;
    }
    let low = err.to_ascii_lowercase();
    low.contains("host_identity_mismatch")
        || low.contains("auth_host_key_mismatch")
        || low.contains("host_key_changed")
        || low.contains("kicked_by_host_user")
        || low.contains("self_connection_forbidden")
        || low.contains("circular_control_forbidden")
        || low.contains("mobile_self_account_only")
        || low.contains("mobile_self_hosted_disabled")
        || low.contains("rate_limited")
        || low.contains("remote_control_disabled")
        || low.contains("shield_paused")
        || low.contains("token_expired")
        || low.contains("dynamic_token")
        || low.contains("pin_or_token_required")
        || low.contains("password")
        || low.contains("totp")
        || low.contains("rejected")
        || low.contains("cancel")
        || low.contains("拒绝")
        || low.contains("密码")
        || low.contains("安全码")
        || low.contains("令牌")
        || low.contains("暂停")
}

fn strip_udp_scheme_ci(addr: &str) -> &str {
    if addr.len() >= 6 && addr[..6].eq_ignore_ascii_case("udp://") {
        &addr[6..]
    } else {
        addr
    }
}

fn is_peer_connect_auth_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("invalid_pin_or_token")
        || lower.contains("auth_locked")
        || lower.contains("manual_rejected")
        || lower.contains("manual_approval_rejected")
        || lower.contains("manual_approval_timeout")
        || lower.contains("remote_control_disabled")
        || lower.contains("host_unconfigured_security")
        || lower.contains("agent_shield_paused")
        || lower.contains("self_connection_forbidden")
        || lower.contains("circular_control_forbidden")
        || lower.contains("不能远程连接本机自身")
}

fn finalize_peer_id_connect(
    state: &RemoteAppState,
    app: &AppHandle,
    client: std::sync::Arc<KrpRemoteClient>,
    transport_kind: TransportPathKind,
    lease_meta: (Option<String>, Option<kuku_proto::MeshNodeSummary>),
    peer_target: &str,
    pin_opt: &mut Option<String>,
) -> Result<ConnectedHostView, String> {
    let (direct_addr_for_lease, matched_mesh) = lease_meta;
    // A short peer code is a routing hint, not the identity of the retained session.
    let by_host_id = is_host_device_id(peer_target);
    if by_host_id
        && kuku_remote::is_current_connect_auto_reconnect()
        && !client.host_id.eq_ignore_ascii_case(peer_target)
    {
        client.disconnect();
        if let Some(p) = pin_opt.as_mut() {
            kuku_remote::zeroize_string(p);
        }
        return Err("reconnect_host_mismatch".into());
    }
    if client.host_id == state.device_id {
        client.disconnect();
        if let Some(p) = pin_opt.as_mut() {
            kuku_remote::zeroize_string(p);
        }
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    if let Err(err) =
        kuku_remote_backend::ops::ensure_not_circular_control_target(state, &client.host_id)
    {
        client.disconnect();
        if let Some(p) = pin_opt.as_mut() {
            kuku_remote::zeroize_string(p);
        }
        return Err(err);
    }
    let active_client_addr = client.active_addr();
    let view = build_connected_host_view(
        &client,
        active_client_addr.clone(),
        client.is_connected(),
        transport_kind,
        client.cached_policy(),
    );
    let effective_code = if by_host_id || peer_target.is_empty() {
        kuku_proto::derive_peer_code(&client.host_id)
    } else {
        peer_target.to_owned()
    };
    let bm_addr = format_bookmark_addr_for_connection(
        transport_kind,
        &active_client_addr,
        &effective_code,
    );
    let bm_pin = (!client.trusted_device_enrolled)
        .then_some(pin_opt.as_deref())
        .flatten();
    let mut candidate_addrs = client.peer_candidate_addrs().to_vec();
    if transport_kind == TransportPathKind::DirectP2p
        && !active_client_addr
            .trim()
            .to_ascii_lowercase()
            .starts_with("udp://")
        && let Some(direct_norm) =
            kuku_remote::vault::normalize_direct_endpoint_candidate(&active_client_addr)
        && !candidate_addrs
            .iter()
            .any(|c| c.eq_ignore_ascii_case(&direct_norm))
    {
        candidate_addrs.push(direct_norm);
    }
    kuku_remote_backend::ops::record_connected_host_bookmark_with_candidates(
        state,
        &client.host_id,
        &view.host_name,
        &bm_addr,
        Some(&effective_code),
        bm_pin,
        client.host_identity_pubkey_hex.as_deref(),
        &candidate_addrs,
    );
    state.record_authorized_session_lease(
        &client,
        direct_addr_for_lease,
        matched_mesh,
        (!effective_code.is_empty()).then_some(effective_code),
        pin_opt.as_deref(),
    );
    if let Some(p) = pin_opt.as_mut() {
        kuku_remote::zeroize_string(p);
    }
    state.clear_silent_upgrade_backoff(&client.host_id);
    install_connected_client(state, app, &client);
    Ok(view)
}

#[tauri::command]
pub async fn connect_private_cloud_peer_id(
    peer_id: String,
    security_pin: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    kuku_remote_backend::ops::ensure_not_agent_only_mode(&state)?;
    let diag_peer = peer_id.trim().to_owned();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.connect",
        &format!("connect_private_cloud_peer_id start peer={diag_peer}"),
    );
    let res = Box::pin(connect_private_cloud_peer_id_inner(
        peer_id,
        security_pin,
        state,
        app,
    ))
    .await;
    if let Err(ref err) = res {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "net.connect",
            &format!("connect_private_cloud_peer_id failed peer={diag_peer}: {err}"),
        );
    }
    res
}

fn is_host_device_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    bytes.len() > "kcremote-".len()
        && bytes[..9].eq_ignore_ascii_case(b"kcremote-")
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
}

enum DirectLanPeerLookupOutcome {
    Connected(Box<ConnectedHostView>),
    AuthOrFatal(String),
    Unreachable,
}

fn push_unique_direct_endpoint(
    dest: &mut Vec<String>,
    raw: &str,
    enforce_lan_policy: bool,
    allow_overlay: bool,
) {
    let Some(norm) = kuku_remote::vault::normalize_direct_endpoint_candidate(raw) else {
        return;
    };
    if enforce_lan_policy
        && kuku_remote::parse_endpoint_ip(&norm).is_some()
        && !kuku_remote::is_lan_only_allowed_peer_desc_with_policy(&norm, allow_overlay)
    {
        return;
    }
    if !dest.iter().any(|c| c.eq_ignore_ascii_case(&norm)) {
        dest.push(norm);
    }
}

#[allow(clippy::too_many_arguments)]
async fn try_direct_lan_peer_connect_by_code(
    raw_trimmed: &str,
    clean_code: &str,
    peer_target: &str,
    local_client_name: &str,
    enforce_lan_policy: bool,
    allow_overlay: bool,
    scan_timeout_ms: u64,
    pin_opt: &mut Option<String>,
    state: &RemoteAppState,
    app: &AppHandle,
) -> DirectLanPeerLookupOutcome {
    let mut known_hid: Option<String> = None;
    let mut direct_candidates: Vec<String> = Vec::new();

    if let Ok(bms) = state.bookmarks.read()
        && let Some(bm) = bms.iter().find(|b| {
            (!clean_code.is_empty()
                && (b.peer_code
                    .as_deref()
                    .map(kuku_proto::normalize_peer_code)
                    .as_deref()
                    == Some(clean_code)
                    || kuku_proto::derive_peer_code(&b.host_id) == clean_code))
                || b.host_id.eq_ignore_ascii_case(raw_trimmed)
        })
    {
        known_hid = Some(bm.host_id.clone());
        push_unique_direct_endpoint(
            &mut direct_candidates,
            &bm.addr,
            enforce_lan_policy,
            allow_overlay,
        );
        let mut eps = bm.endpoints.clone();
        eps.sort_by_key(|e| std::cmp::Reverse(e.last_ok_ms));
        for ep in &eps {
            push_unique_direct_endpoint(
                &mut direct_candidates,
                &ep.addr,
                enforce_lan_policy,
                allow_overlay,
            );
        }
    }

    for node in &kuku_remote_backend::ops::load_cached_mesh_peers(state) {
        if (!clean_code.is_empty() && kuku_proto::derive_peer_code(&node.device_id) == clean_code)
            || node.device_id.eq_ignore_ascii_case(raw_trimmed)
        {
            if known_hid.is_none() {
                known_hid = Some(node.device_id.clone());
            }
            for addr in &node.lan_addrs {
                push_unique_direct_endpoint(
                    &mut direct_candidates,
                    addr,
                    enforce_lan_policy,
                    allow_overlay,
                );
            }
        }
    }

    let mut hints = collect_known_lan_unicast_hints(state);
    for cand in &direct_candidates {
        if !hints.contains(cand) {
            hints.push(cand.clone());
        }
    }
    let lan_peers = kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self_with_policy(
        DEFAULT_DISCOVERY_UDP_PORT,
        scan_timeout_ms,
        &hints,
        Some(&state.device_id),
        allow_overlay,
    )
    .await;
    kuku_remote_backend::ops::record_discovered_lan_peers(state, &lan_peers);
    for p in lan_peers {
        if (!clean_code.is_empty()
            && kuku_proto::derive_peer_code(&p.beacon.host_id) == clean_code)
            || p.beacon.host_id.eq_ignore_ascii_case(raw_trimmed)
        {
            if known_hid.is_none() {
                known_hid = Some(p.beacon.host_id.clone());
            }
            push_unique_direct_endpoint(
                &mut direct_candidates,
                &p.addr,
                enforce_lan_policy,
                allow_overlay,
            );
            for cand in &p.beacon.candidate_addrs {
                push_unique_direct_endpoint(
                    &mut direct_candidates,
                    cand,
                    enforce_lan_policy,
                    allow_overlay,
                );
            }
        }
    }

    for cand in &direct_candidates {
        let expected_hid = known_hid.as_deref().unwrap_or("");
        match kuku_remote::cloud::with_expected_target_host_id(
            expected_hid,
            KrpRemoteClient::connect_with_account(
                cand,
                local_client_name,
                current_os_label(),
                pin_opt.clone(),
                None,
                None,
            ),
        )
        .await
        {
            Ok(client) => {
                if enforce_lan_policy {
                    let allowed = client
                        .resolved_peer_addr()
                        .map(|sa| {
                            kuku_remote::is_lan_only_allowed_ip_with_policy(sa.ip(), allow_overlay)
                        })
                        .unwrap_or_else(|| {
                            let active = client.active_addr();
                            kuku_remote::is_lan_only_allowed_peer_desc_with_policy(
                                &active,
                                allow_overlay,
                            )
                        });
                    if !allowed {
                        client.disconnect();
                        continue;
                    }
                }
                let lease_addr = client.active_addr();
                match finalize_peer_id_connect(
                    state,
                    app,
                    client,
                    TransportPathKind::DirectP2p,
                    (Some(lease_addr), None),
                    peer_target,
                    pin_opt,
                ) {
                    Ok(view) => return DirectLanPeerLookupOutcome::Connected(Box::new(view)),
                    Err(err) => return DirectLanPeerLookupOutcome::AuthOrFatal(err),
                }
            }
            Err(err) => {
                let stop_now = is_peer_connect_auth_error(&err)
                    || err.contains("pin_or_token_required")
                    || err.contains("AUTH_HOST_KEY_MISMATCH")
                    || err.contains("self_connection_forbidden")
                    || err.contains("circular_control_forbidden");
                if stop_now {
                    return DirectLanPeerLookupOutcome::AuthOrFatal(err);
                }
            }
        }
    }
    DirectLanPeerLookupOutcome::Unreachable
}

async fn connect_private_cloud_peer_id_inner(
    peer_id: String,
    security_pin: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    let raw_trimmed = peer_id.trim();
    let is_host_id = is_host_device_id(raw_trimmed);
    let clean_code = if is_host_id {
        kuku_proto::derive_peer_code(raw_trimmed)
    } else {
        kuku_proto::normalize_peer_code(raw_trimmed)
    };
    if clean_code.is_empty() && raw_trimmed.is_empty() {
        return Err("请输入远端设备识别码".into());
    }
    if clean_code == kuku_proto::derive_peer_code(&state.device_id)
        || raw_trimmed.eq_ignore_ascii_case(&state.device_id)
    {
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    kuku_remote_backend::ops::ensure_not_circular_control_target(&state, raw_trimmed)?;
    if !clean_code.is_empty() {
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &clean_code)?;
    }
    ensure_active_cloud_lease_synced(&state);

    let mut pin_opt = security_pin
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let lock_key = if clean_code.is_empty() {
        raw_trimmed
    } else {
        clean_code.as_str()
    };
    let conn_lock = state.connect_lock_for(&format!("peer:{lock_key}"));
    let _conn_guard = conn_lock.lock().await;

    // 0. 0ms instant reuse if this host is already connected in `state.clients`.
    if pin_opt.is_none()
        && let Ok(map) = state.clients.lock()
        && let Some(c) = map.values().find(|c| {
            c.is_connected()
                && (c.host_id.eq_ignore_ascii_case(raw_trimmed)
                    || (!is_host_id
                        && !clean_code.is_empty()
                        && (kuku_proto::derive_peer_code(&c.host_id) == clean_code
                            || c.host_id == clean_code)))
        })
    {
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &c.host_id)?;
        return Ok(build_connected_host_view(
            c,
            c.active_addr(),
            true,
            c.active_transport_kind(),
            c.cached_policy(),
        ));
    }

    let mut auto_filled_from_bm: Option<(String, String)> = None;
    if pin_opt.is_none()
        && let Some((bm_hid, saved_pin)) = kuku_remote_backend::ops::lookup_saved_bookmark_pin(
            &state,
            raw_trimmed,
            &clean_code,
            is_host_id.then_some(raw_trimmed),
        )
    {
        pin_opt = Some(saved_pin.clone());
        auto_filled_from_bm = Some((bm_hid, saved_pin));
    }

    let (_pending_connect_guard, mut cancel_rx) = register_pending_direct_connect(
        raw_trimmed,
        raw_trimmed,
        is_host_id.then_some(raw_trimmed),
        true,
    );
    let res = tokio::select! {
        biased;
        _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
            Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned())
        }
        out = Box::pin(connect_private_cloud_peer_id_attempt(
            raw_trimmed,
            is_host_id,
            &clean_code,
            &mut pin_opt,
            &state,
            &app,
        )) => out,
    };

    if let Err(ref err) = res
        && err.to_ascii_lowercase().contains("invalid_pin_or_token")
        && let Some((ref bm_hid, ref used_bm_pin)) = auto_filled_from_bm
    {
        kuku_remote_backend::ops::clear_stale_bookmark_pin(&state, bm_hid, used_bm_pin);
    }
    if let Some(ref mut p_str) = pin_opt {
        kuku_remote::zeroize_string(p_str);
    }
    if let Some((_, ref mut saved_pin)) = auto_filled_from_bm {
        kuku_remote::zeroize_string(saved_pin);
    }
    res
}

#[cfg(feature = "cloud")]
fn is_resolve_mesh_peer_not_found_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    if lower.starts_with("resolve peer failed:") || lower.contains("http 5") {
        return false;
    }
    lower.contains("404")
        || lower.contains("not found")
        || lower.contains("peer_not_found")
        || err.contains("未找到")
}

fn should_skip_self_hosted_lan_fallback(
    cfg_connection_mode: Option<&str>,
    active_route_mode: kuku_remote::p2p_config::ConnectionRouteMode,
    network_profile_force_relay_only: bool,
    device_route_override: Option<kuku_remote::p2p_config::ConnectionRouteMode>,
) -> bool {
    cfg_connection_mode
        .map(str::trim)
        .is_some_and(|m| m.eq_ignore_ascii_case("relay_only"))
        || active_route_mode == kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay
        || network_profile_force_relay_only
        || device_route_override == Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay)
}

async fn connect_private_cloud_peer_id_attempt(
    raw_trimmed: &str,
    is_host_id: bool,
    clean_code: &str,
    pin_opt: &mut Option<String>,
    state: &RemoteAppState,
    app: &AppHandle,
) -> Result<ConnectedHostView, String> {
    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    let allow_overlay = !state.is_lan_only_mode() || state.is_lan_allow_overlay_mesh();
    let peer_target = if is_host_id { raw_trimmed } else { clean_code };

    let active_sh_opt = resolve_preferred_self_hosted_relay(state, None);

    // 1. Official Cloud Password / Security-Code Connect (`密码连接` — works out-of-the-box without Self-Hosted!).
    #[cfg(feature = "cloud")]
    let (cloud_url_opt, cloud_tok_opt, self_uid_opt) = state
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

    #[cfg(feature = "cloud")]
    if let (Some(c_url), Some(c_tok)) = (
        cloud_url_opt.filter(|s| !s.trim().is_empty()),
        cloud_tok_opt.filter(|s| !s.trim().is_empty()),
    ) {
        let cloud_client = CloudClient::new(&c_url);
        let cached_live_match = live_cloud_mesh_nodes_snapshot(state).and_then(|nodes| {
            nodes.into_iter().find(|n| {
                (n.online || !n.lan_addrs.is_empty())
                    && (n.device_id.eq_ignore_ascii_case(raw_trimmed)
                        || (!clean_code.is_empty()
                            && kuku_proto::derive_peer_code(&n.device_id) == clean_code))
            })
        });
        let used_cached_live_hit = cached_live_match.is_some();
        let resolved_mesh = if let Some(hit) = cached_live_match {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "net.connect",
                &format!(
                    "connect_private_cloud_peer_id cache-first hit peer={} device_id={} online={} lan={}",
                    raw_trimmed,
                    hit.device_id,
                    hit.online,
                    hit.lan_addrs.len()
                ),
            );
            Ok(hit)
        } else {
            let lookup_key = if is_host_id || clean_code.is_empty() {
                raw_trimmed.to_owned()
            } else {
                clean_code.to_owned()
            };
            match cloud_client.resolve_mesh_peer(&c_tok, &lookup_key).await {
                Ok(m) => Ok(m),
                Err(primary_err)
                    if is_host_id
                        && clean_code != lookup_key
                        && is_resolve_mesh_peer_not_found_error(&primary_err) =>
                {
                    cloud_client
                        .resolve_mesh_peer(&c_tok, clean_code)
                        .await
                        .map_err(|_| primary_err)
                }
                Err(err) => Err(err),
            }
        };
        if let Ok(mut matched) = resolved_mesh {
            if matched.lan_addrs.is_empty() {
                // Probe local LAN beacons in case the partner device is on the same Wi-Fi/LAN!
                let mut hints = collect_known_lan_unicast_hints(state);
                for a in &matched.lan_addrs {
                    if !hints.contains(a) {
                        hints.push(a.clone());
                    }
                }
                let lan_peers = kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self(
                    DEFAULT_DISCOVERY_UDP_PORT,
                    260,
                    &hints,
                    Some(&state.device_id),
                )
                .await;
                kuku_remote_backend::ops::record_discovered_lan_peers(state, &lan_peers);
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
            let connect_res = core_smart_connect(
                Some(&cloud_client),
                Some(&c_tok),
                self_uid_opt.as_deref(),
                &state.device_id,
                &local_client_name,
                current_os_label(),
                &matched,
                pin_opt.clone(),
                chosen_sh.as_ref(),
                None,
            )
            .await;
            let (client, transport_kind) = match connect_res {
                Ok(ok) => ok,
                Err(cache_err)
                    if used_cached_live_hit && !is_terminal_or_auth_connect_error(&cache_err) =>
                {
                    let lookup_key = if is_host_id || clean_code.is_empty() {
                        raw_trimmed.to_owned()
                    } else {
                        clean_code.to_owned()
                    };
                    let refreshed = match cloud_client.resolve_mesh_peer(&c_tok, &lookup_key).await {
                        Ok(m) => Ok(m),
                        Err(primary_err)
                            if is_host_id
                                && clean_code != lookup_key
                                && is_resolve_mesh_peer_not_found_error(&primary_err) =>
                        {
                            cloud_client
                                .resolve_mesh_peer(&c_tok, clean_code)
                                .await
                                .map_err(|_| primary_err)
                        }
                        Err(err) => Err(err),
                    };
                    let Ok(refreshed_node) = refreshed else {
                        return Err(cache_err);
                    };
                    let refreshed_sh = if is_mobile_mesh_target(&refreshed_node) {
                        None
                    } else {
                        active_sh_opt.clone()
                    };
                    core_smart_connect(
                        Some(&cloud_client),
                        Some(&c_tok),
                        self_uid_opt.as_deref(),
                        &state.device_id,
                        &local_client_name,
                        current_os_label(),
                        &refreshed_node,
                        pin_opt.clone(),
                        refreshed_sh.as_ref(),
                        None,
                    )
                    .await?
                }
                Err(err) => return Err(err),
            };
            return finalize_peer_id_connect(
                state,
                app,
                client,
                transport_kind,
                (None, Some(matched)),
                peer_target,
                pin_opt,
            );
        } else if active_sh_opt.is_none() {
            // Try direct LAN (bookmarks + cached mesh + UDP beacon scan) even when Cloud says offline.
            match try_direct_lan_peer_connect_by_code(
                raw_trimmed,
                clean_code,
                peer_target,
                &local_client_name,
                false,
                allow_overlay,
                500,
                pin_opt,
                state,
                app,
            )
            .await
            {
                DirectLanPeerLookupOutcome::Connected(view) => return Ok(*view),
                DirectLanPeerLookupOutcome::AuthOrFatal(err) => return Err(err),
                DirectLanPeerLookupOutcome::Unreachable => {}
            }
            return Err(
                "未找到该识别码对应的在线设备（请确认对方已开启允许本机被控，且识别码输入无误）".into(),
            );
        }
    }

    // 2. Unified Self-Hosted Relay Connect (zero directory discovery; targeted 9-digit Peer ID),
    //    or pure offline LAN Peer-ID discovery (including bookmarks & cached mesh peers)!
    let Some(cfg) = active_sh_opt else {
        match try_direct_lan_peer_connect_by_code(
            raw_trimmed,
            clean_code,
            peer_target,
            &local_client_name,
            false,
            allow_overlay,
            600,
            pin_opt,
            state,
            app,
        )
        .await
        {
            DirectLanPeerLookupOutcome::Connected(view) => return Ok(*view),
            DirectLanPeerLookupOutcome::AuthOrFatal(err) => return Err(err),
            DirectLanPeerLookupOutcome::Unreachable => {}
        }
        return Err("请先登录酷酷账号（走官方节点），或在局域网内输入 IP:Port / 配置自建中继节点".into());
    };

    // 2. Unified zero-login Self-Hosted Smart Connect:
    //    - Resolves target peer LAN/IPv6/UPnP/STUN WAN candidates in 0ms (warm cache) or 1 RTT (`/v1/self-hosted/punch`),
    //    - Executes full Direct-P2P + Built-in STUN + `/v1/self-hosted/punch` NAT Hole-Punching +
    //      `SelfHostedRelay` tie-break race so P2P connects directly without relay preempting at 25ms!
    let connect_res = smart_connect_self_hosted_peer_with_mode(
        &cfg.ws_url,
        clean_code,
        cfg.access_token.as_deref(),
        cfg.server_pubkey_hex.as_deref(),
        cfg.connection_mode.as_deref(),
        &state.device_id,
        &local_client_name,
        current_os_label(),
        pin_opt.clone(),
    )
    .await;
    let (client, transport_kind) = match connect_res {
        Ok(pair) => pair,
        Err(err) => {
            let stop_now = is_peer_connect_auth_error(&err)
                || err.contains("pin_or_token_required")
                || err.contains("AUTH_HOST_KEY_MISMATCH")
                || err.contains("self_connection_forbidden")
                || err.contains("circular_control_forbidden");
            let skip_lan_fallback = should_skip_self_hosted_lan_fallback(
                cfg.connection_mode.as_deref(),
                kuku_remote::p2p_config::active_connection_route_mode(),
                kuku_remote::active_network_profile().force_relay_only,
                state.device_route_override(raw_trimmed).or_else(|| {
                    (!clean_code.is_empty() && clean_code != raw_trimmed)
                        .then(|| state.device_route_override(clean_code))
                        .flatten()
                }),
            );
            if !stop_now && !skip_lan_fallback {
                match try_direct_lan_peer_connect_by_code(
                    raw_trimmed,
                    clean_code,
                    peer_target,
                    &local_client_name,
                    false,
                    allow_overlay,
                    450,
                    pin_opt,
                    state,
                    app,
                )
                .await
                {
                    DirectLanPeerLookupOutcome::Connected(view) => return Ok(*view),
                    DirectLanPeerLookupOutcome::AuthOrFatal(auth_err) => return Err(auth_err),
                    DirectLanPeerLookupOutcome::Unreachable => {}
                }
            }
            return Err(err);
        }
    };

    let lease_addr =
        (transport_kind == TransportPathKind::DirectP2p).then(|| client.active_addr());
    finalize_peer_id_connect(
        state,
        app,
        client,
        transport_kind,
        (lease_addr, None),
        peer_target,
        pin_opt,
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn smart_connect_mesh_node(
    node: MeshNodeSummary,
    security_pin: Option<String>,
    self_hosted_relay_id: Option<String>,
    preferred_official_node_id: Option<String>,
    force_reconnect: Option<bool>,
    auto_reconnect: Option<bool>,
    allow_official_relay_fallback: Option<bool>,
    route_mode_override: Option<String>,
    relay_transport_override: Option<String>,
    preferred_direct_addr: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    kuku_remote_backend::ops::ensure_not_agent_only_mode(&state)?;
    // Heap-box on entry so Android's 1 MiB JVM WebView IPC thread (`Ipc.kt` -> `tokio::spawn`)
    // never constructs or copies a large connection state machine on stack (`SIGSEGV` guard).
    Box::pin(smart_connect_mesh_node_inner(
        node,
        security_pin,
        self_hosted_relay_id,
        preferred_official_node_id,
        force_reconnect,
        auto_reconnect,
        allow_official_relay_fallback,
        route_mode_override,
        relay_transport_override,
        preferred_direct_addr,
        state,
        app,
    ))
    .await
}

#[tauri::command]
pub async fn probe_direct_endpoints(
    addrs: Vec<String>,
    default_port: Option<u16>,
    timeout_ms: Option<u64>,
) -> Result<Vec<kuku_remote::DirectEndpointProbeResult>, String> {
    Box::pin(async move {
        Ok(kuku_remote::probe_direct_endpoints(
            addrs,
            default_port.unwrap_or(kuku_proto::DEFAULT_KRP_PORT),
            timeout_ms.unwrap_or(1200),
        )
        .await)
    })
    .await
}

#[allow(clippy::too_many_arguments)]
async fn smart_connect_mesh_node_inner(
    node: MeshNodeSummary,
    security_pin: Option<String>,
    self_hosted_relay_id: Option<String>,
    preferred_official_node_id: Option<String>,
    force_reconnect: Option<bool>,
    auto_reconnect: Option<bool>,
    allow_official_relay_fallback: Option<bool>,
    route_mode_override: Option<String>,
    relay_transport_override: Option<String>,
    preferred_direct_addr: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    if node.device_id.trim() == state.device_id {
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &node.device_id)?;
    let is_auto = auto_reconnect.unwrap_or(false);
    if is_auto {
        if let Some(reason) = state.active_kicked_host_reason(&node.device_id) {
            return Err(format!("kicked_by_host_user: {reason}"));
        }
    } else {
        state.clear_recently_kicked_host(&node.device_id);
    }
    let prev_client_ptr: Option<usize> = state
        .clients
        .lock()
        .ok()
        .and_then(|m| m.get(&node.device_id).map(|c| Arc::as_ptr(c) as usize));
    let (_pending_connect_guard, mut cancel_rx) = register_pending_direct_connect(
        &node.device_id,
        &node.device_id,
        Some(&node.device_id),
        !is_auto,
    );
    let conn_lock = state.connect_lock_for(&node.device_id);
    let _conn_guard = tokio::select! {
        biased;
        _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
            return Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
        }
        guard = conn_lock.lock() => guard,
    };
    if *cancel_rx.borrow() {
        return Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
    }
    if is_auto
        && let Some(reason) = state.active_kicked_host_reason(&node.device_id)
    {
        return Err(format!("kicked_by_host_user: {reason}"));
    }
    if let Ok(map) = state.clients.lock()
        && let Some(existing) = map.get(&node.device_id)
        && existing.is_connected()
    {
        let replaced_while_waiting = Some(Arc::as_ptr(existing) as usize) != prev_client_ptr;
        if !force_reconnect.unwrap_or(false) || replaced_while_waiting {
            return Ok(build_connected_host_view(
                existing,
                existing.active_addr(),
                true,
                existing.active_transport_kind(),
                existing.cached_policy(),
            ));
        }
    }
    let mut existing_live_for_clone: Option<Arc<KrpRemoteClient>> = None;
    if force_reconnect.unwrap_or(false)
        && let Ok(mut map) = state.clients.lock()
        && let Some(stale) = map.get(&node.device_id).cloned()
    {
        if stale.is_connected() {
            existing_live_for_clone = Some(stale);
        } else if let Some(removed) = map.remove(&node.device_id) {
            removed.disconnect();
        }
    }
    ensure_active_cloud_lease_synced(&state);
    let (url_opt, token_opt, self_uid_opt) = state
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
    let is_signed_in = url_opt
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        && token_opt.as_deref().is_some_and(|s| !s.trim().is_empty());
    let mut chosen_sh = resolve_preferred_self_hosted_relay(&state, self_hosted_relay_id.as_deref());
    if is_signed_in && is_mobile_mesh_target(&node) {
        chosen_sh = None;
    }
    #[cfg(feature = "cloud")]
    let cloud_client = url_opt.as_deref().map(CloudClient::new);
    #[cfg(feature = "cloud")]
    let effective_token = token_opt.as_deref();
    #[cfg(not(feature = "cloud"))]
    let _ = (&url_opt, &token_opt, &preferred_official_node_id, &allow_official_relay_fallback);
    let effective_uid = self_uid_opt;

    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    let mut clean_pin = security_pin
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let mut auto_filled_from_bm: Option<(String, String)> = None;
    if clean_pin.is_none()
        && let Some((bm_hid, saved_pin)) = kuku_remote_backend::ops::lookup_saved_bookmark_pin(
            &state,
            &node.device_id,
            "",
            Some(&node.device_id),
        )
    {
        auto_filled_from_bm = Some((bm_hid, saved_pin.clone()));
        clean_pin = Some(saved_pin);
    }
    let allow_overlay = !state.is_lan_only_mode() || state.is_lan_allow_overlay_mesh();
    let mut effective_node = node.clone();
    let mut explicit_custom_addrs: Vec<String> = Vec::new();
    if let Ok(bms) = state.bookmarks.read()
        && let Some(bm) = bms.iter().find(|b| b.host_id == effective_node.device_id)
    {
        if !bm.addr.trim().is_empty() {
            explicit_custom_addrs.push(bm.addr.trim().to_owned());
        }
        push_unique_direct_endpoint(&mut effective_node.lan_addrs, &bm.addr, false, allow_overlay);
        for ep in &bm.endpoints {
            if !ep.addr.trim().is_empty() {
                explicit_custom_addrs.push(ep.addr.trim().to_owned());
            }
            push_unique_direct_endpoint(
                &mut effective_node.lan_addrs,
                &ep.addr,
                false,
                allow_overlay,
            );
        }
    }
    for cached in kuku_remote_backend::ops::load_cached_mesh_peers(&state) {
        if cached.device_id == effective_node.device_id {
            for addr in &cached.lan_addrs {
                push_unique_direct_endpoint(
                    &mut effective_node.lan_addrs,
                    addr,
                    false,
                    allow_overlay,
                );
            }
        }
    }
    if !effective_node.online {
        let mut hints = collect_known_lan_unicast_hints(&state);
        for a in &effective_node.lan_addrs {
            if !hints.contains(a) {
                hints.push(a.clone());
            }
        }
        let lan_peers =
            kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self_with_policy(
                DEFAULT_DISCOVERY_UDP_PORT,
                350,
                &hints,
                Some(&state.device_id),
                allow_overlay,
            )
            .await;
        kuku_remote_backend::ops::record_discovered_lan_peers(&state, &lan_peers);
        for p in lan_peers {
            if p.beacon.host_id == effective_node.device_id {
                push_unique_direct_endpoint(
                    &mut effective_node.lan_addrs,
                    &p.addr,
                    false,
                    allow_overlay,
                );
                for cand in &p.beacon.candidate_addrs {
                    push_unique_direct_endpoint(
                        &mut effective_node.lan_addrs,
                        cand,
                        false,
                        allow_overlay,
                    );
                }
            }
        }
    }
    if !allow_overlay {
        effective_node
            .lan_addrs
            .retain(|a| !kuku_remote::is_overlay_peer_desc(a));
    }
    if let Some(ref raw) = route_mode_override {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") {
            state.set_device_route_override(&node.device_id, None);
        } else {
            let parsed = kuku_remote::p2p_config::ConnectionRouteMode::parse(trimmed);
            state.set_device_route_override(&node.device_id, Some(parsed));
            if !is_auto
                && force_reconnect.unwrap_or(false)
                && parsed == kuku_remote::p2p_config::ConnectionRouteMode::P2pFirst
            {
                clear_direct_p2p_media_blackholed(&node.device_id);
            }
        }
    }
    let mut route_ov = state.device_route_override(&node.device_id);
    if route_ov.is_none()
        && !is_auto
        && clear_lan_direct_p2p_media_blackholed(&effective_node.device_id)
    {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.connect",
            &format!(
                "smart_connect cleared LAN media-blackhole cooldown on manual reconnect target={}",
                effective_node.device_id
            ),
        );
    }
    if route_ov.is_none()
        && is_direct_p2p_media_blackholed_for_smart_connect(&effective_node.device_id)
        && (is_signed_in || chosen_sh.is_some())
        && !state.is_lan_only_mode()
    {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.connect",
            &format!(
                "smart_connect bypassing DirectP2p during media-blackhole cooldown target={}",
                effective_node.device_id
            ),
        );
        route_ov = Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay);
    }
    let relay_transport_ov = relay_transport_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("inherit"))
        .map(kuku_remote::p2p_config::RelayTransportMode::parse);
    let clean_pinned_addr = if route_ov == Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay) {
        None
    } else {
        preferred_direct_addr
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
    };
    if let Some(ref addr) = clean_pinned_addr {
        explicit_custom_addrs.push(addr.clone());
    }
    let connect_res = {
        #[cfg(feature = "cloud")]
        let primary_res = kuku_remote::with_pinned_direct_addr(
            clean_pinned_addr.clone(),
            kuku_remote::with_explicit_custom_direct_addrs(
                explicit_custom_addrs.clone(),
                kuku_remote::with_auto_reconnect_connect(
                    is_auto,
                    core_smart_connect_with_options(
                        cloud_client.as_ref(),
                        effective_token,
                        effective_uid.as_deref(),
                        &state.device_id,
                        &local_client_name,
                        current_os_label(),
                        &effective_node,
                        clean_pin.clone(),
                        chosen_sh.as_ref(),
                        preferred_official_node_id.as_deref(),
                        allow_official_relay_fallback.unwrap_or(false),
                        route_ov,
                        relay_transport_ov,
                    ),
                ),
            ),
        )
        .await;
        #[cfg(not(feature = "cloud"))]
        let primary_res = kuku_remote::with_pinned_direct_addr(
            clean_pinned_addr.clone(),
            kuku_remote::with_auto_reconnect_connect(
                is_auto,
                smart_connect_local_peer(
                    effective_uid.as_deref(),
                    &state.device_id,
                    &local_client_name,
                    current_os_label(),
                    &effective_node,
                    clean_pin.clone(),
                    chosen_sh.as_ref(),
                    route_ov,
                    relay_transport_ov,
                ),
            ),
        )
        .await;
        match primary_res {
            Ok(pair) => Ok(pair),
            Err(err)
                if !effective_node.online
                    && !effective_node.lan_addrs.is_empty()
                    && !is_peer_connect_auth_error(&err)
                    && !err.contains("pin_or_token_required")
                    && !err.contains("AUTH_HOST_KEY_MISMATCH")
                    && !err.contains("self_connection_forbidden")
                    && !err.contains("circular_control_forbidden")
                    && !err.contains("SELF_HOSTED_FALLBACK_CONSENT")
                    && !err.contains(kuku_remote::PINNED_DIRECT_FAILED_PREFIX) =>
            {
                kuku_remote::with_auto_reconnect_connect(
                    is_auto,
                    kuku_remote::cloud::probe_lan_only_direct_mesh_node(
                        effective_uid.as_deref(),
                        &state.device_id,
                        &local_client_name,
                        current_os_label(),
                        &effective_node,
                        clean_pin.clone(),
                    ),
                )
                .await
                .map(|c| (c, TransportPathKind::DirectP2p))
                .or(Err(err))
            }
            Err(err) => Err(err),
        }
    };
    let (client, transport_kind) = match connect_res {
        Ok(pair) => pair,
        Err(err) => {
            if err.contains("invalid_pin_or_token")
                && let Some((bm_hid, mut bm_pin)) = auto_filled_from_bm.take()
            {
                let _ = kuku_remote_backend::ops::clear_stale_bookmark_pin(&state, &bm_hid, &bm_pin);
                kuku_remote::zeroize_string(&mut bm_pin);
            }
            if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
                kuku_remote::zeroize_string(bm_pin);
            }
            if let Some(ref mut p) = clean_pin {
                kuku_remote::zeroize_string(p);
            }
            return Err(err);
        }
    };
    if client.host_id == state.device_id {
        client.disconnect();
        if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
            kuku_remote::zeroize_string(bm_pin);
        }
        if let Some(ref mut p) = clean_pin {
            kuku_remote::zeroize_string(p);
        }
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    if let Err(err) =
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &client.host_id)
    {
        client.disconnect();
        if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
            kuku_remote::zeroize_string(bm_pin);
        }
        if let Some(ref mut p) = clean_pin {
            kuku_remote::zeroize_string(p);
        }
        return Err(err);
    }
    if is_auto
        && let Some(reason) = state.active_kicked_host_reason(&client.host_id)
    {
        client.disconnect();
        if let Some(ref mut p) = clean_pin {
            kuku_remote::zeroize_string(p);
        }
        return Err(format!("kicked_by_host_user: {reason}"));
    }

    let active_client_addr = client.active_addr();
    let view = build_connected_host_view(
        &client,
        active_client_addr.clone(),
        client.is_connected(),
        transport_kind,
        client.cached_policy(),
    );
    if state
        .bookmarks
        .read()
        .ok()
        .is_some_and(|bms| bms.iter().any(|b| b.host_id == client.host_id))
    {
        let derived_code = kuku_proto::derive_peer_code(&client.host_id);
        let bm_addr = format_bookmark_addr_for_connection(
            transport_kind,
            &active_client_addr,
            &derived_code,
        );
        let mut candidate_addrs = client.peer_candidate_addrs().to_vec();
        if transport_kind == TransportPathKind::DirectP2p
            && !active_client_addr
                .trim()
                .to_ascii_lowercase()
                .starts_with("udp://")
            && let Some(direct_norm) =
                kuku_remote::vault::normalize_direct_endpoint_candidate(&active_client_addr)
            && !candidate_addrs
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&direct_norm))
        {
            candidate_addrs.push(direct_norm);
        }
        kuku_remote_backend::ops::record_connected_host_bookmark_with_candidates(
            &state,
            &client.host_id,
            &view.host_name,
            &bm_addr,
            (!derived_code.is_empty()).then_some(derived_code.as_str()),
            None,
            client.host_identity_pubkey_hex.as_deref(),
            &candidate_addrs,
        );
    }
    state.record_authorized_session_lease(&client, None, Some(effective_node), None, clean_pin.as_deref());
    if let Some(ref mut p) = clean_pin {
        kuku_remote::zeroize_string(p);
    }
    if transport_kind == TransportPathKind::DirectP2p {
        state.clear_silent_upgrade_backoff(&client.host_id);
    } else {
        let was_recently_direct = existing_live_for_clone
            .as_ref()
            .is_some_and(|c| c.active_transport_kind() == TransportPathKind::DirectP2p)
            || kuku_remote::cloud::has_recent_direct_p2p_hint(&client.host_id);
        record_initial_relay_fallback_backoff(&state, &client.host_id, was_recently_direct);
    }
    if let Some(ref prev_cli) = existing_live_for_clone
        && !Arc::ptr_eq(prev_cli, &client)
    {
        client.clone_stream_state_from(prev_cli).await;
    }
    install_connected_client(&state, &app, &client);
    Ok(view)
}

#[tauri::command]
pub async fn reset_remote_network_stack(
    evict_host_id: Option<String>,
    only_if_nic_changed: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<bool, String> {
    Box::pin(reset_remote_network_stack_inner(
        evict_host_id,
        only_if_nic_changed,
        state,
    ))
    .await
}

async fn reset_remote_network_stack_inner(
    evict_host_id: Option<String>,
    only_if_nic_changed: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<bool, String> {
    let cur_hash = compute_local_nic_hash_uncached();
    let prev_hash = state
        .last_net_reset_nic_hash
        .swap(cur_hash, std::sync::atomic::Ordering::SeqCst);
    let only_if_changed = only_if_nic_changed.unwrap_or(false);
    if only_if_changed && (prev_hash == 0 || cur_hash == prev_hash) {
        // Ignore uninitialized baseline or non-interface Chromium `navigator.connection`
        // downlink/RTT updates so live streams are never evicted or forced into reconnect loops!
        return Ok(false);
    }
    if let Ok(mut backoff) = state.silent_upgrade_backoff.lock() {
        backoff.clear();
    }
    // Flush DNS/NIC/preflight/egress caches BEFORE rebinding active UDP sockets so
    // rebind_udp_fast_path() binds onto the newly active interface instead of the dead one.
    kuku_remote::reset_network_transports();
    let tun_active = kuku_remote::discovery::is_any_tun_adapter_active();
    let phys_egress_v4 = kuku_remote::discovery::find_primary_physical_egress_v4_if_tun_active()
        .map(|(ip, idx)| format!("{ip}(if={idx:?})"))
        .unwrap_or_else(|| "none".to_owned());
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.env",
        &format!(
            "[net.env] reset_network_transports tun_active={tun_active} phys_egress_v4={phys_egress_v4} only_if_nic_changed={only_if_changed}"
        ),
    );
    if let Ok(mut map) = state.clients.lock() {
        if !only_if_changed
            && let Some(hid) = evict_host_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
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
    state.cloud.reconnect_now();
    #[cfg(target_os = "android")]
    if only_if_changed
        && let Some(host) = evict_host_id.as_deref()
    {
        recheck_android_wan_session(&state, host, cur_hash).await;
    }
    Ok(true)
}

#[cfg(target_os = "android")]
async fn recheck_android_wan_session(state: &RemoteAppState, host: &str, nic_hash: u64) {
    let Some(client) = state
        .clients
        .lock()
        .ok()
        .and_then(|map| map.get(host).cloned())
    else {
        return;
    };
    if !client.is_connected()
        || client.direct_network() != Some(kuku_remote::DirectNetwork::Wan)
        || client.has_disruptive_live_workloads()
    {
        return;
    }
    // A normal control ping is sent every 2 s. Leave recently responsive sessions alone.
    const STALE_MS: u64 = 3_000;
    let Some(age) = client.last_pong_age_ms().filter(|age| *age >= STALE_MS) else {
        return;
    };
    let leg = client.active_leg_id();
    let started = std::time::Instant::now();
    // The RTT helper can return a cached sample on timeout. Only fresh control traffic
    // proves the old connection survived a network switch.
    let _ = client
        .probe_steady_rtt_ms(std::time::Duration::from_millis(800))
        .await;
    let elapsed = started.elapsed().as_millis();
    let stale = elapsed < 2_000
        && !client.has_disruptive_live_workloads()
        && state.clients.lock().ok().is_some_and(|mut map| {
            if state.last_net_reset_nic_hash.load(std::sync::atomic::Ordering::SeqCst) != nic_hash
                || !map.get(host).is_some_and(|cur| Arc::ptr_eq(cur, &client))
                || !client.is_connected()
                || client.active_leg_id() != leg
                || client.last_pong_age_ms().is_none_or(|ms| ms < STALE_MS)
            {
                return false;
            }
            map.remove(host);
            true
        });
    if stale {
        client.disconnect();
    }
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "reconnect.nic",
        &format!("control_age_ms={age} probe_ms={elapsed} evicted={stale}"),
    );
}

#[tauri::command]
pub async fn saved_host_presence(
    host_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Option<bool>, String> {
    Box::pin(saved_host_presence_inner(host_id, state)).await
}

async fn saved_host_presence_inner(
    host_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Option<bool>, String> {
    kuku_remote_backend::ops::ensure_not_agent_only_mode(&state)?;
    if state.is_lan_only_mode() || host_id == state.device_id || !is_host_device_id(&host_id) {
        return Ok(None);
    }
    let Some(relay) = resolve_preferred_self_hosted_relay(&state, None) else {
        return Ok(None);
    };
    let code = state.bookmarks.read().ok().and_then(|bookmarks| {
        bookmarks.iter().find(|bm| bm.host_id == host_id).map(|bm| {
            bm.peer_code.clone().unwrap_or_else(|| kuku_proto::derive_peer_code(&host_id))
        })
    });
    let Some(code) = code else { return Ok(None) };
    Ok(kuku_remote::cloud::self_hosted_peer_presence(&relay, &host_id, &code).await)
}

#[tauri::command]
pub fn list_saved_bookmarks(state: State<'_, RemoteAppState>) -> Vec<SavedHostBookmark> {
    state
        .bookmarks
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

#[tauri::command]
pub async fn update_saved_host_endpoints(
    host_id: String,
    add_addr: Option<String>,
    remove_addr: Option<String>,
    host_name: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_remote::SavedHostBookmark>, String> {
    kuku_remote_backend::ops::update_saved_host_endpoints_inner(
        &host_id,
        add_addr.as_deref(),
        remove_addr.as_deref(),
        host_name.as_deref(),
        &state,
    )
}

#[tauri::command]
pub async fn scan_lan_hosts(
    timeout_ms: Option<u64>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_remote::DiscoveredPeer>, String> {
    Box::pin(scan_lan_hosts_inner(timeout_ms, state)).await
}

async fn scan_lan_hosts_inner(
    timeout_ms: Option<u64>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_remote::DiscoveredPeer>, String> {
    let lan_only = state.is_lan_only_mode();
    let allow_overlay = !lan_only || state.is_lan_allow_overlay_mesh();
    let hints = collect_known_lan_unicast_hints(&state);
    let peers =
        kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self_with_policy(
            DEFAULT_DISCOVERY_UDP_PORT,
            timeout_ms.unwrap_or(600),
            &hints,
            Some(&state.device_id),
            allow_overlay,
        )
        .await;
    let mut visible_peers: Vec<kuku_remote::DiscoveredPeer> = peers
        .into_iter()
        .filter(|p| {
            !p.beacon.host_id.trim().eq_ignore_ascii_case(&state.device_id)
                && (allow_overlay || !kuku_remote::is_overlay_peer_desc(&p.addr))
        })
        .map(|mut p| {
            if !allow_overlay {
                p.beacon
                    .candidate_addrs
                    .retain(|cand| !kuku_remote::is_overlay_peer_desc(cand));
            }
            p
        })
        .collect();
    // Also TCP-probe user-saved bookmark endpoints using OS default routing so hosts reachable
    // over enterprise VPNs (ATrust / EasyConnect) without UDP 17583/17584 appear online (#65).
    let seen_host_ids: std::collections::HashSet<String> = visible_peers
        .iter()
        .map(|p| p.beacon.host_id.clone())
        .collect();
    let tcp_peers =
        kuku_remote_backend::ops::probe_saved_custom_endpoints_tcp(&state, &seen_host_ids, 800)
            .await;
    for p in tcp_peers {
        if allow_overlay || !kuku_remote::is_overlay_peer_desc(&p.addr) {
            visible_peers.push(p);
        }
    }
    if !visible_peers.is_empty() {
        kuku_remote_backend::ops::record_discovered_lan_peers(&state, &visible_peers);
        let mut updated_any = false;
        if let Ok(mut bms) = state.bookmarks.write() {
            for peer in &visible_peers {
                let hid = peer.beacon.host_id.trim();
                if hid.is_empty() {
                    continue;
                }
                let Some(bm) = bms.iter_mut().find(|b| b.host_id == hid) else {
                    continue;
                };
                let mut addrs: Vec<String> = Vec::with_capacity(peer.beacon.candidate_addrs.len() + 1);
                if allow_overlay || !kuku_remote::is_overlay_peer_desc(&peer.addr) {
                    addrs.push(peer.addr.clone());
                }
                for cand in &peer.beacon.candidate_addrs {
                    if allow_overlay || !kuku_remote::is_overlay_peer_desc(cand) {
                        addrs.push(cand.clone());
                    }
                }
                let merged = kuku_remote::merge_bookmark_endpoints(
                    &bm.endpoints,
                    "",
                    &addrs,
                    0,
                );
                if merged != bm.endpoints {
                    bm.endpoints = merged;
                    updated_any = true;
                }
            }
        }
        if updated_any {
            let _ = kuku_remote_backend::persist_bookmarks_in_state(&state);
        }
    }
    // Return all discovered LAN KRP hosts (excluding self) so devices on the same LAN using
    // Manual Approval or a different account are always visible and connectable.
    Ok(visible_peers)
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

fn extract_non_ip_hostname_and_port(clean_addr: &str) -> Option<(String, u16)> {
    let trimmed = clean_addr.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('[')
        || trimmed.parse::<std::net::SocketAddr>().is_ok()
    {
        return None;
    }
    let (raw_host, port) = match trimmed.rsplit_once(':') {
        Some((h, p)) => (
            h.trim(),
            p.trim()
                .parse::<u16>()
                .unwrap_or(kuku_proto::DEFAULT_KRP_PORT),
        ),
        None => (trimmed, kuku_proto::DEFAULT_KRP_PORT),
    };
    let host_no_dot = raw_host.trim_end_matches('.');
    if host_no_dot.is_empty()
        || host_no_dot.eq_ignore_ascii_case("localhost")
        || host_no_dot.parse::<std::net::IpAddr>().is_ok()
    {
        return None;
    }
    Some((host_no_dot.to_owned(), port))
}

fn strip_local_mdns_suffix(host: &str) -> &str {
    let trimmed = host.trim().trim_end_matches('.');
    if trimmed.len() > 6 && trimmed[trimmed.len() - 6..].eq_ignore_ascii_case(".local") {
        &trimmed[..trimmed.len() - 6]
    } else {
        trimmed
    }
}

fn lan_peer_matches_hostname(peer: &kuku_remote::DiscoveredPeer, bare_hostname: &str) -> bool {
    let needle = strip_local_mdns_suffix(bare_hostname);
    if needle.is_empty() {
        return false;
    }
    if peer.beacon.host_id.trim().eq_ignore_ascii_case(needle) {
        return true;
    }
    let raw_name = peer.beacon.host_name.trim();
    if raw_name.eq_ignore_ascii_case(needle) {
        return true;
    }
    let base_name = raw_name
        .split(" (")
        .next()
        .unwrap_or(raw_name)
        .trim();
    if strip_local_mdns_suffix(base_name).eq_ignore_ascii_case(needle) {
        return true;
    }
    let slug_of = |s: &str| -> String {
        s.chars()
            .map(|c| if c.is_whitespace() { '-' } else { c })
            .collect()
    };
    let peer_slug = slug_of(strip_local_mdns_suffix(base_name));
    let needle_slug = slug_of(needle);
    !peer_slug.is_empty() && peer_slug.eq_ignore_ascii_case(&needle_slug)
}

fn should_skip_hostname_fallback_on_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    err.contains("HOST_KEY_CHANGED")
        || err.contains(DIRECT_CONNECT_CANCELLED_ERR)
        || err.contains("REMOTE_RPC_TIMED_OUT")
        || lower.contains("kicked_by_host_user")
        || lower.contains("self_connection_forbidden")
        || lower.contains("circular_control_forbidden")
        || lower.contains("agent_shield_paused")
        || lower.contains("lan_only_mode")
        || err.contains("安全码")
        || err.contains("密码")
        || err.contains("拒绝了")
        || err.contains("已取消")
        || err.contains("锁定")
}

const DIRECT_CONNECT_CANCELLED_ERR: &str = "CONNECT_CANCELLED";
const DIRECT_DIAL_WALL_BUDGET_MANUAL: std::time::Duration = std::time::Duration::from_secs(40);
const DIRECT_DIAL_WALL_BUDGET_AUTO: std::time::Duration = std::time::Duration::from_secs(15);

struct PendingDirectConnectEntry {
    generation_id: u64,
    lock_key: String,
    normalized_addr: String,
    host_id: Option<String>,
    cancel_tx: tokio::sync::watch::Sender<bool>,
}

static NEXT_DIRECT_CONNECT_GEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

static PENDING_DIRECT_CONNECTS: std::sync::LazyLock<
    std::sync::Mutex<Vec<PendingDirectConnectEntry>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(Vec::new()));

struct PendingDirectConnectGuard {
    generation_id: u64,
}

impl Drop for PendingDirectConnectGuard {
    fn drop(&mut self) {
        if let Ok(mut entries) = PENDING_DIRECT_CONNECTS.lock() {
            entries.retain(|e| e.generation_id != self.generation_id && !e.cancel_tx.is_closed());
        }
    }
}

fn normalize_direct_connect_addr(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let stripped = if trimmed.len() >= 6
        && (trimmed[..6].eq_ignore_ascii_case("udp://")
            || trimmed[..6].eq_ignore_ascii_case("tcp://"))
    {
        &trimmed[6..]
    } else {
        trimmed
    };
    format_host_port(stripped, kuku_proto::DEFAULT_KRP_PORT).to_ascii_lowercase()
}

fn register_pending_direct_connect(
    lock_key: &str,
    clean_addr: &str,
    host_id: Option<&str>,
    supersede_existing: bool,
) -> (PendingDirectConnectGuard, tokio::sync::watch::Receiver<bool>) {
    let generation_id =
        NEXT_DIRECT_CONNECT_GEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let norm_lock_key = lock_key.trim().to_owned();
    let norm_addr = normalize_direct_connect_addr(clean_addr);
    let norm_host_id = host_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);

    if let Ok(mut entries) = PENDING_DIRECT_CONNECTS.lock() {
        entries.retain(|e| !e.cancel_tx.is_closed());
        if supersede_existing {
            let mut cancelled_count = 0usize;
            for entry in entries.iter() {
                let matches_lock = !norm_lock_key.is_empty()
                    && entry.lock_key.eq_ignore_ascii_case(&norm_lock_key);
                let matches_addr = !norm_addr.is_empty()
                    && entry.normalized_addr.eq_ignore_ascii_case(&norm_addr);
                let matches_hid = norm_host_id.as_deref().is_some_and(|hid| {
                    entry.lock_key.eq_ignore_ascii_case(hid)
                        || entry
                            .host_id
                            .as_deref()
                            .is_some_and(|eh| eh.eq_ignore_ascii_case(hid))
                });
                if matches_lock || matches_addr || matches_hid {
                    if !*entry.cancel_tx.borrow() {
                        cancelled_count += 1;
                    }
                    let _ = entry.cancel_tx.send(true);
                }
            }
            if cancelled_count > 0 {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "net.connect",
                    &format!(
                        "connect_remote_host superseded {cancelled_count} in-flight direct connect(s) lock_key={norm_lock_key} addr={norm_addr}"
                    ),
                );
            }
        }
        entries.push(PendingDirectConnectEntry {
            generation_id,
            lock_key: norm_lock_key,
            normalized_addr: norm_addr,
            host_id: norm_host_id,
            cancel_tx,
        });
    }

    (PendingDirectConnectGuard { generation_id }, cancel_rx)
}

fn signal_cancel_pending_direct_connect(host_id: Option<&str>, addr: Option<&str>) -> bool {
    let hid_needle = host_id.map(str::trim).filter(|s| !s.is_empty());
    let addr_needle = addr
        .map(normalize_direct_connect_addr)
        .filter(|s| !s.is_empty());
    let cancel_all = hid_needle.is_none() && addr_needle.is_none();

    let mut cancelled = 0usize;
    if let Ok(mut entries) = PENDING_DIRECT_CONNECTS.lock() {
        entries.retain(|e| !e.cancel_tx.is_closed());
        for entry in entries.iter() {
            let matched = if cancel_all {
                true
            } else {
                let hid_match = hid_needle.is_some_and(|hid| {
                    entry.lock_key.eq_ignore_ascii_case(hid)
                        || entry
                            .host_id
                            .as_deref()
                            .is_some_and(|eh| eh.eq_ignore_ascii_case(hid))
                });
                let addr_match = addr_needle.as_deref().is_some_and(|a| {
                    entry.normalized_addr.eq_ignore_ascii_case(a)
                        || normalize_direct_connect_addr(&entry.lock_key).eq_ignore_ascii_case(a)
                });
                hid_match || addr_match
            };
            if matched {
                if !*entry.cancel_tx.borrow() {
                    cancelled += 1;
                }
                let _ = entry.cancel_tx.send(true);
            }
        }
    }
    if cancelled > 0 {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.connect",
            &format!(
                "cancel_pending_direct_connect signalled {cancelled} pending connect(s) host_id={hid_needle:?} addr={addr_needle:?}"
            ),
        );
    }
    cancelled > 0
}

async fn wait_direct_connect_cancelled(rx: &mut tokio::sync::watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    if rx.wait_for(|&cancelled| cancelled).await.is_err() {
        std::future::pending::<()>().await;
    }
}

/// Classifies direct-dial failure progress so fallback attempts cannot clobber a higher-progress
/// error from an earlier candidate (4 = auth/PIN/TOTP/approval/version/cancel, 3 = post-connect
/// KRP/E2EE handshake or `REMOTE_RPC_TIMED_OUT`, 2 = TLS/WebSocket upgrade, 1 = raw TCP timeout/refused).
fn direct_dial_error_priority(err: &str) -> u8 {
    let lower = err.to_ascii_lowercase();
    if err.contains(DIRECT_CONNECT_CANCELLED_ERR)
        || is_terminal_or_auth_connect_error(err)
        || lower.contains("protocol_version")
        || lower.contains("version_mismatch")
        || lower.contains("incompatible_version")
        || lower.contains("unsupported_version")
        || err.contains("版本不兼容")
        || err.contains("版本过低")
    {
        return 4;
    }
    if err.contains("REMOTE_RPC_TIMED_OUT")
        || err.contains("E2EE_REQUIRED")
        || lower.contains("e2ee handshake")
        || lower.contains("krp handshake")
        || lower.contains("encrypted handshake")
        || lower.contains("handshake send error")
        || lower.contains("krp handoff connect timed out")
    {
        return 3;
    }
    if lower.contains("websocket")
        || lower.contains("ws upgrade")
        || lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("tungstenite")
        || lower.contains("http")
        || lower.contains("connection closed during")
    {
        return 2;
    }
    1
}

/// Preserves the highest-progress direct-dial error across multi-candidate attempts; on equal
/// priority, retains the earlier (primary) candidate's error.
fn merge_direct_dial_error(last_err: &mut Option<String>, candidate_err: String) {
    match last_err {
        None => *last_err = Some(candidate_err),
        Some(prev) => {
            if direct_dial_error_priority(&candidate_err) > direct_dial_error_priority(prev) {
                *last_err = Some(candidate_err);
            }
        }
    }
}

#[tauri::command]
pub async fn cancel_pending_direct_connect(
    host_id: Option<String>,
    addr: Option<String>,
) -> Result<bool, String> {
    Ok(signal_cancel_pending_direct_connect(
        host_id.as_deref(),
        addr.as_deref(),
    ))
}

#[tauri::command]
pub async fn connect_remote_host(
    addr: String,
    security_pin: Option<String>,
    remember: bool,
    auto_reconnect: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    kuku_remote_backend::ops::ensure_not_agent_only_mode(&state)?;
    if is_host_device_id(&addr) {
        let is_auto = auto_reconnect.unwrap_or(!remember);
        if is_auto && state.is_lan_only_mode() {
            return Err("lan_only_mode".into());
        }
        return Box::pin(kuku_remote::with_auto_reconnect_connect(
            is_auto,
            connect_private_cloud_peer_id_inner(addr, security_pin, state, app),
        ))
        .await;
    }
    let diag_addr = addr.trim().to_owned();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.connect",
        &format!(
            "connect_remote_host start addr={diag_addr} remember={remember} auto={auto_reconnect:?}"
        ),
    );
    let res = Box::pin(connect_remote_host_inner(
        addr,
        security_pin,
        remember,
        auto_reconnect,
        state,
        app,
    ))
    .await;
    match res {
        Ok(ref view) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "net.connect",
                &format!(
                    "connect_remote_host ok addr={diag_addr} host={} transport={:?}",
                    view.host_id, view.transport_kind
                ),
            );
        }
        Err(ref err) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "net.connect",
                &format!("connect_remote_host failed addr={diag_addr}: {err}"),
            );
        }
    }
    res
}

fn resolve_known_host_id_for_addr(state: &RemoteAppState, clean_addr: &str) -> Option<String> {
    let bare_addr = clean_addr.strip_prefix("udp://").unwrap_or(clean_addr);
    let udp_addr = format!("udp://{bare_addr}");
    let matches_addr = |candidate: &str| -> bool {
        let trimmed = candidate.trim();
        trimmed == clean_addr || trimmed == bare_addr || trimmed == udp_addr
    };
    if let Some(hid) = state.bookmarks.read().ok().and_then(|bms| {
        bms.iter()
            .find(|b| {
                (matches_addr(&b.addr) || b.endpoints.iter().any(|ep| matches_addr(&ep.addr)))
                    && !b.host_id.trim().is_empty()
            })
            .map(|b| b.host_id.trim().to_owned())
    }) {
        return Some(hid);
    }
    if let Some(hid) = state.clients.lock().ok().and_then(|map| {
        map.values()
            .find(|c| {
                c.is_connected() && matches_addr(&c.active_addr()) && !c.host_id.trim().is_empty()
            })
            .or_else(|| {
                map.values()
                    .find(|c| matches_addr(&c.active_addr()) && !c.host_id.trim().is_empty())
            })
            .map(|c| c.host_id.trim().to_owned())
    }) {
        return Some(hid);
    }
    state
        .lookup_authorized_session_lease(clean_addr)
        .or_else(|| {
            if bare_addr != clean_addr {
                state.lookup_authorized_session_lease(bare_addr)
            } else {
                state.lookup_authorized_session_lease(&udp_addr)
            }
        })
        .map(|l| l.host_id.trim().to_owned())
        .filter(|h| !h.is_empty())
        .or_else(|| kuku_remote_backend::ops::lookup_discovered_lan_host_id(state, clean_addr))
}

fn resolve_connect_lock_key_for_addr(
    state: &RemoteAppState,
    clean_addr: &str,
) -> (Option<String>, String) {
    let known_hid = resolve_known_host_id_for_addr(state, clean_addr);
    let lock_key = known_hid
        .as_deref()
        .unwrap_or(clean_addr)
        .to_owned();
    (known_hid, lock_key)
}

async fn connect_remote_host_inner(
    addr: String,
    security_pin: Option<String>,
    remember: bool,
    auto_reconnect: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    let clean_addr = format_host_port(&addr, kuku_proto::DEFAULT_KRP_PORT);
    let is_auto = auto_reconnect.unwrap_or(!remember);
    let is_explicit_auto = auto_reconnect == Some(true);
    let (known_hid_for_addr, lock_key) = resolve_connect_lock_key_for_addr(&state, &clean_addr);
    kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &clean_addr)?;
    if let Some(ref hid) = known_hid_for_addr {
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, hid)?;
    }
    if is_auto {
        if let Some(ref hid) = known_hid_for_addr
            && let Some(reason) = state.active_kicked_host_reason(hid)
        {
            return Err(format!("kicked_by_host_user: {reason}"));
        }
    } else if let Some(ref hid) = known_hid_for_addr {
        state.clear_recently_kicked_host(hid);
    }
    let (_pending_connect_guard, mut cancel_rx) = register_pending_direct_connect(
        &lock_key,
        &clean_addr,
        known_hid_for_addr.as_deref(),
        !is_explicit_auto,
    );
    let connect_lock = state.connect_lock_for(&lock_key);
    let _connect_guard = tokio::select! {
        biased;
        _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
            return Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
        }
        guard = connect_lock.lock() => guard,
    };
    if *cancel_rx.borrow() {
        return Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
    }
    if is_auto
        && let Some(ref hid) = known_hid_for_addr
        && let Some(reason) = state.active_kicked_host_reason(hid)
    {
        return Err(format!("kicked_by_host_user: {reason}"));
    }
    if let Ok(map) = state.clients.lock()
        && let Some(existing) = map.values().find(|c| {
            let cur_addr = c.active_addr();
            c.is_connected()
                && (cur_addr == clean_addr
                    || cur_addr == format!("udp://{clean_addr}")
                    || (is_auto && known_hid_for_addr.as_deref() == Some(c.host_id.as_str())))
        })
    {
        return Ok(build_connected_host_view(
            existing,
            existing.active_addr(),
            true,
            existing.active_transport_kind(),
            existing.cached_policy(),
        ));
    }
    ensure_active_cloud_lease_synced(&state);
    let (token_opt, uid_opt) = state
        .account
        .read()
        .map(|a| (a.access_token.clone(), a.lease.as_ref().map(|l| l.user_id.clone())))
        .unwrap_or((None, None));

    let mut transient_pin = security_pin;
    let mut clean_pin = transient_pin
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut auto_filled_from_bm: Option<(String, String)> = None;
    if clean_pin.is_none()
        && let Some((bm_hid, saved_pin)) = kuku_remote_backend::ops::lookup_saved_bookmark_pin(
            &state,
            &clean_addr,
            "",
            known_hid_for_addr.as_deref(),
        )
    {
        clean_pin = Some(saved_pin.clone());
        auto_filled_from_bm = Some((bm_hid, saved_pin));
    }
    let pinned_pubkey_before: Option<String> = state.bookmarks.read().ok().and_then(|bms| {
        bms.iter()
            .find(|b| {
                b.addr == clean_addr
                    || known_hid_for_addr.as_deref() == Some(b.host_id.as_str())
                    || b.endpoints
                        .iter()
                        .any(|ep| ep.addr.eq_ignore_ascii_case(&clean_addr))
            })
            .and_then(|b| b.host_identity_pubkey_hex.clone())
    });

    let allow_overlay = !state.is_lan_only_mode() || state.is_lan_allow_overlay_mesh();
    let mut ordered_candidates: Vec<String> = Vec::new();
    let mut push_cand = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.to_ascii_lowercase().starts_with("peer:") {
            return;
        }
        let formatted = format_host_port(trimmed, kuku_proto::DEFAULT_KRP_PORT);
        let norm = formatted.strip_prefix("udp://").unwrap_or(&formatted);
        if !ordered_candidates.iter().any(|c| {
            c.strip_prefix("udp://")
                .unwrap_or(c)
                .eq_ignore_ascii_case(norm)
        }) {
            ordered_candidates.push(formatted);
        }
    };
    push_cand(&clean_addr);
    if let Ok(bms) = state.bookmarks.read()
        && let Some(bm) = bms.iter().find(|b| {
            known_hid_for_addr.as_deref() == Some(b.host_id.as_str())
                || b.addr == clean_addr
                || b.endpoints
                    .iter()
                    .any(|ep| ep.addr.eq_ignore_ascii_case(&clean_addr))
        })
    {
        let mut sorted_eps = bm.endpoints.clone();
        sorted_eps.sort_by_key(|a| std::cmp::Reverse(a.last_ok_ms));
        for ep in &sorted_eps {
            push_cand(&ep.addr);
        }
        push_cand(&bm.addr);
    }

    if !allow_overlay {
        ordered_candidates.retain(|c| {
            c.eq_ignore_ascii_case(&clean_addr) || !kuku_remote::is_overlay_peer_desc(c)
        });
    }

    let has_cloud_account = {
        #[cfg(feature = "cloud")]
        {
            state.account.read().ok().is_some_and(|a| {
                a.cloud_url.as_deref().is_some_and(|u| !u.trim().is_empty())
                    && a.access_token
                        .as_deref()
                        .is_some_and(|t| !t.trim().is_empty())
            })
        }
        #[cfg(not(feature = "cloud"))]
        {
            false
        }
    };
    let has_smart_connect_route = !state.is_lan_only_mode()
        && (resolve_preferred_self_hosted_relay(&state, None).is_some() || has_cloud_account);
    let can_smart_connect_fallback = has_smart_connect_route
        && (known_hid_for_addr.as_deref().is_some_and(|h| !h.trim().is_empty())
            || {
                let bare = strip_udp_scheme_ci(&clean_addr);
                let udp = format!("udp://{bare}");
                let matches_addr = |cand: &str| -> bool {
                    let t = cand.trim();
                    t.eq_ignore_ascii_case(&clean_addr)
                        || t.eq_ignore_ascii_case(bare)
                        || t.eq_ignore_ascii_case(&udp)
                };
                state.bookmarks.read().ok().is_some_and(|bms| {
                    bms.iter().any(|b| {
                        (matches_addr(&b.addr)
                            || b.endpoints.iter().any(|ep| matches_addr(&ep.addr)))
                            && (b.peer_code.as_deref().is_some_and(|s| !s.trim().is_empty())
                                || !b.host_id.trim().is_empty())
                    })
                })
            });

    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    let mut effective_addr = clean_addr.clone();
    let expected_hid = known_hid_for_addr.clone().unwrap_or_default();
    let dial_wall_budget = if is_explicit_auto {
        DIRECT_DIAL_WALL_BUDGET_AUTO
    } else {
        DIRECT_DIAL_WALL_BUDGET_MANUAL
    };
    let dial_deadline = tokio::time::Instant::now() + dial_wall_budget;
    let mut connect_res = if *cancel_rx.borrow() {
        Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned())
    } else if ordered_candidates.len() <= 1 && !(is_auto && can_smart_connect_fallback) {
        let single_target = ordered_candidates
            .first()
            .cloned()
            .unwrap_or_else(|| clean_addr.clone());
        effective_addr = single_target.clone();
        let single_fut = kuku_remote::cloud::with_expected_target_host_id(
            expected_hid.as_str(),
            kuku_remote::with_auto_reconnect_connect(
                is_auto,
                KrpRemoteClient::connect_with_account(
                    &single_target,
                    &local_client_name,
                    current_os_label(),
                    clean_pin.clone(),
                    token_opt.clone(),
                    uid_opt.clone(),
                ),
            ),
        );
        tokio::select! {
            biased;
            _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
                Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned())
            }
            _ = tokio::time::sleep_until(dial_deadline) => {
                Err(format!(
                    "direct connection timed out after {}s",
                    dial_wall_budget.as_secs()
                ))
            }
            res = single_fut => res,
        }
    } else {
        // Staggered lightweight TCP reachability pre-ordering (sends 0 Hello frames -> no double
        // AuthPending/PIN count or leaked KrpRemoteClient sessions).
        let (tier1_lan, tier2_other): (Vec<String>, Vec<String>) =
            ordered_candidates.iter().cloned().partition(|c| {
                kuku_remote::classify_endpoint_scope(c)
                    == kuku_remote::SavedHostEndpointScope::LocalLan
                    && (kuku_remote::parse_endpoint_ip(c).is_some_and(|ip| ip.is_loopback())
                        || kuku_remote::is_endpoint_on_local_lan(c, false))
            });
        let auto_fast_fallback = is_auto && can_smart_connect_fallback;
        let stagger_tier2_ms: u64 = if tier1_lan.is_empty() { 0 } else { 350 };
        let mut dial_order: Vec<String> = Vec::with_capacity(ordered_candidates.len());
        let mut tcp_probe_addrs: Vec<(String, u64)> = Vec::new();
        let probe_pool: Box<dyn Iterator<Item = &String>> = if auto_fast_fallback {
            Box::new(tier1_lan.iter())
        } else {
            Box::new(tier1_lan.iter().chain(tier2_other.iter()))
        };
        for addr_s in probe_pool {
            if is_non_tcp_direct_scheme(addr_s) {
                continue;
            }
            let delay = if auto_fast_fallback || tier1_lan.contains(addr_s) {
                0
            } else {
                stagger_tier2_ms
            };
            tcp_probe_addrs.push((addr_s.clone(), delay));
        }
        let ran_tcp_probe = !tcp_probe_addrs.is_empty();
        let mut cancelled_during_probe = false;
        if ran_tcp_probe {
            let per_sock_timeout_ms = if auto_fast_fallback { 700 } else { 2400 };
            let overall_timeout_ms = if auto_fast_fallback {
                900
            } else if stagger_tier2_ms > 0 {
                2800
            } else {
                2450
            };
            let (tx_p, mut rx_p) = tokio::sync::mpsc::unbounded_channel::<String>();
            let mut probe_handles = Vec::with_capacity(tcp_probe_addrs.len());
            for (addr_s, delay_ms) in tcp_probe_addrs {
                let tx_c = tx_p.clone();
                let dial_target = addr_s.strip_prefix("tcp://").unwrap_or(&addr_s).to_owned();
                let expected_hid = known_hid_for_addr.clone();
                probe_handles.push(tokio::spawn(async move {
                    if delay_ms > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
                    }
                    // S08 / GH #97: Require real KRP WebSocket 101 + host proof instead of raw
                    // TCP SYN-ACK so transparent proxies cannot push dead addresses to slot #1.
                    if kuku_remote::ws::probe_krp_endpoint_alive(
                        &dial_target,
                        expected_hid.as_deref(),
                        std::time::Duration::from_millis(per_sock_timeout_ms),
                    )
                    .await
                    {
                        let _ = tx_c.send(addr_s);
                    }
                }));
            }
            drop(tx_p);
            let probe_wait = tokio::time::timeout(
                std::time::Duration::from_millis(overall_timeout_ms),
                rx_p.recv(),
            );
            tokio::select! {
                biased;
                _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
                    cancelled_during_probe = true;
                }
                res = probe_wait => {
                    if let Ok(Some(first_tcp)) = res {
                        dial_order.push(first_tcp);
                        while let Ok(more) = rx_p.try_recv() {
                            if !dial_order.iter().any(|d| d.eq_ignore_ascii_case(&more)) {
                                dial_order.push(more);
                            }
                        }
                    }
                }
            }
            for h in probe_handles {
                h.abort();
            }
        }
        if cancelled_during_probe || *cancel_rx.borrow() {
            Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned())
        } else {
            let has_tier1_non_tcp = tier1_lan.iter().any(|addr_s| is_non_tcp_direct_scheme(addr_s));
            let has_unprobed_non_tcp = has_tier1_non_tcp
                || tier2_other
                    .iter()
                    .any(|addr_s| is_non_tcp_direct_scheme(addr_s));
            let skip_failed_redial = (auto_fast_fallback
                && dial_order.is_empty()
                && (ran_tcp_probe || !has_tier1_non_tcp))
                || (ran_tcp_probe
                    && dial_order.is_empty()
                    && can_smart_connect_fallback
                    && (auto_fast_fallback || !has_unprobed_non_tcp));
            if skip_failed_redial {
                let reason = if ran_tcp_probe {
                    "TCP pre-probe found 0 reachable candidates"
                } else {
                    "ran_tcp_probe=false (0 matching LAN candidates)"
                };
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "net.connect",
                    &format!(
                        "connect_remote_host {reason} (is_auto={is_auto}); skipping dead redial for smart_connect addr={clean_addr}"
                    ),
                );
            } else {
                dial_order = finalize_direct_dial_order(
                    dial_order,
                    tier1_lan,
                    tier2_other,
                    auto_fast_fallback,
                    ran_tcp_probe,
                    has_unprobed_non_tcp,
                );
            }

            let mut last_err: Option<String> = None;
            let mut winner: Option<(String, Arc<KrpRemoteClient>)> = None;
            for (idx, addr_s) in dial_order.iter().enumerate() {
                if *cancel_rx.borrow() {
                    last_err = Some(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
                    break;
                }
                if tokio::time::Instant::now() >= dial_deadline {
                    merge_direct_dial_error(
                        &mut last_err,
                        format!(
                            "direct connection timed out after {}s",
                            dial_wall_budget.as_secs()
                        ),
                    );
                    break;
                }
                let has_more = idx + 1 < dial_order.len();
                let attempt_fut = kuku_remote::cloud::with_expected_target_host_id(
                    expected_hid.as_str(),
                    kuku_remote::with_auto_reconnect_connect(
                        is_auto,
                        KrpRemoteClient::connect_with_account(
                            addr_s,
                            &local_client_name,
                            current_os_label(),
                            clean_pin.clone(),
                            token_opt.clone(),
                            uid_opt.clone(),
                        ),
                    ),
                );
                let attempt_res = tokio::select! {
                    biased;
                    _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
                        last_err = Some(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
                        break;
                    }
                    _ = tokio::time::sleep_until(dial_deadline) => {
                        merge_direct_dial_error(
                            &mut last_err,
                            format!(
                                "direct connection timed out after {}s",
                                dial_wall_budget.as_secs()
                            ),
                        );
                        break;
                    }
                    res = attempt_fut => res,
                };
                match attempt_res {
                    Ok(c) => {
                        if *cancel_rx.borrow() {
                            c.disconnect();
                            last_err = Some(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
                            break;
                        }
                        winner = Some((addr_s.clone(), c));
                        break;
                    }
                    Err(err) => {
                        let host_mismatch_retry = !expected_hid.is_empty()
                            && has_more
                            && (err.contains("HOST_IDENTITY_MISMATCH")
                                || err.contains("AUTH_HOST_KEY_MISMATCH"));
                        let stop_now = !host_mismatch_retry
                            && (is_peer_connect_auth_error(&err)
                                || err.contains("REMOTE_RPC_TIMED_OUT")
                                || err.contains(DIRECT_CONNECT_CANCELLED_ERR)
                                || err.contains("pin_or_token_required")
                                || err.contains("HOST_IDENTITY_MISMATCH")
                                || err.contains("AUTH_HOST_KEY_MISMATCH")
                                || err.contains("self_connection_forbidden")
                                || err.contains("circular_control_forbidden"));
                        merge_direct_dial_error(&mut last_err, err);
                        if stop_now {
                            break;
                        }
                    }
                }
            }
            match winner {
                Some((win_addr, win_cli)) => {
                    effective_addr = win_addr;
                    Ok(win_cli)
                }
                None => Err(last_err.unwrap_or_else(|| "direct connection failed".into())),
            }
        }
    };
    if let Err(ref initial_err) = connect_res
        && !*cancel_rx.borrow()
        && !should_skip_hostname_fallback_on_error(initial_err)
        && tokio::time::Instant::now() < dial_deadline
        && let Some((host_part, port)) = extract_non_ip_hostname_and_port(&clean_addr)
    {
        let bare_hostname = strip_local_mdns_suffix(&host_part).to_owned();
        let mut need_beacon_scan = true;
        if !host_part.contains('.') && !bare_hostname.is_empty() {
            let mdns_addr = format!("{bare_hostname}.local:{port}");
            let mdns_fut = kuku_remote::with_auto_reconnect_connect(
                is_auto,
                KrpRemoteClient::connect_with_account(
                    &mdns_addr,
                    &local_client_name,
                    current_os_label(),
                    clean_pin.clone(),
                    token_opt.clone(),
                    uid_opt.clone(),
                ),
            );
            let mdns_res = tokio::select! {
                biased;
                _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
                    Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned())
                }
                _ = tokio::time::sleep_until(dial_deadline) => {
                    Err(format!(
                        "direct connection timed out after {}s",
                        dial_wall_budget.as_secs()
                    ))
                }
                res = mdns_fut => res,
            };
            match mdns_res {
                Ok(c) => {
                    effective_addr = mdns_addr;
                    connect_res = Ok(c);
                    need_beacon_scan = false;
                }
                Err(mdns_err) => {
                    if should_skip_hostname_fallback_on_error(&mdns_err) {
                        connect_res = Err(mdns_err);
                        need_beacon_scan = false;
                    }
                }
            }
        }
        if need_beacon_scan && !bare_hostname.is_empty() && !*cancel_rx.borrow() {
            let hints = collect_known_lan_unicast_hints(&state);
            let scan_fut = kuku_remote::discovery::scan_lan_peers_with_hints_excluding_self(
                DEFAULT_DISCOVERY_UDP_PORT,
                550,
                &hints,
                Some(&state.device_id),
            );
            let peers_opt = tokio::select! {
                biased;
                _ = wait_direct_connect_cancelled(&mut cancel_rx) => None,
                _ = tokio::time::sleep_until(dial_deadline) => None,
                peers = scan_fut => Some(peers),
            };
            if *cancel_rx.borrow() {
                connect_res = Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
            } else if let Some(peers) = peers_opt {
                kuku_remote_backend::ops::record_discovered_lan_peers(&state, &peers);
                if let Some(peer) = peers.into_iter().find(|p| {
                    p.beacon.host_id != state.device_id
                        && lan_peer_matches_hostname(p, &bare_hostname)
                }) {
                    let beacon_addr = format_host_port(&peer.addr, peer.beacon.krp_port);
                    let beacon_fut = kuku_remote::with_auto_reconnect_connect(
                        is_auto,
                        KrpRemoteClient::connect_with_account(
                            &beacon_addr,
                            &local_client_name,
                            current_os_label(),
                            clean_pin.clone(),
                            token_opt,
                            uid_opt,
                        ),
                    );
                    let beacon_res = tokio::select! {
                        biased;
                        _ = wait_direct_connect_cancelled(&mut cancel_rx) => {
                            Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned())
                        }
                        _ = tokio::time::sleep_until(dial_deadline) => {
                            Err(format!(
                                "direct connection timed out after {}s",
                                dial_wall_budget.as_secs()
                            ))
                        }
                        res = beacon_fut => res,
                    };
                    match beacon_res {
                        Ok(c) => {
                            effective_addr = beacon_addr;
                            connect_res = Ok(c);
                        }
                        Err(beacon_err) => {
                            connect_res = Err(beacon_err);
                        }
                    }
                }
            }
        }
    }
    if let Some(ref mut raw_pin) = transient_pin {
        kuku_remote::zeroize_string(raw_pin);
    }
    let client = match connect_res {
        Ok(c) => {
            if *cancel_rx.borrow() {
                c.disconnect();
                if let Some(mut p) = clean_pin {
                    kuku_remote::zeroize_string(&mut p);
                }
                if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
                    kuku_remote::zeroize_string(bm_pin);
                }
                return Err(DIRECT_CONNECT_CANCELLED_ERR.to_owned());
            }
            c
        }
        Err(err) => {
            if err.to_ascii_lowercase().contains("invalid_pin_or_token") {
                if let Some((ref bm_hid, ref used_bm_pin)) = auto_filled_from_bm {
                    kuku_remote_backend::ops::clear_stale_bookmark_pin(&state, bm_hid, used_bm_pin);
                }
            } else {
                let can_smart_connect_fallback = has_smart_connect_route
                    && !*cancel_rx.borrow()
                    && !err.contains(DIRECT_CONNECT_CANCELLED_ERR)
                    && !is_peer_connect_auth_error(&err)
                    && !err.contains("pin_or_token_required")
                    && !err.contains("HOST_IDENTITY_MISMATCH")
                    && !err.contains("AUTH_HOST_KEY_MISMATCH")
                    && !err.contains("self_connection_forbidden")
                    && !err.contains("circular_control_forbidden")
                    && !err.contains("kicked_by_host_user")
                    && !err.contains("mobile_self_account_only");
                if can_smart_connect_fallback {
                    let fallback_peer = known_hid_for_addr
                        .clone()
                        .filter(|h| !h.trim().is_empty())
                        .or_else(|| {
                            let bare = strip_udp_scheme_ci(&clean_addr);
                            let udp = format!("udp://{bare}");
                            let matches_addr = |cand: &str| -> bool {
                                let t = cand.trim();
                                t.eq_ignore_ascii_case(&clean_addr)
                                    || t.eq_ignore_ascii_case(bare)
                                    || t.eq_ignore_ascii_case(&udp)
                            };
                            state.bookmarks.read().ok().and_then(|bms| {
                                bms.iter()
                                    .find(|b| {
                                        matches_addr(&b.addr)
                                            || b.endpoints.iter().any(|ep| matches_addr(&ep.addr))
                                    })
                                    .and_then(|b| {
                                        b.peer_code
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty())
                                            .map(str::to_owned)
                                            .or_else(|| {
                                                let h = b.host_id.trim();
                                                (!h.is_empty()).then(|| h.to_owned())
                                            })
                                    })
                            })
                        });
                    if let Some(peer_target) = fallback_peer {
                        // When the PIN came from a saved bookmark, pass `None` so
                        // `smart_connect_mesh_node_inner` re-reads it with full provenance
                        // (clearing stale bookmark PINs on `invalid_pin_or_token` and zeroizing).
                        let fallback_pin = if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
                            kuku_remote::zeroize_string(bm_pin);
                            if let Some(mut p) = clean_pin {
                                kuku_remote::zeroize_string(&mut p);
                            }
                            None
                        } else {
                            clean_pin
                        };
                        drop(_pending_connect_guard);
                        drop(_connect_guard);
                        let target_trimmed = peer_target.trim();
                        let target_code = if is_host_device_id(target_trimmed) {
                            kuku_proto::derive_peer_code(target_trimmed)
                        } else {
                            kuku_proto::normalize_peer_code(target_trimmed)
                        };
                        let matches_node = |n: &MeshNodeSummary| -> bool {
                            (n.online || !n.lan_addrs.is_empty())
                                && (n.device_id.eq_ignore_ascii_case(target_trimmed)
                                    || (!target_code.is_empty()
                                        && kuku_proto::derive_peer_code(&n.device_id) == target_code)
                                    || (!n.device_id.trim().is_empty()
                                        && known_hid_for_addr
                                            .as_deref()
                                            .is_some_and(|hid| {
                                                n.device_id.eq_ignore_ascii_case(hid)
                                            })))
                        };
                        let cached_node =
                            kuku_remote_backend::ops::live_cloud_mesh_nodes_snapshot(&state)
                                .and_then(|nodes| nodes.into_iter().find(matches_node))
                            .or_else(|| {
                                kuku_remote_backend::ops::load_cached_mesh_peers(&state)
                                    .into_iter()
                                    .find(matches_node)
                            });
                        if let Some(node) = cached_node {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Info,
                                "net.connect",
                                &format!(
                                    "connect_remote_host direct TCP unreachable addr={clean_addr} ({err}); falling back to cached smart_connect device_id={} online={} is_auto={is_auto}",
                                    node.device_id, node.online
                                ),
                            );
                            match Box::pin(smart_connect_mesh_node_inner(
                                node,
                                fallback_pin.clone(),
                                None,
                                None,
                                None,
                                Some(is_auto),
                                None,
                                None,
                                None,
                                None,
                                state.clone(),
                                app.clone(),
                            ))
                            .await
                            {
                                Ok(ok) => return Ok(ok),
                                Err(cache_err) => {
                                    if is_terminal_or_auth_connect_error(&cache_err) {
                                        return Err(cache_err);
                                    }
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "net.connect",
                                        &format!(
                                            "cached smart_connect failed ({cache_err}); refreshing via resolve_mesh_peer peer={peer_target}"
                                        ),
                                    );
                                }
                            }
                        }
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Info,
                            "net.connect",
                            &format!(
                                "connect_remote_host direct TCP unreachable addr={clean_addr} ({err}); falling back to smart_connect peer={peer_target}"
                            ),
                        );
                        return Box::pin(connect_private_cloud_peer_id_inner(
                            peer_target,
                            fallback_pin,
                            state,
                            app,
                        ))
                        .await;
                    }
                }
            }
            if let Some(mut p) = clean_pin {
                kuku_remote::zeroize_string(&mut p);
            }
            if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
                kuku_remote::zeroize_string(bm_pin);
            }
            return Err(err);
        }
    };
    if client.host_id == state.device_id {
        client.disconnect();
        if let Some(mut p) = clean_pin {
            kuku_remote::zeroize_string(&mut p);
        }
        if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
            kuku_remote::zeroize_string(bm_pin);
        }
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    if let Err(err) =
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &client.host_id)
    {
        client.disconnect();
        if let Some(mut p) = clean_pin {
            kuku_remote::zeroize_string(&mut p);
        }
        if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
            kuku_remote::zeroize_string(bm_pin);
        }
        return Err(err);
    }
    if is_auto {
        if let Some(reason) = state.active_kicked_host_reason(&client.host_id) {
            client.disconnect();
            if let Some(mut p) = clean_pin {
                kuku_remote::zeroize_string(&mut p);
            }
            if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
                kuku_remote::zeroize_string(bm_pin);
            }
            return Err(format!("kicked_by_host_user: {reason}"));
        }
    } else {
        state.clear_recently_kicked_host(&client.host_id);
    }

    // TOFU / Pinned Ed25519 Host Identity check (`docs/11` §4.1)
    let expected_pk = pinned_pubkey_before.or_else(|| {
        state.bookmarks.read().ok().and_then(|bms| {
            bms.iter()
                .find(|b| b.host_id == client.host_id)
                .and_then(|b| b.host_identity_pubkey_hex.clone())
        })
    });
    if let Some(ref expected) = expected_pk
        && let Err(err) = client.verify_pinned_host_identity(expected) {
            client.disconnect();
            if let Some(mut p) = clean_pin {
                kuku_remote::zeroize_string(&mut p);
            }
            if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
                kuku_remote::zeroize_string(bm_pin);
            }
            return Err(err);
        }

    let view = build_connected_host_view(
        &client,
        effective_addr.clone(),
        client.is_connected(),
        client.active_transport_kind(),
        client.cached_policy(),
    );

    state.record_authorized_session_lease(
        &client,
        Some(effective_addr.clone()),
        None,
        None,
        clean_pin.as_deref(),
    );
    state.clear_silent_upgrade_backoff(&client.host_id);

    // Persist bookmark BEFORE `install_connected_client` emits `remote-hosts-transport-updated`
    // so synchronous disk I/O never widens the race between event-driven `refreshHosts()` and
    // IPC return (matching `smart_connect_mesh_node`, regression for fb_f3e4fc42).
    // Never retain transient 5-minute dynamic tokens once `Ed25519` controller pairing is enrolled!
    let bookmark_pin = if client.trusted_device_enrolled {
        if let Some(mut p) = clean_pin {
            kuku_remote::zeroize_string(&mut p);
        }
        None
    } else {
        clean_pin
    };
    let bookmark_exists = state
        .bookmarks
        .read()
        .ok()
        .is_some_and(|bms| bms.iter().any(|b| b.host_id == view.host_id));
    if remember || bookmark_exists {
        let derived_code = kuku_proto::derive_peer_code(&view.host_id);
        let peer_code_opt = (!derived_code.is_empty()).then_some(derived_code);
        kuku_remote_backend::ops::record_connected_host_bookmark_with_candidates(
            &state,
            &view.host_id,
            &view.host_name,
            &effective_addr,
            peer_code_opt.as_deref(),
            if remember {
                bookmark_pin.as_deref()
            } else {
                None
            },
            client.host_identity_pubkey_hex.as_deref(),
            client.peer_candidate_addrs(),
        );
    }
    if let Some(mut p) = bookmark_pin {
        kuku_remote::zeroize_string(&mut p);
    }
    if let Some((_, ref mut bm_pin)) = auto_filled_from_bm {
        kuku_remote::zeroize_string(bm_pin);
    }

    install_connected_client(&state, &app, &client);

    Ok(view)
}

#[tauri::command]
pub async fn disconnect_remote_host(
    host_id: String,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<(), String> {
    let live_client = state
        .clients
        .lock()
        .ok()
        .and_then(|map| map.get(&host_id).cloned());
    if let Some(ref c) = live_client {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.connect",
            &format!(
                "disconnect_remote_host host={host_id} {}",
                c.session_media_diag_summary()
            ),
        );
    } else {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.connect",
            &format!("disconnect_remote_host host={host_id}"),
        );
    }
    state.record_recently_kicked_host(&host_id, "本地用户已主动断开本次远程连接");
    signal_cancel_pending_direct_connect(Some(&host_id), None);
    state.clear_all_streams_for_host(&host_id);
    state.clear_silent_upgrade_backoff(&host_id);
    state.clear_handoff_grace(&host_id);
    state.remove_authorized_session_lease(&host_id);
    if let Ok(guard) = state.mcp_engine.lock()
        && let Some(ref eng) = *guard
    {
        eng.unmark_host_bound(&host_id);
    }
    let vids = state.take_created_virtual_displays_for_host(&host_id);
    let removed_client = state
        .clients
        .lock()
        .ok()
        .and_then(|mut map| map.remove(&host_id));
    if crate::pointer_lock::is_pointer_locked() {
        crate::pointer_lock::restore_pointer_lock_unconditional();
    }
    close_remote_windows_for_host(&app, &host_id);
    let _ = app.emit(
        "remote-host-manually-disconnected",
        serde_json::json!({ "host_id": host_id }),
    );
    if let Some(c) = removed_client {
        crate::teardown_remote_virtual_displays(&c, vids).await;
        c.disconnect();
    }
    state.port_mapping.on_host_disconnected(&host_id, Some(&state.ui_port()));
    Ok(())
}

/// Explicit user-confirmed TOFU reset for a single host after a `HOST_KEY_CHANGED` mismatch:
/// clears ONLY the pinned `Ed25519` host key and cached session lease (saved bookmark, name and
/// encrypted connection password are preserved) so the next connect pins the new identity.
#[tauri::command]
pub fn reset_host_trust(host_id: String, state: State<'_, RemoteAppState>) -> Result<(), String> {
    let hid = host_id.trim();
    if hid.is_empty() {
        return Err("host_id is required".to_owned());
    }
    let prior_fp = kuku_remote::get_global_pinned_host_key(hid)
        .map(|pk| kuku_remote::ed25519_pubkey_fingerprint(&pk))
        .unwrap_or_else(|| "-".to_owned());
    kuku_remote::remove_global_pinned_host_key(hid);
    state.remove_authorized_session_lease(hid);
    if let Ok(guard) = state.mcp_engine.lock()
        && let Some(ref eng) = *guard
    {
        eng.unmark_host_bound(hid);
    }
    kuku_remote::append_security_audit_record(
        &state.data_dir,
        "host_trust_reset",
        hid,
        Some(&format!("user re-trust requested; cleared pinned fp={prior_fp}")),
    );
    Ok(())
}

#[tauri::command]
pub fn remove_saved_bookmark(
    host_id: Option<String>,
    addr: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Vec<SavedHostBookmark> {
    let hid = host_id.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let ad = addr.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
    let mut removed_ids: Vec<String> = Vec::new();
    let snapshot = if let Ok(mut bms) = state.bookmarks.write() {
        for bm in bms.iter() {
            let match_id = hid.as_deref().is_some_and(|h| bm.host_id == h);
            let match_addr = ad.as_deref().is_some_and(|a| bm.addr == a);
            if (match_id || match_addr) && !bm.host_id.trim().is_empty() {
                removed_ids.push(bm.host_id.clone());
                kuku_remote::remove_global_pinned_host_key(&bm.host_id);
                state.remove_authorized_session_lease(&bm.host_id);
                if let Ok(guard) = state.mcp_engine.lock()
                    && let Some(ref eng) = *guard
                {
                    eng.unmark_host_bound(&bm.host_id);
                }
            }
        }
        if let Some(ref h) = hid {
            if !removed_ids.iter().any(|id| id == h) {
                removed_ids.push(h.clone());
            }
            kuku_remote::remove_global_pinned_host_key(h);
            state.remove_authorized_session_lease(h);
            if let Ok(guard) = state.mcp_engine.lock()
                && let Some(ref eng) = *guard
            {
                eng.unmark_host_bound(h);
            }
        }
        bms.retain(|b| {
            let match_id = hid.as_deref().is_some_and(|h| b.host_id == h);
            let match_addr = ad.as_deref().is_some_and(|a| b.addr == a);
            !(match_id || match_addr)
        });
        bms.clone()
    } else {
        return Vec::new();
    };
    for rid in &removed_ids {
        kuku_remote_backend::piv_auth::record_bookmark_tombstone(&state, rid);
    }
    let _ = kuku_remote_backend::persist_bookmarks_in_state(&state);
    snapshot
}

pub(crate) fn evict_kicked_remote_hosts(state: &RemoteAppState, app: &AppHandle) {
    let mut kicked: Vec<(String, String, String)> = Vec::new();
    let mut dropped: Vec<String> = Vec::new();
    let mut handoff_dropped: Vec<Arc<KrpRemoteClient>> = Vec::new();
    if let Ok(mut map) = state.clients.lock() {
        map.retain(|_, c| {
            let in_handoff =
                c.is_handoff_in_progress() || state.is_host_in_handoff_grace(&c.host_id);
            if in_handoff && (!c.is_connected() || c.was_kicked_by_host()) {
                handoff_dropped.push(Arc::clone(c));
                false
            } else if c.was_kicked_by_host() {
                let reason = c
                    .kicked_by_host_reason()
                    .unwrap_or_else(|| "被控端用户已主动断开本次远程连接".to_owned());
                let reason_code = c.kicked_by_host_reason_code().unwrap_or_default();
                kicked.push((c.host_id.clone(), reason, reason_code));
                false
            } else if !c.is_connected() {
                dropped.push(c.host_id.clone());
                false
            } else {
                true
            }
        });
    }
    for dead_cli in handoff_dropped {
        let hid = dead_cli.host_id.clone();
        state.attach_prev_client_to_handoff_grace(&hid, dead_cli);
        state.port_mapping.on_host_disconnected(&hid, Some(&state.ui_port()));
    }
    for hid in dropped {
        state.clear_silent_upgrade_backoff(&hid);
        state.port_mapping.on_host_disconnected(&hid, Some(&state.ui_port()));
        let _ = app.emit(
            "remote-host-transport-dropped",
            serde_json::json!({ "host_id": hid }),
        );
    }
    for (hid, reason, reason_code) in kicked {
        state.record_recently_kicked_host(&hid, &reason);
        state.clear_silent_upgrade_backoff(&hid);
        state.remove_authorized_session_lease(&hid);
        if let Ok(guard) = state.mcp_engine.lock()
            && let Some(ref eng) = *guard
        {
            eng.unmark_host_bound(&hid);
        }
        state.port_mapping.on_host_disconnected(&hid, Some(&state.ui_port()));
        close_remote_windows_for_host(app, &hid);
        crate::desktop_tray::show_main_window(app, Some("devices"));
        let _ = app.emit(
            "remote-host-kicked-by-peer",
            serde_json::json!({ "host_id": hid, "reason": reason, "reason_code": reason_code }),
        );
    }
}

#[tauri::command]
pub fn list_connected_hosts(
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Vec<ConnectedHostView> {
    evict_kicked_remote_hosts(&state, &app);
    let Ok(mut map) = state.clients.lock() else {
        return Vec::new();
    };
    // Evict dropped/crashed peers automatically so all clients clear stale cards and can auto-reconnect
    // without requiring a manual "Disconnect" click.
    map.retain(|_, c| c.is_connected());
    if let Ok(mut backoff) = state.silent_upgrade_backoff.lock()
        && !backoff.is_empty()
    {
        backoff.retain(|hid, _| map.contains_key(hid));
    }
    let mut views: Vec<ConnectedHostView> = map
        .values()
        .map(|c| {
            build_connected_host_view(
                c,
                c.active_addr(),
                true,
                c.active_transport_kind(),
                c.cached_policy(),
            )
        })
        .collect();
    views.sort_by(|a, b| a.host_name.cmp(&b.host_name));
    views
}

#[tauri::command]
pub async fn refresh_host_targets(
    host_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<RemoteTargetSummary>, String> {
    let client = get_client(&state, &host_id)?;
    client.refresh_targets().await
}

#[tauri::command]
pub async fn control_remote_target(
    host_id: String,
    target_id: String,
    action: String,
    extra: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<RemoteTargetSummary>, String> {
    let client = get_client(&state, &host_id)?;
    let req = match action.as_str() {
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
    let _ = client.call_rpc(req, 60).await?;
    client.refresh_targets().await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn subscribe_remote_stream(
    host_id: String,
    target_id: String,
    max_fps: Option<u32>,
    prefer_h264: Option<bool>,
    prefer_hevc: Option<bool>,
    dedicated_slot: Option<bool>,
    prefer_av1: Option<bool>,
    prefer_vp9: Option<bool>,
    preferred_codec: Option<String>,
    window: tauri::Window,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(async move {
        let client = get_client(&state, &host_id)?;
        state.record_window_stream(window.label(), &host_id);
        state.update_standalone_window_target(window.label(), &host_id, &target_id);
        let binding = state.resolve_or_assign_window_display_slot(
            window.label(),
            &host_id,
            Some(&target_id),
            dedicated_slot.unwrap_or(false),
            Some(&client),
        );
        if let Ok(mut bt) = binding.bound_target.lock() {
            *bt = Some(target_id.clone());
        }
        let pref_enum = preferred_codec
            .as_deref()
            .map(kuku_proto::PreferredVideoCodec::parse_lossy);
        kuku_proto::record_crash_breadcrumb(&format!(
            "subscribe_stream(platform={}, slot={}, fps={}, h264={}, hevc={}, av1={}, vp9={}, pref={:?})",
            client.host_platform,
            binding.slot,
            max_fps.unwrap_or(90),
            prefer_h264.unwrap_or(false),
            prefer_hevc.unwrap_or(false),
            prefer_av1.unwrap_or(false),
            prefer_vp9.unwrap_or(false),
            pref_enum,
        ));
        let mut codecs = Vec::new();
        if prefer_av1.unwrap_or(false) {
            codecs.push(kuku_proto::VideoFrameCodec::Av1);
        }
        if prefer_hevc.unwrap_or(false) {
            codecs.push(kuku_proto::VideoFrameCodec::HevcAnnexB);
        }
        if prefer_vp9.unwrap_or(false) {
            codecs.push(kuku_proto::VideoFrameCodec::Vp9);
        }
        if prefer_h264.unwrap_or(false) || !codecs.is_empty() {
            codecs.push(kuku_proto::VideoFrameCodec::H264AnnexB);
            codecs.push(kuku_proto::VideoFrameCodec::ZlibRgb565);
            codecs.push(kuku_proto::VideoFrameCodec::ZlibRgba);
            codecs.push(kuku_proto::VideoFrameCodec::RawRgba);
        }
        let slot_opt = if binding.slot == 0 {
            None
        } else {
            Some(binding.slot)
        };
        client
            .subscribe_stream_for_slot_with_pref(
                &target_id,
                max_fps.unwrap_or(90),
                codecs,
                slot_opt,
                pref_enum,
            )
            .await
    })
    .await
}

#[tauri::command]
pub async fn unsubscribe_remote_stream(
    host_id: String,
    target_id: Option<String>,
    dedicated_slot: Option<bool>,
    window: tauri::Window,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(async move {
        let _ = dedicated_slot;
        state.clear_window_stream(window.label(), Some(&host_id));
        let taken_slot = state.take_window_display_slot(window.label(), &host_id);
        let Ok(client) = get_client(&state, &host_id) else {
            return Ok(());
        };
        if let Some((binding, other_holds_slot0)) = taken_slot {
            if binding.slot >= 1 {
                let bound_tid = target_id
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .or_else(|| binding.bound_target.lock().ok().and_then(|g| g.clone()));
                if let Some(ref tid) = bound_tid {
                    let _ = client.release_target_slot(tid);
                }
                let _ = client.unsubscribe_stream_slot(binding.slot).await;
                return Ok(());
            }
            if other_holds_slot0 {
                return Ok(());
            }
            let _ = client.unsubscribe_stream().await;
            return Ok(());
        }
        if state.has_any_other_window_viewing_host(&host_id, Some(window.label())) {
            // Another live standalone or main stage window is actively displaying `host_id` —
            // never pause the remote host's video stream out from under an open viewer!
            return Ok(());
        }
        let _ = client.unsubscribe_stream().await;
        Ok(())
    })
    .await
}

/// Session-scoped toggle ("使用安全中转连接"): switches an active session onto Official Cloud Relay
/// or Self-Hosted Private Relay without requiring manual peer code re-entry.
#[tauri::command]
pub async fn reconnect_host_via_relay(
    host_id: String,
    security_pin: Option<String>,
    allow_official_relay_fallback: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    let diag_hid = host_id.trim().to_owned();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.connect",
        &format!(
            "reconnect_host_via_relay start host_id={diag_hid} allow_official_fallback={allow_official_relay_fallback:?}"
        ),
    );
    let res = Box::pin(reconnect_host_via_relay_inner(
        host_id,
        security_pin,
        allow_official_relay_fallback,
        state,
        app,
    ))
    .await;
    if let Err(ref err) = res {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "net.connect",
            &format!("reconnect_host_via_relay failed host_id={diag_hid}: {err}"),
        );
    }
    res
}

const DIRECT_P2P_MEDIA_BLACKHOLE_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(180);
const DIRECT_P2P_LAN_MEDIA_BLACKHOLE_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(20);
const SILENT_UPGRADE_MEDIA_BLACKHOLE_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(60);
const SILENT_UPGRADE_BLACKHOLE_STRIKE_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(120);
const SILENT_UPGRADE_BLACKHOLE_STRIKE_THRESHOLD: u32 = 2;
const SILENT_UPGRADE_BLACKHOLE_FORCE_CLEAR_MIN_AGE: std::time::Duration =
    std::time::Duration::from_secs(15);
const FORCE_RESUME_PROBE_MIN_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

#[derive(Clone, Copy, Debug)]
struct DirectP2pBlackholeEntry {
    marked_at: std::time::Instant,
    until: std::time::Instant,
    silent_upgrade_only: bool,
    is_lan: bool,
}

#[derive(Clone, Copy, Debug)]
struct SilentUpgradeFrameStrike {
    count: u32,
    last_at: std::time::Instant,
}

fn blackholed_direct_hosts_map()
-> &'static std::sync::Mutex<std::collections::HashMap<String, DirectP2pBlackholeEntry>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, DirectP2pBlackholeEntry>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn silent_upgrade_frame_strikes_map()
-> &'static std::sync::Mutex<std::collections::HashMap<String, SilentUpgradeFrameStrike>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, SilentUpgradeFrameStrike>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn force_resume_probe_last_map()
-> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn try_consume_force_resume_probe_slot_in(
    map: &mut std::collections::HashMap<String, std::time::Instant>,
    host_id: &str,
    now: std::time::Instant,
) -> bool {
    let clean = host_id.trim();
    if clean.is_empty() {
        return false;
    }
    map.retain(|_, &mut last| {
        now.saturating_duration_since(last) < std::time::Duration::from_secs(300)
    });
    if let Some(&last) = map.get(clean)
        && now.saturating_duration_since(last) < FORCE_RESUME_PROBE_MIN_INTERVAL
    {
        return false;
    }
    map.insert(clean.to_owned(), now);
    true
}

fn try_consume_force_resume_probe_slot(host_id: &str, now: std::time::Instant) -> bool {
    let Ok(mut g) = force_resume_probe_last_map().lock() else {
        return false;
    };
    try_consume_force_resume_probe_slot_in(&mut g, host_id, now)
}

fn clear_silent_upgrade_frame_strikes(host_id: &str) {
    let clean = host_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut g) = silent_upgrade_frame_strikes_map().lock() {
        g.remove(clean);
    }
}

fn record_silent_upgrade_initial_frame_timeout_for_locality_in(
    strikes: &mut std::collections::HashMap<String, SilentUpgradeFrameStrike>,
    blackholes: &mut std::collections::HashMap<String, DirectP2pBlackholeEntry>,
    host_id: &str,
    is_lan: bool,
    now: std::time::Instant,
) -> bool {
    let clean = host_id.trim();
    if clean.is_empty() {
        return false;
    }
    strikes.retain(|_, st| {
        now.saturating_duration_since(st.last_at) < SILENT_UPGRADE_BLACKHOLE_STRIKE_WINDOW
    });
    let next_count = match strikes.get(clean) {
        Some(prev)
            if now.saturating_duration_since(prev.last_at)
                < SILENT_UPGRADE_BLACKHOLE_STRIKE_WINDOW =>
        {
            prev.count.saturating_add(1)
        }
        _ => 1,
    };
    if next_count >= SILENT_UPGRADE_BLACKHOLE_STRIKE_THRESHOLD {
        strikes.remove(clean);
        let new_until = now + SILENT_UPGRADE_MEDIA_BLACKHOLE_COOLDOWN;
        let preserve_live = blackholes.get(clean).is_some_and(|entry| {
            !entry.silent_upgrade_only && now < entry.until && entry.until >= new_until
        });
        if !preserve_live {
            blackholes.insert(
                clean.to_owned(),
                DirectP2pBlackholeEntry {
                    marked_at: now,
                    until: new_until,
                    silent_upgrade_only: true,
                    is_lan,
                },
            );
        }
        true
    } else {
        strikes.insert(
            clean.to_owned(),
            SilentUpgradeFrameStrike {
                count: next_count,
                last_at: now,
            },
        );
        false
    }
}

#[cfg(test)]
fn record_silent_upgrade_initial_frame_timeout_in(
    strikes: &mut std::collections::HashMap<String, SilentUpgradeFrameStrike>,
    blackholes: &mut std::collections::HashMap<String, DirectP2pBlackholeEntry>,
    host_id: &str,
    now: std::time::Instant,
) -> bool {
    record_silent_upgrade_initial_frame_timeout_for_locality_in(
        strikes,
        blackholes,
        host_id,
        false,
        now,
    )
}

fn record_silent_upgrade_initial_frame_timeout_for_locality(host_id: &str, is_lan: bool) -> bool {
    let now = std::time::Instant::now();
    let (Ok(mut strikes), Ok(mut blackholes)) = (
        silent_upgrade_frame_strikes_map().lock(),
        blackholed_direct_hosts_map().lock(),
    ) else {
        return false;
    };
    record_silent_upgrade_initial_frame_timeout_for_locality_in(
        &mut strikes,
        &mut blackholes,
        host_id,
        is_lan,
        now,
    )
}

fn clear_direct_p2p_blackhole_if_older_than_in(
    blackholes: &mut std::collections::HashMap<String, DirectP2pBlackholeEntry>,
    strikes: &mut std::collections::HashMap<String, SilentUpgradeFrameStrike>,
    host_id: &str,
    min_age: std::time::Duration,
    now: std::time::Instant,
) -> bool {
    let clean = host_id.trim();
    if clean.is_empty() {
        return false;
    }
    blackholes.retain(|_, entry| now < entry.until);
    if let Some(entry) = blackholes.get(clean)
        && entry.silent_upgrade_only
        && now.saturating_duration_since(entry.marked_at) >= min_age
    {
        blackholes.remove(clean);
        strikes.remove(clean);
        return true;
    }
    false
}

fn clear_direct_p2p_blackhole_if_older_than(
    host_id: &str,
    min_age: std::time::Duration,
    now: std::time::Instant,
) -> bool {
    let (Ok(mut strikes), Ok(mut blackholes)) = (
        silent_upgrade_frame_strikes_map().lock(),
        blackholed_direct_hosts_map().lock(),
    ) else {
        return false;
    };
    clear_direct_p2p_blackhole_if_older_than_in(&mut blackholes, &mut strikes, host_id, min_age, now)
}

fn mark_direct_p2p_media_blackholed_for_locality_in(
    blackholes: &mut std::collections::HashMap<String, DirectP2pBlackholeEntry>,
    host_id: &str,
    is_lan: bool,
    now: std::time::Instant,
) {
    let clean = host_id.trim();
    if clean.is_empty() {
        return;
    }
    let cooldown = if is_lan {
        DIRECT_P2P_LAN_MEDIA_BLACKHOLE_COOLDOWN
    } else {
        DIRECT_P2P_MEDIA_BLACKHOLE_COOLDOWN
    };
    blackholes.insert(
        clean.to_owned(),
        DirectP2pBlackholeEntry {
            marked_at: now,
            until: now + cooldown,
            silent_upgrade_only: false,
            is_lan,
        },
    );
}

fn mark_direct_p2p_media_blackholed_for_locality(host_id: &str, is_lan: bool) {
    let now = std::time::Instant::now();
    if let Ok(mut g) = blackholed_direct_hosts_map().lock() {
        mark_direct_p2p_media_blackholed_for_locality_in(&mut g, host_id, is_lan, now);
    }
}

#[cfg(test)]
fn mark_direct_p2p_media_blackholed(host_id: &str) {
    mark_direct_p2p_media_blackholed_for_locality(host_id, false);
}

fn clear_lan_direct_p2p_media_blackholed_in(
    blackholes: &mut std::collections::HashMap<String, DirectP2pBlackholeEntry>,
    strikes: &mut std::collections::HashMap<String, SilentUpgradeFrameStrike>,
    host_id: &str,
    now: std::time::Instant,
) -> bool {
    let clean = host_id.trim();
    if clean.is_empty() {
        return false;
    }
    blackholes.retain(|_, entry| now < entry.until);
    if blackholes.get(clean).is_some_and(|entry| entry.is_lan) {
        blackholes.remove(clean);
        strikes.remove(clean);
        return true;
    }
    false
}

fn clear_lan_direct_p2p_media_blackholed(host_id: &str) -> bool {
    let now = std::time::Instant::now();
    let (Ok(mut strikes), Ok(mut blackholes)) = (
        silent_upgrade_frame_strikes_map().lock(),
        blackholed_direct_hosts_map().lock(),
    ) else {
        return false;
    };
    clear_lan_direct_p2p_media_blackholed_in(&mut blackholes, &mut strikes, host_id, now)
}

fn clear_direct_p2p_media_blackholed(host_id: &str) {
    let clean = host_id.trim();
    if clean.is_empty() {
        return;
    }
    if let Ok(mut g) = blackholed_direct_hosts_map().lock() {
        g.remove(clean);
    }
    clear_silent_upgrade_frame_strikes(clean);
}

fn is_direct_p2p_media_blackholed(host_id: &str) -> bool {
    let clean = host_id.trim();
    if clean.is_empty() {
        return false;
    }
    let now = std::time::Instant::now();
    if let Ok(mut g) = blackholed_direct_hosts_map().lock() {
        g.retain(|_, entry| now < entry.until);
        return g.get(clean).is_some_and(|entry| now < entry.until);
    }
    false
}

/// S03: Normal `smart_connect` must ignore `silent_upgrade_only` blackhole entries (which only
/// suppress background silent-upgrade probes, NOT user/auto connects!), and clear stale entries
/// whenever `NetworkEnvManager` epoch changed.
fn is_direct_p2p_media_blackholed_for_smart_connect(host_id: &str) -> bool {
    let clean = host_id.trim();
    if clean.is_empty() {
        return false;
    }
    let now = std::time::Instant::now();
    if let Ok(mut g) = blackholed_direct_hosts_map().lock() {
        g.retain(|_, entry| now < entry.until);
        return g
            .get(clean)
            .is_some_and(|entry| now < entry.until && !entry.silent_upgrade_only);
    }
    false
}

fn should_skip_silent_upgrade_for_blackhole(host_id: &str, did_nic_change: bool) -> bool {
    if did_nic_change {
        clear_direct_p2p_media_blackholed(host_id);
    }
    is_direct_p2p_media_blackholed(host_id)
}

fn silent_upgrade_initial_frame_timeout(is_lan: bool) -> std::time::Duration {
    if is_lan {
        std::time::Duration::from_millis(1200)
    } else {
        std::time::Duration::from_millis(2200)
    }
}

fn collect_silent_upgrade_bookmark_addrs(
    bm: &kuku_remote::vault::SavedHostBookmark,
) -> (Vec<String>, Vec<String>) {
    kuku_remote_backend::session_orchestrator::collect_silent_upgrade_bookmark_addrs(bm)
}

fn recovered_direct_p2p_view_if_superseded(
    state: &RemoteAppState,
    host_id: &str,
    prev_client_ptr: Option<usize>,
) -> Option<ConnectedHostView> {
    let map = state.clients.lock().ok()?;
    let cur = map.get(host_id)?;
    let cur_ptr = Arc::as_ptr(cur) as usize;
    if Some(cur_ptr) != prev_client_ptr
        && cur.is_connected()
        && cur.active_transport_kind() == TransportPathKind::DirectP2p
    {
        Some(build_connected_host_view(
            cur,
            cur.active_addr(),
            true,
            cur.active_transport_kind(),
            cur.cached_policy(),
        ))
    } else {
        None
    }
}

fn install_connected_client_unless_recovered_direct_p2p(
    state: &RemoteAppState,
    app: &AppHandle,
    client: &Arc<KrpRemoteClient>,
    prev_client_ptr: Option<usize>,
) -> Option<ConnectedHostView> {
    if let Some(live_view) =
        recovered_direct_p2p_view_if_superseded(state, &client.host_id, prev_client_ptr)
    {
        client.disconnect();
        return Some(live_view);
    }
    state.clear_handoff_grace(&client.host_id);
    let mut replaced_prev: Option<Arc<KrpRemoteClient>> = None;
    if let Ok(mut map) = state.clients.lock() {
        if let Some(cur) = map.get(&client.host_id) {
            let cur_ptr = Arc::as_ptr(cur) as usize;
            if Some(cur_ptr) != prev_client_ptr
                && cur.is_connected()
                && cur.active_transport_kind() == TransportPathKind::DirectP2p
            {
                let view = build_connected_host_view(
                    cur,
                    cur.active_addr(),
                    true,
                    cur.active_transport_kind(),
                    cur.cached_policy(),
                );
                drop(map);
                client.disconnect();
                return Some(view);
            }
        }
        if let Some(prev) = map.insert(client.host_id.clone(), Arc::clone(client))
            && !Arc::ptr_eq(&prev, client)
        {
            replaced_prev = Some(prev);
        }
    }
    if let Some(prev) = replaced_prev {
        prev.disconnect();
    }
    spawn_client_control_event_forwarder(app, client);
    spawn_port_mapping_reconcile_and_disconnect_watch(app, client);
    emit_hosts_transport_updated(app, client, None);
    None
}

async fn reconnect_host_via_relay_inner(
    host_id: String,
    security_pin: Option<String>,
    allow_official_relay_fallback: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    let clean_hid = host_id.trim().to_owned();
    if clean_hid.is_empty() {
        return Err("host_id cannot be empty".into());
    }
    if clean_hid == state.device_id {
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &clean_hid)?;
    let conn_lock = state.connect_lock_for(&clean_hid);
    let _conn_guard = conn_lock.lock().await;

    ensure_active_cloud_lease_synced(&state);
    let lease_opt = state.lookup_authorized_session_lease(&clean_hid);
    let mut pin_opt = security_pin
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| lease_opt.as_ref().and_then(|l| state.unseal_lease_pin(l)))
        .or_else(|| {
            state.bookmarks.read().ok().and_then(|bms| {
                bms.iter()
                    .find(|b| b.host_id == clean_hid)
                    .and_then(|b| b.security_pin.clone())
            })
        });

    let saved_sh_nodes = state
        .self_hosted_relays
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let has_private_sh =
        resolve_preferred_self_hosted_relay(&state, None).is_some() || !saved_sh_nodes.is_empty();

    // Strict Direct-P2P Cost Protection Policy:
    // Whenever Direct P2P (physical NIC or virtual NIC) is active AND has actually delivered a
    // decodable video frame, manually switching to paid Official Relay is strictly forbidden
    // (only user-owned Private Self-Hosted Relay is allowed). However, when `DirectP2p` connected
    // control Ping yet delivered `0` decodable video frames (`!has_decodable_initial_frame()`,
    // e.g. MTU/TUN media blackhole), automatic/user failover to Official/Contributed/Self-Hosted
    // Relay MUST proceed!
    let mut is_healthy_direct_p2p = false;
    let mut is_zero_frame_direct_blackhole = false;
    let mut is_zero_frame_direct_lan = false;
    if let Ok(map) = state.clients.lock()
        && let Some(existing) = map.get(&clean_hid)
        && existing.is_connected()
        && existing.active_transport_kind() == TransportPathKind::DirectP2p
    {
        if existing.frames.has_decodable_initial_frame()
            || existing.frames.ever_received_decodable_frame()
        {
            is_healthy_direct_p2p = true;
            if !has_private_sh {
                if let Some(ref mut p) = pin_opt {
                    kuku_remote::zeroize_string(p);
                }
                return Err("当前已建立 P2P 高速直连通道，系统禁止手动切换至官方中继".into());
            }
        } else {
            is_zero_frame_direct_blackhole = true;
            is_zero_frame_direct_lan = existing
                .direct_network()
                .map_or_else(|| existing.is_lan_direct(), kuku_remote::DirectNetwork::is_lan);
            // S01: A demonstrably healthy LAN TCP control plane (`0 < rtt < 25ms`, recent Pong)
            // is a capture/keyframe stall rather than a transport blackhole — never blacklist it.
            let healthy_lan_ctrl = is_zero_frame_direct_lan
                && existing.live_rtt_ms() > 0
                && existing.live_rtt_ms() < 25
                && existing.last_pong_age_ms().is_none_or(|age| age < 3_000);
            if healthy_lan_ctrl {
                is_zero_frame_direct_blackhole = false;
            }
        }
    }
    if is_zero_frame_direct_blackhole {
        mark_direct_p2p_media_blackholed_for_locality(&clean_hid, is_zero_frame_direct_lan);
    }
    let prev_client_ptr: Option<usize> = state
        .clients
        .lock()
        .ok()
        .and_then(|m| m.get(&clean_hid).map(|c| Arc::as_ptr(c) as usize));

    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    let peer_code = kuku_proto::derive_peer_code(&clean_hid);
    let mut last_sh_name: Option<String> = None;
    let mut last_sh_err: Option<String> = None;

    // 1. Try Unified Self-Hosted Relay first (preferred self-hosted relay -> saved nodes).
    let prefs = kuku_remote_backend::ops::get_ui_preferences(&state);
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

    for (sh_name, ws_url, access_tok) in sh_candidates {
        match connect_self_hosted_room_relay_only(
            &ws_url,
            &peer_code,
            access_tok.as_deref(),
            &local_client_name,
            current_os_label(),
            pin_opt.clone(),
        )
        .await
        {
            Ok(client) => {
                if client.host_id != clean_hid {
                    client.disconnect();
                    last_sh_name = Some(sh_name);
                    last_sh_err = Some(format!(
                        "self-hosted relay host mismatch: expected '{clean_hid}', got '{}'",
                        client.host_id
                    ));
                    continue;
                }
                if let Err(err) = kuku_remote_backend::ops::ensure_not_circular_control_target(
                    &state,
                    &client.host_id,
                ) {
                    client.disconnect();
                    if let Some(ref mut p) = pin_opt {
                        kuku_remote::zeroize_string(p);
                    }
                    return Err(err);
                }
                let existing_for_clone = state
                    .clients
                    .lock()
                    .ok()
                    .and_then(|m| m.get(&client.host_id).cloned())
                    .filter(|c| c.is_connected());
                if let Some(ref prev_cli) = existing_for_clone {
                    client.clone_stream_state_from(prev_cli).await;
                }
                if let Some(live_view) = recovered_direct_p2p_view_if_superseded(
                    &state,
                    &clean_hid,
                    prev_client_ptr,
                ) {
                    client.disconnect();
                    if let Some(ref mut p) = pin_opt {
                        kuku_remote::zeroize_string(p);
                    }
                    return Ok(live_view);
                }
                let view = build_connected_host_view(
                    &client,
                    client.active_addr(),
                    client.is_connected(),
                    TransportPathKind::SelfHostedRelay,
                    client.cached_policy(),
                );
                state.record_authorized_session_lease(
                    &client,
                    None,
                    lease_opt.as_ref().and_then(|l| l.mesh_node.clone()),
                    Some(peer_code),
                    pin_opt.as_deref(),
                );
                if let Some(ref mut p) = pin_opt {
                    kuku_remote::zeroize_string(p);
                }
                record_initial_relay_fallback_backoff(
                    &state,
                    &client.host_id,
                    kuku_remote::cloud::has_recent_direct_p2p_hint(&client.host_id),
                );
                if let Some(live_view) = install_connected_client_unless_recovered_direct_p2p(
                    &state,
                    &app,
                    &client,
                    prev_client_ptr,
                ) {
                    return Ok(live_view);
                }
                return Ok(view);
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
        if let Some(ref mut p) = pin_opt {
            kuku_remote::zeroize_string(p);
        }
        return Err(last_sh_err.unwrap_or_else(|| {
            "系统优先使用 P2P 直连通道，不支持手动强制切换至官方中继".into()
        }));
    }

    // 2. Official / Community-Contributed Cloud Relay failover when no private Self-Hosted Relay
    //    connected and the session is not blocked by healthy Direct-P2P Cost Protection.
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
    #[cfg(not(feature = "cloud"))]
    let _ = (&url_opt, &token_opt, &uid_opt, &allow_official_relay_fallback, has_private_sh, &last_sh_name);
    #[cfg(feature = "cloud")]
    if let (Some(url), Some(tok)) = (
        url_opt.filter(|s| !s.trim().is_empty()),
        token_opt.filter(|s| !s.trim().is_empty()),
    ) {
        if has_private_sh && !allow_official_relay_fallback.unwrap_or(false) {
            if let Some(ref mut p) = pin_opt {
                kuku_remote::zeroize_string(p);
            }
            let sh_label = last_sh_name
                .unwrap_or_else(|| "Self-Hosted Relay".to_owned())
                .replace('|', "/");
            let sh_detail = last_sh_err.unwrap_or_else(|| "自建中继节点不可达".to_owned());
            return Err(format!(
                "{SELF_HOSTED_FALLBACK_CONSENT_PREFIX}|{sh_label}|{sh_detail}"
            ));
        }
        let cloud = CloudClient::new(&url);
        let mut rtts = kuku_remote::cloud::peek_or_warm_official_relay_rtts(&cloud, &tok);
        if rtts.is_empty() {
            rtts = tokio::time::timeout(
                std::time::Duration::from_millis(450),
                kuku_remote::cloud::probe_official_relay_rtts(&cloud, &tok),
            )
            .await
            .unwrap_or_default();
        }
        let mut exclude_ids: Vec<String> = Vec::new();
        let mut next_standby_hint: Option<String> = None;
        let mut last_relay_err = String::new();
        let mut tried_official_node = false;
        let mut max_attempts: usize = 2;
        let mut attempt: usize = 0;
        while attempt < max_attempts {
            let ticket = match cloud
                .open_relay_session_smart_with_controller(
                    &tok,
                    Some(&state.device_id),
                    Some(&local_client_name),
                    Some(current_os_label()),
                    &clean_hid,
                    next_standby_hint.as_deref(),
                    &rtts,
                    &exclude_ids,
                )
                .await
            {
                Ok(t) => t,
                Err(err) => {
                    last_relay_err = err;
                    break;
                }
            };
            let is_community_node = ticket
                .relay_node_id
                .as_deref()
                .is_some_and(|id| id.starts_with("usrnode-"));
            if !is_community_node {
                tried_official_node = true;
            }
            if !ticket.standby_candidates.is_empty() {
                max_attempts = 3;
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
                kuku_remote::cloud::cache_standby_official_relay_candidates(
                    cloud.base_url(),
                    ticket.standby_candidates.clone(),
                );
            } else {
                next_standby_hint = None;
            }
            let cloud_is_local = cloud.base_url().contains("127.0.0.1")
                || cloud.base_url().contains("localhost")
                || cloud.base_url().contains("[::1]");
            let ctrl_ws_url = ticket.controller_ws_url();
            if !cloud_is_local {
                if kuku_remote::cloud::is_ssrf_internal_ws_target(&ctrl_ws_url, false) {
                    last_relay_err = "blocked unsafe non-global relay target".to_owned();
                    if let Some(failed_id) = ticket.relay_node_id {
                        exclude_ids.push(failed_id);
                        attempt += 1;
                        continue;
                    }
                    break;
                }
                kuku_remote::ws::mark_public_wan_relay_target(&ctrl_ws_url);
            }
            let ctrl_meter =
                kuku_remote::ws::get_or_create_relay_byte_meter(&ticket.session_id, "controller");
            let mut meter_guard = kuku_remote::cloud::RelayMeterDropGuard::new(
                ticket.session_id.clone(),
                "controller",
            );
            let e2ee_wait_override = Some(std::time::Duration::from_millis(if attempt == 0 {
                4_500
            } else {
                6_000
            }));
            match kuku_remote::cloud::connect_via_relay_with_account_and_e2ee_wait(
                &ctrl_ws_url,
                TransportPathKind::OfficialRelay,
                &local_client_name,
                current_os_label(),
                pin_opt.clone(),
                Some(tok.clone()),
                uid_opt.clone(),
                e2ee_wait_override,
            )
            .await
            {
                Ok(client) => {
                    if client.host_id != clean_hid {
                        client.disconnect();
                        if let Some(ref mut p) = pin_opt {
                            kuku_remote::zeroize_string(p);
                        }
                        return Err(format!(
                            "relay host mismatch: expected '{clean_hid}', got '{}'",
                            client.host_id
                        ));
                    }
                    if let Err(err) = kuku_remote_backend::ops::ensure_not_circular_control_target(
                        &state,
                        &client.host_id,
                    ) {
                        client.disconnect();
                        if let Some(ref mut p) = pin_opt {
                            kuku_remote::zeroize_string(p);
                        }
                        return Err(err);
                    }
                    let existing_for_clone = state
                        .clients
                        .lock()
                        .ok()
                        .and_then(|m| m.get(&client.host_id).cloned())
                        .filter(|c| c.is_connected());
                    if let Some(ref prev_cli) = existing_for_clone {
                        client.clone_stream_state_from(prev_cli).await;
                    }
                    if let Some(live_view) = recovered_direct_p2p_view_if_superseded(
                        &state,
                        &clean_hid,
                        prev_client_ptr,
                    ) {
                        client.disconnect();
                        if let Some(ref mut p) = pin_opt {
                            kuku_remote::zeroize_string(p);
                        }
                        return Ok(live_view);
                    }
                    let view = build_connected_host_view(
                        &client,
                        client.active_addr(),
                        client.is_connected(),
                        client.active_transport_kind(),
                        ticket.policy,
                    );
                    state.record_authorized_session_lease(
                        &client,
                        None,
                        lease_opt.as_ref().and_then(|l| l.mesh_node.clone()),
                        lease_opt
                            .as_ref()
                            .and_then(|l| l.peer_code.clone())
                            .or(Some(peer_code)),
                        pin_opt.as_deref(),
                    );
                    if let Some(ref mut p) = pin_opt {
                        kuku_remote::zeroize_string(p);
                    }
                    record_initial_relay_fallback_backoff(
                        &state,
                        &client.host_id,
                        kuku_remote::cloud::has_recent_direct_p2p_hint(&client.host_id),
                    );
                    if let Some(live_view) = install_connected_client_unless_recovered_direct_p2p(
                        &state,
                        &app,
                        &client,
                        prev_client_ptr,
                    ) {
                        return Ok(live_view);
                    }
                    meter_guard.defuse();
                    kuku_remote::cloud::spawn_controller_relay_receipt_reporter(
                        cloud.clone(),
                        tok.clone(),
                        ticket.session_id.clone(),
                        ctrl_meter,
                    );
                    return Ok(view);
                }
                Err(err) => {
                    drop(meter_guard);
                    if kuku_remote::cloud::is_terminal_host_auth_error(&err) {
                        if let Some(ref mut p) = pin_opt {
                            kuku_remote::zeroize_string(p);
                        }
                        return Err(err);
                    }
                    last_relay_err = err;
                    if let Some(failed_id) = ticket.relay_node_id {
                        exclude_ids.push(failed_id);
                    } else {
                        break;
                    }
                }
            }
            attempt += 1;
        }
        if let Some(ref mut p) = pin_opt {
            kuku_remote::zeroize_string(p);
        }
        return Err(if !last_relay_err.is_empty() {
            last_relay_err
        } else {
            last_sh_err.unwrap_or_else(|| "切换至中继连接失败".into())
        });
    }

    if let Some(ref mut p) = pin_opt {
        kuku_remote::zeroize_string(p);
    }
    Err(last_sh_err.unwrap_or_else(|| {
        "当前未登录酷酷云且未配置自建中继节点，无法切换至安全中继".into()
    }))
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
            let is_unattached_sdwan_10_126 = v4.octets()[0] == 10
                && v4.octets()[1] == 126
                && kuku_remote::discovery::find_local_physical_lan_bind_v4(v4).is_none();
            v4.is_loopback()
                || (kuku_remote::ws::is_private_lan_ip(&std::net::IpAddr::V4(v4))
                    && !kuku_remote::discovery::is_cgnat_or_sdwan_ipv4(v4)
                    && !kuku_remote::is_overlay_ip(std::net::IpAddr::V4(v4))
                    && !is_unattached_sdwan_10_126)
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || ((v6.is_unicast_link_local() || v6.is_unique_local())
                    && !kuku_remote::is_overlay_ip(std::net::IpAddr::V6(v6)))
        }
    }
}

// Moved NIC hash helpers re-exported from `kuku_remote_backend::ops`.

const MAX_TIER1_LAN_FALLBACK_AFTER_PROBE: usize = 2;
const MAX_TIER2_OTHER_FALLBACK: usize = 2;

fn is_non_tcp_direct_scheme(addr: &str) -> bool {
    let lower = addr.to_ascii_lowercase();
    lower.starts_with("udp://") || lower.starts_with("ws://") || lower.starts_with("wss://")
}

fn finalize_direct_dial_order(
    mut dial_order: Vec<String>,
    tier1_lan: Vec<String>,
    tier2_other: Vec<String>,
    auto_fast_fallback: bool,
    ran_tcp_probe: bool,
    has_unprobed_non_tcp: bool,
) -> Vec<String> {
    if ran_tcp_probe && !dial_order.is_empty() {
        // At least one candidate passed the TCP pre-probe: keep up to 2 extra LAN fallbacks
        // (guards against transient ARP misses), and never blindly append TCP-failed `tier2_other`
        // candidates (stale ISP IPv6 / old WAN addresses).
        let mut added_lan = 0usize;
        for c in tier1_lan {
            if added_lan >= MAX_TIER1_LAN_FALLBACK_AFTER_PROBE {
                break;
            }
            if !dial_order.iter().any(|d| d.eq_ignore_ascii_case(&c)) {
                dial_order.push(c);
                added_lan += 1;
            }
        }
        if !auto_fast_fallback && has_unprobed_non_tcp {
            let mut added_t2 = 0usize;
            for c in tier2_other {
                if added_t2 >= MAX_TIER2_OTHER_FALLBACK {
                    break;
                }
                if is_non_tcp_direct_scheme(&c)
                    && !dial_order.iter().any(|d| d.eq_ignore_ascii_case(&c))
                {
                    dial_order.push(c);
                    added_t2 += 1;
                }
            }
        }
    } else if ran_tcp_probe && dial_order.is_empty() && has_unprobed_non_tcp {
        for c in tier1_lan {
            if is_non_tcp_direct_scheme(&c)
                && !dial_order.iter().any(|d| d.eq_ignore_ascii_case(&c))
            {
                dial_order.push(c);
            }
        }
        if !auto_fast_fallback {
            let mut added_t2 = 0usize;
            for c in tier2_other {
                if added_t2 >= MAX_TIER2_OTHER_FALLBACK {
                    break;
                }
                if is_non_tcp_direct_scheme(&c)
                    && !dial_order.iter().any(|d| d.eq_ignore_ascii_case(&c))
                {
                    dial_order.push(c);
                    added_t2 += 1;
                }
            }
        }
    } else {
        for c in tier1_lan {
            if !dial_order.iter().any(|d| d.eq_ignore_ascii_case(&c)) {
                dial_order.push(c);
            }
        }
        if !auto_fast_fallback {
            let mut added_t2 = 0usize;
            for c in tier2_other {
                if added_t2 >= MAX_TIER2_OTHER_FALLBACK {
                    break;
                }
                if !dial_order.iter().any(|d| d.eq_ignore_ascii_case(&c)) {
                    dial_order.push(c);
                    added_t2 += 1;
                }
            }
        }
    }
    dial_order
}

/// Exponential backoff schedule (`8s -> 20s -> 45s -> 120s -> 300s` cap) applied after each failed
/// background Relay-to-DirectP2P upgrade probe when local NICs have not changed.
pub(crate) fn silent_upgrade_probe_backoff_duration(failures: u32) -> std::time::Duration {
    let secs = match failures {
        0 | 1 => 8,
        2 => 20,
        3 => 45,
        4 => 120,
        _ => 300,
    };
    std::time::Duration::from_secs(secs)
}

/// Locality-aware silent upgrade backoff: caps `SameLan` peers at `<= 45s` so local LAN recovery
/// after Wi-Fi/TUN wake jitter does not stall for 5 minutes.
pub(crate) fn silent_upgrade_probe_backoff_duration_for_locality(
    failures: u32,
    same_lan: bool,
) -> std::time::Duration {
    let base = silent_upgrade_probe_backoff_duration(failures);
    if same_lan {
        base.min(std::time::Duration::from_secs(45))
    } else {
        base
    }
}

/// Throttled backoff (`30s -> 60s -> 120s` cap) for nudging `rebind_udp_fast_path()` when `KRP-UDP`
/// is blocked by a firewall/NAT and local NICs have not changed.
pub(crate) fn udp_rebind_backoff_duration(rebind_failures: u32) -> std::time::Duration {
    let secs = match rebind_failures {
        0 | 1 => 30,
        2 => 60,
        _ => 120,
    };
    std::time::Duration::from_secs(secs)
}

fn record_initial_relay_fallback_backoff(
    state: &RemoteAppState,
    host_id: &str,
    was_recently_direct: bool,
) {
    let now = std::time::Instant::now();
    if let Ok(mut g) = state.silent_upgrade_backoff.lock() {
        let entry = g
            .entry(host_id.to_owned())
            .or_insert(crate::SilentUpgradeBackoffState {
                failures: 0,
                next_allowed_at: now,
                last_udp_rebind_at: None,
                udp_rebind_failures: 0,
            });
        entry.failures = 0;
        entry.next_allowed_at =
            now + std::time::Duration::from_millis(if was_recently_direct { 1_500 } else { 2_200 });
    }
}

fn record_silent_upgrade_failure(state: &RemoteAppState, host_id: &str) {
    record_silent_upgrade_failure_with_locality(state, host_id, false);
}

fn record_silent_upgrade_failure_with_locality(
    state: &RemoteAppState,
    host_id: &str,
    same_lan: bool,
) {
    let now = std::time::Instant::now();
    if let Ok(mut g) = state.silent_upgrade_backoff.lock() {
        let entry = g
            .entry(host_id.to_owned())
            .or_insert(crate::SilentUpgradeBackoffState {
                failures: 0,
                next_allowed_at: now,
                last_udp_rebind_at: None,
                udp_rebind_failures: 0,
            });
        entry.failures = entry.failures.saturating_add(1);
        entry.next_allowed_at =
            now + silent_upgrade_probe_backoff_duration_for_locality(entry.failures, same_lan);
    }
}

fn maybe_rebind_udp_throttled(
    state: &RemoteAppState,
    host_id: &str,
    client: &KrpRemoteClient,
    did_nic_change: bool,
) {
    if client.is_udp_active() && !did_nic_change {
        if let Ok(mut g) = state.silent_upgrade_backoff.lock()
            && let Some(entry) = g.get_mut(host_id)
        {
            entry.udp_rebind_failures = 0;
        }
        return;
    }
    let now = std::time::Instant::now();
    let should_rebind = if let Ok(mut g) = state.silent_upgrade_backoff.lock() {
        let entry = g
            .entry(host_id.to_owned())
            .or_insert(crate::SilentUpgradeBackoffState {
                failures: 0,
                next_allowed_at: now,
                last_udp_rebind_at: None,
                udp_rebind_failures: 0,
            });
        if did_nic_change {
            entry.last_udp_rebind_at = Some(now);
            entry.udp_rebind_failures = 1;
            true
        } else {
            match entry.last_udp_rebind_at {
                None => {
                    entry.last_udp_rebind_at = Some(now);
                    entry.udp_rebind_failures = 1;
                    true
                }
                Some(prev_at) => {
                    let wait = udp_rebind_backoff_duration(entry.udp_rebind_failures);
                    if now.saturating_duration_since(prev_at) >= wait {
                        entry.last_udp_rebind_at = Some(now);
                        entry.udp_rebind_failures = entry.udp_rebind_failures.saturating_add(1);
                        true
                    } else {
                        false
                    }
                }
            }
        }
    } else {
        did_nic_change
    };

    if should_rebind {
        let _ = client.rebind_udp_fast_path();
    }
}

/// Silently attempts to promote an active Relay session (or WAN session after joining Wi-Fi LAN)
/// onto a zero-relay Direct P2P / LAN + `KRP-UDP` connection without interrupting the live stream!
/// Pre-warms the stream subscription & first IDR keyframe before swapping `state.clients` and
/// closing the paid/shared Relay WebSocket (`0ms` black screen, `0 B/s` residual relay traffic).
#[tauri::command]
pub async fn try_silent_upgrade_connection(
    host_id: String,
    security_pin: Option<String>,
    force_safe_relay: Option<bool>,
    nic_changed: Option<bool>,
    force_resume_probe: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<Option<ConnectedHostView>, String> {
    Box::pin(kuku_remote::with_auto_reconnect_connect(
        true,
        try_silent_upgrade_connection_inner(
            host_id,
            security_pin,
            force_safe_relay,
            nic_changed,
            force_resume_probe,
            state,
            app,
        ),
    ))
    .await
}

async fn try_silent_upgrade_connection_inner(
    host_id: String,
    security_pin: Option<String>,
    force_safe_relay: Option<bool>,
    nic_changed: Option<bool>,
    force_resume_probe: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<Option<ConnectedHostView>, String> {
    let clean_hid = host_id.trim();
    if force_safe_relay.unwrap_or(false)
        || state.device_route_override(clean_hid)
            == Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay)
        || kuku_remote::p2p_config::active_connection_route_mode()
            == kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay
        || kuku_remote::active_network_profile().force_relay_only
    {
        return Ok(None);
    }
    if clean_hid.is_empty()
        || clean_hid == state.device_id
        || kuku_remote_backend::ops::ensure_not_circular_control_target(&state, clean_hid).is_err()
        || state.active_kicked_host_reason(clean_hid).is_some()
    {
        return Ok(None);
    }
    let upgrade_lock = state.connect_lock_for(&format!("silent_upgrade:{clean_hid}"));
    let Ok(_guard) = upgrade_lock.try_lock() else {
        return Ok(None);
    };

    let existing = {
        let Ok(map) = state.clients.lock() else {
            return Ok(None);
        };
        map.get(clean_hid).cloned()
    };
    let Some(existing) = existing else {
        return Ok(None);
    };
    if !existing.is_connected() {
        return Ok(None);
    }
    ensure_active_cloud_lease_synced(&state);

    let did_nic_change = nic_changed.unwrap_or(false);
    let current_kind = existing.active_transport_kind();
    let current_addr = existing.active_addr();

    // Case A: Already on DirectP2p
    if current_kind == TransportPathKind::DirectP2p {
        let on_private_lan = is_private_lan_endpoint_str(&current_addr);
        if on_private_lan {
            maybe_rebind_udp_throttled(&state, clean_hid, &existing, did_nic_change);
            return Ok(None);
        }
        // On WAN DirectP2p: if local NICs just changed (e.g. phone switched from 5G IPv6 to home Wi-Fi),
        // silently check if the host is reachable directly on local physical LAN!
        if did_nic_change {
            kuku_remote::invalidate_udp_preflight_cache();
            if let Some(lan_addr) =
                kuku_remote::discovery::probe_lan_peer_instant(clean_hid, &[], 180).await
            {
                match kuku_remote_backend::session_orchestrator::try_inband_or_prepare_silent_upgrade(
                    &existing,
                    Some(&lan_addr),
                )
                .await
                {
                    kuku_remote_backend::session_orchestrator::SilentUpgradePrecheck::UpgradedInPlace(
                        snap,
                    ) => {
                        state.record_authorized_session_lease(
                            &existing,
                            Some(snap.addr.clone()),
                            None,
                            None,
                            None,
                        );
                        state.clear_silent_upgrade_backoff(clean_hid);
                        emit_hosts_transport_updated(&app, &existing, Some(current_kind));
                        let view = build_connected_host_view(
                            &existing,
                            snap.addr,
                            existing.is_connected(),
                            TransportPathKind::DirectP2p,
                            existing.cached_policy(),
                        );
                        return Ok(Some(view));
                    }
                    kuku_remote_backend::session_orchestrator::SilentUpgradePrecheck::DeferredForLiveWorkloads => {
                        maybe_rebind_udp_throttled(&state, clean_hid, &existing, did_nic_change);
                        return Ok(None);
                    }
                    kuku_remote_backend::session_orchestrator::SilentUpgradePrecheck::ProceedWithDirectProbe => {}
                }
            }
            if existing.has_disruptive_live_workloads() {
                maybe_rebind_udp_throttled(&state, clean_hid, &existing, did_nic_change);
                return Ok(None);
            }
            let pin_opt = security_pin
                .filter(|s| !s.trim().is_empty())
                .or_else(|| {
                    state.bookmarks.read().ok().and_then(|bms| {
                        bms.iter()
                            .find(|b| b.host_id == clean_hid)
                            .and_then(|b| b.security_pin.clone())
                    })
                });
            let (token_opt, effective_uid, lease_opt, effective_client_id) = state
                .account
                .read()
                .map(|acc| {
                    let cid = if acc.signed_in
                        && acc.trust_mode == "piv_portable"
                        && !acc.device_id.trim().is_empty()
                    {
                        acc.device_id.trim().to_owned()
                    } else {
                        state.device_id.clone()
                    };
                    (
                        acc.access_token.clone(),
                        acc.lease.as_ref().map(|l| l.user_id.clone()),
                        acc.lease.clone(),
                        cid,
                    )
                })
                .unwrap_or_else(|_| (None, None, None, state.device_id.clone()));
            let local_client_name = crate::resolve_local_device_name(&state.data_dir);
            if let Some(lan_addr) =
                kuku_remote::discovery::probe_lan_peer_instant(clean_hid, &[], 180).await
                && let Ok(Ok(lan_client)) = tokio::time::timeout(
                    std::time::Duration::from_millis(650),
                    kuku_remote::cloud::with_expected_target_host_id(
                        clean_hid,
                        KrpRemoteClient::connect_probe_with_handoff(
                            &lan_addr,
                            Some(clean_hid),
                            &effective_client_id,
                            &local_client_name,
                            pin_opt.as_deref(),
                            token_opt.as_deref(),
                            effective_uid.as_deref(),
                            lease_opt.as_ref(),
                            false,
                            None,
                            2,
                        ),
                    ),
                )
                .await
            {
                if lan_client.host_id == clean_hid {
                    if kuku_remote_backend::ops::ensure_not_circular_control_target(
                        &state,
                        &lan_client.host_id,
                    )
                    .is_err()
                    {
                        lan_client.disconnect();
                        return Ok(None);
                    }
                    let require_initial_frame = existing.is_stream_subscribed()
                        || existing.frames.has_decodable_initial_frame();
                    lan_client.clone_stream_state_from(&existing).await;
                    if require_initial_frame
                        && !lan_client
                            .wait_for_initial_video_frame(std::time::Duration::from_millis(950))
                            .await
                    {
                        lan_client.disconnect();
                        maybe_rebind_udp_throttled(&state, clean_hid, &existing, did_nic_change);
                        return Ok(None);
                    }
                    let view = build_connected_host_view(
                        &lan_client,
                        lan_client.active_addr(),
                        lan_client.is_connected(),
                        TransportPathKind::DirectP2p,
                        lan_client.cached_policy(),
                    );
                    if existing.has_disruptive_live_workloads() {
                        lan_client.disconnect();
                        return Ok(None);
                    }
                    let host_conn_lock = state.connect_lock_for(clean_hid);
                    let Ok(_host_guard) = host_conn_lock.try_lock() else {
                        lan_client.disconnect();
                        return Ok(None);
                    };
                    let mut swapped = false;
                    if let Ok(mut map) = state.clients.lock()
                        && map
                            .get(clean_hid)
                            .is_some_and(|cur| Arc::ptr_eq(cur, &existing) && cur.is_connected())
                    {
                        map.insert(clean_hid.to_owned(), Arc::clone(&lan_client));
                        swapped = true;
                    }
                    if swapped {
                        state.clear_handoff_grace(clean_hid);
                        spawn_client_control_event_forwarder(&app, &lan_client);
                        state.record_authorized_session_lease(
                            &lan_client,
                            Some(lan_client.active_addr()),
                            None,
                            None,
                            None,
                        );
                        state.clear_silent_upgrade_backoff(clean_hid);
                        let prev_kind = existing.active_transport_kind();
                        existing.disconnect();
                        spawn_port_mapping_reconcile_and_disconnect_watch(&app, &lan_client);
                        emit_hosts_transport_updated(&app, &lan_client, Some(prev_kind));
                        return Ok(Some(view));
                    } else {
                        lan_client.disconnect();
                    }
                } else {
                    lan_client.disconnect();
                }
            }
        }
        maybe_rebind_udp_throttled(&state, clean_hid, &existing, did_nic_change);
        return Ok(None);
    }

    // Case B: Currently on Official Cloud Relay or Self-Hosted Relay -> silently probe LAN + WAN P2P
    // under strict per-host exponential backoff (`8s -> 20s -> 45s -> 120s -> 300s` cap) so blocked
    // NAT/firewall environments never experience 5-second HTTPS/UDP/smart_connect storms!
    let now = std::time::Instant::now();
    let force_resume_allowed =
        force_resume_probe.unwrap_or(false) && try_consume_force_resume_probe_slot(clean_hid, now);
    let mut cleared_blackhole_on_resume = false;
    if !did_nic_change && force_resume_allowed {
        cleared_blackhole_on_resume = clear_direct_p2p_blackhole_if_older_than(
            clean_hid,
            SILENT_UPGRADE_BLACKHOLE_FORCE_CLEAR_MIN_AGE,
            now,
        );
        if cleared_blackhole_on_resume {
            kuku_remote::invalidate_udp_preflight_cache();
        }
    }
    if should_skip_silent_upgrade_for_blackhole(clean_hid, did_nic_change) {
        maybe_rebind_udp_throttled(&state, clean_hid, &existing, false);
        return Ok(None);
    }
    if did_nic_change || force_resume_allowed {
        if let Ok(mut g) = state.silent_upgrade_backoff.lock() {
            let entry = g
                .entry(clean_hid.to_owned())
                .or_insert(crate::SilentUpgradeBackoffState {
                    failures: 0,
                    next_allowed_at: now,
                    last_udp_rebind_at: None,
                    udp_rebind_failures: 0,
                });
            entry.failures = 0;
            entry.next_allowed_at = now;
        }
        if did_nic_change && !cleared_blackhole_on_resume {
            kuku_remote::invalidate_udp_preflight_cache();
        }
    } else {
        let blocked_by_backoff = state
            .silent_upgrade_backoff
            .lock()
            .ok()
            .and_then(|g| g.get(clean_hid).map(|st| now < st.next_allowed_at))
            .unwrap_or(false);
        if blocked_by_backoff {
            maybe_rebind_udp_throttled(&state, clean_hid, &existing, false);
            return Ok(None);
        }
    }

    // Prefer zero-disconnect in-band `PathManager` migration whenever the host supports
    // `KRP_HELLO_FLAG_INBAND_PATH_MIGRATION` (safe even with active port forwards/PTYs/uploads!),
    // and defer legacy client replacement whenever `has_disruptive_live_workloads()` is active.
    match kuku_remote_backend::session_orchestrator::try_inband_or_prepare_silent_upgrade(
        &existing, None,
    )
    .await
    {
        kuku_remote_backend::session_orchestrator::SilentUpgradePrecheck::UpgradedInPlace(snap) => {
            state.clear_handoff_grace(clean_hid);
            state.record_authorized_session_lease(
                &existing,
                Some(snap.addr.clone()),
                None,
                None,
                None,
            );
            state.clear_silent_upgrade_backoff(clean_hid);
            clear_direct_p2p_media_blackholed(clean_hid);
            emit_hosts_transport_updated(&app, &existing, Some(current_kind));
            let view = build_connected_host_view(
                &existing,
                snap.addr,
                existing.is_connected(),
                TransportPathKind::DirectP2p,
                existing.cached_policy(),
            );
            return Ok(Some(view));
        }
        kuku_remote_backend::session_orchestrator::SilentUpgradePrecheck::DeferredForLiveWorkloads => {
            // S06: Record backoff on deferred silent-upgrade probes so live workloads do not
            // spin in a 5-second zero-backoff probe storm.
            record_silent_upgrade_failure(&state, clean_hid);
            return Ok(None);
        }
        kuku_remote_backend::session_orchestrator::SilentUpgradePrecheck::ProceedWithDirectProbe => {}
    }

    let pin_opt = security_pin
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            state
                .bookmarks
                .read()
                .ok()
                .and_then(|bms| {
                    bms.iter()
                        .find(|b| b.host_id == clean_hid)
                        .and_then(|b| b.security_pin.clone())
                })
        });

    let (url_opt, token_opt, self_uid_opt) = state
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
    let active_sh = resolve_preferred_self_hosted_relay(&state, None);
    let effective_uid = self_uid_opt;
    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    #[cfg(feature = "cloud")]
    let cloud_client = url_opt.as_deref().map(CloudClient::new);

    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut fresh_node_opt: Option<MeshNodeSummary> = None;
    #[cfg(feature = "cloud")]
    if let (Some(cc), Some(tok)) = (
        cloud_client.as_ref(),
        token_opt.as_deref().filter(|s| !s.trim().is_empty()),
    )
        && let Ok(Ok(nodes)) =
            tokio::time::timeout(std::time::Duration::from_millis(1800), cc.list_nodes(tok)).await
        {
            fresh_node_opt = nodes.into_iter().find(|n| n.device_id == clean_hid);
        }
    #[cfg(not(feature = "cloud"))]
    let _ = (&url_opt, &token_opt);

    if fresh_node_opt.is_none() {
        fresh_node_opt = kuku_remote_backend::ops::live_cloud_mesh_nodes_snapshot(&state)
            .and_then(|nodes| nodes.into_iter().find(|n| n.device_id == clean_hid));
    }

    let probe_node = fresh_node_opt.unwrap_or_else(|| {
        let (fallback_lan_addrs, fallback_wan_addrs) = state
            .bookmarks
            .read()
            .ok()
            .and_then(|bms| {
                bms.iter()
                    .find(|b| b.host_id == clean_hid)
                    .map(collect_silent_upgrade_bookmark_addrs)
            })
            .unwrap_or_default();
        MeshNodeSummary {
            device_id: clean_hid.to_owned(),
            user_id: effective_uid.clone().unwrap_or_default(),
            display_name: existing.current_host_name(),
            os_platform: existing.host_platform.clone(),
            node_kind: RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: existing.host_identity_pubkey_hex.clone(),
            online: true,
            krp_port: kuku_proto::DEFAULT_KRP_PORT,
            lan_addrs: fallback_lan_addrs,
            wan_addrs: fallback_wan_addrs,
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: pin_opt.is_some(),
            targets: existing.cached_targets(),
            last_seen_ms: 0,
            ext: kuku_proto::KrpExtBag::new(),
        }
    });

    let existing_active_addr = existing.active_addr();
    let existing_active_kind = existing.active_transport_kind();
    let same_lan_peer = kuku_remote::is_endpoint_on_local_lan(
        &existing_active_addr,
        existing.active_via_relay(),
    ) || probe_node
        .lan_addrs
        .iter()
        .any(|a| kuku_remote::is_endpoint_on_local_lan(a, false));

    let active_sh_id = (existing_active_kind == TransportPathKind::SelfHostedRelay)
        .then(|| {
            let relays = state
                .self_hosted_relays
                .read()
                .map(|g| g.clone())
                .unwrap_or_default();
            kuku_remote::cloud::match_self_hosted_relay_id_by_addr(
                &relays,
                active_sh.as_ref(),
                &existing_active_addr,
            )
        })
        .flatten();
    let sh_for_punch = resolve_preferred_self_hosted_relay(&state, active_sh_id.as_deref())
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
        token_opt.as_deref(),
        effective_uid.as_deref(),
        &state.device_id,
        &local_client_name,
        current_os_label(),
        &probe_node,
        pin_opt,
        sh_for_punch.as_ref(),
    )
    .await;
    #[cfg(not(feature = "cloud"))]
    let direct_probe_res = probe_direct_p2p_local(
        effective_uid.as_deref(),
        &state.device_id,
        &local_client_name,
        current_os_label(),
        &probe_node,
        pin_opt,
        sh_for_punch.as_ref(),
    )
    .await;
    let direct_client = match direct_probe_res {
        Ok(client) => client,
        Err(err) => {
            if same_lan_peer {
                let safe_err = kuku_remote::cloud::format_probe_error_sample(clean_hid, &err);
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "net.p2p",
                    &format!(
                        "silent_upgrade failed for same_lan peer target={clean_hid} err={safe_err}"
                    ),
                );
            }
            record_silent_upgrade_failure_with_locality(&state, clean_hid, same_lan_peer);
            maybe_rebind_udp_throttled(&state, clean_hid, &existing, did_nic_change);
            return Ok(None);
        }
    };

    if direct_client.host_id != clean_hid
        || kuku_remote_backend::ops::ensure_not_circular_control_target(
            &state,
            &direct_client.host_id,
        )
        .is_err()
        || is_direct_p2p_media_blackholed(clean_hid)
    {
        direct_client.disconnect();
        record_silent_upgrade_failure_with_locality(&state, clean_hid, same_lan_peer);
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
    let prev_is_relay = !matches!(existing_active_kind, TransportPathKind::DirectP2p);
    if prev_is_relay
        && !kuku_remote::cloud::should_accept_silent_p2p_upgrade(
            existing_active_kind,
            relay_rtt,
            direct_rtt,
        )
    {
        // Cold `handshake_rtt_ms` immediately after `smart_connect` includes E2EE/Hello/Welcome
        // + NAT punch wakeup. Measure one steady-state WS Ping/Pong RTT before rejecting P2P.
        direct_rtt = direct_client
            .probe_steady_rtt_ms(std::time::Duration::from_millis(400))
            .await;
    }
    if !kuku_remote::cloud::should_accept_silent_p2p_upgrade(
        existing_active_kind,
        relay_rtt,
        direct_rtt,
    ) {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "net.p2p",
            &format!(
                "silent_upgrade rejected due to degraded P2P RTT target={clean_hid} prev_kind={:?} relay_rtt={:?}ms direct_rtt={:?}ms",
                existing_active_kind, relay_rtt, direct_rtt
            ),
        );
        direct_client.disconnect();
        record_silent_upgrade_failure_with_locality(&state, clean_hid, same_lan_peer);
        return Ok(None);
    }

    let require_initial_frame =
        existing.is_stream_subscribed() || existing.frames.has_decodable_initial_frame();
    let direct_is_lan = direct_client
        .direct_network()
        .is_some_and(kuku_remote::DirectNetwork::is_lan);
    let initial_frame_timeout = silent_upgrade_initial_frame_timeout(direct_is_lan);
    // Pre-subscribe stream & verify a real decodable initial IDR/video frame arrives BEFORE cutting
    // over so media-blackholed Direct-P2P paths never kill a working Relay stream!
    direct_client.clone_stream_state_from(&existing).await;
    if require_initial_frame
        && !direct_client
            .wait_for_initial_video_frame(initial_frame_timeout)
            .await
    {
        let blackholed =
            record_silent_upgrade_initial_frame_timeout_for_locality(clean_hid, direct_is_lan);
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "net.p2p",
            &format!(
                "silent_upgrade initial video frame timed out target={clean_hid} timeout={}ms blackholed={blackholed}",
                initial_frame_timeout.as_millis()
            ),
        );
        direct_client.disconnect();
        record_silent_upgrade_failure_with_locality(&state, clean_hid, same_lan_peer);
        return Ok(None);
    }

    let view = build_connected_host_view(
        &direct_client,
        direct_client.active_addr(),
        direct_client.is_connected(),
        TransportPathKind::DirectP2p,
        direct_client.cached_policy(),
    );

    if existing.has_disruptive_live_workloads() {
        direct_client.disconnect();
        return Ok(None);
    }
    let host_conn_lock = state.connect_lock_for(clean_hid);
    let Ok(_host_guard) = host_conn_lock.try_lock() else {
        direct_client.disconnect();
        return Ok(None);
    };
    let mut swapped = false;
    if let Ok(mut map) = state.clients.lock()
        && map
            .get(clean_hid)
            .is_some_and(|cur| Arc::ptr_eq(cur, &existing) && cur.is_connected())
        {
            map.insert(clean_hid.to_owned(), Arc::clone(&direct_client));
            swapped = true;
        }
    if swapped {
        state.clear_handoff_grace(clean_hid);
        spawn_client_control_event_forwarder(&app, &direct_client);
        state.record_authorized_session_lease(
            &direct_client,
            Some(direct_client.active_addr()),
            Some(probe_node),
            None,
            None,
        );
        state.clear_silent_upgrade_backoff(clean_hid);
        clear_direct_p2p_media_blackholed(clean_hid);
        let prev_kind = existing.active_transport_kind();
        existing.disconnect();
        spawn_port_mapping_reconcile_and_disconnect_watch(&app, &direct_client);
        emit_hosts_transport_updated(&app, &direct_client, Some(prev_kind));
        Ok(Some(view))
    } else {
        direct_client.disconnect();
        Ok(None)
    }
}

fn rpc_msg_to_remote_update_dto(
    host_id: &str,
    msg: kuku_proto::KrpRpcMessage,
) -> Result<RemoteHostUpdateStatusDto, String> {
    match msg {
        kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
            current_version,
            latest_version,
            update_mode,
            stage,
            percent,
            file_size_bytes,
            changelog,
            detail,
        } => Ok(RemoteHostUpdateStatusDto {
            host_id: host_id.to_owned(),
            current_version,
            latest_version,
            update_mode,
            stage,
            percent,
            file_size_bytes,
            changelog,
            detail,
        }),
        kuku_proto::KrpRpcMessage::HostUpdatingHandoff { new_version, .. } => {
            Ok(RemoteHostUpdateStatusDto {
                host_id: host_id.to_owned(),
                current_version: String::new(),
                latest_version: Some(new_version),
                update_mode: "core_silent".to_owned(),
                stage: "handoff_ready".to_owned(),
                percent: 100,
                file_size_bytes: 0,
                changelog: None,
                detail: "Host restarting for update".to_owned(),
            })
        }
        kuku_proto::KrpRpcMessage::ActionOk { action: _, detail } => Ok(RemoteHostUpdateStatusDto {
            host_id: host_id.to_owned(),
            current_version: String::new(),
            latest_version: None,
            update_mode: "none".to_owned(),
            stage: "applied".to_owned(),
            percent: 100,
            file_size_bytes: 0,
            changelog: None,
            detail,
        }),
        kuku_proto::KrpRpcMessage::Error { code, message } => Err(format!("{code}: {message}")),
        other => Err(format!("unexpected remote OTA response: {other:?}")),
    }
}

#[tauri::command]
pub async fn check_remote_host_update(
    host_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteHostUpdateStatusDto, String> {
    Box::pin(check_remote_host_update_inner(host_id, state)).await
}

async fn check_remote_host_update_inner(
    host_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteHostUpdateStatusDto, String> {
    let clean_hid = host_id.trim();
    if clean_hid.is_empty() {
        return Err("host_id is required".into());
    }
    let client = get_client(&state, clean_hid)?;
    let msg = client.check_remote_self_update().await?;
    rpc_msg_to_remote_update_dto(clean_hid, msg)
}

#[tauri::command]
pub async fn trigger_remote_host_update(
    host_id: String,
    target_version: Option<String>,
    allow_restart: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteHostUpdateStatusDto, String> {
    Box::pin(trigger_remote_host_update_inner(
        host_id,
        target_version,
        allow_restart,
        state,
    ))
    .await
}

async fn trigger_remote_host_update_inner(
    host_id: String,
    target_version: Option<String>,
    allow_restart: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteHostUpdateStatusDto, String> {
    let clean_hid = host_id.trim();
    if clean_hid.is_empty() {
        return Err("host_id is required".into());
    }
    let client = get_client(&state, clean_hid)?;
    let msg = client
        .trigger_remote_self_update(target_version, allow_restart.unwrap_or(true))
        .await?;
    rpc_msg_to_remote_update_dto(clean_hid, msg)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn handoff_reconnect_host(
    host_id: String,
    preferred_endpoints: Vec<String>,
    handoff_token: String,
    host_name: Option<String>,
    platform: Option<String>,
    pin: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    Box::pin(handoff_reconnect_host_inner(
        host_id,
        preferred_endpoints,
        handoff_token,
        host_name,
        platform,
        pin,
        state,
        app,
    ))
    .await
}

#[allow(clippy::too_many_arguments)]
async fn handoff_reconnect_host_inner(
    host_id: String,
    preferred_endpoints: Vec<String>,
    handoff_token: String,
    host_name: Option<String>,
    platform: Option<String>,
    pin: Option<String>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    let clean_hid = host_id.trim().to_owned();
    if clean_hid.is_empty() {
        return Err("host_id is required".into());
    }
    if clean_hid == state.device_id {
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &clean_hid)?;

    let conn_lock = state.connect_lock_for(&clean_hid);
    let _conn_guard = conn_lock.lock().await;

    let existing_opt = state
        .clients
        .lock()
        .ok()
        .and_then(|m| m.get(&clean_hid).cloned());
    if let Some(ref existing) = existing_opt
        && existing.is_connected()
        && !existing.is_handoff_in_progress()
        && !state.is_host_in_handoff_grace(&clean_hid)
    {
        return Ok(build_connected_host_view(
            existing,
            existing.active_addr(),
            true,
            existing.active_transport_kind(),
            existing.cached_policy(),
        ));
    }

    let grace_opt = state.lookup_handoff_grace(&clean_hid);
    let prev_for_clone = existing_opt.or_else(|| grace_opt.as_ref().and_then(|g| g.prev_client.clone()));
    let effective_handoff_token = {
        let trimmed = handoff_token.trim();
        if !trimmed.is_empty() {
            trimmed.to_owned()
        } else {
            grace_opt
                .as_ref()
                .map(|g| g.handoff_token.trim().to_owned())
                .unwrap_or_default()
        }
    };

    ensure_active_cloud_lease_synced(&state);
    let lease_opt = state.lookup_authorized_session_lease(&clean_hid);
    let mut pin_opt = pin
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| lease_opt.as_ref().and_then(|l| state.unseal_lease_pin(l)))
        .or_else(|| {
            state.bookmarks.read().ok().and_then(|bms| {
                bms.iter()
                    .find(|b| b.host_id == clean_hid)
                    .and_then(|b| b.security_pin.clone())
            })
        });

    let (cloud_url_opt, token_opt, acc_uid_opt, account_lease_opt) = state
        .account
        .read()
        .map(|a| {
            (
                a.cloud_url.clone(),
                a.access_token.clone(),
                a.lease.as_ref().map(|l| l.user_id.clone()),
                a.lease.clone(),
            )
        })
        .unwrap_or((None, None, None, None));

    let chosen_sh = resolve_preferred_self_hosted_relay(&state, None);
    // S18: Preserve self-hosted/private-cloud scope UID even when `cloud_url_opt` is configured
    // so trusted reconnect tickets do not fall back to `None` and re-prompt for PIN!
    let effective_uid = acc_uid_opt.or_else(|| {
        chosen_sh
            .as_ref()
            .map(|sh| kuku_proto::private_node_scope_id(sh.access_token.as_deref()))
    });

    let mut direct_candidates: Vec<String> = Vec::new();
    let mut seen_eps: HashSet<String> = HashSet::new();
    let mut push_direct_ep = |raw: &str| {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("relay://")
            || trimmed.starts_with("ws://")
            || trimmed.starts_with("wss://")
        {
            return;
        }
        let formatted = format_host_port(trimmed, kuku_proto::DEFAULT_KRP_PORT);
        if seen_eps.insert(formatted.clone()) {
            direct_candidates.push(formatted);
        }
    };
    for ep in &preferred_endpoints {
        push_direct_ep(ep);
    }
    if let Some(ref grace) = grace_opt {
        for ep in &grace.preferred_endpoints {
            push_direct_ep(ep);
        }
    }
    if let Some(ref prev) = prev_for_clone {
        push_direct_ep(&prev.active_addr());
    }
    if let Some(ref lease) = lease_opt {
        if let Some(ref addr) = lease.direct_addr {
            push_direct_ep(addr);
        }
        if let Some(ref mn) = lease.mesh_node {
            for ep in mn.lan_addrs.iter().chain(mn.wan_addrs.iter()) {
                push_direct_ep(ep);
            }
        }
    }
    if let Ok(bms) = state.bookmarks.read()
        && let Some(bm) = bms.iter().find(|b| b.host_id == clean_hid)
    {
        push_direct_ep(&bm.addr);
    }

    let local_client_name = crate::resolve_local_device_name(&state.data_dir);
    let mut direct_winner: Option<Arc<KrpRemoteClient>> = None;
    let mut last_direct_err: Option<String> = None;

    if !direct_candidates.is_empty() {
        let mut set = tokio::task::JoinSet::new();
        for ep in &direct_candidates {
            let ep_c = ep.clone();
            let hid_c = clean_hid.clone();
            let self_id_c = state.device_id.clone();
            let cname_c = local_client_name.clone();
            let pin_c = pin_opt.clone();
            let tok_c = token_opt.clone();
            let uid_c = effective_uid.clone();
            let lease_c = account_lease_opt.clone();
            let htok_c = (!effective_handoff_token.is_empty()).then(|| effective_handoff_token.clone());
            set.spawn(async move {
                KrpRemoteClient::connect_probe_with_handoff(
                    &ep_c,
                    Some(&hid_c),
                    &self_id_c,
                    &cname_c,
                    pin_c.as_deref(),
                    tok_c.as_deref(),
                    uid_c.as_deref(),
                    lease_c.as_ref(),
                    false,
                    htok_c.as_deref(),
                    2,
                )
                .await
            });
        }
        while let Some(res) = set.join_next().await {
            match res {
                Ok(Ok(cli)) => {
                    if cli.host_id == clean_hid {
                        direct_winner = Some(cli);
                        set.abort_all();
                        break;
                    }
                    cli.disconnect();
                }
                Ok(Err(err)) => {
                    last_direct_err = Some(err.to_string());
                }
                Err(join_err) => {
                    last_direct_err = Some(join_err.to_string());
                }
            }
        }
    }

    let mut resolved_node_opt: Option<MeshNodeSummary> = None;
    let client = if let Some(cli) = direct_winner {
        cli
    } else {
        #[cfg(feature = "cloud")]
        let cloud_client = cloud_url_opt
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(CloudClient::new);
        #[cfg(feature = "cloud")]
        let has_cloud_or_sh = cloud_client.is_some() || chosen_sh.is_some();
        #[cfg(not(feature = "cloud"))]
        let has_cloud_or_sh = chosen_sh.is_some();
        #[cfg(not(feature = "cloud"))]
        let _ = (&cloud_url_opt, &token_opt);

        #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
        let mut fresh_node: Option<MeshNodeSummary> = None;
        #[cfg(feature = "cloud")]
        if let (Some(cc), Some(tok)) = (
            cloud_client.as_ref(),
            token_opt.as_deref().filter(|s| !s.trim().is_empty()),
        ) && let Ok(Ok(nodes)) =
            tokio::time::timeout(std::time::Duration::from_millis(2_000), cc.list_nodes(tok)).await
        {
            fresh_node = nodes.into_iter().find(|n| n.device_id == clean_hid);
        }

        if has_cloud_or_sh {
            let probe_node = fresh_node
                .or_else(|| lease_opt.as_ref().and_then(|l| l.mesh_node.clone()))
                .unwrap_or_else(|| MeshNodeSummary {
                    device_id: clean_hid.clone(),
                    user_id: effective_uid.clone().unwrap_or_default(),
                    display_name: host_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or_else(|| lease_opt.as_ref().map(|l| l.host_name.clone()))
                        .unwrap_or_else(|| clean_hid.clone()),
                    os_platform: platform
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or_else(|| lease_opt.as_ref().map(|l| l.host_platform.clone()))
                        .unwrap_or_else(|| "windows".to_owned()),
                    node_kind: RemoteNodeKind::WindowsDesktop,
                    apk_flavor: None,
                    public_key_hex: lease_opt
                        .as_ref()
                        .and_then(|l| l.host_identity_pubkey_hex.clone()),
                    online: true,
                    krp_port: kuku_proto::DEFAULT_KRP_PORT,
                    lan_addrs: direct_candidates.clone(),
                    wan_addrs: Vec::new(),
                    wol_enabled: false,
                    wol_macs: Vec::new(),
                    wol_broadcast_addrs: Vec::new(),
                    requires_pin: pin_opt.is_some(),
                    targets: prev_for_clone
                        .as_ref()
                        .map(|c| c.cached_targets())
                        .unwrap_or_default(),
                    last_seen_ms: 0,
                    ext: kuku_proto::KrpExtBag::new(),
                });
            resolved_node_opt = Some(probe_node.clone());
            #[cfg(feature = "cloud")]
            let mesh_connect_res = core_smart_connect(
                cloud_client.as_ref(),
                token_opt.as_deref(),
                effective_uid.as_deref(),
                &state.device_id,
                &local_client_name,
                current_os_label(),
                &probe_node,
                pin_opt.clone(),
                chosen_sh.as_ref(),
                None,
            )
            .await;
            #[cfg(not(feature = "cloud"))]
            let mesh_connect_res = smart_connect_local_peer(
                effective_uid.as_deref(),
                &state.device_id,
                &local_client_name,
                current_os_label(),
                &probe_node,
                pin_opt.clone(),
                chosen_sh.as_ref(),
                None,
                None,
            )
            .await;
            match mesh_connect_res
            {
                Ok((cli, _)) => cli,
                Err(mesh_err) => {
                    if let Some(ref mut p) = pin_opt {
                        kuku_remote::zeroize_string(p);
                    }
                    if mesh_err.starts_with(SELF_HOSTED_FALLBACK_CONSENT_PREFIX) {
                        return Err(mesh_err);
                    }
                    return Err(last_direct_err
                        .map(|d| format!("{d}; mesh fallback: {mesh_err}"))
                        .unwrap_or(mesh_err));
                }
            }
        } else if let Some(lan_addr) =
            kuku_remote::discovery::probe_lan_peer_instant(&clean_hid, &[], 500).await
        {
            let htok_opt =
                (!effective_handoff_token.is_empty()).then_some(effective_handoff_token.as_str());
            match KrpRemoteClient::connect_probe_with_handoff(
                &lan_addr,
                Some(&clean_hid),
                &state.device_id,
                &local_client_name,
                pin_opt.as_deref(),
                token_opt.as_deref(),
                effective_uid.as_deref(),
                account_lease_opt.as_ref(),
                false,
                htok_opt,
                2,
            )
            .await
            {
                Ok(cli) => cli,
                Err(err) => {
                    if let Some(ref mut p) = pin_opt {
                        kuku_remote::zeroize_string(p);
                    }
                    return Err(err.to_string());
                }
            }
        } else {
            if let Some(ref mut p) = pin_opt {
                kuku_remote::zeroize_string(p);
            }
            return Err(last_direct_err
                .unwrap_or_else(|| "handoff reconnect failed: host unreachable".into()));
        }
    };

    if client.host_id != clean_hid {
        client.disconnect();
        if let Some(ref mut p) = pin_opt {
            kuku_remote::zeroize_string(p);
        }
        return Err(format!(
            "handoff reconnect mismatch: expected '{clean_hid}', got '{}'",
            client.host_id
        ));
    }
    if let Err(err) =
        kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &client.host_id)
    {
        client.disconnect();
        if let Some(ref mut p) = pin_opt {
            kuku_remote::zeroize_string(p);
        }
        return Err(err);
    }

    let expected_pk = state
        .bookmarks
        .read()
        .ok()
        .and_then(|bms| {
            bms.iter()
                .find(|b| b.host_id == clean_hid)
                .and_then(|b| b.host_identity_pubkey_hex.clone())
        })
        .or_else(|| {
            lease_opt
                .as_ref()
                .and_then(|l| l.host_identity_pubkey_hex.clone())
        });
    if let Some(ref expected) = expected_pk
        && let Err(err) = client.verify_pinned_host_identity(expected)
    {
        client.disconnect();
        if let Some(ref mut p) = pin_opt {
            kuku_remote::zeroize_string(p);
        }
        return Err(err);
    }

    if let Some(ref prev) = prev_for_clone {
        client.clone_stream_state_from(prev).await;
    }

    let active_client_addr = client.active_addr();
    let direct_addr_opt = (!active_client_addr.starts_with("relay://")
        && !active_client_addr.starts_with("ws://")
        && !active_client_addr.starts_with("wss://"))
    .then_some(active_client_addr.clone());
    state.record_authorized_session_lease(
        &client,
        direct_addr_opt,
        resolved_node_opt,
        None,
        pin_opt.as_deref(),
    );
    if let Some(ref mut p) = pin_opt {
        kuku_remote::zeroize_string(p);
    }
    state.clear_silent_upgrade_backoff(&clean_hid);
    install_connected_client(&state, &app, &client);

    Ok(build_connected_host_view(
        &client,
        active_client_addr,
        client.is_connected(),
        client.active_transport_kind(),
        client.cached_policy(),
    ))
}

#[tauri::command]
pub fn request_remote_keyframe(
    host_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.request_keyframe()
}

#[tauri::command]
pub fn send_remote_video_ack(
    host_id: String,
    acked_seq: u32,
    render_delay_ms: u16,
    rx_kbps: u32,
    jitter_ms: u16,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.send_video_ack(kuku_proto::VideoFrameAck {
        acked_seq,
        flags: 0,
        render_delay_ms,
        rx_kbps_div8: (rx_kbps / 8).min(u32::from(u16::MAX)) as u16,
        jitter_ms,
    })
}

#[cfg(target_os = "windows")]
fn ensure_dom_key_liveness_hook_registered() {
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        kuku_remote::frame_ws::register_dom_key_liveness_hook(
            crate::system_key_hook::check_liveness_on_dom_key,
        );
    });
}

#[tauri::command]
pub fn get_remote_frame_ws_port(state: State<'_, RemoteAppState>) -> u16 {
    #[cfg(target_os = "windows")]
    ensure_dom_key_liveness_hook_registered();
    let existing = state
        .frame_ws_port
        .load(std::sync::atomic::Ordering::SeqCst);
    if existing != 0 {
        return existing;
    }
    let port = crate::frame_ws::spawn_frame_ws_server(
        Arc::clone(&state.clients),
        state.frame_ws_tickets.clone(),
    );
    if port != 0 {
        state
            .frame_ws_port
            .store(port, std::sync::atomic::Ordering::SeqCst);
    }
    port
}

/// Zero-copy raw `[width_le, height_le, seq_le, rgba...]` IPC delivery to WebGL/Canvas viewport.
#[tauri::command]
pub fn poll_remote_frame(
    host_id: String,
    last_seq: u32,
    state: State<'_, RemoteAppState>,
) -> tauri::ipc::Response {
    let bytes = get_client(&state, &host_id)
        .map(|c| {
            let (pkt, needs_kf) = c.frames.encode_live_packet_with_pli(last_seq);
            if needs_kf && c.is_stream_subscribed() {
                let _ = c.request_keyframe();
            }
            pkt
        })
        .unwrap_or_default();
    tauri::ipc::Response::new(bytes)
}

#[tauri::command]
pub fn send_remote_multitouch(
    host_id: String,
    slots: Vec<TouchSlotCommand>,
    normalized: bool,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.send_multitouch(&slots, normalized)
}

#[tauri::command]
pub fn send_remote_pointer(
    host_id: String,
    relative: bool,
    buttons: u8,
    x_or_dx: i32,
    y_or_dy: i32,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let effective_buttons = if relative {
        crate::pointer_lock::note_macos_relative_buttons(buttons)
    } else {
        buttons
    };
    let client = get_client(&state, &host_id)?;
    client.send_pointer_mouse(relative, effective_buttons, x_or_dx, y_or_dy)
}

#[tauri::command]
pub fn send_remote_wheel(
    host_id: String,
    line_units: bool,
    dx: f32,
    dy: f32,
    phase_flags: Option<u8>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.send_wheel_scroll_with_phase(line_units, dx, dy, phase_flags.unwrap_or(0))
}

#[tauri::command]
pub fn send_remote_trackpad_gesture(
    host_id: String,
    kind: String,
    phase: Option<String>,
    value: Option<f32>,
    aux_value: Option<f32>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let parsed_kind = kuku_proto::TrackpadGestureKind::from_str_name(&kind)
        .ok_or_else(|| format!("unsupported trackpad gesture kind '{kind}'"))?;
    let parsed_phase = phase
        .as_deref()
        .and_then(kuku_proto::TrackpadGesturePhase::from_str_name)
        .unwrap_or(kuku_proto::TrackpadGesturePhase::None);
    let client = get_client(&state, &host_id)?;
    client.send_trackpad_gesture(
        parsed_kind,
        parsed_phase,
        value.unwrap_or(0.0),
        aux_value.unwrap_or(0.0),
    )
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub fn send_remote_gamepad(
    host_id: String,
    buttons: u32,
    lx: i16,
    ly: i16,
    rx: i16,
    ry: i16,
    lt: u16,
    rt: u16,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.send_gamepad(buttons, lx, ly, rx, ry, lt, rt)
}

#[tauri::command]
pub fn get_gamepad_host_capabilities(
    refresh: Option<bool>,
) -> kuku_remote_backend::gamepad_host::GamepadHostCapabilities {
    if refresh.unwrap_or(false) {
        kuku_remote_backend::gamepad_host::refresh_host_capabilities()
    } else {
        kuku_remote_backend::gamepad_host::probe_host_capabilities()
    }
}

#[tauri::command]
pub fn poll_local_native_gamepad() -> kuku_remote_backend::gamepad_host::LocalGamepadSnapshot {
    kuku_remote_backend::gamepad_host::read_local_native_gamepad()
}

#[tauri::command]
pub fn get_gamepad_driver_install_status()
-> kuku_remote_backend::gamepad_host::GamepadDriverInstallStatus {
    kuku_remote_backend::gamepad_host::get_driver_install_status()
}

#[tauri::command]
pub fn install_local_gamepad_driver(
    state: State<'_, RemoteAppState>,
) -> kuku_remote_backend::gamepad_host::GamepadDriverInstallStatus {
    kuku_remote_backend::gamepad_host::start_local_driver_install(Some(state.ui_port()))
}

#[derive(serde::Serialize)]
pub struct RemoteGamepadDriverPromptResult {
    pub status: String,
    pub driver_ready: bool,
    pub backend: String,
    pub detail: String,
}

#[tauri::command]
pub async fn prompt_remote_gamepad_driver_install(
    host_id: String,
    controller_name: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteGamepadDriverPromptResult, String> {
    let client = get_client(&state, &host_id)?;
    let reply = client.prompt_gamepad_driver_install(controller_name).await?;
    match reply {
        kuku_proto::KrpRpcMessage::GamepadDriverInstallPromptResult {
            status,
            driver_ready,
            backend,
            detail,
        } => {
            if driver_ready {
                let _ = client.refresh_targets().await;
            }
            Ok(RemoteGamepadDriverPromptResult {
                status,
                driver_ready,
                backend,
                detail,
            })
        }
        other => Err(format!("unexpected remote gamepad driver prompt reply: {other:?}")),
    }
}

#[cfg(test)]
pub(crate) fn parse_stream_quality_preset_arg(
    preset: &str,
    max_height_px: Option<u32>,
) -> (kuku_proto::StreamQualityPreset, Option<u32>) {
    kuku_remote_backend::ops::parse_stream_quality_preset_arg(preset, max_height_px)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn set_remote_stream_quality(
    host_id: String,
    target_id: String,
    preset: String,
    max_fps: Option<u32>,
    max_height_px: Option<u32>,
    bitrate_kbps: Option<u32>,
    dynamic_fps: Option<bool>,
    yuv444: Option<bool>,
    data_saver: Option<bool>,
    preferred_codec: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(set_remote_stream_quality_inner(
        host_id,
        target_id,
        preset,
        max_fps,
        max_height_px,
        bitrate_kbps,
        dynamic_fps,
        yuv444,
        data_saver,
        preferred_codec,
        state,
    ))
    .await
}

#[allow(clippy::too_many_arguments)]
async fn set_remote_stream_quality_inner(
    host_id: String,
    target_id: String,
    preset: String,
    max_fps: Option<u32>,
    max_height_px: Option<u32>,
    bitrate_kbps: Option<u32>,
    dynamic_fps: Option<bool>,
    yuv444: Option<bool>,
    data_saver: Option<bool>,
    preferred_codec: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    kuku_remote_backend::ops::set_remote_stream_quality_with_codec(
        &host_id,
        &target_id,
        &preset,
        max_fps,
        max_height_px,
        bitrate_kbps,
        dynamic_fps,
        yuv444,
        data_saver,
        preferred_codec.as_deref(),
        &state,
    )
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn set_remote_hybrid_gfx_mode(
    host_id: String,
    target_id: String,
    stream_slot: Option<u16>,
    enable_hybrid: bool,
    request_idr: bool,
    max_patch_kbps: Option<u32>,
    allow_pure_tile_lite: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ops::HybridGfxModeStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_remote_hybrid_gfx_mode(
        &host_id,
        &target_id,
        stream_slot,
        enable_hybrid,
        request_idr,
        max_patch_kbps,
        allow_pure_tile_lite.unwrap_or(false),
        &state,
    ))
    .await
}

#[tauri::command]
pub fn get_host_hybrid_gfx_policy(state: State<'_, RemoteAppState>) -> bool {
    kuku_remote_backend::ops::get_host_hybrid_gfx_policy(&state)
}

#[tauri::command]
pub fn set_host_hybrid_gfx_policy(allow: bool, state: State<'_, RemoteAppState>) -> bool {
    kuku_remote_backend::ops::set_host_hybrid_gfx_policy(allow, &state)
}

#[tauri::command]
pub async fn list_host_video_adapters() -> Vec<kuku_remote::win_enc::HostVideoAdapterInfo> {
    tokio::task::spawn_blocking(kuku_remote_backend::ops::list_host_video_adapters)
        .await
        .unwrap_or_default()
}

#[tauri::command]
pub fn get_host_video_encoder_preference(
    state: State<'_, RemoteAppState>,
) -> kuku_remote::win_enc::HostVideoEncoderPreference {
    kuku_remote_backend::ops::get_host_video_encoder_preference(&state)
}

#[tauri::command]
pub fn set_host_video_encoder_preference(
    pref: kuku_remote::win_enc::HostVideoEncoderPreference,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::win_enc::HostVideoEncoderPreference, String> {
    kuku_remote_backend::ops::set_host_video_encoder_preference(pref, &state)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct RemoteDisplayModesView {
    pub target_id: String,
    pub current: (u32, u32),
    pub original: (u32, u32),
    pub modes: Vec<kuku_proto::DisplayResolutionOption>,
    pub current_hi_dpi: bool,
    pub supports_hi_dpi: bool,
    pub current_scale_percent: Option<u32>,
    pub recommended_scale_percent: Option<u32>,
    pub scale_options: Vec<u32>,
}

#[tauri::command]
pub async fn list_remote_display_modes(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteDisplayModesView, String> {
    let client = get_client(&state, &host_id)?;
    let snap = client.list_display_modes(&target_id).await?;
    Ok(RemoteDisplayModesView {
        target_id,
        current: snap.current,
        original: snap.original,
        modes: snap.modes,
        current_hi_dpi: snap.current_hi_dpi,
        supports_hi_dpi: snap.supports_hi_dpi,
        current_scale_percent: snap.current_scale_percent,
        recommended_scale_percent: snap.recommended_scale_percent,
        scale_options: snap.scale_options,
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn set_remote_display_resolution(
    host_id: String,
    target_id: String,
    width: u32,
    height: u32,
    hi_dpi: Option<bool>,
    permanent: Option<bool>,
    scale_percent: Option<u32>,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let client = get_client(&state, &host_id)?;
    client
        .set_display_resolution_with_options(
            &target_id,
            width,
            height,
            hi_dpi,
            permanent.unwrap_or(false),
            scale_percent,
        )
        .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn create_remote_virtual_display(
    host_id: String,
    width: u32,
    height: u32,
    refresh_rate: Option<u32>,
    hi_dpi: Option<bool>,
    name: Option<String>,
    scale_percent: Option<u32>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<Vec<RemoteTargetSummary>, String> {
    Box::pin(async move {
        let client = get_client(&state, &host_id)?;
        let before_ids: HashSet<String> = client
            .cached_targets()
            .into_iter()
            .map(|t| t.id)
            .collect();
        let default_hi_dpi = {
            let hp = client.host_platform.to_ascii_lowercase();
            hp.contains("mac") || hp.contains("darwin") || cfg!(any(target_os = "macos", target_os = "ios", target_os = "android"))
        };
        let targets = client
            .create_virtual_display_with_scale(
                width,
                height,
                refresh_rate.unwrap_or(60),
                hi_dpi.unwrap_or(default_hi_dpi),
                name,
                scale_percent,
            )
            .await?;
        let refreshed = if targets.is_empty() {
            client.refresh_targets().await.unwrap_or(targets)
        } else {
            targets
        };
        let created_target_id = refreshed
            .iter()
            .find(|t| !before_ids.contains(&t.id))
            .or_else(|| {
                refreshed
                    .iter()
                    .rev()
                    .find(|t| t.capabilities.desktop.as_ref().is_some_and(|d| d.is_virtual))
            })
            .map(|t| t.id.clone());
        if let Some(ref vid) = created_target_id {
            state.record_created_virtual_display(&host_id, vid);
        }
        let _ = app.emit(
            "connected-hosts-updated",
            serde_json::json!({
                "host_id": host_id,
                "created_target_id": created_target_id,
                "targets": refreshed,
            }),
        );
        Ok(refreshed)
    })
    .await
}

#[tauri::command]
pub async fn remove_remote_virtual_display(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<Vec<RemoteTargetSummary>, String> {
    let client = get_client(&state, &host_id)?;
    let refreshed = client.remove_virtual_display(&target_id).await?;
    state.untrack_created_virtual_display(&host_id, &target_id);
    let _ = app.emit(
        "connected-hosts-updated",
        serde_json::json!({
            "host_id": host_id,
            "targets": refreshed,
        }),
    );
    Ok(refreshed)
}

/// Only consider an identity already pinned by KuKu's normal pairing flow.
#[tauri::command]
pub fn desktop_unlock_identity(
    host_id: String,
    state: State<'_, RemoteAppState>,
) -> Option<String> {
    let client = get_client(&state, &host_id).ok()?;
    unlock_identity(&client, &host_id)
}

fn resolve_unlock_identity(
    client_host_id: &str,
    requested_host_id: &str,
    e2ee_active: bool,
    _effective_encryption_mode: kuku_proto::DirectCipherMode,
    pinned_key: Option<String>,
    verify_pinned: impl FnOnce(&str) -> Result<(), String>,
) -> Option<String> {
    // Control RPCs (including `org.kukuvm.desktop-unlock.v1`) ALWAYS traverse `0x7F` Full
    // ChaCha20-Poly1305 AEAD whenever `e2ee_active == true` (enforced by `server.rs`
    // `frame_is_full_aead`); `DirectCipherMode::{Weak, None}` applies exclusively to bulk
    // media/file chunks on direct LAN/P2P links (`shared/kuku-proto/src/lib.rs`).
    if client_host_id != requested_host_id || !e2ee_active {
        return None;
    }
    let key = pinned_key?;
    if key.trim().is_empty() {
        return None;
    }
    verify_pinned(&key).ok()?;
    Some(key)
}

fn unlock_identity(client: &KrpRemoteClient, host_id: &str) -> Option<String> {
    resolve_unlock_identity(
        &client.host_id,
        host_id,
        client.e2ee_active,
        client.active_effective_encryption_mode(),
        kuku_remote::get_global_pinned_host_key(host_id),
        |key| client.verify_pinned_host_identity(key),
    )
}

struct ZeroizingString(String);

impl Drop for ZeroizingString {
    fn drop(&mut self) {
        kuku_remote::zeroize_string(&mut self.0);
    }
}

#[tauri::command]
pub async fn desktop_unlock(
    host_id: String,
    target_id: String,
    host_key: String,
    password: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Option<bool>, String> {
    let client = get_client(&state, &host_id)?;
    let password = password.map(ZeroizingString);
    if unlock_identity(&client, &host_id).as_ref() != Some(&host_key) {
        return Ok(Some(false));
    }
    let expected = if password.is_some() {
        "submitted"
    } else {
        "ready"
    };
    let payload = kuku_proto::KrpExtPayload::try_new(
        password
            .as_ref()
            .map_or(serde_json::Value::Null, |s| serde_json::Value::String(s.0.clone())),
    )?;
    drop(password);
    let schema = kuku_remote::server::DESKTOP_UNLOCK_SCHEMA;
    let response = client
        .call_rpc(
            KrpRpcRequest::KrpExtension {
                schema: schema.into(),
                must_understand: true,
                target_id: Some(target_id),
                payload,
            },
            // The host waits up to five seconds for the desktop worker.
            6,
        )
        .await;
    // Only an explicit pending probe maps to null. Older frontends also treat it as not ready.
    Ok(match response {
        Ok(kuku_proto::KrpRpcMessage::ActionOk { action, detail }) if action == schema => {
            if expected == "ready" && detail == "waiting" {
                None
            } else {
                Some(detail == expected)
            }
        }
        _ => Some(false),
    })
}

#[tauri::command]
pub async fn send_remote_key_combo(
    host_id: String,
    target_id: String,
    combo: String,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let client = get_client(&state, &host_id)?;
    client.send_key_combo(&target_id, &combo).await
}

#[tauri::command]
pub async fn submit_pending_connect_auth(
    attempt_id: Option<String>,
    host_id: Option<String>,
    mut security_pin: String,
    trust_device: Option<bool>,
    totp_code: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(async move {
        let res = kuku_remote::submit_pending_auth_with_totp(
            attempt_id.as_deref(),
            host_id.as_deref(),
            &security_pin,
            trust_device,
            totp_code,
        )
        .await;
        if res.is_ok() && !security_pin.trim().is_empty() {
            state.stage_pending_auth_pin(
                attempt_id.as_deref(),
                host_id.as_deref(),
                &security_pin,
            );
        }
        kuku_remote::zeroize_string(&mut security_pin);
        res
    })
    .await
}

#[tauri::command]
pub fn cancel_pending_connect_auth(
    attempt_id: Option<String>,
    host_id: Option<String>,
) -> Result<(), String> {
    let _ = kuku_remote::cancel_pending_auth(attempt_id.as_deref(), host_id.as_deref());
    Ok(())
}

#[tauri::command]
pub fn set_native_pointer_lock(
    window: tauri::WebviewWindow,
    locked: bool,
    fix_x_pct: Option<f64>,
    fix_y_pct: Option<f64>,
    host_id: Option<String>,
    pointer_speed: Option<f64>,
    state: State<'_, RemoteAppState>,
) -> Result<bool, String> {
    let locked_ok = crate::pointer_lock::set_pointer_lock(
        &window,
        locked,
        fix_x_pct.unwrap_or(0.5),
        fix_y_pct.unwrap_or(0.5),
    )?;
    #[cfg(target_os = "macos")]
    {
        if locked && locked_ok {
            let client = host_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|hid| get_client(&state, hid).ok());
            let scale = window.scale_factor().unwrap_or(2.0).max(1.0);
            crate::pointer_lock::set_macos_relative_dispatch_target(
                client,
                scale,
                pointer_speed.unwrap_or(1.0),
            );
        } else {
            crate::pointer_lock::set_macos_relative_dispatch_target(None, 2.0, 1.0);
        }
    }
    #[cfg(not(target_os = "macos"))]
    let _ = (host_id, pointer_speed, state);
    Ok(locked_ok)
}

#[tauri::command]
pub fn set_native_pointer_speed(pointer_speed: f64) {
    crate::pointer_lock::update_macos_relative_pointer_speed(pointer_speed);
}

#[tauri::command]
pub fn is_native_relative_delta_active() -> bool {
    crate::pointer_lock::is_native_relative_delta_active()
}

#[tauri::command]
pub fn wake_cloud_signal(state: State<'_, RemoteAppState>) {
    kuku_remote_backend::ops::wake_cloud_signal_reconnect(&state);
}

#[tauri::command]
pub fn set_native_system_key_capture(
    window: tauri::WebviewWindow,
    enabled: bool,
    reason: Option<String>,
    capture_bare_modifiers: Option<bool>,
    suppress_sysmenu: Option<bool>,
) -> Result<bool, String> {
    crate::system_key_hook::set_system_key_capture_with_options(
        &window,
        enabled,
        reason.as_deref(),
        capture_bare_modifiers.unwrap_or(false),
        suppress_sysmenu.unwrap_or(enabled),
    )
}

#[tauri::command]
pub fn set_native_trackpad_capture(
    window: tauri::WebviewWindow,
    enabled: bool,
) -> Result<bool, String> {
    crate::system_key_hook::set_trackpad_capture(&window, enabled)
}

#[tauri::command]
pub async fn set_window_fullscreen(
    window: tauri::WebviewWindow,
    fullscreen: bool,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if fullscreen {
            if window.is_fullscreen().unwrap_or(false) {
                return Ok(());
            }
            crate::macos_set_borderless_fullscreen(&window, true)?;
        } else {
            if crate::macos_is_borderless_fullscreen(&window) {
                crate::macos_set_borderless_fullscreen(&window, false)?;
            }
            if window.is_fullscreen().unwrap_or(false) {
                window.set_fullscreen(false).map_err(|e| e.to_string())?;
            }
            // GitHub #101: Exiting macOS fullscreen can leave cursor visibility out of sync with
            // pointer lock state; restore cursor association/visibility when not locked.
            if !crate::pointer_lock::is_pointer_locked() {
                crate::pointer_lock::restore_pointer_lock_unconditional();
                let _ = window.set_cursor_visible(true);
            }
        }
        Ok(())
    }
    #[cfg(all(not(any(target_os = "android", target_os = "ios")), not(target_os = "macos")))]
    {
        #[cfg(target_os = "windows")]
        if fullscreen && window.is_maximized().unwrap_or(false) {
            let _ = window.unmaximize();
        }
        window
            .set_fullscreen(fullscreen)
            .map_err(|e| e.to_string())?;
        #[cfg(target_os = "windows")]
        {
            if crate::pointer_lock::is_pointer_locked() {
                let _ = crate::pointer_lock::set_pointer_lock(&window, true, 0.5, 0.5);
            } else {
                let _ = window.set_cursor_visible(true);
                let _ = window.set_focus();
            }
            crate::system_key_hook::on_window_fullscreen_changed();
        }
        Ok(())
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (window, fullscreen);
        Ok(())
    }
}

#[tauri::command]
pub async fn get_window_fullscreen(window: tauri::WebviewWindow) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(window.is_fullscreen().unwrap_or(false)
            || crate::macos_is_borderless_fullscreen(&window))
    }
    #[cfg(all(not(any(target_os = "android", target_os = "ios")), not(target_os = "macos")))]
    {
        window.is_fullscreen().map_err(|e| e.to_string())
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = window;
        Ok(false)
    }
}

#[tauri::command]
pub async fn get_window_notch_geometry(
    window: tauri::WebviewWindow,
) -> Result<crate::WindowNotchGeometry, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(crate::macos_get_window_notch_geometry(&window))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = window;
        Ok(crate::WindowNotchGeometry::default())
    }
}

fn resolve_client_and_target(
    state: &RemoteAppState,
    host_id: Option<&str>,
    target_id: Option<&str>,
) -> Result<(Arc<KrpRemoteClient>, String), String> {
    let requested_host = host_id.map(str::trim).filter(|s| !s.is_empty());
    let requested_target = target_id.map(str::trim).filter(|s| !s.is_empty());

    let client = if let Some(hid) = requested_host {
        get_client(state, hid)?
    } else {
        let connected: Vec<Arc<KrpRemoteClient>> = {
            let mut map = state
                .clients
                .lock()
                .map_err(|_| "clients lock poisoned".to_owned())?;
            map.retain(|_, c| c.is_connected());
            map.values().cloned().collect()
        };
        if connected.is_empty() {
            return Err("no remote host is currently connected".to_owned());
        }
        if connected.len() == 1 {
            Arc::clone(&connected[0])
        } else if let Some(tid) = requested_target
            && let Some(found) = connected
                .iter()
                .find(|c| c.cached_targets().iter().any(|t| t.id == tid))
        {
            Arc::clone(found)
        } else if let Some(main_hid) = state
            .active_window_streams
            .lock()
            .ok()
            .and_then(|ws| ws.get("main").cloned())
            && let Some(found) = connected.iter().find(|c| c.host_id == main_hid)
        {
            Arc::clone(found)
        } else {
            Arc::clone(&connected[0])
        }
    };

    let resolved_target = requested_target
        .map(str::to_owned)
        .or_else(|| client.cached_targets().into_iter().next().map(|t| t.id))
        .unwrap_or_else(|| "primary".to_owned());
    Ok((client, resolved_target))
}

#[tauri::command]
pub async fn set_remote_cursor_capture(
    host_id: String,
    target_id: String,
    capture_cursor: bool,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(async move {
        let client = get_client(&state, &host_id)?;
        client.set_cursor_capture(&target_id, capture_cursor).await
    })
    .await
}

#[tauri::command]
pub async fn set_remote_host_cursor_hidden(
    host_id: Option<String>,
    target_id: Option<String>,
    hidden: bool,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        client.set_host_cursor_hidden(&tid, hidden).await
    })
    .await
}

#[tauri::command]
pub async fn release_remote_modifiers(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(async move {
        let client = get_client(&state, &host_id)?;
        client.release_all_modifiers_and_inputs(&target_id).await
    })
    .await
}

#[tauri::command]
pub async fn set_remote_auto_clipboard(
    host_id: String,
    enabled: bool,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.set_auto_clipboard(enabled).await
}

#[tauri::command]
pub async fn set_remote_lock_on_disconnect(
    host_id: String,
    enabled: bool,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.set_lock_on_disconnect(enabled).await
}

#[derive(Debug, Clone, serde::Serialize)]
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
    #[serde(default)]
    pub latest_frame_seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_pong_age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tcp_video_frames_rx: Option<u64>,
}

fn compute_targets_topology_hash(targets: &[RemoteTargetSummary]) -> u64 {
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
    // Fit within IEEE-754 53-bit exact safe integer range for JS `number` comparison (`!==`).
    (h & 0x001F_FFFF_FFFF_FFFF).max(1)
}

#[tauri::command]
pub fn poll_remote_live_meta(
    host_id: String,
    since_clipboard_seq: u64,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteSessionLiveMeta, String> {
    let client = get_client(&state, &host_id)?;
    if !client.is_connected() {
        evict_kicked_remote_hosts(&state, &app);
        return Err("REMOTE_HOST_DISCONNECTED".into());
    }
    let cur = client.latest_cursor_shape();
    let clip = client.pushed_clipboard_since(since_clipboard_seq);
    let telem = client.pipeline_telemetry();
    let targets_hash = compute_targets_topology_hash(&client.cached_targets());
    let latest_frame_seq = if client.frames.has_decodable_initial_frame() {
        u64::from(client.frames.latest_seq().unwrap_or(0))
    } else {
        0
    };
    let session_state = if telem.degraded {
        "degraded"
    } else if telem.still_mode {
        "still"
    } else {
        "connected"
    };
    let direct_network = client.active_direct_network();
    Ok(RemoteSessionLiveMeta {
        cursor_css: cur.shape.as_css_cursor().to_owned(),
        cursor_visible: cur.visible,
        clipboard_seq: clip.as_ref().map(|(s, _)| *s).unwrap_or(since_clipboard_seq),
        clipboard_text: clip.map(|(_, t)| t),
        live_rtt_ms: client.live_rtt_ms(),
        udp_active: client.is_udp_active(),
        transport_kind: client.active_transport_kind(),
        addr: client.active_addr(),
        is_lan: direct_network.is_some_and(kuku_remote::DirectNetwork::is_lan),
        direct_network,
        effective_encryption_mode: client.active_effective_encryption_mode(),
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
        latest_frame_seq,
        last_pong_age_ms: client.last_pong_age_ms(),
        tcp_video_frames_rx: Some(client.reliable_stream_video_frames_rx()),
    })
}

/// Projects a resolution-independent L3 `InputDomainEvent` (`Tap`, `Joystick`, `CameraLook`, etc.)
/// from `kuku-core` directly onto the remote target's resolution and dispatches it over `ch-input`.
#[tauri::command]
pub fn send_remote_domain_event(
    host_id: String,
    target_id: String,
    event: InputDomainEvent,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    let res = client
        .cached_targets()
        .into_iter()
        .find(|t| t.id == target_id)
        .map(|t| t.resolution)
        .unwrap_or((1920, 1080));
    let cmd = event.project_to_resolution(res);
    client.send_multitouch(&[cmd], false)
}

#[tauri::command]
pub fn send_remote_nav(
    host_id: String,
    nav: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    let code = match nav.as_str() {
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
    client.send_nav_action(code)
}

#[tauri::command]
pub fn send_remote_hid_key(
    host_id: String,
    usb_hid_usage: u16,
    pressed: bool,
    modifiers: Option<u8>,
    lock_flags: Option<u8>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    if pressed {
        crate::system_key_hook::check_liveness_on_dom_key();
    }
    let client = get_client(&state, &host_id)?;
    client.send_hid_key_with_locks(
        usb_hid_usage,
        pressed,
        modifiers.unwrap_or(0),
        lock_flags.unwrap_or(0),
    )
}

#[tauri::command]
pub fn send_remote_text(
    host_id: String,
    text: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.send_text_commit(&text)
}

#[tauri::command]
pub async fn get_remote_clipboard(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let client = get_client(&state, &host_id)?;
    client.get_clipboard(&target_id).await
}

#[tauri::command]
pub async fn set_remote_clipboard(
    host_id: String,
    target_id: String,
    text: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.set_clipboard(&target_id, &text).await
}

#[tauri::command]
pub async fn set_remote_clipboard_image(
    host_id: String,
    target_id: String,
    image_png_base64: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(async move {
        let client = get_client(&state, &host_id)?;
        client.set_clipboard_image(&target_id, &image_png_base64).await
    })
    .await
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteClipboardFileDto {
    pub name: String,
    pub remote_path: String,
    pub size_bytes: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteClipboardBundleDto {
    pub kind: String,
    pub text: String,
    pub files: Vec<RemoteClipboardFileDto>,
    pub seq: u64,
    #[serde(default)]
    pub updated_at_ms: u64,
    #[serde(default)]
    pub age_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_png_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_sha256: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct LocalClipboardWriteResult {
    pub written: usize,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_sha256: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SyncRemoteClipboardResult {
    pub staged_paths: Vec<String>,
    pub total_bytes: u64,
    pub seq: u64,
    #[serde(default)]
    pub saved_dir: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct ExpandedDropFile {
    pub local_path: String,
    pub relative_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    #[serde(default)]
    pub is_dir: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RemoteActiveDragDto {
    pub active: bool,
    pub files: Vec<RemoteClipboardFileDto>,
    pub seq: u64,
}

const MAX_DROP_BATCH_FILES: usize = 500;
const MAX_DROP_BATCH_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_DROP_DIR_DEPTH: usize = 32;
const MAX_CLIPBOARD_SYNC_FILES: usize = 64;
const MAX_CLIPBOARD_SYNC_BYTES: u64 = 200 * 1024 * 1024;
const MAX_CLIPBOARD_CACHE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
const CLIPBOARD_CACHE_TTL_SECS: u64 = 24 * 60 * 60;

struct SuppressedClipboardEcho {
    seq: u64,
    paths: HashSet<String>,
    image_sha256: Option<String>,
    #[cfg(desktop)]
    text_sha256: Option<String>,
    source_host_id: Option<String>,
}

static SUPPRESSED_CLIPBOARD_ECHO: std::sync::LazyLock<
    std::sync::Mutex<Option<SuppressedClipboardEcho>>,
> = std::sync::LazyLock::new(|| std::sync::Mutex::new(None));

#[cfg(desktop)]
#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct LocalClipboardChangedPayload {
    pub seq: u64,
    pub source_host_id: Option<String>,
    pub kind: &'static str,
}

#[cfg(desktop)]
fn emit_local_clipboard_changed(
    app: &AppHandle,
    seq: u64,
    source_host_id: Option<String>,
    kind: &'static str,
) {
    let cleaned_source = source_host_id
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let _ = app.emit(
        "local-clipboard-changed",
        LocalClipboardChangedPayload {
            seq,
            source_host_id: cleaned_source,
            kind,
        },
    );
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
static LAST_REMOTE_CLIP_WRITE_SEQ: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(any(target_os = "macos", target_os = "windows", test))]
static REMOTE_CLIP_WRITE_IN_FLIGHT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(0);

#[cfg(any(target_os = "macos", target_os = "windows", test))]
struct RemoteClipboardWriteGuard;

#[cfg(any(target_os = "macos", target_os = "windows", test))]
impl RemoteClipboardWriteGuard {
    fn enter() -> Self {
        REMOTE_CLIP_WRITE_IN_FLIGHT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
impl Drop for RemoteClipboardWriteGuard {
    fn drop(&mut self) {
        REMOTE_CLIP_WRITE_IN_FLIGHT.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
fn record_last_remote_clipboard_write_seq(seq: u64) {
    if seq != 0 {
        LAST_REMOTE_CLIP_WRITE_SEQ.store(seq, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn is_remote_clipboard_write_in_flight() -> bool {
    REMOTE_CLIP_WRITE_IN_FLIGHT.load(std::sync::atomic::Ordering::SeqCst) > 0
}

#[cfg(any(target_os = "macos", target_os = "windows", test))]
pub(crate) fn is_last_remote_clipboard_write_seq(seq: u64) -> bool {
    seq != 0 && LAST_REMOTE_CLIP_WRITE_SEQ.load(std::sync::atomic::Ordering::SeqCst) == seq
}

#[cfg(desktop)]
fn clipboard_text_digest(text: &str) -> Option<String> {
    if text.is_empty() {
        return None;
    }
    let normalized = if text.contains("\r\n") {
        std::borrow::Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    };
    Some(format!(
        "{}:{}",
        normalized.len(),
        crate::desktop_host::sha256_hex_bytes(normalized.as_bytes())
    ))
}

fn record_suppressed_clipboard_echo(
    paths: &[String],
    image_sha256: Option<String>,
    seq: u64,
    source_host_id: Option<String>,
) {
    if let Ok(mut g) = SUPPRESSED_CLIPBOARD_ECHO.lock() {
        *g = Some(SuppressedClipboardEcho {
            seq,
            paths: paths.iter().cloned().collect(),
            image_sha256,
            #[cfg(desktop)]
            text_sha256: None,
            source_host_id: source_host_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
        });
    }
}

#[cfg(desktop)]
fn record_suppressed_clipboard_text_echo(
    text_sha256: Option<String>,
    seq: u64,
    source_host_id: String,
) {
    let clean_src = source_host_id.trim().to_owned();
    if clean_src.is_empty() || text_sha256.is_none() {
        return;
    }
    if let Ok(mut g) = SUPPRESSED_CLIPBOARD_ECHO.lock() {
        *g = Some(SuppressedClipboardEcho {
            seq,
            paths: HashSet::new(),
            image_sha256: None,
            text_sha256,
            source_host_id: Some(clean_src),
        });
    }
}

fn is_suppressed_clipboard_echo_against(
    suppressed: &SuppressedClipboardEcho,
    bundle: &crate::desktop_host::LocalClipboardBundle,
    target_host_id: Option<&str>,
) -> bool {
    if let (Some(target), Some(src)) = (target_host_id, suppressed.source_host_id.as_deref())
        && !target.is_empty()
        && target != src
    {
        return false;
    }
    let seq_matches = bundle.seq != 0 && suppressed.seq != 0 && bundle.seq == suppressed.seq;
    if !bundle.files.is_empty() && !suppressed.paths.is_empty() {
        return seq_matches
            && bundle
                .files
                .iter()
                .all(|f| suppressed.paths.contains(&f.local_path));
    }
    if bundle.kind == "image" && suppressed.image_sha256.is_some() {
        return seq_matches
            || ((bundle.seq == 0 || suppressed.seq == 0)
                && bundle.image_sha256.is_some()
                && bundle.image_sha256 == suppressed.image_sha256);
    }
    #[cfg(desktop)]
    if bundle.kind == "text"
        && let Some(ref suppressed_text_sha) = suppressed.text_sha256
    {
        let text_matches =
            clipboard_text_digest(&bundle.text).as_deref() == Some(suppressed_text_sha.as_str());
        return seq_matches || text_matches;
    }
    false
}

fn is_suppressed_clipboard_echo(
    bundle: &crate::desktop_host::LocalClipboardBundle,
    target_host_id: Option<&str>,
) -> bool {
    let Ok(g) = SUPPRESSED_CLIPBOARD_ECHO.lock() else {
        return false;
    };
    let Some(ref suppressed) = *g else {
        return false;
    };
    is_suppressed_clipboard_echo_against(suppressed, bundle, target_host_id)
}

fn is_ignored_folder_junk(name: &str) -> bool {
    matches!(name, ".DS_Store" | "Thumbs.db" | "desktop.ini") || name.starts_with("._")
}

fn expand_local_drop_paths_sync(paths: &[String]) -> Result<Vec<ExpandedDropFile>, String> {
    let mut out = Vec::new();
    let mut total_bytes: u64 = 0;
    let mut seen_files: HashSet<PathBuf> = HashSet::new();
    let mut visited_dirs: HashSet<PathBuf> = HashSet::new();

    for raw in paths {
        if raw.is_empty() {
            continue;
        }
        let root_path = PathBuf::from(raw);
        let sym_meta = std::fs::symlink_metadata(&root_path)
            .map_err(|e| format!("无法读取拖拽路径 {}: {e}", root_path.display()))?;
        let resolved_meta = if sym_meta.file_type().is_symlink() {
            std::fs::metadata(&root_path)
                .map_err(|e| format!("无法解析符号链接 {}: {e}", root_path.display()))?
        } else {
            sym_meta
        };

        if resolved_meta.is_file() {
            let dedup_key = std::fs::canonicalize(&root_path).unwrap_or_else(|_| root_path.clone());
            if !seen_files.insert(dedup_key) {
                continue;
            }
            let size = resolved_meta.len();
            if out.len() >= MAX_DROP_BATCH_FILES {
                return Err(format!(
                    "单次拖拽文件数量超过上限（最多 {MAX_DROP_BATCH_FILES} 个）"
                ));
            }
            total_bytes = total_bytes.saturating_add(size);
            if total_bytes > MAX_DROP_BATCH_BYTES {
                return Err("单次拖拽文件总大小超过上限（最多 4 GiB）".to_owned());
            }
            let file_name = root_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "file".to_owned());
            out.push(ExpandedDropFile {
                local_path: root_path.to_string_lossy().into_owned(),
                relative_path: file_name.clone(),
                file_name,
                size_bytes: size,
                is_dir: false,
            });
        } else if resolved_meta.is_dir() {
            let root_name = root_path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "folder".to_owned());
            let mut stack: Vec<(PathBuf, String, usize)> = vec![(root_path, root_name, 0)];
            while let Some((dir_path, rel_prefix, depth)) = stack.pop() {
                let canonical_dir =
                    std::fs::canonicalize(&dir_path).unwrap_or_else(|_| dir_path.clone());
                if !visited_dirs.insert(canonical_dir) {
                    continue;
                }
                let rd = std::fs::read_dir(&dir_path)
                    .map_err(|e| format!("无法读取目录 {}: {e}", dir_path.display()))?;
                let mut entries: Vec<_> = rd.flatten().collect();
                entries.sort_by_key(|e| e.file_name());

                let mut subdirs = Vec::new();
                let mut added_child = false;
                for entry in entries {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if is_ignored_folder_junk(&name) {
                        continue;
                    }
                    let entry_path = entry.path();
                    let Ok(meta) = std::fs::symlink_metadata(&entry_path) else {
                        continue;
                    };
                    if meta.file_type().is_symlink() {
                        continue;
                    }
                    let rel_path = format!("{rel_prefix}/{name}");
                    if meta.is_dir() {
                        if depth < MAX_DROP_DIR_DEPTH {
                            added_child = true;
                            subdirs.push((entry_path, rel_path, depth + 1));
                        }
                    } else if meta.is_file() {
                        let dedup_key =
                            std::fs::canonicalize(&entry_path).unwrap_or_else(|_| entry_path.clone());
                        if !seen_files.insert(dedup_key) {
                            continue;
                        }
                        if out.len() >= MAX_DROP_BATCH_FILES {
                            return Err(format!(
                                "单次拖拽文件数量超过上限（最多 {MAX_DROP_BATCH_FILES} 个）"
                            ));
                        }
                        let size = meta.len();
                        total_bytes = total_bytes.saturating_add(size);
                        if total_bytes > MAX_DROP_BATCH_BYTES {
                            return Err("单次拖拽文件总大小超过上限（最多 4 GiB）".to_owned());
                        }
                        added_child = true;
                        out.push(ExpandedDropFile {
                            local_path: entry_path.to_string_lossy().into_owned(),
                            relative_path: rel_path,
                            file_name: name,
                            size_bytes: size,
                            is_dir: false,
                        });
                    }
                }
                if !added_child {
                    if out.len() >= MAX_DROP_BATCH_FILES {
                        return Err(format!(
                            "单次拖拽文件数量超过上限（最多 {MAX_DROP_BATCH_FILES} 个）"
                        ));
                    }
                    let leaf_name = dir_path
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| rel_prefix.clone());
                    out.push(ExpandedDropFile {
                        local_path: dir_path.to_string_lossy().into_owned(),
                        relative_path: rel_prefix,
                        file_name: leaf_name,
                        size_bytes: 0,
                        is_dir: true,
                    });
                }
                // Push subdirectories in reverse sorted order so LIFO stack visits them in alphabetical order.
                for sub in subdirs.into_iter().rev() {
                    stack.push(sub);
                }
            }
        }
    }

    Ok(out)
}

#[tauri::command]
pub async fn expand_local_drop_paths(paths: Vec<String>) -> Result<Vec<ExpandedDropFile>, String> {
    Box::pin(async move {
        tokio::task::spawn_blocking(move || expand_local_drop_paths_sync(&paths))
            .await
            .map_err(|e| e.to_string())?
    })
    .await
}

async fn write_local_clipboard_files_blocking(paths: Vec<String>) -> Result<u64, String> {
    tokio::task::spawn_blocking(move || {
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        let _write_guard = RemoteClipboardWriteGuard::enter();
        let seq = crate::desktop_host::write_local_clipboard_files(&paths)?;
        #[cfg(any(target_os = "macos", target_os = "windows"))]
        if seq != 0 {
            record_last_remote_clipboard_write_seq(seq);
        }
        Ok(seq)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn write_local_clipboard_files(
    local_paths: Vec<String>,
) -> Result<LocalClipboardWriteResult, String> {
    Box::pin(async move {
        let cleaned: Vec<String> = local_paths
            .into_iter()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        if cleaned.is_empty() {
            return Err("未提供可写入本地剪贴板的文件路径".to_owned());
        }
        let written = cleaned.len();
        let seq = write_local_clipboard_files_blocking(cleaned).await?;
        Ok(LocalClipboardWriteResult {
            written,
            seq,
            image_sha256: None,
        })
    })
    .await
}

fn should_suppress_duplicate_clipboard_image_write(
    suppressed: &SuppressedClipboardEcho,
    cur_seq: u64,
    incoming_sha: &str,
    current_local_image_sha: Option<&str>,
) -> bool {
    if suppressed.image_sha256.as_deref() != Some(incoming_sha) {
        return false;
    }
    (cur_seq != 0 && suppressed.seq == cur_seq) || current_local_image_sha == Some(incoming_sha)
}

#[tauri::command]
pub async fn write_local_clipboard_image(
    image_png_base64: String,
    source_host_id: Option<String>,
    app: AppHandle,
) -> Result<LocalClipboardWriteResult, String> {
    Box::pin(async move {
        let trimmed = image_png_base64.trim();
        if trimmed.is_empty() {
            return Err("INVALID_CLIPBOARD_PNG_BASE64".to_owned());
        }
        if trimmed.len() > kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN {
            return Err(format!(
                "CLIPBOARD_IMAGE_TOO_LARGE: encoded PNG exceeds {} bytes",
                kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES
            ));
        }
        let b64_owned = trimmed.to_owned();
        #[cfg(desktop)]
        let source_for_event = source_host_id.clone();
        let res = tokio::task::spawn_blocking(move || {
            let Some(png_bytes) = kuku_remote::base64_decode(&b64_owned) else {
                return Err("INVALID_CLIPBOARD_PNG_BASE64".to_owned());
            };
            if !crate::desktop_host::is_valid_png_bytes(&png_bytes) {
                return Err(
                    "INVALID_CLIPBOARD_PNG: invalid PNG header or exceeds max size".to_owned(),
                );
            }
            let sha = crate::desktop_host::sha256_hex_bytes(&png_bytes);
            let cur_seq = crate::desktop_host::poll_clipboard_seq_probe();
            let (fast_suppressed, maybe_same_sha_diff_seq) = SUPPRESSED_CLIPBOARD_ECHO
                .lock()
                .map(|g| match g.as_ref() {
                    Some(suppressed) => (
                        should_suppress_duplicate_clipboard_image_write(
                            suppressed, cur_seq, &sha, None,
                        ),
                        suppressed.image_sha256.as_deref() == Some(sha.as_str())
                            && (cur_seq == 0 || suppressed.seq != cur_seq),
                    ),
                    None => (false, false),
                })
                .unwrap_or((false, false));
            if fast_suppressed {
                return Ok(LocalClipboardWriteResult {
                    written: 0,
                    seq: cur_seq,
                    image_sha256: Some(sha),
                });
            }
            #[cfg(not(any(target_os = "ios", target_os = "android")))]
            if maybe_same_sha_diff_seq {
                // Release `SUPPRESSED_CLIPBOARD_ECHO` before reading OS clipboard I/O.
                let cur_local_sha = crate::desktop_host::read_local_clipboard_bundle_ex(false)
                    .ok()
                    .filter(|b| b.kind == "image")
                    .and_then(|b| b.image_sha256);
                let content_suppressed = SUPPRESSED_CLIPBOARD_ECHO
                    .lock()
                    .map(|mut g| {
                        let Some(suppressed) = g.as_mut() else {
                            return false;
                        };
                        if should_suppress_duplicate_clipboard_image_write(
                            suppressed,
                            cur_seq,
                            &sha,
                            cur_local_sha.as_deref(),
                        ) {
                            if cur_seq != 0 {
                                suppressed.seq = cur_seq;
                            }
                            true
                        } else {
                            false
                        }
                    })
                    .unwrap_or(false);
                if content_suppressed {
                    #[cfg(any(target_os = "macos", target_os = "windows"))]
                    if cur_seq != 0 {
                        record_last_remote_clipboard_write_seq(cur_seq);
                    }
                    return Ok(LocalClipboardWriteResult {
                        written: 0,
                        seq: cur_seq,
                        image_sha256: Some(sha),
                    });
                }
            }
            #[cfg(any(target_os = "ios", target_os = "android"))]
            let _ = maybe_same_sha_diff_seq;
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            let _write_guard = RemoteClipboardWriteGuard::enter();
            let seq = crate::desktop_host::write_local_clipboard_image(&png_bytes)?;
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            if seq != 0 {
                record_last_remote_clipboard_write_seq(seq);
            }
            record_suppressed_clipboard_echo(&[], Some(sha.clone()), seq, source_host_id);
            Ok(LocalClipboardWriteResult {
                written: 1,
                seq,
                image_sha256: Some(sha),
            })
        })
        .await
        .map_err(|e| e.to_string())??;
        #[cfg(desktop)]
        if res.written > 0 {
            emit_local_clipboard_changed(&app, res.seq, source_for_event, "image");
        }
        #[cfg(not(desktop))]
        let _ = &app;
        Ok(res)
    })
    .await
}

#[tauri::command]
pub async fn get_remote_clipboard_bundle(
    host_id: Option<String>,
    target_id: Option<String>,
    include_files: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteClipboardBundleDto, String> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        let want_files = include_files.unwrap_or(false)
            && kuku_remote_backend::is_clipboard_file_sync_enabled();
        let bundle = client.get_clipboard_bundle_ex(&tid, Some(want_files)).await?;
        let image_b64 = bundle.image_png_base64;
        let (image_b64, image_sha256) = if let Some(b64) = image_b64 {
            tokio::task::spawn_blocking(move || {
                let sha = (b64.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN)
                    .then(|| kuku_remote::base64_decode(&b64))
                    .flatten()
                    .filter(|bytes| crate::desktop_host::is_valid_png_bytes(bytes))
                    .map(|bytes| crate::desktop_host::sha256_hex_bytes(&bytes));
                if sha.is_some() {
                    (Some(b64), sha)
                } else {
                    (None, None)
                }
            })
            .await
            .map_err(|e| e.to_string())?
        } else {
            (None, None)
        };
        Ok(RemoteClipboardBundleDto {
            kind: bundle.kind,
            text: bundle.text,
            files: bundle
                .files
                .into_iter()
                .map(|f| RemoteClipboardFileDto {
                    name: f.name,
                    remote_path: f.remote_path,
                    size_bytes: f.size_bytes,
                    is_dir: f.is_dir,
                })
                .collect(),
            seq: bundle.seq,
            updated_at_ms: bundle.updated_at_ms,
            age_ms: bundle.age_ms,
            image_png_base64: image_b64,
            image_sha256,
        })
    })
    .await
}

#[tauri::command]
pub async fn stage_remote_clipboard_files(
    host_id: Option<String>,
    target_id: Option<String>,
    remote_paths: Vec<String>,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        client.stage_clipboard_files(&tid, remote_paths).await
    })
    .await
}

fn sanitize_cache_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(64));
    for ch in raw.chars() {
        if out.len() >= 64 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        "default".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn sanitize_clipboard_filename(raw_path: &str, idx: usize) -> String {
    let base = raw_path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim()
        .replace('\0', "");
    let mut cleaned: String = base
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c.is_control()
            {
                '_'
            } else {
                c
            }
        })
        .collect();
    cleaned = cleaned.trim_matches([' ', '.']).to_owned();
    let upper = cleaned.to_ascii_uppercase();
    let stem_upper = upper.split('.').next().unwrap_or("");
    let is_windows_reserved = matches!(
        stem_upper,
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    );
    if cleaned.is_empty() || is_windows_reserved {
        format!("clipboard_file_{idx}")
    } else {
        cleaned
    }
}

fn allocate_unique_clipboard_dest(
    dir: &Path,
    sanitized_name: &str,
    used_names: &mut HashSet<String>,
) -> PathBuf {
    let mut candidate = sanitized_name.to_owned();
    if !used_names.insert(candidate.to_ascii_lowercase()) {
        let (stem, ext) = match sanitized_name.rsplit_once('.') {
            Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
            _ => (sanitized_name, None),
        };
        let mut n = 1usize;
        loop {
            candidate = match ext {
                Some(e) => format!("{stem}_{n}.{e}"),
                None => format!("{stem}_{n}"),
            };
            if used_names.insert(candidate.to_ascii_lowercase()) {
                break;
            }
            n += 1;
        }
    }
    dir.join(candidate)
}

fn dir_size_and_mtime(path: &Path) -> (u64, std::time::SystemTime) {
    let mut total = 0u64;
    let mut latest = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
    if let Ok(rd) = std::fs::read_dir(path) {
        for entry in rd.flatten() {
            let p = entry.path();
            if let Ok(meta) = std::fs::symlink_metadata(&p) {
                if let Ok(m) = meta.modified()
                    && m > latest
                {
                    latest = m;
                }
                if meta.is_file() {
                    total = total.saturating_add(meta.len());
                } else if meta.is_dir() {
                    let (sub_sz, sub_mt) = dir_size_and_mtime(&p);
                    total = total.saturating_add(sub_sz);
                    if sub_mt > latest {
                        latest = sub_mt;
                    }
                }
            }
        }
    }
    (total, latest)
}

fn prune_clipboard_cache_root(cache_root: &Path, keep_dir: Option<&Path>) {
    let Ok(rd) = std::fs::read_dir(cache_root) else {
        return;
    };
    let now = std::time::SystemTime::now();
    let ttl = std::time::Duration::from_secs(CLIPBOARD_CACHE_TTL_SECS);
    let mut entries: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
    let mut total_bytes: u64 = 0;

    for item in rd.flatten() {
        let p = item.path();
        if keep_dir.is_some_and(|k| k == p) {
            continue;
        }
        let (sz, mtime) = dir_size_and_mtime(&p);
        let expired = now
            .duration_since(mtime)
            .map(|age| age > ttl)
            .unwrap_or(false);
        if expired {
            let _ = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            continue;
        }
        total_bytes = total_bytes.saturating_add(sz);
        entries.push((p, sz, mtime));
    }

    if total_bytes > MAX_CLIPBOARD_CACHE_TOTAL_BYTES {
        entries.sort_by_key(|(_, _, mtime)| *mtime);
        for (p, sz, _) in entries {
            if total_bytes <= MAX_CLIPBOARD_CACHE_TOTAL_BYTES {
                break;
            }
            let _ = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
            total_bytes = total_bytes.saturating_sub(sz);
        }
    }
}

enum PlannedRemotePullNode {
    CreateDir {
        local_dir: PathBuf,
    },
    DownloadFile {
        remote_path: String,
        local_dest: PathBuf,
        display_name: String,
    },
}

fn allocate_non_clobbering_dest(
    dir: &Path,
    sanitized_name: &str,
    used_names: &mut HashSet<String>,
) -> PathBuf {
    let mut candidate = sanitized_name.to_owned();
    let mut candidate_path = dir.join(&candidate);
    if used_names.insert(candidate.to_ascii_lowercase()) && !candidate_path.exists() {
        return candidate_path;
    }
    let (stem, ext) = match sanitized_name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() && !e.is_empty() => (s, Some(e)),
        _ => (sanitized_name, None),
    };
    let mut n = 1usize;
    loop {
        candidate = match ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        candidate_path = dir.join(&candidate);
        if !candidate_path.exists() && used_names.insert(candidate.to_ascii_lowercase()) {
            return candidate_path;
        }
        n += 1;
    }
}

async fn plan_remote_tree_pull(
    client: &Arc<KrpRemoteClient>,
    tid: &str,
    unique_paths: &[String],
    dest_root: &Path,
    max_total_bytes: u64,
    check_existing_disk: bool,
    control: Option<&TransferControl>,
) -> Result<(Vec<String>, Vec<PlannedRemotePullNode>, u64, usize), String> {
    let mut used_top_names = HashSet::new();
    let mut top_level_local_paths = Vec::with_capacity(unique_paths.len());
    let mut ops = Vec::new();
    let mut planned_bytes: u64 = 0;
    let mut planned_files: usize = 0;

    for (idx, rp) in unique_paths.iter().enumerate() {
        if let Some(control) = control {
            control.checkpoint().await?;
        }
        let stat_opt = client.stat_file(tid, rp).await.unwrap_or(None);
        let (is_dir, size_hint, name_hint) = match stat_opt {
            Some(entry) => (entry.is_dir, entry.size_bytes, entry.name),
            None => (false, 0, rp.clone()),
        };
        let safe_top = sanitize_clipboard_filename(&name_hint, idx);
        let top_dest = if check_existing_disk {
            allocate_non_clobbering_dest(dest_root, &safe_top, &mut used_top_names)
        } else {
            allocate_unique_clipboard_dest(dest_root, &safe_top, &mut used_top_names)
        };
        if top_dest.parent() != Some(dest_root) {
            return Err("非法目标文件名".to_owned());
        }

        if !is_dir {
            planned_files += 1;
            if planned_files > MAX_DROP_BATCH_FILES {
                return Err(format!(
                    "单次拷贝文件数量超过上限（最多 {MAX_DROP_BATCH_FILES} 个）"
                ));
            }
            planned_bytes = planned_bytes.saturating_add(size_hint);
            if planned_bytes > max_total_bytes {
                return Err(format!(
                    "远程文件总大小超过 {} MiB 上限，请改用文件管理器分批传输",
                    max_total_bytes / (1024 * 1024)
                ));
            }
            top_level_local_paths.push(top_dest.to_string_lossy().into_owned());
            ops.push(PlannedRemotePullNode::DownloadFile {
                remote_path: rp.clone(),
                local_dest: top_dest,
                display_name: safe_top,
            });
        } else {
            top_level_local_paths.push(top_dest.to_string_lossy().into_owned());
            ops.push(PlannedRemotePullNode::CreateDir {
                local_dir: top_dest.clone(),
            });
            let mut dir_stack: Vec<(String, PathBuf, usize)> = vec![(rp.clone(), top_dest, 0)];
            let mut visited_remote = HashSet::new();
            while let Some((rem_dir, loc_dir, depth)) = dir_stack.pop() {
                if let Some(control) = control {
                    control.checkpoint().await?;
                }
                if !visited_remote.insert(rem_dir.clone()) {
                    continue;
                }
                let listing = client.list_files(tid, Some(&rem_dir)).await?;
                let mut sub_used = HashSet::new();
                let mut child_dirs = Vec::new();
                for (cidx, child) in listing.entries.into_iter().enumerate() {
                    if is_ignored_folder_junk(&child.name) {
                        continue;
                    }
                    let safe_child = sanitize_clipboard_filename(&child.name, cidx);
                    let child_dest = allocate_unique_clipboard_dest(&loc_dir, &safe_child, &mut sub_used);
                    if child_dest.parent() != Some(loc_dir.as_path()) {
                        continue;
                    }
                    if child.is_dir {
                        if depth < 16 {
                            ops.push(PlannedRemotePullNode::CreateDir {
                                local_dir: child_dest.clone(),
                            });
                            child_dirs.push((child.path, child_dest, depth + 1));
                        }
                    } else {
                        planned_files += 1;
                        if planned_files > MAX_DROP_BATCH_FILES {
                            return Err(format!(
                                "文件夹内文件数量超过上限（最多 {MAX_DROP_BATCH_FILES} 个）"
                            ));
                        }
                        planned_bytes = planned_bytes.saturating_add(child.size_bytes);
                        if planned_bytes > max_total_bytes {
                            return Err(format!(
                                "远程文件夹总大小超过 {} MiB 上限，请改用文件管理器传输",
                                max_total_bytes / (1024 * 1024)
                            ));
                        }
                        ops.push(PlannedRemotePullNode::DownloadFile {
                            remote_path: child.path,
                            local_dest: child_dest,
                            display_name: safe_child,
                        });
                    }
                }
                for sub in child_dirs.into_iter().rev() {
                    dir_stack.push(sub);
                }
            }
        }
    }

    Ok((top_level_local_paths, ops, planned_bytes, planned_files))
}

struct RemoteDragProgressGuard<'a> {
    window: &'a tauri::WebviewWindow,
    host_id: &'a str,
    transfer_id: Option<String>,
    enabled: bool,
    phase: &'static str,
    total_files: usize,
    planned_bytes: u64,
    done_files: usize,
    transferred_bytes: u64,
    active_file_name: String,
    last_emit: Option<std::time::Instant>,
    finished: bool,
}

impl<'a> RemoteDragProgressGuard<'a> {
    fn new(
        window: &'a tauri::WebviewWindow,
        host_id: &'a str,
        enabled: bool,
        total_files: usize,
        planned_bytes: u64,
    ) -> Self {
        Self {
            window,
            host_id,
            transfer_id: None,
            enabled,
            phase: "preparing",
            total_files,
            planned_bytes,
            done_files: 0,
            transferred_bytes: 0,
            active_file_name: String::new(),
            last_emit: None,
            finished: false,
        }
    }

    fn with_transfer_id(mut self, transfer_id: Option<String>) -> Self {
        self.transfer_id = transfer_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        self
    }

    fn set_planned(&mut self, total_files: usize, planned_bytes: u64) {
        self.total_files = total_files;
        self.planned_bytes = planned_bytes;
        self.phase = "transferring";
    }

    fn set_disabled(&mut self) {
        self.enabled = false;
    }

    // A queue download owns its progress. Only native drag operations update the desktop overlay.
    fn emit_folder_progress(&self, transfer_id: &str, active: bool, files: Option<&[String]>) {
        let _ = self.window.emit(
            "remote-file-transfer-progress",
            RemoteFileTransferProgressEvent {
                transfer_id,
                host_id: self.host_id,
                direction: "download",
                phase: self.phase,
                transferred_bytes: self.transferred_bytes,
                total_bytes: self.planned_bytes.max(self.transferred_bytes),
                active,
                folder_files: files,
                folder_done: Some(self.done_files),
            },
        );
    }

    fn emit_folder_plan(&self, root: &Path, ops: &[PlannedRemotePullNode]) {
        let Some(id) = self.transfer_id.as_deref() else {
            return;
        };
        let files: Vec<_> = ops
            .iter()
            .filter_map(|op| match op {
                PlannedRemotePullNode::DownloadFile {
                    local_dest,
                    display_name,
                    ..
                } => Some(normalized_relative_path(root, local_dest, display_name)),
                PlannedRemotePullNode::CreateDir { .. } => None,
            })
            .collect();
        self.emit_folder_progress(id, true, Some(&files));
    }

    fn ensure_min_total(&mut self, min_total: u64) {
        if min_total > self.planned_bytes {
            self.planned_bytes = min_total;
        }
    }

    fn emit_active(&mut self, force: bool) {
        if !self.enabled {
            return;
        }
        let now = std::time::Instant::now();
        if !force
            && let Some(prev) = self.last_emit
            && now.duration_since(prev) < std::time::Duration::from_millis(120)
        {
            return;
        }
        self.last_emit = Some(now);
        if let Some(id) = self.transfer_id.as_deref() {
            self.emit_folder_progress(id, true, None);
            return;
        }
        let effective_total = self.planned_bytes.max(self.transferred_bytes);
        let _ = self.window.emit(
            "remote-drag-download-progress",
            serde_json::json!({
                "active": true,
                "host_id": self.host_id,
                "phase": self.phase,
                "done_count": self.done_files,
                "total_count": self.total_files.max(1),
                "transferred_bytes": self.transferred_bytes,
                "total_bytes": effective_total,
                "active_file_name": self.active_file_name,
            }),
        );
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if !self.enabled {
            return;
        }
        if let Some(id) = self.transfer_id.as_deref() {
            self.emit_folder_progress(id, false, None);
            return;
        }
        let final_total = self.transferred_bytes.max(self.planned_bytes);
        let _ = self.window.emit(
            "remote-drag-download-progress",
            serde_json::json!({
                "active": false,
                "host_id": self.host_id,
                "phase": self.phase,
                "done_count": self.done_files,
                "total_count": self.total_files.max(1),
                "transferred_bytes": self.transferred_bytes,
                "total_bytes": final_total,
                "active_file_name": "",
            }),
        );
    }
}

impl Drop for RemoteDragProgressGuard<'_> {
    fn drop(&mut self) {
        self.finish();
    }
}

struct ExecutedRemotePull {
    downloaded_files: Vec<(PathBuf, String)>,
    total_bytes: u64,
}

fn normalized_relative_path(dest_root: &Path, local_dest: &Path, fallback_name: &str) -> String {
    local_dest
        .strip_prefix(dest_root)
        .ok()
        .map(|p| {
            p.components()
                .filter_map(|c| match c {
                    std::path::Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("/")
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_name.to_owned())
}

/// Only remove directories this run successfully created, and only while empty.
/// Completed files must survive a later cancellation or connection loss.
#[derive(Default)]
struct CreatedPullDirs(Vec<PathBuf>);

impl Drop for CreatedPullDirs {
    fn drop(&mut self) {
        for dir in self.0.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

async fn execute_remote_tree_pull(
    client: &KrpRemoteClient,
    tid: &str,
    dest_root: &Path,
    ops: Vec<PlannedRemotePullNode>,
    max_total_bytes: Option<u64>,
    progress: &mut RemoteDragProgressGuard<'_>,
    control: Option<&TransferControl>,
) -> Result<ExecutedRemotePull, String> {
    let mut total_bytes: u64 = 0;
    let mut done_files: usize = 0;
    let mut downloaded_files = Vec::new();

    let mut created = CreatedPullDirs::default();
    progress.emit_folder_plan(dest_root, &ops);
    let count = ops.len();
    for (index, op) in ops.into_iter().enumerate() {
        let last = index + 1 == count;
        if let Some(control) = control {
            control.checkpoint().await?;
        }
        match op {
            PlannedRemotePullNode::CreateDir { local_dir } => {
                if last && let Some(control) = control {
                    control.begin_commit().await?;
                }
                if progress.transfer_id.is_some() {
                    // Another task may have taken this path while planning was paused.
                    // Never merge an in-progress directory into its destination.
                    std::fs::create_dir(&local_dir).map_err(|e| e.to_string())?;
                    created.0.push(local_dir);
                } else {
                    std::fs::create_dir_all(&local_dir).map_err(|e| e.to_string())?;
                }
            }
            PlannedRemotePullNode::DownloadFile {
                remote_path,
                local_dest,
                display_name,
            } => {
                if let Some(parent) = local_dest.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let bytes_before_file = total_bytes;
                progress.done_files = done_files;
                progress.transferred_bytes = bytes_before_file;
                progress.active_file_name = display_name.clone();
                progress.emit_active(true);

                let (_saved, bytes) = client
                    .download_file_controlled(
                        tid,
                        &remote_path,
                        DownloadDestination::TreeEntry { path: &local_dest, last },
                        control,
                        &mut |file_done_bytes, file_total| {
                            progress.ensure_min_total(bytes_before_file.saturating_add(file_total));
                            progress.transferred_bytes =
                                bytes_before_file.saturating_add(file_done_bytes);
                            progress.emit_active(false);
                        },
                    )
                    .await?;
                total_bytes = total_bytes.saturating_add(bytes);
                if let Some(limit) = max_total_bytes
                    && total_bytes > limit
                {
                    let _ = std::fs::remove_file(&local_dest);
                    return Err(
                        "远程剪贴板文件总大小超过 200 MiB 上限，请改用文件管理器传输".to_owned(),
                    );
                }
                done_files += 1;
                progress.done_files = done_files;
                progress.transferred_bytes = total_bytes;
                progress.emit_active(true);

                let rel_path = normalized_relative_path(dest_root, &local_dest, &display_name);
                downloaded_files.push((local_dest, rel_path));
            }
        }
    }

    created.0.clear();
    Ok(ExecutedRemotePull {
        downloaded_files,
        total_bytes,
    })
}

#[cfg(target_os = "android")]
async fn android_export_clipboard_files_to_downloads(
    app: AppHandle,
    files: Vec<(PathBuf, String)>,
    session_dir: PathBuf,
) -> Result<(Vec<String>, String, u64), String> {
    if files.is_empty() {
        let _ = tokio::task::spawn_blocking(move || {
            if session_dir.exists() {
                let _ = std::fs::remove_dir_all(&session_dir);
            }
        })
        .await;
        return Ok((Vec::new(), "Download/KuKuRemote".to_owned(), 0));
    }
    let payload_files: Vec<serde_json::Value> = files
        .into_iter()
        .map(|(local_path, rel_path)| {
            serde_json::json!({
                "localPath": local_path.to_string_lossy().into_owned(),
                "relativePath": rel_path,
            })
        })
        .collect();
    let payload = serde_json::json!({ "files": payload_files });
    tokio::task::spawn_blocking(move || {
        use tauri::Manager;
        #[cfg(feature = "role-controller")]
        let res: serde_json::Value = {
            let handle = app
                .try_state::<crate::KukuAndroidControllerHandle>()
                .ok_or_else(|| "KukuAndroidControllerHandle unavailable".to_owned())?;
            handle
                .0
                .run_mobile_plugin("exportFilesToDownloadsAndClipboard", payload)
                .map_err(|e| e.to_string())?
        };
        #[cfg(all(feature = "role-agent", not(feature = "role-controller")))]
        let res: serde_json::Value = {
            let handle = app
                .try_state::<crate::KukuAndroidAgentHandle>()
                .ok_or_else(|| "KukuAndroidAgentHandle unavailable".to_owned())?;
            handle
                .0
                .run_mobile_plugin("exportFilesToDownloadsAndClipboard", payload)
                .map_err(|e| e.to_string())?
        };
        #[cfg(not(any(feature = "role-controller", feature = "role-agent")))]
        let res: serde_json::Value = {
            let _ = (app, payload);
            return Err("Android role plugin unavailable".to_owned());
        };
        if session_dir.exists() {
            let _ = std::fs::remove_dir_all(&session_dir);
        }
        let display_paths: Vec<String> = res
            .get("displayPaths")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
        let saved_dir = res
            .get("savedDir")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("Download/KuKuRemote")
            .to_owned();
        let seq = res.get("seq").and_then(|v| v.as_u64()).unwrap_or(0);
        Ok((display_paths, saved_dir, seq))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(target_os = "ios")]
async fn ios_export_clipboard_files_to_documents(
    docs_dir: PathBuf,
    files: Vec<(PathBuf, String)>,
    session_dir: PathBuf,
) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
        let root = docs_dir.join("KuKuRemote");
        std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
        let mut saved_paths = Vec::with_capacity(files.len());
        let mut used_by_dir: std::collections::HashMap<PathBuf, HashSet<String>> =
            std::collections::HashMap::new();
        for (src_path, rel_path) in files {
            if !src_path.is_file() {
                continue;
            }
            let rel_clean = rel_path.replace('\\', "/");
            let segments: Vec<&str> = rel_clean
                .split('/')
                .map(str::trim)
                .filter(|s| !s.is_empty() && *s != "." && *s != "..")
                .collect();
            let (target_dir, leaf_name) = if segments.is_empty() {
                let fallback = src_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("kuku_file");
                (root.clone(), fallback.to_owned())
            } else {
                let mut dir = root.clone();
                for seg in &segments[..segments.len() - 1] {
                    dir.push(seg);
                }
                (dir, segments[segments.len() - 1].to_owned())
            };
            std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
            let used = used_by_dir.entry(target_dir.clone()).or_default();
            let dest_path = allocate_non_clobbering_dest(&target_dir, &leaf_name, used);
            if std::fs::rename(&src_path, &dest_path).is_err() {
                std::fs::copy(&src_path, &dest_path).map_err(|e| e.to_string())?;
                let _ = std::fs::remove_file(&src_path);
            }
            saved_paths.push(dest_path.to_string_lossy().into_owned());
        }
        if session_dir.exists() {
            let _ = std::fs::remove_dir_all(&session_dir);
        }
        Ok(saved_paths)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command(async)]
pub fn sync_remote_clipboard_files_to_local<'a>(
    window: tauri::WebviewWindow,
    app: AppHandle,
    state: State<'a, RemoteAppState>,
    host_id: Option<String>,
    target_id: Option<String>,
    remote_paths: Vec<String>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<SyncRemoteClipboardResult, String>> + Send + 'a>,
> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        let mut unique_paths = Vec::new();
        let mut seen = HashSet::new();
        for rp in remote_paths {
            let trimmed = rp.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
                continue;
            }
            unique_paths.push(trimmed.to_owned());
            if unique_paths.len() >= MAX_CLIPBOARD_SYNC_FILES {
                break;
            }
        }
        if unique_paths.is_empty() {
            return Ok(SyncRemoteClipboardResult {
                staged_paths: Vec::new(),
                total_bytes: 0,
                seq: 0,
                saved_dir: None,
            });
        }

        let cache_root = state.data_dir.join("clipboard-cache");
        let session_dir = cache_root.join(sanitize_cache_segment(&format!(
            "{}_{}",
            client.host_id, tid
        )));
        let mut progress = RemoteDragProgressGuard::new(
            &window,
            &client.host_id,
            true,
            unique_paths.len(),
            0,
        );
        progress.emit_active(true);

        let (top_level_paths, ops, planned_bytes, total_files) = plan_remote_tree_pull(
            &client,
            &tid,
            &unique_paths,
            &session_dir,
            MAX_CLIPBOARD_SYNC_BYTES,
            false,
            None,
        )
        .await?;

        if top_level_paths.is_empty() || ops.is_empty() {
            progress.finish();
            return Ok(SyncRemoteClipboardResult {
                staged_paths: Vec::new(),
                total_bytes: 0,
                seq: 0,
                saved_dir: None,
            });
        }

        let cache_root_prep = cache_root.clone();
        let session_dir_prep = session_dir.clone();
        tokio::task::spawn_blocking(move || {
            let _ = std::fs::create_dir_all(&cache_root_prep);
            prune_clipboard_cache_root(&cache_root_prep, Some(&session_dir_prep));
            if session_dir_prep.exists() {
                let _ = std::fs::remove_dir_all(&session_dir_prep);
            }
            std::fs::create_dir_all(&session_dir_prep).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;

        let show_progress = planned_bytes > 0 || total_files >= 1;
        if show_progress {
            progress.set_planned(total_files, planned_bytes);
        } else {
            progress.finish();
            progress.set_disabled();
        }

        let pulled = execute_remote_tree_pull(
            &client,
            &tid,
            &session_dir,
            ops,
            Some(MAX_CLIPBOARD_SYNC_BYTES),
            &mut progress,
            None,
        )
        .await?;
        let total_bytes = pulled.total_bytes;

        #[cfg(target_os = "android")]
        let (staged_paths, seq, saved_dir) = {
            let _ = top_level_paths;
            let (display_paths, dir_label, s) = android_export_clipboard_files_to_downloads(
                app.clone(),
                pulled.downloaded_files,
                session_dir,
            )
            .await?;
            (display_paths, s, Some(dir_label))
        };

        #[cfg(target_os = "ios")]
        let (staged_paths, seq, saved_dir) = {
            let _ = top_level_paths;
            let docs_dir = default_local_home_dir(&state);
            let saved_paths = ios_export_clipboard_files_to_documents(
                docs_dir,
                pulled.downloaded_files,
                session_dir,
            )
            .await?;
            (saved_paths, 0u64, Some("Documents/KuKuRemote".to_owned()))
        };

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let (staged_paths, seq, saved_dir) = {
            let _ = (&pulled.downloaded_files, &session_dir);
            let paths: Vec<String> = top_level_paths
                .into_iter()
                .filter(|p| std::path::Path::new(p).exists())
                .collect();
            let s = if paths.is_empty() {
                0
            } else {
                let s = write_local_clipboard_files_blocking(paths.clone()).await?;
                record_suppressed_clipboard_echo(&paths, None, s, Some(client.host_id.clone()));
                emit_local_clipboard_changed(&app, s, Some(client.host_id.clone()), "files");
                s
            };
            (paths, s, None)
        };

        progress.finish();

        let _ = app.emit(
            "remote-clipboard-synced-to-local",
            serde_json::json!({
                "host_id": client.host_id,
                "target_id": tid,
                "staged_paths": staged_paths,
                "total_bytes": total_bytes,
                "seq": seq,
                "saved_dir": saved_dir,
            }),
        );

        Ok(SyncRemoteClipboardResult {
            staged_paths,
            total_bytes,
            seq,
            saved_dir,
        })
    })
}

#[tauri::command]
pub async fn resolve_remote_drop_target(
    host_id: Option<String>,
    target_id: Option<String>,
    norm_x: u16,
    norm_y: u16,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::ResolvedDropTarget, String> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        client.resolve_drop_target(&tid, norm_x, norm_y).await
    })
    .await
}

#[tauri::command]
pub async fn inspect_remote_active_drag(
    host_id: Option<String>,
    target_id: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteActiveDragDto, String> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        let bundle = client.inspect_active_file_drag(&tid).await?;
        Ok(RemoteActiveDragDto {
            active: bundle.active,
            files: bundle
                .files
                .into_iter()
                .map(|f| RemoteClipboardFileDto {
                    name: f.name,
                    remote_path: f.remote_path,
                    size_bytes: f.size_bytes,
                    is_dir: f.is_dir,
                })
                .collect(),
            seq: bundle.seq,
        })
    })
    .await
}

#[tauri::command(async)]
pub fn pull_remote_drag_files_to_local<'a>(
    window: tauri::WebviewWindow,
    state: State<'a, RemoteAppState>,
    host_id: Option<String>,
    target_id: Option<String>,
    remote_paths: Vec<String>,
    local_dir: Option<String>,
    transfer_id: Option<String>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<SyncRemoteClipboardResult, String>> + Send + 'a>,
> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        let mut unique_paths = Vec::new();
        let mut seen = HashSet::new();
        for rp in remote_paths {
            let trimmed = rp.trim();
            if trimmed.is_empty() || !seen.insert(trimmed.to_owned()) {
                continue;
            }
            unique_paths.push(trimmed.to_owned());
            if unique_paths.len() >= MAX_CLIPBOARD_SYNC_FILES {
                break;
            }
        }
        if unique_paths.is_empty() {
            return Ok(SyncRemoteClipboardResult {
                staged_paths: Vec::new(),
                total_bytes: 0,
                seq: 0,
                saved_dir: None,
            });
        }

        let dest_root = if let Some(ref custom_dir) = local_dir
            && !custom_dir.trim().is_empty()
        {
            resolve_local_browse_dir(Some(custom_dir.trim()), &state)
        } else {
            resolve_local_browse_dir(Some("@downloads"), &state).join("KukuShare")
        };
        std::fs::create_dir_all(&dest_root).map_err(|e| e.to_string())?;

        let id = resolve_transfer_id(transfer_id.clone());
        let mut task = TransferRegistration::start(&window, &id, &client)?;
        let mut progress = RemoteDragProgressGuard::new(
            &window,
            &client.host_id,
            true,
            unique_paths.len(),
            0,
        )
        .with_transfer_id(transfer_id);
        progress.emit_active(true);

        let plan = plan_remote_tree_pull(
            &client,
            &tid,
            &unique_paths,
            &dest_root,
            MAX_DROP_BATCH_BYTES,
            true,
            Some(&task.control),
        )
        .await;
        let (top_level_paths, ops, planned_bytes, total_files) = task.check(plan)?;

        let show_progress = planned_bytes > 0 || total_files >= 1;
        if show_progress {
            progress.set_planned(total_files, planned_bytes);
        } else {
            progress.finish();
            progress.set_disabled();
        }
        let result = execute_remote_tree_pull(
            &client,
            &tid,
            &dest_root,
            ops,
            None,
            &mut progress,
            Some(&task.control),
        )
        .await;
        let pulled = task.check(result)?;
        let _ = &pulled.downloaded_files;
        let total_bytes = pulled.total_bytes;
        progress.finish();

        let staged_paths: Vec<String> = top_level_paths
            .into_iter()
            .filter(|p| std::path::Path::new(p).exists())
            .collect();
        let seq = if progress.transfer_id.is_some() || staged_paths.is_empty() {
            0
        } else {
            match write_local_clipboard_files_blocking(staged_paths.clone()).await {
                Ok(s) => {
                    record_suppressed_clipboard_echo(
                        &staged_paths,
                        None,
                        s,
                        Some(client.host_id.clone()),
                    );
                    s
                }
                Err(_) => 0,
            }
        };

        Ok(SyncRemoteClipboardResult {
            staged_paths,
            total_bytes,
            seq,
            saved_dir: None,
        })
    })
}

fn start_native_file_drag_fut(
    window: tauri::WebviewWindow,
    local_paths: Vec<String>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send>> {
    Box::pin(async move {
        let cleaned: Vec<String> = local_paths
            .into_iter()
            .map(|p| p.trim().to_owned())
            .filter(|p| !p.is_empty() && std::path::Path::new(p).exists())
            .collect();
        if cleaned.is_empty() {
            return Ok(false);
        }
        #[cfg(target_os = "macos")]
        {
            let ns_win = window.ns_window().map_err(|e| e.to_string())? as usize;
            let (tx, rx) = tokio::sync::oneshot::channel();
            window
                .run_on_main_thread(move || {
                    let res =
                        crate::desktop_host::start_native_outbound_file_drag(ns_win, &cleaned);
                    let _ = tx.send(res);
                })
                .map_err(|e| e.to_string())?;
            rx.await.map_err(|e| e.to_string())?
        }
        #[cfg(target_os = "windows")]
        {
            let hwnd = window.hwnd().map_err(|e| e.to_string())?.0 as usize;
            let (tx, rx) = tokio::sync::oneshot::channel();
            window
                .run_on_main_thread(move || {
                    let res = crate::desktop_host::start_native_outbound_file_drag(hwnd, &cleaned);
                    let _ = tx.send(res);
                })
                .map_err(|e| e.to_string())?;
            rx.await.map_err(|e| e.to_string())?
        }
        #[cfg(not(any(target_os = "macos", target_os = "windows")))]
        {
            let _ = window;
            Ok(false)
        }
    })
}

#[tauri::command(async)]
pub fn start_native_file_drag(
    window: tauri::WebviewWindow,
    local_paths: Vec<String>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<bool, String>> + Send>> {
    start_native_file_drag_fut(window, local_paths)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_macos_bundle_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "app"
            | "appex"
            | "pkg"
            | "mpkg"
            | "workflow"
            | "prefpane"
            | "plugin"
            | "bundle"
            | "framework"
            | "xpc"
            | "kext"
            | "action"
            | "saver"
            | "scptd"
    )
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macos_reveal_args(path: &Path, open_folder: bool) -> Vec<std::ffi::OsString> {
    let mut args = Vec::with_capacity(3);
    if !open_folder || is_macos_bundle_path(path) {
        args.push(std::ffi::OsString::from("-R"));
    } else {
        args.push(std::ffi::OsString::from("-a"));
        args.push(std::ffi::OsString::from("Finder"));
    }
    args.push(path.as_os_str().to_os_string());
    args
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn format_windows_explorer_raw_arg(path_str: &str, open_folder: bool) -> Result<String, String> {
    if path_str.is_empty()
        || path_str
            .chars()
            .any(|c| c == '"' || c == '\0' || c.is_control())
    {
        return Err("本地路径包含非法字符".to_owned());
    }
    let norm = path_str.replace('/', "\\");
    if open_folder {
        Ok(format!("\"{norm}\""))
    } else {
        Ok(format!("/select,\"{norm}\""))
    }
}

#[tauri::command]
pub async fn reveal_local_path_in_folder(
    local_path: String,
    open_directory: Option<bool>,
) -> Result<(), String> {
    Box::pin(async move {
        tokio::task::spawn_blocking(move || {
            let path = PathBuf::from(local_path);
            let mut p = path.as_path();
            if !p.is_absolute() {
                return Err("本地路径无效".to_owned());
            }
            // A pending download has only a destination directory. Never launch a file in its place.
            let mut open_folder = open_directory.unwrap_or(false);
            if !p.exists() {
                p = p.parent().ok_or_else(|| "本地文件或目录不存在".to_owned())?;
                open_folder = true;
            }
            if open_folder && !p.is_dir() {
                return Err("本地目录不存在".to_owned());
            }
            #[cfg(target_os = "macos")]
            {
                let args = macos_reveal_args(p, open_folder);
                std::process::Command::new("/usr/bin/open")
                    .args(&args)
                    .spawn()
                    .map_err(|e| e.to_string())?;
            }
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                let raw_arg = format_windows_explorer_raw_arg(&p.to_string_lossy(), open_folder)?;
                let mut cmd = std::process::Command::new("explorer.exe");
                cmd.raw_arg(raw_arg);
                cmd.spawn().map_err(|e| e.to_string())?;
            }
            #[cfg(target_os = "linux")]
            {
                let target_dir = if p.is_dir() { p } else { p.parent().unwrap_or(p) };
                let _ = std::process::Command::new("xdg-open")
                    .arg(target_dir)
                    .spawn()
                    .map_err(|e| e.to_string())?;
            }
            Ok::<(), String>(())
        })
        .await
        .map_err(|e| e.to_string())?
    })
    .await
}

#[tauri::command]
pub async fn capture_target_thumbnail(
    host_id: String,
    target_id: String,
    max_width: Option<u32>,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let client = get_client(&state, &host_id)?;
    client
        .capture_thumbnail(&target_id, max_width.unwrap_or(384))
        .await
}

#[tauri::command]
pub async fn capture_target_thumbnail_if_changed(
    host_id: String,
    target_id: String,
    max_width: Option<u32>,
    known_dhash_hex: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ops::WallThumbnailCaptureResult, String> {
    let st = state.inner();
    Box::pin(async move {
        kuku_remote_backend::ops::capture_target_thumbnail_if_changed(
            &host_id,
            &target_id,
            max_width.unwrap_or(384),
            known_dhash_hex,
            st,
        )
        .await
    })
    .await
}

#[tauri::command]
pub async fn list_remote_apps(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<RemoteAppEntry>, String> {
    let client = get_client(&state, &host_id)?;
    client.list_apps(&target_id).await
}

#[tauri::command]
pub async fn launch_remote_app(
    host_id: String,
    target_id: String,
    package_name: String,
    auto_start: bool,
    orientation: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    let _ = client
        .call_rpc(
            KrpRpcRequest::LaunchApp {
                target_id,
                package_name,
                auto_start,
                orientation,
            },
            75,
        )
        .await?;
    Ok(())
}

/// Cold-boot pipeline invoked when a user clicks a desktop/home-screen app shortcut (`docs/08` §7.3).
/// Attempts fast direct P2P first (~800ms) with strict same-account identity, then falls back
/// seamlessly via `smart_connect_mesh_node` (WAN PunchHole / local Self-Hosted Relay / Official Relay).
#[tauri::command]
pub async fn ensure_remote_app_ready(
    launch: RemoteAppLaunchUri,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    Box::pin(ensure_remote_app_ready_inner(launch, state, app)).await
}

async fn ensure_remote_app_ready_inner(
    launch: RemoteAppLaunchUri,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<ConnectedHostView, String> {
    if launch.host.trim() == state.device_id {
        return Err("self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into());
    }
    kuku_remote_backend::ops::ensure_not_circular_control_target(&state, &launch.host)?;
    let existing = get_client(&state, &launch.host).ok();
    let client = match existing {
        Some(c) if c.is_connected() => c,
        _ => {
            ensure_active_cloud_lease_synced(&state);
            let bookmark = state
                .bookmarks
                .read()
                .ok()
                .and_then(|list| list.iter().find(|b| b.host_id == launch.host).cloned());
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

            let addr_opt = launch
                .addr
                .clone()
                .or_else(|| bookmark.as_ref().map(|b| b.addr.clone()))
                .filter(|s| s.contains(':'));
            let pin = bookmark.and_then(|b| b.security_pin);

            let local_client_name = crate::resolve_local_device_name(&state.data_dir);
            let mut direct_conn = None;
            if let Some(ref addr) = addr_opt
                && let Ok(Ok(c)) = tokio::time::timeout(
                    std::time::Duration::from_millis(800),
                    KrpRemoteClient::connect_with_account(
                        addr,
                        &local_client_name,
                        current_os_label(),
                        pin.clone(),
                        token_opt.clone(),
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
            } else if let (Some(url), Some(tok)) = (url_opt, token_opt) {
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
                let first_sh = resolve_preferred_self_hosted_relay(&state, None);
                let (c, _) = core_smart_connect(
                    Some(&cloud),
                    Some(&tok),
                    uid_opt.as_deref(),
                    &state.device_id,
                    &local_client_name,
                    current_os_label(),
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
                    &local_client_name,
                    current_os_label(),
                    pin,
                    None,
                    uid_opt,
                )
                .await?
            };
            #[cfg(not(feature = "cloud"))]
            let connected = if let Some(c) = direct_conn {
                let _ = (&url_opt, &token_opt);
                c
            } else {
                let _ = (&url_opt, &token_opt);
                let fallback_addr = addr_opt.unwrap_or_else(|| launch.host.clone());
                KrpRemoteClient::connect_with_account(
                    &fallback_addr,
                    &local_client_name,
                    current_os_label(),
                    pin,
                    None,
                    uid_opt,
                )
                .await?
            };

            if connected.host_id == state.device_id {
                connected.disconnect();
                return Err(
                    "self_connection_forbidden: 不能远程连接本机自身（已自动拦截自连死循环）".into(),
                );
            }
            if let Err(err) = kuku_remote_backend::ops::ensure_not_circular_control_target(
                &state,
                &connected.host_id,
            ) {
                connected.disconnect();
                return Err(err);
            }
            state.record_authorized_session_lease(&connected, None, None, None, None);
            install_connected_client(&state, &app, &connected);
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

    Ok(build_connected_host_view(
        &client,
        client.active_addr(),
        client.is_connected(),
        client.active_transport_kind(),
        client.cached_policy(),
    ))
}

#[tauri::command]
pub fn stage_local_package_chunk(
    window: tauri::WebviewWindow,
    upload_id: String,
    file_name: String,
    chunk: Vec<u8>,
    reset: bool,
    disposable: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    use std::io::Write;
    let safe_id: String = upload_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    let base_name = std::path::Path::new(&file_name)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("package.apk");
    let safe_name: String = base_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    if safe_id.is_empty() {
        return Err("invalid upload_id".into());
    }
    if disposable.unwrap_or(false) {
        return window.state::<TransferRegistry>().stage_chunk(
            (window.label().to_owned(), safe_id),
            &state.data_dir,
            &safe_name,
            &chunk,
            reset,
        );
    }
    let dir = state.data_dir.join("uploads").join(&safe_id);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(&safe_name);
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(reset)
        .append(!reset)
        .open(&dest)
        .map_err(|e| e.to_string())?;
    f.write_all(&chunk).map_err(|e| e.to_string())?;
    Ok(dest.to_string_lossy().into_owned())
}

/// Inspects a local `.apk` or `.apks` file in 100% pure Rust (`crates/kuku-apk`, 0 external tools).
#[tauri::command]
pub async fn inspect_local_package(path: String) -> Result<LocalPackagePreview, String> {
    let p = PathBuf::from(&path);
    let meta = tokio::task::spawn_blocking(move || kuku_apk::inspect_package_file(&p))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())?;

    let icon_data_url = match (&meta.icon_bytes, &meta.icon_mime) {
        (Some(bytes), Some(mime)) => Some(format!("data:{mime};base64,{}", base64_encode(bytes))),
        _ => None,
    };

    Ok(LocalPackagePreview {
        path,
        file_name: meta.file_name,
        size_bytes: meta.size_bytes,
        sha256: meta.sha256,
        is_split_bundle: meta.is_split_bundle,
        split_count: meta.split_count,
        package_name: meta.package_name,
        app_label: meta.app_label,
        version_name: meta.version_name,
        native_abis: meta.native_abis,
        arm64_compatible: meta.arm64_compatible,
        is_game: meta.is_game,
        recommended_orientation: meta.recommended_orientation,
        icon_data_url,
    })
}

#[derive(Clone, serde::Serialize)]
struct RemoteFileTransferProgressEvent<'a> {
    transfer_id: &'a str,
    host_id: &'a str,
    direction: &'a str,
    phase: &'a str,
    transferred_bytes: u64,
    total_bytes: u64,
    active: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder_files: Option<&'a [String]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    folder_done: Option<usize>,
}

#[allow(clippy::too_many_arguments)]
fn emit_file_transfer_progress(
    window: &tauri::WebviewWindow,
    transfer_id: &str,
    host_id: &str,
    direction: &str,
    phase: &str,
    transferred_bytes: u64,
    total_bytes: u64,
    active: bool,
) {
    let _ = window.emit(
        "remote-file-transfer-progress",
        RemoteFileTransferProgressEvent {
            transfer_id,
            host_id,
            direction,
            phase,
            transferred_bytes,
            total_bytes,
            active,
            folder_files: None,
            folder_done: None,
        },
    );
}

struct FileTransferProgressGuard<'a> {
    window: &'a tauri::WebviewWindow,
    transfer_id: &'a str,
    host_id: &'a str,
    direction: &'a str,
    started_at: std::time::Instant,
    last_emit_ms: std::sync::atomic::AtomicU64,
    last_transferred: std::sync::atomic::AtomicU64,
    total_bytes: std::sync::atomic::AtomicU64,
    finished: std::sync::atomic::AtomicBool,
}

impl<'a> FileTransferProgressGuard<'a> {
    fn new(
        window: &'a tauri::WebviewWindow,
        transfer_id: &'a str,
        host_id: &'a str,
        direction: &'a str,
    ) -> Self {
        Self {
            window,
            transfer_id,
            host_id,
            direction,
            started_at: std::time::Instant::now(),
            last_emit_ms: std::sync::atomic::AtomicU64::new(0),
            last_transferred: std::sync::atomic::AtomicU64::new(0),
            total_bytes: std::sync::atomic::AtomicU64::new(0),
            finished: std::sync::atomic::AtomicBool::new(false),
        }
    }

    fn on_progress(&self, done: u64, total: u64) {
        use std::sync::atomic::Ordering;
        self.last_transferred.store(done, Ordering::Relaxed);
        self.total_bytes.store(total, Ordering::Relaxed);
        let now_ms = self.started_at.elapsed().as_millis().max(1) as u64;
        let is_prepare = done == 0;
        let is_complete = total > 0 && done >= total;
        if !is_prepare && !is_complete {
            let prev_ms = self.last_emit_ms.load(Ordering::Relaxed);
            if prev_ms > 0 && now_ms.saturating_sub(prev_ms) < 100 {
                return;
            }
        }
        self.last_emit_ms.store(now_ms, Ordering::Relaxed);
        let phase = if is_prepare { "preparing" } else { "transferring" };
        emit_file_transfer_progress(
            self.window,
            self.transfer_id,
            self.host_id,
            self.direction,
            phase,
            done,
            total,
            true,
        );
    }

    fn finish(&self, final_transferred: Option<u64>) {
        use std::sync::atomic::Ordering;
        if self.finished.swap(true, Ordering::AcqRel) {
            return;
        }
        let total = self.total_bytes.load(Ordering::Relaxed);
        let transferred =
            final_transferred.unwrap_or_else(|| self.last_transferred.load(Ordering::Relaxed));
        emit_file_transfer_progress(
            self.window,
            self.transfer_id,
            self.host_id,
            self.direction,
            "transferring",
            transferred,
            total.max(transferred),
            false,
        );
    }
}

impl Drop for FileTransferProgressGuard<'_> {
    fn drop(&mut self) {
        self.finish(None);
    }
}

fn resolve_transfer_id(transfer_id: Option<String>) -> String {
    transfer_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string())
}

/// Uploads and installs a local `.apk` or `.apks` onto a remote `KuKuVM` VM or physical Android phone.
#[tauri::command(async)]
pub fn install_local_package_to_remote<'a>(
    window: tauri::WebviewWindow,
    host_id: String,
    target_id: String,
    package_path: String,
    auto_launch: bool,
    transfer_id: Option<String>,
    state: State<'a, RemoteAppState>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<RemoteInstallOutcome, String>> + Send + 'a>,
> {
    Box::pin(install_local_package_to_remote_inner(
        window,
        host_id,
        target_id,
        package_path,
        auto_launch,
        transfer_id,
        state,
    ))
}

async fn install_local_package_to_remote_inner(
    window: tauri::WebviewWindow,
    host_id: String,
    target_id: String,
    package_path: String,
    auto_launch: bool,
    transfer_id: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteInstallOutcome, String> {
    let client = get_client(&state, &host_id)?;
    let tid = resolve_transfer_id(transfer_id);
    let progress = FileTransferProgressGuard::new(&window, &tid, &client.host_id, "upload");
    let mut on_progress = |done: u64, total: u64| progress.on_progress(done, total);
    let path = PathBuf::from(&package_path);
    let (package_name, detail, instant_dedup_hit) = client
        .upload_and_install_package_with_progress(&path, &target_id, auto_launch, Some(&mut on_progress))
        .await?;
    progress.finish(None);
    Ok(RemoteInstallOutcome {
        package_name,
        detail,
        instant_dedup_hit,
    })
}

/// Streams any local file to a remote `KuKuVM` VM or physical Android phone's directory.
#[tauri::command(async)]
pub fn push_local_file_to_remote<'a>(
    window: tauri::WebviewWindow,
    host_id: String,
    target_id: String,
    file_path: String,
    dest_dir: Option<String>,
    transfer_id: Option<String>,
    state: State<'a, RemoteAppState>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<RemoteInstallOutcome, String>> + Send + 'a>,
> {
    Box::pin(push_local_file_to_remote_inner(
        window,
        host_id,
        target_id,
        file_path,
        dest_dir,
        transfer_id,
        state,
    ))
}

async fn push_local_file_to_remote_inner(
    window: tauri::WebviewWindow,
    host_id: String,
    target_id: String,
    file_path: String,
    dest_dir: Option<String>,
    transfer_id: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteInstallOutcome, String> {
    let client = get_client(&state, &host_id)?;
    let tid = resolve_transfer_id(transfer_id);
    let mut task = TransferRegistration::start(&window, &tid, &client)?;
    let progress = FileTransferProgressGuard::new(&window, &tid, &client.host_id, "upload");
    let mut on_progress = |done: u64, total: u64| progress.on_progress(done, total);
    let path = PathBuf::from(&file_path);
    let result = client
        .upload_file_controlled(
            &path,
            &target_id,
            dest_dir.as_deref(),
            &task.control,
            &mut on_progress,
        )
        .await;
    let (detail, instant_dedup_hit) = task.check(result)?;
    progress.finish(None);
    Ok(RemoteInstallOutcome {
        package_name: None,
        detail,
        instant_dedup_hit,
    })
}

fn default_local_home_dir(state: &RemoteAppState) -> PathBuf {
    #[cfg(target_os = "ios")]
    {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let docs = home.join("Documents");
            let _ = std::fs::create_dir_all(docs.join("Downloads"));
            if docs.is_dir() {
                return docs;
            }
        }
        let fallback = state.data_dir.join("Documents");
        let _ = std::fs::create_dir_all(fallback.join("Downloads"));
        fallback
    }
    #[cfg(not(target_os = "ios"))]
    {
        #[cfg(target_os = "android")]
        {
            for candidate in [
                "/storage/emulated/0/Download",
                "/storage/emulated/0",
                "/sdcard/Download",
                "/sdcard",
            ] {
                let p = PathBuf::from(candidate);
                if p.is_dir() && std::fs::read_dir(&p).is_ok() {
                    return p;
                }
            }
        }
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| state.data_dir.clone())
    }
}

fn resolve_local_browse_dir(path: Option<&str>, state: &RemoteAppState) -> PathBuf {
    let home = default_local_home_dir(state);
    match path.map(str::trim).filter(|s| !s.is_empty()) {
        None | Some("@home") => home,
        Some("@downloads") => {
            #[cfg(target_os = "android")]
            {
                for candidate in ["/storage/emulated/0/Download", "/sdcard/Download"] {
                    let p = PathBuf::from(candidate);
                    if p.is_dir() && std::fs::read_dir(&p).is_ok() {
                        return p;
                    }
                }
            }
            let dl = home.join("Downloads");
            if dl.is_dir() { dl } else { home }
        }
        Some("@desktop") => {
            let dt = home.join("Desktop");
            if dt.is_dir() { dt } else { home }
        }
        Some(raw) => PathBuf::from(raw),
    }
}

/// Lists local files & folders for the RustDesk-style left file pane.
#[tauri::command]
pub async fn list_local_files(
    path: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteFilesListing, String> {
    if cfg!(target_os = "windows")
        && path
            .as_deref()
            .is_some_and(|p| matches!(p.trim(), "@drives" | "/@drives"))
    {
        return tokio::task::spawn_blocking(move || {
            let mut entries = Vec::new();
            for letter in b'A'..=b'Z' {
                let drive = format!("{}:\\", letter as char);
                if PathBuf::from(&drive).is_dir() {
                    entries.push(RemoteFileEntry {
                        name: format!("{}:", letter as char),
                        path: drive,
                        is_dir: true,
                        size_bytes: 0,
                        modified_ms: 0,
                    });
                }
            }
            Ok(RemoteFilesListing {
                target_id: "local".into(),
                current_path: "@drives".into(),
                parent_path: None,
                entries,
            })
        })
        .await
        .map_err(|e| e.to_string())?;
    }
    let target_dir = resolve_local_browse_dir(path.as_deref(), &state);
    tokio::task::spawn_blocking(move || {
        let raw_canonical = std::fs::canonicalize(&target_dir).unwrap_or(target_dir);
        #[cfg(target_os = "windows")]
        let canonical = {
            let s = raw_canonical.to_string_lossy();
            PathBuf::from(s.strip_prefix(r"\\?\").unwrap_or(&s))
        };
        #[cfg(not(target_os = "windows"))]
        let canonical = raw_canonical;

        let rd = std::fs::read_dir(&canonical)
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
            .map(|p| p.to_string_lossy().into_owned())
            .or_else(|| {
                if cfg!(target_os = "windows") {
                    Some("@drives".into())
                } else {
                    None
                }
            });
        Ok(RemoteFilesListing {
            target_id: "local".into(),
            current_path: canonical.to_string_lossy().into_owned(),
            parent_path,
            entries,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Creates a new local directory inside the left file pane.
#[tauri::command]
pub async fn create_local_dir(path: String) -> Result<(), String> {
    let p = PathBuf::from(path.trim());
    if p.as_os_str().is_empty() || p.parent().is_none() {
        return Err("invalid directory path".into());
    }
    tokio::task::spawn_blocking(move || std::fs::create_dir_all(&p).map_err(|e| e.to_string()))
        .await
        .map_err(|e| e.to_string())?
}

/// Deletes a local file or directory from the left file pane.
#[tauri::command]
pub async fn delete_local_file(path: String) -> Result<(), String> {
    let p = PathBuf::from(path.trim());
    if p.as_os_str().is_empty() || p.parent().is_none() {
        return Err("refusing to delete root path".into());
    }
    tokio::task::spawn_blocking(move || {
        let meta = std::fs::metadata(&p).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            std::fs::remove_dir_all(&p).map_err(|e| e.to_string())
        } else {
            std::fs::remove_file(&p).map_err(|e| e.to_string())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub fn set_file_transfer_hosts(
    window: tauri::WebviewWindow,
    host_ids: Vec<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    if window.label() != "main" {
        return Err("Only the main window can update file transfer hosts".into());
    }
    let mut hosts = state
        .file_transfer_hosts
        .lock()
        .map_err(|_| "file transfer hosts lock poisoned".to_owned())?;
    *hosts = host_ids.into_iter().collect();
    Ok(())
}

/// Lists remote device files & directories over KRP v1 (`ListFiles`).
#[tauri::command]
pub async fn list_remote_files(
    host_id: String,
    target_id: String,
    path: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteFilesListing, String> {
    let client = get_client(&state, &host_id)?;
    client.list_files(&target_id, path.as_deref()).await
}

/// Creates a directory on the remote device over KRP v1 (`CreateDir`).
#[tauri::command]
pub async fn create_remote_dir(
    host_id: String,
    target_id: String,
    path: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.create_dir(&target_id, &path).await
}

/// Deletes a file or directory on the remote device over KRP v1 (`DeleteFile`).
#[tauri::command]
pub async fn delete_remote_file(
    host_id: String,
    target_id: String,
    path: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.delete_file(&target_id, &path).await
}

/// Downloads a remote file in 256 KiB chunks into `local_dir` (defaulting to local Downloads/home).
#[tauri::command(async)]
pub fn pull_remote_file_to_local<'a>(
    window: tauri::WebviewWindow,
    host_id: String,
    target_id: String,
    remote_path: String,
    local_dir: Option<String>,
    transfer_id: Option<String>,
    state: State<'a, RemoteAppState>,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<RemoteInstallOutcome, String>> + Send + 'a>,
> {
    Box::pin(pull_remote_file_to_local_inner(
        window,
        host_id,
        target_id,
        remote_path,
        local_dir,
        transfer_id,
        state,
    ))
}

async fn pull_remote_file_to_local_inner(
    window: tauri::WebviewWindow,
    host_id: String,
    target_id: String,
    remote_path: String,
    local_dir: Option<String>,
    transfer_id: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<RemoteInstallOutcome, String> {
    let client = get_client(&state, &host_id)?;
    let tid = resolve_transfer_id(transfer_id);
    let mut task = TransferRegistration::start(&window, &tid, &client)?;
    let progress = FileTransferProgressGuard::new(&window, &tid, &client.host_id, "download");
    progress.on_progress(0, 0);
    let dir = resolve_local_browse_dir(local_dir.as_deref().or(Some("@downloads")), &state);
    let result = client
        .download_file_controlled(
            &target_id,
            &remote_path,
            DownloadDestination::Directory(&dir),
            Some(&task.control),
            &mut |done, total| progress.on_progress(done, total),
        )
        .await;
    let (saved_path, bytes) = task.check(result)?;
    progress.finish(Some(bytes));
    Ok(RemoteInstallOutcome {
        package_name: None,
        detail: saved_path,
        instant_dedup_hit: false,
    })
}

/// Registers a remote Android app as a native desktop shortcut (`.app` / `.url`+`.ico` / `.desktop`)
/// and returns its artifact + iOS WebClip HTML helper (`docs/08` §7.2).
#[tauri::command]
pub async fn register_desktop_app_shortcut(
    req: RemoteShortcutRequest,
) -> Result<(CreatedShortcutArtifact, String), String> {
    let webclip = build_ios_webclip_html(&req);
    let artifact = tokio::task::spawn_blocking(move || create_native_remote_shortcut(&req))
        .await
        .map_err(|e| e.to_string())??;
    Ok((artifact, webclip))
}

#[tauri::command]
pub async fn open_standalone_remote_window(
    launch: RemoteAppLaunchUri,
    app: AppHandle,
) -> Result<(), String> {
    spawn_standalone_remote_window(&app, &launch)
}

#[tauri::command]
pub async fn open_settings_window(title: Option<String>, app: AppHandle) -> Result<(), String> {
    spawn_settings_window(&app, title.as_deref().unwrap_or("设置与安全"))
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn open_vm_remote_window(
    host_id: String,
    target_id: String,
    title: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
    dedicated_slot: Option<bool>,
    prefer_tabs: Option<bool>,
    hide_main_window: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<(), String> {
    Box::pin(async move {
        let resolved_title = title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&target_id);
        let is_dedicated = dedicated_slot.unwrap_or(false);
        let created_new = spawn_vm_remote_window(
            &app,
            &host_id,
            &target_id,
            resolved_title,
            width.unwrap_or(1280),
            height.unwrap_or(720),
            is_dedicated,
            prefer_tabs.unwrap_or(true),
            None,
        )?;
        if hide_main_window.unwrap_or(false) && !is_dedicated {
            crate::desktop_tray::hide_main_window(&app, false);
        }
        if !created_new
            && let Ok(client) = get_client(&state, &host_id)
            && client.is_connected()
        {
            // Reusing an already-open window/tab: request an immediate IDR keyframe without clobbering
            // its negotiated H.264/HEVC codec list with a codec-less `subscribe_stream` call.
            let _ = client.request_keyframe();
        }
        Ok(())
    })
    .await
}

async fn teardown_or_disconnect_closed_host(
    app: &AppHandle,
    state: &RemoteAppState,
    hid: &str,
    target_ids: Vec<String>,
    other_viewing: bool,
    disconnect_host: bool,
) {
    if other_viewing {
        for tid in target_ids {
            if !tid.is_empty()
                && !state.has_any_other_window_viewing_target(hid, &tid, None)
                && state.take_created_virtual_display(hid, &tid)
                && let Ok(cli) = get_client(state, hid)
            {
                crate::teardown_remote_virtual_displays(&cli, vec![tid]).await;
            }
        }
        return;
    }
    if disconnect_host {
        state.clear_all_streams_for_host(hid);
        let vids = state.take_created_virtual_displays_for_host(hid);
        let existing_cli = state
            .clients
            .lock()
            .ok()
            .and_then(|map| map.get(hid).cloned());
        if let Some(cli) = existing_cli
            && state.should_preserve_client_for_background_services(hid, &cli)
        {
            crate::teardown_remote_virtual_displays(&cli, vids).await;
            let _ = cli.unsubscribe_stream().await;
        } else {
            state.clear_silent_upgrade_backoff(hid);
            let removed_client = state
                .clients
                .lock()
                .ok()
                .and_then(|mut map| map.remove(hid));
            close_remote_windows_for_host(app, hid);
            let _ = app.emit(
                "remote-host-manually-disconnected",
                serde_json::json!({ "host_id": hid }),
            );
            if let Some(c) = removed_client {
                crate::teardown_remote_virtual_displays(&c, vids).await;
                c.disconnect();
            }
        }
    }
}

fn close_current_remote_window_fut<'a>(
    host_id: Option<String>,
    disconnect_host: Option<bool>,
    window: tauri::WebviewWindow,
    state: State<'a, RemoteAppState>,
    app: AppHandle,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        #[cfg(not(mobile))]
        if window.label() != "main" && window.label() != crate::desktop_tray::HOST_GUARD_WINDOW_LABEL
        {
            crate::capture_and_flush_stage_window_bounds(&app, &window, true);
            let _ = window.hide();
        }
        let no_standalone_left = {
            #[cfg(not(mobile))]
            {
                let tracked = untrack_remote_vm_window(&app, window.label());
                let empty_left = state
                    .standalone_windows
                    .lock()
                    .ok()
                    .is_some_and(|m| m.is_empty());
                let disconnect = disconnect_host.unwrap_or(true);
                if tracked.is_empty() {
                    if let Some(hid) = host_id.filter(|s| !s.trim().is_empty()) {
                        let other_viewing = state.has_any_other_window_viewing_host(
                            &hid,
                            Some(window.label()),
                        );
                        teardown_or_disconnect_closed_host(
                            &app,
                            &state,
                            &hid,
                            Vec::new(),
                            other_viewing,
                            disconnect,
                        )
                        .await;
                    }
                } else {
                    for UntrackedWindowHost {
                        host_id: tracked_hid,
                        target_ids,
                        other_viewing,
                    } in tracked
                    {
                        teardown_or_disconnect_closed_host(
                            &app,
                            &state,
                            &tracked_hid,
                            target_ids,
                            other_viewing,
                            disconnect,
                        )
                        .await;
                    }
                }
                empty_left
            }
            #[cfg(mobile)]
            {
                let empty_left = state
                    .standalone_windows
                    .lock()
                    .ok()
                    .is_some_and(|m| m.is_empty());
                if let Some(hid) = host_id.filter(|s| !s.trim().is_empty()) {
                    teardown_or_disconnect_closed_host(
                        &app,
                        &state,
                        &hid,
                        Vec::new(),
                        false,
                        disconnect_host.unwrap_or(true),
                    )
                    .await;
                }
                empty_left
            }
        };
        #[cfg(not(mobile))]
        if window.label() != "main" && window.label() != crate::desktop_tray::HOST_GUARD_WINDOW_LABEL
        {
            crate::safely_close_webview_window(window);
            if no_standalone_left && !crate::desktop_tray::is_quitting() {
                crate::desktop_tray::show_main_window(&app, None);
            }
        }
        #[cfg(mobile)]
        {
            let _ = (window, no_standalone_left);
        }
        Ok(())
    })
}

#[tauri::command(async)]
pub fn close_current_remote_window<'a>(
    host_id: Option<String>,
    disconnect_host: Option<bool>,
    window: tauri::WebviewWindow,
    state: State<'a, RemoteAppState>,
    app: AppHandle,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
    close_current_remote_window_fut(host_id, disconnect_host, window, state, app)
}

#[tauri::command]
pub fn get_stage_window_tabs(
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageWindowTabsPayload, String> {
    #[cfg(mobile)]
    {
        let _ = (&state, &app);
        Ok(StageWindowTabsPayload {
            window_label: window.label().to_owned(),
            tabs: Vec::new(),
            active_index: 0,
            dedicated_slot: false,
        })
    }
    #[cfg(not(mobile))]
    {
        use tauri::Manager;
        let mut wins = state
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        wins.retain(|lbl, e| e.building || app.get_webview_window(lbl).is_some());
        if let Some(entry) = wins.get(window.label()) {
            Ok(entry.to_tabs_payload(window.label()))
        } else {
            Ok(StageWindowTabsPayload {
                window_label: window.label().to_owned(),
                tabs: Vec::new(),
                active_index: 0,
                dedicated_slot: false,
            })
        }
    }
}

#[tauri::command]
pub fn list_open_stage_windows(
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<Vec<StageWindowSummary>, String> {
    #[cfg(mobile)]
    {
        let _ = (&window, &state, &app);
        Ok(Vec::new())
    }
    #[cfg(not(mobile))]
    {
        use tauri::Manager;
        let _ = &window;
        let mut wins = state
            .standalone_windows
            .lock()
            .map_err(|_| "standalone window lock poisoned".to_owned())?;
        wins.retain(|lbl, e| e.building || app.get_webview_window(lbl).is_some());
        let mut items: Vec<(u64, StageWindowSummary)> = wins
            .iter()
            .filter(|(lbl, e)| {
                crate::is_stage_remote_window_label(lbl)
                    && !e.building
                    && !e.dedicated_slot
                    && !e.tabs.is_empty()
                    && app.get_webview_window(lbl).is_some()
            })
            .map(|(lbl, e)| {
                let active = e.active_tab();
                (
                    e.last_focused_seq,
                    StageWindowSummary {
                        window_label: lbl.clone(),
                        active_host_id: active
                            .map(|t| t.host_id.clone())
                            .unwrap_or_else(|| e.host_id.clone()),
                        active_title: active.map(|t| t.title.clone()).unwrap_or_default(),
                        tabs: e.tabs.clone(),
                        dedicated_slot: e.dedicated_slot,
                    },
                )
            })
            .collect();
        items.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| a.1.window_label.cmp(&b.1.window_label))
        });
        Ok(items.into_iter().map(|(_, s)| s).collect())
    }
}

#[tauri::command(async)]
pub fn activate_stage_window_tab(
    host_id: String,
    target_id: String,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageWindowTabsPayload, String> {
    let _ = &app;
    let focus_seq = {
        #[cfg(not(mobile))]
        {
            crate::next_window_focus_seq()
        }
        #[cfg(mobile)]
        {
            0
        }
    };
    let (payload, active_title, active_host_id) =
        state.activate_stage_tab_in_state(window.label(), &host_id, &target_id, focus_seq)?;
    #[cfg(not(mobile))]
    crate::update_stage_window_runtime_host(window.label(), &active_host_id);
    state.record_window_stream(window.label(), &active_host_id);
    #[cfg(not(mobile))]
    if !active_title.is_empty() {
        let _ = window.set_title(&active_title);
    }
    #[cfg(mobile)]
    let _ = &active_title;
    let _ = window.emit("stage-window-tabs-updated", &payload);
    if let Ok(cli) = get_client(&state, &active_host_id)
        && cli.is_connected()
    {
        let _ = cli.request_keyframe();
    }
    Ok(payload)
}

#[tauri::command]
pub fn add_stage_window_tab(
    host_id: String,
    target_id: String,
    title: Option<String>,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageWindowTabsPayload, String> {
    let _ = &app;
    let focus_seq = crate::next_window_focus_seq();
    let (payload, active_title) = state.add_stage_tab_in_state(
        window.label(),
        &host_id,
        &target_id,
        title.as_deref(),
        focus_seq,
    )?;
    let clean_tid = target_id.trim();
    if !clean_tid.is_empty()
        && let Ok(slots) = state.window_display_slots.lock()
        && let Some(binding) = slots.get(&(window.label().to_owned(), host_id.clone()))
        && let Ok(mut bt) = binding.bound_target.lock()
    {
        *bt = Some(clean_tid.to_owned());
    }
    #[cfg(not(mobile))]
    if !active_title.is_empty() {
        let _ = window.set_title(&active_title);
    }
    #[cfg(mobile)]
    let _ = &active_title;
    let _ = window.emit("stage-window-tabs-updated", &payload);
    Ok(payload)
}

#[tauri::command]
pub fn update_stage_window_tab_target(
    host_id: String,
    target_id: String,
    title: Option<String>,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageWindowTabsPayload, String> {
    let _ = &app;
    let (payload, active_title) = state.update_stage_tab_target_in_state(
        window.label(),
        &host_id,
        &target_id,
        title.as_deref(),
    )?;
    let clean_tid = target_id.trim();
    if !clean_tid.is_empty()
        && let Ok(slots) = state.window_display_slots.lock()
        && let Some(binding) = slots.get(&(window.label().to_owned(), host_id.clone()))
        && let Ok(mut bt) = binding.bound_target.lock()
    {
        *bt = Some(clean_tid.to_owned());
    }
    #[cfg(not(mobile))]
    if !active_title.is_empty() {
        let _ = window.set_title(&active_title);
    }
    #[cfg(mobile)]
    let _ = &active_title;
    let _ = window.emit("stage-window-tabs-updated", &payload);
    Ok(payload)
}

#[tauri::command]
pub fn reorder_stage_window_tab(
    from_index: usize,
    to_index: usize,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageWindowTabsPayload, String> {
    let _ = &app;
    let (payload, active_title) =
        state.reorder_stage_tab_in_state(window.label(), from_index, to_index)?;
    #[cfg(not(mobile))]
    if !active_title.is_empty() {
        let _ = window.set_title(&active_title);
    }
    #[cfg(mobile)]
    let _ = &active_title;
    let _ = window.emit("stage-window-tabs-updated", &payload);
    Ok(payload)
}

fn close_stage_window_tab_fut<'a>(
    host_id: String,
    target_id: Option<String>,
    disconnect_host: Option<bool>,
    window: tauri::WebviewWindow,
    state: State<'a, RemoteAppState>,
    app: AppHandle,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<StageWindowTabsPayload, String>> + Send + 'a>,
> {
    Box::pin(async move {
        let label = window.label().to_owned();
        let Some(outcome) =
            state.remove_stage_tab_in_state(&label, &host_id, target_id.as_deref())?
        else {
            if state
                .standalone_windows
                .lock()
                .ok()
                .is_some_and(|m| m.contains_key(&label))
            {
                return get_stage_window_tabs(window, state, app);
            }
            close_current_remote_window_fut(Some(host_id), disconnect_host, window, state, app)
                .await?;
            return Ok(StageWindowTabsPayload {
                window_label: label,
                tabs: Vec::new(),
                active_index: 0,
                dedicated_slot: false,
            });
        };

        if outcome.remaining_count == 0 {
            let dedicated_slot = state
                .standalone_windows
                .lock()
                .ok()
                .and_then(|m| m.get(&label).map(|e| e.dedicated_slot))
                .unwrap_or(false);
            close_current_remote_window_fut(
                Some(outcome.removed_tab.host_id),
                disconnect_host,
                window,
                state,
                app,
            )
            .await?;
            return Ok(StageWindowTabsPayload {
                window_label: label,
                tabs: Vec::new(),
                active_index: 0,
                dedicated_slot,
            });
        }

        let removed_hid = outcome.removed_tab.host_id.clone();
        let removed_tid = outcome.removed_tab.target_id.clone();
        let taken_slot = if !outcome.remaining_has_same_host {
            state.clear_window_stream(&label, Some(&removed_hid));
            state.take_window_display_slot(&label, &removed_hid)
        } else {
            None
        };

        let payload = if let Some((next_payload, next_title, next_host)) = outcome.next_payload {
            if !next_host.is_empty() {
                state.record_window_stream(&label, &next_host);
            }
            #[cfg(not(mobile))]
            if !next_title.is_empty() {
                let _ = window.set_title(&next_title);
            }
            #[cfg(mobile)]
            let _ = &next_title;
            let _ = window.emit("stage-window-tabs-updated", &next_payload);
            next_payload
        } else {
            StageWindowTabsPayload {
                window_label: label.clone(),
                tabs: Vec::new(),
                active_index: 0,
                dedicated_slot: false,
            }
        };

        let other_viewing = state.has_any_other_window_viewing_host(&removed_hid, None);
        if other_viewing {
            if let Some((binding, _)) = taken_slot
                && binding.slot >= 1
                && let Ok(cli) = get_client(&state, &removed_hid)
            {
                if let Some(tid) = binding.bound_target.lock().ok().and_then(|g| g.clone()) {
                    let _ = cli.release_target_slot(&tid);
                }
                let _ = cli.unsubscribe_stream_slot(binding.slot).await;
            }
            if !removed_tid.is_empty()
                && !state.has_any_other_window_viewing_target(
                    &removed_hid,
                    &removed_tid,
                    None,
                )
                && state.take_created_virtual_display(&removed_hid, &removed_tid)
                && let Ok(cli) = get_client(&state, &removed_hid)
            {
                crate::teardown_remote_virtual_displays(&cli, vec![removed_tid]).await;
            }
        } else if disconnect_host.unwrap_or(true) {
            teardown_or_disconnect_closed_host(
                &app,
                &state,
                &removed_hid,
                vec![removed_tid],
                false,
                true,
            )
            .await;
        } else {
            let vids = state.take_created_virtual_displays_for_host(&removed_hid);
            if let Ok(cli) = get_client(&state, &removed_hid) {
                crate::teardown_remote_virtual_displays(&cli, vids).await;
                let _ = cli.unsubscribe_stream().await;
            }
        }

        Ok(payload)
    })
}

#[tauri::command(async)]
pub fn close_stage_window_tab<'a>(
    host_id: String,
    target_id: Option<String>,
    disconnect_host: Option<bool>,
    window: tauri::WebviewWindow,
    state: State<'a, RemoteAppState>,
    app: AppHandle,
) -> std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<StageWindowTabsPayload, String>> + Send + 'a>,
> {
    close_stage_window_tab_fut(host_id, target_id, disconnect_host, window, state, app)
}

#[cfg(not(mobile))]
fn detach_stage_tab_to_window_inner(
    host_id: &str,
    target_id: Option<&str>,
    initial_position: Option<(i32, i32)>,
    window: &tauri::WebviewWindow,
    state: &RemoteAppState,
    app: &AppHandle,
) -> Result<StageTabDropActionResult, String> {
    let src_label = window.label();
    let Some(outcome) = state.remove_stage_tab_in_state(src_label, host_id, target_id)? else {
        return Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        });
    };
    if outcome.remaining_count == 0 {
        return Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        });
    }
    let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
    let (win_w, win_h) = window
        .inner_size()
        .ok()
        .map(|s| {
            (
                (f64::from(s.width) / scale).max(420.0),
                (f64::from(s.height) / scale).max(360.0),
            )
        })
        .unwrap_or((1200.0, 713.0));

    let removed_tab = outcome.removed_tab;
    let new_lbl = match crate::build_and_register_vm_remote_window(
        app,
        state,
        &removed_tab.host_id,
        &removed_tab.target_id,
        &removed_tab.title,
        win_w.round() as u32,
        win_h.round() as u32,
        false,
        initial_position,
        Some((win_w, win_h)),
    ) {
        Ok(lbl) => lbl,
        Err(err) => {
            if let Ok(mut wins) = state.standalone_windows.lock()
                && let Some(src_entry) = wins.get_mut(src_label)
            {
                src_entry.tabs.push(removed_tab);
                src_entry.active_index = src_entry.tabs.len() - 1;
                src_entry.sync_active_fields();
            }
            return Err(err);
        }
    };

    if !outcome.remaining_has_same_host {
        state.transfer_window_display_slot(src_label, &new_lbl, &removed_tab.host_id);
    }
    state.record_window_stream(&new_lbl, &removed_tab.host_id);

    if let Some((src_payload, next_title, next_host)) = outcome.next_payload {
        if !outcome.remaining_has_same_host {
            state.clear_window_stream(src_label, Some(&removed_tab.host_id));
        }
        if !next_host.is_empty() {
            crate::update_stage_window_runtime_host(src_label, &next_host);
            state.record_window_stream(src_label, &next_host);
        }
        if !next_title.is_empty() {
            let _ = window.set_title(&next_title);
        }
        let _ = window.emit("stage-window-tabs-updated", &src_payload);
    }

    if let Ok(cli) = get_client(state, &removed_tab.host_id)
        && cli.is_connected()
    {
        let _ = cli.request_keyframe();
    }

    Ok(StageTabDropActionResult {
        action: "detached".to_owned(),
        target_window_label: Some(new_lbl),
    })
}

#[cfg(not(mobile))]
fn merge_stage_tab_into_window_inner(
    host_id: &str,
    target_id: Option<&str>,
    target_window_label: &str,
    insert_index: Option<usize>,
    window: &tauri::WebviewWindow,
    state: &RemoteAppState,
    app: &AppHandle,
) -> Result<StageTabDropActionResult, String> {
    use tauri::Manager;
    let src_label = window.label();
    if src_label == target_window_label {
        return Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        });
    }
    let Some(target_win) = app.get_webview_window(target_window_label) else {
        return Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        });
    };
    let Some(outcome) = state.transfer_stage_tab_in_state(
        src_label,
        host_id,
        target_id,
        target_window_label,
        insert_index,
        crate::next_window_focus_seq(),
    )?
    else {
        return Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        });
    };

    if outcome.src_emptied {
        state.clear_window_stream(src_label, None);
    } else if let Some((_, _, ref next_hid)) = outcome.src_payload {
        if !outcome.src_has_more_for_host {
            state.clear_window_stream(src_label, Some(&outcome.removed_tab.host_id));
        }
        if !next_hid.is_empty() {
            crate::update_stage_window_runtime_host(src_label, next_hid);
            state.record_window_stream(src_label, next_hid);
        }
    }
    if !outcome.src_has_more_for_host {
        state.transfer_window_display_slot(
            src_label,
            target_window_label,
            &outcome.removed_tab.host_id,
        );
    }
    crate::update_stage_window_runtime_host(target_window_label, &outcome.removed_tab.host_id);
    state.record_window_stream(target_window_label, &outcome.removed_tab.host_id);

    if !outcome.dst_title.is_empty() {
        let _ = target_win.set_title(&outcome.dst_title);
    }
    let _ = target_win.emit("stage-window-tabs-updated", &outcome.dst_payload);
    let _ = target_win.show();
    let _ = target_win.unminimize();
    let _ = target_win.set_focus();

    if let Some((src_payload, next_title, _)) = outcome.src_payload {
        if !next_title.is_empty() {
            let _ = window.set_title(&next_title);
        }
        let _ = window.emit("stage-window-tabs-updated", &src_payload);
    } else if outcome.src_emptied {
        crate::capture_and_flush_stage_window_bounds(app, window, true);
        crate::safely_close_webview_window(window.clone());
    }

    if let Ok(cli) = get_client(state, &outcome.removed_tab.host_id)
        && cli.is_connected()
    {
        let _ = cli.request_keyframe();
    }

    Ok(StageTabDropActionResult {
        action: "merged".to_owned(),
        target_window_label: Some(target_window_label.to_owned()),
    })
}

#[tauri::command(async)]
pub fn detach_stage_tab_to_window(
    host_id: String,
    target_id: Option<String>,
    drop_x: Option<f64>,
    drop_y: Option<f64>,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageTabDropActionResult, String> {
    #[cfg(mobile)]
    {
        let _ = (host_id, target_id, drop_x, drop_y, window, state, app);
        Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        })
    }
    #[cfg(not(mobile))]
    {
        crate::clear_all_stage_merge_hovers(&app, &state);
        let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
        let initial_position = match (drop_x, drop_y) {
            (Some(x), Some(y)) if x.is_finite() && y.is_finite() => Some((
                (x - 160.0 * scale).round() as i32,
                (y - 20.0 * scale).round() as i32,
            )),
            _ => window
                .outer_position()
                .ok()
                .map(|p| {
                    (
                        p.x + (36.0 * scale).round() as i32,
                        p.y + (36.0 * scale).round() as i32,
                    )
                })
                .or_else(|| {
                    window.cursor_position().ok().map(|p| {
                        (
                            (p.x - 160.0 * scale).round() as i32,
                            (p.y - 20.0 * scale).round() as i32,
                        )
                    })
                }),
        };
        detach_stage_tab_to_window_inner(
            &host_id,
            target_id.as_deref(),
            initial_position,
            &window,
            &state,
            &app,
        )
    }
}

#[tauri::command(async)]
pub fn merge_stage_tab_into_window(
    host_id: String,
    target_window_label: String,
    insert_index: Option<usize>,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageTabDropActionResult, String> {
    #[cfg(mobile)]
    {
        let _ = (
            host_id,
            target_window_label,
            insert_index,
            window,
            state,
            app,
        );
        Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        })
    }
    #[cfg(not(mobile))]
    {
        crate::clear_all_stage_merge_hovers(&app, &state);
        merge_stage_tab_into_window_inner(
            &host_id,
            None,
            &target_window_label,
            insert_index,
            &window,
            &state,
            &app,
        )
    }
}

#[tauri::command(async)]
pub fn merge_all_stage_windows_into_current(
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageWindowTabsPayload, String> {
    #[cfg(mobile)]
    {
        get_stage_window_tabs(window, state, app)
    }
    #[cfg(not(mobile))]
    {
        use tauri::Manager;
        crate::clear_all_stage_merge_hovers(&app, &state);
        let dst_label = window.label().to_owned();
        let outcome = state.merge_all_stage_windows_in_state(
            &dst_label,
            crate::next_window_focus_seq(),
            |lbl| app.get_webview_window(lbl).is_some(),
        )?;
        for (src_lbl, host_ids) in outcome.sources {
            state.clear_window_stream(&src_lbl, None);
            for hid in host_ids {
                state.transfer_window_display_slot(&src_lbl, &dst_label, &hid);
            }
            if let Some(src_win) = app.get_webview_window(&src_lbl) {
                crate::safely_close_webview_window(src_win);
            }
        }
        if !outcome.dst_title.is_empty() {
            let _ = window.set_title(&outcome.dst_title);
        }
        let _ = window.emit("stage-window-tabs-updated", &outcome.dst_payload);
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        Ok(outcome.dst_payload)
    }
}

#[tauri::command]
pub fn probe_stage_tab_drop_target(
    host_id: String,
    client_x: f64,
    client_y: f64,
    tab_title: Option<String>,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageTabDropProbeResult, String> {
    #[cfg(mobile)]
    {
        let _ = (host_id, client_x, client_y, tab_title, window, state, app);
        Ok(StageTabDropProbeResult {
            target_window_label: None,
            target_window_title: None,
            insert_index: None,
            can_detach: false,
        })
    }
    #[cfg(not(mobile))]
    {
        let src_label = window.label();
        let (cursor_x, cursor_y) =
            crate::resolve_global_cursor_physical_pos(&window, client_x, client_y)?;
        let (matched, can_detach) = crate::hit_test_stage_window_candidates(
            &app,
            &state,
            src_label,
            cursor_x,
            cursor_y,
        );
        if let Some(ref hit) = matched {
            crate::update_stage_merge_hover_targets(
                &app,
                Some((
                    &hit.target_window_label,
                    src_label,
                    &host_id,
                    tab_title.as_deref(),
                    hit.insert_index,
                )),
            );
            Ok(StageTabDropProbeResult {
                target_window_label: Some(hit.target_window_label.clone()),
                target_window_title: hit.target_window_title.clone(),
                insert_index: Some(hit.insert_index),
                can_detach,
            })
        } else {
            crate::update_stage_merge_hover_targets(&app, None);
            Ok(StageTabDropProbeResult {
                target_window_label: None,
                target_window_title: None,
                insert_index: None,
                can_detach,
            })
        }
    }
}

#[tauri::command]
pub fn cancel_stage_tab_drag(
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<(), String> {
    #[cfg(mobile)]
    {
        let _ = (window, state, app);
    }
    #[cfg(not(mobile))]
    {
        let _ = window;
        crate::clear_all_stage_merge_hovers(&app, &state);
    }
    Ok(())
}

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn complete_stage_tab_drop(
    host_id: String,
    target_id: Option<String>,
    client_x: f64,
    client_y: f64,
    allow_detach: bool,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<StageTabDropActionResult, String> {
    #[cfg(mobile)]
    {
        let _ = (
            host_id,
            target_id,
            client_x,
            client_y,
            allow_detach,
            window,
            state,
            app,
        );
        Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        })
    }
    #[cfg(not(mobile))]
    {
        crate::clear_all_stage_merge_hovers(&app, &state);
        let src_label = window.label();
        let (cursor_x, cursor_y) =
            crate::resolve_global_cursor_physical_pos(&window, client_x, client_y)?;
        let (matched, can_detach) = crate::hit_test_stage_window_candidates(
            &app,
            &state,
            src_label,
            cursor_x,
            cursor_y,
        );
        if let Some(hit) = matched {
            return merge_stage_tab_into_window_inner(
                &host_id,
                target_id.as_deref(),
                &hit.target_window_label,
                Some(hit.insert_index),
                &window,
                &state,
                &app,
            );
        }
        if allow_detach && can_detach {
            let scale = window.scale_factor().unwrap_or(1.0).max(0.5);
            let px = (cursor_x - 160.0 * scale).round() as i32;
            let py = (cursor_y - 20.0 * scale).round() as i32;
            return detach_stage_tab_to_window_inner(
                &host_id,
                target_id.as_deref(),
                Some((px, py)),
                &window,
                &state,
                &app,
            );
        }
        Ok(StageTabDropActionResult {
            action: "none".to_owned(),
            target_window_label: None,
        })
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct CrossWindowStagePointerResult {
    pub handled: bool,
    pub target_window_label: Option<String>,
    pub target_id: Option<String>,
}

#[cfg(any(not(mobile), test))]
#[derive(Debug, Clone)]
pub(crate) struct StagePointerWindowCandidate {
    pub label: String,
    pub host_id: String,
    pub target_id: String,
    pub visible: bool,
    pub minimized: bool,
    pub fullscreen: bool,
    pub monitor_key: String,
    pub outer_x: f64,
    pub outer_y: f64,
    pub outer_w: f64,
    pub outer_h: f64,
    pub inner_x: f64,
    pub inner_y: f64,
    pub inner_w: f64,
    pub inner_h: f64,
    pub scale_factor: f64,
    pub viewport_rect: Option<kuku_remote_backend::StageWindowViewportRect>,
}

#[cfg(any(not(mobile), test))]
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CrossWindowStagePointerHit {
    pub target_window_label: String,
    pub target_id: String,
    pub dst_px: i32,
    pub dst_py: i32,
}

#[cfg(any(not(mobile), test))]
pub(crate) fn is_single_monitor_target_id(target_id: &str) -> bool {
    let tid = target_id.trim();
    !tid.is_empty()
        && !tid.eq_ignore_ascii_case("all")
        && !tid.eq_ignore_ascii_case("desktop-all")
}

#[cfg(any(not(mobile), test))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn map_global_physical_to_remote_u16(
    cursor_x: f64,
    cursor_y: f64,
    inner_x: f64,
    inner_y: f64,
    inner_w: f64,
    inner_h: f64,
    scale_factor: f64,
    viewport_rect: Option<&kuku_remote_backend::StageWindowViewportRect>,
) -> (i32, i32) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    let (local_x_css, local_y_css, rect_w_css, rect_h_css, rot_deg) = match viewport_rect {
        Some(vp)
            if vp.left_css.is_finite()
                && vp.top_css.is_finite()
                && vp.width_css.is_finite()
                && vp.height_css.is_finite()
                && vp.width_css > 0.0
                && vp.height_css > 0.0 =>
        {
            let client_x_css = (cursor_x - inner_x) / scale;
            let client_y_css = (cursor_y - inner_y) / scale;
            (
                client_x_css - vp.left_css,
                client_y_css - vp.top_css,
                vp.width_css,
                vp.height_css,
                vp.css_rot_deg.rem_euclid(360),
            )
        }
        _ => (
            (cursor_x - inner_x) / scale,
            (cursor_y - inner_y) / scale,
            (inner_w / scale).max(1.0),
            (inner_h / scale).max(1.0),
            0,
        ),
    };
    let nx = (local_x_css / rect_w_css.max(1.0)).clamp(0.0, 1.0);
    let ny = (local_y_css / rect_h_css.max(1.0)).clamp(0.0, 1.0);
    let (ux, uy) = match rot_deg {
        0 => (nx, ny),
        90 => (ny, 1.0 - nx),
        180 => (1.0 - nx, 1.0 - ny),
        270 => (1.0 - ny, nx),
        _ => {
            let rad = -(f64::from(rot_deg)).to_radians();
            let (s, c) = rad.sin_cos();
            let dx = nx - 0.5;
            let dy = ny - 0.5;
            (
                (dx * c - dy * s + 0.5).clamp(0.0, 1.0),
                (dx * s + dy * c + 0.5).clamp(0.0, 1.0),
            )
        }
    };
    let px = (ux.clamp(0.0, 1.0) * 65535.0)
        .round()
        .clamp(0.0, 65535.0) as i32;
    let py = (uy.clamp(0.0, 1.0) * 65535.0)
        .round()
        .clamp(0.0, 65535.0) as i32;
    (px, py)
}

#[cfg(any(not(mobile), test))]
pub(crate) fn resolve_cross_window_stage_pointer_target(
    monitor_count: usize,
    host_id: &str,
    src: &StagePointerWindowCandidate,
    candidates: &[StagePointerWindowCandidate],
    cursor_x: f64,
    cursor_y: f64,
) -> Option<CrossWindowStagePointerHit> {
    let clean_host = host_id.trim();
    if monitor_count < 2 || clean_host.is_empty() || !cursor_x.is_finite() || !cursor_y.is_finite()
    {
        return None;
    }
    if !src.visible
        || src.minimized
        || !src.fullscreen
        || src.monitor_key.is_empty()
        || src.host_id.trim() != clean_host
        || !is_single_monitor_target_id(&src.target_id)
    {
        return None;
    }
    let src_tid = src.target_id.trim();
    for dst in candidates {
        if dst.label == src.label
            || !dst.visible
            || dst.minimized
            || !dst.fullscreen
            || dst.monitor_key.is_empty()
            || dst.monitor_key == src.monitor_key
            || dst.host_id.trim() != clean_host
            || !is_single_monitor_target_id(&dst.target_id)
            || dst.target_id.trim() == src_tid
            || dst.outer_w <= 0.0
            || dst.outer_h <= 0.0
        {
            continue;
        }
        if cursor_x >= dst.outer_x
            && cursor_x < dst.outer_x + dst.outer_w
            && cursor_y >= dst.outer_y
            && cursor_y < dst.outer_y + dst.outer_h
        {
            let (dst_px, dst_py) = map_global_physical_to_remote_u16(
                cursor_x,
                cursor_y,
                dst.inner_x,
                dst.inner_y,
                dst.inner_w,
                dst.inner_h,
                dst.scale_factor,
                dst.viewport_rect.as_ref(),
            );
            return Some(CrossWindowStagePointerHit {
                target_window_label: dst.label.clone(),
                target_id: dst.target_id.trim().to_owned(),
                dst_px,
                dst_py,
            });
        }
    }
    None
}

#[cfg(not(mobile))]
fn monitor_stable_key(mon: &tauri::Monitor) -> String {
    let name = mon.name().map(String::as_str).unwrap_or("");
    let pos = mon.position();
    let size = mon.size();
    format!("{name}@{},{}:{}x{}", pos.x, pos.y, size.width, size.height)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn set_stage_window_viewport_rect(
    window: tauri::WebviewWindow,
    left_css: f64,
    top_css: f64,
    width_css: f64,
    height_css: f64,
    css_rot_deg: i32,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    #[cfg(mobile)]
    {
        let _ = (
            window,
            left_css,
            top_css,
            width_css,
            height_css,
            css_rot_deg,
            state,
        );
        Ok(())
    }
    #[cfg(not(mobile))]
    {
        if !left_css.is_finite()
            || !top_css.is_finite()
            || !width_css.is_finite()
            || !height_css.is_finite()
            || width_css <= 0.0
            || height_css <= 0.0
        {
            if let Ok(mut map) = state.stage_window_viewports.write() {
                map.remove(window.label());
            }
            return Ok(());
        }
        let rect = kuku_remote_backend::StageWindowViewportRect {
            left_css,
            top_css,
            width_css,
            height_css,
            css_rot_deg: css_rot_deg.rem_euclid(360),
        };
        if let Ok(mut map) = state.stage_window_viewports.write() {
            map.insert(window.label().to_owned(), rect);
        }
        Ok(())
    }
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn route_cross_window_stage_pointer(
    window: tauri::WebviewWindow,
    host_id: String,
    buttons: u8,
    client_x: f64,
    client_y: f64,
    is_up: bool,
    focus_on_up: bool,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<CrossWindowStagePointerResult, String> {
    #[cfg(mobile)]
    {
        let _ = (
            window,
            host_id,
            buttons,
            client_x,
            client_y,
            is_up,
            focus_on_up,
            state,
            app,
        );
        Ok(CrossWindowStagePointerResult {
            handled: false,
            target_window_label: None,
            target_id: None,
        })
    }
    #[cfg(not(mobile))]
    {
        let none_res = || CrossWindowStagePointerResult {
            handled: false,
            target_window_label: None,
            target_id: None,
        };
        let clean_host = host_id.trim();
        if clean_host.is_empty() {
            return Ok(none_res());
        }
        let monitor_count = app.available_monitors().map(|m| m.len()).unwrap_or(0);
        if monitor_count < 2 {
            return Ok(none_res());
        }
        if !window.is_visible().unwrap_or(false)
            || window.is_minimized().unwrap_or(false)
            || !window.is_fullscreen().unwrap_or(false)
        {
            return Ok(none_res());
        }
        let src_label = window.label().to_owned();
        let (src_tid_opt, dst_bindings) = {
            let Ok(slots) = state.window_display_slots.lock() else {
                return Ok(none_res());
            };
            let src_tid = slots
                .get(&(src_label.clone(), clean_host.to_owned()))
                .and_then(|b| b.bound_target.lock().ok().and_then(|g| g.clone()));
            let peers: Vec<(String, String)> = slots
                .iter()
                .filter_map(|((lbl, hid), b)| {
                    if lbl == &src_label || hid != clean_host {
                        return None;
                    }
                    let tid = b.bound_target.lock().ok().and_then(|g| g.clone())?;
                    Some((lbl.clone(), tid))
                })
                .collect();
            (src_tid, peers)
        };
        let Some(src_tid) = src_tid_opt else {
            return Ok(none_res());
        };
        if !is_single_monitor_target_id(&src_tid) || dst_bindings.is_empty() {
            return Ok(none_res());
        }
        let Some(src_mon) = window.current_monitor().ok().flatten() else {
            return Ok(none_res());
        };
        let src_cand = StagePointerWindowCandidate {
            label: src_label.clone(),
            host_id: clean_host.to_owned(),
            target_id: src_tid,
            visible: true,
            minimized: false,
            fullscreen: true,
            monitor_key: monitor_stable_key(&src_mon),
            outer_x: 0.0,
            outer_y: 0.0,
            outer_w: 0.0,
            outer_h: 0.0,
            inner_x: 0.0,
            inner_y: 0.0,
            inner_w: 0.0,
            inner_h: 0.0,
            scale_factor: window.scale_factor().unwrap_or(1.0).max(0.5),
            viewport_rect: None,
        };
        let viewports = state
            .stage_window_viewports
            .read()
            .map(|m| m.clone())
            .unwrap_or_default();
        let mut candidates = Vec::with_capacity(dst_bindings.len());
        for (dst_lbl, dst_tid) in dst_bindings {
            let Some(dst_win) = app.get_webview_window(&dst_lbl) else {
                continue;
            };
            let visible = dst_win.is_visible().unwrap_or(false);
            let minimized = dst_win.is_minimized().unwrap_or(false);
            let fullscreen = dst_win.is_fullscreen().unwrap_or(false);
            if !visible || minimized || !fullscreen {
                continue;
            }
            let Some(dst_mon) = dst_win.current_monitor().ok().flatten() else {
                continue;
            };
            let Ok(outer_pos) = dst_win.outer_position() else {
                continue;
            };
            let Ok(outer_size) = dst_win.outer_size() else {
                continue;
            };
            let Ok(inner_pos) = dst_win.inner_position() else {
                continue;
            };
            let Ok(inner_size) = dst_win.inner_size() else {
                continue;
            };
            candidates.push(StagePointerWindowCandidate {
                label: dst_lbl.clone(),
                host_id: clean_host.to_owned(),
                target_id: dst_tid,
                visible,
                minimized,
                fullscreen,
                monitor_key: monitor_stable_key(&dst_mon),
                outer_x: f64::from(outer_pos.x),
                outer_y: f64::from(outer_pos.y),
                outer_w: f64::from(outer_size.width),
                outer_h: f64::from(outer_size.height),
                inner_x: f64::from(inner_pos.x),
                inner_y: f64::from(inner_pos.y),
                inner_w: f64::from(inner_size.width),
                inner_h: f64::from(inner_size.height),
                scale_factor: dst_win.scale_factor().unwrap_or(1.0).max(0.5),
                viewport_rect: viewports.get(&dst_lbl).cloned(),
            });
        }
        if candidates.is_empty() {
            return Ok(none_res());
        }
        let (cursor_x, cursor_y) =
            crate::resolve_global_cursor_physical_pos(&window, client_x, client_y)?;
        let Some(hit) = resolve_cross_window_stage_pointer_target(
            monitor_count,
            clean_host,
            &src_cand,
            &candidates,
            cursor_x,
            cursor_y,
        ) else {
            return Ok(none_res());
        };
        let client = get_client(&state, clean_host)?;
        client.ensure_input_target_bound(Some(&hit.target_id));
        client.send_pointer_mouse(false, buttons, hit.dst_px, hit.dst_py)?;
        if is_up
            && buttons == 0
            && focus_on_up
            && let Some(dst_win) = app.get_webview_window(&hit.target_window_label)
        {
            let _ = dst_win.set_focus();
        }
        Ok(CrossWindowStagePointerResult {
            handled: true,
            target_window_label: Some(hit.target_window_label),
            target_id: Some(hit.target_id),
        })
    }
}

#[tauri::command]
pub fn list_builtin_keymap_presets() -> Vec<BuiltinKeymapSummary> {
    BUILTIN_PROFILES
        .iter()
        .map(|p| {
            let binding_count = builtin_profile(p.id, "com.kukuvm.default")
                .map(|prof| prof.bindings.len())
                .unwrap_or(0);
            BuiltinKeymapSummary {
                id: p.id.to_owned(),
                name: p.display_name.to_owned(),
                binding_count,
            }
        })
        .collect()
}

#[tauri::command]
pub fn get_builtin_keymap_profile(preset_id: String, package_name: String) -> Result<KeymapProfile, String> {
    builtin_profile(&preset_id, &package_name).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn take_pending_launch_uri(state: State<'_, RemoteAppState>) -> Option<RemoteAppLaunchUri> {
    state
        .pending_launch
        .lock()
        .ok()
        .and_then(|mut s| s.take())
}

#[tauri::command]
pub fn take_pending_package_paths(state: State<'_, RemoteAppState>) -> Vec<String> {
    state
        .pending_packages
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default()
}

#[tauri::command]
pub async fn get_agent_host_status(
    app: tauri::AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    #[cfg(target_os = "android")]
    {
        let _ = state;
        tokio::task::spawn_blocking(move || {
            let st = app.state::<RemoteAppState>();
            kuku_remote_backend::ops::get_agent_host_status_inner(&st)
        })
        .await
        .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(kuku_remote_backend::ops::get_agent_host_status_inner(&state))
    }
}

#[tauri::command]
pub async fn set_agent_security_pin(
    pin: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_agent_security_pin(pin, &state)).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn set_agent_security_options(
    dynamic_token_enabled: Option<bool>,
    manual_approval_enabled: Option<bool>,
    require_verify_for_same_account: Option<bool>,
    lan_only_mode: Option<bool>,
    guard_banner_mode: Option<String>,
    require_piv_hardware_controller: Option<bool>,
    lan_allow_overlay_mesh: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_agent_security_options(
        dynamic_token_enabled,
        manual_approval_enabled,
        require_verify_for_same_account,
        lan_only_mode,
        guard_banner_mode,
        require_piv_hardware_controller,
        lan_allow_overlay_mesh,
        &state,
    ))
    .await
}

#[tauri::command]
pub async fn set_agent_only_mode(
    enabled: bool,
    unlock_pin: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_agent_only_mode(
        enabled,
        unlock_pin,
        &state,
    ))
    .await
}

#[tauri::command]
pub async fn rotate_agent_dynamic_token(
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::rotate_agent_dynamic_token(&state)).await
}

#[tauri::command]
pub async fn resolve_incoming_control_approval(
    request_id: String,
    approved: bool,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::resolve_incoming_control_approval(
        request_id,
        approved,
        &state,
    ))
    .await
}

#[tauri::command]
pub fn list_trusted_controllers(
    state: State<'_, RemoteAppState>,
) -> Vec<kuku_proto::TrustedControllerEntry> {
    kuku_remote_backend::ops::list_trusted_controllers(&state)
}

#[tauri::command]
pub fn revoke_trusted_controller(
    id_or_pubkey: String,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::TrustedControllerEntry>, String> {
    kuku_remote_backend::ops::revoke_trusted_controller(id_or_pubkey, &state)
}

#[tauri::command]
pub fn clear_trusted_controllers(
    state: State<'_, RemoteAppState>,
) -> Result<usize, String> {
    kuku_remote_backend::ops::clear_trusted_controllers(&state)
}

#[tauri::command]
pub fn list_security_audit_logs(
    limit: Option<usize>,
    state: State<'_, RemoteAppState>,
) -> Vec<kuku_proto::SecurityAuditRecord> {
    kuku_remote_backend::ops::list_security_audit_logs(limit, &state)
}

#[tauri::command]
pub async fn stop_all_agent_sessions(
    reason: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::stop_all_agent_sessions(reason, &state)).await
}

#[tauri::command]
pub async fn disconnect_active_agent_sessions(
    reason: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::disconnect_active_agent_sessions(
        reason, &state,
    ))
    .await
}

#[tauri::command]
pub async fn begin_mobile_host_antifraud_challenge(
    locale: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::MobileHostAntiFraudChallengeView, String> {
    kuku_remote_backend::ops::begin_mobile_host_antifraud_challenge(locale, &state)
}

#[tauri::command]
pub async fn advance_mobile_host_antifraud_step(
    challenge_id: String,
    step: u8,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::MobileAntiFraudStepAdvanceView, String> {
    kuku_remote_backend::ops::advance_mobile_host_antifraud_step(challenge_id, step, &state)
}

#[tauri::command]
pub async fn submit_mobile_host_antifraud_quiz(
    challenge_id: String,
    step: u8,
    option_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::MobileAntiFraudQuizSubmitView, String> {
    kuku_remote_backend::ops::submit_mobile_host_antifraud_quiz(
        challenge_id,
        step,
        option_id,
        &state,
    )
}

#[tauri::command]
pub async fn cancel_mobile_host_antifraud_challenge(
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    kuku_remote_backend::ops::cancel_mobile_host_antifraud_challenge(&state);
    Ok(())
}

#[tauri::command]
pub async fn resume_agent_hosting(
    antifraud_challenge_id: Option<String>,
    antifraud_declaration: Option<String>,
    auto_restore: Option<bool>,
    remember_antifraud_ack: Option<bool>,
    locale: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::resume_agent_hosting_with_proof(
        antifraud_challenge_id,
        antifraud_declaration,
        auto_restore.unwrap_or(false),
        remember_antifraud_ack.unwrap_or(true),
        locale,
        &state,
    ))
    .await
}

#[tauri::command]
pub async fn set_local_device_name(
    device_name: Option<String>,
    _app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_local_device_name(device_name, &state)).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn set_agent_host_preferences(
    remember_hosting_state: Option<bool>,
    launch_at_login: Option<bool>,
    close_to_tray: Option<bool>,
    silent_autostart: Option<bool>,
    lan_only_mode: Option<bool>,
    guard_banner_mode: Option<String>,
    lan_allow_overlay_mesh: Option<bool>,
    mobile_guard_overlay_mode: Option<String>,
    _app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(
        kuku_remote_backend::ops::set_agent_host_preferences_with_overlay_and_mobile_guard(
            remember_hosting_state,
            launch_at_login,
            close_to_tray,
            silent_autostart,
            lan_only_mode,
            guard_banner_mode,
            lan_allow_overlay_mesh,
            mobile_guard_overlay_mode,
            &state,
        ),
    )
    .await
}

#[tauri::command]
pub fn get_host_totp_status(
    state: State<'_, RemoteAppState>,
) -> kuku_remote_backend::HostTotpStatusView {
    kuku_remote_backend::ops::get_host_totp_status(&state)
}

#[tauri::command]
pub fn setup_host_totp(
    current_password: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::HostTotpSetupView, String> {
    kuku_remote_backend::ops::setup_host_totp(current_password, &state)
}

#[tauri::command]
pub fn confirm_host_totp(
    code: String,
    mode: Option<kuku_proto::HostTotpMode>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::HostTotpConfirmView, String> {
    kuku_remote_backend::ops::confirm_host_totp(code, mode, &state)
}

#[tauri::command]
pub fn disable_host_totp(
    current_password: Option<String>,
    code: Option<String>,
    recovery_code: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::HostTotpStatusView, String> {
    kuku_remote_backend::ops::disable_host_totp(current_password, code, recovery_code, &state)
}

#[tauri::command]
pub fn regenerate_host_totp_recovery(
    code: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::HostTotpRecoveryCodesView, String> {
    kuku_remote_backend::ops::regenerate_host_totp_recovery(code, &state)
}

#[tauri::command]
pub fn set_host_totp_policy(
    mode: Option<kuku_proto::HostTotpMode>,
    require_totp_for_trusted: Option<bool>,
    require_totp_even_with_piv: Option<bool>,
    require_totp_for_same_account: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::HostTotpStatusView, String> {
    kuku_remote_backend::ops::set_host_totp_policy(
        mode,
        require_totp_for_trusted,
        require_totp_even_with_piv,
        require_totp_for_same_account,
        &state,
    )
}

#[tauri::command]
pub fn show_main_app_window(section: Option<String>, app: AppHandle) {
    crate::desktop_tray::show_main_window(&app, section.as_deref());
}

#[tauri::command]
pub fn hide_main_app_window(app: AppHandle) {
    crate::desktop_tray::hide_main_window(&app, true);
}

#[tauri::command]
pub fn toggle_main_app_window(section: Option<String>, app: AppHandle) -> bool {
    crate::desktop_tray::toggle_main_window(&app, section.as_deref())
}

#[tauri::command]
pub fn is_main_window_visible(app: AppHandle) -> bool {
    crate::desktop_tray::is_main_window_visible(&app)
}

#[tauri::command]
pub async fn set_host_guard_collapsed(collapsed: bool, app: AppHandle) -> Result<(), String> {
    crate::desktop_tray::set_guard_window_collapsed(&app, collapsed);
    Ok(())
}

#[tauri::command]
pub async fn set_host_guard_theme_layout(
    layout: Option<crate::desktop_tray::HostGuardLayoutOverride>,
    app: AppHandle,
) -> Result<(), String> {
    crate::desktop_tray::set_guard_window_layout_override(&app, layout);
    Ok(())
}

#[tauri::command]
pub fn hide_host_guard_for_session(app: AppHandle) -> Result<bool, String> {
    #[cfg(target_os = "windows")]
    {
        let now_ms = kuku_remote::now_epoch_ms();
        if now_ms.saturating_sub(crate::desktop_host::platform::last_remote_pointer_inject_ms())
            < 250
        {
            return Ok(false);
        }
    }
    Ok(crate::desktop_tray::hide_guard_window_for_session(&app))
}

#[tauri::command]
pub fn move_host_guard_window(dx: f64, dy: f64, app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let now_ms = kuku_remote::now_epoch_ms();
        if now_ms.saturating_sub(crate::desktop_host::platform::last_remote_pointer_inject_ms())
            < 140
        {
            return Ok(());
        }
    }
    crate::desktop_tray::move_guard_window_by_delta(&app, dx, dy)
}

#[tauri::command]
pub async fn get_desktop_permissions() -> Result<crate::desktop_host::DesktopPermissionStatus, String> {
    Box::pin(kuku_remote_backend::ops::get_desktop_permissions()).await
}

#[tauri::command]
pub async fn get_macos_prelogin_status() -> Result<crate::autostart::MacosPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::get_macos_prelogin_status()).await
}

#[tauri::command]
pub async fn get_keep_awake_status(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::KeepAwakeStatus, String> {
    Box::pin(kuku_remote_backend::ops::get_keep_awake_status(&state)).await
}

#[tauri::command]
pub async fn set_keep_awake_preferences(
    enabled: Option<bool>,
    prevent_lid_sleep: Option<bool>,
    only_on_ac_power: Option<bool>,
    state: State<'_, RemoteAppState>,
    app: AppHandle,
) -> Result<kuku_remote_backend::KeepAwakeStatus, String> {
    let status = Box::pin(kuku_remote_backend::ops::set_keep_awake_preferences(
        &state,
        enabled,
        prevent_lid_sleep,
        only_on_ac_power,
    ))
    .await?;
    #[cfg(not(mobile))]
    {
        crate::desktop_tray::refresh_desktop_tray_and_guard(&app);
        let _ = app.emit("keep-awake-updated", &status);
    }
    #[cfg(mobile)]
    let _ = &app;
    Ok(status)
}

#[tauri::command]
pub async fn install_macos_prelogin_service(
    state: State<'_, RemoteAppState>,
) -> Result<crate::autostart::MacosPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::install_macos_prelogin_service(&state)).await
}

#[tauri::command]
pub async fn uninstall_macos_prelogin_service() -> Result<crate::autostart::MacosPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::uninstall_macos_prelogin_service()).await
}

#[tauri::command]
pub async fn trigger_macos_filevault_authrestart() -> Result<(), String> {
    Box::pin(kuku_remote_backend::ops::trigger_macos_filevault_authrestart()).await
}

#[tauri::command]
pub async fn get_windows_prelogin_status() -> Result<crate::win_service::WindowsPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::get_windows_prelogin_status()).await
}

#[tauri::command]
pub async fn install_windows_prelogin_service(
    state: State<'_, RemoteAppState>,
) -> Result<crate::win_service::WindowsPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::install_windows_prelogin_service(&state)).await
}

#[tauri::command]
pub async fn uninstall_windows_prelogin_service() -> Result<crate::win_service::WindowsPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::uninstall_windows_prelogin_service()).await
}

#[tauri::command]
pub async fn get_linux_prelogin_status() -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::get_linux_prelogin_status()).await
}

#[tauri::command]
pub async fn install_linux_prelogin_service(
    state: State<'_, RemoteAppState>,
) -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::install_linux_prelogin_service(&state)).await
}

#[tauri::command]
pub async fn uninstall_linux_prelogin_service() -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::uninstall_linux_prelogin_service()).await
}

#[tauri::command]
pub async fn set_linux_prefer_drm_capture(
    enabled: bool,
    state: State<'_, RemoteAppState>,
) -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    Box::pin(kuku_remote_backend::ops::set_linux_prefer_drm_capture(
        enabled, &state,
    ))
    .await
}

#[tauri::command]
pub async fn set_linux_close_portal_on_idle(
    enabled: bool,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_linux_close_portal_on_idle(
        &state, enabled,
    ))
    .await
}

#[tauri::command]
pub async fn reset_linux_wayland_portal_token(
    state: State<'_, RemoteAppState>,
) -> Result<crate::desktop_host::DesktopPermissionStatus, String> {
    Box::pin(kuku_remote_backend::ops::reset_linux_wayland_portal_token(
        &state,
    ))
    .await
}

#[tauri::command]
pub async fn get_virtual_display_host_status() -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    Box::pin(kuku_remote_backend::ops::get_virtual_display_host_status()).await
}

#[tauri::command]
pub async fn set_headless_virtual_display_pref(
    enabled: bool,
    state: State<'_, RemoteAppState>,
) -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    Box::pin(kuku_remote_backend::ops::set_headless_virtual_display_pref(
        enabled, &state,
    ))
    .await
}

#[tauri::command]
pub async fn prepare_local_virtual_display_driver(
    activate_now: Option<bool>,
) -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    Box::pin(kuku_remote_backend::ops::prepare_local_virtual_display_driver(activate_now)).await
}

#[tauri::command]
pub async fn set_local_virtual_display_active(
    active: bool,
    width: Option<u32>,
    height: Option<u32>,
    hi_dpi: Option<bool>,
) -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    Box::pin(kuku_remote_backend::ops::set_local_virtual_display_active_with_preset(
        active, width, height, hi_dpi,
    ))
    .await
}

#[tauri::command]
pub async fn request_desktop_permission(
    kind: String,
    state: State<'_, RemoteAppState>,
) -> Result<crate::desktop_host::DesktopPermissionStatus, String> {
    Box::pin(kuku_remote_backend::ops::request_desktop_permission(kind, &state)).await
}

#[tauri::command]
pub fn open_macos_files_privacy_settings() -> Result<bool, String> {
    crate::desktop_host::open_files_and_folders_privacy_settings()
}

#[tauri::command]
pub async fn request_mobile_screen_capture(app: AppHandle) -> Result<serde_json::Value, String> {
    #[cfg(all(target_os = "android", feature = "role-agent"))]
    {
        use tauri::Manager;
        let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>() else {
            return Err("当前版本未启用手机被控组件（请安装 KuKu 远程全能版或守护版）".into());
        };
        let h_app = app.clone();
        tokio::task::spawn_blocking(move || {
            let h = h_app
                .try_state::<crate::KukuAndroidAgentHandle>()
                .ok_or_else(|| "Android agent plugin unavailable".to_owned())?;
            h.0.run_mobile_plugin::<serde_json::Value>("requestScreenCapture", serde_json::json!({}))
                .map_err(|e| format!("开启屏幕录制失败: {e}"))
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| {
            let _ = handle;
            r
        })
    }
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        unsafe extern "C" {
            fn kuku_ios_start_screen_capture() -> i32;
        }
        tokio::task::spawn_blocking(move || {
            let ok = unsafe { kuku_ios_start_screen_capture() != 0 };
            if ok {
                Ok(serde_json::json!({ "capturing": true }))
            } else {
                Err("iOS ReplayKit 屏幕共享未授权或被取消".to_owned())
            }
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(not(any(all(target_os = "android", feature = "role-agent"), target_os = "ios")))]
    {
        let _ = app;
        Err("mobile screen capture is only supported on Android (Full/Agent) and iOS".into())
    }
}

#[tauri::command]
pub fn open_mobile_permission_wizard(
    step: String,
    app: AppHandle,
) -> Result<serde_json::Value, String> {
    #[cfg(all(target_os = "android", feature = "role-agent"))]
    {
        use tauri::Manager;
        let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>() else {
            return Err("当前版本未启用手机被控组件".into());
        };
        handle
            .0
            .run_mobile_plugin::<serde_json::Value>(
                "openPermissionWizard",
                serde_json::json!({ "step": step }),
            )
            .map_err(|e| format!("无法打开权限引导: {e}"))
    }
    #[cfg(not(all(target_os = "android", feature = "role-agent")))]
    {
        let _ = (step, app);
        Ok(serde_json::json!({ "opened": false }))
    }
}

#[tauri::command]
pub fn set_mobile_system_bar_theme(light: bool, app: AppHandle) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        unsafe extern "C" {
            fn kuku_ios_set_status_bar_theme(light_ui: bool);
        }
        unsafe { kuku_ios_set_status_bar_theme(light) };
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        #[cfg(any(feature = "role-controller", feature = "role-agent"))]
        use tauri::Manager;
        #[cfg(feature = "role-agent")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>() {
            let _ = handle.0.run_mobile_plugin::<serde_json::Value>(
                "setSystemBarTheme",
                serde_json::json!({ "light": light }),
            );
            return Ok(());
        }
        #[cfg(feature = "role-controller")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>() {
            let _ = handle.0.run_mobile_plugin::<serde_json::Value>(
                "setSystemBarTheme",
                serde_json::json!({ "light": light }),
            );
            return Ok(());
        }
        let _ = (light, app);
        Ok(())
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = (light, app);
        Ok(())
    }
}

#[tauri::command]
pub async fn check_mobile_biometric(app: AppHandle) -> bool {
    #[cfg(target_os = "android")]
    {
        tauri::async_runtime::spawn_blocking(move || {
            use tauri::Manager;
            let _ = &app;
            #[cfg(feature = "role-agent")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>()
                && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>(
                    "checkBiometric",
                    serde_json::json!({}),
                )
            {
                return res
                    .get("available")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            }
            #[cfg(feature = "role-controller")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>()
                && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>(
                    "checkBiometric",
                    serde_json::json!({}),
                )
            {
                return res
                    .get("available")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
            }
            false
        })
        .await
        .unwrap_or(false)
    }
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        unsafe extern "C" {
            fn kuku_ios_biometric_available() -> i32;
        }
        tauri::async_runtime::spawn_blocking(|| unsafe { kuku_ios_biometric_available() != 0 })
            .await
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = app;
        false
    }
}

#[tauri::command]
pub async fn authenticate_mobile_biometric(
    title: Option<String>,
    subtitle: Option<String>,
    cancel_text: Option<String>,
    app: AppHandle,
) -> Result<bool, String> {
    #[cfg(target_os = "android")]
    {
        let t = title.unwrap_or_else(|| "KuKu 远程安全锁".into());
        let s = subtitle.unwrap_or_else(|| "请验证指纹或生物识别解锁".into());
        let c = cancel_text.unwrap_or_else(|| "使用密码/手势".into());
        tokio::task::spawn_blocking(move || {
            use tauri::Manager;
            #[cfg(feature = "role-agent")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>() {
                let res = handle
                    .0
                    .run_mobile_plugin::<serde_json::Value>(
                        "authenticateBiometric",
                        serde_json::json!({ "title": t, "subtitle": s, "cancelText": c }),
                    )
                    .map_err(|e| e.to_string())?;
                return Ok(res
                    .get("authenticated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false));
            }
            #[cfg(feature = "role-controller")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>() {
                let res = handle
                    .0
                    .run_mobile_plugin::<serde_json::Value>(
                        "authenticateBiometric",
                        serde_json::json!({ "title": t, "subtitle": s, "cancelText": c }),
                    )
                    .map_err(|e| e.to_string())?;
                return Ok(res
                    .get("authenticated")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false));
            }
            Ok(false)
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (title, cancel_text, app);
        let reason = subtitle.unwrap_or_else(|| "验证面容 ID 或触控 ID 以解锁 KuKu 远程".into());
        tokio::task::spawn_blocking(move || {
            unsafe extern "C" {
                fn kuku_ios_authenticate_biometric(reason_utf8: *const std::ffi::c_char) -> i32;
            }
            let cstr = std::ffi::CString::new(reason).unwrap_or_default();
            Ok(unsafe { kuku_ios_authenticate_biometric(cstr.as_ptr()) != 0 })
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = (title, subtitle, cancel_text, app);
        Ok(false)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MobileCameraPermissionStatus {
    pub granted: bool,
    pub permanently_denied: bool,
    pub can_ask_again: bool,
}

#[tauri::command]
pub async fn ensure_mobile_camera_permission_detail(
    app: AppHandle,
    request: Option<bool>,
) -> Result<MobileCameraPermissionStatus, String> {
    #[cfg(target_os = "android")]
    {
        let should_request = request.unwrap_or(true);
        tokio::task::spawn_blocking(move || {
            #[cfg(any(feature = "role-agent", feature = "role-controller"))]
            use tauri::Manager;
            #[cfg(feature = "role-agent")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>() {
                let res = handle
                    .0
                    .run_mobile_plugin::<serde_json::Value>(
                        "ensureCameraPermission",
                        serde_json::json!({ "request": should_request }),
                    )
                    .map_err(|e| e.to_string())?;
                let granted = res.get("granted").and_then(|v| v.as_bool()).unwrap_or(false);
                let permanently_denied = res
                    .get("permanentlyDenied")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let can_ask_again = res
                    .get("canAskAgain")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(!granted && !permanently_denied);
                return Ok(MobileCameraPermissionStatus {
                    granted,
                    permanently_denied,
                    can_ask_again,
                });
            }
            #[cfg(feature = "role-controller")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>() {
                let res = handle
                    .0
                    .run_mobile_plugin::<serde_json::Value>(
                        "ensureCameraPermission",
                        serde_json::json!({ "request": should_request }),
                    )
                    .map_err(|e| e.to_string())?;
                let granted = res.get("granted").and_then(|v| v.as_bool()).unwrap_or(false);
                let permanently_denied = res
                    .get("permanentlyDenied")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let can_ask_again = res
                    .get("canAskAgain")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(!granted && !permanently_denied);
                return Ok(MobileCameraPermissionStatus {
                    granted,
                    permanently_denied,
                    can_ask_again,
                });
            }
            #[cfg(not(any(feature = "role-agent", feature = "role-controller")))]
            let _ = (&app, should_request);
            Ok(MobileCameraPermissionStatus {
                granted: false,
                permanently_denied: false,
                can_ask_again: true,
            })
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (app, request);
        let granted = tokio::task::spawn_blocking(move || {
            unsafe extern "C" {
                fn kuku_ios_ensure_camera_permission() -> i32;
            }
            unsafe { kuku_ios_ensure_camera_permission() != 0 }
        })
        .await
        .map_err(|e| e.to_string())?;
        Ok(MobileCameraPermissionStatus {
            granted,
            permanently_denied: !granted,
            can_ask_again: false,
        })
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = (app, request);
        Ok(MobileCameraPermissionStatus {
            granted: true,
            permanently_denied: false,
            can_ask_again: true,
        })
    }
}

#[tauri::command]
pub async fn ensure_mobile_camera_permission(app: AppHandle) -> bool {
    ensure_mobile_camera_permission_detail(app, Some(true))
        .await
        .map(|status| status.granted)
        .unwrap_or(false)
}

#[tauri::command]
pub async fn open_mobile_app_settings(app: AppHandle) -> Result<bool, String> {
    #[cfg(target_os = "android")]
    {
        tokio::task::spawn_blocking(move || {
            #[cfg(any(feature = "role-agent", feature = "role-controller"))]
            use tauri::Manager;
            #[cfg(feature = "role-agent")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>() {
                let res = handle
                    .0
                    .run_mobile_plugin::<serde_json::Value>(
                        "openAppSettings",
                        serde_json::json!({}),
                    )
                    .map_err(|e| e.to_string())?;
                return Ok(res.get("opened").and_then(|v| v.as_bool()).unwrap_or(false));
            }
            #[cfg(feature = "role-controller")]
            if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>() {
                let res = handle
                    .0
                    .run_mobile_plugin::<serde_json::Value>(
                        "openAppSettings",
                        serde_json::json!({}),
                    )
                    .map_err(|e| e.to_string())?;
                return Ok(res.get("opened").and_then(|v| v.as_bool()).unwrap_or(false));
            }
            #[cfg(not(any(feature = "role-agent", feature = "role-controller")))]
            let _ = &app;
            Ok(false)
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        Ok(false)
    }
}

#[cfg(target_os = "android")]
fn android_read_system_clipboard_snapshot(app: &AppHandle) -> Result<(String, u64, u64), String> {
    #[cfg(feature = "role-agent")]
    {
        use tauri::Manager;
        if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>()
            && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>(
                "getSystemClipboard",
                serde_json::json!({}),
            )
            && let Some(txt) = res.get("text").and_then(|v| v.as_str())
        {
            let seq = res.get("seq").and_then(|v| v.as_u64()).unwrap_or(0);
            let updated_at_ms = res
                .get("updatedAtMs")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            return Ok((txt.to_owned(), seq, updated_at_ms));
        }
    }
    #[cfg(feature = "role-controller")]
    {
        use tauri::Manager;
        if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>()
            && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>(
                "getSystemClipboard",
                serde_json::json!({}),
            )
            && let Some(txt) = res.get("text").and_then(|v| v.as_str())
        {
            let seq = res.get("seq").and_then(|v| v.as_u64()).unwrap_or(0);
            let updated_at_ms = res
                .get("updatedAtMs")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            return Ok((txt.to_owned(), seq, updated_at_ms));
        }
    }
    let _ = app;
    Err("clipboard_fallback".into())
}

#[cfg(target_os = "android")]
fn android_write_system_clipboard_text(app: &AppHandle, text: &str) -> Result<(), String> {
    #[cfg(feature = "role-agent")]
    {
        use tauri::Manager;
        if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>()
            && handle
                .0
                .run_mobile_plugin::<serde_json::Value>(
                    "setSystemClipboard",
                    serde_json::json!({ "text": text }),
                )
                .is_ok()
        {
            return Ok(());
        }
    }
    #[cfg(feature = "role-controller")]
    {
        use tauri::Manager;
        if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>()
            && handle
                .0
                .run_mobile_plugin::<serde_json::Value>(
                    "setSystemClipboard",
                    serde_json::json!({ "text": text }),
                )
                .is_ok()
        {
            return Ok(());
        }
    }
    let _ = (app, text);
    Err("clipboard_fallback".into())
}

#[cfg(target_os = "linux")]
struct LinuxGtkTargetFlags {
    include_files: bool,
    fallback_uri_list: bool,
    has_text: bool,
    has_image_png: bool,
}

#[cfg(target_os = "linux")]
fn build_linux_gtk_empty_bundle(
    preserve_cached: bool,
) -> crate::desktop_host::LocalClipboardBundle {
    let (seq, updated_at_ms) = if preserve_cached {
        crate::desktop_host::read_cached_linux_clip_seq()
    } else {
        crate::desktop_host::bump_or_read_linux_clip_seq("empty", false)
    };
    let age_ms = crate::desktop_host::clipboard_age_ms(updated_at_ms);
    crate::desktop_host::LocalClipboardBundle {
        kind: "empty".into(),
        text: String::new(),
        files: Vec::new(),
        seq,
        updated_at_ms,
        age_ms,
        image_png_base64: None,
        image_sha256: None,
    }
}

#[cfg(target_os = "linux")]
fn request_linux_gtk_image_or_empty(
    clipboard: &gtk::Clipboard,
    tx: tokio::sync::oneshot::Sender<Option<crate::desktop_host::LocalClipboardBundle>>,
    preserve_cached_on_empty: bool,
) {
    let png_atom = gdk::Atom::intern("image/png");
    clipboard.request_contents(&png_atom, move |_clipboard, sel| {
        let raw_png = if sel.length() > 0 { sel.data() } else { Vec::new() };
        if !raw_png.is_empty()
            && let Some(fitted) = crate::desktop_host::fit_clipboard_png_bytes(raw_png)
            && crate::desktop_host::is_valid_png_bytes(&fitted)
        {
            let sha = crate::desktop_host::sha256_hex_bytes(&fitted);
            let fp = format!("image:{sha}");
            let (seq, updated_at_ms) =
                crate::desktop_host::bump_or_read_linux_clip_seq(&fp, false);
            let age_ms = crate::desktop_host::clipboard_age_ms(updated_at_ms);
            let _ = tx.send(Some(crate::desktop_host::LocalClipboardBundle {
                kind: "image".into(),
                text: String::new(),
                files: Vec::new(),
                seq,
                updated_at_ms,
                age_ms,
                image_png_base64: Some(kuku_remote::base64_encode(&fitted)),
                image_sha256: Some(sha),
            }));
            return;
        }
        let _ = tx.send(Some(build_linux_gtk_empty_bundle(
            preserve_cached_on_empty,
        )));
    });
}

#[cfg(target_os = "linux")]
fn request_linux_gtk_text_then_image(
    clipboard: &gtk::Clipboard,
    has_image_png: bool,
    tx: tokio::sync::oneshot::Sender<Option<crate::desktop_host::LocalClipboardBundle>>,
    preserve_cached_on_empty: bool,
) {
    clipboard.request_text(move |clipboard, maybe_text| {
        if let Some(text) = maybe_text
            && !text.is_empty()
            && !crate::desktop_host::looks_like_binary_png_text(text)
        {
            let fp = format!(
                "text:{:x}",
                crate::desktop_host::fast_hash_frame_u64(text.as_bytes())
            );
            let (seq, updated_at_ms) =
                crate::desktop_host::bump_or_read_linux_clip_seq(&fp, false);
            let age_ms = crate::desktop_host::clipboard_age_ms(updated_at_ms);
            let _ = tx.send(Some(crate::desktop_host::LocalClipboardBundle {
                kind: "text".into(),
                text: text.to_owned(),
                files: Vec::new(),
                seq,
                updated_at_ms,
                age_ms,
                image_png_base64: None,
                image_sha256: None,
            }));
            return;
        }
        if has_image_png {
            request_linux_gtk_image_or_empty(clipboard, tx, preserve_cached_on_empty);
        } else {
            let _ = tx.send(Some(build_linux_gtk_empty_bundle(
                preserve_cached_on_empty,
            )));
        }
    });
}

#[cfg(target_os = "linux")]
fn request_linux_gtk_uri_then_fallback(
    clipboard: &gtk::Clipboard,
    is_gnome: bool,
    flags: LinuxGtkTargetFlags,
    tx: tokio::sync::oneshot::Sender<Option<crate::desktop_host::LocalClipboardBundle>>,
) {
    let atom_name = if is_gnome {
        "x-special/gnome-copied-files"
    } else {
        "text/uri-list"
    };
    let atom = gdk::Atom::intern(atom_name);
    clipboard.request_contents(&atom, move |clipboard, sel| {
        let raw_bytes = if sel.length() > 0 { sel.data() } else { Vec::new() };
        if !raw_bytes.is_empty() {
            let raw = String::from_utf8_lossy(&raw_bytes);
            match crate::desktop_host::classify_linux_uri_probe_outcome(
                flags.include_files,
                &raw,
                is_gnome,
            ) {
                crate::desktop_host::LinuxUriProbeOutcome::Files { fingerprint, files } => {
                    let (seq, updated_at_ms) =
                        crate::desktop_host::bump_or_read_linux_clip_seq(&fingerprint, false);
                    let age_ms = crate::desktop_host::clipboard_age_ms(updated_at_ms);
                    let _ = tx.send(Some(crate::desktop_host::LocalClipboardBundle {
                        kind: "files".into(),
                        text: String::new(),
                        files,
                        seq,
                        updated_at_ms,
                        age_ms,
                        image_png_base64: None,
                        image_sha256: None,
                    }));
                    return;
                }
                crate::desktop_host::LinuxUriProbeOutcome::Cut => {
                    if flags.has_text {
                        request_linux_gtk_text_then_image(
                            clipboard,
                            flags.has_image_png,
                            tx,
                            false,
                        );
                    } else if flags.has_image_png {
                        request_linux_gtk_image_or_empty(clipboard, tx, false);
                    } else {
                        let _ = tx.send(Some(build_linux_gtk_empty_bundle(false)));
                    }
                    return;
                }
                crate::desktop_host::LinuxUriProbeOutcome::Empty => {}
            }
        }
        if is_gnome && flags.fallback_uri_list {
            let next_flags = LinuxGtkTargetFlags {
                fallback_uri_list: false,
                ..flags
            };
            request_linux_gtk_uri_then_fallback(clipboard, false, next_flags, tx);
            return;
        }
        let preserve_cached_on_empty =
            raw_bytes.is_empty() && !flags.has_text && !flags.has_image_png;
        if flags.has_text {
            request_linux_gtk_text_then_image(
                clipboard,
                flags.has_image_png,
                tx,
                preserve_cached_on_empty,
            );
        } else if flags.has_image_png {
            request_linux_gtk_image_or_empty(clipboard, tx, preserve_cached_on_empty);
        } else {
            let _ = tx.send(Some(build_linux_gtk_empty_bundle(
                preserve_cached_on_empty,
            )));
        }
    });
}

/// Reads the Linux clipboard in-process via GTK3 async callbacks on the GTK main thread
/// (`request_contents(TARGETS)` -> `SelectionData::targets()` -> `request_contents` /
/// `request_text`), avoiding external `wl-paste` subprocesses that create transient
/// `xdg_toplevel` surfaces and trigger focus/blur loops + Ubuntu Dock ghost icons on
/// GNOME Wayland (GitHub #133).
#[cfg(target_os = "linux")]
async fn read_linux_gtk_clipboard_bundle(
    app: &AppHandle,
    include_files: bool,
) -> Result<Option<crate::desktop_host::LocalClipboardBundle>, String> {
    let (tx, rx) =
        tokio::sync::oneshot::channel::<Option<crate::desktop_host::LocalClipboardBundle>>();
    if let Err(err) = app.run_on_main_thread(move || {
        let Some(display) = gdk::Display::default() else {
            let _ = tx.send(None);
            return;
        };
        let clipboard = gtk::Clipboard::for_display(&display, &gdk::SELECTION_CLIPBOARD);
        // Non-blocking GTK3 target query: `gtk_clipboard_request_targets` is implemented in
        // GTK3 as `request_contents(TARGETS)` + `SelectionData::targets()`.
        let targets_atom = gdk::Atom::intern("TARGETS");
        clipboard.request_contents(&targets_atom, move |clipboard, selection_data| {
            let offered = selection_data.targets().unwrap_or_default();
            let offered_is_empty = offered.is_empty();
            let mut has_gnome_copied_files = false;
            let mut has_uri_list = false;
            let mut has_text = false;
            let mut has_image_png = false;
            for atom in offered {
                let name = atom.name();
                let mime = name.as_str().trim().to_ascii_lowercase();
                if mime == "x-special/gnome-copied-files" {
                    has_gnome_copied_files = true;
                } else if mime == "text/uri-list" {
                    has_uri_list = true;
                } else if mime == "text/plain"
                    || mime.starts_with("text/plain;")
                    || mime == "utf8_string"
                    || mime == "string"
                    || mime == "text"
                {
                    has_text = true;
                } else if mime == "image/png" {
                    has_image_png = true;
                }
            }
            if has_gnome_copied_files || has_uri_list {
                let is_gnome = has_gnome_copied_files;
                let flags = LinuxGtkTargetFlags {
                    include_files,
                    fallback_uri_list: is_gnome && has_uri_list,
                    has_text,
                    has_image_png,
                };
                request_linux_gtk_uri_then_fallback(clipboard, is_gnome, flags, tx);
            } else if has_text {
                request_linux_gtk_text_then_image(clipboard, has_image_png, tx, false);
            } else if has_image_png {
                request_linux_gtk_image_or_empty(clipboard, tx, false);
            } else {
                request_linux_gtk_text_then_image(clipboard, false, tx, offered_is_empty);
            }
        });
    }) {
        tracing::debug!(error = %err, "linux gtk clipboard main-thread dispatch failed");
        return Ok(None);
    }
    match tokio::time::timeout(std::time::Duration::from_millis(400), rx).await {
        Ok(Ok(bundle_opt)) => Ok(bundle_opt),
        Ok(Err(_)) | Err(_) => Ok(Some(build_linux_gtk_empty_bundle(true))),
    }
}

#[cfg(target_os = "linux")]
async fn read_linux_gtk_clipboard_text(app: &AppHandle) -> Result<Option<String>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel::<Option<String>>();
    if let Err(err) = app.run_on_main_thread(move || {
        let Some(display) = gdk::Display::default() else {
            let _ = tx.send(None);
            return;
        };
        let clipboard = gtk::Clipboard::for_display(&display, &gdk::SELECTION_CLIPBOARD);
        clipboard.request_text(move |_clipboard, maybe_text| {
            let text = maybe_text
                .filter(|t| !crate::desktop_host::looks_like_binary_png_text(t))
                .map(str::to_owned)
                .unwrap_or_default();
            let _ = tx.send(Some(text));
        });
    }) {
        tracing::debug!(error = %err, "linux gtk clipboard text dispatch failed");
        return Ok(None);
    }
    match tokio::time::timeout(std::time::Duration::from_millis(400), rx).await {
        Ok(Ok(text_opt)) => Ok(text_opt),
        Ok(Err(_)) | Err(_) => Ok(Some(String::new())),
    }
}

#[cfg(target_os = "linux")]
async fn write_linux_gtk_clipboard_text(app: &AppHandle, text: String) -> Result<bool, String> {
    let (tx, rx) = tokio::sync::oneshot::channel::<bool>();
    app.run_on_main_thread(move || {
        let Some(display) = gdk::Display::default() else {
            let _ = tx.send(false);
            return;
        };
        let clipboard = gtk::Clipboard::for_display(&display, &gdk::SELECTION_CLIPBOARD);
        clipboard.set_text(&text);
        let _ = tx.send(true);
    })
    .map_err(|e| format!("linux gtk clipboard write dispatch failed: {e}"))?;
    match tokio::time::timeout(std::time::Duration::from_millis(400), rx).await {
        Ok(Ok(written)) => Ok(written),
        Ok(Err(_)) | Err(_) => Ok(false),
    }
}

#[tauri::command]
pub async fn read_local_clipboard_text(app: AppHandle) -> Result<String, String> {
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        tokio::task::spawn_blocking(move || {
            unsafe extern "C" {
                fn kuku_ios_get_clipboard() -> *mut std::ffi::c_char;
                fn kuku_ios_free_str(ptr: *mut std::ffi::c_char);
            }
            let raw = unsafe { kuku_ios_get_clipboard() };
            if raw.is_null() {
                return Ok(String::new());
            }
            let txt = unsafe { std::ffi::CStr::from_ptr(raw) }
                .to_string_lossy()
                .into_owned();
            unsafe { kuku_ios_free_str(raw) };
            Ok(txt)
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(target_os = "android")]
    {
        android_read_system_clipboard_snapshot(&app).map(|(txt, _, _)| txt)
    }
    #[cfg(target_os = "linux")]
    {
        Box::pin(async move {
            match read_linux_gtk_clipboard_text(&app).await? {
                Some(text) => Ok(text),
                None if crate::desktop_host::is_linux_wayland_clipboard_env() => Ok(String::new()),
                None => tokio::task::spawn_blocking(crate::desktop_host::get_clipboard)
                    .await
                    .map_err(|e| e.to_string())?,
            }
        })
        .await
    }
    #[cfg(not(any(target_os = "ios", target_os = "android", target_os = "linux")))]
    {
        let _ = app;
        tokio::task::spawn_blocking(crate::desktop_host::get_clipboard)
            .await
            .map_err(|e| e.to_string())?
    }
}

#[tauri::command]
pub async fn read_local_clipboard_bundle(
    app: AppHandle,
    suppress_echo: Option<bool>,
    suppress_host_id: Option<String>,
    include_files: Option<bool>,
) -> Result<crate::desktop_host::LocalClipboardBundle, String> {
    Box::pin(async move {
        let should_suppress = suppress_echo.unwrap_or(false);
        let want_files = include_files.unwrap_or(false)
            && kuku_remote_backend::is_clipboard_file_sync_enabled();
        let target_host = suppress_host_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        #[cfg(target_os = "linux")]
        let bundle = {
            match read_linux_gtk_clipboard_bundle(&app, want_files).await? {
                Some(bundle) => bundle,
                None if crate::desktop_host::is_linux_wayland_clipboard_env() => {
                    // Never fall back to spawning `wl-paste` on Wayland GUI (GitHub #133).
                    build_linux_gtk_empty_bundle(true)
                }
                None => tokio::task::spawn_blocking(move || {
                    crate::desktop_host::read_local_clipboard_bundle_ex(want_files)
                })
                .await
                .map_err(|e| e.to_string())??,
            }
        };
        #[cfg(not(any(target_os = "ios", target_os = "android", target_os = "linux")))]
        let bundle = {
            let _ = app;
            tokio::task::spawn_blocking(move || {
                crate::desktop_host::read_local_clipboard_bundle_ex(want_files)
            })
            .await
            .map_err(|e| e.to_string())??
        };
        #[cfg(target_os = "android")]
        let bundle = {
            let _ = want_files;
            let (text, seq, updated_at_ms) = android_read_system_clipboard_snapshot(&app)?;
            let kind = if text.is_empty() {
                "empty".to_owned()
            } else {
                "text".to_owned()
            };
            let age_ms = crate::desktop_host::clipboard_age_ms(updated_at_ms);
            crate::desktop_host::LocalClipboardBundle {
                kind,
                text,
                files: Vec::new(),
                seq,
                updated_at_ms,
                age_ms,
                image_png_base64: None,
                image_sha256: None,
            }
        };
        #[cfg(target_os = "ios")]
        let bundle = {
            let _ = (app, want_files);
            let skip_stale_unprompted = should_suppress;
            tokio::task::spawn_blocking(move || {
                unsafe extern "C" {
                    fn kuku_ios_get_clipboard_meta(
                        out_seq: *mut u64,
                        out_updated_at_ms: *mut u64,
                        out_has_strings: *mut i32,
                        out_is_cached: *mut i32,
                    );
                    fn kuku_ios_get_clipboard() -> *mut std::ffi::c_char;
                    fn kuku_ios_free_str(ptr: *mut std::ffi::c_char);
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
                if has_strings == 0 || (skip_stale_unprompted && updated_at_ms == 0 && is_cached == 0)
                {
                    let age_ms = crate::desktop_host::clipboard_age_ms(updated_at_ms);
                    return Ok::<_, String>(crate::desktop_host::LocalClipboardBundle {
                        kind: "empty".to_owned(),
                        text: String::new(),
                        files: Vec::new(),
                        seq,
                        updated_at_ms,
                        age_ms,
                        image_png_base64: None,
                        image_sha256: None,
                    });
                }
                let raw = unsafe { kuku_ios_get_clipboard() };
                let text = if raw.is_null() {
                    String::new()
                } else {
                    let s = unsafe { std::ffi::CStr::from_ptr(raw) }
                        .to_string_lossy()
                        .into_owned();
                    unsafe { kuku_ios_free_str(raw) };
                    s
                };
                let kind = if text.is_empty() {
                    "empty".to_owned()
                } else {
                    "text".to_owned()
                };
                let age_ms = crate::desktop_host::clipboard_age_ms(updated_at_ms);
                Ok(crate::desktop_host::LocalClipboardBundle {
                    kind,
                    text,
                    files: Vec::new(),
                    seq,
                    updated_at_ms,
                    age_ms,
                    image_png_base64: None,
                    image_sha256: None,
                })
            })
            .await
            .map_err(|e| e.to_string())??
        };
        if should_suppress && is_suppressed_clipboard_echo(&bundle, target_host.as_deref()) {
            return Ok(crate::desktop_host::LocalClipboardBundle {
                kind: "empty".to_owned(),
                text: String::new(),
                files: Vec::new(),
                seq: bundle.seq,
                updated_at_ms: bundle.updated_at_ms,
                age_ms: bundle.age_ms,
                image_png_base64: None,
                image_sha256: None,
            });
        }
        Ok(bundle)
    })
    .await
}

#[tauri::command]
pub async fn write_local_clipboard_text(
    text: String,
    source_host_id: Option<String>,
    app: AppHandle,
) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        let _ = (&app, &source_host_id);
        tokio::task::spawn_blocking(move || {
            unsafe extern "C" {
                fn kuku_ios_set_clipboard(utf8: *const std::ffi::c_char) -> i32;
            }
            let cstr = std::ffi::CString::new(text).map_err(|e| e.to_string())?;
            if unsafe { kuku_ios_set_clipboard(cstr.as_ptr()) } != 0 {
                Ok(())
            } else {
                Err("UIPasteboard write failed".into())
            }
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(target_os = "android")]
    {
        let _ = source_host_id;
        android_write_system_clipboard_text(&app, &text)
    }
    #[cfg(target_os = "linux")]
    {
        Box::pin(async move {
            let normalized_source = source_host_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let source_for_event = normalized_source.clone();
            let text_sha256 = clipboard_text_digest(&text);
            let wrote_via_gtk = write_linux_gtk_clipboard_text(&app, text.clone())
                .await
                .unwrap_or(false);
            let seq = if wrote_via_gtk {
                let (seq_after, _) =
                    crate::desktop_host::record_linux_clipboard_text_written(&text);
                if let Some(src_host) = normalized_source {
                    record_suppressed_clipboard_text_echo(text_sha256, seq_after, src_host);
                }
                seq_after
            } else if crate::desktop_host::is_linux_wayland_clipboard_env() {
                return Err(
                    "CAPABILITY_UNSUPPORTED: Linux Wayland GTK display unavailable for clipboard write"
                        .into(),
                );
            } else {
                tokio::task::spawn_blocking(move || {
                    crate::desktop_host::set_clipboard(&text)?;
                    let (seq_after, _) = crate::desktop_host::read_cached_linux_clip_seq();
                    if let Some(src_host) = normalized_source {
                        record_suppressed_clipboard_text_echo(text_sha256, seq_after, src_host);
                    }
                    Ok::<u64, String>(seq_after)
                })
                .await
                .map_err(|e| e.to_string())??
            };
            emit_local_clipboard_changed(&app, seq, source_for_event, "text");
            Ok(())
        })
        .await
    }
    #[cfg(not(any(target_os = "ios", target_os = "android", target_os = "linux")))]
    {
        Box::pin(async move {
            let normalized_source = source_host_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let source_for_event = normalized_source.clone();
            let seq = tokio::task::spawn_blocking(move || {
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                let _write_guard = RemoteClipboardWriteGuard::enter();
                let text_sha256 = clipboard_text_digest(&text);
                crate::desktop_host::set_clipboard(&text)?;
                let seq_after = crate::desktop_host::poll_clipboard_seq_probe();
                #[cfg(any(target_os = "macos", target_os = "windows"))]
                if seq_after != 0 {
                    record_last_remote_clipboard_write_seq(seq_after);
                }
                if let Some(src_host) = normalized_source {
                    record_suppressed_clipboard_text_echo(text_sha256, seq_after, src_host);
                }
                Ok::<u64, String>(seq_after)
            })
            .await
            .map_err(|e| e.to_string())??;
            emit_local_clipboard_changed(&app, seq, source_for_event, "text");
            Ok(())
        })
        .await
    }
}

#[tauri::command]
pub fn set_mobile_keep_screen_awake(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        unsafe extern "C" {
            fn kuku_ios_set_keep_screen_awake(enabled: i32);
        }
        unsafe {
            kuku_ios_set_keep_screen_awake(if enabled { 1 } else { 0 });
        }
    }
    #[cfg(not(target_os = "ios"))]
    let _ = enabled;
    Ok(())
}

#[tauri::command]
pub fn trigger_mobile_haptic(kind: Option<String>) -> Result<(), String> {
    #[cfg(target_os = "ios")]
    {
        let style = match kind.as_deref() {
            Some("medium") => 1,
            Some("rigid") | Some("heavy") => 2,
            _ => 0,
        };
        unsafe extern "C" {
            fn kuku_ios_haptic_tap(style: i32);
        }
        unsafe {
            kuku_ios_haptic_tap(style);
        }
    }
    #[cfg(not(target_os = "ios"))]
    let _ = kind;
    Ok(())
}

#[tauri::command]
pub async fn decode_qr_rgba_frame(
    width: u32,
    height: u32,
    rgba_base64: String,
) -> Result<Option<String>, String> {
    #[cfg(target_os = "ios")]
    {
        if width == 0 || height == 0 || width > 4096 || height > 4096 {
            return Ok(None);
        }
        let bytes = kuku_remote::base64_decode(&rgba_base64)
            .ok_or_else(|| "invalid base64 QR frame".to_owned())?;
        let expected = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4);
        if bytes.len() < expected {
            return Ok(None);
        }
        tokio::task::spawn_blocking(move || {
            unsafe extern "C" {
                fn kuku_ios_decode_qr_rgba(
                    rgba: *const u8,
                    width: u32,
                    height: u32,
                ) -> *mut std::ffi::c_char;
                fn kuku_ios_free_str(ptr: *mut std::ffi::c_char);
            }
            let raw = unsafe { kuku_ios_decode_qr_rgba(bytes.as_ptr(), width, height) };
            if raw.is_null() {
                return Ok(None);
            }
            let txt = unsafe { std::ffi::CStr::from_ptr(raw) }
                .to_string_lossy()
                .trim()
                .to_owned();
            unsafe { kuku_ios_free_str(raw) };
            Ok((!txt.is_empty()).then_some(txt))
        })
        .await
        .map_err(|e| e.to_string())?
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (width, height, rgba_base64);
        Ok(None)
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct AndroidPipResult {
    pub entered: bool,
    pub permission_required: bool,
    pub supported: bool,
}

#[cfg(target_os = "ios")]
static IOS_PIP_APP_HANDLE: std::sync::OnceLock<AppHandle> = std::sync::OnceLock::new();

#[cfg(target_os = "ios")]
unsafe extern "C" {
    fn kuku_ios_pip_register_callback(cb: extern "C" fn(i32));
    fn kuku_ios_pip_is_active() -> i32;
    fn kuku_ios_pip_set_auto_state(eligible: i32, width: u32, height: u32) -> i32;
    fn kuku_ios_pip_enter_now(width: u32, height: u32) -> i32;
    fn kuku_ios_pip_push_packet(pkt: *const u8, len: usize);
}

#[cfg(target_os = "ios")]
extern "C" fn on_ios_pip_state_changed(active: i32) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if let Some(app) = IOS_PIP_APP_HANDLE.get().cloned() {
            let flag = active != 0;
            tauri::async_runtime::spawn(async move {
                let _ = app.emit("kuku-system-pip", serde_json::json!({ "active": flag }));
            });
        }
    }));
}

#[cfg(target_os = "ios")]
fn extract_pkt_seq(pkt: &[u8]) -> Option<u32> {
    if pkt.len() >= 20 && u32::from_le_bytes([pkt[0], pkt[1], pkt[2], pkt[3]]) == 0x3436_3248 {
        return Some(u32::from_le_bytes([pkt[12], pkt[13], pkt[14], pkt[15]]));
    }
    if pkt.len() >= 12 {
        return Some(u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]));
    }
    None
}

#[tauri::command]
pub fn set_android_auto_pip_state(
    app: AppHandle,
    state: State<'_, RemoteAppState>,
    eligible: bool,
    width: u32,
    height: u32,
    host_id: Option<String>,
) -> bool {
    #[cfg(target_os = "ios")]
    {
        use std::sync::atomic::Ordering;
        let _ = IOS_PIP_APP_HANDLE.set(app.clone());
        unsafe { kuku_ios_pip_register_callback(on_ios_pip_state_changed) };
        let pip_gen = state.ios_pip_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let ok = unsafe {
            kuku_ios_pip_set_auto_state(i32::from(eligible), width.max(16), height.max(9)) != 0
        };
        if eligible
            && let Some(hid) = host_id.as_deref().map(str::trim).filter(|s| !s.is_empty())
            && let Ok(client) = get_client(&state, hid)
        {
            let gen_ref = Arc::clone(&state.ios_pip_gen);
            let mut rx = client.frames.subscribe_seq();
            tauri::async_runtime::spawn(async move {
                let mut last_seq = 0u32;
                let mut last_push = std::time::Instant::now()
                    .checked_sub(std::time::Duration::from_secs(1))
                    .unwrap_or_else(std::time::Instant::now);
                loop {
                    if gen_ref.load(Ordering::Acquire) != pip_gen || !client.is_connected() {
                        break;
                    }
                    let pip_active = unsafe { kuku_ios_pip_is_active() != 0 };
                    let underlay_active = kuku_remote_backend::ios_underlay_is_active();
                    if !underlay_active {
                        let pkt = client.frames.encode_live_packet(last_seq);
                        if !pkt.is_empty()
                            && let Some(seq) = extract_pkt_seq(&pkt)
                        {
                            last_seq = seq;
                            if pip_active || last_push.elapsed() >= std::time::Duration::from_millis(250) {
                                unsafe { kuku_ios_pip_push_packet(pkt.as_ptr(), pkt.len()) };
                                last_push = std::time::Instant::now();
                            }
                            if pip_active {
                                let _ = client.send_video_ack(kuku_proto::VideoFrameAck {
                                    acked_seq: seq,
                                    flags: 0,
                                    render_delay_ms: 4,
                                    rx_kbps_div8: 0,
                                    jitter_ms: 0,
                                });
                            }
                        }
                    }
                    tokio::select! {
                        res = rx.changed() => {
                            if res.is_err() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(std::time::Duration::from_millis(if pip_active { 16 } else { 250 })) => {}
                    }
                }
            });
        }
        ok
    }
    #[cfg(target_os = "android")]
    {
        let _ = (state, host_id);
        use tauri::Manager;
        let payload = serde_json::json!({
            "eligible": eligible,
            "width": width.max(16),
            "height": height.max(9),
        });
        #[cfg(feature = "role-controller")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>()
            && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>("setAutoPipState", payload.clone()) {
                return res.get("allowed").and_then(|v| v.as_bool()).unwrap_or(false);
            }
        #[cfg(feature = "role-agent")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>()
            && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>("setAutoPipState", payload) {
                return res.get("allowed").and_then(|v| v.as_bool()).unwrap_or(false);
            }
        false
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = (app, state, eligible, width, height, host_id);
        false
    }
}

#[tauri::command]
pub fn is_ios_native_video_underlay_supported() -> bool {
    kuku_remote_backend::ios_native_underlay_supported()
}

#[tauri::command]
pub fn set_ios_native_video_state(
    active: bool,
    host_id: Option<String>,
    flush_clear: Option<bool>,
) -> bool {
    kuku_remote_backend::ios_underlay_set_active(
        active,
        host_id.as_deref(),
        flush_clear.unwrap_or(false),
    )
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn set_ios_native_video_rect(
    clip_x: f64,
    clip_y: f64,
    clip_w: f64,
    clip_h: f64,
    vid_x: f64,
    vid_y: f64,
    vid_w: f64,
    vid_h: f64,
    rot_deg: i32,
    stretch: bool,
    visible: bool,
) {
    kuku_remote_backend::ios_underlay_set_rect(
        clip_x, clip_y, clip_w, clip_h, vid_x, vid_y, vid_w, vid_h, rot_deg, stretch, visible,
    );
}

#[tauri::command]
pub fn enter_android_pip_mode(
    app: AppHandle,
    width: u32,
    height: u32,
) -> AndroidPipResult {
    #[cfg(target_os = "ios")]
    {
        let _ = IOS_PIP_APP_HANDLE.set(app);
        unsafe { kuku_ios_pip_register_callback(on_ios_pip_state_changed) };
        let flags = unsafe { kuku_ios_pip_enter_now(width.max(16), height.max(9)) };
        AndroidPipResult {
            entered: (flags & 2) != 0,
            permission_required: false,
            supported: (flags & 1) != 0,
        }
    }
    #[cfg(target_os = "android")]
    {
        use tauri::Manager;
        let payload = serde_json::json!({
            "eligible": true,
            "width": width.max(16),
            "height": height.max(9),
        });
        #[cfg(feature = "role-controller")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>()
            && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>("enterPipMode", payload.clone()) {
                return AndroidPipResult {
                    entered: res.get("entered").and_then(|v| v.as_bool()).unwrap_or(false),
                    permission_required: res.get("permissionRequired").and_then(|v| v.as_bool()).unwrap_or(false),
                    supported: res.get("supported").and_then(|v| v.as_bool()).unwrap_or(false),
                };
            }
        #[cfg(feature = "role-agent")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>()
            && let Ok(res) = handle.0.run_mobile_plugin::<serde_json::Value>("enterPipMode", payload) {
                return AndroidPipResult {
                    entered: res.get("entered").and_then(|v| v.as_bool()).unwrap_or(false),
                    permission_required: res.get("permissionRequired").and_then(|v| v.as_bool()).unwrap_or(false),
                    supported: res.get("supported").and_then(|v| v.as_bool()).unwrap_or(false),
                };
            }
        AndroidPipResult {
            entered: false,
            permission_required: false,
            supported: false,
        }
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = (app, width, height);
        AndroidPipResult {
            entered: false,
            permission_required: false,
            supported: false,
        }
    }
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MobileOrientationResult {
    pub supported: bool,
    pub orientation: String,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MobileImmersiveResult {
    pub supported: bool,
    pub immersive: bool,
}

#[tauri::command]
pub fn set_mobile_screen_orientation(
    app: AppHandle,
    orientation: String,
) -> MobileOrientationResult {
    let normalized = orientation.trim().to_ascii_lowercase();
    let orient = if normalized.is_empty() {
        "auto".to_owned()
    } else {
        normalized
    };
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        unsafe extern "C" {
            fn kuku_ios_set_screen_orientation(
                orientation_utf8: *const std::os::raw::c_char,
            ) -> bool;
        }
        let supported = std::ffi::CString::new(orient.as_str())
            .map(|cstr| unsafe { kuku_ios_set_screen_orientation(cstr.as_ptr()) })
            .unwrap_or(false);
        MobileOrientationResult {
            supported,
            orientation: orient,
        }
    }
    #[cfg(target_os = "android")]
    {
        #[cfg(any(feature = "role-controller", feature = "role-agent"))]
        use tauri::Manager;
        let payload = serde_json::json!({ "orientation": orient });
        #[cfg(feature = "role-controller")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>()
            && let Ok(res) = handle
                .0
                .run_mobile_plugin::<serde_json::Value>("setScreenOrientation", payload.clone())
        {
            return MobileOrientationResult {
                supported: res
                    .get("supported")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                orientation: res
                    .get("orientation")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&orient)
                    .to_owned(),
            };
        }
        #[cfg(feature = "role-agent")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>()
            && let Ok(res) = handle
                .0
                .run_mobile_plugin::<serde_json::Value>("setScreenOrientation", payload.clone())
        {
            return MobileOrientationResult {
                supported: res
                    .get("supported")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                orientation: res
                    .get("orientation")
                    .and_then(|v| v.as_str())
                    .unwrap_or(&orient)
                    .to_owned(),
            };
        }
        let _ = (app, payload);
        MobileOrientationResult {
            supported: false,
            orientation: orient,
        }
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = app;
        MobileOrientationResult {
            supported: false,
            orientation: orient,
        }
    }
}

#[tauri::command]
pub fn set_mobile_immersive_system_bars(
    app: AppHandle,
    immersive: bool,
) -> MobileImmersiveResult {
    #[cfg(target_os = "ios")]
    {
        let _ = app;
        unsafe extern "C" {
            fn kuku_ios_set_immersive_system_bars(immersive: bool);
        }
        unsafe { kuku_ios_set_immersive_system_bars(immersive) };
        MobileImmersiveResult {
            supported: true,
            immersive,
        }
    }
    #[cfg(target_os = "android")]
    {
        #[cfg(any(feature = "role-controller", feature = "role-agent"))]
        use tauri::Manager;
        let payload = serde_json::json!({ "immersive": immersive });
        #[cfg(feature = "role-controller")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidControllerHandle>()
            && let Ok(res) = handle
                .0
                .run_mobile_plugin::<serde_json::Value>("setImmersiveSystemBars", payload.clone())
        {
            return MobileImmersiveResult {
                supported: res
                    .get("supported")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                immersive: res
                    .get("immersive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(immersive),
            };
        }
        #[cfg(feature = "role-agent")]
        if let Some(handle) = app.try_state::<crate::KukuAndroidAgentHandle>()
            && let Ok(res) = handle
                .0
                .run_mobile_plugin::<serde_json::Value>("setImmersiveSystemBars", payload.clone())
        {
            return MobileImmersiveResult {
                supported: res
                    .get("supported")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                immersive: res
                    .get("immersive")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(immersive),
            };
        }
        let _ = (app, payload);
        MobileImmersiveResult {
            supported: false,
            immersive,
        }
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let _ = app;
        MobileImmersiveResult {
            supported: false,
            immersive,
        }
    }
}

#[tauri::command]
pub fn get_dynamic_network_profile() -> kuku_proto::DynamicNetworkProfile {
    kuku_remote::active_network_profile()
}

#[tauri::command]
pub fn get_local_network_profile_override() -> kuku_remote::LocalNetworkProfileOverride {
    kuku_remote::get_local_network_profile_override()
}

#[tauri::command]
pub fn set_local_network_profile_override(
    lan_auto_bitrate_kbps: Option<u32>,
    wan_p2p_auto_bitrate_kbps: Option<u32>,
    relay_auto_bitrate_kbps: Option<u32>,
    state: State<'_, RemoteAppState>,
) -> kuku_proto::DynamicNetworkProfile {
    let profile =
        kuku_remote::set_local_network_profile_override(kuku_remote::LocalNetworkProfileOverride {
            lan_auto_bitrate_kbps,
            wan_p2p_auto_bitrate_kbps,
            relay_auto_bitrate_kbps,
        });
    #[cfg(target_os = "windows")]
    {
        let _ = kuku_remote_backend::win_service::request_sync_user_host_profile_via_service(
            &state.data_dir,
        );
    }
    #[cfg(not(target_os = "windows"))]
    let _ = state;
    profile
}

#[cfg(not(feature = "store-channel"))]
#[tauri::command]
pub fn get_hot_ui_boot_descriptor(
    state: State<'_, RemoteAppState>,
) -> crate::ota_updater::HotUiBootDescriptor {
    kuku_remote_backend::ops::get_hot_ui_boot_descriptor(&state)
}

#[tauri::command]
pub fn confirm_hot_ui_healthy(version: String, state: State<'_, RemoteAppState>) {
    kuku_remote_backend::ops::confirm_hot_ui_healthy(version, &state);
}

#[tauri::command]
pub fn report_hot_ui_boot_failure(
    version: String,
    reason: String,
    state: State<'_, RemoteAppState>,
) {
    kuku_remote_backend::ops::report_hot_ui_boot_failure(version, reason, &state);
}

#[tauri::command]
pub fn confirm_app_boot_healthy(state: State<'_, RemoteAppState>) {
    kuku_remote_backend::ops::confirm_app_boot_healthy(&state);
}

#[tauri::command]
pub fn get_ota_rollback_status(
    state: State<'_, RemoteAppState>,
) -> kuku_remote_backend::ota_rollback::OtaRollbackStatusView {
    kuku_remote_backend::ops::get_ota_rollback_status(&state)
}

#[tauri::command]
pub async fn rollback_last_hot_update(
    feedback: Option<kuku_remote_backend::ota_rollback::RollbackFeedbackInput>,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Box::pin(kuku_remote_backend::ops::rollback_last_hot_update(
        feedback, &state,
    ))
    .await
}

#[tauri::command]
pub fn dismiss_auto_rollback_notice(state: State<'_, RemoteAppState>) {
    kuku_remote_backend::ops::dismiss_auto_rollback_notice(&state);
}

#[tauri::command]
pub fn open_external_url(app: AppHandle, url: String) -> Result<(), String> {
    use tauri::Manager;
    if let Some(st) = app.try_state::<RemoteAppState>() {
        return kuku_remote_backend::ops::open_external_url(st.ui_port().as_ref(), url);
    }
    kuku_remote_backend::ops::open_external_url(&crate::ui_port::NoopUiPort, url)
}

#[tauri::command]
pub fn get_app_update_state(
    state: State<'_, RemoteAppState>,
) -> kuku_remote_backend::ota_updater::AppUpdateStateView {
    kuku_remote_backend::ops::get_app_update_state(&state)
}

#[tauri::command]
pub fn issue_remote_frame_ws_ticket(
    host_id: String,
    target_id: Option<String>,
    dedicated_slot: Option<bool>,
    window: tauri::WebviewWindow,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> crate::FrameWsTicketView {
    #[cfg(target_os = "windows")]
    ensure_dom_key_liveness_hook_registered();
    let mut port = state
        .frame_ws_port
        .load(std::sync::atomic::Ordering::SeqCst);
    if port == 0 {
        port = crate::frame_ws::spawn_frame_ws_server(
            Arc::clone(&state.clients),
            state.frame_ws_tickets.clone(),
        );
        if port != 0 {
            state
                .frame_ws_port
                .store(port, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let clean_hid = host_id.trim();
    let ticket = if port > 0 && !clean_hid.is_empty() {
        let cli_opt = get_client(&state, clean_hid).ok();
        let binding = state.resolve_or_assign_window_display_slot(
            window.label(),
            clean_hid,
            target_id.as_deref(),
            dedicated_slot.unwrap_or(false),
            cli_opt.as_deref(),
        );
        state
            .frame_ws_tickets
            .issue_for_slot(clean_hid, binding.slot, binding.bound_target)
    } else {
        String::new()
    };
    crate::FrameWsTicketView { port, ticket }
}

#[tauri::command]
pub async fn list_remote_terminals(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::RemoteTerminalSummary>, String> {
    let client = get_client(&state, &host_id)?;
    client.list_terminals(&target_id).await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn open_remote_terminal(
    host_id: String,
    target_id: String,
    custom_title: Option<String>,
    shell: Option<String>,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    persistent: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalAttachedView, String> {
    Box::pin(open_remote_terminal_inner(
        host_id,
        target_id,
        custom_title,
        shell,
        cols,
        rows,
        cwd,
        persistent,
        state,
    ))
    .await
}

#[allow(clippy::too_many_arguments)]
async fn open_remote_terminal_inner(
    host_id: String,
    target_id: String,
    custom_title: Option<String>,
    shell: Option<String>,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    persistent: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalAttachedView, String> {
    let client = get_client(&state, &host_id)?;
    let (summary, term_num, hydrate_mode, payload) = client
        .open_terminal(
            &target_id,
            custom_title,
            shell,
            cols.clamp(20, 400),
            rows.clamp(6, 200),
            cwd,
            persistent.unwrap_or(true),
            false,
        )
        .await?;
    Ok(crate::RemoteTerminalAttachedView {
        summary,
        term_num,
        hydrate_mode,
        payload_base64: base64_encode(&payload),
    })
}

#[tauri::command]
pub async fn attach_remote_terminal(
    host_id: String,
    target_id: String,
    term_id: String,
    cols: u16,
    rows: u16,
    known_offset: Option<u64>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalAttachedView, String> {
    let client = get_client(&state, &host_id)?;
    let (summary, term_num, hydrate_mode, payload) = client
        .attach_terminal(
            &target_id,
            &term_id,
            cols.clamp(20, 400),
            rows.clamp(6, 200),
            known_offset,
        )
        .await?;
    Ok(crate::RemoteTerminalAttachedView {
        summary,
        term_num,
        hydrate_mode,
        payload_base64: base64_encode(&payload),
    })
}

#[tauri::command]
pub async fn detach_remote_terminal(
    host_id: String,
    target_id: String,
    term_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::RemoteTerminalSummary>, String> {
    let client = get_client(&state, &host_id)?;
    client.detach_terminal(&target_id, &term_id).await
}

#[tauri::command]
pub async fn rename_remote_terminal(
    host_id: String,
    target_id: String,
    term_id: String,
    custom_title: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::RemoteTerminalSummary>, String> {
    let client = get_client(&state, &host_id)?;
    client.rename_terminal(&target_id, &term_id, custom_title).await
}

#[tauri::command]
pub async fn close_remote_terminal(
    host_id: String,
    target_id: String,
    term_id: String,
    force_kill: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::RemoteTerminalSummary>, String> {
    let client = get_client(&state, &host_id)?;
    client
        .close_terminal(&target_id, &term_id, force_kill.unwrap_or(true))
        .await
}

#[tauri::command]
pub fn write_remote_terminal(
    host_id: String,
    term_num: u16,
    data_base64: Option<String>,
    text: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    if let Some(b64) = data_base64 {
        let raw = kuku_remote::base64_decode(&b64)
            .ok_or_else(|| "invalid base64 terminal input".to_owned())?;
        if !raw.is_empty() {
            client.send_terminal_input(term_num, &raw)?;
        }
        return Ok(());
    }
    if let Some(txt) = text
        && !txt.is_empty() {
            client.send_terminal_input(term_num, txt.as_bytes())?;
        }
    Ok(())
}

#[tauri::command]
pub fn resize_remote_terminal(
    host_id: String,
    term_num: u16,
    cols: u16,
    rows: u16,
    pixel_width: Option<u16>,
    pixel_height: Option<u16>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    client.send_terminal_resize(
        term_num,
        cols.clamp(20, 400),
        rows.clamp(6, 200),
        pixel_width.unwrap_or(0),
        pixel_height.unwrap_or(0),
    )
}

#[tauri::command]
pub fn signal_remote_terminal(
    host_id: String,
    term_num: u16,
    signal: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let client = get_client(&state, &host_id)?;
    let clean = signal.trim().to_ascii_lowercase();
    if clean == "eof" || clean == "ctrl_d" {
        return client.send_terminal_input(term_num, &[0x04]);
    }
    if clean == "quit" || clean == "sigquit" {
        return client.send_terminal_input(term_num, &[0x1c]);
    }
    let sig = kuku_proto::TermSignalCode::from_name(&clean)
        .ok_or_else(|| format!("unsupported terminal signal '{clean}'"))?;
    client.send_terminal_signal(term_num, sig)
}

#[tauri::command]
pub fn poll_remote_terminal_output(
    host_id: String,
    term_num: u16,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalPollView, String> {
    let client = get_client(&state, &host_id)?;
    let (bytes, latest_offset, exit_info) = client.drain_terminal_output(term_num);
    let (exit_code, exit_reason) = match exit_info {
        Some((code, reason)) => (code, Some(reason)),
        None => (None, None),
    };
    Ok(crate::RemoteTerminalPollView {
        data_base64: if bytes.is_empty() {
            String::new()
        } else {
            base64_encode(&bytes)
        },
        latest_offset,
        exit_code,
        exit_reason,
    })
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn exec_remote_command(
    host_id: String,
    target_id: String,
    command: String,
    shell: Option<String>,
    cwd: Option<String>,
    timeout_ms: Option<u64>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::ExecCommandOutcome, String> {
    Box::pin(exec_remote_command_inner(
        host_id,
        target_id,
        command,
        shell,
        cwd,
        timeout_ms,
        state,
    ))
    .await
}

#[allow(clippy::too_many_arguments)]
async fn exec_remote_command_inner(
    host_id: String,
    target_id: String,
    command: String,
    shell: Option<String>,
    cwd: Option<String>,
    timeout_ms: Option<u64>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::ExecCommandOutcome, String> {
    let client = get_client(&state, &host_id)?;
    client
        .exec_command(
            &target_id,
            &command,
            shell,
            cwd,
            std::collections::HashMap::new(),
            timeout_ms,
            None,
            false,
        )
        .await
}

#[tauri::command]
pub async fn get_remote_system_telemetry(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_proto::RemoteSystemTelemetry, String> {
    let client = get_client(&state, &host_id)?;
    client.get_system_telemetry(&target_id).await
}

#[tauri::command]
pub async fn bridge_remote_oauth_callback(
    host_id: String,
    target_id: String,
    callback_url: String,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let client = get_client(&state, &host_id)?;
    let trimmed = callback_url.trim();
    let rest = trimmed
        .strip_prefix("http://localhost:")
        .or_else(|| trimmed.strip_prefix("http://127.0.0.1:"))
        .ok_or_else(|| "callback URL must start with http://localhost:<port> or http://127.0.0.1:<port>".to_owned())?;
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
    let resp_bytes = client
        .forward_oauth_callback_once(&target_id, port, http_req.as_bytes())
        .await?;
    Ok(String::from_utf8_lossy(&resp_bytes).into_owned())
}

#[tauri::command]
pub async fn paste_image_to_remote_terminal(
    host_id: String,
    target_id: String,
    file_name: Option<String>,
    image_base64: String,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Box::pin(paste_image_to_remote_terminal_inner(
        host_id,
        target_id,
        file_name,
        image_base64,
        state,
    ))
    .await
}

async fn paste_image_to_remote_terminal_inner(
    host_id: String,
    target_id: String,
    file_name: Option<String>,
    image_base64: String,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let client = get_client(&state, &host_id)?;
    let bytes = kuku_remote::base64_decode(&image_base64)
        .ok_or_else(|| "invalid base64 image data".to_owned())?;
    if bytes.is_empty() || bytes.len() > 24 * 1024 * 1024 {
        return Err("pasted image must be between 1 B and 24 MiB".into());
    }
    let ext = file_name
        .as_deref()
        .and_then(|n| std::path::Path::new(n).extension().and_then(|e| e.to_str()))
        .filter(|e| matches!(e.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
        .unwrap_or("png");
    let stamp = kuku_remote::now_epoch_ms();
    let clean_name = format!("kuku-paste-{stamp}.{ext}");
    let temp_dir = state.data_dir.join("staging").join("paste_tmp");
    let _ = std::fs::create_dir_all(&temp_dir);
    let local_tmp = temp_dir.join(&clean_name);
    std::fs::write(&local_tmp, &bytes).map_err(|e| format!("unable to stage pasted image: {e}"))?;
    let push_res = client
        .upload_and_push_file_to(&local_tmp, &target_id, Some("/Downloads/KuKuShare/.kuku-paste"))
        .await;
    let _ = std::fs::remove_file(&local_tmp);
    let (remote_display_path, _) = push_res?;
    // Translate virtual user-home scope path (`/Downloads/...`) into an OS-resolvable shell path
    // (`~/Downloads/...` on POSIX or `%USERPROFILE%\Downloads\...` on Windows) so AI CLIs can open it!
    let resolved_path = if remote_display_path.starts_with("/Downloads/") {
        if client.host_platform.to_ascii_lowercase().contains("win") {
            format!(
                "%USERPROFILE%{}",
                remote_display_path.replace('/', "\\")
            )
        } else {
            format!("~{remote_display_path}")
        }
    } else {
        remote_display_path
    };
    Ok(resolved_path)
}

#[tauri::command]
pub async fn check_remote_terminal_environment(
    host_id: String,
    target_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalEnvView, String> {
    let client = get_client(&state, &host_id)?;
    let msg = client.check_terminal_environment(&target_id).await?;
    match msg {
        kuku_proto::KrpRpcMessage::TerminalEnvironment {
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
        } => Ok(crate::RemoteTerminalEnvView {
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
        }),
        other => Err(format!("unexpected terminal environment reply: {other:?}")),
    }
}

#[tauri::command]
pub async fn verify_remote_terminal_access(
    host_id: String,
    target_id: String,
    credential: String,
    unlock_desktop: Option<bool>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalVerifyView, String> {
    let client = get_client(&state, &host_id)?;
    let (verified, attempts_used, max_attempts, message) = client
        .verify_terminal_access(&target_id, &credential, unlock_desktop.unwrap_or(false))
        .await?;
    Ok(crate::RemoteTerminalVerifyView {
        target_id,
        verified,
        attempts_used,
        max_attempts,
        message,
    })
}

#[tauri::command]
pub async fn open_remote_local_terminal_co_view(
    host_id: String,
    target_id: String,
    term_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    let client = get_client(&state, &host_id)?;
    client.open_local_terminal_co_view(&target_id, &term_id).await
}

#[tauri::command]
pub async fn host_power_control(
    host_id: String,
    target_id: String,
    action: String,
    state: State<'_, RemoteAppState>,
) -> Result<String, String> {
    Box::pin(async move {
        let client = get_client(&state, &host_id)?;
        client.host_power_control(&target_id, &action).await
    })
    .await
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CustomPowerWebhookHeader {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CustomPowerWebhookResult {
    pub ok: bool,
    pub status: u16,
    pub response_preview: String,
}

fn validate_custom_power_webhook_input(
    url: &str,
    method: &str,
    headers: &[CustomPowerWebhookHeader],
    body: Option<&str>,
) -> Result<(reqwest::Url, reqwest::Method, reqwest::header::HeaderMap, Option<String>), String> {
    let trimmed_url = url.trim();
    if trimmed_url.is_empty() {
        return Err("webhook_url_empty".to_owned());
    }
    let parsed_url =
        reqwest::Url::parse(trimmed_url).map_err(|e| format!("webhook_url_invalid: {e}"))?;
    match parsed_url.scheme().to_ascii_lowercase().as_str() {
        "http" | "https" => {}
        other => {
            return Err(format!("webhook_url_unsupported_scheme: {other}"));
        }
    }
    if parsed_url.host_str().is_none() {
        return Err("webhook_url_missing_host".to_owned());
    }

    let parsed_method = match method.trim().to_ascii_uppercase().as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        other => return Err(format!("webhook_method_unsupported: {other}")),
    };

    const MAX_HEADERS: usize = 16;
    if headers.len() > MAX_HEADERS {
        return Err(format!("webhook_too_many_headers: {} > {MAX_HEADERS}", headers.len()));
    }
    let mut header_map = reqwest::header::HeaderMap::new();
    for h in headers {
        let k = h.key.trim();
        let v = h.value.trim();
        if k.is_empty() {
            return Err("webhook_header_key_empty".to_owned());
        }
        if k.contains(['\r', '\n', '\0']) || v.contains(['\r', '\n', '\0']) {
            return Err("webhook_header_control_chars".to_owned());
        }
        let name = reqwest::header::HeaderName::from_bytes(k.as_bytes())
            .map_err(|e| format!("webhook_header_name_invalid ({k}): {e}"))?;
        let val = reqwest::header::HeaderValue::from_str(v)
            .map_err(|e| format!("webhook_header_value_invalid ({k}): {e}"))?;
        header_map.insert(name, val);
    }

    const MAX_BODY_BYTES: usize = 64 * 1024;
    let body_opt = if parsed_method == reqwest::Method::GET {
        None
    } else if let Some(b) = body {
        if b.len() > MAX_BODY_BYTES {
            return Err(format!("webhook_body_too_large: {} > {MAX_BODY_BYTES}", b.len()));
        }
        if b.is_empty() {
            None
        } else {
            Some(b.to_owned())
        }
    } else {
        None
    };

    Ok((parsed_url, parsed_method, header_map, body_opt))
}

#[tauri::command]
pub async fn trigger_custom_power_webhook(
    url: String,
    method: String,
    headers: Option<Vec<CustomPowerWebhookHeader>>,
    body: Option<String>,
    timeout_ms: Option<u64>,
) -> Result<CustomPowerWebhookResult, String> {
    Box::pin(async move {
        let headers_vec = headers.unwrap_or_default();
        let (parsed_url, parsed_method, header_map, body_opt) =
            validate_custom_power_webhook_input(&url, &method, &headers_vec, body.as_deref())?;
        let timeout = std::time::Duration::from_millis(timeout_ms.unwrap_or(10_000).clamp(2_000, 15_000));
        let proxy_mode = kuku_remote::system_proxy::current_user_proxy_settings().mode;
        let tls_cfg = kuku_remote::rustls_http_client_config()
            .map_err(|e| format!("webhook_tls_init_failed: {e}"))?;
        let mut client_builder = reqwest::Client::builder()
            .tls_backend_preconfigured(tls_cfg)
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::limited(3));
        if proxy_mode == kuku_remote::system_proxy::NetworkProxyMode::Direct {
            client_builder = client_builder.no_proxy();
        } else {
            client_builder = client_builder.proxy(reqwest::Proxy::custom(
                kuku_remote::system_proxy::resolve_http_proxy_for_url,
            ));
        }
        let http_client = client_builder
            .build()
            .map_err(|e| format!("webhook_client_init_failed: {e}"))?;

        let mut req_builder = http_client.request(parsed_method, parsed_url).headers(header_map);
        if let Some(payload) = body_opt {
            req_builder = req_builder.body(payload);
        }

        let resp = req_builder
            .send()
            .await
            .map_err(|e| format!("webhook_request_failed: {}", e.without_url()))?;
        let status = resp.status();
        let raw_bytes = resp.bytes().await.unwrap_or_default();
        let capped = &raw_bytes[..raw_bytes.len().min(512)];
        let decoded = String::from_utf8_lossy(capped);
        let preview: String = decoded.trim().chars().take(240).collect();

        Ok(CustomPowerWebhookResult {
            ok: status.is_success(),
            status: status.as_u16(),
            response_preview: preview,
        })
    })
    .await
}

#[tauri::command]
pub async fn wake_remote_device(
    device_id: String,
    macs: Option<Vec<String>>,
    broadcast_addrs: Option<Vec<String>>,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<WakeRemoteDeviceResult, String> {
    Box::pin(async move {
        let android_bcasts = broadcast_addrs.clone().unwrap_or_default();
        let res = kuku_remote_backend::ops::wake_remote_device(
            &state,
            device_id,
            macs,
            broadcast_addrs,
        )
        .await?;
        #[cfg(all(target_os = "android", feature = "role-controller"))]
        let res = {
            let mut res = res;
            if !res.normalized_macs.is_empty() {
                let app_for_wol = app.clone();
                let payload = serde_json::json!({
                    "macs": res.normalized_macs.clone(),
                    "broadcastAddrs": android_bcasts,
                });
                if let Ok(Some(plugin_res)) = tokio::task::spawn_blocking(move || {
                    use tauri::Manager;
                    let handle = app_for_wol.try_state::<crate::KukuAndroidControllerHandle>()?;
                    handle
                        .0
                        .run_mobile_plugin::<serde_json::Value>("sendWolMagicPacket", payload)
                        .ok()
                })
                .await
                {
                    let bound_wifi = plugin_res
                        .get("boundWifi")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let sent = plugin_res
                        .get("sent")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0) as usize;
                    if bound_wifi && sent > 0 {
                        res.local_packets_sent = res.local_packets_sent.saturating_add(sent);
                    }
                }
            }
            res
        };
        #[cfg(not(all(target_os = "android", feature = "role-controller")))]
        let _ = (&app, android_bcasts);
        Ok(res)
    })
    .await
}

#[tauri::command]
pub async fn inspect_local_wol_readiness(
    selected_macs: Option<Vec<String>>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::wol::LocalWolReadinessReport, String> {
    Box::pin(kuku_remote_backend::ops::inspect_local_wol_readiness(
        selected_macs,
        &state,
    ))
    .await
}

#[tauri::command]
pub async fn apply_local_wol_os_setup(
    adapter_ids: Vec<String>,
    disable_fast_startup: bool,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::wol::LocalWolOsSetupResult, String> {
    Box::pin(kuku_remote_backend::ops::apply_local_wol_os_setup(
        adapter_ids,
        disable_fast_startup,
        &state,
    ))
    .await
}

#[tauri::command]
pub async fn verify_local_wol_availability(
    selected_macs: Vec<String>,
    broadcast_addrs: Option<Vec<String>>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::wol::LocalWolVerifyResult, String> {
    Box::pin(kuku_remote_backend::ops::verify_local_wol_availability(
        selected_macs,
        broadcast_addrs,
        &state,
    ))
    .await
}

#[tauri::command]
pub async fn set_agent_wol_config(
    enabled: bool,
    selected_macs: Vec<String>,
    broadcast_addrs: Vec<String>,
    bios_confirmed: bool,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_agent_wol_config(
        enabled,
        selected_macs,
        broadcast_addrs,
        bios_confirmed,
        &state,
    ))
    .await
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn set_agent_terminal_and_mcp_options(
    allow_remote_terminal: Option<bool>,
    allow_guest_power_control: Option<bool>,
    mcp_allowed: Option<bool>,
    mcp_allow_terminal_exec: Option<bool>,
    mcp_allow_file_read: Option<bool>,
    mcp_allow_file_write: Option<bool>,
    mcp_allow_screen_capture: Option<bool>,
    mcp_allow_gui_input: Option<bool>,
    filesystem_scope: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    Box::pin(kuku_remote_backend::ops::set_agent_terminal_and_mcp_options(
        allow_remote_terminal,
        allow_guest_power_control,
        mcp_allowed,
        mcp_allow_terminal_exec,
        mcp_allow_file_read,
        mcp_allow_file_write,
        mcp_allow_screen_capture,
        mcp_allow_gui_input,
        filesystem_scope,
        &state,
    ))
    .await
}

fn snapshot_connected_clients(state: &RemoteAppState) -> Vec<Arc<KrpRemoteClient>> {
    state
        .clients
        .lock()
        .ok()
        .map(|m| m.values().filter(|c| c.is_connected()).cloned().collect())
        .unwrap_or_default()
}

fn current_account_policy(state: &RemoteAppState) -> EntitlementPolicy {
    state
        .account
        .read()
        .map(|a| a.policy.clone())
        .unwrap_or_else(|_| EntitlementPolicy::pioneer_free())
}

#[tauri::command]
pub fn list_port_mapping_rules(
    device_id: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Vec<crate::port_mapping::PortMappingRuleRuntimeView> {
    let clients = snapshot_connected_clients(&state);
    state
        .port_mapping
        .list_runtime_views(device_id.as_deref(), &clients)
}

#[tauri::command]
pub async fn upsert_port_mapping_rule(
    input: crate::port_mapping::PortMappingUpsertInput,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<crate::port_mapping::PortMappingRuleRuntimeView, String> {
    let should_start_now = input.enabled;
    let saved = state.port_mapping.upsert_rule(input)?;
    if should_start_now {
        state
            .port_mapping
            .mark_rule_manually_started(&saved.device_id, &saved.rule_id);
    }
    let client = state
        .clients
        .lock()
        .ok()
        .and_then(|m| m.get(&saved.device_id).cloned())
        .filter(|c| c.is_connected());
    let policy = current_account_policy(&state);
    let views = state
        .port_mapping
        .reconcile_host_with_trigger(&saved.device_id, client, &policy, Some(&state.ui_port()), true)
        .await;
    if let Some(view) = views.into_iter().find(|v| v.rule.rule_id == saved.rule_id) {
        return Ok(view);
    }
    let clients = snapshot_connected_clients(&state);
    state
        .port_mapping
        .list_runtime_views(Some(&saved.device_id), &clients)
        .into_iter()
        .find(|v| v.rule.rule_id == saved.rule_id)
        .ok_or_else(|| "port mapping rule vanished after upsert".to_owned())
}

#[tauri::command]
pub async fn delete_port_mapping_rule(
    rule_id: String,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<(), String> {
    if let Some(device_id) = state.port_mapping.delete_rule(&rule_id)? {
        let client = state
            .clients
            .lock()
            .ok()
            .and_then(|m| m.get(&device_id).cloned())
            .filter(|c| c.is_connected());
        let policy = current_account_policy(&state);
        let _ = state
            .port_mapping
            .reconcile_host_with_trigger(&device_id, client, &policy, Some(&state.ui_port()), true)
            .await;
    }
    Ok(())
}

#[tauri::command]
pub async fn toggle_port_mapping_rule(
    rule_id: String,
    enabled: bool,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<crate::port_mapping::PortMappingRuleRuntimeView, String> {
    let updated = state.port_mapping.toggle_rule(&rule_id, enabled)?;
    if enabled {
        state
            .port_mapping
            .mark_rule_manually_started(&updated.device_id, &updated.rule_id);
    }
    let client = state
        .clients
        .lock()
        .ok()
        .and_then(|m| m.get(&updated.device_id).cloned())
        .filter(|c| c.is_connected());
    let policy = current_account_policy(&state);
    let views = state
        .port_mapping
        .reconcile_host_with_trigger(&updated.device_id, client, &policy, Some(&state.ui_port()), true)
        .await;
    if let Some(view) = views
        .into_iter()
        .find(|v| v.rule.rule_id == updated.rule_id)
    {
        return Ok(view);
    }
    let clients = snapshot_connected_clients(&state);
    state
        .port_mapping
        .list_runtime_views(Some(&updated.device_id), &clients)
        .into_iter()
        .find(|v| v.rule.rule_id == updated.rule_id)
        .ok_or_else(|| "port mapping rule vanished after toggle".to_owned())
}

#[tauri::command]
pub fn reorder_port_mapping_rules(
    device_id: String,
    rule_ids: Vec<String>,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<Vec<crate::port_mapping::PortMappingRuleRuntimeView>, String> {
    state.port_mapping.reorder_rules(&device_id, &rule_ids)?;
    state
        .port_mapping
        .emit_state_changed_immediate(&state.ui_port(), device_id.trim());
    let clients = snapshot_connected_clients(&state);
    Ok(state
        .port_mapping
        .list_runtime_views(Some(&device_id), &clients))
}

#[tauri::command]
pub async fn probe_port_mapping_target(
    host_id: String,
    target_id: Option<String>,
    remote_host: String,
    remote_port: u16,
    state: State<'_, RemoteAppState>,
) -> Result<crate::port_mapping::PortMappingProbeResult, String> {
    let client = get_client(&state, &host_id)?;
    let outcome = client
        .probe_tcp_tunnel(
            target_id.as_deref().unwrap_or(""),
            &remote_host,
            remote_port,
        )
        .await?;
    state.port_mapping.record_probe_outcome(
        &host_id,
        &remote_host,
        remote_port,
        outcome.reachable,
        outcome.latency_ms,
    );
    Ok(crate::port_mapping::PortMappingProbeResult {
        reachable: outcome.reachable,
        resolved_addr: outcome.resolved_addr,
        latency_ms: outcome.latency_ms,
        error_code: outcome.error_code,
        error_message: outcome.error_message,
    })
}

#[tauri::command]
pub fn pick_free_local_port(
    bind_ip: Option<String>,
    preferred_port: Option<u16>,
    state: State<'_, RemoteAppState>,
) -> Result<u16, String> {
    state
        .port_mapping
        .pick_free_local_port_avoiding_enabled_rules(bind_ip.as_deref(), preferred_port)
}

#[tauri::command]
pub async fn reconcile_host_port_mappings(
    host_id: String,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<Vec<crate::port_mapping::PortMappingRuleRuntimeView>, String> {
    let hid = host_id.trim();
    if hid.is_empty() {
        return Err("INVALID_ARGUMENT: host_id is required".to_owned());
    }
    let client = state
        .clients
        .lock()
        .ok()
        .and_then(|m| m.get(hid).cloned())
        .filter(|c| c.is_connected());
    let policy = current_account_policy(&state);
    state
        .port_mapping
        .mark_all_host_rules_manually_started(hid);
    Ok(state
        .port_mapping
        .reconcile_host(hid, client, &policy, Some(&state.ui_port()))
        .await)
}

#[tauri::command]
pub async fn merge_port_mapping_rules_from_cloud(
    snapshot: crate::port_mapping::PortMappingSyncSnapshot,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<crate::port_mapping::PortMappingCloudMergeResult, String> {
    let merged = state.port_mapping.merge_from_cloud(snapshot)?;
    if merged.changed_local {
        let connected = snapshot_connected_clients(&state);
        let policy = current_account_policy(&state);
        let mut reconciled_hosts = HashSet::new();
        for cli in connected {
            let hid = cli.host_id.clone();
            reconciled_hosts.insert(hid.clone());
            let _ = state
                .port_mapping
                .reconcile_host_with_trigger(&hid, Some(cli), &policy, Some(&state.ui_port()), true)
                .await;
        }
        for did in state.port_mapping.list_device_ids_with_rules() {
            if !reconciled_hosts.contains(&did) {
                state.port_mapping.emit_state_changed_immediate(&state.ui_port(), &did);
            }
        }
        if reconciled_hosts.is_empty() {
            state.port_mapping.emit_state_changed_immediate(&state.ui_port(), "");
        }
    }
    Ok(merged)
}

#[tauri::command]
pub fn export_port_mapping_sync_snapshot(
    state: State<'_, RemoteAppState>,
) -> crate::port_mapping::PortMappingSyncSnapshot {
    state.port_mapping.export_sync_snapshot()
}

#[tauri::command]
pub fn list_ephemeral_tunnels(
    host_id: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Vec<crate::port_mapping::EphemeralTunnelInfo> {
    let clients = snapshot_connected_clients(&state);
    crate::port_mapping::PortMappingCoordinator::list_ephemeral_tunnels(
        host_id.as_deref(),
        &clients,
    )
}

#[tauri::command]
pub fn close_ephemeral_tunnel(
    host_id: String,
    tunnel_id: String,
    state: State<'_, RemoteAppState>,
    _app: AppHandle,
) -> Result<usize, String> {
    let tid = tunnel_id.trim();
    if tid.is_empty() {
        return Err("INVALID_ARGUMENT: tunnel_id is required".to_owned());
    }
    let client = get_client(&state, &host_id)?;
    if client
        .list_local_port_forwards()
        .iter()
        .any(|f| f.tunnel_id == tid && f.origin == "user_rule")
    {
        return Err(
            "INVALID_ARGUMENT: persistent port mapping rules must be disabled or deleted rather than closed as ephemeral tunnels"
                .to_owned(),
        );
    }
    let closed = client.close_local_port_forward(Some(tid));
    if closed > 0 {
        state
            .port_mapping
            .emit_state_changed_immediate(&state.ui_port(), &client.host_id);
    }
    Ok(closed)
}

#[tauri::command]
pub async fn set_agent_port_mapping_options(
    allow_port_mapping: Option<bool>,
    port_mapping_scope: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (allow_port_mapping, port_mapping_scope, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        let status = state
            .agent_backend
            .set_port_mapping_options(allow_port_mapping, port_mapping_scope)?;
        sync_cloud_mesh_registration_inner(&state);
        Ok(status)
    }
}

pub(crate) fn relaunch_clean_main_executable() {
    #[cfg(not(mobile))]
    if let Ok(exe) = std::env::current_exe() {
        let mut relaunch_args = vec!["--ota-relaunch"];
        if kuku_remote::portable::is_portable_mode() {
            relaunch_args.push("--portable");
        }
        #[cfg(target_os = "macos")]
        if let Some(bundle_path) = exe
            .parent()
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("MacOS"))
            .and_then(|p| p.parent())
            .filter(|p| p.file_name().and_then(|n| n.to_str()) == Some("Contents"))
            .and_then(|p| p.parent())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
            && std::process::Command::new("/usr/bin/open")
                .args(["-n"])
                .arg(bundle_path)
                .arg("--args")
                .args(&relaunch_args)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .is_ok()
        {
            return;
        }
        #[cfg(target_os = "linux")]
        let target_exe = std::env::var_os("APPIMAGE")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or(exe);
        #[cfg(not(target_os = "linux"))]
        let target_exe = exe;
        let _ = std::process::Command::new(target_exe)
            .args(&relaunch_args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn();
    }
}

#[tauri::command]
pub fn relaunch_app(app: AppHandle) -> Result<(), String> {
    #[cfg(not(mobile))]
    {
        crate::desktop_tray::mark_quitting();
        if let Some(st) = app.try_state::<crate::RemoteAppState>() {
            if !kuku_remote::portable::is_read_only_portable() {
                kuku_proto::mark_clean_process_exit(&st.data_dir);
            }
            kuku_remote_backend::piv_auth::lock_and_zeroize(&st, "process_exit");
        }
        kuku_remote_backend::desktop_host::release_single_instance_mutex();
        relaunch_clean_main_executable();
        app.exit(0);
        Ok(())
    }
    #[cfg(mobile)]
    {
        let _ = app;
        Err("relaunch_app is only supported on desktop".into())
    }
}

#[tauri::command]
pub fn get_pending_crash_report(
    state: State<'_, RemoteAppState>,
) -> Option<kuku_proto::LocalCrashPendingReport> {
    let explicit = crate::explicit_crash_dialog_file();
    kuku_proto::load_pending_crash_report(explicit.as_deref(), &state.data_dir)
}

#[tauri::command]
pub fn dismiss_pending_crash_report(
    report_id: String,
    relaunch_after: Option<bool>,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let explicit = crate::explicit_crash_dialog_file();
    let pending_path = kuku_proto::load_pending_crash_report(explicit.as_deref(), &state.data_dir)
        .and_then(|r| r.pending_file_path.map(std::path::PathBuf::from))
        .or(explicit);
    kuku_proto::remove_pending_crash_report(&report_id, &state.data_dir, pending_path.as_deref());
    if relaunch_after.unwrap_or(false) {
        relaunch_clean_main_executable();
    }
    if crate::is_crash_dialog_mode() {
        crate::desktop_tray::mark_quitting();
        #[cfg(not(target_os = "ios"))]
        app.exit(0);
    }
    #[cfg(target_os = "ios")]
    let _ = app;
    Ok(())
}

#[tauri::command]
pub fn record_frontend_fatal_error(
    error_summary: String,
    backtrace: Option<String>,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Option<kuku_proto::LocalCrashPendingReport> {
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Error,
        "webview.fatal",
        &error_summary,
    );
    let rep = kuku_proto::record_component_crash(
        &state.data_dir,
        "kuku-remote",
        &kuku_proto::app_display_version(),
        "webview_fatal",
        Some("unhandled_frontend_error"),
        &error_summary,
        backtrace.as_deref(),
    );
    if let Some(ref r) = rep {
        let _ = tauri::Emitter::emit(&app, "kuku-crash-detected", r);
    }
    rep
}

#[tauri::command]
pub fn get_diagnostic_log_snapshot(
    max_lines: Option<usize>,
    warn_only: Option<bool>,
) -> kuku_proto::DiagnosticLogSnapshot {
    kuku_remote_backend::ops::get_diagnostic_log_snapshot(max_lines, warn_only)
}

#[tauri::command]
pub fn record_diagnostic_event(level: String, category: String, message: String) {
    kuku_remote_backend::ops::record_diagnostic_event(level, category, message);
}

#[tauri::command]
pub fn clear_diagnostic_logs() {
    kuku_remote_backend::ops::clear_diagnostic_logs();
}

#[tauri::command]
pub fn export_diagnostic_logs_zip(
    extra_env_json: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ops::ExportedDiagnosticZip, String> {
    kuku_remote_backend::ops::export_diagnostic_logs_zip(&state, extra_env_json.as_deref())
}

#[tauri::command]
pub async fn export_remote_host_diagnostic_logs_zip(
    host_id: String,
    include_crash_reports: Option<bool>,
    state: tauri::State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ops::ExportedDiagnosticZip, String> {
    Box::pin(
        kuku_remote_backend::ops::export_remote_host_diagnostic_logs_zip(
            &state,
            &host_id,
            include_crash_reports.unwrap_or(true),
        ),
    )
    .await
}

#[tauri::command]
pub async fn fetch_remote_host_diagnostic_log_summary(
    host_id: String,
    max_lines: Option<usize>,
    state: tauri::State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ops::RemoteHostDiagnosticLogSummary, String> {
    Box::pin(
        kuku_remote_backend::ops::fetch_remote_host_diagnostic_log_summary(
            &state,
            &host_id,
            max_lines,
        ),
    )
    .await
}

#[tauri::command]
pub fn get_ui_preferences(state: State<'_, RemoteAppState>) -> crate::UiPreferencesView {
    kuku_remote_backend::ops::get_ui_preferences(&state)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn sync_ui_preferences(
    language: Option<String>,
    theme: Option<String>,
    prefer_official_relay_only: Option<bool>,
    keep_connection_on_stage_exit: Option<bool>,
    mobile_auto_pip_on_background: Option<bool>,
    preferred_self_hosted_relay_id: Option<String>,
    preferred_official_relay_id: Option<String>,
    relay_sync_enabled: Option<bool>,
    relay_sync_include_keys: Option<bool>,
    boss_key_enabled: Option<bool>,
    boss_key_shortcut: Option<String>,
    boss_key_mute_audio: Option<bool>,
    boss_key_hide_tray: Option<bool>,
    connection_route_mode: Option<String>,
    relay_transport_mode: Option<String>,
    relay_disable_dscp: Option<bool>,
    direct_encryption_mode: Option<String>,
    allow_wan_p2p_unencrypted: Option<bool>,
    host_min_direct_encryption_mode: Option<String>,
    hide_dock_when_in_tray: Option<bool>,
    clipboard_file_sync_enabled: Option<bool>,
    experimental_hybrid_gfx: Option<bool>,
    hybrid_gfx_max_patch_kbps: Option<u32>,
    update_channel: Option<String>,
    update_prompt_mode: Option<String>,
    auto_update_enabled: Option<bool>,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> crate::UiPreferencesView {
    let direct_cipher_changed =
        direct_encryption_mode.is_some() || allow_wan_p2p_unencrypted.is_some();
    #[cfg(not(mobile))]
    let language_changed = language.is_some();
    let saved = kuku_remote_backend::ops::sync_ui_preferences_patch(
        kuku_remote_backend::UiPreferencesPatch {
            language: language.as_deref(),
            theme: theme.as_deref(),
            prefer_official_relay_only,
            keep_connection_on_stage_exit,
            mobile_auto_pip_on_background,
            preferred_self_hosted_relay_id: preferred_self_hosted_relay_id.as_deref(),
            preferred_official_relay_id: preferred_official_relay_id.as_deref(),
            relay_sync_enabled,
            relay_sync_include_keys,
            boss_key_enabled,
            boss_key_shortcut: boss_key_shortcut.as_deref(),
            boss_key_mute_audio,
            boss_key_hide_tray,
            connection_route_mode: connection_route_mode.as_deref(),
            relay_transport_mode: relay_transport_mode.as_deref(),
            relay_disable_dscp,
            direct_encryption_mode: direct_encryption_mode.as_deref(),
            allow_wan_p2p_unencrypted,
            host_min_direct_encryption_mode: host_min_direct_encryption_mode.as_deref(),
            hide_dock_when_in_tray,
            clipboard_file_sync_enabled,
            experimental_hybrid_gfx,
            hybrid_gfx_max_patch_kbps,
            update_channel: update_channel.as_deref(),
            update_prompt_mode: update_prompt_mode.as_deref(),
            auto_update_enabled,
            ..Default::default()
        },
        &state,
    );
    let _ = crate::boss_key::reconfigure(&app, &saved);
    #[cfg(target_os = "macos")]
    {
        if let Some(enabled) = hide_dock_when_in_tray {
            crate::desktop_tray::set_hide_dock_when_in_tray_checked(enabled);
            crate::sync_macos_dock_visibility(&app);
        }
    }
    #[cfg(not(mobile))]
    {
        let dock_changed = cfg!(target_os = "macos") && hide_dock_when_in_tray.is_some();
        if dock_changed || language_changed {
            crate::desktop_tray::refresh_desktop_tray_and_guard(&app);
        }
    }
    if direct_cipher_changed {
        spawn_live_direct_cipher_renegotiation(&app);
    }
    saved
}

/// Performs a zero-black-screen Make-Before-Break local Direct re-handshake for any currently
/// active `DirectP2p` session whose `effective_encryption_mode` differs from the user's newly
/// saved direct cipher preference. Active Relay sessions remain untouched and locked to `Full`.
fn spawn_live_direct_cipher_renegotiation(app: &AppHandle) {
    let Some(st) = app.try_state::<RemoteAppState>() else {
        return;
    };
    let candidates: Vec<String> = st
        .clients
        .lock()
        .ok()
        .map(|map| {
            map.iter()
                .filter(|(_, cli)| {
                    !cli.active_via_relay()
                        && cli.active_transport_kind() == TransportPathKind::DirectP2p
                        && cli.is_connected()
                })
                .map(|(hid, _)| hid.clone())
                .collect()
        })
        .unwrap_or_default();
    if candidates.is_empty() {
        return;
    }
    let local_client_name = crate::resolve_local_device_name(&st.data_dir);
    let self_device_id = st.device_id.clone();
    ensure_active_cloud_lease_synced(&st);
    let (cloud_url_opt, tok_opt, acc_uid_opt, account_lease_opt) = st
        .account
        .read()
        .map(|a| {
            (
                a.cloud_url.clone(),
                a.access_token.clone(),
                a.lease.as_ref().map(|l| l.user_id.clone()),
                a.lease.clone(),
            )
        })
        .unwrap_or((None, None, None, None));
    let chosen_sh = resolve_preferred_self_hosted_relay(&st, None);
    let effective_uid = acc_uid_opt.or_else(|| {
        chosen_sh
            .as_ref()
            .filter(|_| cloud_url_opt.is_none())
            .map(|sh| kuku_proto::private_node_scope_id(sh.access_token.as_deref()))
    });
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        for hid in candidates {
            let Some(st_now) = app_clone.try_state::<RemoteAppState>() else {
                break;
            };
            if st_now.active_kicked_host_reason(&hid).is_some() {
                continue;
            }
            let host_conn_lock = st_now.connect_lock_for(&hid);
            let _host_guard = host_conn_lock.lock().await;
            let p2p_cfg = kuku_remote::p2p_config::snapshot();
            let Some(existing) = st_now
                .clients
                .lock()
                .ok()
                .and_then(|map| map.get(&hid).cloned())
            else {
                continue;
            };
            let existing_active_addr = existing.active_addr();
            if existing.active_via_relay()
                || existing.active_transport_kind() != TransportPathKind::DirectP2p
                || !existing.is_connected()
                || existing.is_via_proxy()
                || existing_active_addr.starts_with("udp://")
                || st_now.active_kicked_host_reason(&hid).is_some()
                || existing.has_disruptive_live_workloads()
            {
                continue;
            }
            let is_lan = existing
                .active_direct_network()
                .is_some_and(kuku_remote::DirectNetwork::is_lan)
                || existing.is_local_lan_session();
            let desired = kuku_proto::DirectCipherMode::resolve_effective(
                false,
                p2p_cfg.direct_encryption_mode,
                is_lan,
                p2p_cfg.allow_wan_p2p_unencrypted,
                kuku_proto::DirectCipherMode::None,
            );
            if desired == existing.active_effective_encryption_mode() {
                continue;
            }
            let lease_opt = st_now.lookup_authorized_session_lease(&hid);
            let mut pin_opt = lease_opt
                .as_ref()
                .and_then(|l| st_now.unseal_lease_pin(l))
                .or_else(|| {
                    st_now.bookmarks.read().ok().and_then(|bms| {
                        bms.iter()
                            .find(|b| b.host_id == hid)
                            .and_then(|b| b.security_pin.clone())
                    })
                });
            let expected_pk = st_now
                .bookmarks
                .read()
                .ok()
                .and_then(|bms| {
                    bms.iter()
                        .find(|b| b.host_id == hid)
                        .and_then(|b| b.host_identity_pubkey_hex.clone())
                })
                .or_else(|| {
                    lease_opt
                        .as_ref()
                        .and_then(|l| l.host_identity_pubkey_hex.clone())
                });
            let connect_res = kuku_remote::with_auto_reconnect_connect(
                true,
                KrpRemoteClient::connect_probe_with_handoff(
                    &existing_active_addr,
                    Some(&hid),
                    &self_device_id,
                    &local_client_name,
                    pin_opt.as_deref(),
                    tok_opt.as_deref(),
                    effective_uid.as_deref(),
                    account_lease_opt.as_ref(),
                    false,
                    None,
                    3,
                ),
            )
            .await;
            let Ok(new_direct) = connect_res else {
                if let Some(ref mut p) = pin_opt {
                    kuku_remote::zeroize_string(p);
                }
                continue;
            };
            if let Some(ref expected) = expected_pk
                && new_direct.verify_pinned_host_identity(expected).is_err()
            {
                if let Some(ref mut p) = pin_opt {
                    kuku_remote::zeroize_string(p);
                }
                new_direct.disconnect();
                continue;
            }
            if new_direct.active_effective_encryption_mode()
                == existing.active_effective_encryption_mode()
            {
                // Host minimum security floor clamped to the same tier; keep existing socket.
                if let Some(ref mut p) = pin_opt {
                    kuku_remote::zeroize_string(p);
                }
                new_direct.disconnect();
                continue;
            }
            let require_frame =
                existing.is_stream_subscribed() || existing.frames.has_decodable_initial_frame();
            new_direct.clone_stream_state_from(&existing).await;
            if require_frame
                && !new_direct
                    .wait_for_initial_video_frame(std::time::Duration::from_millis(650))
                    .await
            {
                if let Some(ref mut p) = pin_opt {
                    kuku_remote::zeroize_string(p);
                }
                new_direct.disconnect();
                continue;
            }
            let mut swapped = false;
            if let Ok(mut map) = st_now.clients.lock()
                && map
                    .get(&hid)
                    .is_some_and(|cur| Arc::ptr_eq(cur, &existing) && cur.is_connected())
            {
                map.insert(hid.clone(), Arc::clone(&new_direct));
                swapped = true;
            }
            if swapped {
                st_now.clear_handoff_grace(&hid);
                st_now.clear_silent_upgrade_backoff(&hid);
                let new_direct_addr = new_direct.active_addr();
                let direct_addr_opt = (!new_direct_addr.starts_with("relay://")
                    && !new_direct_addr.starts_with("ws://")
                    && !new_direct_addr.starts_with("wss://"))
                .then_some(new_direct_addr);
                st_now.record_authorized_session_lease(
                    &new_direct,
                    direct_addr_opt,
                    None,
                    None,
                    pin_opt.as_deref(),
                );
            }
            if let Some(ref mut p) = pin_opt {
                kuku_remote::zeroize_string(p);
            }
            drop(_host_guard);
            if swapped {
                spawn_client_control_event_forwarder(&app_clone, &new_direct);
                existing.disconnect();
                spawn_port_mapping_reconcile_and_disconnect_watch(&app_clone, &new_direct);
                emit_hosts_transport_updated(&app_clone, &new_direct, None);
            } else {
                new_direct.disconnect();
            }
        }
    });
}

#[tauri::command]
pub fn get_boss_key_status(state: State<'_, RemoteAppState>) -> crate::boss_key::BossKeyStatusView {
    let prefs = kuku_remote_backend::ops::get_ui_preferences(&state);
    crate::boss_key::status(&prefs)
}

#[tauri::command]
pub fn set_boss_key_recording(recording: bool) {
    crate::boss_key::set_recording(recording);
}

#[tauri::command]
pub fn trigger_boss_key(app: AppHandle) -> bool {
    crate::boss_key::toggle_boss_mode(&app)
}

#[tauri::command]
pub fn update_p2p_port_settings(
    custom_p2p_port: u16,
    external_wan_host: Option<String>,
    external_wan_port: u16,
    enable_local_upnp: bool,
    state: State<'_, RemoteAppState>,
) -> Result<AgentHostStatusView, String> {
    kuku_remote_backend::ops::update_p2p_port_settings_inner(
        custom_p2p_port,
        external_wan_host,
        external_wan_port,
        enable_local_upnp,
        &state,
    )
}

#[tauri::command]
pub fn get_network_proxy_settings(state: State<'_, RemoteAppState>) -> NetworkProxySettingsView {
    kuku_remote_backend::ops::get_network_proxy_settings(&state)
}

#[tauri::command]
pub fn set_network_proxy_settings(
    mode: kuku_remote::system_proxy::NetworkProxyMode,
    custom_url: String,
    control_plane_only: bool,
    bypass_hosts: String,
    _app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<NetworkProxySettingsView, String> {
    kuku_remote_backend::ops::set_network_proxy_settings(
        mode,
        custom_url,
        control_plane_only,
        bypass_hosts,
        &state,
    )
}

#[tauri::command]
pub async fn test_network_proxy(
    mode: kuku_remote::system_proxy::NetworkProxyMode,
    custom_url: String,
    control_plane_only: bool,
    bypass_hosts: String,
    state: State<'_, RemoteAppState>,
) -> Result<NetworkProxyTestResult, String> {
    Box::pin(kuku_remote_backend::ops::test_network_proxy(
        mode,
        custom_url,
        control_plane_only,
        bypass_hosts,
        &state,
    ))
    .await
}

#[tauri::command]
pub fn get_mcp_audit_recent(
    limit: Option<usize>,
    state: State<'_, RemoteAppState>,
) -> Vec<serde_json::Value> {
    let max_lines = limit.unwrap_or(50).clamp(1, 200);
    kuku_remote::vault::read_mcp_audit_tail(&state.data_dir, max_lines)
}

#[tauri::command]
pub fn get_piv_runtime_status(
    state: State<'_, RemoteAppState>,
) -> kuku_remote_backend::piv_auth::PivRuntimeStatusView {
    state.piv.status()
}

#[tauri::command]
pub async fn detect_piv_card() -> kuku_remote_backend::piv_auth::PivDetectedCardView {
    Box::pin(kuku_remote_backend::piv_auth::detect_piv_card_async()).await
}

struct TauriPivHost(AppHandle);

impl kuku_remote_backend::piv_auth::PivStateHost for TauriPivHost {
    fn access(&self, f: &mut dyn FnMut(&RemoteAppState)) {
        if let Some(st) = self.0.try_state::<RemoteAppState>() {
            f(&st);
        }
    }
}

#[tauri::command]
pub async fn unlock_with_piv(
    req: kuku_remote_backend::piv_auth::PivUnlockRequest,
    app: AppHandle,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::piv_auth::PivRuntimeStatusView, String> {
    Box::pin(kuku_remote_backend::piv_auth::unlock_with_piv(
        &state,
        Arc::new(TauriPivHost(app)),
        req,
    ))
    .await
}

#[tauri::command]
pub fn lock_piv_session(reason: Option<String>, state: State<'_, RemoteAppState>) {
    let why = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Locked by user");
    kuku_remote_backend::piv_auth::lock_and_zeroize(&state, why);
}

// ==================== SSH Fallback Config & Pure-Rust `russh` Terminal Commands ====================

#[tauri::command]
pub async fn get_e2ee_sync_vault_status(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ssh_fallback::E2eeSyncVaultStatusView, String> {
    Ok(Box::pin(kuku_remote_backend::ssh_fallback::get_e2ee_sync_vault_status(&state)).await)
}

#[tauri::command]
pub async fn unlock_or_init_e2ee_sync_vault(
    passphrase: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ssh_fallback::E2eeSyncVaultStatusView, String> {
    Box::pin(kuku_remote_backend::ssh_fallback::unlock_or_init_e2ee_sync_vault(
        &state,
        passphrase.as_deref(),
    ))
    .await
}

#[tauri::command]
pub async fn list_device_ssh_fallbacks(
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote_backend::ssh_fallback::DeviceSshFallbackListView, String> {
    Box::pin(kuku_remote_backend::ssh_fallback::list_device_ssh_fallbacks(&state)).await
}

#[tauri::command]
pub async fn get_device_ssh_fallback(
    device_id: String,
    state: State<'_, RemoteAppState>,
) -> Result<Option<kuku_remote::DeviceSshFallbackPublicSummary>, String> {
    Box::pin(kuku_remote_backend::ssh_fallback::get_device_ssh_fallback(
        &state,
        &device_id,
    ))
    .await
}

#[tauri::command]
pub async fn save_device_ssh_fallback(
    input: kuku_remote::DeviceSshFallbackSaveInput,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::DeviceSshFallbackPublicSummary, String> {
    Box::pin(kuku_remote_backend::ssh_fallback::save_device_ssh_fallback(
        &state, input,
    ))
    .await
}

#[tauri::command]
pub async fn delete_device_ssh_fallback(
    device_id: String,
    sync_passphrase: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    Box::pin(kuku_remote_backend::ssh_fallback::delete_device_ssh_fallback(
        &state,
        &device_id,
        sync_passphrase.as_deref(),
    ))
    .await
}

#[tauri::command]
pub async fn test_device_ssh_fallback(
    input: kuku_remote::DeviceSshFallbackSaveInput,
    accept_host_key_fingerprint: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<kuku_remote::SshTestConnectionResult, String> {
    Box::pin(kuku_remote_backend::ssh_fallback::test_device_ssh_fallback(
        &state,
        input,
        accept_host_key_fingerprint,
    ))
    .await
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn open_ssh_fallback_terminal(
    device_id: String,
    custom_title: Option<String>,
    cols: u16,
    rows: u16,
    accept_host_key_fingerprint: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalAttachedView, String> {
    Box::pin(kuku_remote_backend::ssh_fallback::open_ssh_fallback_terminal(
        &state,
        &device_id,
        custom_title,
        cols,
        rows,
        accept_host_key_fingerprint,
    ))
    .await
}

#[tauri::command]
pub fn list_ssh_fallback_terminals(
    device_id: String,
    state: State<'_, RemoteAppState>,
) -> Vec<kuku_proto::RemoteTerminalSummary> {
    kuku_remote_backend::ssh_fallback::list_ssh_fallback_terminals(&state, &device_id)
}

#[tauri::command]
pub fn attach_ssh_fallback_terminal(
    device_id: String,
    term_id: String,
    cols: u16,
    rows: u16,
    known_offset: Option<u64>,
    state: State<'_, RemoteAppState>,
) -> Result<crate::RemoteTerminalAttachedView, String> {
    kuku_remote_backend::ssh_fallback::attach_ssh_fallback_terminal(
        &state,
        &device_id,
        &term_id,
        cols,
        rows,
        known_offset,
    )
}

#[tauri::command]
pub fn rename_ssh_fallback_terminal(
    device_id: String,
    term_id: String,
    custom_title: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<Vec<kuku_proto::RemoteTerminalSummary>, String> {
    kuku_remote_backend::ssh_fallback::rename_ssh_fallback_terminal(
        &state,
        &device_id,
        &term_id,
        custom_title,
    )
}

#[tauri::command]
pub fn close_ssh_fallback_terminal(
    device_id: String,
    term_id: String,
    state: State<'_, RemoteAppState>,
) -> Vec<kuku_proto::RemoteTerminalSummary> {
    kuku_remote_backend::ssh_fallback::close_ssh_fallback_terminal(&state, &device_id, &term_id)
}

#[tauri::command]
pub fn write_ssh_fallback_terminal(
    device_id: String,
    term_num: u16,
    data_base64: Option<String>,
    text: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    kuku_remote_backend::ssh_fallback::write_ssh_fallback_terminal(
        &state,
        &device_id,
        term_num,
        data_base64.as_deref(),
        text.as_deref(),
    )
}

#[tauri::command]
pub fn resize_ssh_fallback_terminal(
    device_id: String,
    term_num: u16,
    cols: u16,
    rows: u16,
    pixel_width: Option<u16>,
    pixel_height: Option<u16>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    kuku_remote_backend::ssh_fallback::resize_ssh_fallback_terminal(
        &state,
        &device_id,
        term_num,
        cols,
        rows,
        pixel_width.unwrap_or(0),
        pixel_height.unwrap_or(0),
    )
}

#[tauri::command]
pub fn signal_ssh_fallback_terminal(
    device_id: String,
    term_num: u16,
    signal: String,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    kuku_remote_backend::ssh_fallback::signal_ssh_fallback_terminal(
        &state,
        &device_id,
        term_num,
        &signal,
    )
}

#[tauri::command]
pub fn poll_ssh_fallback_terminal_output(
    device_id: String,
    term_num: u16,
    state: State<'_, RemoteAppState>,
) -> crate::RemoteTerminalPollView {
    kuku_remote_backend::ssh_fallback::poll_ssh_fallback_terminal_output(
        &state,
        &device_id,
        term_num,
    )
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct MicUplinkStateReply {
    pub active: bool,
    pub muted_by_host: bool,
    pub reason: Option<String>,
}

/// Requests enabling/disabling controller microphone uplink injection on a remote host (`docs/29`).
#[tauri::command]
pub async fn set_mic_uplink(
    host_id: Option<String>,
    target_id: Option<String>,
    enabled: bool,
    sample_rate_hz: Option<u32>,
    mode: Option<String>,
    state: State<'_, RemoteAppState>,
) -> Result<MicUplinkStateReply, String> {
    Box::pin(async move {
        let (client, tid) =
            resolve_client_and_target(&state, host_id.as_deref(), target_id.as_deref())?;
        let sr = match sample_rate_hz.unwrap_or(16_000) {
            48_000 => 48_000,
            _ => 16_000,
        };
        let uplink_mode = match mode.as_deref() {
            Some("push_to_talk") => kuku_proto::MicUplinkMode::PushToTalk,
            _ => kuku_proto::MicUplinkMode::Continuous,
        };
        let (active, muted_by_host, reason) = client
            .set_mic_uplink(&tid, enabled, sr, 1, uplink_mode)
            .await?;
        Ok(MicUplinkStateReply {
            active,
            muted_by_host,
            reason,
        })
    })
    .await
}

/// Sends a single pre-encoded `OP_AUDIO_UPLINK_FRAME` (`0x14`) binary frame over Full AEAD (`docs/29`).
#[tauri::command]
pub fn send_mic_uplink_frame(
    host_id: Option<String>,
    frame: Vec<u8>,
    state: State<'_, RemoteAppState>,
) -> Result<(), String> {
    let (client, _tid) = resolve_client_and_target(&state, host_id.as_deref(), None)?;
    client.send_mic_uplink_frame(&frame)
}

/// Returns the local host virtual microphone capability and live uplink status (`docs/29`).
#[tauri::command]
pub fn get_host_mic_uplink_status(
    state: State<'_, RemoteAppState>,
) -> kuku_remote_backend::mic_uplink::MicUplinkHostStatus {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.mic_uplink_status_snapshot()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        kuku_remote_backend::mic_uplink::MicUplinkHostStatus::default()
    }
}

/// Persists the local host `allow_mic_uplink` policy switch (`docs/29` §2.1).
#[tauri::command]
pub fn set_host_allow_mic_uplink(
    allow: bool,
    state: State<'_, RemoteAppState>,
    app: tauri::AppHandle,
) -> kuku_remote_backend::mic_uplink::MicUplinkHostStatus {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_allow_mic_uplink(allow);
        #[cfg(not(mobile))]
        {
            crate::desktop_tray::refresh_desktop_tray_and_guard(&app);
            let _ = app.emit("agent-host-guard-updated", ());
        }
        #[cfg(mobile)]
        let _ = app;
        state.agent_backend.mic_uplink_status_snapshot()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (allow, state, app);
        kuku_remote_backend::mic_uplink::MicUplinkHostStatus::default()
    }
}

/// Forces immediate physical host-side mute/cutoff of active remote microphone uplink (`docs/29` §2.2).
#[tauri::command]
pub fn host_mute_mic_uplink(
    reason: Option<String>,
    state: State<'_, RemoteAppState>,
    app: tauri::AppHandle,
) -> kuku_remote_backend::mic_uplink::MicUplinkHostStatus {
    #[cfg(feature = "role-agent")]
    {
        state
            .agent_backend
            .host_mute_mic_uplink_now(reason.as_deref().or(Some("host_manual_mute")));
        #[cfg(not(mobile))]
        {
            crate::desktop_tray::refresh_desktop_tray_and_guard(&app);
            let _ = app.emit("agent-host-guard-updated", ());
        }
        #[cfg(mobile)]
        let _ = app;
        state.agent_backend.mic_uplink_status_snapshot()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (reason, state, app);
        kuku_remote_backend::mic_uplink::MicUplinkHostStatus::default()
    }
}

#[cfg(test)]
mod ipc_stack_budget_tests {
    use super::*;

    fn ret_sz_1<A1, R>(_: fn(A1) -> R) -> usize {
        std::mem::size_of::<R>()
    }
    fn ret_sz_2<A1, A2, R>(_: fn(A1, A2) -> R) -> usize {
        std::mem::size_of::<R>()
    }
    fn ret_sz_3<A1, A2, A3, R>(_: fn(A1, A2, A3) -> R) -> usize {
        std::mem::size_of::<R>()
    }
    fn ret_sz_4<A1, A2, A3, A4, R>(_: fn(A1, A2, A3, A4) -> R) -> usize {
        std::mem::size_of::<R>()
    }
    fn ret_sz_5<A1, A2, A3, A4, A5, R>(_: fn(A1, A2, A3, A4, A5) -> R) -> usize {
        std::mem::size_of::<R>()
    }
    fn ret_sz_6<A1, A2, A3, A4, A5, A6, R>(_: fn(A1, A2, A3, A4, A5, A6) -> R) -> usize {
        std::mem::size_of::<R>()
    }
    #[allow(clippy::too_many_arguments)]
    fn ret_sz_7<A1, A2, A3, A4, A5, A6, A7, R>(_: fn(A1, A2, A3, A4, A5, A6, A7) -> R) -> usize {
        std::mem::size_of::<R>()
    }
    #[allow(clippy::too_many_arguments)]
    fn ret_sz_8<A1, A2, A3, A4, A5, A6, A7, A8, R>(
        _: fn(A1, A2, A3, A4, A5, A6, A7, A8) -> R,
    ) -> usize {
        std::mem::size_of::<R>()
    }
    #[allow(clippy::too_many_arguments)]
    fn ret_sz_9<A1, A2, A3, A4, A5, A6, A7, A8, A9, R>(
        _: fn(A1, A2, A3, A4, A5, A6, A7, A8, A9) -> R,
    ) -> usize {
        std::mem::size_of::<R>()
    }
    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn ret_sz_10<A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, R>(
        _: fn(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10) -> R,
    ) -> usize {
        std::mem::size_of::<R>()
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn ret_sz_11<A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, R>(
        _: fn(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11) -> R,
    ) -> usize {
        std::mem::size_of::<R>()
    }

    #[allow(clippy::too_many_arguments, clippy::type_complexity)]
    fn ret_sz_12<A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12, R>(
        _: fn(A1, A2, A3, A4, A5, A6, A7, A8, A9, A10, A11, A12) -> R,
    ) -> usize {
        std::mem::size_of::<R>()
    }

    /// Android's `Ipc.kt` dispatches `Rust.ipc(...)` on a 1 MiB JVM `Executors.newSingleThreadExecutor()`
    /// thread (~800 KiB usable native stack above ART guard pages) and passes the command `Future`
    /// by value across 4 stack frames (`generate_handler!` -> `respond_async_serialized` ->
    /// `tauri::async_runtime::spawn` -> `tokio::task::spawn`). Every heavy Tauri async command MUST
    /// stay `<= 1024 B` so stack overflow (`SIGSEGV` `SEGV_ACCERR`) is impossible.
    #[test]
    fn tauri_async_command_futures_stay_under_1kb_for_android_ipc_thread() {
        type St = State<'static, RemoteAppState>;
        let checks: &[(&str, usize)] = &[
            (
                "smart_connect_mesh_node",
                ret_sz_12::<_, _, _, _, _, _, _, _, _, _, St, AppHandle, _>(smart_connect_mesh_node),
            ),
            (
                "probe_direct_endpoints",
                ret_sz_3::<_, _, _, _>(probe_direct_endpoints),
            ),
            (
                "connect_remote_host",
                ret_sz_6::<_, _, _, _, St, AppHandle, _>(connect_remote_host),
            ),
            (
                "connect_cloud_relay_node",
                ret_sz_5::<_, _, _, St, AppHandle, _>(crate::cloud_commands::connect_cloud_relay_node),
            ),
            (
                "connect_self_hosted_room_node",
                ret_sz_6::<_, _, _, _, St, AppHandle, _>(connect_self_hosted_room_node),
            ),
            (
                "connect_private_cloud_peer_id",
                ret_sz_4::<_, _, St, AppHandle, _>(connect_private_cloud_peer_id),
            ),
            (
                "reconnect_host_via_relay",
                ret_sz_5::<_, _, _, St, AppHandle, _>(reconnect_host_via_relay),
            ),
            (
                "handoff_reconnect_host",
                ret_sz_8::<_, _, _, _, _, _, St, AppHandle, _>(handoff_reconnect_host),
            ),
            (
                "try_silent_upgrade_connection",
                ret_sz_7::<_, _, _, _, _, St, AppHandle, _>(try_silent_upgrade_connection),
            ),
            ("scan_lan_hosts", ret_sz_2::<_, St, _>(scan_lan_hosts)),
            (
                "saved_host_presence",
                ret_sz_2::<_, St, _>(saved_host_presence),
            ),
            (
                "reset_remote_network_stack",
                ret_sz_3::<_, _, St, _>(reset_remote_network_stack),
            ),
            (
                "test_network_proxy",
                ret_sz_5::<_, _, _, _, St, _>(test_network_proxy),
            ),
            (
                "get_cloud_auth_context",
                ret_sz_2::<_, St, _>(crate::cloud_commands::get_cloud_auth_context),
            ),
            (
                "get_cloud_auth_captcha",
                ret_sz_2::<_, St, _>(crate::cloud_commands::get_cloud_auth_captcha),
            ),
            (
                "send_cloud_auth_email_code",
                ret_sz_8::<_, _, _, _, _, _, _, St, _>(
                    crate::cloud_commands::send_cloud_auth_email_code,
                ),
            ),
            (
                "sign_in_pioneer_account",
                ret_sz_9::<_, _, _, _, _, _, _, _, St, _>(
                    crate::cloud_commands::sign_in_pioneer_account,
                ),
            ),
            (
                "confirm_qr_login_uri",
                ret_sz_4::<_, _, _, St, _>(crate::cloud_commands::confirm_qr_login_uri),
            ),
            (
                "refresh_cloud_policy",
                ret_sz_1::<St, _>(crate::cloud_commands::refresh_cloud_policy),
            ),
            (
                "create_device_enroll_token",
                ret_sz_3::<_, _, St, _>(crate::cloud_commands::create_device_enroll_token),
            ),
            (
                "refresh_cloud_session",
                ret_sz_1::<St, _>(crate::cloud_commands::refresh_cloud_session),
            ),
            (
                "update_account_profile",
                ret_sz_4::<_, _, _, St, _>(crate::cloud_commands::update_account_profile),
            ),
            (
                "set_private_cloud_config",
                ret_sz_3::<_, _, St, _>(set_private_cloud_config),
            ),
            (
                "ensure_remote_app_ready",
                ret_sz_3::<_, St, AppHandle, _>(ensure_remote_app_ready),
            ),
            (
                "install_local_package_to_remote",
                ret_sz_7::<tauri::WebviewWindow, _, _, _, _, _, St, _>(
                    install_local_package_to_remote,
                ),
            ),
            (
                "push_local_file_to_remote",
                ret_sz_7::<tauri::WebviewWindow, _, _, _, _, _, St, _>(push_local_file_to_remote),
            ),
            (
                "pull_remote_file_to_local",
                ret_sz_7::<tauri::WebviewWindow, _, _, _, _, _, St, _>(pull_remote_file_to_local),
            ),
            (
                "control_file_transfer",
                ret_sz_3::<tauri::WebviewWindow, _, _, _>(crate::file_transfer::control_file_transfer),
            ),
            (
                "file_transfer_capabilities",
                ret_sz_2::<St, _, _>(crate::file_transfer::file_transfer_capabilities),
            ),
            ("check_app_update", ret_sz_1::<St, _>(crate::cloud_commands::check_app_update)),
            (
                "force_official_update_check",
                ret_sz_1::<St, _>(crate::cloud_commands::force_official_update_check),
            ),
            (
                "rollback_last_hot_update",
                ret_sz_2::<_, St, _>(rollback_last_hot_update),
            ),
            (
                "flush_pending_rollback_feedback",
                ret_sz_1::<St, _>(crate::cloud_commands::flush_pending_rollback_feedback),
            ),
            (
                "submit_auto_rollback_feedback",
                ret_sz_2::<_, St, _>(crate::cloud_commands::submit_auto_rollback_feedback),
            ),
            (
                "get_app_update_state",
                ret_sz_1::<St, _>(get_app_update_state),
            ),
            (
                "download_and_install_app_update",
                ret_sz_2::<_, St, _>(crate::cloud_commands::download_and_install_app_update),
            ),
            (
                "check_remote_host_update",
                ret_sz_2::<_, St, _>(check_remote_host_update),
            ),
            (
                "trigger_remote_host_update",
                ret_sz_4::<_, _, _, St, _>(trigger_remote_host_update),
            ),
            (
                "open_remote_terminal",
                ret_sz_9::<_, _, _, _, _, _, _, _, St, _>(open_remote_terminal),
            ),
            (
                "exec_remote_command",
                ret_sz_7::<_, _, _, _, _, _, St, _>(exec_remote_command),
            ),
            (
                "paste_image_to_remote_terminal",
                ret_sz_5::<_, _, _, _, St, _>(paste_image_to_remote_terminal),
            ),
            (
                "submit_anonymous_crash_report",
                ret_sz_6::<_, _, _, _, _, St, _>(crate::cloud_commands::submit_anonymous_crash_report),
            ),
            (
                "submit_pending_connect_auth",
                ret_sz_6::<_, _, _, _, _, St, _>(submit_pending_connect_auth),
            ),
            (
                "check_mobile_biometric",
                ret_sz_1::<AppHandle, _>(check_mobile_biometric),
            ),
            (
                "set_remote_cursor_capture",
                ret_sz_4::<_, _, _, St, _>(set_remote_cursor_capture),
            ),
            (
                "set_remote_host_cursor_hidden",
                ret_sz_4::<_, _, _, St, _>(set_remote_host_cursor_hidden),
            ),
            (
                "create_remote_virtual_display",
                ret_sz_9::<_, _, _, _, _, _, _, St, AppHandle, _>(create_remote_virtual_display),
            ),
            (
                "expand_local_drop_paths",
                ret_sz_1::<_, _>(expand_local_drop_paths),
            ),
            (
                "read_local_clipboard_bundle",
                ret_sz_4::<AppHandle, _, _, _, _>(read_local_clipboard_bundle),
            ),
            (
                "set_remote_clipboard_image",
                ret_sz_4::<_, _, _, St, _>(set_remote_clipboard_image),
            ),
            (
                "write_local_clipboard_files",
                ret_sz_1::<_, _>(write_local_clipboard_files),
            ),
            (
                "write_local_clipboard_text",
                ret_sz_3::<_, _, AppHandle, _>(write_local_clipboard_text),
            ),
            (
                "write_local_clipboard_image",
                ret_sz_3::<_, _, AppHandle, _>(write_local_clipboard_image),
            ),
            (
                "get_remote_clipboard_bundle",
                ret_sz_4::<_, _, _, St, _>(get_remote_clipboard_bundle),
            ),
            (
                "stage_remote_clipboard_files",
                ret_sz_4::<_, _, _, St, _>(stage_remote_clipboard_files),
            ),
            (
                "sync_remote_clipboard_files_to_local",
                ret_sz_6::<tauri::WebviewWindow, AppHandle, St, _, _, _, _>(
                    sync_remote_clipboard_files_to_local,
                ),
            ),
            (
                "resolve_remote_drop_target",
                ret_sz_5::<_, _, _, _, St, _>(resolve_remote_drop_target),
            ),
            (
                "inspect_remote_active_drag",
                ret_sz_3::<_, _, St, _>(inspect_remote_active_drag),
            ),
            (
                "pull_remote_drag_files_to_local",
                ret_sz_7::<tauri::WebviewWindow, St, _, _, _, _, _, _>(pull_remote_drag_files_to_local),
            ),
            (
                "start_native_file_drag",
                ret_sz_2::<tauri::WebviewWindow, _, _>(start_native_file_drag),
            ),
            (
                "reveal_local_path_in_folder",
                ret_sz_2::<_, _, _>(reveal_local_path_in_folder),
            ),
            (
                "release_remote_modifiers",
                ret_sz_3::<_, _, St, _>(release_remote_modifiers),
            ),
            (
                "list_my_oauth_identities",
                ret_sz_1::<St, _>(crate::cloud_commands::list_my_oauth_identities),
            ),
            (
                "start_oauth_bind_flow",
                ret_sz_2::<_, St, _>(crate::cloud_commands::start_oauth_bind_flow),
            ),
            (
                "poll_oauth_bind_status",
                ret_sz_2::<_, St, _>(crate::cloud_commands::poll_oauth_bind_status),
            ),
            (
                "unbind_oauth_provider",
                ret_sz_2::<_, St, _>(crate::cloud_commands::unbind_oauth_provider),
            ),
            (
                "set_remote_stream_quality",
                ret_sz_11::<_, _, _, _, _, _, _, _, _, _, St, _>(set_remote_stream_quality),
            ),
            (
                "set_remote_hybrid_gfx_mode",
                ret_sz_8::<_, _, _, _, _, _, _, St, _>(set_remote_hybrid_gfx_mode),
            ),
            (
                "host_power_control",
                ret_sz_4::<_, _, _, St, _>(host_power_control),
            ),
            (
                "wake_remote_device",
                ret_sz_5::<_, _, _, AppHandle, St, _>(wake_remote_device),
            ),
            (
                "inspect_local_wol_readiness",
                ret_sz_2::<_, St, _>(inspect_local_wol_readiness),
            ),
            (
                "apply_local_wol_os_setup",
                ret_sz_3::<_, _, St, _>(apply_local_wol_os_setup),
            ),
            (
                "verify_local_wol_availability",
                ret_sz_3::<_, _, St, _>(verify_local_wol_availability),
            ),
            (
                "set_agent_wol_config",
                ret_sz_5::<_, _, _, _, St, _>(set_agent_wol_config),
            ),
            (
                "trigger_custom_power_webhook",
                ret_sz_5::<_, _, _, _, _, _>(trigger_custom_power_webhook),
            ),
            (
                "subscribe_remote_stream",
                ret_sz_11::<_, _, _, _, _, _, _, _, _, tauri::Window, St, _>(
                    subscribe_remote_stream,
                ),
            ),
            (
                "unsubscribe_remote_stream",
                ret_sz_5::<_, _, _, tauri::Window, St, _>(
                    unsubscribe_remote_stream,
                ),
            ),
            (
                "open_vm_remote_window",
                ret_sz_10::<_, _, _, _, _, _, _, _, St, AppHandle, _>(open_vm_remote_window),
            ),
            (
                "close_current_remote_window",
                ret_sz_5::<_, _, tauri::WebviewWindow, St, AppHandle, _>(
                    close_current_remote_window,
                ),
            ),
            (
                "activate_stage_window_tab",
                ret_sz_5::<_, _, tauri::WebviewWindow, St, AppHandle, _>(activate_stage_window_tab),
            ),
            (
                "close_stage_window_tab",
                ret_sz_6::<_, _, _, tauri::WebviewWindow, St, AppHandle, _>(close_stage_window_tab),
            ),
            (
                "detach_stage_tab_to_window",
                ret_sz_7::<_, _, _, _, tauri::WebviewWindow, St, AppHandle, _>(
                    detach_stage_tab_to_window,
                ),
            ),
            (
                "merge_stage_tab_into_window",
                ret_sz_6::<_, _, _, tauri::WebviewWindow, St, AppHandle, _>(
                    merge_stage_tab_into_window,
                ),
            ),
            (
                "merge_all_stage_windows_into_current",
                ret_sz_3::<tauri::WebviewWindow, St, AppHandle, _>(
                    merge_all_stage_windows_into_current,
                ),
            ),
            (
                "complete_stage_tab_drop",
                ret_sz_8::<_, _, _, _, _, tauri::WebviewWindow, St, AppHandle, _>(
                    complete_stage_tab_drop,
                ),
            ),
            (
                "set_agent_security_options",
                ret_sz_8::<_, _, _, _, _, _, _, St, _>(set_agent_security_options),
            ),
            (
                "set_agent_only_mode",
                ret_sz_3::<_, _, St, _>(set_agent_only_mode),
            ),
            (
                "set_agent_host_preferences",
                ret_sz_10::<_, _, _, _, _, _, _, _, AppHandle, St, _>(set_agent_host_preferences),
            ),
            (
                "update_saved_host_endpoints",
                ret_sz_5::<_, _, _, _, St, _>(update_saved_host_endpoints),
            ),
            (
                "export_remote_host_diagnostic_logs_zip",
                ret_sz_3::<_, _, St, _>(export_remote_host_diagnostic_logs_zip),
            ),
            (
                "fetch_remote_host_diagnostic_log_summary",
                ret_sz_3::<_, _, St, _>(fetch_remote_host_diagnostic_log_summary),
            ),
        ];

        for &(name, sz) in checks {
            assert!(
                sz <= 1024,
                "Tauri async command `{name}` Future is {sz} B (> 1024 B limit); wrap in `Box::pin(...)` to prevent Android 1 MiB IPC thread stack overflow!"
            );
        }
    }

    #[test]
    fn silent_upgrade_and_udp_rebind_backoff_schedules_enforce_anti_storm_caps() {
        assert_eq!(
            silent_upgrade_probe_backoff_duration(0),
            std::time::Duration::from_secs(8)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration(1),
            std::time::Duration::from_secs(8)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration(2),
            std::time::Duration::from_secs(20)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration(3),
            std::time::Duration::from_secs(45)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration(4),
            std::time::Duration::from_secs(120)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration(5),
            std::time::Duration::from_secs(300)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration(99),
            std::time::Duration::from_secs(300)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration_for_locality(1, true),
            std::time::Duration::from_secs(8)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration_for_locality(2, true),
            std::time::Duration::from_secs(20)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration_for_locality(3, true),
            std::time::Duration::from_secs(45)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration_for_locality(99, true),
            std::time::Duration::from_secs(45)
        );
        assert_eq!(
            silent_upgrade_probe_backoff_duration_for_locality(99, false),
            std::time::Duration::from_secs(300)
        );

        assert_eq!(
            udp_rebind_backoff_duration(1),
            std::time::Duration::from_secs(30)
        );
        assert_eq!(
            udp_rebind_backoff_duration(2),
            std::time::Duration::from_secs(60)
        );
        assert_eq!(
            udp_rebind_backoff_duration(3),
            std::time::Duration::from_secs(120)
        );
        assert_eq!(
            udp_rebind_backoff_duration(50),
            std::time::Duration::from_secs(120)
        );
    }

    #[test]
    fn private_lan_endpoint_excludes_easytier_and_tailscale_overlays() {
        assert!(is_private_lan_endpoint_str("127.0.0.1:17582"));
        assert!(is_private_lan_endpoint_str("[::1]:17582"));
        assert!(is_private_lan_endpoint_str("192.168.1.25:17582"));
        assert!(!is_private_lan_endpoint_str("100.81.12.3:17582"));
        assert!(!is_private_lan_endpoint_str("26.14.88.5:17582"));
        assert!(!is_private_lan_endpoint_str("10.126.126.9:17582"));
        assert!(!is_private_lan_endpoint_str("[fd7a:115c:a1e0::202]:17582"));
        assert!(!is_private_lan_endpoint_str("[2408:821a:1111:2222::8]:17582"));
        assert!(!is_private_lan_endpoint_str("wss://relay.kukuvm.com/v1/relay/s1"));
    }

    #[test]
    fn parse_stream_quality_preset_arg_maps_original_and_standard_tiers() {
        assert_eq!(
            parse_stream_quality_preset_arg("original", None),
            (kuku_proto::StreamQualityPreset::Original, None)
        );
        assert_eq!(
            parse_stream_quality_preset_arg(" ORIGINAL ", Some(0)),
            (kuku_proto::StreamQualityPreset::Original, None)
        );
        assert_eq!(
            parse_stream_quality_preset_arg("native", None),
            (kuku_proto::StreamQualityPreset::Original, None)
        );
        assert_eq!(
            parse_stream_quality_preset_arg("lossless", Some(2880)),
            (kuku_proto::StreamQualityPreset::Original, Some(2880))
        );
        assert_eq!(
            parse_stream_quality_preset_arg("p4k", None),
            (kuku_proto::StreamQualityPreset::Ultra, Some(2160))
        );
        assert_eq!(
            parse_stream_quality_preset_arg("p3k", None),
            (kuku_proto::StreamQualityPreset::Ultra, Some(1800))
        );
        assert_eq!(
            parse_stream_quality_preset_arg("p2k", None),
            (kuku_proto::StreamQualityPreset::Ultra, Some(1440))
        );
        assert_eq!(
            parse_stream_quality_preset_arg("ultra", None),
            (kuku_proto::StreamQualityPreset::Ultra, None)
        );
        assert_eq!(
            parse_stream_quality_preset_arg("p15k", None),
            (kuku_proto::StreamQualityPreset::Balanced, Some(1260))
        );
        assert_eq!(
            parse_stream_quality_preset_arg("p1080", None),
            (kuku_proto::StreamQualityPreset::Balanced, Some(1080))
        );
        assert_eq!(
            parse_stream_quality_preset_arg("p720", None),
            (kuku_proto::StreamQualityPreset::Smooth, Some(720))
        );
        assert_eq!(
            parse_stream_quality_preset_arg("auto", None),
            (kuku_proto::StreamQualityPreset::Auto, None)
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "cloud")]
    use std::collections::HashMap;
    #[cfg(feature = "cloud")]
    use std::sync::{Mutex, RwLock};

    #[test]
    fn format_bookmark_addr_keeps_peer_code_for_direct_p2p_and_relay() {
        assert_eq!(
            format_bookmark_addr_for_connection(
                TransportPathKind::DirectP2p,
                "192.168.1.50:17582",
                "515677601",
            ),
            "peer:515677601"
        );
        assert_eq!(
            format_bookmark_addr_for_connection(
                TransportPathKind::SelfHostedRelay,
                "ws://124.220.1.2:54188/v1/relay/abc",
                "515677601",
            ),
            "peer:515677601"
        );
        assert_eq!(
            format_bookmark_addr_for_connection(
                TransportPathKind::DirectP2p,
                " 192.168.1.50:17582 ",
                "",
            ),
            "192.168.1.50:17582"
        );
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn temporary_trust_mode_preserves_ram_lease_without_disk_leak() {
        // Deterministically serialize after `agent_host::tests::signed_lease_same_account_zero_prompt_and_coexisting_credentials`
        // (which mutates the process-global `ACTIVE_CLOUD_LEASE` singleton) whenever `role-agent` tests run in the same binary.
        let has_filter_excluding_agent_host = std::env::args()
            .skip(1)
            .filter(|a| !a.starts_with('-'))
            .any(|f| {
                !"agent_host::tests::signed_lease_same_account_zero_prompt_and_coexisting_credentials"
                    .contains(f.as_str())
            });
        if !has_filter_excluding_agent_host && cfg!(feature = "role-agent") {
            let wait_start = std::time::Instant::now();
            while wait_start.elapsed() < std::time::Duration::from_secs(10) {
                if kuku_remote::trusted_cloud_authority_pubkey().is_some()
                    && kuku_remote::active_cloud_lease().is_none()
                {
                    std::thread::sleep(std::time::Duration::from_millis(30));
                    if kuku_remote::active_cloud_lease().is_none() {
                        break;
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }

        let dir = std::env::temp_dir().join(format!(
            "kuku-temp-trust-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).expect("create temp test dir");

        let now_ms = kuku_remote::now_epoch_ms();
        let lease = kuku_proto::DeviceMeshLease {
            lease_id: "lease-temp-test-1".into(),
            user_id: "user-temp-42".into(),
            email: "temp@kukuvm.com".into(),
            device_id: "dev-temp-1".into(),
            node_kind: RemoteNodeKind::MacOsDesktop,
            apk_flavor: None,
            display_name: "Temp Mac".into(),
            os_platform: "macos".into(),
            public_key_hex: "11".repeat(32),
            policy: EntitlementPolicy::pioneer_free(),
            issued_at_ms: now_ms.saturating_sub(1_000),
            expires_at_ms: now_ms + 3_600_000,
            signature_hex: "22".repeat(64),
        };

        // Pre-seed `cloud_session.json` to ensure temporary mode wipes stale disk credentials too.
        save_cloud_session(
            &dir,
            &PersistedCloudSession {
                cloud_base_url: "https://control-remote.kukuvm.com".into(),
                access_token: "stale-disk-token".into(),
                refresh_token: "stale-refresh-token".into(),
                lease: lease.clone(),
            },
        )
        .expect("seed cloud_session.json");
        assert!(dir.join("cloud_session.json").exists());

        let temp_session = AccountSessionView {
            signed_in: true,
            email: Some("temp@kukuvm.com".into()),
            display_name: Some("Temp User".into()),
            avatar: None,
            client_prefs_json: None,
            cloud_url: Some("https://control-remote.kukuvm.com".into()),
            device_id: "dev-temp-1".into(),
            access_token: Some("tok-temp-secret".into()),
            refresh_token: None,
            lease: Some(lease.clone()),
            policy: EntitlementPolicy::pioneer_free(),
            cloud_online: true,
            cloud_error: None,
            trust_mode: "temporary".into(),
            temp_idle_timeout_mins: 30,
        };

        persist_account_respecting_trust_mode(&dir, &temp_session);

        // 1. Zero credentials or leases on disk (`cloud_session.json` removed, `account.json` blank).
        assert!(
            !dir.join("cloud_session.json").exists(),
            "temporary session must remove cloud_session.json from disk"
        );
        let raw_account_json =
            std::fs::read_to_string(dir.join("account.json")).expect("read account.json");
        assert!(!raw_account_json.contains("tok-temp-secret"));
        assert!(!raw_account_json.contains("lease-temp-test-1"));
        let disk_view: AccountSessionView =
            serde_json::from_str(&raw_account_json).expect("parse account.json");
        assert!(!disk_view.signed_in);
        assert!(disk_view.access_token.is_none());
        assert!(disk_view.refresh_token.is_none());
        assert!(disk_view.lease.is_none());

        // 2. Global RAM `active_cloud_lease()` MUST remain populated for same-account KRP handshakes!
        let active = kuku_remote::active_cloud_lease()
            .expect("active_cloud_lease must stay populated in RAM for temporary session");
        assert_eq!(active.lease_id, "lease-temp-test-1");
        assert_eq!(active.user_id, "user-temp-42");

        // 3. Defensive sync restores RAM lease from `state.account` if cleared, and `force_sign_out_state`
        //    (as well as persisting default session) wipes `active_cloud_lease()` to `None`.
        let clients = Arc::new(Mutex::new(HashMap::new()));
        let port_mapping = Arc::new(crate::port_mapping::PortMappingCoordinator::load_with_clients(
            &dir,
            Some(Arc::clone(&clients)),
        ));
        let state = RemoteAppState {
            data_dir: dir.clone(),
            device_id: "dev-temp-1".into(),
            device_pubkey_hex: "11".repeat(32),
            clients,
            connect_locks: Mutex::new(HashMap::new()),
            silent_upgrade_backoff: Mutex::new(HashMap::new()),
            standalone_windows: Mutex::new(HashMap::new()),
            active_window_streams: Mutex::new(HashMap::new()),
            file_transfer_hosts: Mutex::new(HashSet::new()),
            window_display_slots: Mutex::new(HashMap::new()),
            stage_window_viewports: RwLock::new(HashMap::new()),
            created_virtual_displays: Mutex::new(HashMap::new()),
            device_route_overrides: RwLock::new(HashMap::new()),
            last_net_reset_nic_hash: std::sync::atomic::AtomicU64::new(0),
            frame_ws_port: std::sync::atomic::AtomicU16::new(0),
            frame_ws_tickets: crate::frame_ws::FrameWsTicketStore::new(),
            ios_pip_gen: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            mcp_http_port: std::sync::atomic::AtomicU16::new(0),
            mcp_engine: Mutex::new(None),
            bookmarks: RwLock::new(Vec::new()),
            discovered_lan_hosts: RwLock::new(HashMap::new()),
            authorized_leases: RwLock::new(HashMap::new()),
            pending_auth_sealed_pins: Mutex::new(HashMap::new()),
            handoff_grace: Mutex::new(HashMap::new()),
            recently_kicked_hosts: Mutex::new(HashMap::new()),
            startup_handoff_armed: std::sync::atomic::AtomicBool::new(false),
            account: RwLock::new(temp_session),
            cloud: Default::default(),
            standby_sh_config: RwLock::new(None),
            standby_sh_shutdown: Mutex::new(None),
            standby_sh_telemetry: Arc::new(RwLock::new(
                kuku_remote::SelfHostedStandbyLiveState::default(),
            )),
            self_hosted_relays: RwLock::new(Vec::new()),
            network_proxy: RwLock::new(kuku_remote::system_proxy::NetworkProxySettings::default()),
            ui_preferences: RwLock::new(crate::UiPreferencesView::default()),
            pending_launch: Mutex::new(None),
            pending_packages: Mutex::new(Vec::new()),
            mobile_host_antifraud_challenge: Mutex::new(None),
            port_mapping,
            piv: Arc::new(kuku_remote_backend::piv_auth::PivSessionController::new_for_data_dir(&dir)),
            local_ssh_fallbacks: RwLock::new(std::collections::BTreeMap::new()),
            cloud_ssh_fallbacks: RwLock::new(std::collections::BTreeMap::new()),
            ssh_sessions: Arc::new(kuku_remote::SshFallbackSessionManager::new()),
            ui_port: std::sync::RwLock::new(Arc::new(crate::ui_port::NoopUiPort)),
            #[cfg(feature = "role-agent")]
            agent_backend: Arc::new(crate::agent_host::LocalAgentHostBackend::new(
                "dev-temp-1".into(),
                "Temp Device".into(),
                "android".into(),
                dir.join("staging"),
                Some("user-temp-42".into()),
            )),
        };

        kuku_remote::set_active_cloud_lease(None);
        ensure_active_cloud_lease_synced(&state);
        assert_eq!(
            kuku_remote::active_cloud_lease()
                .as_ref()
                .map(|l| l.lease_id.as_str()),
            Some("lease-temp-test-1")
        );

        let signed_out = force_sign_out_state(&state, "unit_test_sign_out");
        assert!(!signed_out.signed_in);
        assert!(kuku_remote::active_cloud_lease().is_none());

        kuku_remote::set_active_cloud_lease(Some(lease));
        persist_account_respecting_trust_mode(&dir, &AccountSessionView::default());
        assert!(kuku_remote::active_cloud_lease().is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn non_recoverable_ota_security_error_blocks_crypto_downgrade_and_checksum_fallback() {
        assert!(is_non_recoverable_ota_security_error(
            "invalid client OTA Ed25519 signature"
        ));
        assert!(is_non_recoverable_ota_security_error(
            "OTA_DOWNGRADE_BLOCKED: 拒绝安装旧版或同版本核心补丁"
        ));
        assert!(is_non_recoverable_ota_security_error(
            "更新包 SHA-256 完整性校验未通过"
        ));
        assert!(is_non_recoverable_ota_security_error(
            "新版 KuKu Remote.app 代码签名校验未通过 (codesign)"
        ));
        assert!(!is_non_recoverable_ota_security_error(
            "当前安装目录无写入权限（如通过 root .deb 安装）"
        ));
    }

    #[test]
    fn rpc_msg_to_remote_update_dto_maps_status_handoff_action_and_errors() {
        let status = rpc_msg_to_remote_update_dto(
            "host-1",
            kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: "0.1.8.0070".into(),
                latest_version: Some("0.1.8.0071".into()),
                update_mode: "core_silent".into(),
                stage: "downloading".into(),
                percent: 42,
                file_size_bytes: 12_345,
                changelog: Some("Fix".into()),
                detail: "downloading".into(),
            },
        )
        .expect("map status");
        assert_eq!(status.host_id, "host-1");
        assert_eq!(status.latest_version.as_deref(), Some("0.1.8.0071"));
        assert_eq!(status.percent, 42);

        let handoff = rpc_msg_to_remote_update_dto(
            "host-1",
            kuku_proto::KrpRpcMessage::HostUpdatingHandoff {
                new_version: "0.1.8.0071".into(),
                estimated_handoff_ms: 1500,
                handoff_token: "tok".into(),
                preferred_endpoints: vec![],
                monitor_id: String::new(),
            },
        )
        .expect("map handoff");
        assert_eq!(handoff.stage, "handoff_ready");
        assert_eq!(handoff.latest_version.as_deref(), Some("0.1.8.0071"));

        let err = rpc_msg_to_remote_update_dto(
            "host-1",
            kuku_proto::KrpRpcMessage::Error {
                code: "OTA_ERR".into(),
                message: "boom".into(),
            },
        )
        .expect_err("map error");
        assert_eq!(err, "OTA_ERR: boom");
    }

    #[test]
    fn expand_local_drop_paths_preserves_hierarchy_skips_junk_and_symlinks() {
        let base = std::env::temp_dir().join(format!(
            "kuku-drop-expand-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let folder = base.join("MyFolder");
        let sub = folder.join("sub");
        std::fs::create_dir_all(&sub).expect("create temp dirs");
        std::fs::write(folder.join(".DS_Store"), b"junk").unwrap();
        std::fs::write(folder.join("Thumbs.db"), b"junk").unwrap();
        std::fs::write(folder.join("top.txt"), b"hello").unwrap();
        std::fs::write(sub.join("a.png"), b"pngdata").unwrap();
        let single = base.join("solo.bin");
        std::fs::write(&single, b"123").unwrap();

        #[cfg(unix)]
        {
            let _ = std::os::unix::fs::symlink(&folder, sub.join("cycle_link"));
        }

        let expanded = expand_local_drop_paths_sync(&[
            folder.to_string_lossy().into_owned(),
            single.to_string_lossy().into_owned(),
        ])
        .expect("expand drop paths");

        let rels: Vec<&str> = expanded.iter().map(|e| e.relative_path.as_str()).collect();
        assert_eq!(rels, vec!["MyFolder/top.txt", "MyFolder/sub/a.png", "solo.bin"]);
        assert!(expanded.iter().all(|e| !e.is_dir));
        assert_eq!(expanded[0].size_bytes, 5);
        assert_eq!(expanded[1].size_bytes, 7);
        assert_eq!(expanded[2].size_bytes, 3);

        let empty_dir = base.join("EmptyFolder");
        std::fs::create_dir_all(&empty_dir).unwrap();
        let expanded_empty =
            expand_local_drop_paths_sync(&[empty_dir.to_string_lossy().into_owned()])
                .expect("expand empty folder");
        assert_eq!(expanded_empty.len(), 1);
        assert!(expanded_empty[0].is_dir);
        assert_eq!(expanded_empty[0].relative_path, "EmptyFolder");

        let mut used = HashSet::new();
        let p1 = allocate_non_clobbering_dest(&base, "solo.bin", &mut used);
        assert_eq!(p1.file_name().unwrap().to_str(), Some("solo (1).bin"));

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn sanitize_clipboard_filename_and_cache_segment_block_traversal_and_reserved() {
        assert_eq!(sanitize_cache_segment("../../etc/passwd"), "etc_passwd");
        assert_eq!(sanitize_cache_segment("..."), "default");
        assert_eq!(sanitize_clipboard_filename("../../evil.png", 0), "evil.png");
        assert_eq!(sanitize_clipboard_filename("C:\\dir\\CON.txt", 3), "clipboard_file_3");
        assert_eq!(sanitize_clipboard_filename("..", 2), "clipboard_file_2");
    }

    #[test]
    fn macos_update_platform_slot_distinguishes_intel_x64_and_apple_silicon_arm64() {
        assert_eq!(macos_update_platform_slot_for_arch("x86_64"), "darwin-x64");
        assert_eq!(macos_update_platform_slot_for_arch("aarch64"), "darwin-arm64");
        assert_eq!(linux_update_platform_slot_for_arch("x86_64"), "linux-x64");
        assert_eq!(linux_update_platform_slot_for_arch("aarch64"), "linux-arm64");
    }

    #[test]
    fn hostname_extraction_and_lan_beacon_matching_cover_os_suffixes_and_mdns_slugs() {
        assert_eq!(
            extract_non_ip_hostname_and_port("192.168.1.42:17582"),
            None
        );
        assert_eq!(
            extract_non_ip_hostname_and_port("[fe80::1]:17582"),
            None
        );
        assert_eq!(
            extract_non_ip_hostname_and_port("localhost:17582"),
            None
        );
        assert_eq!(
            extract_non_ip_hostname_and_port("DESKTOP-ABCD:17582"),
            Some(("DESKTOP-ABCD".to_owned(), 17582))
        );
        assert_eq!(
            extract_non_ip_hostname_and_port("Office-Mac.local.:17583"),
            Some(("Office-Mac.local".to_owned(), 17583))
        );
        assert_eq!(strip_local_mdns_suffix("Office-Mac.local."), "Office-Mac");
        assert_eq!(strip_local_mdns_suffix("DESKTOP-ABCD"), "DESKTOP-ABCD");

        let peer = kuku_remote::DiscoveredPeer {
            addr: "192.168.1.88:17582".to_owned(),
            beacon: kuku_proto::LanDiscoveryBeacon {
                protocol_version: 1,
                host_id: "kcremote-aabbccddeeff".to_owned(),
                host_name: "Office Mac (macOS)".to_owned(),
                platform: "macos".to_owned(),
                krp_port: 17582,
                requires_pin: false,
                target_count: 2,
                running_count: 2,
                account_id_hint: None,
                candidate_addrs: Vec::new(),
            },
        };
        assert!(lan_peer_matches_hostname(&peer, "Office-Mac"));
        assert!(lan_peer_matches_hostname(&peer, "office mac"));
        assert!(lan_peer_matches_hostname(&peer, "Office-Mac.local"));
        assert!(lan_peer_matches_hostname(&peer, "kcremote-aabbccddeeff"));
        assert!(!lan_peer_matches_hostname(&peer, "Other-PC"));
    }

    #[test]
    fn preferred_self_hosted_relay_auto_selects_configured_node_and_respects_official_override() {
        let meta_only = SelfHostedRelayNode {
            id: "sh-meta".into(),
            name: "Synced Metadata Only".into(),
            ws_url: "wss://meta.example.com:17690".into(),
            access_token: None,
            server_pubkey_hex: None,
            connection_mode: Some("auto".into()),
            link_mode: None,
            updated_at_ms: 100,
        };
        let active_keyed = SelfHostedRelayNode {
            id: "sh-keyed".into(),
            name: "Keyed Edge".into(),
            ws_url: "wss://edge.example.com:17690".into(),
            access_token: Some("edge_secret_2026".into()),
            server_pubkey_hex: None,
            connection_mode: Some("relay_only".into()),
            link_mode: None,
            updated_at_ms: 200,
        };
        let standby = SelfHostedRelayNode {
            id: "private-cloud".into(),
            name: "Private Cloud".into(),
            ws_url: "ws://10.0.0.2:17690".into(),
            access_token: Some("standby_secret_99".into()),
            server_pubkey_hex: None,
            connection_mode: None,
            link_mode: None,
            updated_at_ms: 0,
        };
        let list = vec![meta_only.clone(), active_keyed.clone()];

        // 1. Default auto-pick prefers the first saved node with a non-empty access_token.
        let picked =
            resolve_preferred_self_hosted_relay_from_parts(&list, Some(standby.clone()), None, None);
        assert_eq!(picked.as_ref().map(|n| n.id.as_str()), Some("sh-keyed"));

        // 2. Saved UI preference `__official__` disables auto-pick so user stays on Official Relay.
        let pref_official = resolve_preferred_self_hosted_relay_from_parts(
            &list,
            Some(standby.clone()),
            Some(OFFICIAL_RELAY_OVERRIDE_ID),
            None,
        );
        assert!(pref_official.is_none());

        // 3. Explicit per-connect `self_hosted_relay_id` overrides saved `__official__` preference.
        let explicit_override = resolve_preferred_self_hosted_relay_from_parts(
            &list,
            Some(standby.clone()),
            Some(OFFICIAL_RELAY_OVERRIDE_ID),
            Some("sh-keyed"),
        );
        assert_eq!(
            explicit_override.as_ref().map(|n| n.id.as_str()),
            Some("sh-keyed")
        );

        // 4. Explicit `__official__` overrides a saved self-hosted preference.
        let explicit_official = resolve_preferred_self_hosted_relay_from_parts(
            &list,
            Some(standby.clone()),
            Some("sh-keyed"),
            Some(OFFICIAL_RELAY_OVERRIDE_ID),
        );
        assert!(explicit_official.is_none());

        // 5. Empty saved list falls back to Private Cloud standby config.
        let fallback_standby =
            resolve_preferred_self_hosted_relay_from_parts(&[], Some(standby), None, None);
        assert_eq!(
            fallback_standby.as_ref().map(|n| n.id.as_str()),
            Some("private-cloud")
        );
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn sync_remote_host_identities_tick_skips_uninitialized_rev0_and_emits_on_respawn_with_same_rev() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-nodes-watch-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        let mut cursor = crate::cloud_commands::CloudNodesWatchCursor::default();
        let mut client_name_revs = HashMap::new();

        let make_reg = |dev: &str| kuku_proto::MeshDeviceRegistration {
            device_id: dev.to_owned(),
            display_name: "Test Mac".to_owned(),
            os_platform: "macos".to_owned(),
            node_kind: kuku_proto::RemoteNodeKind::MacOsDesktop,
            apk_flavor: None,
            public_key_hex: "11".repeat(32),
            krp_port: 0,
            lan_addrs: Vec::new(),
            wan_addrs: Vec::new(),
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: Vec::new(),
            ext: kuku_proto::KrpExtBag::new(),
        };
        let make_node = |dev: &str, name: &str| MeshNodeSummary {
            device_id: dev.to_owned(),
            user_id: "user-1".to_owned(),
            display_name: name.to_owned(),
            os_platform: "windows".to_owned(),
            node_kind: kuku_proto::RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: None,
            online: true,
            krp_port: 17560,
            lan_addrs: Vec::new(),
            wan_addrs: Vec::new(),
            wol_enabled: false,
            wol_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            requires_pin: false,
            targets: Vec::new(),
            last_seen_ms: 1,
            ext: kuku_proto::KrpExtBag::new(),
        };

        // 1. Newly spawned handle at cur_rev == 0 must NOT emit [] and has no live snapshot yet.
        let h1 = kuku_remote::spawn_cloud_mesh_agent(
            "http://127.0.0.1:0".into(),
            "tok-1".into(),
            make_reg("dev-self"),
            kuku_proto::EntitlementPolicy::default(),
            None,
        );
        state.replace_cloud_handle(Some(h1));
        assert!(live_cloud_mesh_nodes_snapshot(&state).is_none());
        let (nodes_0, _) =
            crate::cloud_commands::sync_remote_host_identities_tick(&state, &mut cursor, &mut client_name_revs);
        assert!(nodes_0.is_none());

        // 2. First DirectorySnapshot (rev = 1) emits nodes and satisfies live snapshot fallback.
        if let Ok(ch) = state.cloud.handle.lock()
            && let Some(ref handle) = *ch
        {
            if let Ok(mut g) = handle.nodes.write() {
                *g = vec![make_node("pc-1", "Office PC")];
            }
            handle
                .nodes_rev
                .store(1, std::sync::atomic::Ordering::SeqCst);
        }
        assert_eq!(
            live_cloud_mesh_nodes_snapshot(&state).map(|v| v.len()),
            Some(1)
        );
        let (nodes_1, _) =
            crate::cloud_commands::sync_remote_host_identities_tick(&state, &mut cursor, &mut client_name_revs);
        assert_eq!(nodes_1.as_ref().map(|v| v.len()), Some(1));

        // 3. Unchanged rev = 1 on same handle does not re-emit.
        let (nodes_same, _) =
            crate::cloud_commands::sync_remote_host_identities_tick(&state, &mut cursor, &mut client_name_revs);
        assert!(nodes_same.is_none());

        // 4. Respawned handle starts at rev = 0 -> must NOT emit [].
        let h2 = kuku_remote::spawn_cloud_mesh_agent(
            "http://127.0.0.1:0".into(),
            "tok-1".into(),
            make_reg("dev-self"),
            kuku_proto::EntitlementPolicy::default(),
            None,
        );
        state.replace_cloud_handle(Some(h2));
        let (nodes_h2_rev0, _) =
            crate::cloud_commands::sync_remote_host_identities_tick(&state, &mut cursor, &mut client_name_revs);
        assert!(nodes_h2_rev0.is_none());

        // 5. Respawned handle reaching rev = 1 MUST emit even though previous handle was also rev = 1.
        if let Ok(ch) = state.cloud.handle.lock()
            && let Some(ref handle) = *ch
        {
            if let Ok(mut g) = handle.nodes.write() {
                *g = vec![make_node("pc-1", "Office PC"), make_node("pc-2", "Home PC")];
            }
            handle
                .nodes_rev
                .store(1, std::sync::atomic::Ordering::SeqCst);
        }
        let (nodes_h2_rev1, _) =
            crate::cloud_commands::sync_remote_host_identities_tick(&state, &mut cursor, &mut client_name_revs);
        assert_eq!(nodes_h2_rev1.as_ref().map(|v| v.len()), Some(2));

        // 6. Respawned handle already at rev = 1 before tick also emits.
        let h3 = kuku_remote::spawn_cloud_mesh_agent(
            "http://127.0.0.1:0".into(),
            "tok-1".into(),
            make_reg("dev-self"),
            kuku_proto::EntitlementPolicy::default(),
            None,
        );
        if let Ok(mut g) = h3.nodes.write() {
            *g = vec![make_node("pc-3", "Lab PC")];
        }
        h3.nodes_rev.store(1, std::sync::atomic::Ordering::SeqCst);
        state.replace_cloud_handle(Some(h3));
        let (nodes_h3_rev1, _) =
            crate::cloud_commands::sync_remote_host_identities_tick(&state, &mut cursor, &mut client_name_revs);
        assert_eq!(nodes_h3_rev1.as_ref().map(|v| v.len()), Some(1));

        state.replace_cloud_handle(None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn direct_p2p_media_blackhole_cooldown_is_180s_and_clears_on_nic_change() {
        assert_eq!(
            DIRECT_P2P_MEDIA_BLACKHOLE_COOLDOWN,
            std::time::Duration::from_secs(180)
        );
        let hid = "host-blackhole-unit-test";
        clear_direct_p2p_media_blackholed(hid);
        assert!(!is_direct_p2p_media_blackholed(hid));

        mark_direct_p2p_media_blackholed(hid);
        assert!(is_direct_p2p_media_blackholed(hid));
        assert!(should_skip_silent_upgrade_for_blackhole(hid, false));

        // NIC change clears the host's blackhole entry before checking whether to skip upgrade.
        assert!(!should_skip_silent_upgrade_for_blackhole(hid, true));
        assert!(!is_direct_p2p_media_blackholed(hid));
    }

    #[test]
    fn lan_direct_p2p_blackhole_uses_20s_cooldown_and_clears_on_manual_reconnect() {
        assert_eq!(
            DIRECT_P2P_LAN_MEDIA_BLACKHOLE_COOLDOWN,
            std::time::Duration::from_secs(20)
        );
        let mut blackholes = std::collections::HashMap::new();
        let mut strikes = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        let lan_hid = "host-lan-blackhole-unit-test";
        let wan_hid = "host-wan-blackhole-unit-test";

        mark_direct_p2p_media_blackholed_for_locality_in(&mut blackholes, lan_hid, true, t0);
        let lan_entry = blackholes.get(lan_hid).copied().expect("lan entry must exist");
        assert!(lan_entry.is_lan);
        assert_eq!(
            lan_entry.until.duration_since(lan_entry.marked_at),
            std::time::Duration::from_secs(20)
        );

        mark_direct_p2p_media_blackholed_for_locality_in(&mut blackholes, wan_hid, false, t0);
        let wan_entry = blackholes.get(wan_hid).copied().expect("wan entry must exist");
        assert!(!wan_entry.is_lan);
        assert_eq!(
            wan_entry.until.duration_since(wan_entry.marked_at),
            std::time::Duration::from_secs(180)
        );

        // Manual reconnect helper clears LAN blackhole immediately, even at +1s.
        assert!(clear_lan_direct_p2p_media_blackholed_in(
            &mut blackholes,
            &mut strikes,
            lan_hid,
            t0 + std::time::Duration::from_secs(1),
        ));
        assert!(!blackholes.contains_key(lan_hid));

        // Normal manual reconnect does NOT clear WAN (non-LAN) 180s blackhole.
        assert!(!clear_lan_direct_p2p_media_blackholed_in(
            &mut blackholes,
            &mut strikes,
            wan_hid,
            t0 + std::time::Duration::from_secs(1),
        ));
        assert!(blackholes.contains_key(wan_hid));
    }

    #[test]
    fn silent_upgrade_blackhole_requires_two_strikes_60s_ttl_and_15s_force_clear() {
        let mut strikes = std::collections::HashMap::new();
        let mut blackholes = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        let hid = "host-silent-strike-test";

        // 1st strike within window does NOT blackhole yet.
        assert!(!record_silent_upgrade_initial_frame_timeout_in(
            &mut strikes,
            &mut blackholes,
            hid,
            t0
        ));
        assert!(!blackholes.contains_key(hid));

        // 2nd consecutive strike within 120s blackholes for 60s.
        let t1 = t0 + std::time::Duration::from_secs(20);
        assert!(record_silent_upgrade_initial_frame_timeout_in(
            &mut strikes,
            &mut blackholes,
            hid,
            t1
        ));
        let entry = blackholes.get(hid).copied().expect("must be blackholed");
        assert!(entry.silent_upgrade_only);
        assert_eq!(
            entry.until.duration_since(entry.marked_at),
            std::time::Duration::from_secs(60)
        );

        // force_resume_probe must NOT clear entries younger than 15s, and MUST clear at >= 15s.
        assert!(!clear_direct_p2p_blackhole_if_older_than_in(
            &mut blackholes,
            &mut strikes,
            hid,
            SILENT_UPGRADE_BLACKHOLE_FORCE_CLEAR_MIN_AGE,
            t1 + std::time::Duration::from_secs(14),
        ));
        assert!(blackholes.contains_key(hid));
        assert!(clear_direct_p2p_blackhole_if_older_than_in(
            &mut blackholes,
            &mut strikes,
            hid,
            SILENT_UPGRADE_BLACKHOLE_FORCE_CLEAR_MIN_AGE,
            t1 + std::time::Duration::from_secs(15),
        ));
        assert!(!blackholes.contains_key(hid));

        // (a) A live active-stream 180s blackhole (`silent_upgrade_only: false`) must NOT be
        //     shortened to 60s by silent-upgrade frame timeouts.
        let live_hid = "host-live-blackhole-test";
        let live_until = t0 + DIRECT_P2P_MEDIA_BLACKHOLE_COOLDOWN;
        blackholes.insert(
            live_hid.to_owned(),
            DirectP2pBlackholeEntry {
                marked_at: t0,
                until: live_until,
                silent_upgrade_only: false,
                is_lan: false,
            },
        );
        assert!(!record_silent_upgrade_initial_frame_timeout_in(
            &mut strikes,
            &mut blackholes,
            live_hid,
            t0 + std::time::Duration::from_secs(5),
        ));
        assert!(record_silent_upgrade_initial_frame_timeout_in(
            &mut strikes,
            &mut blackholes,
            live_hid,
            t0 + std::time::Duration::from_secs(10),
        ));
        let preserved = blackholes.get(live_hid).copied().expect("live blackhole must remain");
        assert!(!preserved.silent_upgrade_only);
        assert_eq!(preserved.until, live_until);

        // (b) force_resume_probe 15s clear must NOT clear a live active-stream blackhole.
        assert!(!clear_direct_p2p_blackhole_if_older_than_in(
            &mut blackholes,
            &mut strikes,
            live_hid,
            SILENT_UPGRADE_BLACKHOLE_FORCE_CLEAR_MIN_AGE,
            t0 + std::time::Duration::from_secs(30),
        ));
        assert!(blackholes.contains_key(live_hid));

        // Strikes older than 120s reset back to 1 instead of triggering blackhole.
        assert!(!record_silent_upgrade_initial_frame_timeout_in(
            &mut strikes,
            &mut blackholes,
            hid,
            t0
        ));
        assert!(!record_silent_upgrade_initial_frame_timeout_in(
            &mut strikes,
            &mut blackholes,
            hid,
            t0 + SILENT_UPGRADE_BLACKHOLE_STRIKE_WINDOW
        ));
        assert!(!blackholes.contains_key(hid));
        assert_eq!(
            silent_upgrade_initial_frame_timeout(true),
            std::time::Duration::from_millis(1200)
        );
        assert_eq!(
            silent_upgrade_initial_frame_timeout(false),
            std::time::Duration::from_millis(2200)
        );
    }

    #[test]
    fn force_resume_probe_rate_limit_and_recent_direct_grace() {
        let mut last_map = std::collections::HashMap::new();
        let t0 = std::time::Instant::now();
        let hid = "host-force-resume-test";

        assert!(try_consume_force_resume_probe_slot_in(&mut last_map, hid, t0));
        assert!(!try_consume_force_resume_probe_slot_in(
            &mut last_map,
            hid,
            t0 + std::time::Duration::from_secs(4)
        ));
        assert!(try_consume_force_resume_probe_slot_in(
            &mut last_map,
            hid,
            t0 + std::time::Duration::from_secs(5)
        ));

        let dir = std::env::temp_dir().join(format!(
            "kuku-recent-direct-grace-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        let before = std::time::Instant::now();
        record_initial_relay_fallback_backoff(&state, hid, true);
        let st = state
            .silent_upgrade_backoff
            .lock()
            .unwrap()
            .get(hid)
            .cloned()
            .expect("grace entry must be inserted");
        assert_eq!(st.failures, 0);
        let grace = st.next_allowed_at.saturating_duration_since(before);
        assert!(
            grace >= std::time::Duration::from_millis(1_000)
                && grace <= std::time::Duration::from_millis(1_700),
            "expected ~1.5s recent-direct grace, got {grace:?}"
        );

        let before_cold = std::time::Instant::now();
        record_initial_relay_fallback_backoff(&state, hid, false);
        let st_cold = state
            .silent_upgrade_backoff
            .lock()
            .unwrap()
            .get(hid)
            .cloned()
            .expect("cold initial fallback entry must be inserted");
        assert_eq!(st_cold.failures, 0);
        let cold_grace = st_cold.next_allowed_at.saturating_duration_since(before_cold);
        assert!(
            cold_grace >= std::time::Duration::from_millis(1_700)
                && cold_grace <= std::time::Duration::from_millis(2_400),
            "expected ~2.2s initial fallback grace so t=3s App probe runs on schedule, got {cold_grace:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn silent_upgrade_bookmark_fallback_filters_stale_wan_udp_endpoints() {
        let bm = kuku_remote::vault::SavedHostBookmark {
            host_id: "host-bm".to_owned(),
            endpoints: vec![
                kuku_remote::vault::SavedHostEndpoint {
                    addr: "192.168.1.20:17582".to_owned(),
                    scope: kuku_remote::vault::SavedHostEndpointScope::LocalLan,
                    last_ok_ms: 1,
                },
                kuku_remote::vault::SavedHostEndpoint {
                    addr: "udp://203.0.113.55:49152".to_owned(),
                    scope: kuku_remote::vault::SavedHostEndpointScope::Custom,
                    last_ok_ms: 2,
                },
                kuku_remote::vault::SavedHostEndpoint {
                    addr: "[2001:db8::10]:17582".to_owned(),
                    scope: kuku_remote::vault::SavedHostEndpointScope::Custom,
                    last_ok_ms: 3,
                },
            ],
            ..Default::default()
        };
        let (lan, wan) = collect_silent_upgrade_bookmark_addrs(&bm);
        assert_eq!(lan, vec!["192.168.1.20:17582".to_owned()]);
        assert_eq!(wan, vec!["[2001:db8::10]:17582".to_owned()]);
    }

    #[test]
    fn connect_lock_resolves_host_id_from_bookmark_and_authorized_lease_for_udp_addr() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-connect-lock-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let state = RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        // 1. Unknown address falls back to clean_addr as lock key.
        let (hid_missing, key_missing) =
            resolve_connect_lock_key_for_addr(&state, "udp://125.71.10.20:60364");
        assert_eq!(hid_missing, None);
        assert_eq!(key_missing, "udp://125.71.10.20:60364");

        // 2. Authorized session lease with `direct_addr` resolves `host_id` for both `udp://` and bare addrs.
        let now_ms = kuku_remote::now_epoch_ms();
        if let Ok(mut map) = state.authorized_leases.write() {
            map.insert(
                "host-lease-1".to_owned(),
                kuku_remote_backend::AuthorizedSessionLease {
                    host_id: "host-lease-1".to_owned(),
                    host_name: "Lease Host".to_owned(),
                    host_platform: "windows".to_owned(),
                    direct_addr: Some("udp://125.71.10.20:60364".to_owned()),
                    mesh_node: None,
                    peer_code: None,
                    host_identity_pubkey_hex: None,
                    sealed_session_pin: None,
                    expires_at_ms: now_ms + 60_000,
                },
            );
        }
        let (hid_udp, key_udp) =
            resolve_connect_lock_key_for_addr(&state, "udp://125.71.10.20:60364");
        assert_eq!(hid_udp.as_deref(), Some("host-lease-1"));
        assert_eq!(key_udp, "host-lease-1");
        assert!(Arc::ptr_eq(
            &state.connect_lock_for(&key_udp),
            &state.connect_lock_for("host-lease-1")
        ));

        let (hid_bare, key_bare) = resolve_connect_lock_key_for_addr(&state, "125.71.10.20:60364");
        assert_eq!(hid_bare.as_deref(), Some("host-lease-1"));
        assert_eq!(key_bare, "host-lease-1");

        // 3. Bookmark entry also resolves `host_id` when connecting by `udp://` or bare addr.
        if let Ok(mut bms) = state.bookmarks.write() {
            bms.push(SavedHostBookmark {
                host_id: "host-bm-2".to_owned(),
                host_name: "Bookmark Host".to_owned(),
                addr: "192.168.1.99:17560".to_owned(),
                security_pin: None,
                host_identity_pubkey_hex: None,
                ..Default::default()
            });
        }
        let (hid_bm, key_bm) =
            resolve_connect_lock_key_for_addr(&state, "udp://192.168.1.99:17560");
        assert_eq!(hid_bm.as_deref(), Some("host-bm-2"));
        assert_eq!(key_bm, "host-bm-2");
        assert!(Arc::ptr_eq(
            &state.connect_lock_for(&key_bm),
            &state.connect_lock_for("host-bm-2")
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_remote_clipboard_result_deserializes_with_and_without_saved_dir() {
        let legacy: SyncRemoteClipboardResult = serde_json::from_str(
            r#"{"staged_paths":["/tmp/a.png"],"total_bytes":128,"seq":9}"#,
        )
        .expect("legacy payload without saved_dir must deserialize");
        assert_eq!(legacy.staged_paths, vec!["/tmp/a.png"]);
        assert_eq!(legacy.total_bytes, 128);
        assert_eq!(legacy.seq, 9);
        assert_eq!(legacy.saved_dir, None);

        let mobile: SyncRemoteClipboardResult = serde_json::from_str(
            r#"{"staged_paths":["Download/KuKuRemote/a.png"],"total_bytes":128,"seq":42,"saved_dir":"Download/KuKuRemote"}"#,
        )
        .expect("mobile payload with saved_dir must deserialize");
        assert_eq!(mobile.saved_dir.as_deref(), Some("Download/KuKuRemote"));
    }

    #[test]
    fn normalized_relative_path_preserves_nested_subdirectories() {
        let root = Path::new("/tmp/kuku-session");
        let nested = root.join("docs").join("2026").join("report.pdf");
        assert_eq!(
            normalized_relative_path(root, &nested, "report.pdf"),
            "docs/2026/report.pdf"
        );
        let outside = Path::new("/other/place/fallback.txt");
        assert_eq!(
            normalized_relative_path(root, outside, "fallback.txt"),
            "fallback.txt"
        );
    }

    #[test]
    fn custom_power_webhook_validator_enforces_scheme_method_headers_and_body() {
        assert!(validate_custom_power_webhook_input("file:///etc/passwd", "POST", &[], None).is_err());
        assert!(validate_custom_power_webhook_input("javascript:alert(1)", "GET", &[], None).is_err());
        assert!(validate_custom_power_webhook_input("http://192.168.1.50:8123/api/services/switch/turn_on", "DELETE", &[], None).is_err());

        let too_many: Vec<CustomPowerWebhookHeader> = (0..17)
            .map(|i| CustomPowerWebhookHeader {
                key: format!("X-K-{i}"),
                value: "1".to_owned(),
            })
            .collect();
        assert!(validate_custom_power_webhook_input("https://example.com/hook", "POST", &too_many, None).is_err());

        let crlf = vec![CustomPowerWebhookHeader {
            key: "Authorization".to_owned(),
            value: "Bearer abc\r\nEvil: 1".to_owned(),
        }];
        assert!(validate_custom_power_webhook_input("https://example.com/hook", "POST", &crlf, None).is_err());

        let big_body = "x".repeat(64 * 1024 + 1);
        assert!(validate_custom_power_webhook_input("https://example.com/hook", "POST", &[], Some(&big_body)).is_err());

        let ok = validate_custom_power_webhook_input(
            "http://192.168.1.50:8123/api/webhook/pc_on",
            "post",
            &[CustomPowerWebhookHeader {
                key: "Authorization".to_owned(),
                value: "Bearer tok123".to_owned(),
            }],
            Some("{\"on\":true}"),
        )
        .expect("valid local LAN webhook must pass");
        assert_eq!(ok.1, reqwest::Method::POST);
        assert_eq!(ok.3.as_deref(), Some("{\"on\":true}"));

        let get_ok = validate_custom_power_webhook_input(
            "https://iot.example.com/wake",
            "GET",
            &[],
            Some("ignored-on-get"),
        )
        .expect("GET request ignores body cleanly");
        assert!(get_ok.3.is_none());
    }

    #[test]
    fn host_device_id_detection_accepts_kcremote_ids_and_rejects_addrs() {
        assert!(is_host_device_id("kcremote-95f91a7fde92"));
        assert!(is_host_device_id("  KCREMOTE-95F91A7FDE92_01  "));
        assert!(!is_host_device_id("kcremote-"));
        assert!(!is_host_device_id("kcremote-95f91a7fde92:17582"));
        assert!(!is_host_device_id("kcremote-95f91a7fde92.local"));
        assert!(!is_host_device_id("kcremote-95f9 1a7fde92"));
        assert!(!is_host_device_id("384 920 174"));
    }

    #[cfg(desktop)]
    #[test]
    fn suppressed_clipboard_echo_blocks_origin_host_text_while_allowing_other_hosts() {
        let digest = clipboard_text_digest("hello\r\nworld");
        assert!(digest.is_some());
        let suppressed = SuppressedClipboardEcho {
            seq: 101,
            paths: HashSet::new(),
            image_sha256: None,
            text_sha256: digest,
            source_host_id: Some("host-a".to_owned()),
        };

        let same_seq_bundle = crate::desktop_host::LocalClipboardBundle {
            kind: "text".to_owned(),
            text: "hello\nworld".to_owned(),
            files: Vec::new(),
            seq: 101,
            updated_at_ms: 0,
            age_ms: None,
            image_png_base64: None,
            image_sha256: None,
        };
        assert!(is_suppressed_clipboard_echo_against(
            &suppressed,
            &same_seq_bundle,
            Some("host-a"),
        ));
        assert!(!is_suppressed_clipboard_echo_against(
            &suppressed,
            &same_seq_bundle,
            Some("host-b"),
        ));

        let zero_seq_same_text = crate::desktop_host::LocalClipboardBundle {
            seq: 0,
            ..same_seq_bundle.clone()
        };
        assert!(is_suppressed_clipboard_echo_against(
            &suppressed,
            &zero_seq_same_text,
            Some("host-a"),
        ));
        assert!(!is_suppressed_clipboard_echo_against(
            &suppressed,
            &zero_seq_same_text,
            Some("host-b"),
        ));

        let different_text = crate::desktop_host::LocalClipboardBundle {
            kind: "text".to_owned(),
            text: "new-local-copy".to_owned(),
            files: Vec::new(),
            seq: 102,
            updated_at_ms: 0,
            age_ms: None,
            image_png_base64: None,
            image_sha256: None,
        };
        assert!(!is_suppressed_clipboard_echo_against(
            &suppressed,
            &different_text,
            Some("host-a"),
        ));

        // Exercise write guard & remote write seq tracking across all desktop test targets.
        assert!(!is_remote_clipboard_write_in_flight());
        {
            let _guard = RemoteClipboardWriteGuard::enter();
            assert!(is_remote_clipboard_write_in_flight());
            record_last_remote_clipboard_write_seq(777);
        }
        assert!(!is_remote_clipboard_write_in_flight());
        assert!(is_last_remote_clipboard_write_seq(777));
        assert!(!is_last_remote_clipboard_write_seq(778));
    }

    #[test]
    fn suppressed_clipboard_image_dedups_identical_sha_across_seq_bumps() {
        let suppressed = SuppressedClipboardEcho {
            seq: 50,
            paths: HashSet::new(),
            image_sha256: Some("sha-same".to_owned()),
            #[cfg(desktop)]
            text_sha256: None,
            source_host_id: Some("host-a".to_owned()),
        };
        // Fast path: same seq + same sha.
        assert!(should_suppress_duplicate_clipboard_image_write(
            &suppressed, 50, "sha-same", None
        ));
        // Sequence bumped by another clipboard listener (e.g. RustDesk) with identical PNG bytes.
        assert!(!should_suppress_duplicate_clipboard_image_write(
            &suppressed, 51, "sha-same", None
        ));
        assert!(should_suppress_duplicate_clipboard_image_write(
            &suppressed,
            51,
            "sha-same",
            Some("sha-same")
        ));
        // Different image bytes must NOT be suppressed.
        assert!(!should_suppress_duplicate_clipboard_image_write(
            &suppressed,
            51,
            "sha-new",
            Some("sha-new")
        ));

        let bumped_same_img = crate::desktop_host::LocalClipboardBundle {
            kind: "image".to_owned(),
            text: String::new(),
            files: Vec::new(),
            seq: 51,
            updated_at_ms: 0,
            age_ms: None,
            image_png_base64: None,
            image_sha256: Some("sha-same".to_owned()),
        };
        // Bumped OS seq must NOT permanently block a legitimate outbound re-copy (A -> B -> A).
        assert!(!is_suppressed_clipboard_echo_against(
            &suppressed,
            &bumped_same_img,
            Some("host-a"),
        ));
        // Untracked seq (0) with identical sha256 IS suppressed against origin host only.
        let zero_seq_same_img = crate::desktop_host::LocalClipboardBundle {
            seq: 0,
            ..bumped_same_img.clone()
        };
        assert!(is_suppressed_clipboard_echo_against(
            &suppressed,
            &zero_seq_same_img,
            Some("host-a"),
        ));
        assert!(!is_suppressed_clipboard_echo_against(
            &suppressed,
            &zero_seq_same_img,
            Some("host-b"),
        ));
        let bumped_diff_img = crate::desktop_host::LocalClipboardBundle {
            image_sha256: Some("sha-new".to_owned()),
            ..bumped_same_img
        };
        assert!(!is_suppressed_clipboard_echo_against(
            &suppressed,
            &bumped_diff_img,
            Some("host-a"),
        ));
    }
}

#[tauri::command]
pub fn get_plugin_host_snapshot(
    state: State<'_, RemoteAppState>,
) -> kuku_remote_backend::plugin_host::PluginHostSnapshotView {
    kuku_remote_backend::plugin_host::get_plugin_host_snapshot(&state.data_dir)
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn set_plugin_host_state(
    state: State<'_, RemoteAppState>,
    plugin_id: String,
    installed: bool,
    enabled: bool,
    version: String,
    source: Option<String>,
    purge_config: Option<bool>,
) -> Result<kuku_remote_backend::plugin_host::PluginHostStateDoc, String> {
    kuku_remote_backend::plugin_host::set_plugin_state(
        &state.data_dir,
        &plugin_id,
        installed,
        enabled,
        &version,
        source.as_deref().unwrap_or("bundled"),
        purge_config.unwrap_or(false),
    )
}

#[tauri::command]
pub fn get_plugin_isolated_config(
    state: State<'_, RemoteAppState>,
    plugin_id: String,
) -> Result<kuku_remote_backend::plugin_host::PluginIsolatedConfigBundle, String> {
    kuku_remote_backend::plugin_host::get_plugin_isolated_config(&state.data_dir, &plugin_id)
}

#[tauri::command]
pub fn save_plugin_isolated_config(
    state: State<'_, RemoteAppState>,
    plugin_id: String,
    plain: serde_json::Map<String, serde_json::Value>,
    secrets: std::collections::BTreeMap<String, String>,
) -> Result<(), String> {
    kuku_remote_backend::plugin_host::save_plugin_isolated_config(
        &state.data_dir,
        &plugin_id,
        plain,
        secrets,
    )
}

#[tauri::command]
pub fn record_plugin_runtime_fault(
    state: State<'_, RemoteAppState>,
    plugin_id: String,
    message: String,
) -> Result<kuku_remote_backend::plugin_host::PluginRuntimeEntry, String> {
    kuku_remote_backend::plugin_host::record_plugin_fault(&state.data_dir, &plugin_id, &message)
}

#[tauri::command]
pub fn clear_plugin_runtime_quarantine(
    state: State<'_, RemoteAppState>,
    plugin_id: String,
) -> Result<kuku_remote_backend::plugin_host::PluginHostStateDoc, String> {
    kuku_remote_backend::plugin_host::clear_plugin_quarantine(&state.data_dir, &plugin_id)
}

#[cfg(not(feature = "store-channel"))]
#[tauri::command]
pub fn install_plugin_kpk_base64(
    state: State<'_, RemoteAppState>,
    kpk_base64: String,
    authority_pubkey_hex: String,
    auto_enable: Option<bool>,
) -> Result<kuku_remote::plugin_pkg::KpkManifest, String> {
    if !kuku_remote_backend::plugin_host::is_dynamic_plugins_allowed() {
        return Err("dynamic plugin installation is disabled in this channel".to_owned());
    }
    let bytes = kuku_remote::base64_decode(kpk_base64.trim())
        .ok_or_else(|| "invalid base64 kpk payload".to_owned())?;
    kuku_remote_backend::plugin_host::install_verified_kpk_bytes(
        &state.data_dir,
        &bytes,
        authority_pubkey_hex.trim(),
        auto_enable.unwrap_or(false),
    )
}

#[tauri::command]
pub fn sync_plugin_revocations_json(
    state: State<'_, RemoteAppState>,
    crl_json: String,
    kill_switch_pubkey_hex: String,
) -> Result<Vec<String>, String> {
    let crl: kuku_remote::plugin_pkg::SignedPluginRevocationList =
        serde_json::from_str(&crl_json).map_err(|e| format!("invalid CRL payload: {e}"))?;
    kuku_remote_backend::plugin_host::apply_signed_revocation_list(
        &state.data_dir,
        &crl,
        kill_switch_pubkey_hex.trim(),
    )
}

#[tauri::command]
pub fn detect_legacy_disk_plugin_migrations(state: State<'_, RemoteAppState>) -> Vec<String> {
    kuku_remote_backend::plugin_host::detect_legacy_disk_migrations(&state.data_dir)
}

#[cfg(test)]
mod cross_window_stage_pointer_tests {
    use super::*;

    fn mk_cand(
        label: &str,
        host_id: &str,
        target_id: &str,
        monitor_key: &str,
        outer: (f64, f64, f64, f64),
        scale: f64,
        vp: Option<kuku_remote_backend::StageWindowViewportRect>,
    ) -> StagePointerWindowCandidate {
        StagePointerWindowCandidate {
            label: label.to_owned(),
            host_id: host_id.to_owned(),
            target_id: target_id.to_owned(),
            visible: true,
            minimized: false,
            fullscreen: true,
            monitor_key: monitor_key.to_owned(),
            outer_x: outer.0,
            outer_y: outer.1,
            outer_w: outer.2,
            outer_h: outer.3,
            inner_x: outer.0,
            inner_y: outer.1,
            inner_w: outer.2,
            inner_h: outer.3,
            scale_factor: scale,
            viewport_rect: vp,
        }
    }

    #[test]
    fn rejects_single_monitor_non_fullscreen_different_host_same_monitor_and_all() {
        let src = mk_cand(
            "main",
            "host-a",
            "display-0",
            "MON1@0,0:1920x1080",
            (0.0, 0.0, 1920.0, 1080.0),
            1.0,
            None,
        );
        let dst = mk_cand(
            "stage-2",
            "host-a",
            "display-1",
            "MON2@1920,0:2560x1440",
            (1920.0, 0.0, 2560.0, 1440.0),
            1.25,
            None,
        );

        // Single monitor rejected.
        assert!(
            resolve_cross_window_stage_pointer_target(
                1,
                "host-a",
                &src,
                std::slice::from_ref(&dst),
                2100.0,
                300.0,
            )
            .is_none()
        );

        // Non-fullscreen source rejected.
        let mut src_win = src.clone();
        src_win.fullscreen = false;
        assert!(
            resolve_cross_window_stage_pointer_target(
                2,
                "host-a",
                &src_win,
                std::slice::from_ref(&dst),
                2100.0,
                300.0,
            )
            .is_none()
        );

        // Non-fullscreen destination rejected.
        let mut dst_win = dst.clone();
        dst_win.fullscreen = false;
        assert!(
            resolve_cross_window_stage_pointer_target(
                2,
                "host-a",
                &src,
                &[dst_win],
                2100.0,
                300.0,
            )
            .is_none()
        );

        // Different host rejected.
        let mut dst_other_host = dst.clone();
        dst_other_host.host_id = "host-b".to_owned();
        assert!(
            resolve_cross_window_stage_pointer_target(
                2,
                "host-a",
                &src,
                &[dst_other_host],
                2100.0,
                300.0,
            )
            .is_none()
        );

        // Same local monitor rejected.
        let mut dst_same_mon = dst.clone();
        dst_same_mon.monitor_key = src.monitor_key.clone();
        assert!(
            resolve_cross_window_stage_pointer_target(
                2,
                "host-a",
                &src,
                &[dst_same_mon],
                2100.0,
                300.0,
            )
            .is_none()
        );

        // `all` and `desktop-all` rejected (source and destination).
        for multi_tid in ["all", "desktop-all", "DESKTOP-ALL"] {
            let mut src_all = src.clone();
            src_all.target_id = multi_tid.to_owned();
            assert!(
                resolve_cross_window_stage_pointer_target(
                    2,
                    "host-a",
                    &src_all,
                    std::slice::from_ref(&dst),
                    2100.0,
                    300.0,
                )
                .is_none()
            );
            let mut dst_all = dst.clone();
            dst_all.target_id = multi_tid.to_owned();
            assert!(
                resolve_cross_window_stage_pointer_target(2, "host-a", &src, &[dst_all], 2100.0, 300.0)
                    .is_none()
            );
        }

        // Same target_id rejected.
        let mut dst_same_tid = dst.clone();
        dst_same_tid.target_id = src.target_id.clone();
        assert!(
            resolve_cross_window_stage_pointer_target(
                2,
                "host-a",
                &src,
                &[dst_same_tid],
                2100.0,
                300.0,
            )
            .is_none()
        );
    }

    #[test]
    fn maps_mixed_dpi_letterboxed_and_rotated_viewport_coords() {
        let src = mk_cand(
            "main",
            "host-a",
            "display-0",
            "MON1@0,0:1920x1080",
            (0.0, 0.0, 1920.0, 1080.0),
            1.0,
            None,
        );
        // Monitor 2 is 2560x1440 at x=1920, scale 1.25 (logical 2048x1152),
        // with a letterboxed video rect at CSS (100, 50, 1000, 500).
        let vp = kuku_remote_backend::StageWindowViewportRect {
            left_css: 100.0,
            top_css: 50.0,
            width_css: 1000.0,
            height_css: 500.0,
            css_rot_deg: 0,
        };
        let dst = mk_cand(
            "stage-2",
            "host-a",
            "display-1",
            "MON2@1920,0:2560x1440",
            (1920.0, 0.0, 2560.0, 1440.0),
            1.25,
            Some(vp),
        );

        // CSS (600, 300) inside dst -> physical offset (750, 375) -> global (2670, 375).
        // Inside letterboxed rect (100..1100, 50..550), that is exact center (0.5, 0.5).
        let hit = resolve_cross_window_stage_pointer_target(
            2,
            "host-a",
            &src,
            std::slice::from_ref(&dst),
            2670.0,
            375.0,
        )
        .expect("should hit monitor 2");
        assert_eq!(hit.target_window_label, "stage-2");
        assert_eq!(hit.target_id, "display-1");
        assert_eq!(hit.dst_px, 32768);
        assert_eq!(hit.dst_py, 32768);

        // Outside letterbox on the left clamps to 0.
        let clamped_left = resolve_cross_window_stage_pointer_target(
            2,
            "host-a",
            &src,
            std::slice::from_ref(&dst),
            1920.0 + 20.0 * 1.25,
            50.0 * 1.25,
        )
        .expect("should clamp inside dst");
        assert_eq!(clamped_left.dst_px, 0);
        assert_eq!(clamped_left.dst_py, 0);

        // CSS rotate(90deg): visual (nx=0.75, ny=0.25) -> unrotated (u=ny=0.25, v=1-nx=0.25).
        let vp90 = kuku_remote_backend::StageWindowViewportRect {
            css_rot_deg: 90,
            ..vp
        };
        let (px90, py90) = map_global_physical_to_remote_u16(
            1920.0 + (100.0 + 750.0) * 1.25,
            (50.0 + 125.0) * 1.25,
            1920.0,
            0.0,
            2560.0,
            1440.0,
            1.25,
            Some(&vp90),
        );
        assert_eq!(px90, (0.25_f64 * 65535.0).round() as i32);
        assert_eq!(py90, (0.25_f64 * 65535.0).round() as i32);

        // CSS rotate(180deg): visual (0.25, 0.25) -> unrotated (0.75, 0.75).
        let vp180 = kuku_remote_backend::StageWindowViewportRect {
            css_rot_deg: 180,
            ..vp
        };
        let (px180, py180) = map_global_physical_to_remote_u16(
            1920.0 + (100.0 + 250.0) * 1.25,
            (50.0 + 125.0) * 1.25,
            1920.0,
            0.0,
            2560.0,
            1440.0,
            1.25,
            Some(&vp180),
        );
        assert_eq!(px180, (0.75_f64 * 65535.0).round() as i32);
        assert_eq!(py180, (0.75_f64 * 65535.0).round() as i32);

        // CSS rotate(270deg): visual (0.25, 0.75) -> unrotated (u=1-ny=0.25, v=nx=0.25).
        let vp270 = kuku_remote_backend::StageWindowViewportRect {
            css_rot_deg: 270,
            ..vp
        };
        let (px270, py270) = map_global_physical_to_remote_u16(
            1920.0 + (100.0 + 250.0) * 1.25,
            (50.0 + 375.0) * 1.25,
            1920.0,
            0.0,
            2560.0,
            1440.0,
            1.25,
            Some(&vp270),
        );
        assert_eq!(px270, (0.25_f64 * 65535.0).round() as i32);
        assert_eq!(py270, (0.25_f64 * 65535.0).round() as i32);
    }

    #[test]
    fn finalize_direct_dial_order_omits_stale_wan_when_lan_preprobe_passed() {
        let out = finalize_direct_dial_order(
            vec!["192.168.1.10:17582".to_owned()],
            vec![
                "192.168.1.10:17582".to_owned(),
                "192.168.1.11:17582".to_owned(),
            ],
            vec!["203.0.113.99:17582".to_owned()],
            true,
            true,
            false,
        );
        assert_eq!(
            out,
            vec![
                "192.168.1.10:17582".to_owned(),
                "192.168.1.11:17582".to_owned(),
            ]
        );

        // Even for manual connects, TCP-failed tier2_other entries are NOT blindly appended
        // once a candidate already passed the TCP pre-probe.
        let out_manual = finalize_direct_dial_order(
            vec!["192.168.1.10:17582".to_owned()],
            vec!["192.168.1.10:17582".to_owned()],
            vec!["203.0.113.99:17582".to_owned()],
            false,
            true,
            false,
        );
        assert_eq!(out_manual, vec!["192.168.1.10:17582".to_owned()]);
    }

    #[test]
    fn finalize_direct_dial_order_skips_stale_ipv6_and_caps_fallbacks() {
        // When TCP pre-probe succeeded on LAN, stale ISP IPv6 in tier2_other is excluded and
        // extra unprobed LAN fallbacks are capped at MAX_TIER1_LAN_FALLBACK_AFTER_PROBE (2).
        let out_probed = finalize_direct_dial_order(
            vec!["192.168.1.10:17582".to_owned()],
            vec![
                "192.168.1.10:17582".to_owned(),
                "192.168.1.11:17582".to_owned(),
                "192.168.1.12:17582".to_owned(),
                "192.168.1.13:17582".to_owned(),
            ],
            vec![
                "[2409:8a70::1]:17582".to_owned(),
                "[2409:8a70::2]:17582".to_owned(),
            ],
            false,
            true,
            false,
        );
        assert_eq!(
            out_probed,
            vec![
                "192.168.1.10:17582".to_owned(),
                "192.168.1.11:17582".to_owned(),
                "192.168.1.12:17582".to_owned(),
            ]
        );
        assert!(!out_probed.iter().any(|a| a.contains("2409:8a70")));

        // Even when all TCP pre-probes fail (`probed_ok` empty), stale tier2_other entries are
        // capped at MAX_TIER2_OTHER_FALLBACK (2) so 12 stale IPv6 entries cannot burn 72s.
        let stale_ipv6s: Vec<String> = (1..=12)
            .map(|i| format!("[2409:8a70::{i:x}]:17582"))
            .collect();
        let out_all_failed = finalize_direct_dial_order(
            Vec::new(),
            vec!["192.168.1.10:17582".to_owned()],
            stale_ipv6s,
            false,
            true,
            false,
        );
        assert_eq!(
            out_all_failed,
            vec![
                "192.168.1.10:17582".to_owned(),
                "[2409:8a70::1]:17582".to_owned(),
                "[2409:8a70::2]:17582".to_owned(),
            ]
        );
    }

    #[test]
    fn direct_dial_error_priority_and_preservation_work() {
        assert_eq!(direct_dial_error_priority("invalid_pin_or_token: bad pin"), 4);
        assert_eq!(direct_dial_error_priority("manual_approval_rejected"), 4);
        assert_eq!(direct_dial_error_priority("totp_required"), 4);
        assert_eq!(direct_dial_error_priority("protocol_version_mismatch"), 4);
        assert_eq!(direct_dial_error_priority(DIRECT_CONNECT_CANCELLED_ERR), 4);

        assert_eq!(
            direct_dial_error_priority("REMOTE_RPC_TIMED_OUT: remote host did not respond"),
            3
        );
        assert_eq!(
            direct_dial_error_priority("E2EE handshake init send error: broken pipe"),
            3
        );

        assert_eq!(
            direct_dial_error_priority("WebSocket upgrade failed: HTTP 502"),
            2
        );
        assert_eq!(
            direct_dial_error_priority("TLS handshake error: invalid certificate"),
            2
        );

        assert_eq!(
            direct_dial_error_priority("TCP connect timed out after 6s"),
            1
        );
        assert_eq!(direct_dial_error_priority("Connection refused (os error 61)"), 1);

        // Higher-progress error (REMOTE_RPC_TIMED_OUT) must NOT be clobbered by TCP timeout.
        let mut last_err: Option<String> = None;
        merge_direct_dial_error(
            &mut last_err,
            "REMOTE_RPC_TIMED_OUT: waiting for Welcome".to_owned(),
        );
        merge_direct_dial_error(&mut last_err, "TCP connect timed out".to_owned());
        assert_eq!(
            last_err.as_deref(),
            Some("REMOTE_RPC_TIMED_OUT: waiting for Welcome")
        );

        // Equal priority preserves the primary (first) candidate's error.
        let mut eq_err: Option<String> = None;
        merge_direct_dial_error(&mut eq_err, "primary TCP timeout".to_owned());
        merge_direct_dial_error(&mut eq_err, "fallback Connection refused".to_owned());
        assert_eq!(eq_err.as_deref(), Some("primary TCP timeout"));

        // Strictly higher priority upgrades last_err.
        merge_direct_dial_error(&mut eq_err, "WebSocket upgrade failed".to_owned());
        assert_eq!(eq_err.as_deref(), Some("WebSocket upgrade failed"));
        merge_direct_dial_error(&mut eq_err, "invalid_pin_or_token".to_owned());
        assert_eq!(eq_err.as_deref(), Some("invalid_pin_or_token"));
    }

    #[tokio::test]
    async fn pending_direct_connect_cancel_and_manual_supersede_abort_immediately() {
        let host_a = format!("test-cancel-host-a-{}", uuid::Uuid::new_v4());
        let host_b = format!("test-cancel-host-b-{}", uuid::Uuid::new_v4());

        let (guard_a1, mut rx_a1) = register_pending_direct_connect(
            &host_a,
            "192.168.77.10:17582",
            Some(&host_a),
            false,
        );
        let (_guard_b, rx_b) = register_pending_direct_connect(
            &host_b,
            "192.168.77.20:17582",
            Some(&host_b),
            false,
        );

        // Explicit manual connect on the same lock_key supersedes gen 1 immediately.
        let (_guard_a2, mut rx_a2) = register_pending_direct_connect(
            &host_a,
            "192.168.77.10:17582",
            Some(&host_a),
            true,
        );
        assert!(*rx_a1.borrow(), "prior pending connect must be signalled");
        assert!(!*rx_a2.borrow(), "new manual connect must remain active");
        assert!(!*rx_b.borrow(), "unrelated host must remain untouched");

        // Dropping superseded guard_a1 must NOT unregister guard_a2.
        drop(guard_a1);

        // Cancelling by normalized address (without port) wakes rx_a2 immediately.
        assert!(
            cancel_pending_direct_connect(None, Some("192.168.77.10".to_owned()))
                .await
                .unwrap()
        );
        tokio::time::timeout(
            std::time::Duration::from_millis(200),
            wait_direct_connect_cancelled(&mut rx_a2),
        )
        .await
        .expect("cancel_pending_direct_connect must wake waiter immediately");
        assert!(*rx_a2.borrow());
        assert!(!*rx_b.borrow(), "host_b must still be unaffected");

        // Cancelling host_b by host_id works too.
        assert!(
            cancel_pending_direct_connect(Some(host_b.clone()), None)
                .await
                .unwrap()
        );
        assert!(*rx_b.borrow());
        // Already signalled rx_a1 wait resolves immediately.
        wait_direct_connect_cancelled(&mut rx_a1).await;
    }

    #[test]
    fn unlock_identity_allows_weak_direct_cipher_when_e2ee_active_and_pinned() {
        let pinned = "a".repeat(64);
        for mode in [
            kuku_proto::DirectCipherMode::Full,
            kuku_proto::DirectCipherMode::Weak,
            kuku_proto::DirectCipherMode::None,
        ] {
            let got = resolve_unlock_identity(
                "host-lan-1",
                "host-lan-1",
                true,
                mode,
                Some(pinned.clone()),
                |k| {
                    assert_eq!(k, pinned);
                    Ok(())
                },
            );
            assert_eq!(got.as_deref(), Some(pinned.as_str()), "mode={mode:?}");
        }
    }

    #[test]
    fn unlock_identity_rejects_inactive_e2ee_mismatched_host_or_unverified_pubkey() {
        let pinned = "b".repeat(64);
        // !e2ee_active must still fail closed even if DirectCipherMode::Full.
        assert_eq!(
            resolve_unlock_identity(
                "host-1",
                "host-1",
                false,
                kuku_proto::DirectCipherMode::Full,
                Some(pinned.clone()),
                |_| Ok(()),
            ),
            None
        );
        // Mismatched host_id must fail closed.
        assert_eq!(
            resolve_unlock_identity(
                "host-1",
                "host-2",
                true,
                kuku_proto::DirectCipherMode::Weak,
                Some(pinned.clone()),
                |_| Ok(()),
            ),
            None
        );
        // Missing or whitespace-only pinned host key must fail closed.
        assert_eq!(
            resolve_unlock_identity(
                "host-1",
                "host-1",
                true,
                kuku_proto::DirectCipherMode::Weak,
                None,
                |_| Ok(()),
            ),
            None
        );
        assert_eq!(
            resolve_unlock_identity(
                "host-1",
                "host-1",
                true,
                kuku_proto::DirectCipherMode::Weak,
                Some("   ".to_owned()),
                |_| Ok(()),
            ),
            None
        );
        // Unverified / missing host_pubkey from verify_pinned_host_identity must fail closed.
        assert_eq!(
            resolve_unlock_identity(
                "host-1",
                "host-1",
                true,
                kuku_proto::DirectCipherMode::Weak,
                Some(pinned),
                |_| Err("HOST_IDENTITY_MISMATCH".into()),
            ),
            None
        );
    }

    #[test]
    fn should_skip_self_hosted_lan_fallback_respects_all_force_relay_sources() {
        use kuku_remote::p2p_config::ConnectionRouteMode;

        // Default auto + P2P-first allows LAN fallback.
        assert!(!should_skip_self_hosted_lan_fallback(
            None,
            ConnectionRouteMode::P2pFirst,
            false,
            None,
        ));
        assert!(!should_skip_self_hosted_lan_fallback(
            Some("auto"),
            ConnectionRouteMode::P2pFirst,
            false,
            Some(ConnectionRouteMode::P2pFirst),
        ));

        // 1. Self-hosted node configured as `relay_only` skips LAN fallback.
        assert!(should_skip_self_hosted_lan_fallback(
            Some("relay_only"),
            ConnectionRouteMode::P2pFirst,
            false,
            None,
        ));
        assert!(should_skip_self_hosted_lan_fallback(
            Some("  RELAY_ONLY "),
            ConnectionRouteMode::P2pFirst,
            false,
            None,
        ));

        // 2. Global `ConnectionRouteMode::ForceRelay` skips LAN fallback.
        assert!(should_skip_self_hosted_lan_fallback(
            Some("auto"),
            ConnectionRouteMode::ForceRelay,
            false,
            None,
        ));

        // 3. Active network profile `force_relay_only` skips LAN fallback.
        assert!(should_skip_self_hosted_lan_fallback(
            Some("auto"),
            ConnectionRouteMode::P2pFirst,
            true,
            None,
        ));

        // 4. Per-device `ForceRelay` override skips LAN fallback.
        assert!(should_skip_self_hosted_lan_fallback(
            Some("auto"),
            ConnectionRouteMode::P2pFirst,
            false,
            Some(ConnectionRouteMode::ForceRelay),
        ));
    }

    #[test]
    fn macos_reveal_args_uses_finder_for_dirs_and_never_launches_bundles() {
        use std::ffi::OsString;

        let regular_file = Path::new("/Users/alice/Downloads/report.pdf");
        assert_eq!(
            macos_reveal_args(regular_file, false),
            vec![OsString::from("-R"), OsString::from(regular_file)]
        );

        let regular_dir = Path::new("/Users/alice/Downloads/Project");
        assert_eq!(
            macos_reveal_args(regular_dir, true),
            vec![
                OsString::from("-a"),
                OsString::from("Finder"),
                OsString::from(regular_dir),
            ]
        );

        for bundle in [
            "/Users/alice/Downloads/Evil.app",
            "/Users/alice/Downloads/Evil.APP",
            "/Users/alice/Downloads/Installer.pkg",
            "/Users/alice/Downloads/Meta.mpkg",
            "/Users/alice/Downloads/Run.workflow",
            "/Users/alice/Downloads/Settings.prefPane",
            "/Users/alice/Downloads/Ext.plugin",
            "/Users/alice/Downloads/Res.bundle",
            "/Users/alice/Downloads/Core.framework",
            "/Users/alice/Downloads/Helper.xpc",
            "/Users/alice/Downloads/Driver.kext",
            "/Users/alice/Downloads/Auto.action",
            "/Users/alice/Downloads/Screen.saver",
        ] {
            let p = Path::new(bundle);
            assert_eq!(
                macos_reveal_args(p, true),
                vec![OsString::from("-R"), OsString::from(p)],
                "bundle path must always use -R even when open_folder=true: {bundle}"
            );
        }
    }

    #[test]
    fn format_windows_explorer_raw_arg_quotes_commas_normalizes_slashes_and_rejects_control_chars()
    {
        assert_eq!(
            format_windows_explorer_raw_arg(
                r"C:\Users\Alice\Downloads\invoice,calc.exe",
                false
            )
            .unwrap(),
            r#"/select,"C:\Users\Alice\Downloads\invoice,calc.exe""#
        );
        assert_eq!(
            format_windows_explorer_raw_arg(
                r"C:\Users\Alice\Downloads\invoice,calc.exe",
                true
            )
            .unwrap(),
            r#""C:\Users\Alice\Downloads\invoice,calc.exe""#
        );
        assert_eq!(
            format_windows_explorer_raw_arg("C:/Users/Alice/file.txt", false).unwrap(),
            r#"/select,"C:\Users\Alice\file.txt""#
        );
        assert_eq!(
            format_windows_explorer_raw_arg("C:/Users/Alice/Folder", true).unwrap(),
            r#""C:\Users\Alice\Folder""#
        );

        assert!(format_windows_explorer_raw_arg("", false).is_err());
        assert!(
            format_windows_explorer_raw_arg(r#"C:\Users\Alice\bad"quote.txt"#, false).is_err()
        );
        assert!(
            format_windows_explorer_raw_arg("C:\\Users\\Alice\\bad\0nul.txt", false).is_err()
        );
        assert!(
            format_windows_explorer_raw_arg("C:\\Users\\Alice\\bad\ncmd.txt", true).is_err()
        );
        assert!(
            format_windows_explorer_raw_arg("C:\\Users\\Alice\\bad\tctrl.txt", false).is_err()
        );
    }
}
