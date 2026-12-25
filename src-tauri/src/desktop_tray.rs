//! Desktop System Tray resident daemon + Always-On-Top Active Remote Control Guard Banner.
//!
//! Ensures desktop `KuKu Remote` (`macOS`, `Windows`, `Linux`):
//! 1. Minimizes cleanly to the OS System Tray / Menu Bar when closing the main window (`X`),
//!    preserving background KRP LAN / Cloud / Private Cloud controlled standby.
//! 2. Displays an unmistakable, non-focus-stealing Always-On-Top floating security banner
//!    (`host-guard-banner`) whenever ≥1 remote controller is connected, showing live controller
//!    identity, elapsed time, real-time behavior, and a 1-click Disconnect button.

use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(not(mobile))]
use std::sync::atomic::AtomicU64;
use tauri::AppHandle;
#[cfg(not(mobile))]
use tauri::{Emitter, Manager, WebviewUrl, WebviewWindowBuilder};

static ALLOW_APP_EXIT: AtomicBool = AtomicBool::new(false);
#[cfg(not(mobile))]
static WAS_GUARD_VISIBLE: AtomicBool = AtomicBool::new(false);
#[cfg(not(mobile))]
static WAS_PENDING_APPROVAL: AtomicBool = AtomicBool::new(false);
#[cfg(not(mobile))]
static WAS_GUARD_EXTRA_CONTROLS: AtomicBool = AtomicBool::new(false);
#[cfg(not(mobile))]
static GUARD_COLLAPSED: AtomicBool = AtomicBool::new(false);
#[cfg(not(mobile))]
static GUARD_HIDDEN_FOR_SESSION: AtomicBool = AtomicBool::new(false);
#[cfg(not(mobile))]
static GUARD_SPAWNING: AtomicBool = AtomicBool::new(false);
#[cfg(not(mobile))]
static LAST_GUARD_WORK_HASH: AtomicU64 = AtomicU64::new(0);
#[cfg(not(mobile))]
static LAST_TRAY_MENU_HASH: AtomicU64 = AtomicU64::new(0);
#[cfg(not(mobile))]
static CUSTOM_GUARD_LOGICAL_POS: std::sync::Mutex<Option<(f64, f64)>> =
    std::sync::Mutex::new(None);
#[cfg(target_os = "linux")]
static LINUX_GUARD_VISIBLE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static LINUX_GUARD_DODGE_ACTIVE: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static LINUX_GUARD_DODGE_LAST_HIT_MS: AtomicU64 = AtomicU64::new(0);
#[cfg(target_os = "linux")]
static LINUX_GUARD_RESTORE_RUNNING: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static LINUX_GUARD_HOME_RECT: std::sync::Mutex<Option<(i32, i32, i32, i32)>> =
    std::sync::Mutex::new(None);
#[cfg(target_os = "linux")]
type LinuxGuardRect = (i32, i32, i32, i32, i32, i32, i32, i32);
#[cfg(target_os = "linux")]
static LINUX_GUARD_RECT: std::sync::Mutex<Option<LinuxGuardRect>> =
    std::sync::Mutex::new(None);
#[cfg(target_os = "linux")]
static LINUX_GUARD_HOOK_REGISTERED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
fn linux_monotonic_ms() -> u64 {
    static START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    START.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

#[cfg(target_os = "linux")]
fn sync_linux_guard_rect(app: &AppHandle, win: &tauri::WebviewWindow) {
    let Ok(pos) = win.outer_position() else {
        if let Ok(mut g) = LINUX_GUARD_RECT.lock() {
            *g = None;
        }
        return;
    };
    let Ok(sz) = win.outer_size() else {
        if let Ok(mut g) = LINUX_GUARD_RECT.lock() {
            *g = None;
        }
        return;
    };
    let Some(m) = win
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| resolve_target_monitor(app))
    else {
        return;
    };
    let work = m.work_area();
    let wl = work.position.x;
    let wt = work.position.y;
    let wr = wl + (work.size.width as i32);
    let wb = wt + (work.size.height as i32);
    let w = (sz.width as i32).max(80);
    let h = (sz.height as i32).max(24);
    LINUX_GUARD_VISIBLE.store(true, Ordering::Release);
    if let Ok(mut g) = LINUX_GUARD_RECT.lock() {
        *g = Some((pos.x, pos.y, w, h, wl, wt, wr, wb));
    }
    if !LINUX_GUARD_DODGE_ACTIVE.load(Ordering::Acquire)
        && let Ok(mut home) = LINUX_GUARD_HOME_RECT.lock()
    {
        *home = Some((pos.x, pos.y, w, h));
    }
}

#[cfg(target_os = "linux")]
fn clear_linux_guard_rect(hidden: bool) {
    if hidden {
        LINUX_GUARD_VISIBLE.store(false, Ordering::Release);
        if let Ok(mut g) = LINUX_GUARD_RECT.lock() {
            *g = None;
        }
    }
    LINUX_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
}

#[cfg(target_os = "linux")]
fn register_linux_guard_dodge_hook(app: &AppHandle) {
    if LINUX_GUARD_HOOK_REGISTERED.swap(true, Ordering::SeqCst) {
        return;
    }
    let app_for_hook = app.clone();
    crate::desktop_host::register_linux_host_guard_dodge_hook(move |sx, sy| {
        if !LINUX_GUARD_VISIBLE.load(Ordering::Acquire) {
            return;
        }
        let now_ms = linux_monotonic_ms();
        if LINUX_GUARD_DODGE_ACTIVE.load(Ordering::Acquire)
            && let Ok(home_g) = LINUX_GUARD_HOME_RECT.lock()
            && let Some((hx, hy, hw, hh)) = *home_g
            && sx >= hx.saturating_sub(16)
            && sx <= hx.saturating_add(hw).saturating_add(16)
            && sy >= hy.saturating_sub(16)
            && sy <= hy.saturating_add(hh).saturating_add(16)
        {
            LINUX_GUARD_DODGE_LAST_HIT_MS.store(now_ms, Ordering::Release);
        }
        let Some((x, y, w, h, wl, wt, wr, wb)) = LINUX_GUARD_RECT.lock().ok().and_then(|g| *g)
        else {
            return;
        };
        if sx < x.saturating_sub(10)
            || sx > x.saturating_add(w).saturating_add(10)
            || sy < y.saturating_sub(10)
            || sy > y.saturating_add(h).saturating_add(10)
        {
            return;
        }
        if !LINUX_GUARD_DODGE_ACTIVE.swap(true, Ordering::AcqRel)
            && let Ok(mut home) = LINUX_GUARD_HOME_RECT.lock()
        {
            *home = Some((x, y, w, h));
        }
        LINUX_GUARD_DODGE_LAST_HIT_MS.store(now_ms, Ordering::Release);
        let (nx, ny) = crate::desktop_host::compute_host_guard_dodge_pos(
            crate::desktop_host::HostGuardWorkRect {
                left: wl,
                top: wt,
                right: wr,
                bottom: wb,
            },
            (x, y),
            (w, h),
            (sx, sy),
        );
        if let Ok(mut g) = LINUX_GUARD_RECT.lock() {
            *g = Some((nx, ny, w, h, wl, wt, wr, wb));
        }
        let app_move = app_for_hook.clone();
        let _ = app_for_hook.run_on_main_thread(move || {
            if let Some(win) = app_move.get_webview_window(HOST_GUARD_WINDOW_LABEL) {
                let _ = win.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
                    nx, ny,
                )));
            }
        });
        if !LINUX_GUARD_RESTORE_RUNNING.swap(true, Ordering::AcqRel) {
            let app_restore = app_for_hook.clone();
            let _ = kuku_remote_backend::thread_guard::spawn_guarded_once(
                "kuku-linux-guard-restore",
                move || {
                    loop {
                        std::thread::sleep(std::time::Duration::from_millis(250));
                        if !LINUX_GUARD_VISIBLE.load(Ordering::Acquire)
                            || !LINUX_GUARD_DODGE_ACTIVE.load(Ordering::Acquire)
                        {
                            LINUX_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
                            break;
                        }
                        let last_hit = LINUX_GUARD_DODGE_LAST_HIT_MS.load(Ordering::Acquire);
                        if linux_monotonic_ms().saturating_sub(last_hit) < 900 {
                            continue;
                        }
                        let Some((hx, hy, hw, hh)) =
                            LINUX_GUARD_HOME_RECT.lock().ok().and_then(|g| *g)
                        else {
                            LINUX_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
                            break;
                        };
                        if let Ok(mut g) = LINUX_GUARD_RECT.lock()
                            && let Some((_, _, _, _, wl, wt, wr, wb)) = *g
                        {
                            *g = Some((hx, hy, hw, hh, wl, wt, wr, wb));
                        }
                        LINUX_GUARD_DODGE_ACTIVE.store(false, Ordering::Release);
                        let app_back = app_restore.clone();
                        let _ = app_restore.run_on_main_thread(move || {
                            if let Some(win) = app_back.get_webview_window(HOST_GUARD_WINDOW_LABEL) {
                                let _ = win.set_position(tauri::Position::Physical(
                                    tauri::PhysicalPosition::new(hx, hy),
                                ));
                            }
                        });
                        break;
                    }
                    LINUX_GUARD_RESTORE_RUNNING.store(false, Ordering::Release);
                },
            );
        }
    });
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn kuku_macos_bump_exclusion_gen();
}

