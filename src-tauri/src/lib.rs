//! `kuku-remote-app` (`KuKu远程`): 5-platform Tauri 2 client & Android 3-flavor application
//! (`docs/08-KUKU-REMOTE-ARCHITECTURE.md`).
//!
//! Thin Tauri 2 shell delegating all shared UI-agnostic state, KRP host/service/cloud/OTA logic
//! to `kuku-remote-backend`.

pub mod boss_key;
pub mod cloud_commands;
pub mod commands;
pub mod desktop_tray;
mod file_transfer;
pub mod mcp;
pub mod pointer_lock;
pub mod system_key_hook;
pub mod tray_i18n;

pub use kuku_remote_backend::*;
pub use kuku_remote::SavedHostBookmark;

#[cfg(any(not(mobile), test))]
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
#[cfg(any(not(mobile), test))]
use std::sync::Mutex;

#[cfg(any(target_os = "macos", target_os = "ios"))]
use kuku_proto::percent_decode;
#[cfg(not(mobile))]
use kuku_proto::percent_encode;
#[allow(unused_imports)]
use kuku_proto::{
    AndroidApkFlavor, EntitlementPolicy, RemoteAppLaunchUri, RemoteTargetSummary, TransportPathKind,
};
use kuku_remote::KrpRemoteClient;
use tauri::{AppHandle, Emitter, Manager};
#[cfg(not(mobile))]
use tauri::{WebviewUrl, WebviewWindowBuilder};

#[cfg(all(target_os = "android", feature = "role-agent"))]
pub struct KukuAndroidAgentHandle(pub tauri::plugin::PluginHandle<tauri::Wry>);

#[cfg(all(target_os = "android", feature = "role-agent"))]
fn init_android_agent_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::<tauri::Wry, ()>::new("kuku-android")
        .setup(|app, api| {
            let handle =
                api.register_android_plugin("com.kukuvm.remote.agent", "KukuAgentPlugin")?;
            app.manage(KukuAndroidAgentHandle(handle));
            #[cfg(not(mobile))]
            {
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                    kuku_remote_backend::ota_rollback::confirm_app_boot_healthy(&health_data_dir);
                });
            }
            Ok(())
        })
        .build()
}

#[cfg(all(target_os = "android", feature = "role-controller"))]
pub struct KukuAndroidControllerHandle(pub tauri::plugin::PluginHandle<tauri::Wry>);

#[cfg(all(target_os = "android", feature = "role-controller"))]
fn init_android_controller_plugin() -> tauri::plugin::TauriPlugin<tauri::Wry> {
    tauri::plugin::Builder::<tauri::Wry, ()>::new("kuku-controller")
        .setup(|app, api| {
            let handle = api.register_android_plugin(
                "com.kukuvm.remote.controller",
                "KukuControllerPlugin",
            )?;
            app.manage(KukuAndroidControllerHandle(handle));
            #[cfg(not(mobile))]
            {
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                    kuku_remote_backend::ota_rollback::confirm_app_boot_healthy(&health_data_dir);
                });
            }
            Ok(())
        })
        .build()
}

/// Tauri 2 implementation of `kuku_remote_backend::ui_port::UiPort`.
pub struct TauriUiPort {
    pub app: AppHandle,
}

impl ui_port::UiPort for TauriUiPort {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        let _ = self.app.emit(event, &payload);
        #[cfg(not(mobile))]
        if event == "gamepad-driver-install-prompt" && !desktop_tray::is_quitting() {
            let app = self.app.clone();
            let _ = self.app.run_on_main_thread(move || {
                if !desktop_tray::is_quitting() {
                    desktop_tray::show_main_window(&app, None);
                }
            });
        }
        #[cfg(not(mobile))]
        if event == "piv-status-updated"
            && payload.get("locked").and_then(|v| v.as_bool()) == Some(true)
            && !desktop_tray::is_quitting()
        {
            let app = self.app.clone();
            let _ = self.app.run_on_main_thread(move || {
                if desktop_tray::is_quitting() {
                    return;
                }
                crate::pointer_lock::restore_pointer_lock_unconditional();
                if let Some(st) = app.try_state::<RemoteAppState>() {
                    if let Ok(mut wins) = st.standalone_windows.lock() {
                        wins.clear();
                    }
                    if let Ok(mut ws) = st.active_window_streams.lock() {
                        ws.clear();
                    }
                    if let Ok(mut slots) = st.window_display_slots.lock() {
                        slots.clear();
                    }
                }
                let to_close: Vec<tauri::WebviewWindow> = app
                    .webview_windows()
                    .into_iter()
                    .filter(|(lbl, _)| is_standalone_remote_window_label(lbl))
                    .map(|(_, w)| w)
                    .collect();
                for win in to_close {
                    safely_close_webview_window(win);
                }
                desktop_tray::show_main_window(&app, None);
            });
        }
    }

    fn request_exit(&self, code: i32) {
        #[cfg(target_os = "ios")]
        {
            tracing::warn!(
                code,
                "[ios] blocking AppHandle::exit() to avoid tao iOS AppState None transition panic (BUG-CR-11)"
            );
        }
        #[cfg(not(target_os = "ios"))]
        self.app.exit(code);
    }

    fn mark_quitting(&self) {
        desktop_tray::mark_quitting();
    }

    fn refresh_tray_and_guard(&self) {
        #[cfg(not(mobile))]
        desktop_tray::refresh_desktop_tray_and_guard(&self.app);
    }

    fn show_main_window(&self, section: Option<&str>) {
        #[cfg(not(mobile))]
        desktop_tray::show_main_window(&self.app, section);
        #[cfg(mobile)]
        let _ = section;
    }

    fn has_window(&self, label: &str) -> bool {
        #[cfg(mobile)]
        {
            label == "main"
        }
        #[cfg(not(mobile))]
        {
            self.app.get_webview_window(label).is_some()
        }
    }

    fn is_window_visible(&self, label: &str) -> bool {
        #[cfg(mobile)]
        {
            label == "main"
        }
        #[cfg(not(mobile))]
        {
            self.app
                .get_webview_window(label)
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false)
        }
    }

    fn close_or_destroy_all_windows(&self) {
        #[cfg(not(mobile))]
        for (_, win) in self.app.webview_windows() {
            let _ = win.destroy();
        }
    }

    fn on_data_dir_ready(&self, data_dir: &Path) {
        mcp::sync_mcp_gateway_enabled_from_disk(data_dir);
    }

    fn spawn_app_sso_poller(
        &self,
        ticket_id: String,
        #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
        mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
        expires_at_ms: u64,
    ) {
        #[cfg(not(feature = "cloud"))]
        {
            let _ = (ticket_id, &mut shutdown_rx, expires_at_ms);
        }
        #[cfg(feature = "cloud")]
        {
            let app = self.app.clone();
            let remain_ms = expires_at_ms
                .saturating_sub(kuku_remote::now_epoch_ms())
                .max(5_000);
            tauri::async_runtime::spawn(async move {
                let deadline = tokio::time::Instant::now()
                    + std::time::Duration::from_millis(remain_ms + 2_000);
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
                            let st = app.state::<RemoteAppState>();
                            if let Ok(res) = app_sso::poll_app_sso_flow(&st, &ticket_id).await
                                && res.status != "pending"
                            {
                                break;
                            }
                        }
                    }
                }
            });
        }
    }

    fn stop_agent_sessions(&self, stop_all: bool, reason: &str) {
        if let Some(st) = self.app.try_state::<RemoteAppState>() {
            if stop_all {
                let _ = ops::stop_all_agent_sessions_inner(&st, reason);
            } else {
                let _ = ops::disconnect_active_agent_sessions_inner(&st, reason);
            }
        }
    }

    fn force_sign_out_state(&self, reason: &str) -> bool {
        if let Some(st) = self.app.try_state::<RemoteAppState>() {
            ops::force_sign_out_state(&st, reason);
            true
        } else {
            false
        }
    }

    fn broadcast_ota_handoff(&self, new_version: &str, estimated_ms: u32) -> bool {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(st) = self.app.try_state::<RemoteAppState>() {
            return ota_updater::broadcast_agent_handoff(&st, new_version, estimated_ms);
        }
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let _ = (new_version, estimated_ms);
        false
    }

    fn stop_host_network_handles(&self) {
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let Some(st) = self.app.try_state::<RemoteAppState>() {
            ota_updater::stop_state_network_handles(&st);
        }
    }

    #[cfg(target_os = "android")]
    fn android_agent_call(
        &self,
        method: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        #[cfg(feature = "role-agent")]
        {
            let Some(handle) = self.app.try_state::<KukuAndroidAgentHandle>() else {
                return Err("KukuAndroidAgentHandle unavailable".to_owned());
            };
            handle
                .0
                .run_mobile_plugin::<serde_json::Value>(method, payload)
                .map_err(|e| e.to_string())
        }
        #[cfg(not(feature = "role-agent"))]
        {
            let _ = (method, payload);
            Err("role-agent feature is not enabled".to_owned())
        }
    }

    #[cfg(target_os = "android")]
    fn android_install_apk(&self, apk_path: &str) -> Result<(), String> {
        #[cfg(feature = "role-agent")]
        {
            let Some(handle) = self.app.try_state::<KukuAndroidAgentHandle>() else {
                return Err("KukuAndroidAgentHandle unavailable".to_owned());
            };
            handle
                .0
                .run_mobile_plugin::<serde_json::Value>(
                    "installApk",
                    serde_json::json!({ "apkPath": apk_path }),
                )
                .map(|_| ())
                .map_err(|e| e.to_string())
        }
        #[cfg(not(feature = "role-agent"))]
        {
            let _ = apk_path;
            Err("role-agent feature is not enabled".to_owned())
        }
    }

    #[cfg(target_os = "android")]
    fn android_open_external_url(&self, clean: &str) -> Result<(), String> {
        let payload = serde_json::json!({ "url": clean });
        #[cfg(feature = "role-controller")]
        if let Some(ctrl) = self.app.try_state::<KukuAndroidControllerHandle>()
            && ctrl
                .0
                .run_mobile_plugin::<serde_json::Value>("openExternalUrl", payload.clone())
                .is_ok()
        {
            return Ok(());
        }
        #[cfg(feature = "role-agent")]
        if let Some(agent) = self.app.try_state::<KukuAndroidAgentHandle>() {
            agent
                .0
                .run_mobile_plugin::<serde_json::Value>("openExternalUrl", payload)
                .map_err(|e| format!("无法拉起系统浏览器: {e}"))?;
            return Ok(());
        }
        Err("无法调用安卓系统浏览器组件".to_owned())
    }
}

#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn handle_kukuota_uri_request(
    data_dir: &Path,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let (status, mime, body) = ota_updater::resolve_kukuota_asset(
        data_dir,
        request.method().as_str(),
        request.uri().path(),
    );
    let mut b = tauri::http::Response::builder()
        .status(status)
        .header("Access-Control-Allow-Origin", "*")
        .header("Content-Type", mime);
    if status == 204 {
        b = b
            .header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
            .header("Access-Control-Allow-Headers", "*");
    } else if status == 200 {
        b = b.header("Cache-Control", "public, max-age=31536000, immutable");
    }
    b.body(body)
        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
}

#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn handle_kukuplugin_uri_request(
    data_dir: &Path,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Vec<u8>> {
    let host = request.uri().host().unwrap_or("");
    let resp = kuku_remote_backend::plugin_host::resolve_kukuplugin_asset(
        data_dir,
        request.method().as_str(),
        host,
        request.uri().path(),
    );
    let mut b = tauri::http::Response::builder()
        .status(resp.status)
        .header("Access-Control-Allow-Origin", "*")
        .header("Content-Type", resp.content_type)
        .header("X-Content-Type-Options", "nosniff");
    if resp.status == 204 {
        b = b
            .header("Access-Control-Allow-Methods", "GET, HEAD, OPTIONS")
            .header("Access-Control-Allow-Headers", "*");
    }
    if let Some(csp) = resp.csp {
        b = b.header("Content-Security-Policy", csp);
    }
    b.body(resp.body)
        .unwrap_or_else(|_| tauri::http::Response::new(Vec::new()))
}

#[cfg(not(mobile))]
static NEXT_DESKTOP_WIN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

static NEXT_WINDOW_FOCUS_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

pub(crate) fn next_window_focus_seq() -> u64 {
    NEXT_WINDOW_FOCUS_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(mobile))]
static LAST_MERGE_HOVER_TARGETS: std::sync::LazyLock<Mutex<std::collections::HashSet<String>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(not(mobile))]
pub(crate) fn clear_all_stage_merge_hovers(app: &AppHandle, st: &RemoteAppState) {
    let mut targets: std::collections::HashSet<String> = LAST_MERGE_HOVER_TARGETS
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    if let Ok(wins) = st.standalone_windows.lock() {
        for lbl in wins.keys() {
            if is_stage_remote_window_label(lbl) {
                targets.insert(lbl.clone());
            }
        }
    }
    let clear_evt = StageTabMergeHoverEvent {
        active: false,
        source_window_label: None,
        host_id: None,
        title: None,
        insert_index: None,
    };
    for lbl in targets {
        if let Some(win) = app.get_webview_window(&lbl) {
            let _ = win.emit("stage-tab-merge-hover", &clear_evt);
        }
    }
}

#[cfg(not(mobile))]
pub(crate) fn update_stage_merge_hover_targets(
    app: &AppHandle,
    matched_target: Option<(&str, &str, &str, Option<&str>, usize)>,
) {
    let clear_evt = StageTabMergeHoverEvent {
        active: false,
        source_window_label: None,
        host_id: None,
        title: None,
        insert_index: None,
    };
    let mut prev_set = LAST_MERGE_HOVER_TARGETS
        .lock()
        .map(|mut g| std::mem::take(&mut *g))
        .unwrap_or_default();
    if let Some((target_lbl, src_lbl, host_id, title, insert_idx)) = matched_target {
        prev_set.remove(target_lbl);
        for old_lbl in prev_set {
            if let Some(win) = app.get_webview_window(&old_lbl) {
                let _ = win.emit("stage-tab-merge-hover", &clear_evt);
            }
        }
        if let Some(target_win) = app.get_webview_window(target_lbl) {
            let active_evt = StageTabMergeHoverEvent {
                active: true,
                source_window_label: Some(src_lbl.to_owned()),
                host_id: Some(host_id.to_owned()),
                title: title.map(str::to_owned),
                insert_index: Some(insert_idx),
            };
            let _ = target_win.emit("stage-tab-merge-hover", &active_evt);
        }
        if let Ok(mut g) = LAST_MERGE_HOVER_TARGETS.lock() {
            g.insert(target_lbl.to_owned());
        }
    } else {
        for old_lbl in prev_set {
            if let Some(win) = app.get_webview_window(&old_lbl) {
                let _ = win.emit("stage-tab-merge-hover", &clear_evt);
            }
        }
    }
}

#[cfg(any(not(mobile), test))]
const STAGE_WINDOW_MIN_WIDTH: f64 = 420.0;
#[cfg(any(not(mobile), test))]
const STAGE_WINDOW_MIN_HEIGHT: f64 = 360.0;
#[cfg(any(not(mobile), test))]
const STAGE_WINDOW_BOUNDS_MAX_HOSTS: usize = 128;
#[cfg(any(not(mobile), test))]
const STAGE_WINDOW_BOUNDS_FILE: &str = "window_bounds.json";

#[cfg(any(not(mobile), test))]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SavedStageWindowBounds {
    pub width: f64,
    pub height: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<i32>,
    #[serde(default)]
    pub maximized: bool,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[cfg(any(not(mobile), test))]
fn default_stage_bounds_store_version() -> u32 {
    1
}

#[cfg(any(not(mobile), test))]
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StageWindowBoundsStore {
    #[serde(default = "default_stage_bounds_store_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_landscape: Option<SavedStageWindowBounds>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub global_portrait: Option<SavedStageWindowBounds>,
    #[serde(default)]
    pub by_host: HashMap<String, SavedStageWindowBounds>,
}

#[cfg(any(not(mobile), test))]
impl Default for StageWindowBoundsStore {
    fn default() -> Self {
        Self {
            version: default_stage_bounds_store_version(),
            global_landscape: None,
            global_portrait: None,
            by_host: HashMap::new(),
        }
    }
}

#[cfg(any(not(mobile), test))]
pub(crate) fn sanitize_stage_window_bounds(
    bounds: &SavedStageWindowBounds,
) -> Option<SavedStageWindowBounds> {
    if !bounds.width.is_finite()
        || !bounds.height.is_finite()
        || bounds.width < 120.0
        || bounds.height < 120.0
    {
        return None;
    }
    Some(SavedStageWindowBounds {
        width: bounds.width.clamp(STAGE_WINDOW_MIN_WIDTH, 16_384.0),
        height: bounds.height.clamp(STAGE_WINDOW_MIN_HEIGHT, 16_384.0),
        x: bounds.x,
        y: bounds.y,
        maximized: bounds.maximized,
        updated_at_ms: bounds.updated_at_ms,
    })
}

#[cfg(any(not(mobile), test))]
pub(crate) fn clamp_logical_size_to_work_area(
    width: f64,
    height: f64,
    work_logical_w: f64,
    work_logical_h: f64,
) -> (f64, f64) {
    let safe_w = if width.is_finite() && width > 0.0 {
        width
    } else {
        STAGE_WINDOW_MIN_WIDTH
    };
    let safe_h = if height.is_finite() && height > 0.0 {
        height
    } else {
        STAGE_WINDOW_MIN_HEIGHT
    };
    let max_w = if work_logical_w.is_finite() && work_logical_w > 0.0 {
        work_logical_w.floor().max(STAGE_WINDOW_MIN_WIDTH)
    } else {
        16_384.0
    };
    let max_h = if work_logical_h.is_finite() && work_logical_h > 0.0 {
        work_logical_h.floor().max(STAGE_WINDOW_MIN_HEIGHT)
    } else {
        16_384.0
    };
    (
        safe_w.clamp(STAGE_WINDOW_MIN_WIDTH, max_w),
        safe_h.clamp(STAGE_WINDOW_MIN_HEIGHT, max_h),
    )
}

#[cfg(any(not(mobile), test))]
impl StageWindowBoundsStore {
    pub fn load_from_dir(data_dir: &Path) -> Self {
        let path = data_dir.join(STAGE_WINDOW_BOUNDS_FILE);
        let mut store = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<Self>(&raw).ok())
            .unwrap_or_default();
        store.version = 1;
        store.global_landscape = store
            .global_landscape
            .as_ref()
            .and_then(sanitize_stage_window_bounds);
        store.global_portrait = store
            .global_portrait
            .as_ref()
            .and_then(sanitize_stage_window_bounds);
        store.by_host = store
            .by_host
            .into_iter()
            .filter_map(|(k, v)| {
                let trimmed = k.trim().to_owned();
                if trimmed.is_empty() {
                    return None;
                }
                sanitize_stage_window_bounds(&v).map(|clean| (trimmed, clean))
            })
            .collect();
        store.evict_lru_if_needed();
        store
    }

    pub fn save_to_dir(&self, data_dir: &Path) {
        if kuku_remote::portable::is_read_only_portable() {
            return;
        }
        let _ = fs::create_dir_all(data_dir);
        let Ok(json) = serde_json::to_string_pretty(self) else {
            return;
        };
        let target = data_dir.join(STAGE_WINDOW_BOUNDS_FILE);
        let _ = kuku_remote::atomic_write_string(&target, &json);
    }

    fn evict_lru_if_needed(&mut self) {
        while self.by_host.len() > STAGE_WINDOW_BOUNDS_MAX_HOSTS {
            let oldest_key = self
                .by_host
                .iter()
                .min_by(|(ka, va), (kb, vb)| {
                    va.updated_at_ms
                        .cmp(&vb.updated_at_ms)
                        .then_with(|| ka.cmp(kb))
                })
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest_key {
                self.by_host.remove(&k);
            } else {
                break;
            }
        }
    }

    pub fn record(
        &mut self,
        host_id: Option<&str>,
        portrait: bool,
        bounds: SavedStageWindowBounds,
    ) -> bool {
        let Some(clean) = sanitize_stage_window_bounds(&bounds) else {
            return false;
        };
        let apply_to_slot = |slot: &mut Option<SavedStageWindowBounds>| {
            if clean.maximized {
                if let Some(prev) = slot.as_ref().and_then(sanitize_stage_window_bounds) {
                    *slot = Some(SavedStageWindowBounds {
                        maximized: true,
                        updated_at_ms: clean.updated_at_ms,
                        ..prev
                    });
                } else {
                    *slot = Some(clean.clone());
                }
            } else {
                *slot = Some(clean.clone());
            }
        };
        if portrait {
            apply_to_slot(&mut self.global_portrait);
        } else {
            apply_to_slot(&mut self.global_landscape);
        }
        if let Some(hid) = host_id.map(str::trim).filter(|s| !s.is_empty()) {
            if clean.maximized {
                if let Some(prev) = self.by_host.get(hid).and_then(sanitize_stage_window_bounds) {
                    self.by_host.insert(
                        hid.to_owned(),
                        SavedStageWindowBounds {
                            maximized: true,
                            updated_at_ms: clean.updated_at_ms,
                            ..prev
                        },
                    );
                } else {
                    self.by_host.insert(hid.to_owned(), clean);
                }
            } else {
                self.by_host.insert(hid.to_owned(), clean);
            }
            self.evict_lru_if_needed();
        }
        true
    }

    pub fn resolve(&self, host_id: Option<&str>, portrait: bool) -> Option<SavedStageWindowBounds> {
        if let Some(hid) = host_id.map(str::trim).filter(|s| !s.is_empty())
            && let Some(found) = self.by_host.get(hid).and_then(sanitize_stage_window_bounds)
        {
            return Some(found);
        }
        let global = if portrait {
            self.global_portrait.as_ref()
        } else {
            self.global_landscape.as_ref()
        };
        global.and_then(sanitize_stage_window_bounds)
    }
}

#[cfg(not(mobile))]
#[derive(Debug, Clone)]
struct StageWindowRuntimeMeta {
    host_id: String,
    portrait: bool,
    dirty_bounds: bool,
}

#[cfg(not(mobile))]
#[derive(Default)]
struct StageWindowBoundsManager {
    loaded_dir: Option<PathBuf>,
    store: StageWindowBoundsStore,
    runtime: HashMap<String, StageWindowRuntimeMeta>,
}

#[cfg(not(mobile))]
impl StageWindowBoundsManager {
    fn ensure_loaded(&mut self, data_dir: &Path) {
        if self.loaded_dir.as_deref() != Some(data_dir) {
            self.store = StageWindowBoundsStore::load_from_dir(data_dir);
            self.loaded_dir = Some(data_dir.to_path_buf());
        }
    }
}

#[cfg(not(mobile))]
static STAGE_WINDOW_BOUNDS_MANAGER: std::sync::LazyLock<Mutex<StageWindowBoundsManager>> =
    std::sync::LazyLock::new(|| Mutex::new(StageWindowBoundsManager::default()));

#[cfg(not(mobile))]
fn app_stage_bounds_data_dir(app: &AppHandle) -> PathBuf {
    app.try_state::<RemoteAppState>()
        .map(|st| st.data_dir.clone())
        .unwrap_or_else(resolve_remote_data_dir)
}

#[cfg(not(mobile))]
pub(crate) fn resolve_stage_window_bounds(
    app: &AppHandle,
    host_id: Option<&str>,
    portrait: bool,
) -> Option<SavedStageWindowBounds> {
    let data_dir = app_stage_bounds_data_dir(app);
    let mut mgr = STAGE_WINDOW_BOUNDS_MANAGER.lock().ok()?;
    mgr.ensure_loaded(&data_dir);
    mgr.store.resolve(host_id, portrait)
}

#[cfg(not(mobile))]
fn register_stage_window_runtime(label: &str, host_id: &str, portrait: bool) {
    if !is_stage_remote_window_label(label) {
        return;
    }
    if let Ok(mut mgr) = STAGE_WINDOW_BOUNDS_MANAGER.lock() {
        mgr.runtime.insert(
            label.to_owned(),
            StageWindowRuntimeMeta {
                host_id: host_id.to_owned(),
                portrait,
                dirty_bounds: false,
            },
        );
    }
}

#[cfg(not(mobile))]
pub(crate) fn update_stage_window_runtime_host(label: &str, host_id: &str) {
    let trimmed = host_id.trim();
    if trimmed.is_empty() || !is_stage_remote_window_label(label) {
        return;
    }
    if let Ok(mut mgr) = STAGE_WINDOW_BOUNDS_MANAGER.lock()
        && let Some(meta) = mgr.runtime.get_mut(label)
    {
        meta.host_id = trimmed.to_owned();
    }
}