pub fn set_custom_guard_position(pos: Option<(f64, f64)>) {
    #[cfg(mobile)]
    {
        let _ = pos;
    }
    #[cfg(not(mobile))]
    {
        if let Ok(mut guard) = CUSTOM_GUARD_LOGICAL_POS.lock() {
            *guard = pos.filter(|(x, y)| x.is_finite() && y.is_finite());
        }
    }
}

#[cfg(any(not(mobile), test))]
pub(crate) fn should_show_host_guard_banner(
    has_pending_approval: bool,
    active_count: usize,
    all_lan: bool,
    guard_banner_mode: &str,
    mic_uplink_active: bool,
) -> bool {
    if has_pending_approval || mic_uplink_active {
        true
    } else if active_count == 0 {
        false
    } else {
        match guard_banner_mode.trim() {
            "always_silent" => false,
            "always_show" => true,
            _ => !all_lan,
        }
    }
}

#[cfg(not(mobile))]
fn invalidate_tray_menu_cache() {
    LAST_TRAY_MENU_HASH.store(0, Ordering::SeqCst);
}

pub const MAIN_TRAY_ID: &str = "kuku-main-tray";
pub const HOST_GUARD_WINDOW_LABEL: &str = "host-guard-banner";
#[cfg(not(mobile))]
pub(crate) const MENU_ID_CUT_MIC_UPLINK: &str = "tray_cut_mic_uplink";
#[cfg(not(mobile))]
pub(crate) const MENU_ID_TOGGLE_GUARD_BANNER: &str = "tray_toggle_guard_banner";
#[cfg(target_os = "macos")]
pub(crate) const MENU_ID_HIDE_DOCK_WHEN_IN_TRAY: &str = "tray_hide_dock_when_in_tray";
#[cfg(target_os = "macos")]
static HIDE_DOCK_MENU_ITEM: std::sync::Mutex<Option<tauri::menu::CheckMenuItem<tauri::Wry>>> =
    std::sync::Mutex::new(None);

#[cfg(target_os = "macos")]
pub fn set_hide_dock_when_in_tray_checked(checked: bool) {
    if let Ok(guard) = HIDE_DOCK_MENU_ITEM.lock()
        && let Some(ref item) = *guard
    {
        let _ = item.set_checked(checked);
    }
    invalidate_tray_menu_cache();
}
#[cfg(not(mobile))]
pub(crate) const HOST_GUARD_COLLAPSED_EVENT: &str = "host-guard-collapsed-changed";
#[cfg(not(mobile))]
pub(crate) const HOST_GUARD_STYLE_EVENT: &str = "plugin-host-guard-style-updated";

#[derive(Debug, Clone, Copy, Default, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct HostGuardLayoutOverride {
    #[serde(default)]
    pub expanded_width: Option<f64>,
    #[serde(default)]
    pub expanded_height: Option<f64>,
    #[serde(default)]
    pub collapsed_width: Option<f64>,
    #[serde(default)]
    pub collapsed_height: Option<f64>,
    #[serde(default)]
    pub consent_width: Option<f64>,
    #[serde(default)]
    pub consent_height: Option<f64>,
}

static HOST_GUARD_LAYOUT_OVERRIDE: std::sync::Mutex<Option<HostGuardLayoutOverride>> =
    std::sync::Mutex::new(None);

fn clamp_opt_f64(raw: Option<f64>, min: f64, max: f64) -> Option<f64> {
    raw.filter(|v| v.is_finite()).map(|v| v.clamp(min, max))
}

fn sanitize_host_guard_layout_override(raw: HostGuardLayoutOverride) -> HostGuardLayoutOverride {
    HostGuardLayoutOverride {
        expanded_width: clamp_opt_f64(raw.expanded_width, 360.0, 840.0),
        expanded_height: clamp_opt_f64(raw.expanded_height, 44.0, 120.0),
        collapsed_width: clamp_opt_f64(raw.collapsed_width, 136.0, 280.0),
        collapsed_height: clamp_opt_f64(raw.collapsed_height, 30.0, 64.0),
        consent_width: clamp_opt_f64(raw.consent_width, 420.0, 760.0),
        consent_height: clamp_opt_f64(raw.consent_height, 84.0, 160.0),
    }
}

#[cfg(any(not(mobile), test))]
pub(crate) fn resolve_host_guard_layout_with_override(
    has_pending_approval: bool,
    requested_collapsed: bool,
    ov: Option<HostGuardLayoutOverride>,
) -> (bool, f64, f64) {
    let safe = ov.map(sanitize_host_guard_layout_override).unwrap_or_default();
    if has_pending_approval {
        (
            false,
            safe.consent_width.unwrap_or(448.0),
            safe.consent_height.unwrap_or(92.0),
        )
    } else if requested_collapsed {
        (
            true,
            safe.collapsed_width.unwrap_or(164.0),
            safe.collapsed_height.unwrap_or(32.0),
        )
    } else {
        (
            false,
            safe.expanded_width.unwrap_or(428.0),
            safe.expanded_height.unwrap_or(48.0),
        )
    }
}

#[cfg(any(not(mobile), test))]
pub(crate) fn resolve_host_guard_layout(
    has_pending_approval: bool,
    requested_collapsed: bool,
) -> (bool, f64, f64) {
    let ov = HOST_GUARD_LAYOUT_OVERRIDE.lock().ok().and_then(|g| *g);
    resolve_host_guard_layout_with_override(has_pending_approval, requested_collapsed, ov)
}

pub fn set_guard_window_layout_override(app: &AppHandle, layout: Option<HostGuardLayoutOverride>) {
    let sanitized = layout.map(sanitize_host_guard_layout_override);
    if let Ok(mut guard) = HOST_GUARD_LAYOUT_OVERRIDE.lock() {
        *guard = sanitized;
    }
    #[cfg(mobile)]
    {
        let _ = app;
    }
    #[cfg(not(mobile))]
    {
        let _ = app.emit(HOST_GUARD_STYLE_EVENT, ());
        let app_clone = app.clone();
        let _ = app.run_on_main_thread(move || {
            if !WAS_GUARD_VISIBLE.load(Ordering::SeqCst) {
                return;
            }
            let (_show, has_pending, has_extra) = compute_guard_live_state(&app_clone);
            let (_eff, next_w, next_h) = resolve_host_guard_layout_for_state(
                has_pending,
                GUARD_COLLAPSED.load(Ordering::SeqCst),
                has_extra,
            );
            if let Some(win) = app_clone.get_webview_window(HOST_GUARD_WINDOW_LABEL) {
                let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(
                    next_w, next_h,
                )));
                position_guard_window(&app_clone, &win, next_w, next_h);
            }
        });
    }
}

#[cfg(any(not(mobile), test))]
pub(crate) fn resolve_host_guard_layout_for_state(
    has_pending_approval: bool,
    requested_collapsed: bool,
    has_extra_controls: bool,
) -> (bool, f64, f64) {
    if has_extra_controls && !has_pending_approval {
        if requested_collapsed {
            (true, 188.0, 32.0)
        } else {
            (false, 508.0, 48.0)
        }
    } else {
        resolve_host_guard_layout(has_pending_approval, requested_collapsed)
    }
}

#[cfg(not(mobile))]
fn compute_guard_live_state(app: &AppHandle) -> (bool, bool, bool) {
    app.try_state::<crate::RemoteAppState>()
        .map(|st| {
            #[cfg(feature = "role-agent")]
            {
                let v = st.agent_backend.status_view();
                let pend = v.pending_approval.is_some();
                let every_lan = v.active_controllers.iter().all(|c| c.is_lan);
                let has_extra = v.mic_uplink_active
                    || (cfg!(target_os = "macos")
                        && v.supported
                        && (!v.screen_capture_granted || !v.input_control_granted));
                let hidden_for_session = GUARD_HIDDEN_FOR_SESSION.load(Ordering::SeqCst)
                    && !pend
                    && !v.mic_uplink_active;
                let show = !crate::boss_key::is_boss_hidden()
                    && !hidden_for_session
                    && should_show_host_guard_banner(
                        pend,
                        v.active_controllers.len(),
                        every_lan,
                        &v.guard_banner_mode,
                        v.mic_uplink_active,
                    );
                (show, pend, has_extra)
            }
            #[cfg(not(feature = "role-agent"))]
            {
                let _ = st;
                (false, false, false)
            }
        })
        .unwrap_or((false, false, false))
}

pub fn hide_guard_window_for_session(app: &AppHandle) -> bool {
    #[cfg(mobile)]
    {
        let _ = app;
        false
    }
    #[cfg(not(mobile))]
    {
        let blocked = app
            .try_state::<crate::RemoteAppState>()
            .map(|st| {
                #[cfg(feature = "role-agent")]
                {
                    let v = st.agent_backend.status_view();
                    v.active_controllers.is_empty()
                        || v.pending_approval.is_some()
                        || v.mic_uplink_active
                }
                #[cfg(not(feature = "role-agent"))]
                {
                    let _ = st;
                    true
                }
            })
            .unwrap_or(true);
        if blocked {
            return false;
        }
        GUARD_HIDDEN_FOR_SESSION.store(true, Ordering::SeqCst);
        invalidate_tray_menu_cache();
        refresh_desktop_tray_and_guard(app);
        true
    }
}