#[cfg(not(mobile))]
pub(crate) fn capture_stage_window_bounds(app: &AppHandle, win: &tauri::WebviewWindow) {
    let label = win.label();
    if !is_stage_remote_window_label(label) {
        return;
    }
    if win.is_minimized().unwrap_or(false) || win.is_fullscreen().unwrap_or(false) {
        return;
    }
    #[cfg(target_os = "macos")]
    if macos_is_borderless_fullscreen(win) {
        return;
    }
    let Ok(inner) = win.inner_size() else {
        return;
    };
    let scale = win.scale_factor().unwrap_or(1.0).max(0.5);
    let width = f64::from(inner.width) / scale;
    let height = f64::from(inner.height) / scale;
    let outer_pos = win.outer_position().ok();
    let x = outer_pos.map(|p| p.x);
    let y = outer_pos.map(|p| p.y);
    let maximized = win.is_maximized().unwrap_or(false);
    let data_dir = app_stage_bounds_data_dir(app);
    let Ok(mut mgr) = STAGE_WINDOW_BOUNDS_MANAGER.lock() else {
        return;
    };
    let Some((host_id, portrait)) = mgr
        .runtime
        .get(label)
        .map(|m| (m.host_id.clone(), m.portrait))
    else {
        return;
    };
    mgr.ensure_loaded(&data_dir);
    let recorded = mgr.store.record(
        Some(&host_id),
        portrait,
        SavedStageWindowBounds {
            width,
            height,
            x,
            y,
            maximized,
            updated_at_ms: kuku_remote::now_epoch_ms(),
        },
    );
    if recorded && let Some(meta) = mgr.runtime.get_mut(label) {
        meta.dirty_bounds = true;
    }
}

#[cfg(not(mobile))]
pub(crate) fn flush_stage_window_bounds(app: &AppHandle, label: &str, remove_runtime: bool) {
    if !is_stage_remote_window_label(label) {
        return;
    }
    let data_dir = app_stage_bounds_data_dir(app);
    let Ok(mut mgr) = STAGE_WINDOW_BOUNDS_MANAGER.lock() else {
        return;
    };
    let dirty = if remove_runtime {
        mgr.runtime.remove(label).is_some_and(|m| m.dirty_bounds)
    } else if let Some(meta) = mgr.runtime.get_mut(label) {
        let was_dirty = meta.dirty_bounds;
        meta.dirty_bounds = false;
        was_dirty
    } else {
        false
    };
    if dirty {
        mgr.ensure_loaded(&data_dir);
        mgr.store.save_to_dir(&data_dir);
    }
}

#[cfg(not(mobile))]
pub(crate) fn capture_and_flush_stage_window_bounds(
    app: &AppHandle,
    win: &tauri::WebviewWindow,
    remove_runtime: bool,
) {
    capture_stage_window_bounds(app, win);
    flush_stage_window_bounds(app, win.label(), remove_runtime);
}

#[cfg(not(mobile))]
pub(crate) fn flush_all_dirty_stage_window_bounds(app: &AppHandle) {
    let data_dir = app_stage_bounds_data_dir(app);
    let Ok(mut mgr) = STAGE_WINDOW_BOUNDS_MANAGER.lock() else {
        return;
    };
    let mut any_dirty = false;
    for meta in mgr.runtime.values_mut() {
        if meta.dirty_bounds {
            meta.dirty_bounds = false;
            any_dirty = true;
        }
    }
    if any_dirty {
        mgr.ensure_loaded(&data_dir);
        mgr.store.save_to_dir(&data_dir);
    }
}

#[cfg(not(mobile))]
pub(crate) fn clamp_stage_window_size_to_monitors(
    app: &AppHandle,
    width: f64,
    height: f64,
    pos_hint: Option<(i32, i32)>,
) -> (f64, f64) {
    let monitors = app.available_monitors().unwrap_or_default();
    let target_mon = if let Some((px, py)) = pos_hint {
        let probe_x = px.saturating_add(160);
        let probe_y = py.saturating_add(20);
        monitors
            .iter()
            .find(|m| {
                let pos = m.position();
                let sz = m.size();
                let left = pos.x;
                let top = pos.y;
                let right = left.saturating_add(sz.width as i32);
                let bottom = top.saturating_add(sz.height as i32);
                probe_x >= left && probe_x <= right && probe_y >= top && probe_y <= bottom
            })
            .or_else(|| monitors.first())
            .cloned()
    } else {
        app.primary_monitor()
            .ok()
            .flatten()
            .or_else(|| monitors.into_iter().next())
    };
    if let Some(mon) = target_mon {
        let work = mon.work_area();
        let scale = mon.scale_factor().max(0.5);
        let work_logical_w = f64::from(work.size.width) / scale;
        let work_logical_h = f64::from(work.size.height) / scale;
        return clamp_logical_size_to_work_area(width, height, work_logical_w, work_logical_h);
    }
    clamp_logical_size_to_work_area(width, height, f64::INFINITY, f64::INFINITY)
}

#[cfg(target_os = "macos")]
pub(crate) fn sync_macos_dock_visibility(app: &AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let hide_dock_when_in_tray = app_handle
            .try_state::<RemoteAppState>()
            .map(|st| kuku_remote_backend::ops::get_ui_preferences(&st).hide_dock_when_in_tray)
            .unwrap_or_else(|| {
                load_ui_preferences(&resolve_remote_data_dir()).hide_dock_when_in_tray
            });
        let has_tray = app_handle.tray_by_id(desktop_tray::MAIN_TRAY_ID).is_some();
        let visible_normal_count = app_handle
            .webview_windows()
            .into_iter()
            .filter(|(lbl, w)| {
                lbl != desktop_tray::HOST_GUARD_WINDOW_LABEL && w.is_visible().unwrap_or(false)
            })
            .count();
        let policy = if hide_dock_when_in_tray && has_tray && visible_normal_count == 0 {
            tauri::ActivationPolicy::Accessory
        } else {
            tauri::ActivationPolicy::Regular
        };
        let _ = app_handle.set_activation_policy(policy);
    });
}

#[cfg(target_os = "macos")]
pub(crate) fn ensure_macos_regular_and_activate(app: &AppHandle) {
    let app_handle = app.clone();
    let _ = app.run_on_main_thread(move || {
        let _ = app_handle.set_activation_policy(tauri::ActivationPolicy::Regular);
        let _ = app_handle.show();
        kuku_remote_backend::desktop_host::activate_app_foreground();
    });
}

#[cfg(not(mobile))]
pub(crate) fn clamp_window_position_to_monitors(
    app: &AppHandle,
    px: i32,
    py: i32,
    win_w: i32,
    win_h: i32,
) -> (i32, i32) {
    let monitors = app.available_monitors().unwrap_or_default();
    let probe_x = px.saturating_add(160);
    let probe_y = py.saturating_add(20);
    let target_mon = monitors
        .iter()
        .find(|m| {
            let pos = m.position();
            let sz = m.size();
            let left = pos.x;
            let top = pos.y;
            let right = left.saturating_add(sz.width as i32);
            let bottom = top.saturating_add(sz.height as i32);
            probe_x >= left && probe_x <= right && probe_y >= top && probe_y <= bottom
        })
        .or_else(|| monitors.first());
    let Some(mon) = target_mon else {
        return (px, py);
    };
    let work = mon.work_area();
    let wl = work.position.x;
    let wt = work.position.y;
    let wr = wl.saturating_add(work.size.width as i32);
    let wb = wt.saturating_add(work.size.height as i32);
    let visible_w = win_w.max(240).min(work.size.width as i32);
    let visible_h = win_h.max(120).min(work.size.height as i32);
    let max_x = wr.saturating_sub(visible_w).max(wl);
    let max_y = wb.saturating_sub(visible_h.min(80)).max(wt);
    (px.clamp(wl, max_x), py.clamp(wt, max_y))
}

#[cfg(not(mobile))]
pub(crate) fn resolve_global_cursor_physical_pos(
    win: &tauri::WebviewWindow,
    client_x: f64,
    client_y: f64,
) -> Result<(f64, f64), String> {
    if let Ok(pos) = win.cursor_position() {
        return Ok((pos.x, pos.y));
    }
    let inner_pos = win.inner_position().map_err(|e| e.to_string())?;
    let scale = win.scale_factor().unwrap_or(1.0).max(0.5);
    Ok((
        f64::from(inner_pos.x) + client_x * scale,
        f64::from(inner_pos.y) + client_y * scale,
    ))
}

#[cfg(not(mobile))]
pub(crate) struct StageDropHitMatch {
    pub target_window_label: String,
    pub target_window_title: Option<String>,
    pub insert_index: usize,
}

#[cfg(not(mobile))]
pub(crate) fn hit_test_stage_window_candidates(
    app: &AppHandle,
    st: &RemoteAppState,
    src_label: &str,
    cursor_x: f64,
    cursor_y: f64,
) -> (Option<StageDropHitMatch>, bool) {
    let (candidates, can_detach) = {
        let Ok(mut wins) = st.standalone_windows.lock() else {
            return (None, false);
        };
        wins.retain(|lbl, e| e.building || app.get_webview_window(lbl).is_some());
        let can_detach = wins.get(src_label).is_some_and(|e| e.tabs.len() > 1);
        let cands: Vec<(String, u64, usize, Option<String>)> = wins
            .iter()
            .filter(|(lbl, e)| {
                lbl.as_str() != src_label
                    && is_stage_remote_window_label(lbl)
                    && !e.building
                    && !e.dedicated_slot
            })
            .map(|(lbl, e)| {
                (
                    lbl.clone(),
                    e.last_focused_seq,
                    e.tabs.len(),
                    e.active_tab().map(|t| t.title.clone()),
                )
            })
            .collect();
        (cands, can_detach)
    };

    let mut best: Option<(u64, StageDropHitMatch)> = None;
    for (lbl, focus_seq, tab_count, active_title) in candidates {
        let Some(win) = app.get_webview_window(&lbl) else {
            continue;
        };
        if !win.is_visible().unwrap_or(false) || win.is_minimized().unwrap_or(false) {
            continue;
        }
        let Ok(pos) = win.outer_position() else {
            continue;
        };
        let Ok(size) = win.outer_size() else {
            continue;
        };
        let left = f64::from(pos.x);
        let top = f64::from(pos.y);
        let width = f64::from(size.width);
        let height = f64::from(size.height);
        if cursor_x >= left
            && cursor_x <= left + width
            && cursor_y >= top
            && cursor_y <= top + height
        {
            let frac = ((cursor_x - left) / width.max(1.0)).clamp(0.0, 1.0);
            let insert_index = ((frac * (tab_count as f64)).round() as usize).min(tab_count);
            let replace = best
                .as_ref()
                .is_none_or(|(best_seq, _)| focus_seq >= *best_seq);
            if replace {
                best = Some((
                    focus_seq,
                    StageDropHitMatch {
                        target_window_label: lbl,
                        target_window_title: active_title,
                        insert_index,
                    },
                ));
            }
        }
    }
    (best.map(|(_, m)| m), can_detach)
}

#[cfg(not(mobile))]
type RecentDropRecord = (Vec<String>, std::time::Instant);

#[cfg(not(mobile))]
type RecentDropMap = HashMap<String, RecentDropRecord>;

#[cfg(not(mobile))]
static RECENT_NATIVE_FILE_DROPS: std::sync::LazyLock<Mutex<RecentDropMap>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(target_os = "windows")]
static WIRED_UIPI_HWNDS: std::sync::LazyLock<Mutex<std::collections::HashSet<isize>>> =
    std::sync::LazyLock::new(|| Mutex::new(std::collections::HashSet::new()));

#[cfg(not(mobile))]
fn should_emit_deduped_file_drop(window_label: &str, paths: &[String]) -> bool {
    if paths.is_empty() {
        return true;
    }
    let mut normalized: Vec<String> = paths
        .iter()
        .map(|p| {
            if cfg!(target_os = "windows") {
                p.trim().replace('/', "\\").to_ascii_lowercase()
            } else {
                p.trim().to_owned()
            }
        })
        .collect();
    normalized.sort();
    let now = std::time::Instant::now();
    let Ok(mut map) = RECENT_NATIVE_FILE_DROPS.lock() else {
        return true;
    };
    map.retain(|_, (_, ts)| now.saturating_duration_since(*ts).as_millis() < 2_000);
    if let Some((prev_paths, prev_ts)) = map.get(window_label)
        && now.saturating_duration_since(*prev_ts).as_millis() <= 150
        && *prev_paths == normalized
    {
        return false;
    }
    map.insert(window_label.to_owned(), (normalized, now));
    true
}

#[cfg(target_os = "windows")]
fn disable_windows_webview2_tracking_prevention(win: &tauri::WebviewWindow) {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, Ordering};
    use windows::core::{GUID, HRESULT, Interface};

    // `ICoreWebView2_13`: {f75f09a8-667e-4983-88d6-c8773f315e84}
    const IID_ICOREWEBVIEW2_13: GUID =
        GUID::from_u128(0xf75f09a8_667e_4983_88d6_c8773f315e84);
    // `ICoreWebView2Profile3`: {b188e659-5685-4e05-bdba-fc640e0f1992}
    const IID_ICOREWEBVIEW2_PROFILE3: GUID =
        GUID::from_u128(0xb188e659_5685_4e05_bdba_fc640e0f1992);
    // `COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE = 0`
    const COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE: i32 = 0;
    // Verified against `webview2-com-sys 0.39.1`:
    // - `IUnknown`: QueryInterface = slot 0, Release = slot 2.
    // - `ICoreWebView2_13::Profile` = slot 105.
    // - `ICoreWebView2Profile3::SetPreferredTrackingPreventionLevel` = slot 14.
    const IUNKNOWN_QI_SLOT: usize = 0;
    const IUNKNOWN_RELEASE_SLOT: usize = 2;
    const WV2_13_PROFILE_SLOT: usize = 105;
    const PROFILE3_SET_TRACKING_PREVENTION_SLOT: usize = 14;

    struct RawComGuard(*mut c_void);
    impl Drop for RawComGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let vtbl = *(self.0 as *const *const usize);
                    let release: unsafe extern "system" fn(*mut c_void) -> u32 =
                        std::mem::transmute(*vtbl.add(IUNKNOWN_RELEASE_SLOT));
                    let _ = release(self.0);
                }
            }
        }
    }

    static APPLIED_ONCE: AtomicBool = AtomicBool::new(false);
    if APPLIED_ONCE.load(Ordering::Relaxed) {
        return;
    }

    let label = win.label().to_owned();
    let _ = win.with_webview(move |platform_wv| unsafe {
        let Ok(core_wv2) = platform_wv.controller().CoreWebView2() else {
            return;
        };
        let mut wv13_raw: *mut c_void = std::ptr::null_mut();
        if core_wv2
            .query(&IID_ICOREWEBVIEW2_13, &mut wv13_raw)
            .is_err()
            || wv13_raw.is_null()
        {
            return;
        }
        let wv13 = RawComGuard(wv13_raw);

        let wv13_vtbl = *(wv13.0 as *const *const usize);
        let get_profile: unsafe extern "system" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
            std::mem::transmute(*wv13_vtbl.add(WV2_13_PROFILE_SLOT));
        let mut profile_raw: *mut c_void = std::ptr::null_mut();
        if get_profile(wv13.0, &mut profile_raw).is_err() || profile_raw.is_null() {
            return;
        }
        let profile = RawComGuard(profile_raw);

        let profile_vtbl = *(profile.0 as *const *const usize);
        let qi: unsafe extern "system" fn(
            *mut c_void,
            *const GUID,
            *mut *mut c_void,
        ) -> HRESULT = std::mem::transmute(*profile_vtbl.add(IUNKNOWN_QI_SLOT));
        let mut profile3_raw: *mut c_void = std::ptr::null_mut();
        if qi(profile.0, &IID_ICOREWEBVIEW2_PROFILE3, &mut profile3_raw).is_err()
            || profile3_raw.is_null()
        {
            return;
        }
        let profile3 = RawComGuard(profile3_raw);

        let profile3_vtbl = *(profile3.0 as *const *const usize);
        let set_level: unsafe extern "system" fn(*mut c_void, i32) -> HRESULT =
            std::mem::transmute(*profile3_vtbl.add(PROFILE3_SET_TRACKING_PREVENTION_SLOT));
        let hr = set_level(profile3.0, COREWEBVIEW2_TRACKING_PREVENTION_LEVEL_NONE);
        if hr.is_ok() {
            if !APPLIED_ONCE.swap(true, Ordering::Relaxed) {
                tracing::info!(
                    window = %label,
                    "WebView2 isolated profile tracking prevention set to NONE"
                );
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "webview2.init",
                    &format!("profile tracking_prevention=NONE applied window={label}"),
                );
            }
        } else {
            tracing::warn!(
                window = %label,
                hr = format_args!("{:#010x}", hr.0 as u32),
                "WebView2 SetPreferredTrackingPreventionLevel(NONE) returned error"
            );
        }
    });
}

#[cfg(not(mobile))]
fn attach_window_uipi_file_drop(win: &tauri::WebviewWindow) {
    #[cfg(target_os = "windows")]
    {
        disable_windows_webview2_tracking_prevention(win);
        if let Ok(hwnd) = win.hwnd() {
            let hwnd_isize = hwnd.0 as isize;
            if hwnd_isize != 0
                && WIRED_UIPI_HWNDS
                    .lock()
                    .ok()
                    .is_some_and(|mut s| s.insert(hwnd_isize))
            {
                let win_emit = win.clone();
                let label = win.label().to_owned();
                let _ = win.run_on_main_thread(move || {
                    crate::desktop_host::enable_window_uipi_file_drop(
                        hwnd_isize,
                        move |paths, x, y| {
                            if paths.is_empty() || !should_emit_deduped_file_drop(&label, &paths) {
                                return;
                            }
                            let payload = serde_json::json!({
                                "kind": "drop",
                                "paths": paths,
                                "x": x as f64,
                                "y": y as f64,
                            });
                            let _ = win_emit.emit_to(&label, "kuku://native-drag-drop", payload);
                        },
                    );
                });
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = win;
    }
}

#[derive(Debug, Clone, Copy, Default, serde::Serialize)]
pub struct WindowNotchGeometry {
    pub top_inset_px: f64,
    pub notch_left_px: f64,
    pub notch_right_px: f64,
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn kuku_macos_set_borderless_fullscreen(ns_window_ptr: usize, enabled: i32) -> i32;
    fn kuku_macos_is_borderless_fullscreen(ns_window_ptr: usize) -> i32;
    fn kuku_macos_clear_borderless_fullscreen(ns_window_ptr: usize);
    fn kuku_macos_get_window_notch_geometry(
        ns_window_ptr: usize,
        out_top_inset_px: *mut f64,
        out_notch_left_px: *mut f64,
        out_notch_right_px: *mut f64,
    ) -> i32;
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_get_window_notch_geometry(win: &tauri::WebviewWindow) -> WindowNotchGeometry {
    if cfg!(test) {
        return WindowNotchGeometry::default();
    }
    let Ok(ns_win) = win.ns_window() else {
        return WindowNotchGeometry::default();
    };
    let ptr = ns_win as usize;
    if ptr == 0 {
        return WindowNotchGeometry::default();
    }
    let mut top_inset_px = 0.0_f64;
    let mut notch_left_px = 0.0_f64;
    let mut notch_right_px = 0.0_f64;
    let ok = unsafe {
        kuku_macos_get_window_notch_geometry(
            ptr,
            &mut top_inset_px,
            &mut notch_left_px,
            &mut notch_right_px,
        )
    };
    if ok == 0 {
        return WindowNotchGeometry::default();
    }
    WindowNotchGeometry {
        top_inset_px,
        notch_left_px,
        notch_right_px,
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_set_borderless_fullscreen(
    win: &tauri::WebviewWindow,
    fullscreen: bool,
) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let ns_win = win.ns_window().map_err(|e| e.to_string())? as usize;
    if ns_win == 0 {
        return Err("missing NSWindow handle".to_owned());
    }
    let ok = unsafe { kuku_macos_set_borderless_fullscreen(ns_win, i32::from(fullscreen)) };
    if fullscreen && ok == 0 {
        return Err("failed to enter macOS borderless fullscreen".to_owned());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_is_borderless_fullscreen(win: &tauri::WebviewWindow) -> bool {
    if cfg!(test) {
        return false;
    }
    let Ok(ns_win) = win.ns_window() else {
        return false;
    };
    let ptr = ns_win as usize;
    ptr != 0 && unsafe { kuku_macos_is_borderless_fullscreen(ptr) != 0 }
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_clear_borderless_fullscreen(win: &tauri::Window) {
    if cfg!(test) {
        return;
    }
    if let Ok(ns_win) = win.ns_window() {
        let ptr = ns_win as usize;
        if ptr != 0 {
            unsafe {
                kuku_macos_clear_borderless_fullscreen(ptr);
            }
        }
    }
}

#[cfg(not(mobile))]
static CLOSING_WINDOW_LABELS: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashSet<String>>,
> = std::sync::OnceLock::new();

#[cfg(not(mobile))]
fn clear_closing_window_label(label: &str) {
    if let Some(set) = CLOSING_WINDOW_LABELS.get()
        && let Ok(mut guard) = set.lock()
    {
        guard.remove(label);
    }
}

#[cfg(not(mobile))]
pub(crate) fn safely_close_webview_window(win: tauri::WebviewWindow) {
    let label = win.label().to_owned();
    let set = CLOSING_WINDOW_LABELS.get_or_init(|| {
        std::sync::Mutex::new(std::collections::HashSet::new())
    });
    if let Ok(mut guard) = set.lock()
        && !guard.insert(label)
    {
        return;
    }
    #[cfg(target_os = "macos")]
    {
        if macos_is_borderless_fullscreen(&win) {
            macos_clear_borderless_fullscreen(&win.as_ref().window());
        }
        if win.is_fullscreen().unwrap_or(false) {
            let _ = win.set_fullscreen(false);
            tauri::async_runtime::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_millis(380)).await;
                let _ = win.hide();
                let _ = win.close();
            });
            return;
        }
    }
    let _ = win.hide();
    let _ = win.close();
}

pub(crate) fn close_remote_windows_for_host(app: &AppHandle, host_id: &str) {
    #[cfg(mobile)]
    {
        let _ = (app, host_id);
    }
    #[cfg(not(mobile))]
    {
        let mut labels_to_close = Vec::new();
        let mut updated_windows: Vec<(String, StageWindowTabsPayload, String, String)> = Vec::new();
        if let Some(st) = app.try_state::<RemoteAppState>() {
            st.clear_all_streams_for_host(host_id);
            if let Ok(mut map) = st.standalone_windows.lock() {
                map.retain(|lbl, entry| {
                    let has_in_tabs = entry.tabs.iter().any(|t| t.host_id == host_id);
                    if !has_in_tabs && entry.host_id != host_id {
                        return true;
                    }
                    if entry.tabs.is_empty() {
                        labels_to_close.push(lbl.clone());
                        return false;
                    }
                    let mut removed_before = 0usize;
                    let mut active_removed = false;
                    let mut new_tabs = Vec::with_capacity(entry.tabs.len());
                    for (i, tab) in entry.tabs.iter().enumerate() {
                        if tab.host_id == host_id {
                            if i < entry.active_index {
                                removed_before += 1;
                            } else if i == entry.active_index {
                                active_removed = true;
                            }
                        } else {
                            new_tabs.push(tab.clone());
                        }
                    }
                    entry.tabs = new_tabs;
                    if entry.tabs.is_empty() {
                        labels_to_close.push(lbl.clone());
                        return false;
                    }
                    if active_removed {
                        entry.active_index = entry.active_index.min(entry.tabs.len() - 1);
                    } else {
                        entry.active_index = entry
                            .active_index
                            .saturating_sub(removed_before)
                            .min(entry.tabs.len() - 1);
                    }
                    entry.sync_active_fields();
                    let payload = entry.to_tabs_payload(lbl);
                    let next_title = entry
                        .active_tab()
                        .map(|t| t.title.clone())
                        .unwrap_or_default();
                    let next_host = entry.host_id.clone();
                    updated_windows.push((lbl.clone(), payload, next_title, next_host));
                    true
                });
            }
            for (lbl, _, _, next_host) in &updated_windows {
                if !next_host.is_empty() {
                    st.record_window_stream(lbl, next_host);
                }
            }
        }
        for (lbl, payload, next_title, _) in updated_windows {
            if let Some(win) = app.get_webview_window(&lbl) {
                if !next_title.is_empty() {
                    let _ = win.set_title(&next_title);
                }
                let _ = win.emit("stage-window-tabs-updated", &payload);
            }
        }
        for lbl in labels_to_close {
            if let Some(win) = app.get_webview_window(&lbl) {
                safely_close_webview_window(win);
            }
        }
    }
}

#[cfg(not(mobile))]
pub(crate) fn untrack_remote_vm_window(app: &AppHandle, label: &str) -> Vec<UntrackedWindowHost> {
    flush_stage_window_bounds(app, label, true);
    let Some(st) = app.try_state::<RemoteAppState>() else {
        return Vec::new();
    };
    if let Ok(mut viewports) = st.stage_window_viewports.write() {
        viewports.remove(label);
    }
    st.detach_window_display_slots_async(label);
    let stream_hid = st.clear_window_stream(label, None);
    let removed_entry = st
        .standalone_windows
        .lock()
        .ok()
        .and_then(|mut map| map.remove(label));
    let mut host_targets: Vec<(String, Vec<String>)> = Vec::new();
    if let Some(entry) = removed_entry {
        for tab in entry.tabs {
            let hid = tab.host_id.trim();
            if hid.is_empty() {
                continue;
            }
            if let Some((_, tids)) = host_targets.iter_mut().find(|(h, _)| h == hid) {
                if !tab.target_id.trim().is_empty() && !tids.iter().any(|t| t == &tab.target_id) {
                    tids.push(tab.target_id);
                }
            } else {
                let mut tids = Vec::new();
                if !tab.target_id.trim().is_empty() {
                    tids.push(tab.target_id);
                }
                host_targets.push((hid.to_owned(), tids));
            }
        }
        if host_targets.is_empty() && !entry.host_id.trim().is_empty() {
            let mut tids = Vec::new();
            if !entry.target_id.trim().is_empty() {
                tids.push(entry.target_id);
            }
            host_targets.push((entry.host_id, tids));
        }
    }
    if host_targets.is_empty()
        && let Some(hid) = stream_hid
        && !hid.trim().is_empty()
    {
        host_targets.push((hid, Vec::new()));
    }
    host_targets
        .into_iter()
        .map(|(host_id, target_ids)| {
            let other_viewing = st.has_any_other_window_viewing_host(&host_id, Some(label));
            UntrackedWindowHost {
                host_id,
                target_ids,
                other_viewing,
            }
        })
        .collect()
}

pub(crate) async fn teardown_remote_virtual_displays(
    client: &KrpRemoteClient,
    vids: Vec<String>,
) {
    if vids.is_empty() || !client.is_connected() {
        return;
    }
    for vid in vids {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            client.remove_virtual_display(&vid),
        )
        .await;
    }
}

#[cfg(not(mobile))]
fn on_standalone_remote_window_closed(app: &AppHandle, label: &str) {
    let tracked = untrack_remote_vm_window(app, label);
    if tracked.is_empty() {
        #[cfg(target_os = "macos")]
        sync_macos_dock_visibility(app);
        return;
    }
    let no_standalone_left = app
        .try_state::<RemoteAppState>()
        .and_then(|st| st.standalone_windows.lock().ok().map(|m| m.is_empty()))
        .unwrap_or(false);
    for item in tracked {
        let UntrackedWindowHost {
            host_id,
            target_ids,
            other_viewing,
        } = item;
        if other_viewing {
            if let Some(st) = app.try_state::<RemoteAppState>() {
                let mut vids_to_teardown = Vec::new();
                for tid in target_ids {
                    if !tid.is_empty()
                        && !st.has_any_other_window_viewing_target(&host_id, &tid, Some(label))
                        && st.take_created_virtual_display(&host_id, &tid)
                    {
                        vids_to_teardown.push(tid);
                    }
                }
                if !vids_to_teardown.is_empty()
                    && let Some(cli) = st
                        .clients
                        .lock()
                        .ok()
                        .and_then(|map| map.get(&host_id).cloned())
                {
                    tauri::async_runtime::spawn(async move {
                        teardown_remote_virtual_displays(&cli, vids_to_teardown).await;
                    });
                }
            }
            continue;
        }
        if let Some(st) = app.try_state::<RemoteAppState>() {
            st.clear_all_streams_for_host(&host_id);
            let vids = st.take_created_virtual_displays_for_host(&host_id);
            let existing_cli = st
                .clients
                .lock()
                .ok()
                .and_then(|map| map.get(&host_id).cloned());
            if let Some(cli) = existing_cli
                && st.should_preserve_client_on_window_close(&host_id, &cli)
            {
                // Keep E2EE KRP session alive for active MCP session / local TCP port tunnels while
                // tearing down created virtual displays and dropping remote GPU screen capture to 0%!
                tauri::async_runtime::spawn(async move {
                    teardown_remote_virtual_displays(&cli, vids).await;
                    let _ = cli.unsubscribe_stream().await;
                });
            } else {
                let removed_client = st
                    .clients
                    .lock()
                    .ok()
                    .and_then(|mut map| map.remove(&host_id));
                if let Some(c) = removed_client {
                    let _ = app.emit(
                        "remote-host-manually-disconnected",
                        serde_json::json!({ "host_id": host_id }),
                    );
                    tauri::async_runtime::spawn(async move {
                        teardown_remote_virtual_displays(&c, vids).await;
                        c.disconnect();
                    });
                }
            }
        }
    }
    if no_standalone_left && !desktop_tray::is_quitting() {
        desktop_tray::show_main_window(app, None);
    } else {
        #[cfg(target_os = "macos")]
        sync_macos_dock_visibility(app);
    }
}

pub(crate) fn spawn_standalone_remote_window(
    app: &AppHandle,
    launch: &RemoteAppLaunchUri,
) -> Result<(), String> {
    #[cfg(mobile)]
    {
        if let Ok(mut slot) = app.state::<RemoteAppState>().pending_launch.lock() {
            *slot = Some(launch.clone());
        }
        let _ = app.emit("remote-launch-uri", launch);
        Ok(())
    }
    #[cfg(not(mobile))]
    {
        let clean_host: String = launch
            .host
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let clean_target: String = launch
            .target
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let clean_pkg: String = launch
            .package_name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let slot_key = format!("standalone::{}::{}::{}", launch.host, launch.target, clean_pkg);
        let st = app
            .try_state::<RemoteAppState>()
            .ok_or_else(|| "application state not initialized".to_owned())?;
        let mut stale_to_close: Vec<String> = Vec::new();
        let label = {
            let mut map = st
                .standalone_windows
                .lock()
                .map_err(|_| "standalone window lock poisoned".to_owned())?;
            map.retain(|lbl, e| e.building || app.get_webview_window(lbl).is_some());
            if let Some((existing_lbl, existing_entry)) = map
                .iter()
                .find(|(_, e)| {
                    e.slot_key == slot_key
                        || (!launch.host.is_empty()
                            && e.host_id == launch.host
                            && e.target_id == launch.target)
                })
                .map(|(k, v)| (k.clone(), v.clone()))
            {
                if existing_entry.building {
                    return Ok(());
                }
                if let Some(win) = app.get_webview_window(&existing_lbl) {
                    drop(map);
                    #[cfg(target_os = "macos")]
                    ensure_macos_regular_and_activate(app);
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                    return Ok(());
                }
                stale_to_close.push(existing_lbl.clone());
                map.remove(&existing_lbl);
            }
            let seq = NEXT_DESKTOP_WIN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let next_label =
                format!("remote-standalone-{clean_host}-{clean_target}-{clean_pkg}-{seq}");
            let tab_title = launch
                .title
                .clone()
                .unwrap_or_else(|| launch.package_name.clone());
            map.insert(
                next_label.clone(),
                StandaloneWindowBinding {
                    slot_key,
                    host_id: launch.host.clone(),
                    target_id: launch.target.clone(),
                    tabs: vec![StageTabEntry {
                        host_id: launch.host.clone(),
                        target_id: launch.target.clone(),
                        title: tab_title,
                    }],
                    active_index: 0,
                    dedicated_slot: true,
                    last_focused_seq: next_window_focus_seq(),
                    building: true,
                },
            );
            next_label
        };
        for stale_lbl in stale_to_close {
            if let Some(win) = app.get_webview_window(&stale_lbl) {
                safely_close_webview_window(win);
            }
        }

        let ori = launch.orientation.as_deref().unwrap_or("portrait");
        let (w, h) = if ori == "landscape" {
            (1060.0, 630.0)
        } else {
            (430.0, 810.0)
        };
        let title = launch
            .title
            .clone()
            .unwrap_or_else(|| launch.package_name.clone());
        let query = format!(
            "index.html?view=standalone&uri={}",
            percent_encode(&launch.to_scheme_url())
        );

        #[cfg(target_os = "macos")]
        ensure_macos_regular_and_activate(app);

        let res = apply_windows_webview2_browser_args(
            WebviewWindowBuilder::new(app, label.clone(), WebviewUrl::App(query.into()))
                .title(title)
                .inner_size(w, h)
                .min_inner_size(320.0, 480.0)
                .resizable(true),
        )
        .build()
            .map(|win| {
                attach_window_uipi_file_drop(&win);
            })
            .map_err(|e| e.to_string());
        if let Ok(mut map) = st.standalone_windows.lock() {
            if res.is_ok() {
                if let Some(entry) = map.get_mut(&label) {
                    entry.building = false;
                }
            } else {
                map.remove(&label);
            }
        }
        res
    }
}

/// Focuses the desktop main window and switches inline to `SettingsCenterView` (`activeSection === "settings"`).
/// Preserved for backward-compatible IPC (`commands::open_settings_window`) without spawning a separate popup window.
pub(crate) fn spawn_settings_window(app: &AppHandle, _title: &str) -> Result<(), String> {
    #[cfg(mobile)]
    {
        let _ = app;
        Ok(())
    }
    #[cfg(not(mobile))]
    {
        crate::desktop_tray::show_main_window(app, Some("settings"));
        Ok(())
    }
}

#[cfg(not(mobile))]
#[allow(clippy::too_many_arguments)]
pub(crate) fn build_and_register_vm_remote_window(
    app: &AppHandle,
    st: &RemoteAppState,
    host_id: &str,
    target_id: &str,
    title: &str,
    width: u32,
    height: u32,
    dedicated_slot: bool,
    initial_position: Option<(i32, i32)>,
    explicit_size: Option<(f64, f64)>,
) -> Result<String, String> {
    let clean_host: String = host_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let clean_target: String = target_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let resolved_title = if title.trim().is_empty() {
        target_id
    } else {
        title
    };
    let slot_key = format!("vm::{host_id}::{target_id}");
    let seq = NEXT_DESKTOP_WIN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let label = format!("remote-vm-{clean_host}-{clean_target}-{seq}");
    clear_closing_window_label(&label);
    {
        let mut map = st
            .standalone_windows
            .lock()
            .map_err(|_| "remote window lock poisoned".to_owned())?;
        map.insert(
            label.clone(),
            StandaloneWindowBinding {
                slot_key,
                host_id: host_id.to_owned(),
                target_id: target_id.to_owned(),
                tabs: vec![StageTabEntry {
                    host_id: host_id.to_owned(),
                    target_id: target_id.to_owned(),
                    title: resolved_title.to_owned(),
                }],
                active_index: 0,
                dedicated_slot,
                last_focused_seq: next_window_focus_seq(),
                building: true,
            },
        );
    }

    let portrait = height > width;
    let (w, h, saved_pos, should_maximize) = if let Some((ew, eh)) = explicit_size {
        let (cw, ch) = clamp_stage_window_size_to_monitors(app, ew, eh, initial_position);
        (cw, ch, None, false)
    } else if let Some(saved) = resolve_stage_window_bounds(app, Some(host_id), portrait) {
        let saved_xy = saved.x.zip(saved.y);
        let pos_hint = initial_position.or(saved_xy);
        let (cw, ch) =
            clamp_stage_window_size_to_monitors(app, saved.width, saved.height, pos_hint);
        (cw, ch, saved_xy, saved.maximized)
    } else {
        let (def_w, def_h) = if portrait {
            (432.0, 820.0)
        } else {
            (1200.0, 713.0)
        };
        let (cw, ch) = clamp_stage_window_size_to_monitors(app, def_w, def_h, initial_position);
        (cw, ch, None, false)
    };
    let query = if dedicated_slot {
        format!(
            "index.html?view=vm&hostId={}&targetId={}&dedicatedSlot=1",
            percent_encode(host_id),
            percent_encode(target_id),
        )
    } else {
        format!(
            "index.html?view=vm&hostId={}&targetId={}",
            percent_encode(host_id),
            percent_encode(target_id),
        )
    };
    #[cfg(target_os = "macos")]
    ensure_macos_regular_and_activate(app);
    let builder = apply_windows_webview2_browser_args(
        WebviewWindowBuilder::new(app, label.clone(), WebviewUrl::App(query.into()))
            .title(resolved_title)
            .inner_size(w, h)
            .min_inner_size(STAGE_WINDOW_MIN_WIDTH, STAGE_WINDOW_MIN_HEIGHT)
            .resizable(true),
    );
    #[cfg(target_os = "macos")]
    let builder = builder
        .title_bar_style(tauri::TitleBarStyle::Overlay)
        .hidden_title(true);
    let res = builder
        .build()
        .map(|win| {
            if let Some((px, py)) = initial_position.or(saved_pos) {
                let outer = win.outer_size().ok();
                let win_w = outer.map_or(w as i32, |s| s.width as i32);
                let win_h = outer.map_or(h as i32, |s| s.height as i32);
                let (cx, cy) = clamp_window_position_to_monitors(app, px, py, win_w, win_h);
                let _ = win.set_position(tauri::Position::Physical(
                    tauri::PhysicalPosition::new(cx, cy),
                ));
            }
            attach_window_uipi_file_drop(&win);
            let _ = win.show();
            if should_maximize {
                let _ = win.maximize();
            } else {
                let _ = win.unminimize();
            }
            let _ = win.set_focus();
            register_stage_window_runtime(&label, host_id, portrait);
            label.clone()
        })
        .map_err(|e| e.to_string());
    if let Ok(mut map) = st.standalone_windows.lock() {
        if res.is_ok() {
            if let Some(entry) = map.get_mut(&label) {
                entry.building = false;
                entry.last_focused_seq = next_window_focus_seq();
            }
        } else {
            map.remove(&label);
        }
    }
    res
}

/// Focuses the most recently active standalone remote control window, if any exist.
/// Returns whether an existing stage window was successfully focused.
#[cfg(not(mobile))]
pub(crate) fn focus_most_recent_stage_window(app: &AppHandle) -> bool {
    let target_label = app.try_state::<RemoteAppState>().and_then(|st| {
        let mut map = st.standalone_windows.lock().ok()?;
        map.retain(|lbl, e| e.building || app.get_webview_window(lbl).is_some());
        map.iter()
            .filter(|(lbl, e)| !e.building && is_stage_remote_window_label(lbl))
            .max_by_key(|(_, e)| e.last_focused_seq)
            .map(|(lbl, _)| lbl.clone())
    });
    if let Some(lbl) = target_label
        && let Some(win) = app.get_webview_window(&lbl)
    {
        #[cfg(target_os = "macos")]
        ensure_macos_regular_and_activate(app);
        let _ = win.show();
        let _ = win.unminimize();
        return win.set_focus().is_ok();
    }
    false
}

/// Spawns or focuses a standalone remote desktop/VM window (`remote-vm-*`).
/// Returns `Ok(true)` if a brand-new window was spawned, or `Ok(false)` if an existing live
/// window/tab was focused or appended in place.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_vm_remote_window(
    app: &AppHandle,
    host_id: &str,
    target_id: &str,
    title: &str,
    width: u32,
    height: u32,
    dedicated_slot: bool,
    prefer_tabs: bool,
    initial_position: Option<(i32, i32)>,
) -> Result<bool, String> {
    #[cfg(mobile)]
    {
        let _ = (
            app,
            host_id,
            target_id,
            title,
            width,
            height,
            dedicated_slot,
            prefer_tabs,
            initial_position,
        );
        Ok(false)
    }
    #[cfg(not(mobile))]
    {
        let resolved_title = if title.trim().is_empty() {
            target_id
        } else {
            title
        };
        let slot_key = format!("vm::{host_id}::{target_id}");
        let st = app
            .try_state::<RemoteAppState>()
            .ok_or_else(|| "application state not initialized".to_owned())?;
        let mut stale_to_close: Vec<String> = Vec::new();
        {
            let mut map = st
                .standalone_windows
                .lock()
                .map_err(|_| "remote window lock poisoned".to_owned())?;
            map.retain(|lbl, e| e.building || app.get_webview_window(lbl).is_some());

            if !dedicated_slot {
                let existing_lbl = map
                    .iter()
                    .filter(|(lbl, e)| {
                        is_stage_remote_window_label(lbl)
                            && !e.dedicated_slot
                            && (e.tabs.iter().any(|t| t.host_id == host_id)
                                || e.host_id == host_id)
                    })
                    .max_by_key(|(_, e)| e.last_focused_seq)
                    .map(|(lbl, _)| lbl.clone());
                if let Some(lbl) = existing_lbl {
                    let is_building = map.get(&lbl).is_some_and(|e| e.building);
                    if is_building {
                        return Ok(false);
                    }
                    if let Some(win) = app.get_webview_window(&lbl) {
                        let payload = if let Some(entry) = map.get_mut(&lbl) {
                            if let Some(idx) =
                                entry.tabs.iter().position(|t| t.host_id == host_id)
                            {
                                entry.tabs[idx].target_id = target_id.to_owned();
                                entry.tabs[idx].title = resolved_title.to_owned();
                                entry.active_index = idx;
                            } else {
                                entry.tabs.push(StageTabEntry {
                                    host_id: host_id.to_owned(),
                                    target_id: target_id.to_owned(),
                                    title: resolved_title.to_owned(),
                                });
                                entry.active_index = entry.tabs.len() - 1;
                            }
                            entry.sync_active_fields();
                            entry.last_focused_seq = next_window_focus_seq();
                            Some(entry.to_tabs_payload(&lbl))
                        } else {
                            None
                        };
                        drop(map);
                        update_stage_window_runtime_host(&lbl, host_id);
                        st.record_window_stream(&lbl, host_id);
                        let _ = win.set_title(resolved_title);
                        if let Some(ref p) = payload {
                            let _ = win.emit("stage-window-tabs-updated", p);
                        }
                        #[cfg(target_os = "macos")]
                        ensure_macos_regular_and_activate(app);
                        let _ = win.show();
                        let _ = win.unminimize();
                        let _ = win.set_focus();
                        return Ok(false);
                    }
                    stale_to_close.push(lbl.clone());
                    map.remove(&lbl);
                }

                if prefer_tabs {
                    let append_lbl = map
                        .iter()
                        .filter(|(lbl, e)| {
                            is_stage_remote_window_label(lbl)
                                && !e.building
                                && !e.dedicated_slot
                                && app.get_webview_window(lbl).is_some()
                        })
                        .max_by_key(|(_, e)| e.last_focused_seq)
                        .map(|(lbl, _)| lbl.clone());
                    if let Some(lbl) = append_lbl
                        && let Some(win) = app.get_webview_window(&lbl)
                    {
                        let payload = if let Some(entry) = map.get_mut(&lbl) {
                            entry.tabs.push(StageTabEntry {
                                host_id: host_id.to_owned(),
                                target_id: target_id.to_owned(),
                                title: resolved_title.to_owned(),
                            });
                            entry.active_index = entry.tabs.len() - 1;
                            entry.sync_active_fields();
                            entry.last_focused_seq = next_window_focus_seq();
                            Some(entry.to_tabs_payload(&lbl))
                        } else {
                            None
                        };
                        drop(map);
                        update_stage_window_runtime_host(&lbl, host_id);
                        st.record_window_stream(&lbl, host_id);
                        let _ = win.set_title(resolved_title);
                        if let Some(ref p) = payload {
                            let _ = win.emit("stage-window-tabs-updated", p);
                        }
                        #[cfg(target_os = "macos")]
                        ensure_macos_regular_and_activate(app);
                        let _ = win.show();
                        let _ = win.unminimize();
                        let _ = win.set_focus();
                        return Ok(false);
                    }
                }
            } else if let Some((existing_lbl, existing_entry)) = map
                .iter()
                .find(|(_, e)| {
                    e.dedicated_slot
                        && (e.slot_key == slot_key
                            || (e.host_id == host_id && e.target_id == target_id))
                })
                .map(|(k, v)| (k.clone(), v.clone()))
            {
                if existing_entry.building {
                    return Ok(false);
                }
                if let Some(win) = app.get_webview_window(&existing_lbl) {
                    drop(map);
                    #[cfg(target_os = "macos")]
                    ensure_macos_regular_and_activate(app);
                    let _ = win.set_title(resolved_title);
                    let _ = win.show();
                    let _ = win.unminimize();
                    let _ = win.set_focus();
                    return Ok(false);
                }
                stale_to_close.push(existing_lbl.clone());
                map.remove(&existing_lbl);
            }
        }
        for stale_lbl in stale_to_close {
            if let Some(win) = app.get_webview_window(&stale_lbl) {
                safely_close_webview_window(win);
            }
        }
        build_and_register_vm_remote_window(
            app,
            &st,
            host_id,
            target_id,
            resolved_title,
            width,
            height,
            dedicated_slot,
            initial_position,
            None,
        )?;
        Ok(true)
    }
}

static EXPLICIT_CRASH_DIALOG_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
static CRASH_DIALOG_ONLY_MODE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(not(mobile))]
static MAIN_WINDOW_BUILDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub(crate) fn explicit_crash_dialog_file() -> Option<PathBuf> {
    EXPLICIT_CRASH_DIALOG_FILE.get().cloned()
}

pub(crate) fn is_crash_dialog_mode() -> bool {
    CRASH_DIALOG_ONLY_MODE.load(std::sync::atomic::Ordering::SeqCst)
}

#[cfg(any(target_os = "windows", test))]
pub(crate) const WINDOWS_WV2_DEFAULT_BROWSER_ARGS: &str =
    "--autoplay-policy=no-user-gesture-required --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,DCompPresenter --disable-direct-composition-video-overlays";
#[cfg(any(target_os = "windows", test))]
const WINDOWS_WV2_NO_DCOMP_BROWSER_ARGS: &str =
    "--autoplay-policy=no-user-gesture-required --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,DCompPresenter --disable-direct-composition --disable-direct-composition-video-overlays";

#[cfg(target_os = "windows")]
static RESOLVED_WINDOWS_WV2_BROWSER_ARGS: std::sync::OnceLock<String> =
    std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
fn is_windows_dcomp_disabled_by_env() -> bool {
    std::env::var("KUKU_DISABLE_DIRECT_COMPOSITION")
        .ok()
        .is_some_and(|v| {
            let trimmed = v.trim();
            trimmed == "1" || trimmed.eq_ignore_ascii_case("true")
        })
}

/// Extracts a sanitized `--proxy-server=<scheme>://<host>:<port>` Chromium flag when the user
/// explicitly enabled in-app `NetworkProxyMode::Custom` with a valid HTTP/HTTPS proxy.
/// Returns `None` for `System` / `Direct` modes or any malformed/unsafe endpoint, and always
/// strips embedded credentials so secrets never appear in browser args or process lists.
#[cfg(any(target_os = "windows", test))]
fn extract_windows_webview2_custom_proxy_arg(
    settings: &kuku_remote::system_proxy::NetworkProxySettings,
) -> Option<String> {
    if settings.mode != kuku_remote::system_proxy::NetworkProxyMode::Custom {
        return None;
    }
    let normalized =
        kuku_remote::system_proxy::validate_custom_proxy_url(&settings.custom_url).ok()?;
    let parsed = reqwest::Url::parse(&normalized).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let host = parsed.host_str()?;
    if host.is_empty() {
        return None;
    }
    let port = parsed.port_or_known_default()?;
    let endpoint = format!("{scheme}://{host}:{port}");
    if endpoint.bytes().any(|b| {
        b.is_ascii_control()
            || b.is_ascii_whitespace()
            || matches!(b, b'"' | b'\'' | b'\\' | b';' | b'=')
    }) {
        return None;
    }
    Some(format!("--proxy-server={endpoint}"))
}

#[cfg(not(mobile))]
pub(crate) fn apply_windows_webview2_browser_args<'a, R: tauri::Runtime, M: tauri::Manager<R>>(
    builder: tauri::WebviewWindowBuilder<'a, R, M>,
) -> tauri::WebviewWindowBuilder<'a, R, M> {
    #[cfg(target_os = "windows")]
    {
        if let Some(resolved) = RESOLVED_WINDOWS_WV2_BROWSER_ARGS.get() {
            return builder.additional_browser_args(resolved);
        }
        let args = if is_windows_dcomp_disabled_by_env() {
            WINDOWS_WV2_NO_DCOMP_BROWSER_ARGS
        } else {
            WINDOWS_WV2_DEFAULT_BROWSER_ARGS
        };
        builder.additional_browser_args(args)
    }
    #[cfg(not(target_os = "windows"))]
    {
        builder
    }
}

/// Builds deduplicated `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS` for Windows WebView2 startup,
/// preserving any caller-supplied flags. DirectComposition (`DCompPresenter` + GPU swapchain +
/// `D3D11VideoDecoder` hardware decode) is enabled by default while keeping
/// `--disable-direct-composition-video-overlays` for Win10 MPO cursor safety; set
/// `KUKU_DISABLE_DIRECT_COMPOSITION=1` (`disable_dcomp == true`) only as an opt-in fallback.
#[cfg(test)]
fn build_windows_webview2_browser_args(existing: Option<&str>, disable_dcomp: bool) -> String {
    build_windows_webview2_browser_args_with_proxy(existing, disable_dcomp, None)
}