pub fn is_quitting() -> bool {
    ALLOW_APP_EXIT.load(Ordering::SeqCst)
}

pub fn mark_quitting() {
    ALLOW_APP_EXIT.store(true, Ordering::SeqCst);
}

pub fn request_app_quit(app: &AppHandle) {
    ALLOW_APP_EXIT.store(true, Ordering::SeqCst);
    #[cfg(not(mobile))]
    if let Some(st) = app.try_state::<crate::RemoteAppState>() {
        kuku_remote_backend::keep_awake::shutdown(&st.data_dir);
        if !kuku_remote::portable::is_read_only_portable() {
            kuku_proto::mark_clean_process_exit(&st.data_dir);
        }
        kuku_remote_backend::piv_auth::lock_and_zeroize(&st, "process_exit");
    }
    app.exit(0);
}

pub fn show_main_window(app: &AppHandle, navigate_section: Option<&str>) {
    #[cfg(mobile)]
    {
        let _ = (app, navigate_section);
    }
    #[cfg(not(mobile))]
    {
        #[cfg(target_os = "macos")]
        {
            crate::ensure_macos_regular_and_activate(app);
        }
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.show();
            let _ = win.unminimize();
            let _ = win.set_focus();
            let _ = app.emit(
                "main-window-visibility-changed",
                serde_json::json!({ "visible": true }),
            );
            if let Some(sec) = navigate_section {
                let _ = app.emit("navigate-main-section", sec);
            }
        } else {
            let h = app.clone();
            let sec_owned = navigate_section.map(str::to_owned);
            let base_dir = app
                .try_state::<crate::RemoteAppState>()
                .map(|st| st.data_dir.clone())
                .unwrap_or_else(crate::resolve_remote_data_dir);
            tauri::async_runtime::spawn(async move {
                crate::ensure_main_window_async(h.clone(), true, base_dir, false).await;
                let _ = h.emit(
                    "main-window-visibility-changed",
                    serde_json::json!({ "visible": true }),
                );
                if let Some(sec) = sec_owned {
                    let _ = h.emit("navigate-main-section", sec.as_str());
                    tokio::time::sleep(std::time::Duration::from_millis(350)).await;
                    let _ = h.emit("navigate-main-section", sec.as_str());
                }
            });
        }
    }
}

pub fn hide_main_window(app: &AppHandle, refocus_stage: bool) {
    #[cfg(mobile)]
    {
        let _ = (app, refocus_stage);
    }
    #[cfg(not(mobile))]
    {
        if let Some(win) = app.get_webview_window("main") {
            let _ = win.hide();
        }
        let _ = app.emit(
            "main-window-visibility-changed",
            serde_json::json!({ "visible": false }),
        );
        #[cfg(target_os = "macos")]
        {
            crate::sync_macos_dock_visibility(app);
        }
        if refocus_stage {
            crate::focus_most_recent_stage_window(app);
        }
    }
}

pub fn is_main_window_visible(app: &AppHandle) -> bool {
    #[cfg(mobile)]
    {
        let _ = app;
        false
    }
    #[cfg(not(mobile))]
    {
        app.get_webview_window("main")
            .is_some_and(|w| w.is_visible().unwrap_or(false) && !w.is_minimized().unwrap_or(false))
    }
}

pub fn toggle_main_window(app: &AppHandle, navigate_section: Option<&str>) -> bool {
    if is_main_window_visible(app) {
        hide_main_window(app, true);
        false
    } else {
        show_main_window(app, navigate_section);
        true
    }
}

#[cfg(not(mobile))]
fn build_tray_menu(
    app: &AppHandle,
) -> Result<(tauri::menu::Menu<tauri::Wry>, String), tauri::Error> {
    use tauri::menu::{CheckMenuItemBuilder, MenuBuilder, MenuItemBuilder};

    let (listening, active_count, first_peer, pending_peer, close_to_tray) = app
        .try_state::<crate::RemoteAppState>()
        .map(|st| {
            #[cfg(feature = "role-agent")]
            {
                let view = st.agent_backend.status_view();
                let first = view
                    .active_controllers
                    .first()
                    .map(|c| format!("{} ({})", c.client_name, c.client_platform))
                    .unwrap_or_default();
                let pending = view
                    .pending_approval
                    .as_ref()
                    .map(|p| format!("{} ({})", p.client_name, p.client_platform));
                (
                    view.listening,
                    view.active_controllers.len(),
                    first,
                    pending,
                    view.close_to_tray,
                )
            }
            #[cfg(not(feature = "role-agent"))]
            {
                let _ = st;
                (false, 0usize, String::new(), None::<String>, true)
            }
        })
        .unwrap_or((false, 0, String::new(), None::<String>, true));

    let ui_prefs = app
        .try_state::<crate::RemoteAppState>()
        .map(|st| kuku_remote_backend::ops::get_ui_preferences(&st));
    let locale = crate::tray_i18n::AppLocale::from_tag(
        ui_prefs.as_ref().and_then(|p| p.language.as_deref()),
    );

    let autostart_on = crate::autostart::is_autostart_enabled();
    let keep_awake_on = kuku_remote_backend::keep_awake::is_keep_awake_forced();

    let (status_label, tooltip) = if active_count > 0 {
        (
            crate::tray_i18n::status_active(locale, active_count, &first_peer),
            crate::tray_i18n::tooltip_active(locale, &first_peer),
        )
    } else if let Some(ref req_peer) = pending_peer {
        (
            crate::tray_i18n::status_pending(locale, req_peer),
            crate::tray_i18n::tooltip_pending(locale, req_peer),
        )
    } else if listening {
        (
            crate::tray_i18n::status_listening(locale).to_owned(),
            crate::tray_i18n::tooltip_listening(locale).to_owned(),
        )
    } else {
        (
            crate::tray_i18n::status_stopped(locale).to_owned(),
            crate::tray_i18n::tooltip_stopped(locale).to_owned(),
        )
    };

    let status_item = MenuItemBuilder::with_id("tray_status", status_label)
        .enabled(false)
        .build(app)?;
    let open_item =
        MenuItemBuilder::with_id("tray_open", crate::tray_i18n::open_main(locale)).build(app)?;
    let disconnect_item =
        MenuItemBuilder::with_id("tray_disconnect", crate::tray_i18n::disconnect(locale))
            .enabled(active_count > 0 || pending_peer.is_some())
            .build(app)?;
    let mic_status = app
        .try_state::<crate::RemoteAppState>()
        .map(|st| {
            #[cfg(feature = "role-agent")]
            {
                st.agent_backend.mic_uplink_status_snapshot()
            }
            #[cfg(not(feature = "role-agent"))]
            {
                let _ = st;
                kuku_remote_backend::mic_uplink::MicUplinkHostStatus::default()
            }
        })
        .unwrap_or_default();
    let guard_hidden_now = GUARD_HIDDEN_FOR_SESSION.load(Ordering::SeqCst);
    let toggle_guard_label = if guard_hidden_now {
        crate::tray_i18n::guard_banner_toggle_show(locale)
    } else {
        crate::tray_i18n::guard_banner_toggle_hide(locale)
    };
    let toggle_guard_item =
        MenuItemBuilder::with_id(MENU_ID_TOGGLE_GUARD_BANNER, toggle_guard_label)
            .enabled(
                active_count > 0
                    && (guard_hidden_now || (pending_peer.is_none() && !mic_status.active)),
            )
            .build(app)?;
    let mic_cut_label = if mic_status.active {
        let who = mic_status
            .controller_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| crate::tray_i18n::default_controller(locale));
        crate::tray_i18n::mic_cut(locale, who)
    } else {
        crate::tray_i18n::mic_idle(locale).to_owned()
    };
    let mic_cut_item = MenuItemBuilder::with_id(MENU_ID_CUT_MIC_UPLINK, mic_cut_label)
        .enabled(mic_status.active)
        .build(app)?;
    let toggle_host_label = if listening {
        crate::tray_i18n::host_disable(locale)
    } else {
        crate::tray_i18n::host_enable(locale)
    };
    let toggle_host_item =
        MenuItemBuilder::with_id("tray_toggle_host", toggle_host_label).build(app)?;
    let lock_client_item =
        MenuItemBuilder::with_id("tray_lock_client", crate::tray_i18n::lock_client(locale))
            .build(app)?;
    let settings_item =
        MenuItemBuilder::with_id("tray_settings", crate::tray_i18n::settings(locale)).build(app)?;

    let autostart_item =
        CheckMenuItemBuilder::with_id("tray_autostart", crate::tray_i18n::autostart(locale))
            .checked(autostart_on)
            .build(app)?;
    let keep_awake_item =
        CheckMenuItemBuilder::with_id("tray_keep_awake", crate::tray_i18n::keep_awake(locale))
            .checked(keep_awake_on)
            .build(app)?;
    let boss_label = if crate::boss_key::is_boss_hidden() {
        crate::tray_i18n::boss_restore(locale)
    } else {
        crate::tray_i18n::boss_hide(locale)
    };
    let boss_toggle_item = MenuItemBuilder::with_id("tray_boss_toggle", boss_label).build(app)?;
    let close_tray_item = CheckMenuItemBuilder::with_id(
        "tray_close_to_tray",
        crate::tray_i18n::close_to_tray(locale),
    )
    .checked(close_to_tray)
    .build(app)?;
    #[cfg(target_os = "macos")]
    let hide_dock_item = {
        let hide_dock_on = ui_prefs
            .as_ref()
            .is_some_and(|p| p.hide_dock_when_in_tray);
        let item = CheckMenuItemBuilder::with_id(
            MENU_ID_HIDE_DOCK_WHEN_IN_TRAY,
            crate::tray_i18n::hide_dock(locale),
        )
        .checked(hide_dock_on)
        .build(app)?;
        if let Ok(mut guard) = HIDE_DOCK_MENU_ITEM.lock() {
            *guard = Some(item.clone());
        }
        item
    };
    let quit_item =
        MenuItemBuilder::with_id("tray_quit", crate::tray_i18n::quit(locale)).build(app)?;

    let menu_builder = MenuBuilder::new(app)
        .item(&status_item)
        .separator()
        .item(&open_item)
        .item(&boss_toggle_item)
        .item(&disconnect_item)
        .item(&toggle_guard_item)
        .item(&mic_cut_item)
        .item(&toggle_host_item)
        .item(&lock_client_item)
        .item(&settings_item)
        .separator()
        .item(&autostart_item)
        .item(&keep_awake_item)
        .item(&close_tray_item);
    #[cfg(target_os = "macos")]
    let menu_builder = menu_builder.item(&hide_dock_item);
    let menu = menu_builder.separator().item(&quit_item).build()?;

    Ok((menu, tooltip))
}

#[cfg(target_os = "linux")]
fn linux_appindicator_available() -> bool {
    use std::ffi::{CStr, c_char, c_int, c_void};

    // On Linux (`<dlfcn.h>`), `RTLD_LAZY = 0x00001` and `RTLD_LOCAL = 0` (implicit default).
    const RTLD_LAZY_LOCAL: c_int = 0x00001;

    #[link(name = "dl")]
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    const CANDIDATES: &[&CStr] = &[
        c"libayatana-appindicator3.so.1",
        c"libappindicator3.so.1",
        c"libayatana-appindicator3.so",
        c"libappindicator3.so",
    ];

    for &lib in CANDIDATES {
        let handle = unsafe { dlopen(lib.as_ptr(), RTLD_LAZY_LOCAL) };
        if !handle.is_null() {
            let _ = unsafe { dlclose(handle) };
            return true;
        }
    }
    false
}

#[cfg(target_os = "macos")]
pub(crate) fn macos_tray_template_icon() -> Option<tauri::image::Image<'static>> {
    const TEMPLATE_PNG: &[u8] = include_bytes!("../icons/tray-icon-macos-template.png");
    tauri::image::Image::from_bytes(TEMPLATE_PNG).ok()
}

pub fn setup_desktop_tray(app: &AppHandle) {
    #[cfg(mobile)]
    {
        let _ = app;
    }
    #[cfg(not(mobile))]
    {
        use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

        #[cfg(target_os = "linux")]
        register_linux_guard_dodge_hook(app);

        #[cfg(target_os = "linux")]
        if !linux_appindicator_available() {
            tracing::warn!(
                "Linux system tray disabled: neither libayatana-appindicator3 nor libappindicator3 is installed; continuing without tray icon"
            );
            return;
        }

        let Ok((menu, tooltip)) = build_tray_menu(app) else {
            return;
        };
        let mut builder = TrayIconBuilder::with_id(MAIN_TRAY_ID)
            .menu(&menu)
            .tooltip(tooltip)
            .show_menu_on_left_click(cfg!(target_os = "macos"))
            .on_menu_event(|app_handle, event| match event.id().as_ref() {
                "tray_open" => {
                    if crate::boss_key::is_boss_hidden() {
                        crate::boss_key::exit_boss_mode(app_handle);
                    } else {
                        show_main_window(app_handle, None);
                    }
                }
                "tray_boss_toggle" => {
                    let _ = crate::boss_key::toggle_boss_mode(app_handle);
                }
                "tray_lock_client" => {
                    if crate::boss_key::is_boss_hidden() {
                        crate::boss_key::exit_boss_mode(app_handle);
                    }
                    show_main_window(app_handle, Some("lock-client"));
                }
                "tray_settings" => {
                    if crate::boss_key::is_boss_hidden() {
                        crate::boss_key::exit_boss_mode(app_handle);
                    }
                    show_main_window(app_handle, Some("settings-security"));
                }
                "tray_disconnect" => {
                    if let Some(st) = app_handle.try_state::<crate::RemoteAppState>() {
                        let _ = crate::commands::disconnect_active_agent_sessions_inner(
                            &st,
                            "tray_manual_disconnect",
                        );
                    }
                    invalidate_tray_menu_cache();
                    refresh_desktop_tray_and_guard(app_handle);
                }
                "tray_toggle_host" => {
                    let prompt_enable = app_handle
                        .try_state::<crate::RemoteAppState>()
                        .map(|st| {
                            #[cfg(feature = "role-agent")]
                            {
                                if st.agent_backend.status_view().listening {
                                    let _ = crate::commands::stop_all_agent_sessions_inner(
                                        &st,
                                        "tray_pause_hosting",
                                    );
                                    false
                                } else {
                                    true
                                }
                            }
                            #[cfg(not(feature = "role-agent"))]
                            {
                                let _ = st;
                                false
                            }
                        })
                        .unwrap_or(false);
                    invalidate_tray_menu_cache();
                    refresh_desktop_tray_and_guard(app_handle);
                    if prompt_enable {
                        show_main_window(app_handle, Some("prompt-enable-hosting"));
                    }
                }
                "tray_autostart" => {
                    let next = !crate::autostart::is_autostart_enabled();
                    let _ = crate::autostart::set_autostart_enabled(next);
                    invalidate_tray_menu_cache();
                    refresh_desktop_tray_and_guard(app_handle);
                    let _ = app_handle.emit("agent-host-guard-updated", ());
                }
                "tray_keep_awake" => {
                    if let Some(st) = app_handle.try_state::<crate::RemoteAppState>() {
                        let data_dir = st.data_dir.clone();
                        let next = !kuku_remote_backend::keep_awake::is_keep_awake_forced();
                        let app_clone = app_handle.clone();
                        tauri::async_runtime::spawn_blocking(move || {
                            let status = kuku_remote_backend::keep_awake::set_preferences(
                                &data_dir,
                                Some(next),
                                None,
                            )
                            .unwrap_or_else(|_| {
                                kuku_remote_backend::keep_awake::get_status(&data_dir)
                            });
                            let _ = app_clone.emit("keep-awake-updated", &status);
                            invalidate_tray_menu_cache();
                            refresh_desktop_tray_and_guard(&app_clone);
                        });
                    }
                }
                "tray_close_to_tray" => {
                    if let Some(_st) = app_handle.try_state::<crate::RemoteAppState>() {
                        #[cfg(feature = "role-agent")]
                        {
                            let next = !_st.agent_backend.close_to_tray();
                            _st.agent_backend.set_host_preferences(None, Some(next), None);
                        }
                    }
                    invalidate_tray_menu_cache();
                    refresh_desktop_tray_and_guard(app_handle);
                    let _ = app_handle.emit("agent-host-guard-updated", ());
                }
                #[cfg(target_os = "macos")]
                MENU_ID_HIDE_DOCK_WHEN_IN_TRAY => {
                    if let Some(st) = app_handle.try_state::<crate::RemoteAppState>() {
                        let next =
                            !kuku_remote_backend::ops::get_ui_preferences(&st).hide_dock_when_in_tray;
                        let saved = kuku_remote_backend::ops::sync_ui_preferences_patch(
                            kuku_remote_backend::UiPreferencesPatch {
                                hide_dock_when_in_tray: Some(next),
                                ..Default::default()
                            },
                            &st,
                        );
                        set_hide_dock_when_in_tray_checked(saved.hide_dock_when_in_tray);
                        crate::sync_macos_dock_visibility(app_handle);
                    }
                    invalidate_tray_menu_cache();
                    refresh_desktop_tray_and_guard(app_handle);
                }
                MENU_ID_TOGGLE_GUARD_BANNER => {
                    let was_hidden = GUARD_HIDDEN_FOR_SESSION.load(Ordering::SeqCst);
                    if was_hidden {
                        GUARD_HIDDEN_FOR_SESSION.store(false, Ordering::SeqCst);
                        invalidate_tray_menu_cache();
                        refresh_desktop_tray_and_guard(app_handle);
                    } else {
                        let _ = hide_guard_window_for_session(app_handle);
                    }
                }
                MENU_ID_CUT_MIC_UPLINK => {
                    if let Some(_st) = app_handle.try_state::<crate::RemoteAppState>() {
                        #[cfg(feature = "role-agent")]
                        {
                            _st.agent_backend
                                .host_mute_mic_uplink_now(Some("host_tray_mute"));
                        }
                    }
                    invalidate_tray_menu_cache();
                    refresh_desktop_tray_and_guard(app_handle);
                    let _ = app_handle.emit("agent-host-guard-updated", ());
                }
                "tray_quit" => {
                    request_app_quit(app_handle);
                }
                _ => {}
            })
            .on_tray_icon_event(|tray, event| {
                if !cfg!(target_os = "macos")
                    && let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                {
                    if crate::boss_key::is_boss_hidden() {
                        crate::boss_key::exit_boss_mode(tray.app_handle());
                    } else {
                        show_main_window(tray.app_handle(), None);
                    }
                }
            });

        #[cfg(target_os = "macos")]
        {
            if let Some(icon) = macos_tray_template_icon() {
                builder = builder.icon(icon).icon_as_template(true);
            } else if let Some(icon) = app.default_window_icon().cloned() {
                builder = builder.icon(icon);
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            if let Some(icon) = app.default_window_icon().cloned() {
                builder = builder.icon(icon);
            }
        }
        #[cfg(target_os = "linux")]
        {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| builder.build(app))) {
                Ok(Ok(_)) => {}
                Ok(Err(err)) => {
                    tracing::warn!(
                        %err,
                        "Linux system tray initialization failed; continuing without tray icon"
                    );
                }
                Err(_) => {
                    tracing::warn!(
                        "Linux system tray initialization panicked (missing/broken appindicator library); continuing without tray icon"
                    );
                }
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = builder.build(app);
        }
    }
}