#[cfg(any(target_os = "windows", test))]
fn build_windows_webview2_browser_args_with_proxy(
    existing: Option<&str>,
    disable_dcomp: bool,
    custom_proxy_arg: Option<&str>,
) -> String {
    const BASE_FLAGS: [&str; 3] = [
        "--autoplay-policy=no-user-gesture-required",
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,DCompPresenter",
        "--disable-direct-composition-video-overlays",
    ];
    const NO_DCOMP_FLAGS: [&str; 4] = [
        "--autoplay-policy=no-user-gesture-required",
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,DCompPresenter",
        "--disable-direct-composition",
        "--disable-direct-composition-video-overlays",
    ];

    let mut tokens: Vec<&str> = Vec::new();
    if let Some(raw) = existing {
        for tok in raw.split_whitespace() {
            if !tokens.contains(&tok) {
                tokens.push(tok);
            }
        }
    }
    let required: &[&str] = if disable_dcomp {
        &NO_DCOMP_FLAGS
    } else {
        &BASE_FLAGS
    };
    for &flag in required {
        if !tokens.contains(&flag) {
            tokens.push(flag);
        }
    }
    if let Some(proxy_flag) = custom_proxy_arg.map(str::trim)
        && proxy_flag.starts_with("--proxy-server=")
        && !proxy_flag.bytes().any(|b| {
            b.is_ascii_control()
                || b.is_ascii_whitespace()
                || matches!(b, b'"' | b'\'' | b'\\' | b';')
        })
    {
        let already_has_proxy = tokens.iter().any(|tok| {
            let low = tok.to_ascii_lowercase();
            low == "--proxy-server" || low.starts_with("--proxy-server=")
        });
        if !already_has_proxy {
            tokens.push(proxy_flag);
        }
    }
    tokens.join(" ")
}

/// Returns `true` when a Windows WebView2 creation failure is a known transient race
/// (e.g. `0x80070490` `ERROR_NOT_FOUND` while a previous `msedgewebview2.exe` singleton on the
/// same `UserDataFolder` is exiting after Core OTA, Edge Evergreen background version swap, or
/// `Winlogon` -> `Default` desktop transition).
#[cfg(any(not(mobile), test))]
pub(crate) fn is_transient_webview2_init_error(err_msg: &str) -> bool {
    let lower = err_msg.to_ascii_lowercase();
    lower.contains("0x80070490")
        || lower.contains("找不到元素")
        || lower.contains("element not found")
        || lower.contains("0x800700aa")
        || lower.contains("0x80070020")
        || lower.contains("0x80080005")
        || lower.contains("0x800705b4")
        || lower.contains("0x80004004")
        || lower.contains("0x8007139f")
        || lower.contains("webview2 error")
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn select_windows_webview2_profile_folder_name(
    is_crash_dialog: bool,
    is_elevated: bool,
) -> &'static str {
    if is_crash_dialog {
        "webview2-crash-dialog"
    } else if is_elevated {
        "webview2-elevated"
    } else {
        "webview2-user"
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn derive_windows_local_dir_from_roaming_data_dir(
    boot_data_dir: &Path,
) -> Option<PathBuf> {
    let raw = boot_data_dir.to_str()?;
    let lower = raw.to_ascii_lowercase();
    for needle in [r"\appdata\roaming", "/appdata/roaming"] {
        if let Some(pos) = lower.find(needle) {
            let after_idx = pos + needle.len();
            if raw
                .as_bytes()
                .get(after_idx)
                .is_some_and(|b| *b != b'\\' && *b != b'/')
            {
                continue;
            }
            let roaming_prefix_end = pos + needle.len() - "roaming".len();
            let tail = &raw[after_idx..];
            return Some(PathBuf::from(format!(
                "{}{}Local{tail}",
                &raw[..pos],
                &raw[pos..roaming_prefix_end]
            )));
        }
    }
    None
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn windows_webview2_user_data_candidates(
    boot_data_dir: &Path,
    local_app_data: Option<&Path>,
    temp_dir: &Path,
    folder_name: &str,
    pid: u32,
) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::with_capacity(4);
    let mut push_unique = |cand: PathBuf| {
        let key = cand
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        if !out.iter().any(|existing| {
            existing
                .to_string_lossy()
                .replace('\\', "/")
                .to_ascii_lowercase()
                == key
        }) {
            out.push(cand);
        }
    };
    if let Some(derived_local) = derive_windows_local_dir_from_roaming_data_dir(boot_data_dir) {
        push_unique(derived_local.join(folder_name));
    }
    if let Some(local) = local_app_data.filter(|p| !p.as_os_str().is_empty()) {
        push_unique(local.join("KuKuRemote").join(folder_name));
    }
    push_unique(boot_data_dir.join(folder_name));
    push_unique(temp_dir.join(format!("kuku-{folder_name}-{pid}")));
    out
}

#[cfg(target_os = "windows")]
fn resolve_windows_webview2_user_data_dir(
    boot_data_dir: &Path,
    is_crash_dialog: bool,
    is_elevated: bool,
) -> PathBuf {
    let folder_name = select_windows_webview2_profile_folder_name(is_crash_dialog, is_elevated);
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let temp_dir = std::env::temp_dir();
    let mut candidates = windows_webview2_user_data_candidates(
        boot_data_dir,
        local_app_data.as_deref(),
        &temp_dir,
        folder_name,
        std::process::id(),
    );
    for cand in &candidates {
        if kuku_remote::portable::probe_dir_writable(cand) {
            return cand.clone();
        }
    }
    let last = candidates
        .pop()
        .unwrap_or_else(|| boot_data_dir.join(folder_name));
    let _ = fs::create_dir_all(&last);
    last
}

/// Bounded backoff schedule `(delay_ms, optional_fallback_data_dir)` for recovering WebView2
/// window creation without panicking the Tauri host process.
///
/// The first two retries preserve the primary `WEBVIEW2_USER_DATA_FOLDER` (`localStorage` & session
/// cache) once an exiting `msedgewebview2.exe` releases its singleton pipe; retry #3 uses a local
/// fallback profile and retry #4 isolates into an ephemeral `%TEMP%` directory if `AppData` fails
/// WebView2 sandbox/ACL checks (e.g. Over-The-Shoulder UAC elevation).
#[cfg(any(not(mobile), test))]
pub(crate) fn webview2_recovery_attempts(
    base_data_dir: &Path,
    fallback_folder: &str,
) -> Vec<(u64, Option<PathBuf>)> {
    #[cfg(target_os = "windows")]
    let local_fallback = derive_windows_local_dir_from_roaming_data_dir(base_data_dir)
        .or_else(|| std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("KuKuRemote")))
        .unwrap_or_else(|| base_data_dir.to_path_buf())
        .join(fallback_folder);
    #[cfg(not(target_os = "windows"))]
    let local_fallback = base_data_dir.join(fallback_folder);
    let temp_fallback =
        std::env::temp_dir().join(format!("kuku-{fallback_folder}-{}", std::process::id()));
    vec![
        (350, None),
        (800, None),
        (1500, Some(local_fallback)),
        (3000, Some(temp_fallback)),
    ]
}

#[cfg(not(mobile))]
struct MainWindowBuildGuard;

#[cfg(not(mobile))]
impl Drop for MainWindowBuildGuard {
    fn drop(&mut self) {
        MAIN_WINDOW_BUILDING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
}

#[cfg(not(mobile))]
fn try_build_main_window_once<M: tauri::Manager<tauri::Wry>>(
    manager: &M,
    visible: bool,
    custom_data_dir: Option<PathBuf>,
) -> Result<tauri::WebviewWindow, String> {
    if let Some(existing) = manager.get_webview_window("main") {
        attach_window_uipi_file_drop(&existing);
        if visible {
            let _ = existing.show();
            let _ = existing.unminimize();
            let _ = existing.set_focus();
        }
        return Ok(existing);
    }
    if MAIN_WINDOW_BUILDING
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::SeqCst,
        )
        .is_err()
    {
        return Err("main window build already in progress".to_owned());
    }
    let _guard = MainWindowBuildGuard;

    if let Some(existing) = manager.get_webview_window("main") {
        attach_window_uipi_file_drop(&existing);
        if visible {
            let _ = existing.show();
            let _ = existing.unminimize();
            let _ = existing.set_focus();
        }
        return Ok(existing);
    }

    let mut builder = if let Some(cfg) = manager
        .config()
        .app
        .windows
        .iter()
        .find(|w| w.label == "main")
    {
        WebviewWindowBuilder::from_config(manager, cfg).map_err(|e| e.to_string())?
    } else {
        WebviewWindowBuilder::new(manager, "main", WebviewUrl::App("index.html".into()))
            .title("KuKu Remote")
            .inner_size(1240.0, 780.0)
            .min_inner_size(380.0, 540.0)
            .resizable(true)
    };
    builder = apply_windows_webview2_browser_args(builder)
        .visible(visible)
        .focused(visible);
    if let Some(dir) = custom_data_dir {
        let _ = fs::create_dir_all(&dir);
        builder = builder.data_directory(dir);
    }
    let win = builder.build().map_err(|e| e.to_string())?;
    attach_window_uipi_file_drop(&win);
    if visible {
        let _ = win.show();
        let _ = win.set_focus();
    }
    Ok(win)
}

#[cfg(not(mobile))]
pub(crate) async fn ensure_main_window_async(
    app: AppHandle,
    show_and_focus: bool,
    base_data_dir: PathBuf,
    skip_immediate: bool,
) {
    if let Some(win) = app.get_webview_window("main") {
        if show_and_focus {
            let _ = win.show();
            let _ = win.unminimize();
            let _ = win.set_focus();
        }
        return;
    }
    if !skip_immediate && try_build_main_window_once(&app, show_and_focus, None).is_ok() {
        return;
    }
    #[cfg(target_os = "windows")]
    let fallback_folder = if desktop_host::is_process_elevated() {
        "webview2-elevated-fallback"
    } else {
        "webview2-user-fallback"
    };
    #[cfg(not(target_os = "windows"))]
    let fallback_folder = "webview2-user-fallback";
    for (idx, (delay_ms, custom_dir)) in
        webview2_recovery_attempts(&base_data_dir, fallback_folder)
            .into_iter()
            .enumerate()
    {
        tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
        if let Some(win) = app.get_webview_window("main") {
            if show_and_focus {
                let _ = win.show();
                let _ = win.unminimize();
                let _ = win.set_focus();
            }
            return;
        }
        let using_fallback = custom_dir.is_some();
        match try_build_main_window_once(&app, show_and_focus, custom_dir) {
            Ok(_) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "webview2.init",
                    &format!(
                        "main window recovered on retry #{} (fallback_profile={})",
                        idx + 1,
                        using_fallback
                    ),
                );
                return;
            }
            Err(err) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "webview2.init",
                    &format!(
                        "main window retry #{} failed (transient={}, fallback_profile={}): {}",
                        idx + 1,
                        is_transient_webview2_init_error(&err),
                        using_fallback,
                        err
                    ),
                );
            }
        }
    }
}

#[derive(Debug, Default)]
struct StartupCliArgs {
    pkgs: Vec<String>,
    launch: Option<RemoteAppLaunchUri>,
    autostart: bool,
    relaunch_elevated: bool,
    ota_relaunch: bool,
    rolled_back: bool,
    handoff: bool,
    loginwindow_agent: bool,
    portable: bool,
    data_dir: Option<PathBuf>,
    crash_dialog_file: Option<PathBuf>,
}

#[cfg(target_os = "windows")]
static PORTABLE_EPHEMERAL_WV2_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
static PORTABLE_EPHEMERAL_XDG_CACHE_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
#[cfg(target_os = "linux")]
static PORTABLE_EPHEMERAL_XDG_DATA_DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

fn parse_startup_cli() -> StartupCliArgs {
    let args: Vec<String> = std::env::args().skip(1).collect();
    parse_startup_cli_from(&args)
}

fn parse_startup_cli_from(args: &[String]) -> StartupCliArgs {
    let mut parsed = StartupCliArgs::default();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "--autostart" || a == "--minimized" {
            parsed.autostart = true;
            i += 1;
        } else if a == "--loginwindow-agent" {
            parsed.autostart = true;
            parsed.loginwindow_agent = true;
            i += 1;
        } else if a == "--relaunch-elevated" {
            parsed.relaunch_elevated = true;
            i += 1;
        } else if a == "--ota-relaunch" {
            parsed.ota_relaunch = true;
            i += 1;
        } else if a == "--rolled-back" {
            parsed.rolled_back = true;
            i += 1;
        } else if a == "--handoff" {
            parsed.handoff = true;
            i += 1;
        } else if a == "--portable" {
            parsed.portable = true;
            i += 1;
        } else if a == "--data-dir" && i + 1 < args.len() {
            if !args[i + 1].trim().is_empty() {
                parsed.data_dir = Some(PathBuf::from(&args[i + 1]));
            }
            i += 2;
        } else if let Some(val) = a.strip_prefix("--data-dir=") {
            if !val.trim().is_empty() {
                parsed.data_dir = Some(PathBuf::from(val));
            }
            i += 1;
        } else if a == "--crash-dialog" && i + 1 < args.len() {
            parsed.crash_dialog_file = Some(PathBuf::from(&args[i + 1]));
            i += 2;
        } else if a == "--launch-uri" && i + 1 < args.len() {
            parsed.launch = RemoteAppLaunchUri::parse(&args[i + 1]);
            i += 2;
        } else if a.starts_with("kukuremote://") {
            parsed.launch = RemoteAppLaunchUri::parse(a);
            i += 1;
        } else if (a.to_ascii_lowercase().ends_with(".apk")
            || a.to_ascii_lowercase().ends_with(".apks"))
            && Path::new(a).is_file()
        {
            parsed.pkgs.push(a.clone());
            i += 1;
        } else {
            i += 1;
        }
    }
    parsed
}