pub fn refresh_desktop_tray_and_guard(app: &AppHandle) {
    #[cfg(mobile)]
    {
        let _ = app;
    }
    #[cfg(not(mobile))]
    {
        let app_clone = app.clone();
        let _ = app.run_on_main_thread(move || {
            let (
                listening,
                active_count,
                has_pending_approval,
                pending_peer,
                first_peer,
                close_to_tray,
                all_lan,
                guard_banner_mode,
                mic_uplink_active,
                mic_uplink_controller_name,
                has_extra_controls,
            ) = app_clone
                .try_state::<crate::RemoteAppState>()
                .map(|st| {
                    #[cfg(feature = "role-agent")]
                    {
                        let view = st.agent_backend.status_view();
                        let first = view
                            .active_controllers
                            .first()
                            .map(|c| format!("{} ({})", c.client_name, c.client_platform))
                            .unwrap_or_default();
                        let pending = view
                            .pending_approval
                            .as_ref()
                            .map(|p| format!("{} ({})", p.client_name, p.client_platform))
                            .unwrap_or_default();
                        let every_lan = view.active_controllers.iter().all(|c| c.is_lan);
                        let has_extra = view.mic_uplink_active
                            || (cfg!(target_os = "macos")
                                && view.supported
                                && (!view.screen_capture_granted || !view.input_control_granted));
                        (
                            !st.agent_backend.is_shield_paused()
                                && st.agent_backend.krp_port() > 0,
                            view.active_controllers.len(),
                            view.pending_approval.is_some(),
                            pending,
                            first,
                            view.close_to_tray,
                            every_lan,
                            view.guard_banner_mode,
                            view.mic_uplink_active,
                            view.mic_uplink_controller_name.unwrap_or_default(),
                            has_extra,
                        )
                    }
                    #[cfg(not(feature = "role-agent"))]
                    {
                        let _ = st;
                        (
                            false,
                            0usize,
                            false,
                            String::new(),
                            String::new(),
                            true,
                            true,
                            "lan_silent".to_owned(),
                            false,
                            String::new(),
                            false,
                        )
                    }
                })
                .unwrap_or((
                    false,
                    0,
                    false,
                    String::new(),
                    String::new(),
                    true,
                    true,
                    "lan_silent".to_owned(),
                    false,
                    String::new(),
                    false,
                ));

            if active_count == 0 && !has_pending_approval {
                GUARD_HIDDEN_FOR_SESSION.store(false, Ordering::SeqCst);
            }

            let autostart_on = crate::autostart::is_autostart_enabled();
            let keep_awake_on = kuku_remote_backend::keep_awake::is_keep_awake_forced();
            let boss_hidden = crate::boss_key::is_boss_hidden();
            let ui_prefs = app_clone
                .try_state::<crate::RemoteAppState>()
                .map(|st| kuku_remote_backend::ops::get_ui_preferences(&st));
            let locale = crate::tray_i18n::AppLocale::from_tag(
                ui_prefs.as_ref().and_then(|p| p.language.as_deref()),
            );
            #[cfg(target_os = "macos")]
            let hide_dock_on = ui_prefs
                .as_ref()
                .is_some_and(|p| p.hide_dock_when_in_tray);

            let tray_hash = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                listening.hash(&mut h);
                active_count.hash(&mut h);
                has_pending_approval.hash(&mut h);
                pending_peer.hash(&mut h);
                first_peer.hash(&mut h);
                close_to_tray.hash(&mut h);
                autostart_on.hash(&mut h);
                keep_awake_on.hash(&mut h);
                boss_hidden.hash(&mut h);
                let guard_hidden_hash = GUARD_HIDDEN_FOR_SESSION.load(Ordering::SeqCst);
                guard_hidden_hash.hash(&mut h);
                mic_uplink_active.hash(&mut h);
                mic_uplink_controller_name.hash(&mut h);
                locale.code().hash(&mut h);
                #[cfg(target_os = "macos")]
                {
                    hide_dock_on.hash(&mut h);
                }
                h.finish().max(1)
            };
            let prev_tray_hash = LAST_TRAY_MENU_HASH.swap(tray_hash, Ordering::SeqCst);
            if prev_tray_hash != tray_hash
                && let Some(tray) = app_clone.tray_by_id(MAIN_TRAY_ID)
                && let Ok((menu, tooltip)) = build_tray_menu(&app_clone)
            {
                let _ = tray.set_menu(Some(menu));
                let _ = tray.set_tooltip(Some(tooltip));
                #[cfg(target_os = "macos")]
                {
                    let title = if active_count > 0 {
                        crate::tray_i18n::badge_controlling(locale)
                    } else if has_pending_approval {
                        crate::tray_i18n::badge_pending(locale)
                    } else {
                        ""
                    };
                    let _ = tray.set_title(Some(title));
                }
            }

            crate::desktop_host::sync_host_power_keepawake(listening, active_count);
            crate::boss_key::set_host_disconnect_hotkey_armed(active_count > 0);
            let _ = app_clone.emit("agent-host-guard-updated", ());

            let hidden_for_session =
                GUARD_HIDDEN_FOR_SESSION.load(Ordering::SeqCst)
                    && !has_pending_approval
                    && !mic_uplink_active;
            let should_show_guard = !boss_hidden
                && !hidden_for_session
                && should_show_host_guard_banner(
                    has_pending_approval,
                    active_count,
                    all_lan,
                    &guard_banner_mode,
                    mic_uplink_active,
                );
            if should_show_guard {
                if has_pending_approval && GUARD_COLLAPSED.swap(false, Ordering::SeqCst) {
                    let _ = app_clone.emit(HOST_GUARD_COLLAPSED_EVENT, false);
                }
                let (effective_collapsed, target_w, target_h) = resolve_host_guard_layout_for_state(
                    has_pending_approval,
                    GUARD_COLLAPSED.load(Ordering::SeqCst),
                    has_extra_controls,
                );
                let cur_work_hash = current_primary_work_hash(&app_clone);
                let session_just_started = !WAS_GUARD_VISIBLE.swap(true, Ordering::SeqCst);
                let pending_changed =
                    WAS_PENDING_APPROVAL.swap(has_pending_approval, Ordering::SeqCst)
                        != has_pending_approval;
                let extra_changed =
                    WAS_GUARD_EXTRA_CONTROLS.swap(has_extra_controls, Ordering::SeqCst)
                        != has_extra_controls;
                let display_changed =
                    LAST_GUARD_WORK_HASH.swap(cur_work_hash, Ordering::SeqCst) != cur_work_hash;

                if let Some(win) = app_clone.get_webview_window(HOST_GUARD_WINDOW_LABEL) {
                    // Only reposition/resize/show when visibility, pending-approval state, extra
                    // controls (mic / macOS permission warning), or display bounds changed; calling
                    // `win.show()` / `set_always_on_top` on routine mouse-click activity updates
                    // steals Win32 activation (`WM_CAPTURECHANGED`) and aborts drags!
                    if session_just_started || pending_changed || extra_changed || display_changed {
                        let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(
                            target_w, target_h,
                        )));
                        position_guard_window(&app_clone, &win, target_w, target_h);
                        let _ = win.set_always_on_top(true);
                        let _ = win.show();
                        #[cfg(target_os = "macos")]
                        unsafe {
                            kuku_macos_bump_exclusion_gen();
                        }
                        #[cfg(target_os = "windows")]
                        if let Ok(hwnd) = win.hwnd() {
                            let raw_hwnd = hwnd.0 as isize;
                            crate::desktop_host::platform::register_host_guard_hwnd(raw_hwnd);
                            let _ = crate::desktop_host::exclude_hwnd_from_capture(raw_hwnd);
                            let _ = crate::desktop_host::set_win_window_rounded_corners(raw_hwnd);
                        }
                        if session_just_started || pending_changed {
                            let _ = app_clone.emit(HOST_GUARD_COLLAPSED_EVENT, effective_collapsed);
                        }
                    }
                } else if !GUARD_SPAWNING.swap(true, Ordering::SeqCst) {
                    // CRITICAL: Never call `WebviewWindowBuilder::build()` synchronously on the
                    // Windows STA main thread — Tauri's `create_webview` sends to the main event
                    // loop and blocks on `rx.recv()`, which deadlocks WebView2 on Windows!
                    let spawn_app = app_clone.clone();
                    tauri::async_runtime::spawn(async move {
                        if let Some(existing) = spawn_app.get_webview_window(HOST_GUARD_WINDOW_LABEL)
                        {
                            GUARD_SPAWNING.store(false, Ordering::SeqCst);
                            let (live_show, live_pending, live_extra) =
                                compute_guard_live_state(&spawn_app);
                            if !live_show {
                                WAS_GUARD_VISIBLE.store(false, Ordering::SeqCst);
                                WAS_PENDING_APPROVAL.store(false, Ordering::SeqCst);
                                WAS_GUARD_EXTRA_CONTROLS.store(false, Ordering::SeqCst);
                                crate::desktop_host::clear_host_guard_dodge_state();
                                #[cfg(target_os = "windows")]
                                crate::desktop_host::platform::register_host_guard_hwnd(0);
                                #[cfg(target_os = "linux")]
                                clear_linux_guard_rect(true);
                                let _ = existing.destroy();
                                #[cfg(target_os = "macos")]
                                unsafe {
                                    kuku_macos_bump_exclusion_gen();
                                }
                                let _ = spawn_app.emit(
                                    HOST_GUARD_COLLAPSED_EVENT,
                                    GUARD_COLLAPSED.load(Ordering::SeqCst),
                                );
                                return;
                            }
                            let (live_collapsed, live_w, live_h) =
                                resolve_host_guard_layout_for_state(
                                    live_pending,
                                    GUARD_COLLAPSED.load(Ordering::SeqCst),
                                    live_extra,
                                );
                            WAS_PENDING_APPROVAL.store(live_pending, Ordering::SeqCst);
                            WAS_GUARD_EXTRA_CONTROLS.store(live_extra, Ordering::SeqCst);
                            let _ = existing.set_size(tauri::Size::Logical(
                                tauri::LogicalSize::new(live_w, live_h),
                            ));
                            position_guard_window(&spawn_app, &existing, live_w, live_h);
                            let _ = existing.set_always_on_top(true);
                            let _ = existing.show();
                            #[cfg(target_os = "macos")]
                            unsafe {
                                kuku_macos_bump_exclusion_gen();
                            }
                            #[cfg(target_os = "windows")]
                            if let Ok(hwnd) = existing.hwnd() {
                                let raw_hwnd = hwnd.0 as isize;
                                crate::desktop_host::platform::register_host_guard_hwnd(raw_hwnd);
                                let _ = crate::desktop_host::exclude_hwnd_from_capture(raw_hwnd);
                                let _ = crate::desktop_host::set_win_window_rounded_corners(raw_hwnd);
                            }
                            let _ = spawn_app.emit(HOST_GUARD_COLLAPSED_EVENT, live_collapsed);
                            return;
                        }
                        let guard_url = if effective_collapsed {
                            "index.html?view=host-guard&collapsed=1"
                        } else {
                            "index.html?view=host-guard"
                        };
                        let built = crate::apply_windows_webview2_browser_args(
                            WebviewWindowBuilder::new(
                                &spawn_app,
                                HOST_GUARD_WINDOW_LABEL,
                                WebviewUrl::App(guard_url.into()),
                            )
                            .title(crate::tray_i18n::host_guard_title(crate::tray_i18n::AppLocale::from_tag(spawn_app.try_state::<crate::RemoteAppState>().and_then(|st| kuku_remote_backend::ops::get_ui_preferences(&st).language).as_deref())))
                            .inner_size(target_w, target_h)
                            .visible(false)
                            .decorations(false)
                            .shadow(true)
                            .transparent(false)
                            .background_color(tauri::window::Color(255, 255, 255, 255))
                            .always_on_top(true)
                            .resizable(false)
                            .skip_taskbar(true)
                            .focused(false)
                            .focusable(false)
                            .visible_on_all_workspaces(true),
                        )
                        .build();
                        GUARD_SPAWNING.store(false, Ordering::SeqCst);
                        if let Ok(win) = built {
                            let (live_show, live_pending, live_extra) =
                                compute_guard_live_state(&spawn_app);
                            if !live_show {
                                WAS_GUARD_VISIBLE.store(false, Ordering::SeqCst);
                                WAS_PENDING_APPROVAL.store(false, Ordering::SeqCst);
                                WAS_GUARD_EXTRA_CONTROLS.store(false, Ordering::SeqCst);
                                crate::desktop_host::clear_host_guard_dodge_state();
                                #[cfg(target_os = "windows")]
                                crate::desktop_host::platform::register_host_guard_hwnd(0);
                                #[cfg(target_os = "linux")]
                                clear_linux_guard_rect(true);
                                let _ = win.destroy();
                                #[cfg(target_os = "macos")]
                                unsafe {
                                    kuku_macos_bump_exclusion_gen();
                                }
                                let _ = spawn_app.emit(
                                    HOST_GUARD_COLLAPSED_EVENT,
                                    GUARD_COLLAPSED.load(Ordering::SeqCst),
                                );
                                return;
                            }
                            let (live_collapsed, live_w, live_h) =
                                resolve_host_guard_layout_for_state(
                                    live_pending,
                                    GUARD_COLLAPSED.load(Ordering::SeqCst),
                                    live_extra,
                                );
                            WAS_PENDING_APPROVAL.store(live_pending, Ordering::SeqCst);
                            WAS_GUARD_EXTRA_CONTROLS.store(live_extra, Ordering::SeqCst);
                            let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(
                                live_w, live_h,
                            )));
                            position_guard_window(&spawn_app, &win, live_w, live_h);
                            let _ = win.set_always_on_top(true);
                            let _ = win.show();
                            #[cfg(target_os = "macos")]
                            unsafe {
                                kuku_macos_bump_exclusion_gen();
                            }
                            #[cfg(target_os = "windows")]
                            if let Ok(hwnd) = win.hwnd() {
                                let raw_hwnd = hwnd.0 as isize;
                                crate::desktop_host::platform::register_host_guard_hwnd(raw_hwnd);
                                let _ = crate::desktop_host::exclude_hwnd_from_capture(raw_hwnd);
                                let _ = crate::desktop_host::set_win_window_rounded_corners(raw_hwnd);
                            }
                            let _ = spawn_app.emit(HOST_GUARD_COLLAPSED_EVENT, live_collapsed);
                        }
                    });
                }
            } else {
                let was_visible = WAS_GUARD_VISIBLE.swap(false, Ordering::SeqCst);
                WAS_PENDING_APPROVAL.store(false, Ordering::SeqCst);
                WAS_GUARD_EXTRA_CONTROLS.store(false, Ordering::SeqCst);
                crate::desktop_host::clear_host_guard_dodge_state();
                #[cfg(target_os = "windows")]
                crate::desktop_host::platform::register_host_guard_hwnd(0);
                #[cfg(target_os = "linux")]
                clear_linux_guard_rect(true);
                if let Some(win) = app_clone.get_webview_window(HOST_GUARD_WINDOW_LABEL) {
                    let _ = win.destroy();
                    #[cfg(target_os = "macos")]
                    unsafe {
                        kuku_macos_bump_exclusion_gen();
                    }
                }
                if was_visible {
                    let _ = app_clone.emit(
                        HOST_GUARD_COLLAPSED_EVENT,
                        GUARD_COLLAPSED.load(Ordering::SeqCst),
                    );
                }
            }
        });
    }
}

#[cfg(not(mobile))]
fn resolve_target_monitor(app: &AppHandle) -> Option<tauri::Monitor> {
    app.primary_monitor()
        .ok()
        .flatten()
        .or_else(|| app.available_monitors().ok().and_then(|v| v.into_iter().next()))
}

#[cfg(not(mobile))]
fn current_primary_work_hash(app: &AppHandle) -> u64 {
    let Some(m) = resolve_target_monitor(app) else {
        return 0;
    };
    let w = m.work_area();
    let scale_milli = (m.scale_factor() * 1000.0).round() as u64;
    let raw = ((w.size.width as u64) << 40)
        ^ ((w.size.height as u64) << 24)
        ^ (((w.position.x as i64 as u64) & 0xFFFF) << 12)
        ^ ((w.position.y as i64 as u64) & 0xFFFF)
        ^ (scale_milli << 52);
    raw.max(1)
}

#[cfg(any(not(mobile), test))]
pub(crate) fn compute_default_guard_top_right_position(
    (work_left, work_top, work_right, work_bottom): (i32, i32, i32, i32),
    (win_w, win_h): (i32, i32),
    scale: f64,
    _is_macos: bool,
) -> (i32, i32) {
    let scale = scale.max(0.5);
    let margin_x = (16.0 * scale).round() as i32;
    // Leave top-right ~44pt/dp below maximized browser tab bars and window caption buttons across
    // macOS, Windows, and Linux so routine tab/close clicks never collide with the floating banner.
    let top_margin = (44.0 * scale).round() as i32;
    let min_x = work_left + (8.0 * scale).round() as i32;
    let min_y = work_top + (8.0 * scale).round() as i32;
    let max_y = (work_bottom - win_h - (8.0 * scale).round() as i32).max(min_y);
    let bx = (work_right - win_w - margin_x).max(min_x);
    let by = (work_top + top_margin).clamp(min_y, max_y);
    (bx, by)
}