#[cfg(target_os = "windows")]
fn notify_windows_webview_position_changed(window: &tauri::Window) {
    if let Some(wv) = window.app_handle().get_webview_window(window.label()) {
        let _ = wv.with_webview(|platform_wv| unsafe {
            let _ = platform_wv.controller().NotifyParentWindowPositionChanged();
        });
    }
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
static PRELOGIN_TAKEOVER_ON_BOOT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[inline(never)]
pub fn run() {
    kuku_proto::register_native_build_version(env!("KUKU_NATIVE_BUILD_VERSION"));
    kuku_proto::register_native_release_key(env!("KUKU_DERIVED_RELEASE_KEY"));

    #[cfg(mobile)]
    if let Some(code) = kuku_remote_backend::run_early_headless_cli_if_needed() {
        if code != 0 {
            std::process::exit(code);
        }
        return;
    }

    #[cfg(not(mobile))]
    if try_run_embedded_cli() {
        return;
    }

    run_gui_app();
}

#[cfg(not(mobile))]
#[inline(never)]
fn try_run_embedded_cli() -> bool {
    let first_cli_arg = std::env::args().nth(1);
    if matches!(
        first_cli_arg.as_deref(),
        Some(
            "remote"
                | "mcp"
                | "login"
                | "logout"
                | "bind"
                | "enroll"
                | "auth"
                | "--help"
                | "-h"
                | "--version"
                | "-V"
        )
    ) {
        #[cfg(target_os = "windows")]
        attach_parent_console_on_windows();
        let exit_code = mcp::run_embedded_cli_from_env();
        std::process::exit(exit_code);
    }
    false
}

/// Kept out-of-line (`#[inline(never)]`) so headless Windows sub-invocations (`--windows-service`,
/// `--loginwindow-agent`, `--uac-helper`, `--crash-watchdog`, etc.) never trigger MSVC `__chkstk`
/// for the massive Tauri builder & command-registry stack frame (`#99`).
#[inline(never)]
fn run_gui_app() {

    let StartupCliArgs {
        pkgs: cli_pkgs,
        launch: cli_launch,
        autostart: cli_autostart,
        relaunch_elevated: cli_relaunch_elevated,
        ota_relaunch: cli_ota_relaunch,
        rolled_back: _cli_rolled_back,
        handoff: cli_handoff,
        loginwindow_agent: cli_loginwindow_agent,
        portable: cli_portable,
        data_dir: cli_data_dir,
        crash_dialog_file: cli_crash_dialog,
    } = parse_startup_cli();
    #[cfg(not(mobile))]
    {
        let _portable_resolved = kuku_remote::portable::init_portable_runtime(
            cli_data_dir.as_deref(),
            cli_portable,
            false,
        );
        if let Some(err) = kuku_remote::portable::portable_fatal_abort_error() {
            eprintln!("ERROR: {err}");
            std::process::exit(2);
        }
    }
    #[cfg(mobile)]
    let _ = (&cli_portable, &cli_data_dir);

    #[cfg(not(mobile))]
    if std::env::args().skip(1).any(|a| a == "--mcp") {
        mcp::run_mcp_stdio_bridge(&resolve_remote_data_dir());
        return;
    }

    let is_crash_dialog = cli_crash_dialog.is_some();
    if let Some(ref f) = cli_crash_dialog {
        let _ = EXPLICIT_CRASH_DIALOG_FILE.set(f.clone());
        CRASH_DIALOG_ONLY_MODE.store(true, std::sync::atomic::Ordering::SeqCst);
        desktop_tray::mark_quitting();
    }

    #[cfg(target_os = "windows")]
    if cli_loginwindow_agent {
        desktop_host::init_process_dpi_awareness();
        win_service::run_headless_loginwindow_agent();
        return;
    }

    desktop_host::init_process_dpi_awareness();
    #[cfg(any(not(mobile), feature = "role-agent"))]
    let boot_data_dir = resolve_remote_data_dir();
    #[cfg(not(mobile))]
    if !is_crash_dialog
        && !cli_loginwindow_agent
        && matches!(
            kuku_remote_backend::ota_rollback::run_stage0_ota_boot_gate(&boot_data_dir),
            kuku_remote_backend::ota_rollback::Stage0BootAction::ExitAfterRollback
        )
    {
        return;
    }
    let has_pending_handoff_file = {
        #[cfg(feature = "role-agent")]
        {
            agent_host::LocalAgentHostBackend::has_pending_startup_handoff_file(&boot_data_dir)
        }
        #[cfg(not(feature = "role-agent"))]
        {
            false
        }
    };
    let is_fast_handoff_boot = cli_handoff || has_pending_handoff_file;
    if (cli_relaunch_elevated || cli_ota_relaunch) && !is_fast_handoff_boot {
        // Give the non-elevated instance time to release its KRP socket and WebView2 profile lock.
        std::thread::sleep(std::time::Duration::from_millis(650));
    }
    #[cfg(not(mobile))]
    {
        #[cfg(target_os = "linux")]
        {
            if !is_crash_dialog
                && !kuku_remote::portable::is_portable_mode()
                && kuku_remote_backend::linux_service::notify_prelogin_service_user_gui_ready(
                    &boot_data_dir,
                )
            {
                PRELOGIN_TAKEOVER_ON_BOOT.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            if kuku_remote::portable::is_portable_mode() {
                let ts = kuku_remote::now_epoch_ms();
                let pid = std::process::id();
                let ephemeral_cache =
                    std::env::temp_dir().join(format!("kuku-xdg-cache-{pid}-{ts}"));
                let ephemeral_data =
                    std::env::temp_dir().join(format!("kuku-xdg-data-{pid}-{ts}"));
                let _ = fs::create_dir_all(&ephemeral_cache);
                let _ = fs::create_dir_all(&ephemeral_data);
                let _ = PORTABLE_EPHEMERAL_XDG_CACHE_DIR.set(ephemeral_cache.clone());
                let _ = PORTABLE_EPHEMERAL_XDG_DATA_DIR.set(ephemeral_data.clone());
                // SAFETY: Executed single-threaded before GTK / WebKitGTK / Tokio initialization.
                // `XDG_CONFIG_HOME` is deliberately untouched; `resolve_remote_data_dir()` is
                // already pinned by `init_portable_runtime(...)`.
                unsafe {
                    std::env::set_var("XDG_CACHE_HOME", &ephemeral_cache);
                    std::env::set_var("XDG_DATA_HOME", &ephemeral_data);
                }
            }
            // Recover missing user session D-Bus & CJK IME env vars when launched via sudo or
            // stripped desktop shortcuts so GTK3/WebKitGTK tray (libayatana-appindicator) and
            // Fcitx/IBus Chinese input remain functional (`fb_42b37fb7`).
            {
                use std::os::unix::fs::MetadataExt as _;
                let uid_opt = std::env::var("SUDO_UID")
                    .ok()
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .or_else(|| {
                        std::env::var("PKEXEC_UID")
                            .ok()
                            .and_then(|s| s.trim().parse::<u32>().ok())
                    })
                    .or_else(|| fs::metadata("/proc/self").ok().map(|m| m.uid()));
                if let Some(uid) = uid_opt {
                    let candidate_runtime_dir = format!("/run/user/{uid}");
                    let runtime_dir_exists = Path::new(&candidate_runtime_dir).is_dir();
                    let cur_xdg_runtime = std::env::var("XDG_RUNTIME_DIR").ok();
                    let eff_runtime_dir = cur_xdg_runtime
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| candidate_runtime_dir.clone());
                    let bus_socket_path = format!("{eff_runtime_dir}/bus");
                    let bus_socket_exists = Path::new(&bus_socket_path).exists();
                    let has_fcitx_socket = fs::read_dir(&eff_runtime_dir)
                        .ok()
                        .is_some_and(|entries| {
                            entries.flatten().any(|entry| {
                                entry
                                    .file_name()
                                    .to_string_lossy()
                                    .to_ascii_lowercase()
                                    .contains("fcitx")
                            })
                        });
                    let has_ibus_bus = std::env::var_os("HOME").is_some_and(|home| {
                        fs::read_dir(Path::new(&home).join(".config/ibus/bus"))
                            .ok()
                            .is_some_and(|mut entries| entries.next().is_some())
                    });
                    let cur_dbus = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
                    let cur_gtk_im = std::env::var("GTK_IM_MODULE").ok();
                    let cur_qt_im = std::env::var("QT_IM_MODULE").ok();
                    let cur_xmodifiers = std::env::var("XMODIFIERS").ok();
                    for (key, val) in resolve_linux_session_bus_and_ime_env(
                        &candidate_runtime_dir,
                        runtime_dir_exists,
                        bus_socket_exists,
                        cur_xdg_runtime.as_deref(),
                        cur_dbus.as_deref(),
                        cur_gtk_im.as_deref(),
                        cur_qt_im.as_deref(),
                        cur_xmodifiers.as_deref(),
                        has_fcitx_socket,
                        has_ibus_bus,
                    ) {
                        // SAFETY: Executed single-threaded before GTK / WebKitGTK / Tokio initialization.
                        unsafe {
                            std::env::set_var(key, val);
                        }
                    }
                    let cur_display = std::env::var("DISPLAY").ok();
                    let cur_xauthority = std::env::var("XAUTHORITY").ok();
                    let x0_socket_exists = Path::new("/tmp/.X11-unix/X0").exists();
                    let mut xauth_candidates: Vec<String> = Vec::new();
                    let gdm_xauth = format!("{eff_runtime_dir}/gdm/Xauthority");
                    xauth_candidates.push(gdm_xauth);
                    if let Ok(entries) = fs::read_dir(&eff_runtime_dir) {
                        for entry in entries.flatten() {
                            let fname = entry.file_name().to_string_lossy().into_owned();
                            if fname.starts_with("xauth_")
                                || fname.starts_with(".mutter-Xwaylandauth.")
                            {
                                xauth_candidates.push(entry.path().to_string_lossy().into_owned());
                            }
                        }
                    }
                    if let Ok(sudo_user) = std::env::var("SUDO_USER") {
                        let u = sudo_user.trim();
                        if !u.is_empty() && u != "root" {
                            xauth_candidates.push(format!("/home/{u}/.Xauthority"));
                        }
                    }
                    if let Ok(home) = std::env::var("HOME") {
                        let h = home.trim();
                        if !h.is_empty() {
                            xauth_candidates.push(format!("{h}/.Xauthority"));
                        }
                    }
                    xauth_candidates.push("/root/.Xauthority".to_owned());
                    let xauth_checks: Vec<(&str, bool)> = xauth_candidates
                        .iter()
                        .map(|p| (p.as_str(), Path::new(p).is_file()))
                        .collect();
                    for (key, val) in resolve_linux_sudo_x11_env(
                        cur_display.as_deref(),
                        cur_xauthority.as_deref(),
                        x0_socket_exists,
                        &xauth_checks,
                    ) {
                        // SAFETY: Executed single-threaded before GTK / WebKitGTK / Tokio initialization.
                        unsafe {
                            std::env::set_var(key, val);
                        }
                    }
                }
            }
            {
                let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
                let has_wayland =
                    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty());
                if !has_x11 && !has_wayland {
                    eprintln!(
                        "KuKu Remote GUI requires an active desktop session (DISPLAY or WAYLAND_DISPLAY). On headless Linux servers, run `kuku-remote-agent` (host daemon) or `kuku` (CLI)."
                    );
                    std::process::exit(1);
                }
                if let Err(msg) = probe_linux_gtk_display_ready() {
                    eprintln!("{msg}");
                    std::process::exit(1);
                }
            }
            let allow_dmabuf = std::env::var("KUKU_ALLOW_WEBKIT_DMABUF")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let has_nvidia = Path::new("/sys/module/nvidia").exists()
                || Path::new("/proc/driver/nvidia/version").exists();
            let has_dmabuf_override = std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_some();
            if should_disable_linux_webkit_dmabuf(allow_dmabuf, has_dmabuf_override) {
                // Disable WebKitGTK DMA-BUF renderer unconditionally on Linux (unless opted back
                // in via `KUKU_ALLOW_WEBKIT_DMABUF=1` or explicit `WEBKIT_DISABLE_DMABUF_RENDERER`)
                // to prevent blank white screens on Debian/Ubuntu x86_64 X11, Mesa/VM, and non-root
                // desktop launches without `/dev/dri/renderD*` access (`fb_fef26d73`).
                // SAFETY: Single-threaded before GTK / WebKitGTK / Tokio initialization.
                unsafe {
                    std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1");
                }
            }
            let allow_vaapidecodebin = std::env::var("KUKU_ALLOW_GST_VAAPIDECODEBIN")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            let existing_gst_rank = std::env::var("GST_PLUGIN_FEATURE_RANK").ok();
            if let Some(next_gst_rank) = compute_linux_gst_plugin_feature_rank(
                existing_gst_rank.as_deref(),
                allow_vaapidecodebin,
            ) {
                // Legacy GStreamer `vaapidecodebin` (`gstreamer-vaapi`) renders black frames at
                // 1080p under WebKitGTK when DMA-BUF is disabled, while modern `vah264dec`/`vah265dec`
                // and software decoders work cleanly. Demote only `vaapidecodebin` to rank 0.
                // SAFETY: Single-threaded before GTK / WebKitGTK / Tokio initialization.
                unsafe {
                    std::env::set_var("GST_PLUGIN_FEATURE_RANK", next_gst_rank);
                }
            }
            let allow_compositing = std::env::var("KUKU_ALLOW_WEBKIT_COMPOSITING")
                .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
                .unwrap_or(false);
            if has_nvidia
                && !allow_compositing
                && std::env::var_os("WEBKIT_DISABLE_COMPOSITING_MODE").is_none()
            {
                // SAFETY: Single-threaded before GTK / WebKitGTK / Tokio initialization.
                unsafe {
                    std::env::set_var("WEBKIT_DISABLE_COMPOSITING_MODE", "1");
                }
            }
        }
        #[cfg(target_os = "windows")]
        {
            if std::env::var_os("WEBVIEW2_USER_DATA_FOLDER").is_none() {
                let wv2_dir = if kuku_remote::portable::is_portable_mode() {
                    let ephemeral = std::env::temp_dir().join(format!(
                        "kuku-wv2-{}-{}",
                        std::process::id(),
                        kuku_remote::now_epoch_ms()
                    ));
                    let _ = fs::create_dir_all(&ephemeral);
                    let _ = PORTABLE_EPHEMERAL_WV2_DIR.set(ephemeral.clone());
                    ephemeral
                } else {
                    resolve_windows_webview2_user_data_dir(
                        &boot_data_dir,
                        is_crash_dialog,
                        desktop_host::is_process_elevated(),
                    )
                };
                // SAFETY: Executed single-threaded before Tauri/Tokio runtime threads spawn.
                unsafe {
                    std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", &wv2_dir);
                }
            }
            // Keep Windows DWM + Edge WebView2 native window occlusion (`CalculateNativeWinOcclusion`),
            // renderer backgrounding, and occluded-window backgrounding enabled so any covered or
            // minimized window (e.g. `main` sitting behind `remote-vm-*`) automatically enters
            // Chromium EcoQoS / background mode while visible foreground windows run at 60–144fps.
            let disable_dcomp = is_windows_dcomp_disabled_by_env();
            let boot_proxy_settings =
                kuku_remote::vault::load_network_proxy_settings(&boot_data_dir);
            let custom_proxy_arg =
                extract_windows_webview2_custom_proxy_arg(&boot_proxy_settings);
            let existing_args = std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS").ok();
            let merged_args = build_windows_webview2_browser_args_with_proxy(
                existing_args.as_deref(),
                disable_dcomp,
                custom_proxy_arg.as_deref(),
            );
            let _ = RESOLVED_WINDOWS_WV2_BROWSER_ARGS.set(merged_args.clone());
            // SAFETY: Executed single-threaded before Tauri/Tokio runtime threads spawn.
            unsafe {
                std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", &merged_args);
            }
        }
        if !is_crash_dialog {
            let allow_multi = cli_launch.as_ref().is_some_and(|l| l.standalone);
            if !desktop_host::try_acquire_single_instance_or_signal_existing(
                &boot_data_dir,
                allow_multi,
            ) {
                if cli_launch.is_some() || !cli_pkgs.is_empty() {
                    let payload = serde_json::json!({
                        "launch": cli_launch,
                        "packages": cli_pkgs,
                    });
                    if let Ok(bytes) = serde_json::to_vec(&payload) {
                        let _ = kuku_remote::atomic_write_bytes(
                            &boot_data_dir.join("wake_args.json"),
                            &bytes,
                        );
                    }
                    let _ = kuku_remote::atomic_write_bytes(
                        &boot_data_dir.join("wake.signal"),
                        b"wake",
                    );
                }
                return;
            }
            if !cli_loginwindow_agent {
                ota_updater::init_hot_ui_on_startup(&boot_data_dir);
                let disp_ver = kuku_proto::app_display_version();
                kuku_proto::init_diagnostic_logger(
                    "kuku-remote",
                    &disp_ver,
                    &boot_data_dir,
                );
                #[cfg(target_os = "windows")]
                if !allow_multi {
                    desktop_host::platform::init_user_data_dir_and_recover_display_overrides(
                        &boot_data_dir,
                    );
                }
                let crash_dir = kuku_proto::init_in_process_crash_hooks(
                    "kuku-remote",
                    &disp_ver,
                    &boot_data_dir,
                );
                #[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
                kuku_proto::spawn_detached_crash_watchdog(&crash_dir);
                let lan_ips = kuku_remote::discovery::detect_local_lan_ips(kuku_proto::DEFAULT_KRP_PORT);
                let tun_active = kuku_remote::discovery::is_any_tun_adapter_active();
                let phys_egress = kuku_remote::discovery::find_primary_physical_egress_v4_if_tun_active();
                let phys_egress_v6 = kuku_remote::discovery::find_primary_physical_egress_v6_if_tun_active();
                kuku_remote_backend::desktop_host::log_macos_tcc_boot_diagnostics();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "net.env",
                    &format!(
                        "flavor={:?} lan_ips={:?} tun_active={} phys_egress={:?} phys_egress_v6={:?}",
                        active_apk_flavor(),
                        lan_ips,
                        tun_active,
                        phys_egress,
                        phys_egress_v6
                    ),
                );
                #[cfg(target_os = "windows")]
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "webview2.init",
                    &format!(
                        "user_data_folder={:?} elevated={} dcomp_disabled={} programmatic_additional_browser_args={}",
                        std::env::var_os("WEBVIEW2_USER_DATA_FOLDER"),
                        desktop_host::is_process_elevated(),
                        is_windows_dcomp_disabled_by_env(),
                        RESOLVED_WINDOWS_WV2_BROWSER_ARGS
                            .get()
                            .map(String::as_str)
                            .unwrap_or(if is_windows_dcomp_disabled_by_env() {
                                WINDOWS_WV2_NO_DCOMP_BROWSER_ARGS
                            } else {
                                WINDOWS_WV2_DEFAULT_BROWSER_ARGS
                            })
                    ),
                );
                #[cfg(target_os = "windows")]
                {
                    // Yield the pre-login agent BEFORE spawning `win-uac-svc-ensure` or creating
                    // `RemoteAppState` so refreshed cloud tokens / authority pubkeys / trusted
                    // controllers sync back to user_data_dir before either reads disk.
                    if !is_crash_dialog
                        && !kuku_remote::portable::is_portable_mode()
                        && win_service::notify_prelogin_agent_yield_on_windows()
                    {
                        PRELOGIN_TAKEOVER_ON_BOOT.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    let svc_boot_dir = boot_data_dir.clone();
                    let _ = kuku_remote_backend::thread_guard::spawn_guarded_once(
                        "win-uac-svc-ensure",
                        move || {
                            win_service::ensure_windows_uac_service_installed_and_running(Some(
                                &svc_boot_dir,
                            ));
                        },
                    );
                }
            }
        }
    }
    kuku_remote_backend::register_runtime_handle(tauri::async_runtime::handle().inner().clone());
    // Prevent `tao` from registering unused startup keyboard Raw Input (`RIDEV_DEVNOTIFY`),
    // which can starve `WH_KEYBOARD_LL` on Windows (tauri-apps/wry#1761, KuKu #70).
    let builder = tauri::Builder::default().device_event_filter(tauri::DeviceEventFilter::Always);
    #[cfg(not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    let builder = builder.register_uri_scheme_protocol("kukuota", |ctx, request| {
        use tauri::Manager;
        let dir = ctx
            .app_handle()
            .try_state::<RemoteAppState>()
            .map(|st| st.data_dir.clone())
            .unwrap_or_else(resolve_remote_data_dir);
        handle_kukuota_uri_request(&dir, request)
    });
    #[cfg(not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    let builder = builder.register_uri_scheme_protocol("kukuplugin", |ctx, request| {
        use tauri::Manager;
        let dir = ctx
            .app_handle()
            .try_state::<RemoteAppState>()
            .map(|st| st.data_dir.clone())
            .unwrap_or_else(resolve_remote_data_dir);
        handle_kukuplugin_uri_request(&dir, request)
    });
    #[cfg(all(target_os = "android", feature = "role-agent"))]
    let builder = builder.plugin(init_android_agent_plugin());
    #[cfg(all(target_os = "android", feature = "role-controller"))]
    let builder = builder.plugin(init_android_controller_plugin());

    let builder = builder
        .on_window_event(|window, event| {
            #[cfg(not(mobile))]
            match event {
                tauri::WindowEvent::Focused(true) => {
                    if window.label() != desktop_tray::HOST_GUARD_WINDOW_LABEL {
                        crate::system_key_hook::on_window_focused(window.label());
                        #[cfg(target_os = "windows")]
                        notify_windows_webview_position_changed(window);
                    }
                    if is_stage_remote_window_label(window.label())
                        && let Some(st) = window.app_handle().try_state::<RemoteAppState>()
                        && let Ok(mut wins) = st.standalone_windows.lock()
                        && let Some(entry) = wins.get_mut(window.label())
                    {
                        entry.last_focused_seq = next_window_focus_seq();
                    }
                }
                tauri::WindowEvent::Focused(false) => {
                    if window.label() != desktop_tray::HOST_GUARD_WINDOW_LABEL {
                        crate::system_key_hook::on_window_blurred(window.label());
                        if crate::pointer_lock::is_pointer_locked() {
                            crate::pointer_lock::restore_pointer_lock_unconditional();
                        }
                    }
                }
                tauri::WindowEvent::Resized(_) | tauri::WindowEvent::Moved(_) => {
                    #[cfg(target_os = "windows")]
                    if matches!(event, tauri::WindowEvent::Resized(_))
                        && window.label() != desktop_tray::HOST_GUARD_WINDOW_LABEL
                    {
                        notify_windows_webview_position_changed(window);
                    }
                    if is_stage_remote_window_label(window.label())
                        && let Some(wv) = window.app_handle().get_webview_window(window.label())
                    {
                        capture_stage_window_bounds(window.app_handle(), &wv);
                    }
                }
                tauri::WindowEvent::ScaleFactorChanged { .. } => {
                    #[cfg(target_os = "windows")]
                    if window.label() != desktop_tray::HOST_GUARD_WINDOW_LABEL {
                        notify_windows_webview_position_changed(window);
                    }
                }
                tauri::WindowEvent::CloseRequested { api, .. } => {
                    if window.label() != desktop_tray::HOST_GUARD_WINDOW_LABEL {
                        if crate::pointer_lock::is_pointer_locked() {
                            crate::pointer_lock::restore_pointer_lock_unconditional();
                        }
                        crate::system_key_hook::clear_window_capture(window.label());
                        #[cfg(target_os = "macos")]
                        macos_clear_borderless_fullscreen(window);
                    }
                    if !desktop_tray::is_quitting() {
                        if window.label() == desktop_tray::HOST_GUARD_WINDOW_LABEL {
                            api.prevent_close();
                            let _ = window.hide();
                            return;
                        }
                        if window.label() == "main" {
                            let app_handle = window.app_handle();
                            let has_active_stage_windows = app_handle
                                .try_state::<RemoteAppState>()
                                .and_then(|st| {
                                    let mut map = st.standalone_windows.lock().ok()?;
                                    map.retain(|lbl, e| {
                                        e.building || app_handle.get_webview_window(lbl).is_some()
                                    });
                                    Some(map.values().any(|e| !e.tabs.is_empty()))
                                })
                                .unwrap_or(false);
                            let has_tray = app_handle
                                .tray_by_id(desktop_tray::MAIN_TRAY_ID)
                                .is_some();
                            let wants_close_to_tray = app_handle
                                .try_state::<RemoteAppState>()
                                .map(|st| {
                                    #[cfg(feature = "role-agent")]
                                    {
                                        st.agent_backend.close_to_tray()
                                    }
                                    #[cfg(not(feature = "role-agent"))]
                                    {
                                        let _ = st;
                                        true
                                    }
                                })
                                .unwrap_or(true);
                            let should_hide_to_tray = has_tray && wants_close_to_tray;
                            let should_minimize_without_tray = !has_tray && wants_close_to_tray;
                            if has_active_stage_windows || should_hide_to_tray {
                                api.prevent_close();
                                if let Some(st) = app_handle.try_state::<RemoteAppState>() {
                                    st.detach_window_display_slots_async("main");
                                    if st.clear_window_stream("main", None).is_some() {
                                        let _ = app_handle.emit("navigate-main-section", "devices");
                                    }
                                }
                                let _ = window.hide();
                                let _ = app_handle.emit(
                                    "main-window-visibility-changed",
                                    serde_json::json!({ "visible": false }),
                                );
                                #[cfg(target_os = "macos")]
                                sync_macos_dock_visibility(app_handle);
                                if has_active_stage_windows {
                                    focus_most_recent_stage_window(app_handle);
                                }
                            } else if should_minimize_without_tray {
                                // Linux desktops without AppIndicator / StatusNotifierWatcher
                                // (`has_tray == false`): prevent closing and minimize to taskbar
                                // so background hosting stays online (`fb_d7980769`).
                                api.prevent_close();
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "desktop.tray",
                                    "tray unavailable; minimizing main window to taskbar to keep host online",
                                );
                                let _ = window.minimize();
                            } else {
                                desktop_tray::mark_quitting();
                                if let Some(st) = app_handle.try_state::<RemoteAppState>() {
                                    if !kuku_remote::portable::is_read_only_portable() {
                                        kuku_proto::mark_clean_process_exit(&st.data_dir);
                                    }
                                    kuku_remote_backend::piv_auth::lock_and_zeroize(
                                        &st,
                                        "process_exit",
                                    );
                                }
                                app_handle.exit(0);
                            }
                            return;
                        }
                        if is_standalone_remote_window_label(window.label()) {
                            if is_stage_remote_window_label(window.label())
                                && let Some(wv) =
                                    window.app_handle().get_webview_window(window.label())
                            {
                                capture_stage_window_bounds(window.app_handle(), &wv);
                            }
                            #[cfg(target_os = "macos")]
                            if let Some(wv) = window.app_handle().get_webview_window(window.label())
                                && wv.is_fullscreen().unwrap_or(false) {
                                    api.prevent_close();
                                    on_standalone_remote_window_closed(
                                        window.app_handle(),
                                        window.label(),
                                    );
                                    safely_close_webview_window(wv);
                                    return;
                                }
                            on_standalone_remote_window_closed(window.app_handle(), window.label());
                        }
                    }
                }
                tauri::WindowEvent::Destroyed => {
                    clear_closing_window_label(window.label());
                    if let Some(st) = window.app_handle().try_state::<RemoteAppState>()
                        && let Ok(mut viewports) = st.stage_window_viewports.write()
                    {
                        viewports.remove(window.label());
                    }
                    #[cfg(target_os = "windows")]
                    if let Ok(hwnd) = window.hwnd()
                        && let Ok(mut set) = WIRED_UIPI_HWNDS.lock()
                    {
                        set.remove(&(hwnd.0 as isize));
                    }
                    if window.label() != desktop_tray::HOST_GUARD_WINDOW_LABEL {
                        if crate::pointer_lock::is_pointer_locked() {
                            crate::pointer_lock::restore_pointer_lock_unconditional();
                        }
                        crate::system_key_hook::clear_window_capture(window.label());
                    }
                    if window.label() == "crash-dialog" {
                        window.app_handle().exit(0);
                    } else if is_standalone_remote_window_label(window.label()) {
                        on_standalone_remote_window_closed(window.app_handle(), window.label());
                    } else if window.label() == "main"
                        && let Some(st) = window.app_handle().try_state::<RemoteAppState>()
                    {
                        st.detach_window_display_slots_async("main");
                        st.clear_window_stream("main", None);
                    }
                }
                tauri::WindowEvent::DragDrop(drop_event) => {
                    let payload = match drop_event {
                        tauri::DragDropEvent::Enter { paths, position } => Some(serde_json::json!({
                            "kind": "enter",
                            "paths": paths.iter().map(|p| p.to_string_lossy().into_owned()).collect::<Vec<String>>(),
                            "x": position.x,
                            "y": position.y,
                        })),
                        tauri::DragDropEvent::Over { position } => Some(serde_json::json!({
                            "kind": "over",
                            "paths": Vec::<String>::new(),
                            "x": position.x,
                            "y": position.y,
                        })),
                        tauri::DragDropEvent::Drop { paths, position } => {
                            let paths_vec: Vec<String> = paths
                                .iter()
                                .map(|p| p.to_string_lossy().into_owned())
                                .collect();
                            if should_emit_deduped_file_drop(window.label(), &paths_vec) {
                                Some(serde_json::json!({
                                    "kind": "drop",
                                    "paths": paths_vec,
                                    "x": position.x,
                                    "y": position.y,
                                }))
                            } else {
                                None
                            }
                        }
                        tauri::DragDropEvent::Leave => Some(serde_json::json!({
                            "kind": "leave",
                            "paths": Vec::<String>::new(),
                            "x": 0.0_f64,
                            "y": 0.0_f64,
                        })),
                        _ => None,
                    };
                    if let Some(payload) = payload {
                        let _ = window.emit_to(window.label(), "kuku://native-drag-drop", payload);
                    }
                }
                _ => {}
            }
            if matches!(event, tauri::WindowEvent::Destroyed)
                && let Some(transfers) = window.app_handle().try_state::<file_transfer::TransferRegistry>()
            {
                transfers.window_closed(window.label());
            }
            if matches!(event, tauri::WindowEvent::Destroyed)
                && window.label() == "main"
                && let Some(st) = window.app_handle().try_state::<RemoteAppState>()
                && let Ok(mut hosts) = st.file_transfer_hosts.lock()
            {
                hosts.clear();
            }
        })
        .setup(move |app| {
            app.manage(file_transfer::TransferRegistry::default());
            #[cfg(mobile)]
            let data_dir = {
                let d = app
                    .path()
                    .app_data_dir()
                    .unwrap_or_else(|_| resolve_remote_data_dir());
                let _ = kuku_remote::portable::init_portable_runtime(Some(&d), false, false);
                let _ = kuku_remote::session_pop::current_device_session_jkt();
                d
            };
            #[cfg(not(mobile))]
            let data_dir = resolve_remote_data_dir();

            if !is_crash_dialog {
                let sweep_data_dir = data_dir.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    file_transfer::sweep_stale_transfer_staging_dir(&sweep_data_dir);
                });
            }

            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            crate::desktop_host::startup_recover_host_cursor_cloak();
            #[cfg(target_os = "linux")]
            kuku_remote_backend::linux_service::install_linux_gui_privacy_signal_handlers();

            #[cfg(target_os = "ios")]
            {
                unsafe extern "C" {
                    fn kuku_ios_configure_audio_session();
                }
                unsafe {
                    kuku_ios_configure_audio_session();
                }
                kuku_remote::frame_ws::register_native_h264_sink(
                    kuku_remote_backend::ios_underlay_frame_ws_sink,
                );
            }
            #[cfg(mobile)]
            {
                ota_updater::init_hot_ui_on_startup(&data_dir);
                let disp_ver = kuku_proto::app_display_version();
                kuku_proto::init_diagnostic_logger(
                    "kuku-remote",
                    &disp_ver,
                    &data_dir,
                );
                let lan_ips = kuku_remote::discovery::detect_local_lan_ips(kuku_proto::DEFAULT_KRP_PORT);
                let tun_active = kuku_remote::discovery::is_any_tun_adapter_active();
                let phys_egress = kuku_remote::discovery::find_primary_physical_egress_v4_if_tun_active();
                let phys_egress_v6 = kuku_remote::discovery::find_primary_physical_egress_v6_if_tun_active();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "net.env",
                    &format!(
                        "flavor={:?} lan_ips={:?} tun_active={} phys_egress={:?} phys_egress_v6={:?}",
                        active_apk_flavor(),
                        lan_ips,
                        tun_active,
                        phys_egress,
                        phys_egress_v6
                    ),
                );
                let _ = kuku_proto::init_in_process_crash_hooks(
                    "kuku-remote",
                    &disp_ver,
                    &data_dir,
                );
            }

            let state = RemoteAppState::with_data_dir(data_dir);
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            if PRELOGIN_TAKEOVER_ON_BOOT.swap(false, std::sync::atomic::Ordering::SeqCst) {
                state
                    .startup_handoff_armed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            mcp::sync_mcp_gateway_enabled_from_disk(&state.data_dir);
            let tauri_ui_port: Arc<dyn ui_port::UiPort> = Arc::new(TauriUiPort {
                app: app.handle().clone(),
            });
            state.set_ui_port(Arc::clone(&tauri_ui_port));
            commands::apply_effective_cloud_base_url(&state);
            if is_crash_dialog {
                #[cfg(not(mobile))]
                let (win_title, crash_url, crash_base_dir) = {
                    let ui_prefs = load_ui_preferences(&state.data_dir);
                    let fallback_locale = kuku_proto::load_pending_crash_report(
                        explicit_crash_dialog_file().as_deref(),
                        &state.data_dir,
                    )
                    .and_then(|r| r.env_preview.locale);
                    let locale = crate::tray_i18n::AppLocale::from_tag(
                        ui_prefs.language.as_deref().or(fallback_locale.as_deref()),
                    );
                    let resolved_lang = locale.code();
                    let resolved_theme = ui_prefs
                        .theme
                        .and_then(|s| sanitize_pref_token(&s))
                        .unwrap_or_else(|| "light".to_owned());
                    let title = crate::tray_i18n::crash_window_title(locale).to_owned();
                    let url = format!(
                        "index.html?view=crash&lang={resolved_lang}&theme={resolved_theme}"
                    );
                    (title, url, state.data_dir.clone())
                };
                app.manage(state);
                #[cfg(not(mobile))]
                {
                    if let Some(main_win) = app.get_webview_window("main") {
                        let _ = main_win.hide();
                    }
                    let first_try = apply_windows_webview2_browser_args(
                        WebviewWindowBuilder::new(
                            app,
                            "crash-dialog",
                            WebviewUrl::App(crash_url.clone().into()),
                        )
                        .title(&win_title)
                        .inner_size(560.0, 620.0)
                        .min_inner_size(480.0, 520.0)
                        .center()
                        .always_on_top(true)
                        .focused(true),
                    )
                    .build();
                    if first_try.is_err() {
                        let retry_app = app.handle().clone();
                        tauri::async_runtime::spawn(async move {
                            for (delay_ms, custom_dir) in webview2_recovery_attempts(
                                &crash_base_dir,
                                "webview2-crash-dialog-fallback",
                            ) {
                                tokio::time::sleep(std::time::Duration::from_millis(delay_ms))
                                    .await;
                                if retry_app.get_webview_window("crash-dialog").is_some() {
                                    return;
                                }
                                let mut b = apply_windows_webview2_browser_args(
                                    WebviewWindowBuilder::new(
                                        &retry_app,
                                        "crash-dialog",
                                        WebviewUrl::App(crash_url.clone().into()),
                                    )
                                    .title(&win_title)
                                    .inner_size(560.0, 620.0)
                                    .min_inner_size(480.0, 520.0)
                                    .center()
                                    .always_on_top(true)
                                    .focused(true),
                                );
                                if let Some(dir) = custom_dir {
                                    let _ = fs::create_dir_all(&dir);
                                    b = b.data_directory(dir);
                                }
                                if b.build().is_ok() {
                                    return;
                                }
                            }
                            retry_app.exit(0);
                        });
                    }
                }
                return Ok(());
            }
            #[cfg(feature = "role-agent")]
            let lan_only_boot = state.agent_backend.is_lan_only_mode();
            #[cfg(not(feature = "role-agent"))]
            let lan_only_boot = false;
            #[cfg(feature = "cloud")]
            {
                let has_cloud_token = state.account.read().ok().is_some_and(|a| {
                    a.access_token
                        .as_deref()
                        .is_some_and(|t| !t.trim().is_empty())
                });
                let private_cloud_enabled = state
                    .standby_sh_config
                    .read()
                    .ok()
                    .is_some_and(|g| g.is_some());
                let skip_official_network_profile_boot = !has_cloud_token && private_cloud_enabled;
                if !lan_only_boot {
                    let boot_cloud_url = state
                        .account
                        .read()
                        .ok()
                        .and_then(|a| a.cloud_url.clone())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
                    let ota_prefetch_dir = state.data_dir.clone();
                    let ota_prefetch_url = commands::official_update_cloud_base_url(&state);
                    ota_updater::spawn_background_ui_ota_prefetch(
                        ota_prefetch_dir,
                        ota_prefetch_url,
                        commands::current_update_platform_slot(),
                    );
                    tauri::async_runtime::spawn(async move {
                        if !skip_official_network_profile_boot {
                            let _ = kuku_remote::refresh_network_profile_from_cloud(&boot_cloud_url)
                                .await;
                        }
                        #[cfg(target_os = "windows")]
                        if !kuku_remote::portable::is_portable_mode()
                            && crate::autostart::is_autostart_enabled()
                        {
                            let _ = crate::autostart::set_autostart_enabled(true);
                        }
                    });
                } else {
                    #[cfg(target_os = "windows")]
                    tauri::async_runtime::spawn(async move {
                        if !kuku_remote::portable::is_portable_mode()
                            && crate::autostart::is_autostart_enabled()
                        {
                            let _ = crate::autostart::set_autostart_enabled(true);
                        }
                    });
                }
            }
            #[cfg(not(feature = "cloud"))]
            {
                let _ = lan_only_boot;
                #[cfg(target_os = "windows")]
                tauri::async_runtime::spawn(async move {
                    if !kuku_remote::portable::is_portable_mode()
                        && crate::autostart::is_autostart_enabled()
                    {
                        let _ = crate::autostart::set_autostart_enabled(true);
                    }
                });
            }
            let ws_port = frame_ws::spawn_frame_ws_server(
                Arc::clone(&state.clients),
                state.frame_ws_tickets.clone(),
            );
            state
                .frame_ws_port
                .store(ws_port, std::sync::atomic::Ordering::SeqCst);
            let auth_pending_app = app.handle().clone();
            kuku_remote::set_auth_pending_notifier(Arc::new(move |notice| {
                if notice.attempt_id.starts_with("mcp-nowait-") {
                    if !notice.credential_accepted && !notice.manual_approval_active {
                        let _ = kuku_remote::cancel_pending_auth(
                            Some(&notice.attempt_id),
                            Some(&notice.host_id),
                        );
                    }
                    return;
                }
                let _ = auth_pending_app.emit("remote-auth-pending", &notice);
            }));
            #[cfg(feature = "role-agent")]
            state.agent_backend.attach_ui_port(tauri_ui_port);

            if !cli_pkgs.is_empty()
                && let Ok(mut q) = state.pending_packages.lock() {
                    q.extend(cli_pkgs);
                }
            #[cfg(not(mobile))]
            let mut hide_main_on_boot = false;
            #[cfg(not(mobile))]
            let fallback_main_data_dir = state.data_dir.clone();
            #[cfg(not(mobile))]
            let health_data_dir = state.data_dir.clone();
            if let Some(req) = cli_launch {
                if req.standalone {
                    #[cfg(not(mobile))]
                    {
                        hide_main_on_boot = true;
                        if let Some(main_win) = app.get_webview_window("main") {
                            let _ = main_win.hide();
                        }
                    }
                    let h = app.handle().clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = spawn_standalone_remote_window(&h, &req);
                    });
                } else if let Ok(mut slot) = state.pending_launch.lock() {
                    *slot = Some(req);
                }
            } else if cli_autostart {
                #[cfg(not(mobile))]
                {
                    #[cfg(feature = "role-agent")]
                    let hide_on_boot =
                        cli_loginwindow_agent || state.agent_backend.silent_autostart();
                    #[cfg(not(feature = "role-agent"))]
                    let hide_on_boot = true;
                    if hide_on_boot {
                        hide_main_on_boot = true;
                        if let Some(main_win) = app.get_webview_window("main") {
                            let _ = main_win.hide();
                        }
                    }
                }
                #[cfg(mobile)]
                let _ = (cli_autostart, cli_loginwindow_agent);
            }
            app.manage(state);
            // Bind KRP 17582 and `/v1/signal` BEFORE initializing MCP HTTP, tray, or heavy WebView2
            // windows so `--handoff` restarts reach session readiness in <250ms.
            if let Some(st) = app.try_state::<RemoteAppState>() {
                #[cfg(not(mobile))]
                if !cli_loginwindow_agent {
                    kuku_remote_backend::keep_awake::restore_from_disk(&st.data_dir);
                }
                if cli_loginwindow_agent {
                    commands::force_start_loginwindow_hosting(&st);
                } else if kuku_remote::portable::portable_allow_host_mode() {
                    commands::try_auto_restore_agent_hosting(&st);
                }
            }
            // Spawn the 6s OTA boot health confirmation BEFORE blocking synchronous WebView2
            // window creation (`try_build_main_window_once`). On slower 8 GiB Windows laptops
            // after OTA, elevated WebView2 cold-start can take 15-25s; spawning here lets a
            // healthy core process confirm boot at +6s while still catching real startup
            // crashes/panics within the first 6s before `confirm_app_boot_healthy` runs
            // (`crash_ec407d25`).
            #[cfg(not(mobile))]
            {
                tauri::async_runtime::spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_secs(6)).await;
                    kuku_remote_backend::ota_rollback::confirm_app_boot_healthy(&health_data_dir);
                });
            }
            #[cfg(not(mobile))]
            if !cli_loginwindow_agent
                && !kuku_remote::portable::is_portable_mode()
                && let Some(st) = app.try_state::<RemoteAppState>() {
                    let eng = mcp::create_gui_mcp_engine(app.handle().clone());
                    let mcp_port = mcp::spawn_mcp_http_server(
                        Arc::clone(&eng),
                        &st.data_dir,
                        kuku_remote::DEFAULT_REMOTE_MCP_PORT,
                    );
                    st.mcp_http_port
                        .store(mcp_port, std::sync::atomic::Ordering::SeqCst);
                    if let Ok(mut g) = st.mcp_engine.lock() {
                        *g = Some(eng);
                    }
                }
            if !cli_loginwindow_agent {
                desktop_tray::setup_desktop_tray(app.handle());
                desktop_tray::refresh_desktop_tray_and_guard(app.handle());
                if let Some(st) = app.try_state::<RemoteAppState>() {
                    let boot_prefs = st
                        .ui_preferences
                        .read()
                        .map(|g| g.clone())
                        .unwrap_or_else(|_| load_ui_preferences(&st.data_dir));
                    boss_key::init(app.handle(), &boot_prefs);
                    boss_key::init_host_disconnect_hotkey(app.handle().clone());
                }
            }
            #[cfg(not(mobile))]
            if !cli_loginwindow_agent {
                if let Some(existing_main) = app.get_webview_window("main") {
                    attach_window_uipi_file_drop(&existing_main);
                } else {
                    let show_main = !hide_main_on_boot;
                    if let Err(err) = try_build_main_window_once(app, show_main, None) {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "webview2.init",
                            &format!(
                                "initial main window creation deferred (transient={}, show={}): {}",
                                is_transient_webview2_init_error(&err),
                                show_main,
                                err
                            ),
                        );
                        tauri::async_runtime::spawn(ensure_main_window_async(
                            app.handle().clone(),
                            show_main,
                            fallback_main_data_dir,
                            true,
                        ));
                    }
                }
                #[cfg(target_os = "macos")]
                if hide_main_on_boot {
                    sync_macos_dock_visibility(app.handle());
                }
            }
            #[cfg(target_os = "ios")]
            {
                unsafe extern "C" {
                    fn kuku_ios_init_clipboard_observer();
                }
                unsafe {
                    kuku_ios_init_clipboard_observer();
                }
            }
            #[cfg(any(target_os = "macos", target_os = "windows"))]
            {
                let mut last_seen_clip_seq = desktop_host::poll_clipboard_seq_probe();
                if last_seen_clip_seq != 0 {
                    let _ = desktop_host::observe_clipboard_seq(last_seen_clip_seq);
                }
                let clip_watcher_app = app.handle().clone();
                tauri::async_runtime::spawn(async move {
                    loop {
                        let has_active_session = clip_watcher_app
                            .try_state::<RemoteAppState>()
                            .map(|st| {
                                let has_client = st
                                    .clients
                                    .lock()
                                    .ok()
                                    .is_some_and(|g| g.values().any(|c| c.is_connected()));
                                #[cfg(feature = "role-agent")]
                                let has_controller = st.agent_backend.has_active_controller_sessions();
                                #[cfg(not(feature = "role-agent"))]
                                let has_controller = false;
                                has_client || has_controller
                            })
                            .unwrap_or(false);
                        let sleep_ms = if has_active_session { 250 } else { 2_500 };
                        tokio::time::sleep(std::time::Duration::from_millis(sleep_ms)).await;
                        tick_local_clipboard_change_watcher(
                            &clip_watcher_app,
                            &mut last_seen_clip_seq,
                        );
                    }
                });
            }
            let watcher_app = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut tick: u32 = 0;
                let mut cloud_nodes_cursor = cloud_commands::CloudNodesWatchCursor::default();
                let mut last_feedback_rev: u64 = 0;
                let mut client_name_revs: std::collections::HashMap<String, u64> =
                    std::collections::HashMap::new();
                loop {
                    tokio::time::sleep(std::time::Duration::from_millis(2_000)).await;
                    tick = tick.wrapping_add(1);
                    if let Some(st) = watcher_app.try_state::<RemoteAppState>() {
                        commands::evict_kicked_remote_hosts(&st, &watcher_app);
                        cloud_commands::tick_cloud_watchers(
                            &st,
                            &watcher_app,
                            tick,
                            &mut cloud_nodes_cursor,
                            &mut last_feedback_rev,
                            &mut client_name_revs,
                        );
                        let wake_file = st.data_dir.join("wake.signal");
                        if wake_file.exists() {
                            let _ = fs::remove_file(&wake_file);
                            let wake_args_file = st.data_dir.join("wake_args.json");
                            if let Ok(raw) = fs::read_to_string(&wake_args_file) {
                                let _ = fs::remove_file(&wake_args_file);
                                if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                                    if let Some(launch_val) = v.get("launch")
                                        && let Ok(req) = serde_json::from_value::<RemoteAppLaunchUri>(
                                            launch_val.clone(),
                                        )
                                    {
                                        if req.standalone {
                                            let _ = spawn_standalone_remote_window(
                                                &watcher_app,
                                                &req,
                                            );
                                        } else {
                                            if let Ok(mut slot) = st.pending_launch.lock() {
                                                *slot = Some(req.clone());
                                            }
                                            let _ = watcher_app.emit("remote-launch-uri", &req);
                                        }
                                    }
                                    if let Some(pkgs) = v.get("packages").and_then(|p| p.as_array())
                                    {
                                        for item in pkgs {
                                            if let Some(p) = item.as_str() {
                                                if let Ok(mut q) = st.pending_packages.lock() {
                                                    q.push(p.to_owned());
                                                }
                                                let _ = watcher_app.emit(
                                                    "remote-package-opened",
                                                    p.to_owned(),
                                                );
                                            }
                                        }
                                    }
                                }
                            }
                            #[cfg(target_os = "macos")]
                            ensure_macos_regular_and_activate(&watcher_app);
                            if boss_key::is_boss_hidden() {
                                let app_for_main = watcher_app.clone();
                                let _ = watcher_app.run_on_main_thread(move || {
                                    boss_key::exit_boss_mode(&app_for_main);
                                });
                            } else {
                                desktop_tray::show_main_window(&watcher_app, None);
                            }
                        }
                    }
                    if tick.is_multiple_of(15)
                        && let Some(st) = watcher_app.try_state::<RemoteAppState>()
                    {
                        st.sweep_expired_transient_maps();
                    }
                    if tick.is_multiple_of(4) {
                        #[cfg(target_os = "macos")]
                        {
                            let has_live_controller = watcher_app
                                .try_state::<RemoteAppState>()
                                .and_then(|st| {
                                    st.clients
                                        .lock()
                                        .ok()
                                        .map(|g| g.values().any(|c| c.is_connected()))
                                })
                                .unwrap_or(false);
                            desktop_host::sync_controller_app_nap_keepawake(has_live_controller);
                        }
                    }
                }
            });
            Ok(())
        });

    macro_rules! build_invoke_handler {
        ($($extra:path),* $(,)?) => {
            tauri::generate_handler![
                commands::get_build_flavor_info,
                commands::set_local_device_name,
            commands::get_account_session,
            cloud_commands::get_cloud_auth_context,
            cloud_commands::get_cloud_auth_captcha,
            cloud_commands::send_cloud_auth_email_code,
            cloud_commands::sign_in_pioneer_account,
            cloud_commands::totp_2fa_status,
            cloud_commands::totp_2fa_setup,
            cloud_commands::totp_2fa_confirm,
            cloud_commands::totp_2fa_verify_step_up,
            cloud_commands::totp_2fa_verify_login,
            cloud_commands::totp_2fa_disable,
            cloud_commands::totp_2fa_regenerate_recovery,
            cloud_commands::totp_2fa_set_policy,
            cloud_commands::list_control_oauth_providers,
            cloud_commands::start_control_app_sso_login,
            cloud_commands::poll_control_app_sso_login,
            cloud_commands::cancel_control_app_sso_login,
            cloud_commands::list_my_oauth_identities,
            cloud_commands::start_oauth_bind_flow,
            cloud_commands::poll_oauth_bind_status,
            cloud_commands::unbind_oauth_provider,
            cloud_commands::start_desktop_qr_login,
            cloud_commands::poll_desktop_qr_login,
            cloud_commands::scan_qr_login_uri,
            cloud_commands::confirm_qr_login_uri,
            cloud_commands::create_device_enroll_token,
            commands::expire_temporary_session,
            cloud_commands::remote_sign_out_desktop_device,
            cloud_commands::rename_mesh_device,
            cloud_commands::refresh_cloud_session,
            cloud_commands::update_account_profile,
            cloud_commands::change_cloud_password,
            cloud_commands::get_ios_webcontent_crash_count,
            cloud_commands::send_account_email_change_code,
            cloud_commands::change_account_email,
            cloud_commands::request_cloud_password_reset,
            cloud_commands::confirm_cloud_password_reset,
            cloud_commands::fetch_app_changelogs,
            cloud_commands::submit_app_feedback,
            cloud_commands::lookup_app_feedback_tickets,
            cloud_commands::followup_app_feedback,
            commands::get_pending_crash_report,
            cloud_commands::submit_anonymous_crash_report,
            commands::dismiss_pending_crash_report,
            commands::relaunch_app,
            commands::record_frontend_fatal_error,
            commands::get_diagnostic_log_snapshot,
            commands::record_diagnostic_event,
            commands::clear_diagnostic_logs,
            commands::export_diagnostic_logs_zip,
            commands::export_remote_host_diagnostic_logs_zip,
            commands::fetch_remote_host_diagnostic_log_summary,
            commands::get_ui_preferences,
            commands::sync_ui_preferences,
            commands::get_boss_key_status,
            commands::set_boss_key_recording,
            commands::trigger_boss_key,
            commands::update_p2p_port_settings,
            commands::get_network_proxy_settings,
            commands::set_network_proxy_settings,
            commands::test_network_proxy,
            cloud_commands::delete_cloud_account,
            commands::sign_out_account,
            cloud_commands::list_cloud_mesh_nodes,
            cloud_commands::refresh_cloud_policy,
            cloud_commands::list_cloud_official_keymap_plans,
            cloud_commands::list_cloud_user_keymap_plans,
            cloud_commands::get_cloud_keymap_plan_content,
            cloud_commands::upsert_cloud_user_keymap_plan,
            cloud_commands::delete_cloud_user_keymap_plan,
            cloud_commands::create_cloud_keymap_share_code,
            cloud_commands::import_cloud_keymap_share_code,
            cloud_commands::connect_cloud_relay_node,
            cloud_commands::list_official_relay_nodes,
            commands::list_self_hosted_relays,
            commands::add_self_hosted_relay,
            commands::update_self_hosted_relay,
            commands::update_self_hosted_relay_link_mode,
            commands::replace_self_hosted_relays,
            commands::export_self_hosted_relay_code,
            commands::import_self_hosted_relay_code,
            commands::get_relay_sync_passphrase,
            commands::set_relay_sync_passphrase,
            commands::get_session_prefs_sync_passphrase,
            commands::set_session_prefs_sync_passphrase,
            commands::remove_self_hosted_relay,
            commands::probe_self_hosted_relay,
            commands::connect_self_hosted_room_node,
            commands::get_private_cloud_config,
            commands::set_private_cloud_config,
            commands::clear_private_cloud_config,
            commands::list_private_cloud_peers,
            commands::connect_private_cloud_peer_id,
            commands::smart_connect_mesh_node,
            commands::probe_direct_endpoints,
            commands::reset_remote_network_stack,
            commands::get_dynamic_network_profile,
            commands::get_local_network_profile_override,
            commands::set_local_network_profile_override,
            cloud_commands::sync_dynamic_network_profile,
            commands::list_saved_bookmarks,
            commands::saved_host_presence,
            commands::remove_saved_bookmark,
            commands::update_saved_host_endpoints,
            commands::reset_host_trust,
            commands::scan_lan_hosts,
            commands::connect_remote_host,
            commands::cancel_pending_direct_connect,
            commands::disconnect_remote_host,
            commands::list_connected_hosts,
            commands::refresh_host_targets,
            commands::control_remote_target,
            commands::subscribe_remote_stream,
            commands::unsubscribe_remote_stream,
            commands::reconnect_host_via_relay,
            commands::handoff_reconnect_host,
            commands::try_silent_upgrade_connection,
            commands::request_remote_keyframe,
            commands::send_remote_video_ack,
            commands::get_remote_frame_ws_port,
            commands::issue_remote_frame_ws_ticket,
            commands::poll_remote_frame,
            commands::list_remote_terminals,
            commands::check_remote_terminal_environment,
            commands::verify_remote_terminal_access,
            commands::open_remote_local_terminal_co_view,
            commands::open_remote_terminal,
            commands::attach_remote_terminal,
            commands::detach_remote_terminal,
            commands::rename_remote_terminal,
            commands::close_remote_terminal,
            commands::write_remote_terminal,
            commands::resize_remote_terminal,
            commands::signal_remote_terminal,
            commands::poll_remote_terminal_output,
            commands::exec_remote_command,
            commands::get_remote_system_telemetry,
            commands::bridge_remote_oauth_callback,
            commands::paste_image_to_remote_terminal,
            commands::set_agent_terminal_and_mcp_options,
            commands::host_power_control,
            commands::wake_remote_device,
            commands::inspect_local_wol_readiness,
            commands::apply_local_wol_os_setup,
            commands::verify_local_wol_availability,
            commands::set_agent_wol_config,
            commands::trigger_custom_power_webhook,
            commands::list_port_mapping_rules,
            commands::upsert_port_mapping_rule,
            commands::delete_port_mapping_rule,
            commands::toggle_port_mapping_rule,
            commands::reorder_port_mapping_rules,
            commands::probe_port_mapping_target,
            commands::pick_free_local_port,
            commands::reconcile_host_port_mappings,
            commands::merge_port_mapping_rules_from_cloud,
            commands::export_port_mapping_sync_snapshot,
            commands::list_ephemeral_tunnels,
            commands::close_ephemeral_tunnel,
            commands::set_agent_port_mapping_options,
            mcp::get_mcp_gateway_status,
            mcp::set_mcp_gateway_enabled,
            mcp::get_mcp_control_states,
            mcp::set_mcp_allow_operate,
            mcp::set_mcp_human_pause,
            commands::get_mcp_audit_recent,
            commands::send_remote_multitouch,
            commands::send_remote_pointer,
            commands::send_remote_wheel,
            commands::send_remote_trackpad_gesture,
            commands::send_remote_gamepad,
            commands::get_gamepad_host_capabilities,
            commands::poll_local_native_gamepad,
            commands::get_gamepad_driver_install_status,
            commands::install_local_gamepad_driver,
            commands::prompt_remote_gamepad_driver_install,
            commands::set_remote_stream_quality,
            commands::set_remote_hybrid_gfx_mode,
            commands::get_host_hybrid_gfx_policy,
            commands::set_host_hybrid_gfx_policy,
            commands::list_host_video_adapters,
            commands::get_host_video_encoder_preference,
            commands::set_host_video_encoder_preference,
            commands::list_remote_display_modes,
            commands::set_remote_display_resolution,
            commands::create_remote_virtual_display,
            commands::remove_remote_virtual_display,
            commands::desktop_unlock_identity,
            commands::desktop_unlock,
            commands::send_remote_key_combo,
            commands::submit_pending_connect_auth,
            commands::cancel_pending_connect_auth,
            commands::set_native_pointer_lock,
            commands::set_native_pointer_speed,
            commands::is_native_relative_delta_active,
            commands::wake_cloud_signal,
            commands::set_native_system_key_capture,
            commands::set_native_trackpad_capture,
            commands::set_window_fullscreen,
            commands::get_window_fullscreen,
            commands::get_window_notch_geometry,
            commands::set_remote_cursor_capture,
            commands::set_remote_host_cursor_hidden,
            commands::release_remote_modifiers,
            commands::set_remote_auto_clipboard,
            commands::set_remote_lock_on_disconnect,
            commands::set_mic_uplink,
            commands::send_mic_uplink_frame,
            commands::get_host_mic_uplink_status,
            commands::set_host_allow_mic_uplink,
            commands::host_mute_mic_uplink,
            commands::poll_remote_live_meta,
            commands::send_remote_domain_event,
            commands::send_remote_nav,
            commands::send_remote_hid_key,
            commands::send_remote_text,
            commands::get_remote_clipboard,
            commands::set_remote_clipboard,
            commands::set_remote_clipboard_image,
            commands::get_remote_clipboard_bundle,
            commands::stage_remote_clipboard_files,
            commands::sync_remote_clipboard_files_to_local,
            commands::resolve_remote_drop_target,
            commands::inspect_remote_active_drag,
            commands::pull_remote_drag_files_to_local,
            commands::start_native_file_drag,
            commands::reveal_local_path_in_folder,
            commands::capture_target_thumbnail,
            commands::capture_target_thumbnail_if_changed,
            commands::list_remote_apps,
            commands::launch_remote_app,
            commands::ensure_remote_app_ready,
            commands::stage_local_package_chunk,
            file_transfer::discard_staged_file,
            file_transfer::control_file_transfer,
            file_transfer::file_transfer_capabilities,
            commands::inspect_local_package,
            commands::install_local_package_to_remote,
            commands::push_local_file_to_remote,
            commands::expand_local_drop_paths,
            commands::list_local_files,
            commands::create_local_dir,
            commands::delete_local_file,
            commands::set_file_transfer_hosts,
            commands::list_remote_files,
            commands::create_remote_dir,
            commands::delete_remote_file,
            commands::pull_remote_file_to_local,
            commands::register_desktop_app_shortcut,
            commands::open_standalone_remote_window,
            commands::open_settings_window,
            commands::open_vm_remote_window,
            commands::get_stage_window_tabs,
            commands::list_open_stage_windows,
            commands::activate_stage_window_tab,
            commands::add_stage_window_tab,
            commands::update_stage_window_tab_target,
            commands::reorder_stage_window_tab,
            commands::close_stage_window_tab,
            commands::detach_stage_tab_to_window,
            commands::merge_stage_tab_into_window,
            commands::merge_all_stage_windows_into_current,
            commands::probe_stage_tab_drop_target,
            commands::cancel_stage_tab_drag,
            commands::complete_stage_tab_drop,
            commands::set_stage_window_viewport_rect,
            commands::route_cross_window_stage_pointer,
            commands::close_current_remote_window,
            commands::list_builtin_keymap_presets,
            commands::get_builtin_keymap_profile,
            commands::take_pending_launch_uri,
            commands::take_pending_package_paths,
            commands::get_agent_host_status,
            commands::stop_all_agent_sessions,
            commands::disconnect_active_agent_sessions,
            commands::begin_mobile_host_antifraud_challenge,
            commands::advance_mobile_host_antifraud_step,
            commands::submit_mobile_host_antifraud_quiz,
            commands::cancel_mobile_host_antifraud_challenge,
            commands::resume_agent_hosting,
            commands::set_agent_host_preferences,
            commands::get_host_totp_status,
            commands::setup_host_totp,
            commands::confirm_host_totp,
            commands::disable_host_totp,
            commands::regenerate_host_totp_recovery,
            commands::set_host_totp_policy,
            commands::show_main_app_window,
            commands::hide_main_app_window,
            commands::toggle_main_app_window,
            commands::is_main_window_visible,
            commands::set_host_guard_collapsed,
            commands::set_host_guard_theme_layout,
            commands::hide_host_guard_for_session,
            commands::move_host_guard_window,
            commands::set_agent_security_pin,
            commands::set_agent_security_options,
            commands::set_agent_only_mode,
            commands::rotate_agent_dynamic_token,
            commands::resolve_incoming_control_approval,
            commands::list_trusted_controllers,
            commands::revoke_trusted_controller,
            commands::clear_trusted_controllers,
            commands::list_security_audit_logs,
            commands::get_desktop_permissions,
            commands::request_desktop_permission,
            commands::open_macos_files_privacy_settings,
            commands::get_macos_prelogin_status,
            commands::get_keep_awake_status,
            commands::set_keep_awake_preferences,
            commands::install_macos_prelogin_service,
            commands::uninstall_macos_prelogin_service,
            commands::trigger_macos_filevault_authrestart,
            commands::get_windows_prelogin_status,
            commands::install_windows_prelogin_service,
            commands::uninstall_windows_prelogin_service,
            commands::get_linux_prelogin_status,
            commands::install_linux_prelogin_service,
            commands::uninstall_linux_prelogin_service,
            commands::set_linux_prefer_drm_capture,
            commands::set_linux_close_portal_on_idle,
            commands::reset_linux_wayland_portal_token,
            commands::get_virtual_display_host_status,
            commands::set_headless_virtual_display_pref,
            commands::prepare_local_virtual_display_driver,
            commands::set_local_virtual_display_active,
            commands::request_mobile_screen_capture,
            commands::open_mobile_permission_wizard,
            commands::set_mobile_system_bar_theme,
            commands::check_mobile_biometric,
            commands::authenticate_mobile_biometric,
            commands::ensure_mobile_camera_permission,
            commands::ensure_mobile_camera_permission_detail,
            commands::open_mobile_app_settings,
            commands::read_local_clipboard_text,
            commands::read_local_clipboard_bundle,
            commands::write_local_clipboard_text,
            commands::write_local_clipboard_files,
            commands::write_local_clipboard_image,
            commands::set_mobile_keep_screen_awake,
            commands::trigger_mobile_haptic,
            commands::decode_qr_rgba_frame,
            commands::set_android_auto_pip_state,
            commands::enter_android_pip_mode,
            commands::is_ios_native_video_underlay_supported,
            commands::set_ios_native_video_state,
            commands::set_ios_native_video_rect,
            commands::set_mobile_screen_orientation,
            commands::set_mobile_immersive_system_bars,
            cloud_commands::check_app_update,
            cloud_commands::force_official_update_check,
            commands::get_app_update_state,
            cloud_commands::download_and_install_app_update,
            commands::check_remote_host_update,
            commands::trigger_remote_host_update,
            commands::confirm_hot_ui_healthy,
            commands::report_hot_ui_boot_failure,
            commands::confirm_app_boot_healthy,
            commands::get_ota_rollback_status,
            commands::rollback_last_hot_update,
            cloud_commands::flush_pending_rollback_feedback,
            cloud_commands::submit_auto_rollback_feedback,
            commands::dismiss_auto_rollback_notice,
            commands::open_external_url,
            cloud_commands::fetch_official_announcements,
            commands::get_piv_runtime_status,
            commands::detect_piv_card,
            commands::unlock_with_piv,
            commands::lock_piv_session,
            cloud_commands::provision_portable_usb,
            cloud_commands::trigger_two_plane_sync,
            commands::get_e2ee_sync_vault_status,
            commands::unlock_or_init_e2ee_sync_vault,
            commands::list_device_ssh_fallbacks,
            commands::get_device_ssh_fallback,
            commands::save_device_ssh_fallback,
            commands::delete_device_ssh_fallback,
            commands::test_device_ssh_fallback,
            commands::open_ssh_fallback_terminal,
            commands::list_ssh_fallback_terminals,
            commands::attach_ssh_fallback_terminal,
            commands::rename_ssh_fallback_terminal,
            commands::close_ssh_fallback_terminal,
            commands::write_ssh_fallback_terminal,
            commands::resize_ssh_fallback_terminal,
            commands::signal_ssh_fallback_terminal,
            commands::poll_ssh_fallback_terminal_output,
            commands::get_plugin_host_snapshot,
            commands::set_plugin_host_state,
            commands::get_plugin_isolated_config,
            commands::save_plugin_isolated_config,
            commands::record_plugin_runtime_fault,
            commands::clear_plugin_runtime_quarantine,
            commands::sync_plugin_revocations_json,
            commands::detect_legacy_disk_plugin_migrations,
            cloud_commands::cloud_plugin_market_api,
            $($extra,)*
            ]
        };
    }
    #[cfg(not(feature = "store-channel"))]
    let builder = builder.invoke_handler(build_invoke_handler!(
        commands::get_hot_ui_boot_descriptor,
        commands::install_plugin_kpk_base64,
    ));
    #[cfg(feature = "store-channel")]
    let builder = builder.invoke_handler(build_invoke_handler!());

    let app = builder
        .build(tauri::generate_context!())
        .expect("failed to build KuKu Remote Tauri application");

    app.run(|app_handle, event| {
        #[cfg(target_os = "macos")]
        match &event {
            tauri::RunEvent::Reopen { .. } => {
                if boss_key::is_boss_hidden() {
                    ensure_macos_regular_and_activate(app_handle);
                    boss_key::exit_boss_mode(app_handle);
                } else if !focus_most_recent_stage_window(app_handle) {
                    desktop_tray::show_main_window(app_handle, None);
                }
            }
            tauri::RunEvent::WindowEvent {
                event: tauri::WindowEvent::Focused(true),
                ..
            } if boss_key::is_boss_hidden() => {
                boss_key::exit_boss_mode(app_handle);
            }
            _ => {}
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if let tauri::RunEvent::Opened { urls } = &event {
            #[cfg(target_os = "macos")]
            if !urls.is_empty() {
                ensure_macos_regular_and_activate(app_handle);
            }
            for url in urls {
                let raw = url.as_str();
                if raw.starts_with("kukuremote://sso-complete") {
                    let _ = app_handle.emit("app-sso-wakeup", ());
                } else if let Some(req) = RemoteAppLaunchUri::parse(raw) {
                    if req.standalone {
                        let _ = spawn_standalone_remote_window(app_handle, &req);
                    } else {
                        if let Ok(mut slot) =
                            app_handle.state::<RemoteAppState>().pending_launch.lock()
                        {
                            *slot = Some(req.clone());
                        }
                        let _ = app_handle.emit("remote-launch-uri", &req);
                    }
                } else if url.scheme() == "file" {
                    let p = percent_decode(url.path());
                    let lower = p.to_ascii_lowercase();
                    if lower.ends_with(".apk") || lower.ends_with(".apks") {
                        if let Ok(mut q) =
                            app_handle.state::<RemoteAppState>().pending_packages.lock()
                        {
                            q.push(p.clone());
                        }
                        let _ = app_handle.emit("remote-package-opened", p);
                    }
                }
            }
        }
        #[cfg(target_os = "ios")]
        if let tauri::RunEvent::ExitRequested { api, .. } = &event {
            // Work around upstream tao iOS bug (`app_state.rs` `events_cleared_transition`
            // drops `waiting_event_handler` without calling `set_state` on `ControlFlow::ExitWithCode`,
            // leaving `AppState.app_state == None` and panicking at line 181 on the next RunLoop wakeup).
            api.prevent_exit();
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let tauri::RunEvent::ExitRequested { api, code, .. } = &event {
            if code.is_none() && !desktop_tray::is_quitting() && !is_crash_dialog_mode() {
                api.prevent_exit();
            } else {
                let _ = crate::desktop_host::set_host_cursor_hidden("all", false);
            }
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if let tauri::RunEvent::Exit = &event {
            flush_all_dirty_stage_window_bounds(app_handle);
            desktop_tray::mark_quitting();
            desktop_host::shutdown_for_process_exit();
            crate::pointer_lock::restore_pointer_lock_unconditional();
            if let Some(st) = app_handle.try_state::<RemoteAppState>() {
                if !kuku_remote::portable::is_read_only_portable() {
                    kuku_proto::mark_clean_process_exit(&st.data_dir);
                }
                kuku_remote_backend::piv_auth::lock_and_zeroize(&st, "process_exit");
            }
            #[cfg(not(target_os = "linux"))]
            let _ = desktop_host::set_privacy_blackout(false);
            desktop_host::restore_all_display_resolutions();
            let _ = crate::desktop_host::set_host_cursor_hidden("all", false);
            #[cfg(target_os = "windows")]
            if let Some(ephemeral_dir) = PORTABLE_EPHEMERAL_WV2_DIR.get() {
                let _ = fs::remove_dir_all(ephemeral_dir);
            }
            #[cfg(target_os = "linux")]
            {
                if let Some(ephemeral_dir) = PORTABLE_EPHEMERAL_XDG_CACHE_DIR.get() {
                    let _ = fs::remove_dir_all(ephemeral_dir);
                }
                if let Some(ephemeral_dir) = PORTABLE_EPHEMERAL_XDG_DATA_DIR.get() {
                    let _ = fs::remove_dir_all(ephemeral_dir);
                }
            }
        }
        #[cfg(not(any(target_os = "macos", target_os = "ios")))]
        let _ = (app_handle, event);
    });
}

#[cfg(target_os = "linux")]
fn probe_linux_gtk_display_ready() -> Result<(), String> {
    use std::ffi::{c_char, c_int, c_void};
    const RTLD_LAZY: c_int = 1;
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }
    type GtkInitCheckFn = unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) -> c_int;

    unsafe {
        let lib = dlopen(c"libgtk-3.so.0".as_ptr(), RTLD_LAZY);
        if lib.is_null() {
            return Ok(());
        }
        let sym = dlsym(lib, c"gtk_init_check".as_ptr());
        if sym.is_null() {
            let _ = dlclose(lib);
            return Ok(());
        }
        let gtk_init_check: GtkInitCheckFn = std::mem::transmute(sym);
        let ok = gtk_init_check(std::ptr::null_mut(), std::ptr::null_mut());
        let _ = dlclose(lib);
        if ok == 0 {
            let display = std::env::var("DISPLAY").unwrap_or_default();
            let wayland = std::env::var("WAYLAND_DISPLAY").unwrap_or_default();
            let xauth = std::env::var("XAUTHORITY").unwrap_or_default();
            return Err(format!(
                "KuKu Remote GUI could not initialize GTK / connect to the desktop display (DISPLAY={display:?}, WAYLAND_DISPLAY={wayland:?}, XAUTHORITY={xauth:?}). Verify your X11/Wayland session and XAUTHORITY permissions, or run `kuku-remote-agent` / `kuku` on headless Linux servers."
            ));
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
fn tick_local_clipboard_change_watcher(app: &AppHandle, last_seen_seq: &mut u64) {
    let seq = desktop_host::poll_clipboard_seq_probe();
    if seq != 0 {
        let _ = desktop_host::observe_clipboard_seq(seq);
    }
    if commands::is_remote_clipboard_write_in_flight() {
        return;
    }
    if seq != 0 && seq != *last_seen_seq {
        *last_seen_seq = seq;
        if !commands::is_last_remote_clipboard_write_seq(seq) {
            let _ = app.emit(
                "local-clipboard-changed",
                commands::LocalClipboardChangedPayload {
                    seq,
                    source_host_id: None,
                    kind: "local",
                },
            );
        }
    }
}

#[cfg(target_os = "windows")]
fn attach_parent_console_on_windows() {
    const ATTACH_PARENT_PROCESS: u32 = 0xFFFF_FFFF;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn AttachConsole(dwProcessId: u32) -> i32;
    }
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
}

#[cfg(any(target_os = "linux", test))]
#[inline]
fn should_disable_linux_webkit_dmabuf(allow_dmabuf: bool, has_user_override: bool) -> bool {
    !allow_dmabuf && !has_user_override
}

#[cfg(any(target_os = "linux", test))]
fn compute_linux_gst_plugin_feature_rank(
    existing: Option<&str>,
    allow_vaapidecodebin: bool,
) -> Option<String> {
    if allow_vaapidecodebin {
        return None;
    }
    if let Some(raw) = existing {
        for entry in raw.split(',') {
            let feature = entry.split(':').next().unwrap_or("").trim();
            if feature.eq_ignore_ascii_case("vaapidecodebin") {
                return None;
            }
        }
        let trimmed = raw.trim().trim_end_matches(|c: char| c == ',' || c.is_ascii_whitespace());
        if trimmed.is_empty() {
            return Some("vaapidecodebin:0".to_owned());
        }
        return Some(format!("{trimmed},vaapidecodebin:0"));
    }
    Some("vaapidecodebin:0".to_owned())
}

#[cfg(any(target_os = "linux", test))]
fn resolve_linux_sudo_x11_env(
    cur_display: Option<&str>,
    cur_xauthority: Option<&str>,
    x0_socket_exists: bool,
    candidate_xauth_paths: &[(&str, bool)],
) -> Vec<(&'static str, String)> {
    let mut updates = Vec::new();
    if cur_display.is_none_or(|s| s.trim().is_empty()) && x0_socket_exists {
        updates.push(("DISPLAY", ":0".to_owned()));
    }
    if cur_xauthority.is_none_or(|s| s.trim().is_empty())
        && let Some((path, _)) = candidate_xauth_paths.iter().find(|(_, exists)| *exists)
    {
        updates.push(("XAUTHORITY", (*path).to_owned()));
    }
    updates
}

#[cfg(any(target_os = "linux", test))]
#[allow(clippy::too_many_arguments)]
fn resolve_linux_session_bus_and_ime_env(
    candidate_runtime_dir: &str,
    runtime_dir_exists: bool,
    bus_socket_exists: bool,
    xdg_runtime_dir: Option<&str>,
    dbus_addr: Option<&str>,
    gtk_im_module: Option<&str>,
    qt_im_module: Option<&str>,
    xmodifiers: Option<&str>,
    has_fcitx_socket: bool,
    has_ibus_bus: bool,
) -> Vec<(&'static str, String)> {
    let mut updates = Vec::new();
    let xdg_present = xdg_runtime_dir.is_some_and(|s| !s.trim().is_empty());
    let eff_runtime = if xdg_present {
        xdg_runtime_dir.unwrap_or("").trim()
    } else {
        candidate_runtime_dir
    };
    if !xdg_present && runtime_dir_exists && !candidate_runtime_dir.is_empty() {
        updates.push(("XDG_RUNTIME_DIR", candidate_runtime_dir.to_owned()));
    }
    if dbus_addr.is_none_or(|s| s.trim().is_empty()) && bus_socket_exists && !eff_runtime.is_empty()
    {
        updates.push((
            "DBUS_SESSION_BUS_ADDRESS",
            format!("unix:path={eff_runtime}/bus"),
        ));
    }
    let gtk_present = gtk_im_module.is_some_and(|s| !s.trim().is_empty());
    if !gtk_present {
        let xmod_lower = xmodifiers.unwrap_or("").to_ascii_lowercase();
        let qt_lower = qt_im_module.unwrap_or("").to_ascii_lowercase();
        let inferred_im = if xmod_lower.contains("fcitx")
            || qt_lower.contains("fcitx")
            || has_fcitx_socket
        {
            Some("fcitx")
        } else if xmod_lower.contains("ibus") || qt_lower.contains("ibus") || has_ibus_bus {
            Some("ibus")
        } else {
            None
        };
        if let Some(im) = inferred_im {
            updates.push(("GTK_IM_MODULE", im.to_owned()));
            if xmodifiers.is_none_or(|s| s.trim().is_empty()) {
                updates.push(("XMODIFIERS", format!("@im={im}")));
            }
        }
    }
    updates
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_build_flavor_exposes_expected_capabilities_and_pioneer_free_policy() {
        let flavor = active_apk_flavor();
        if cfg!(all(feature = "role-controller", feature = "role-agent")) {
            assert_eq!(flavor, AndroidApkFlavor::Full);
            assert_eq!(flavor.application_id(), "com.kukuvm.remote.full");
        } else if cfg!(feature = "role-agent") {
            assert_eq!(flavor, AndroidApkFlavor::Agent);
            assert_eq!(flavor.application_id(), "com.kukuvm.remote.agent");
        } else {
            assert_eq!(flavor, AndroidApkFlavor::Controller);
            assert_eq!(flavor.application_id(), "com.kukuvm.remote");
        }
        let presets = commands::list_builtin_keymap_presets();
        assert_eq!(presets.len(), 5);
        assert!(presets.iter().all(|p| p.binding_count > 0));
    }

    #[test]
    fn webview2_transient_error_classifier_and_recovery_schedule_cover_0x80070490() {
        let reported_panic = "Failed to setup app: runtime error: failed to create webview: WebView2 error: WindowsError(Error { code: HRESULT(0x80070490), message: \"找不到元素。\" })";
        assert!(is_transient_webview2_init_error(reported_panic));
        assert!(is_transient_webview2_init_error(
            "HRESULT(0x800700AA): The requested resource is in use."
        ));
        assert!(!is_transient_webview2_init_error("invalid URL syntax"));

        let base = std::env::temp_dir().join("kuku-wv2-test");
        let plan = webview2_recovery_attempts(&base, "webview2-elevated-fallback");
        assert_eq!(plan.len(), 4);
        assert!(plan[0].1.is_none(), "first retry keeps primary profile");
        assert!(plan[1].1.is_none(), "second retry keeps primary profile");
        assert_eq!(
            plan[2].1.as_deref(),
            Some(base.join("webview2-elevated-fallback").as_path())
        );
        let temp_fallback = plan[3]
            .1
            .as_ref()
            .expect("retry #4 provides temp fallback");
        assert!(temp_fallback.starts_with(std::env::temp_dir()));
        let fallback_name = temp_fallback
            .file_name()
            .and_then(|s| s.to_str())
            .expect("fallback dir name");
        assert!(
            fallback_name.starts_with("kuku-webview2-elevated-fallback-"),
            "unexpected temp fallback name: {fallback_name}"
        );
    }

    #[test]
    fn windows_webview2_user_data_folder_separates_elevation_and_derives_local_from_roaming() {
        assert_eq!(
            select_windows_webview2_profile_folder_name(true, false),
            "webview2-crash-dialog"
        );
        assert_eq!(
            select_windows_webview2_profile_folder_name(true, true),
            "webview2-crash-dialog"
        );
        assert_eq!(
            select_windows_webview2_profile_folder_name(false, true),
            "webview2-elevated"
        );
        assert_eq!(
            select_windows_webview2_profile_folder_name(false, false),
            "webview2-user"
        );

        assert_eq!(
            derive_windows_local_dir_from_roaming_data_dir(Path::new(
                r"C:\Users\fraic\AppData\Roaming\KuKuRemote"
            )),
            Some(PathBuf::from(r"C:\Users\fraic\AppData\Local\KuKuRemote"))
        );
        assert_eq!(
            derive_windows_local_dir_from_roaming_data_dir(Path::new(
                "/Users/fraic/appdata/roaming/KuKuRemote"
            )),
            Some(PathBuf::from("/Users/fraic/appdata/Local/KuKuRemote"))
        );
        assert_eq!(
            derive_windows_local_dir_from_roaming_data_dir(Path::new(
                r"D:\Portable\KuKuRemote\kuku-data"
            )),
            None
        );

        // Simulated Over-The-Shoulder UAC elevation: `boot_data_dir` was forwarded from
        // standard user `fraic`, while `%LOCALAPPDATA%` belongs to `Administrator`.
        let cands = windows_webview2_user_data_candidates(
            Path::new(r"C:\Users\fraic\AppData\Roaming\KuKuRemote"),
            Some(Path::new(r"C:\Users\Administrator\AppData\Local")),
            Path::new(r"C:\Windows\Temp"),
            "webview2-elevated",
            4242,
        );
        assert_eq!(cands.len(), 4);
        assert_eq!(
            cands[0],
            PathBuf::from(r"C:\Users\fraic\AppData\Local\KuKuRemote").join("webview2-elevated")
        );
        assert_eq!(
            cands[1],
            PathBuf::from(r"C:\Users\Administrator\AppData\Local")
                .join("KuKuRemote")
                .join("webview2-elevated")
        );
        assert_eq!(
            cands[2],
            PathBuf::from(r"C:\Users\fraic\AppData\Roaming\KuKuRemote").join("webview2-elevated")
        );
        assert_eq!(
            cands[3],
            PathBuf::from(r"C:\Windows\Temp").join("kuku-webview2-elevated-4242")
        );

        // Standard user run where derived Local matches `%LOCALAPPDATA%\KuKuRemote` must deduplicate.
        let dedup = windows_webview2_user_data_candidates(
            Path::new(r"C:\Users\fraic\AppData\Roaming\KuKuRemote"),
            Some(Path::new(r"C:\Users\fraic\AppData\Local")),
            Path::new(r"C:\Users\fraic\AppData\Local\Temp"),
            "webview2-user",
            100,
        );
        assert_eq!(dedup.len(), 3);
    }

    #[test]
    fn authorized_session_lease_seals_pin_and_supports_peer_code_lookup_and_revocation() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-lease-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let st = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        st.stage_pending_auth_pin(Some("att-1"), Some("host-win-01"), "908172");
        assert!(
            st.take_staged_pending_sealed_pin("host-unrelated-02")
                .is_none(),
            "staged PIN for host-win-01 must NEVER leak to another host"
        );
        let staged = st
            .take_staged_pending_sealed_pin("host-win-01")
            .expect("staged sealed pin");
        assert!(
            staged.starts_with("enc:v1:") && !staged.contains("908172"),
            "staged auth PIN must be AEAD-sealed in memory"
        );

        let peer_code = kuku_proto::derive_peer_code("host-win-01");
        let lease = AuthorizedSessionLease {
            host_id: "host-win-01".to_owned(),
            host_name: "Win Workstation".to_owned(),
            host_platform: "windows".to_owned(),
            direct_addr: Some("192.168.10.50:19850".to_owned()),
            mesh_node: None,
            peer_code: Some(peer_code.clone()),
            host_identity_pubkey_hex: None,
            sealed_session_pin: Some(staged),
            expires_at_ms: kuku_remote::now_epoch_ms().saturating_add(AUTHORIZED_SESSION_LEASE_TTL_MS),
        };
        st.authorized_leases
            .write()
            .unwrap()
            .insert("host-win-01".to_owned(), lease);

        let found_by_id = st
            .lookup_authorized_session_lease("host-win-01")
            .expect("lookup by host_id");
        assert!(
            found_by_id
                .sealed_session_pin
                .as_deref()
                .is_some_and(|s| s.starts_with("enc:v1:") && !s.contains("908172"))
        );
        assert_eq!(st.unseal_lease_pin(&found_by_id).as_deref(), Some("908172"));
        assert!(
            st.lookup_authorized_session_lease("192.168.10.50:19850")
                .is_some(),
            "lookup by direct_addr"
        );
        assert!(
            st.lookup_authorized_session_lease(&peer_code).is_some(),
            "lookup by 9-digit peer_code"
        );

        st.remove_authorized_session_lease("host-win-01");
        assert!(st.lookup_authorized_session_lease("host-win-01").is_none());

        st.record_handoff_grace(
            "host-win-01",
            "tok-handoff-1".to_owned(),
            vec!["127.0.0.1:17582".to_owned()],
            "display-0".to_owned(),
            None,
            15_000,
        );
        assert!(st.is_host_in_handoff_grace("host-win-01"));
        let grace = st.lookup_handoff_grace("host-win-01").expect("handoff grace");
        assert_eq!(grace.handoff_token, "tok-handoff-1");
        assert_eq!(grace.preferred_endpoints, vec!["127.0.0.1:17582"]);
        assert_eq!(grace.monitor_id, "display-0");
        st.clear_handoff_grace("host-win-01");
        assert!(!st.is_host_in_handoff_grace("host-win-01"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_startup_cli_distinguishes_ota_relaunch_handoff_and_relaunch_elevated() {
        let ota = parse_startup_cli_from(&["--ota-relaunch".to_owned(), "--handoff".to_owned()]);
        assert!(ota.ota_relaunch);
        assert!(ota.handoff);
        assert!(!ota.relaunch_elevated);

        let elev = parse_startup_cli_from(&["--relaunch-elevated".to_owned()]);
        assert!(elev.relaunch_elevated);
        assert!(!elev.ota_relaunch);
        assert!(!elev.handoff);

        let portable_mcp = parse_startup_cli_from(&[
            "--portable".to_owned(),
            "--data-dir".to_owned(),
            "/tmp/usb-kuku".to_owned(),
            "--mcp".to_owned(),
        ]);
        assert!(portable_mcp.portable);
        assert_eq!(
            portable_mcp.data_dir.as_deref(),
            Some(Path::new("/tmp/usb-kuku"))
        );
    }

    #[test]
    fn windows_webview2_browser_args_enable_dcomp_by_default_and_deduplicate() {
        let default_args = build_windows_webview2_browser_args(None, false);
        assert_eq!(default_args, WINDOWS_WV2_DEFAULT_BROWSER_ARGS);
        assert_eq!(
            default_args,
            "--autoplay-policy=no-user-gesture-required --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,DCompPresenter --disable-direct-composition-video-overlays"
        );
        assert!(default_args.contains("DCompPresenter"));
        assert!(!default_args.contains("--disable-direct-composition "));
        assert!(!default_args.ends_with("--disable-direct-composition"));
        assert!(default_args.contains("--disable-direct-composition-video-overlays"));

        let deduped = build_windows_webview2_browser_args(
            Some("  --custom-flag=1   --autoplay-policy=no-user-gesture-required  --custom-flag=1 --disable-direct-composition-video-overlays "),
            false,
        );
        assert_eq!(
            deduped,
            "--custom-flag=1 --autoplay-policy=no-user-gesture-required --disable-direct-composition-video-overlays --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection,DCompPresenter"
        );

        let without_dcomp = build_windows_webview2_browser_args(Some("--custom-flag=1"), true);
        assert_eq!(
            without_dcomp,
            format!("--custom-flag=1 {WINDOWS_WV2_NO_DCOMP_BROWSER_ARGS}")
        );
        assert!(without_dcomp.contains("DCompPresenter"));
        assert!(without_dcomp.contains("--disable-direct-composition"));
        assert!(without_dcomp.contains("--disable-direct-composition-video-overlays"));

        // Custom proxy sync: only applied in Custom mode, strips creds, preserves existing flags,
        // and never overrides an existing `--proxy-server` token.
        let direct_proxy = kuku_remote::system_proxy::NetworkProxySettings {
            mode: kuku_remote::system_proxy::NetworkProxyMode::Direct,
            custom_url: "http://127.0.0.1:7890".into(),
            ..Default::default()
        };
        assert_eq!(
            extract_windows_webview2_custom_proxy_arg(&direct_proxy),
            None
        );

        let system_proxy = kuku_remote::system_proxy::NetworkProxySettings {
            mode: kuku_remote::system_proxy::NetworkProxyMode::System,
            custom_url: "http://127.0.0.1:7890".into(),
            ..Default::default()
        };
        assert_eq!(
            extract_windows_webview2_custom_proxy_arg(&system_proxy),
            None
        );

        let custom_proxy = kuku_remote::system_proxy::NetworkProxySettings {
            mode: kuku_remote::system_proxy::NetworkProxyMode::Custom,
            custom_url: "http://alice:secret@127.0.0.1:7890".into(),
            ..Default::default()
        };
        let proxy_flag = extract_windows_webview2_custom_proxy_arg(&custom_proxy)
            .expect("custom proxy flag");
        assert_eq!(proxy_flag, "--proxy-server=http://127.0.0.1:7890");
        assert!(!proxy_flag.contains("secret"));

        let with_proxy = build_windows_webview2_browser_args_with_proxy(
            None,
            false,
            Some(&proxy_flag),
        );
        assert_eq!(
            with_proxy,
            format!("{WINDOWS_WV2_DEFAULT_BROWSER_ARGS} --proxy-server=http://127.0.0.1:7890")
        );

        // Existing `--proxy-server` flag is preserved rather than duplicated
        let already_proxied = build_windows_webview2_browser_args_with_proxy(
            Some("--proxy-server=http://10.0.0.1:8080"),
            false,
            Some(&proxy_flag),
        );
        assert!(already_proxied.contains("--proxy-server=http://10.0.0.1:8080"));
        assert!(!already_proxied.contains("127.0.0.1:7890"));

        // Injection / whitespace / quote guard
        let injected = build_windows_webview2_browser_args_with_proxy(
            None,
            false,
            Some("--proxy-server=http://127.0.0.1:7890 --evil=\"1\""),
        );
        assert_eq!(injected, WINDOWS_WV2_DEFAULT_BROWSER_ARGS);
    }

    #[test]
    fn tauri_conf_main_window_additional_browser_args_match_canonical_constant() {
        let conf: serde_json::Value =
            serde_json::from_str(include_str!("../tauri.conf.json"))
                .expect("valid tauri.conf.json");
        let actual = conf["app"]["windows"][0]["additionalBrowserArgs"]
            .as_str()
            .expect("app.windows[0].additionalBrowserArgs string");
        assert_eq!(actual, WINDOWS_WV2_DEFAULT_BROWSER_ARGS);
    }

    #[test]
    fn created_virtual_displays_tracking_supports_per_target_and_host_teardown() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-vdd-track-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let st = RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        st.record_created_virtual_display("host-a", "display-1");
        st.record_created_virtual_display("host-a", "display-1");
        st.record_created_virtual_display("host-a", "display-2");
        st.record_created_virtual_display("host-b", "display-3");

        assert!(st.take_created_virtual_display("host-a", "display-1"));
        assert!(!st.take_created_virtual_display("host-a", "display-1"));
        assert_eq!(
            st.take_created_virtual_displays_for_host("host-a"),
            vec!["display-2".to_owned()]
        );
        assert!(st.take_created_virtual_displays_for_host("host-a").is_empty());

        st.untrack_created_virtual_display("host-b", "all");
        assert!(st.take_created_virtual_displays_for_host("host-b").is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    fn make_stage_binding(tabs: Vec<(&str, &str, &str)>, active_index: usize) -> StandaloneWindowBinding {
        let mut binding = StandaloneWindowBinding {
            slot_key: String::new(),
            host_id: String::new(),
            target_id: String::new(),
            tabs: tabs
                .into_iter()
                .map(|(h, t, title)| StageTabEntry {
                    host_id: h.to_owned(),
                    target_id: t.to_owned(),
                    title: title.to_owned(),
                })
                .collect(),
            active_index,
            dedicated_slot: false,
            last_focused_seq: 1,
            building: false,
        };
        binding.sync_active_fields();
        binding
    }

    #[test]
    fn stage_tab_ipc_structs_serialize_with_exact_camel_case_contract() {
        let payload = StageWindowTabsPayload {
            window_label: "remote-vm-a-1".to_owned(),
            tabs: vec![StageTabEntry {
                host_id: "h1".to_owned(),
                target_id: "t1".to_owned(),
                title: "Desktop 1".to_owned(),
            }],
            active_index: 0,
            dedicated_slot: false,
        };
        let v = serde_json::to_value(&payload).expect("serialize tabs payload");
        assert_eq!(v["windowLabel"], "remote-vm-a-1");
        assert_eq!(v["activeIndex"], 0);
        assert_eq!(v["dedicatedSlot"], false);
        assert_eq!(v["tabs"][0]["hostId"], "h1");
        assert_eq!(v["tabs"][0]["targetId"], "t1");
        assert_eq!(v["tabs"][0]["title"], "Desktop 1");

        let summary = StageWindowSummary {
            window_label: "remote-vm-a-1".to_owned(),
            active_host_id: "h1".to_owned(),
            active_title: "Desktop 1".to_owned(),
            tabs: payload.tabs.clone(),
            dedicated_slot: false,
        };
        let sv = serde_json::to_value(&summary).expect("serialize summary");
        assert_eq!(sv["windowLabel"], "remote-vm-a-1");
        assert_eq!(sv["activeHostId"], "h1");
        assert_eq!(sv["activeTitle"], "Desktop 1");
        assert_eq!(sv["dedicatedSlot"], false);

        let probe = StageTabDropProbeResult {
            target_window_label: Some("remote-vm-b-2".to_owned()),
            target_window_title: Some("Win 2".to_owned()),
            insert_index: Some(1),
            can_detach: true,
        };
        let pv = serde_json::to_value(&probe).expect("serialize probe");
        assert_eq!(pv["targetWindowLabel"], "remote-vm-b-2");
        assert_eq!(pv["targetWindowTitle"], "Win 2");
        assert_eq!(pv["insertIndex"], 1);
        assert_eq!(pv["canDetach"], true);

        let action = StageTabDropActionResult {
            action: "merged".to_owned(),
            target_window_label: Some("remote-vm-b-2".to_owned()),
        };
        let av = serde_json::to_value(&action).expect("serialize action");
        assert_eq!(av["action"], "merged");
        assert_eq!(av["targetWindowLabel"], "remote-vm-b-2");

        let hover = StageTabMergeHoverEvent {
            active: true,
            source_window_label: Some("remote-vm-a-1".to_owned()),
            host_id: Some("h1".to_owned()),
            title: Some("Desktop 1".to_owned()),
            insert_index: Some(2),
        };
        let hv = serde_json::to_value(&hover).expect("serialize hover");
        assert_eq!(hv["active"], true);
        assert_eq!(hv["sourceWindowLabel"], "remote-vm-a-1");
        assert_eq!(hv["hostId"], "h1");
        assert_eq!(hv["insertIndex"], 2);
    }

    #[test]
    fn stage_tab_activate_update_reorder_and_close_preserve_active_tab_state() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-stage-tabs-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let st = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        {
            let mut wins = st.standalone_windows.lock().unwrap();
            wins.insert(
                "remote-vm-win1".to_owned(),
                make_stage_binding(
                    vec![
                        ("host-1", "disp-1", "Alpha"),
                        ("host-2", "disp-2", "Beta"),
                        ("host-3", "disp-3", "Gamma"),
                    ],
                    1,
                ),
            );
        }

        // Reorder: move index 0 -> 2 while index 1 ("Beta") is active; active becomes index 0.
        let (reordered, title) = st
            .reorder_stage_tab_in_state("remote-vm-win1", 0, 2)
            .expect("reorder");
        assert_eq!(title, "Beta");
        assert_eq!(reordered.active_index, 0);
        assert_eq!(
            reordered.tabs.iter().map(|t| t.host_id.as_str()).collect::<Vec<_>>(),
            vec!["host-2", "host-3", "host-1"]
        );

        // Reorder active tab 0 -> 1; active follows to index 1.
        let (reordered2, title2) = st
            .reorder_stage_tab_in_state("remote-vm-win1", 0, 1)
            .expect("reorder active");
        assert_eq!(title2, "Beta");
        assert_eq!(reordered2.active_index, 1);
        assert_eq!(
            reordered2.tabs.iter().map(|t| t.host_id.as_str()).collect::<Vec<_>>(),
            vec!["host-3", "host-2", "host-1"]
        );

        // Activate host-1 ("Gamma" / "Alpha").
        let (activated, act_title, act_host) = st
            .activate_stage_tab_in_state("remote-vm-win1", "host-1", "disp-1", 42)
            .expect("activate");
        assert_eq!(act_host, "host-1");
        assert_eq!(act_title, "Alpha");
        assert_eq!(activated.active_index, 2);

        // Update target + title on host-1.
        let (updated, upd_title) = st
            .update_stage_tab_target_in_state("remote-vm-win1", "host-1", "vdd-9", Some("Alpha 4K"))
            .expect("update target");
        assert_eq!(upd_title, "Alpha 4K");
        assert_eq!(updated.tabs[2].target_id, "vdd-9");

        // Close non-active tab before active (host-3 at index 0); active shifts from 2 -> 1.
        let rem1 = st
            .remove_stage_tab_in_state("remote-vm-win1", "host-3", None)
            .expect("remove host-3")
            .expect("tab existed");
        assert_eq!(rem1.remaining_count, 2);
        let (next_p, next_title, next_host) = rem1.next_payload.expect("remaining payload");
        assert_eq!(next_p.active_index, 1);
        assert_eq!(next_title, "Alpha 4K");
        assert_eq!(next_host, "host-1");

        // Close active tab (host-1 at index 1); active clamps to 0 ("host-2").
        let rem2 = st
            .remove_stage_tab_in_state("remote-vm-win1", "host-1", None)
            .expect("remove host-1")
            .expect("tab existed");
        assert_eq!(rem2.remaining_count, 1);
        let (next_p2, next_title2, next_host2) = rem2.next_payload.expect("remaining payload");
        assert_eq!(next_p2.active_index, 0);
        assert_eq!(next_title2, "Beta");
        assert_eq!(next_host2, "host-2");

        // Attempting to remove last tab returns remaining_count == 0 without dropping entry yet.
        let rem_last = st
            .remove_stage_tab_in_state("remote-vm-win1", "host-2", None)
            .expect("remove last")
            .expect("last tab");
        assert_eq!(rem_last.remaining_count, 0);
        assert!(rem_last.next_payload.is_none());
        assert!(st.standalone_windows.lock().unwrap().contains_key("remote-vm-win1"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_tab_transfer_and_merge_all_remove_emptied_sources_without_orphans() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-stage-merge-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let st = RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        {
            let mut wins = st.standalone_windows.lock().unwrap();
            let mut w1 = make_stage_binding(vec![("host-a", "t-a", "Host A")], 0);
            w1.last_focused_seq = 10;
            let mut w2 = make_stage_binding(
                vec![("host-b", "t-b", "Host B"), ("host-c", "t-c", "Host C")],
                0,
            );
            w2.last_focused_seq = 20;
            let mut w3_dedicated = make_stage_binding(vec![("host-d", "t-d", "Dedicated D")], 0);
            w3_dedicated.dedicated_slot = true;
            w3_dedicated.last_focused_seq = 30;
            wins.insert("remote-vm-1".to_owned(), w1);
            wins.insert("remote-vm-2".to_owned(), w2);
            wins.insert("remote-vm-3-ded".to_owned(), w3_dedicated);
        }

        // Transferring the only tab from remote-vm-1 into remote-vm-2 at insert_index=1 removes
        // remote-vm-1 from standalone_windows so its subsequent OS window close NEVER disconnects host-a!
        let outcome = st
            .transfer_stage_tab_in_state("remote-vm-1", "host-a", None, "remote-vm-2", Some(1), 50)
            .expect("transfer ok")
            .expect("transfer outcome");
        assert!(outcome.src_emptied);
        assert!(outcome.src_payload.is_none());
        assert_eq!(outcome.dst_payload.active_index, 1);
        assert_eq!(
            outcome
                .dst_payload
                .tabs
                .iter()
                .map(|t| t.host_id.as_str())
                .collect::<Vec<_>>(),
            vec!["host-b", "host-a", "host-c"]
        );
        {
            let wins = st.standalone_windows.lock().unwrap();
            assert!(!wins.contains_key("remote-vm-1"));
            let w2 = wins.get("remote-vm-2").expect("w2 remains");
            assert_eq!(w2.host_id, "host-a");
            assert_eq!(w2.last_focused_seq, 50);
            // Dedicated window cannot be a merge target.
            drop(wins);
            let denied = st
                .transfer_stage_tab_in_state(
                    "remote-vm-2",
                    "host-a",
                    None,
                    "remote-vm-3-ded",
                    None,
                    60,
                )
                .expect("transfer check");
            assert!(denied.is_none());
        }

        // Merge all non-dedicated stage windows into a new window remote-vm-4.
        {
            let mut wins = st.standalone_windows.lock().unwrap();
            let mut w4 = make_stage_binding(
                vec![("host-x", "t-x", "Host X"), ("host-b", "t-b", "Host B Dup")],
                0,
            );
            w4.last_focused_seq = 70;
            wins.insert("remote-vm-4".to_owned(), w4);
        }
        let merged = st
            .merge_all_stage_windows_in_state("remote-vm-4", 80, |_| true)
            .expect("merge all");
        assert_eq!(merged.sources.len(), 1);
        assert_eq!(merged.sources[0].0, "remote-vm-2");
        assert_eq!(merged.dst_payload.active_index, 0);
        assert_eq!(
            merged
                .dst_payload
                .tabs
                .iter()
                .map(|t| t.host_id.as_str())
                .collect::<Vec<_>>(),
            vec!["host-x", "host-b", "host-a", "host-c"]
        );
        let wins = st.standalone_windows.lock().unwrap();
        assert!(!wins.contains_key("remote-vm-2"));
        assert!(wins.contains_key("remote-vm-3-ded"), "dedicated window stays independent");
        assert!(wins.contains_key("remote-vm-4"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stage_window_bounds_resolution_priority_separates_host_and_orientation() {
        let mut store = StageWindowBoundsStore::default();
        assert_eq!(store.resolve(Some("host-a"), false), None);
        assert_eq!(store.resolve(Some("host-a"), true), None);

        assert!(store.record(
            Some("host-a"),
            false,
            SavedStageWindowBounds {
                width: 1440.0,
                height: 860.0,
                x: Some(120),
                y: Some(80),
                maximized: false,
                updated_at_ms: 100,
            },
        ));
        assert!(store.record(
            Some("host-phone-1"),
            true,
            SavedStageWindowBounds {
                width: 500.0,
                height: 900.0,
                x: Some(40),
                y: Some(50),
                maximized: false,
                updated_at_ms: 200,
            },
        ));

        // 1. Exact by_host match wins over global orientation fallback
        let resolved_a = store
            .resolve(Some("host-a"), false)
            .expect("host-a bounds");
        assert_eq!(resolved_a.width, 1440.0);
        assert_eq!(resolved_a.height, 860.0);
        assert_eq!(resolved_a.x, Some(120));
        assert_eq!(resolved_a.y, Some(80));

        // 2. Unseen landscape host falls back to global_landscape, not portrait
        let resolved_unknown_land = store
            .resolve(Some("host-new-pc"), false)
            .expect("global landscape fallback");
        assert_eq!(resolved_unknown_land.width, 1440.0);
        assert_eq!(resolved_unknown_land.height, 860.0);

        // 3. Unseen portrait host falls back to global_portrait, not landscape
        let resolved_unknown_port = store
            .resolve(Some("host-new-phone"), true)
            .expect("global portrait fallback");
        assert_eq!(resolved_unknown_port.width, 500.0);
        assert_eq!(resolved_unknown_port.height, 900.0);

        // 4. Empty host_id falls back to orientation slot
        let resolved_none_port = store
            .resolve(Some("   "), true)
            .expect("blank host_id portrait fallback");
        assert_eq!(resolved_none_port.width, 500.0);
    }

    #[test]
    fn stage_window_bounds_enforces_lru_cap_min_size_work_area_and_json_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-stage-bounds-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        let mut store = StageWindowBoundsStore::default();

        // Degenerate / zero / NaN values are rejected without mutating store
        assert!(!store.record(
            Some("bad-zero"),
            false,
            SavedStageWindowBounds {
                width: 0.0,
                height: 700.0,
                x: None,
                y: None,
                maximized: false,
                updated_at_ms: 1,
            },
        ));
        assert!(!store.record(
            Some("bad-nan"),
            false,
            SavedStageWindowBounds {
                width: f64::NAN,
                height: 700.0,
                x: None,
                y: None,
                maximized: false,
                updated_at_ms: 2,
            },
        ));
        assert!(!store.record(
            Some("bad-tiny"),
            false,
            SavedStageWindowBounds {
                width: 32.0,
                height: 24.0,
                x: None,
                y: None,
                maximized: false,
                updated_at_ms: 3,
            },
        ));
        assert!(store.by_host.is_empty());

        // Sub-minimum valid bounds clamp up to (420.0, 360.0)
        assert!(store.record(
            Some("clamp-min"),
            false,
            SavedStageWindowBounds {
                width: 250.0,
                height: 200.0,
                x: Some(10),
                y: Some(20),
                maximized: false,
                updated_at_ms: 5,
            },
        ));
        let clamped_min = store.resolve(Some("clamp-min"), false).expect("min clamped");
        assert_eq!(clamped_min.width, 420.0);
        assert_eq!(clamped_min.height, 360.0);

        // Insert 135 entries; LRU cap <= 128 evicts oldest updated_at_ms entries
        for i in 1..=135u64 {
            assert!(store.record(
                Some(&format!("host-{i:03}")),
                false,
                SavedStageWindowBounds {
                    width: 1280.0,
                    height: 720.0,
                    x: Some(i as i32),
                    y: Some(20),
                    maximized: false,
                    updated_at_ms: 100 + i,
                },
            ));
        }
        assert_eq!(store.by_host.len(), 128);
        assert!(!store.by_host.contains_key("clamp-min"));
        for evicted in 1..=7 {
            assert!(!store.by_host.contains_key(&format!("host-{evicted:03}")));
        }
        assert!(store.by_host.contains_key("host-008"));
        assert!(store.by_host.contains_key("host-135"));

        // Work area clamping keeps within monitor logical size and >= (420.0, 360.0)
        assert_eq!(
            clamp_logical_size_to_work_area(3000.0, 2000.0, 1440.0, 900.0),
            (1440.0, 900.0)
        );
        assert_eq!(
            clamp_logical_size_to_work_area(100.0, 100.0, 1440.0, 900.0),
            (420.0, 360.0)
        );

        // Atomic JSON save + reload round-trip
        store.save_to_dir(&dir);
        let reloaded = StageWindowBoundsStore::load_from_dir(&dir);
        assert_eq!(reloaded.version, 1);
        assert_eq!(reloaded.by_host.len(), 128);
        assert_eq!(
            reloaded.resolve(Some("host-135"), false),
            store.resolve(Some("host-135"), false)
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn linux_session_bus_and_ime_env_recovers_missing_vars_without_overwriting() {
        assert_eq!(
            resolve_linux_session_bus_and_ime_env(
                "/run/user/1000",
                true,
                true,
                None,
                None,
                None,
                None,
                None,
                true,
                false,
            ),
            vec![
                ("XDG_RUNTIME_DIR", "/run/user/1000".to_owned()),
                ("DBUS_SESSION_BUS_ADDRESS", "unix:path=/run/user/1000/bus".to_owned()),
                ("GTK_IM_MODULE", "fcitx".to_owned()),
                ("XMODIFIERS", "@im=fcitx".to_owned()),
            ]
        );

        assert_eq!(
            resolve_linux_session_bus_and_ime_env(
                "/run/user/1000",
                true,
                true,
                Some("/run/user/1000"),
                Some("unix:path=/tmp/custom-dbus"),
                None,
                None,
                Some("@im=fcitx5"),
                false,
                true,
            ),
            vec![("GTK_IM_MODULE", "fcitx".to_owned())]
        );

        assert_eq!(
            resolve_linux_session_bus_and_ime_env(
                "/run/user/1000",
                true,
                true,
                Some("/run/user/1000"),
                Some("unix:path=/run/user/1000/bus"),
                None,
                Some("ibus"),
                None,
                false,
                false,
            ),
            vec![
                ("GTK_IM_MODULE", "ibus".to_owned()),
                ("XMODIFIERS", "@im=ibus".to_owned()),
            ]
        );

        assert!(
            resolve_linux_session_bus_and_ime_env(
                "/run/user/1000",
                true,
                true,
                Some("/run/user/1000"),
                Some("unix:path=/run/user/1000/bus"),
                Some("fcitx"),
                Some("fcitx"),
                Some("@im=fcitx"),
                true,
                true,
            )
            .is_empty()
        );
    }

    #[test]
    fn linux_webkit_dmabuf_and_sudo_x11_env_helpers_behave_safely() {
        assert!(should_disable_linux_webkit_dmabuf(false, false));
        assert!(!should_disable_linux_webkit_dmabuf(true, false));
        assert!(!should_disable_linux_webkit_dmabuf(false, true));
        assert!(!should_disable_linux_webkit_dmabuf(true, true));

        assert_eq!(
            compute_linux_gst_plugin_feature_rank(None, false),
            Some("vaapidecodebin:0".to_owned())
        );
        assert_eq!(
            compute_linux_gst_plugin_feature_rank(Some("   "), false),
            Some("vaapidecodebin:0".to_owned())
        );
        assert_eq!(
            compute_linux_gst_plugin_feature_rank(Some("vah264dec:256"), false),
            Some("vah264dec:256,vaapidecodebin:0".to_owned())
        );
        assert_eq!(
            compute_linux_gst_plugin_feature_rank(Some("vah264dec:256, "), false),
            Some("vah264dec:256,vaapidecodebin:0".to_owned())
        );
        assert_eq!(
            compute_linux_gst_plugin_feature_rank(Some("vaapidecodebin:256"), false),
            None
        );
        assert_eq!(
            compute_linux_gst_plugin_feature_rank(Some("foo:1,VAAPIDECODEBIN:0"), false),
            None
        );
        assert_eq!(
            compute_linux_gst_plugin_feature_rank(None, true),
            None
        );
        assert_eq!(
            compute_linux_gst_plugin_feature_rank(Some("vah264dec:256"), true),
            None
        );

        assert_eq!(
            resolve_linux_sudo_x11_env(
                None,
                None,
                true,
                &[
                    ("/run/user/1000/gdm/Xauthority", false),
                    ("/home/alice/.Xauthority", true),
                    ("/root/.Xauthority", true),
                ],
            ),
            vec![
                ("DISPLAY", ":0".to_owned()),
                ("XAUTHORITY", "/home/alice/.Xauthority".to_owned()),
            ]
        );
        assert!(
            resolve_linux_sudo_x11_env(
                Some(":1"),
                Some("/tmp/custom-xauth"),
                true,
                &[("/home/alice/.Xauthority", true)],
            )
            .is_empty()
        );
    }
}