#[cfg(not(mobile))]
fn position_guard_window(
    app: &AppHandle,
    win: &tauri::WebviewWindow,
    target_logical_w: f64,
    target_logical_h: f64,
) {
    let Some(m) = win
        .current_monitor()
        .ok()
        .flatten()
        .or_else(|| resolve_target_monitor(app))
    else {
        return;
    };
    let work = m.work_area();
    let scale = m.scale_factor().max(0.5);
    let win_w = if target_logical_w >= 80.0 {
        (target_logical_w * scale).round() as i32
    } else {
        win.outer_size()
            .ok()
            .filter(|s| s.width >= 80)
            .map(|s| s.width as i32)
            .unwrap_or_else(|| (540.0 * scale).round() as i32)
    };
    let win_h = if target_logical_h >= 24.0 {
        (target_logical_h * scale).round() as i32
    } else {
        win.outer_size()
            .ok()
            .filter(|s| s.height >= 24)
            .map(|s| s.height as i32)
            .unwrap_or_else(|| (58.0 * scale).round() as i32)
    };
    let work_left = work.position.x;
    let work_top = work.position.y;
    let work_right = work.position.x + (work.size.width as i32);
    let work_bottom = work.position.y + (work.size.height as i32);
    let custom_pos = CUSTOM_GUARD_LOGICAL_POS.lock().ok().and_then(|g| *g);

    let (target_x, target_y) = if let Some((lx, ly)) = custom_pos {
        let raw_x = (lx * scale).round() as i32;
        let raw_y = (ly * scale).round() as i32;
        let min_x = work_left + (8.0 * scale).round() as i32;
        let max_x = (work_right - win_w - (12.0 * scale).round() as i32).max(min_x);
        let min_y = work_top + (8.0 * scale).round() as i32;
        let max_y = (work_bottom - win_h - (8.0 * scale).round() as i32).max(min_y);
        (raw_x.clamp(min_x, max_x), raw_y.clamp(min_y, max_y))
    } else {
        compute_default_guard_top_right_position(
            (work_left, work_top, work_right, work_bottom),
            (win_w, win_h),
            scale,
            cfg!(target_os = "macos"),
        )
    };
    crate::desktop_host::clear_host_guard_dodge_state();
    #[cfg(target_os = "linux")]
    clear_linux_guard_rect(false);
    let _ = win.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
        target_x, target_y,
    )));
    #[cfg(target_os = "linux")]
    sync_linux_guard_rect(app, win);
}

#[cfg(not(mobile))]
pub fn anchor_guard_window_top_right(
    app: &AppHandle,
    win: &tauri::WebviewWindow,
    target_logical_w: f64,
) {
    position_guard_window(app, win, target_logical_w, 0.0);
}

pub fn move_guard_window_by_delta(app: &AppHandle, dx: f64, dy: f64) -> Result<(), String> {
    #[cfg(mobile)]
    {
        let _ = (app, dx, dy);
        Ok(())
    }
    #[cfg(not(mobile))]
    {
        if !dx.is_finite() || !dy.is_finite() || (dx == 0.0 && dy == 0.0) {
            return Ok(());
        }
        let Some(win) = app.get_webview_window(HOST_GUARD_WINDOW_LABEL) else {
            return Ok(());
        };
        let cur_mon = win
            .current_monitor()
            .ok()
            .flatten()
            .or_else(|| resolve_target_monitor(app));
        let cur_scale = cur_mon.as_ref().map_or(1.0, |m| m.scale_factor()).max(0.5);
        let outer_pos = win.outer_position().map_err(|e| e.to_string())?;
        let outer_sz = win.outer_size().map_err(|e| e.to_string())?;
        let win_w = (outer_sz.width as i32).max((80.0 * cur_scale).round() as i32);
        let win_h = (outer_sz.height as i32).max((24.0 * cur_scale).round() as i32);

        let (base_lx, base_ly) = CUSTOM_GUARD_LOGICAL_POS
            .lock()
            .ok()
            .and_then(|g| *g)
            .filter(|(lx, ly)| {
                (lx * cur_scale - f64::from(outer_pos.x)).abs() <= 24.0
                    && (ly * cur_scale - f64::from(outer_pos.y)).abs() <= 24.0
            })
            .unwrap_or((
                f64::from(outer_pos.x) / cur_scale,
                f64::from(outer_pos.y) / cur_scale,
            ));
        let next_lx = base_lx + dx;
        let next_ly = base_ly + dy;
        let cand_phys_x = (next_lx * cur_scale).round() as i32;
        let cand_phys_y = (next_ly * cur_scale).round() as i32;
        let center_x = cand_phys_x + win_w / 2;
        let center_y = cand_phys_y + win_h / 2;

        let target_mon = app
            .available_monitors()
            .ok()
            .and_then(|mons| {
                mons.into_iter().find(|m| {
                    let w = m.work_area();
                    let wl = w.position.x;
                    let wt = w.position.y;
                    let wr = wl + (w.size.width as i32);
                    let wb = wt + (w.size.height as i32);
                    center_x >= wl && center_x <= wr && center_y >= wt && center_y <= wb
                })
            })
            .or(cur_mon);

        let (clamped_x, clamped_y, final_lx, final_ly) = if let Some(m) = target_mon {
            let scale = m.scale_factor().max(0.5);
            let work = m.work_area();
            let work_left = work.position.x;
            let work_top = work.position.y;
            let work_right = work_left + (work.size.width as i32);
            let work_bottom = work_top + (work.size.height as i32);
            let min_x = work_left + (4.0 * scale).round() as i32;
            let max_x = (work_right - win_w - (12.0 * scale).round() as i32).max(min_x);
            let min_y = work_top + (4.0 * scale).round() as i32;
            let max_y = (work_bottom - win_h - (8.0 * scale).round() as i32).max(min_y);
            let raw_px = (next_lx * scale).round() as i32;
            let raw_py = (next_ly * scale).round() as i32;
            let cx = raw_px.clamp(min_x, max_x);
            let cy = raw_py.clamp(min_y, max_y);
            let flx = if cx == raw_px {
                next_lx
            } else {
                f64::from(cx) / scale
            };
            let fly = if cy == raw_py {
                next_ly
            } else {
                f64::from(cy) / scale
            };
            (cx, cy, flx, fly)
        } else {
            (cand_phys_x, cand_phys_y, next_lx, next_ly)
        };

        crate::desktop_host::clear_host_guard_dodge_state();
        #[cfg(target_os = "linux")]
        clear_linux_guard_rect(false);
        let _ = win.set_position(tauri::Position::Physical(tauri::PhysicalPosition::new(
            clamped_x, clamped_y,
        )));
        #[cfg(target_os = "linux")]
        sync_linux_guard_rect(app, &win);
        set_custom_guard_position(Some((final_lx, final_ly)));
        Ok(())
    }
}

pub fn set_guard_window_collapsed(app: &AppHandle, collapsed: bool) {
    #[cfg(mobile)]
    {
        let _ = (app, collapsed);
    }
    #[cfg(not(mobile))]
    {
        let app_clone = app.clone();
        let _ = app.run_on_main_thread(move || {
            if !WAS_GUARD_VISIBLE.load(Ordering::SeqCst) {
                GUARD_COLLAPSED.store(false, Ordering::SeqCst);
                let _ = app_clone.emit(HOST_GUARD_COLLAPSED_EVENT, false);
                return;
            }
            let (has_pending, has_extra_controls) = app_clone
                .try_state::<crate::RemoteAppState>()
                .map(|st| {
                    #[cfg(feature = "role-agent")]
                    {
                        let v = st.agent_backend.status_view();
                        let has_extra = v.mic_uplink_active
                            || (cfg!(target_os = "macos")
                                && v.supported
                                && (!v.screen_capture_granted || !v.input_control_granted));
                        (v.pending_approval.is_some(), has_extra)
                    }
                    #[cfg(not(feature = "role-agent"))]
                    {
                        let _ = st;
                        (false, false)
                    }
                })
                .unwrap_or((false, false));
            let (effective_collapsed, next_w, next_h) =
                resolve_host_guard_layout_for_state(has_pending, collapsed, has_extra_controls);
            GUARD_COLLAPSED.store(effective_collapsed, Ordering::SeqCst);
            let _ = app_clone.emit(HOST_GUARD_COLLAPSED_EVENT, effective_collapsed);
            let Some(win) = app_clone.get_webview_window(HOST_GUARD_WINDOW_LABEL) else {
                return;
            };
            crate::desktop_host::clear_host_guard_dodge_state();
            #[cfg(target_os = "linux")]
            clear_linux_guard_rect(false);
            let monitor = win
                .current_monitor()
                .ok()
                .flatten()
                .or_else(|| resolve_target_monitor(&app_clone));
            let scale = monitor.as_ref().map_or(1.0, |m| m.scale_factor());
            let has_custom_pos = CUSTOM_GUARD_LOGICAL_POS
                .lock()
                .ok()
                .and_then(|g| *g)
                .is_some();
            let prev_right_edge = if has_custom_pos {
                win.outer_position()
                    .ok()
                    .zip(win.outer_size().ok())
                    .map(|(pos, sz)| (pos.x + (sz.width as i32), pos.y))
            } else {
                None
            };

            let _ = win.set_size(tauri::Size::Logical(tauri::LogicalSize::new(
                next_w, next_h,
            )));

            let next_phys_w = (next_w * scale).round() as i32;
            let next_phys_h = (next_h * scale).round() as i32;
            if let Some((right_x, cur_y)) = prev_right_edge {
                let mut next_x = right_x - next_phys_w;
                let mut next_y = cur_y;
                if let Some(m) = monitor {
                    let work = m.work_area();
                    let min_x = work.position.x + (8.0 * scale).round() as i32;
                    let max_x = (work.position.x + (work.size.width as i32)
                        - next_phys_w
                        - (12.0 * scale).round() as i32)
                        .max(min_x);
                    let min_y = work.position.y + (8.0 * scale).round() as i32;
                    let max_y = (work.position.y + (work.size.height as i32)
                        - next_phys_h
                        - (8.0 * scale).round() as i32)
                        .max(min_y);
                    next_x = next_x.clamp(min_x, max_x);
                    next_y = next_y.clamp(min_y, max_y);
                }
                let _ = win.set_position(tauri::Position::Physical(
                    tauri::PhysicalPosition::new(next_x, next_y),
                ));
                if let Ok(mut custom) = CUSTOM_GUARD_LOGICAL_POS.lock()
                    && custom.is_some()
                {
                    let s = scale.max(0.5);
                    *custom = Some((f64::from(next_x) / s, f64::from(next_y) / s));
                }
            } else {
                position_guard_window(&app_clone, &win, next_w, next_h);
            }
            #[cfg(target_os = "windows")]
            if let Ok(hwnd) = win.hwnd() {
                let raw_hwnd = hwnd.0 as isize;
                crate::desktop_host::platform::register_host_guard_hwnd(raw_hwnd);
                let _ = crate::desktop_host::exclude_hwnd_from_capture(raw_hwnd);
                let _ = crate::desktop_host::set_win_window_rounded_corners(raw_hwnd);
            }
            #[cfg(target_os = "linux")]
            sync_linux_guard_rect(&app_clone, &win);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{resolve_host_guard_layout, should_show_host_guard_banner};

    #[test]
    fn guard_banner_visibility_respects_lan_silent_and_pending_approval() {
        // Pending manual approval MUST always show regardless of mode so `[同意 / 拒绝]` is clickable!
        assert!(should_show_host_guard_banner(true, 0, true, "lan_silent", false));
        assert!(should_show_host_guard_banner(true, 0, true, "always_silent", false));
        assert!(should_show_host_guard_banner(true, 1, true, "always_silent", false));

        // Active remote mic uplink MUST always show regardless of silent mode (docs/29).
        assert!(should_show_host_guard_banner(false, 1, true, "lan_silent", true));
        assert!(should_show_host_guard_banner(false, 1, true, "always_silent", true));
        assert!(should_show_host_guard_banner(false, 1, false, "always_silent", true));

        // Zero active controllers and no pending approval -> hidden.
        assert!(!should_show_host_guard_banner(false, 0, true, "lan_silent", false));
        assert!(!should_show_host_guard_banner(false, 0, false, "always_show", false));

        // Default `"lan_silent"`: 100% silent when all controllers are LAN; visible when any WAN/Relay connects.
        assert!(!should_show_host_guard_banner(false, 1, true, "lan_silent", false));
        assert!(!should_show_host_guard_banner(false, 2, true, "", false));
        assert!(should_show_host_guard_banner(false, 1, false, "lan_silent", false));

        // Explicit `"always_show"` & `"always_silent"` overrides.
        assert!(should_show_host_guard_banner(false, 1, true, "always_show", false));
        assert!(!should_show_host_guard_banner(false, 1, false, "always_silent", false));
    }

    #[test]
    fn guard_banner_layout_resolves_expanded_collapsed_and_pending_dimensions() {
        assert_eq!(resolve_host_guard_layout(false, false), (false, 428.0, 48.0));
        assert_eq!(resolve_host_guard_layout(false, true), (true, 164.0, 32.0));
        assert_eq!(resolve_host_guard_layout(true, false), (false, 448.0, 92.0));
        assert_eq!(resolve_host_guard_layout(true, true), (false, 448.0, 92.0));
        assert_eq!(
            super::resolve_host_guard_layout_for_state(false, false, true),
            (false, 508.0, 48.0)
        );
        assert_eq!(
            super::resolve_host_guard_layout_for_state(false, true, true),
            (true, 188.0, 32.0)
        );
        assert_eq!(
            super::resolve_host_guard_layout_for_state(true, false, true),
            (false, 448.0, 92.0)
        );
        assert_eq!(
            super::resolve_host_guard_layout_for_state(false, false, false),
            (false, 428.0, 48.0)
        );
    }

    #[test]
    fn guard_banner_default_position_anchors_top_right_across_platforms() {
        // macOS (work_top starts below menu bar, e.g. y = 25): anchors top-right at work_top + 44*scale
        let (mx, my) = super::compute_default_guard_top_right_position(
            (0, 25, 1728, 1080),
            (952, 116),
            2.0,
            true,
        );
        assert_eq!(mx, 1728 - 952 - 32);
        assert_eq!(my, 25 + 88);
        assert!(my < 25 + 1080 / 2);

        // Windows / Linux: anchors top-right at work_top + 44*scale (below window caption buttons, never bottom-right)
        let (wx, wy) = super::compute_default_guard_top_right_position(
            (0, 0, 1920, 1040),
            (476, 58),
            1.0,
            false,
        );
        assert_eq!(wx, 1920 - 476 - 16);
        assert_eq!(wy, 44);
        assert!(wy < 1040 / 2);

        // Secondary HiDPI monitor with non-zero negative/positive origin
        let (sx, sy) = super::compute_default_guard_top_right_position(
            (1920, -200, 3840, 840),
            (714, 87),
            1.5,
            false,
        );
        assert_eq!(sx, 3840 - 714 - 24);
        assert_eq!(sy, -200 + 66);
        assert!(sy < -200 + 1040 / 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_tray_template_icon_is_valid_monochrome_mask() {
        let img = super::macos_tray_template_icon()
            .expect("macOS monochrome template tray icon PNG must decode");
        assert_eq!(img.width(), 64);
        assert_eq!(img.height(), 64);
        let rgba = img.rgba();
        assert_eq!(rgba.len(), 64 * 64 * 4);

        let mut visible = 0usize;
        for y in 0..64usize {
            for x in 0..64usize {
                let idx = (y * 64 + x) * 4;
                let (r, g, b, a) = (rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]);
                if a > 0 {
                    visible += 1;
                    assert_eq!(
                        (r, g, b),
                        (0, 0, 0),
                        "non-black RGB pixel in template mask at ({x}, {y}): ({r}, {g}, {b}, {a})"
                    );
                    assert!(
                        x > 0 && x < 63 && y > 0 && y < 63,
                        "expected transparent 1px outer border at ({x}, {y}), got alpha={a}"
                    );
                }
            }
        }
        assert!(
            visible > 500 && visible < 3000,
            "unexpected visible template pixel count: {visible}"
        );
    }

    #[test]
    fn host_guard_layout_override_clamps_to_safe_bounds_and_resets() {
        let tiny = super::HostGuardLayoutOverride {
            expanded_width: Some(10.0),
            expanded_height: Some(5.0),
            collapsed_width: Some(10.0),
            collapsed_height: Some(4.0),
            consent_width: Some(20.0),
            consent_height: Some(10.0),
        };
        assert_eq!(super::resolve_host_guard_layout_with_override(false, false, Some(tiny)), (false, 360.0, 44.0));
        assert_eq!(super::resolve_host_guard_layout_with_override(false, true, Some(tiny)), (true, 136.0, 30.0));
        assert_eq!(super::resolve_host_guard_layout_with_override(true, true, Some(tiny)), (false, 420.0, 84.0));

        let huge = super::HostGuardLayoutOverride {
            expanded_width: Some(5000.0),
            expanded_height: Some(900.0),
            collapsed_width: Some(900.0),
            collapsed_height: Some(400.0),
            consent_width: Some(2000.0),
            consent_height: Some(800.0),
        };
        assert_eq!(super::resolve_host_guard_layout_with_override(false, false, Some(huge)), (false, 840.0, 120.0));
        // Collapsed width stays strictly < 300px threshold.
        assert_eq!(super::resolve_host_guard_layout_with_override(false, true, Some(huge)), (true, 280.0, 64.0));
        assert_eq!(super::resolve_host_guard_layout_with_override(true, false, Some(huge)), (false, 760.0, 160.0));

        // Reset restores compact upstream v0.1.9.038+ defaults.
        assert_eq!(super::resolve_host_guard_layout_with_override(false, false, None), (false, 428.0, 48.0));
        assert_eq!(super::resolve_host_guard_layout_with_override(false, true, None), (true, 164.0, 32.0));
        assert_eq!(super::resolve_host_guard_layout_with_override(true, false, None), (false, 448.0, 92.0));
    }
}
