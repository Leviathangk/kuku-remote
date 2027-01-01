//! Entry point and main shell for `kuku-remote-lite` (`cpui` CPU-rendered desktop host).
//!
//! Runs natively on Windows 7 SP1+, Linux (zero WebKitGTK), and macOS while sharing one compiled
//! `kuku-remote-backend` crate and disk configuration directory with the Full Tauri edition.

#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(feature = "readme-demo")]
mod demo;
mod host_display_prefs;
mod i18n;
mod remote_session;
mod state;
#[cfg(feature = "cloud")]
mod ui_account;
mod ui_host;
mod ui_piv;
mod ui_relay;
mod ui_remote;
mod ui_service;
mod video_decoder;
mod win_key_hook;

use std::sync::Arc;

use cpui::{
    App, AppControl, Appearance, BaseColor, Bitmap, Color, FontSet, Frame, IconName, Options,
    Rect, Theme, Ui, Window,
};
use cpui_desktop::{Acquired, SingleInstance, Tray, TrayEvent, TrayItem, TrayMenu};
use kuku_remote_backend::ops;
use kuku_remote_backend::ui_port::UiPort as _;
use kuku_remote_backend::RemoteAppState;
use tokio::sync::mpsc::{self, UnboundedReceiver};

use remote_session::REMOTE_SCREEN_TAG;
use state::{Lang, LiteAppState, LiteMsg, LiteUiPort, Tab};

const DEFAULT_WIDTH: u32 = 1080;
const DEFAULT_HEIGHT: u32 = 720;
const MIN_WIDTH: u32 = 860;
const MIN_HEIGHT: u32 = 560;
const SIDEBAR_WIDTH: f32 = 224.0;

struct KuKuLiteApp {
    state: LiteAppState,
    rx: UnboundedReceiver<LiteMsg>,
    instance: Option<SingleInstance>,
    tray: Option<Tray>,
    tray_retry_attempts: u8,
    tray_retry_wake_scheduled: bool,
    last_tray_attempt_ms: u64,
    last_tray_listening: Option<bool>,
    last_tray_has_remote: Option<bool>,
    last_tray_lang: Option<Lang>,
    pending_hide_main: bool,
    pending_minimize_main: bool,
    pending_reveal_main: bool,
    pending_reveal_prefer_hub: bool,
    pending_reopen_main: bool,
    recreating_main_window: bool,
    pending_focus_ticks: u8,
    wayland_compositor_session: bool,
    started_hidden: bool,
    window_hidden: bool,
    applied_fullscreen: bool,
    user_closed_main_to_quit: bool,
    pending_quit: bool,
    allow_quit: bool,
    initial_refresh_started: bool,
    applied_dark_mode: Option<bool>,
    applied_locale_lang: Option<Lang>,
    last_tab: Tab,
    last_main_scroll_offset: f32,
    last_tick_refresh_ms: u64,
    last_mesh_poll_ms: u64,
    last_perm_poll_ms: u64,
    last_silent_upgrade_poll_ms: u64,
    last_silent_upgrade_nic_hash: u64,
    silent_upgrade_wake_scheduled: Arc<std::sync::atomic::AtomicBool>,
    pending_copy_text: Option<String>,
    boot_host_restore_in_flight: bool,
    boot_host_restore_attempts: u8,
    boot_host_restore_user_paused: bool,
    boot_host_restore_wake_scheduled: Arc<std::sync::atomic::AtomicBool>,
    boot_wayland_portal_prompted: bool,
    pending_resume_hosting_after_perm: bool,
    last_logged_perm_sig: Option<PermLogSig>,
    scaled_video_cache: video_decoder::ScaledVideoCache,
}

type PermLogSig = (
    String,
    bool,
    bool,
    bool,
    Option<String>,
    Option<bool>,
    Option<bool>,
);

/// Clockwise RGBA8 rotation helper used by `App::paint` for manual display rotation.
/// (`video_decoder::rotate_rgba` is private and outside this wave's file ownership.)
fn rotate_rgba_for_display(w: u32, h: u32, src: &[u8], deg: u16) -> (u32, u32, Vec<u8>) {
    let wu = w as usize;
    let hu = h as usize;
    let norm = remote_session::normalize_rotation_deg(deg);
    let Some(byte_len) = wu.checked_mul(hu).and_then(|n| n.checked_mul(4)) else {
        return (w, h, src.to_vec());
    };
    if src.len() < byte_len || norm == 0 {
        return (w, h, src.to_vec());
    }
    match norm {
        90 => {
            let mut out = vec![0u8; byte_len];
            for y in 0..hu {
                for x in 0..wu {
                    let s = (y * wu + x) * 4;
                    let dx = hu - 1 - y;
                    let dy = x;
                    let d = (dy * hu + dx) * 4;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (h, w, out)
        }
        180 => {
            let mut out = vec![0u8; byte_len];
            for y in 0..hu {
                for x in 0..wu {
                    let s = (y * wu + x) * 4;
                    let dx = wu - 1 - x;
                    let dy = hu - 1 - y;
                    let d = (dy * wu + dx) * 4;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (w, h, out)
        }
        270 => {
            let mut out = vec![0u8; byte_len];
            for y in 0..hu {
                for x in 0..wu {
                    let s = (y * wu + x) * 4;
                    let dx = y;
                    let dy = wu - 1 - x;
                    let d = (dy * hu + dx) * 4;
                    out[d..d + 4].copy_from_slice(&src[s..s + 4]);
                }
            }
            (h, w, out)
        }
        _ => (w, h, src.to_vec()),
    }
}

const MAX_BOOT_HOST_RESTORE_ATTEMPTS: u8 = 8;

fn is_user_or_signout_pause_reason(reason: Option<&str>) -> bool {
    let Some(r) = reason else { return false };
    matches!(
        r,
        "lite_user_pause"
            | "tray_pause"
            | "lite_header_pause"
            | "manual_emergency_stop"
            | "account_signed_out"
            | "cloud_remote_signout"
            | "signed_out_by_mobile"
    ) || r.starts_with("sign_out")
        || r.contains("logout")
}

fn should_attempt_boot_host_restore(
    allow_host_mode: bool,
    should_restore: bool,
    needs_listener: bool,
    in_flight: bool,
    attempts: u8,
    user_paused: bool,
) -> bool {
    allow_host_mode
        && should_restore
        && needs_listener
        && !in_flight
        && !user_paused
        && attempts < MAX_BOOT_HOST_RESTORE_ATTEMPTS
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RevealNavAction {
    KeepCurrent,
    ShowHostApproval,
    ShowRemoteHub,
    FocusActiveRemote,
}

fn decide_reveal_nav_action(
    prefer_main_hub: bool,
    has_pending_approval: bool,
    has_active_remote: bool,
    remote_view_show_hub: bool,
) -> RevealNavAction {
    if has_pending_approval {
        RevealNavAction::ShowHostApproval
    } else if has_active_remote {
        if prefer_main_hub {
            RevealNavAction::ShowRemoteHub
        } else if !remote_view_show_hub {
            RevealNavAction::FocusActiveRemote
        } else {
            RevealNavAction::KeepCurrent
        }
    } else {
        RevealNavAction::KeepCurrent
    }
}

enum WindowAction {
    RevealMain { prefer_main_hub: bool },
    Quit,
}

impl KuKuLiteApp {
    fn new(
        mut state: LiteAppState,
        rx: UnboundedReceiver<LiteMsg>,
        instance: Option<SingleInstance>,
        started_hidden: bool,
    ) -> Self {
        let initial_tab = state.tab;
        let now_ms = kuku_remote::now_epoch_ms();
        let synced_hide = state.lite_hide_to_tray || state.backend.agent_backend.close_to_tray();
        state.lite_hide_to_tray = synced_hide;
        state.close_to_tray_toggle = synced_hide;
        Self {
            state,
            rx,
            instance,
            tray: None,
            tray_retry_attempts: 0,
            tray_retry_wake_scheduled: false,
            last_tray_attempt_ms: 0,
            last_tray_listening: None,
            last_tray_has_remote: None,
            last_tray_lang: None,
            pending_hide_main: false,
            pending_minimize_main: false,
            pending_reveal_main: false,
            pending_reveal_prefer_hub: false,
            pending_reopen_main: false,
            recreating_main_window: false,
            pending_focus_ticks: 0,
            wayland_compositor_session: is_wayland_compositor_session(),
            started_hidden,
            window_hidden: started_hidden,
            applied_fullscreen: false,
            user_closed_main_to_quit: false,
            pending_quit: false,
            allow_quit: false,
            initial_refresh_started: false,
            applied_dark_mode: None,
            applied_locale_lang: None,
            last_tab: initial_tab,
            last_main_scroll_offset: 0.0,
            last_tick_refresh_ms: now_ms,
            last_mesh_poll_ms: now_ms,
            last_perm_poll_ms: now_ms,
            last_silent_upgrade_poll_ms: 0,
            last_silent_upgrade_nic_hash: kuku_remote::discovery::cached_or_compute_local_nic_hash(),
            silent_upgrade_wake_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            pending_copy_text: None,
            boot_host_restore_in_flight: false,
            boot_host_restore_attempts: 0,
            boot_host_restore_user_paused: false,
            boot_host_restore_wake_scheduled: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            boot_wayland_portal_prompted: false,
            pending_resume_hosting_after_perm: false,
            last_logged_perm_sig: None,
            scaled_video_cache: video_decoder::ScaledVideoCache::default(),
        }
    }

    fn maybe_retry_boot_host_restore(&mut self) {
        let b = Arc::clone(&self.state.backend);
        let should_restore = b
            .startup_handoff_armed
            .load(std::sync::atomic::Ordering::SeqCst)
            || b.agent_backend.should_auto_restore_hosting();
        let needs_listener =
            b.agent_backend.is_shield_paused() || b.agent_backend.krp_port() == 0;
        if !should_attempt_boot_host_restore(
            kuku_remote::portable::portable_allow_host_mode(),
            should_restore,
            needs_listener,
            self.boot_host_restore_in_flight,
            self.boot_host_restore_attempts,
            self.boot_host_restore_user_paused,
        ) {
            return;
        }
        self.boot_host_restore_in_flight = true;
        self.boot_host_restore_attempts = self.boot_host_restore_attempts.saturating_add(1);
        let attempt = self.boot_host_restore_attempts;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "lite.host",
            &format!(
                "retrying boot host auto-restore (attempt {attempt}/{MAX_BOOT_HOST_RESTORE_ATTEMPTS})"
            ),
        );
        self.state.spawn_backend(async move {
            ops::try_auto_restore_agent_hosting(&b);
            LiteMsg::BootHostRestoreDone(ops::get_agent_host_status_inner(&b))
        });
    }

    fn apply_ui_prefs_after_sync(&mut self) {
        let ui_prefs = ops::get_ui_preferences(&self.state.backend);
        self.state.dark_mode = ui_prefs.theme.as_deref() != Some("light");
        let next_lang = ui_prefs
            .language
            .as_deref()
            .map(|s| Lang::from_tag(Some(s)))
            .unwrap_or_else(i18n::detect_os_locale);
        if self.state.lang != next_lang {
            self.state.lang = next_lang;
            self.last_tray_listening = None;
            self.last_tray_has_remote = None;
            self.last_tray_lang = None;
        }
        self.state.direct_encryption_mode = ui_prefs.direct_encryption_mode.clone();
        self.state.allow_wan_p2p_unencrypted_toggle = ui_prefs.allow_wan_p2p_unencrypted;
        self.state.host_min_direct_encryption_mode = ui_prefs.host_min_direct_encryption_mode.clone();
        self.state.lite_hide_to_tray =
            ui_prefs.lite_hide_to_tray || self.state.backend.agent_backend.close_to_tray();
        self.state.close_to_tray_toggle = self.state.lite_hide_to_tray;
        self.state.sync_relay_prefs_from_ui_prefs(&ui_prefs);
    }

    fn refresh_ram_views_from_backend(&mut self) {
        self.state.bookmarks = self
            .state
            .backend
            .bookmarks
            .read()
            .map(|b| b.clone())
            .unwrap_or_default();
        self.state.self_hosted_relays = ops::list_self_hosted_relays(&self.state.backend);
        self.state.private_cloud = ops::get_private_cloud_config(&self.state.backend);
        self.state.proxy_settings = ops::get_network_proxy_settings(&self.state.backend);
        self.apply_ui_prefs_after_sync();
    }

    fn sync_network_inputs_from_ram(&mut self) {
        self.state.proxy_mode_choice = match self.state.proxy_settings.mode {
            kuku_remote::system_proxy::NetworkProxyMode::System => 0,
            kuku_remote::system_proxy::NetworkProxyMode::Direct => 1,
            kuku_remote::system_proxy::NetworkProxyMode::Custom => 2,
        };
        self.state.proxy_custom_url_input = self.state.proxy_settings.custom_url.clone();
        self.state.proxy_control_only_toggle = self.state.proxy_settings.control_plane_only;
        self.state.proxy_bypass_input = self.state.proxy_settings.bypass_hosts.clone();
    }

    fn handle_piv_locked_transition(&mut self, prev_locked: bool) {
        let has_active = self.state.has_any_remote();
        if !prev_locked || has_active {
            self.state.shutdown_all_remotes();
            self.scaled_video_cache = video_decoder::ScaledVideoCache::default();
            self.state.zeroize_sensitive_ram();
        }
        self.state.account = ops::get_account_session(&self.state.backend);
    }

    fn lock_workspace_now(&mut self) {
        self.state.shutdown_all_remotes();
        self.scaled_video_cache = video_decoder::ScaledVideoCache::default();
        kuku_remote_backend::piv_auth::lock_and_zeroize(
            &self.state.backend,
            self.state
                .lang
                .pick("用户手动锁定便携工作台", "Locked manually by user"),
        );
        self.state.piv_status = self.state.backend.piv.status();
        self.handle_piv_locked_transition(false);
    }

    fn cleanup_before_quit(&mut self) {
        self.state.stop_qr_poller();
        self.state.shutdown_all_remotes();
        #[cfg(not(target_os = "linux"))]
        let _ = kuku_remote_backend::desktop_host::set_privacy_blackout(false);
        kuku_remote_backend::desktop_host::shutdown_for_process_exit();
        self.scaled_video_cache = video_decoder::ScaledVideoCache::default();
        kuku_remote_backend::piv_auth::lock_and_zeroize(&self.state.backend, "process_exit");
        self.state.zeroize_sensitive_ram();
        self.allow_quit = true;
        self.state.ui_port.mark_quitting();
        kuku_proto::mark_clean_process_exit(&self.state.backend.data_dir);
    }

    fn process_state_msg(&mut self, msg: LiteMsg) -> Option<WindowAction> {
        match msg {
            LiteMsg::RefreshAll => {
                #[cfg(feature = "readme-demo")]
                if self.state.demo_active {
                    return None;
                }
                let prev_locked = self.state.piv_status.locked;
                let st = ops::get_agent_host_status_inner(&self.state.backend);
                self.state.apply_host_status(st);
                self.state.account = ops::get_account_session(&self.state.backend);
                self.state.piv_status = self.state.backend.piv.status();
                if self.state.piv_status.locked {
                    self.handle_piv_locked_transition(prev_locked);
                } else {
                    self.refresh_ram_views_from_backend();
                }
                #[cfg(feature = "cloud")]
                self.state.handle_account_session_prefs_sync_updated();
            }
            LiteMsg::HostStatus(Ok(st)) => {
                if !st.shield_paused && st.krp_port > 0 {
                    self.boot_host_restore_user_paused = false;
                    self.boot_host_restore_attempts = 0;
                } else if st.shield_paused
                    && is_user_or_signout_pause_reason(st.last_disconnect_reason.as_deref())
                {
                    self.boot_host_restore_user_paused = true;
                }
                self.state.apply_host_status(st);
            }
            LiteMsg::BootHostRestoreDone(st) => {
                self.boot_host_restore_in_flight = false;
                if !st.shield_paused && st.krp_port > 0 {
                    self.boot_host_restore_user_paused = false;
                    self.boot_host_restore_attempts = 0;
                } else if st.shield_paused
                    && is_user_or_signout_pause_reason(st.last_disconnect_reason.as_deref())
                {
                    self.boot_host_restore_user_paused = true;
                }
                self.state.apply_host_status(st);
            }
            LiteMsg::HostStatus(Err(err)) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "lite.host",
                    &format!("host status error: {err}"),
                );
                self.state.toast(err, true);
            }
            LiteMsg::HostTotpSetup(Ok(setup)) => {
                self.state.host_totp_setup = Some(setup);
                self.state.host_totp_password_input.clear();
                self.state.toast("已生成本机验证器密钥，请扫码或复制 Base32 后输入 6 位码激活", false);
            }
            LiteMsg::HostTotpSetup(Err(err)) => self.state.toast(err, true),
            LiteMsg::HostTotpConfirmed(Ok(confirm)) => {
                self.state.host_totp_setup = None;
                self.state.host_totp_code_input.clear();
                self.state.host_totp_last_recovery_codes = confirm.recovery_codes;
                let st = ops::get_agent_host_status_inner(&self.state.backend);
                self.state.apply_host_status(st);
                self.state.toast("本机验证器已启用，请立即保存 6 组应急恢复码", false);
            }
            LiteMsg::HostTotpConfirmed(Err(err)) => self.state.toast(err, true),
            LiteMsg::HostTotpRecovery(Ok(res)) => {
                self.state.host_totp_code_input.clear();
                self.state.host_totp_last_recovery_codes = res.recovery_codes;
                let st = ops::get_agent_host_status_inner(&self.state.backend);
                self.state.apply_host_status(st);
                self.state.toast("已重新生成 6 组应急恢复码", false);
            }
            LiteMsg::HostTotpRecovery(Err(err)) => self.state.toast(err, true),
            LiteMsg::HostTotpPolicy(Ok(_)) => {
                self.state.host_totp_password_input.clear();
                self.state.host_totp_code_input.clear();
                self.state.host_totp_recovery_input.clear();
                let st = ops::get_agent_host_status_inner(&self.state.backend);
                self.state.apply_host_status(st);
                self.state.toast("本机验证器策略已更新", false);
            }
            LiteMsg::HostTotpPolicy(Err(err)) => self.state.toast(err, true),
            LiteMsg::AccountUpdated(Ok(acc)) => {
                let was_signed_in = self.state.account.signed_in;
                let now_signed_in = acc.signed_in;
                self.state.account = acc;
                if was_signed_in && !now_signed_in {
                    self.state.shutdown_all_remotes();
                    self.scaled_video_cache = video_decoder::ScaledVideoCache::default();
                }
                self.state.piv_status = self.state.backend.piv.status();
                self.state.stop_qr_poller();
                #[cfg(feature = "cloud")]
                {
                    self.state.qr_challenge = None;
                    self.state.app_sso_challenge = None;
                    self.state.password_input.clear();
                    self.state.mfa_challenge_token = None;
                    self.state.mfa_email_hint.clear();
                    self.state.mfa_cloud_url.clear();
                    self.state.mfa_code_input.clear();
                    self.state.mfa_use_recovery = false;
                }
                self.state.refresh_all_async();
                #[cfg(feature = "cloud")]
                self.state.handle_account_session_prefs_sync_updated();
            }
            #[cfg(feature = "cloud")]
            LiteMsg::TotpStatusLoaded(res) => {
                self.state.account_totp_loading = false;
                if let Ok(st) = res {
                    self.state.account_totp_enabled = Some(st.totp_enabled);
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::SessionPrefsDecryptDone {
                updated_at_ms,
                unlocked,
            } => {
                if self.state.session_prefs_decrypt_inflight_ts == updated_at_ms {
                    self.state.session_prefs_decrypt_inflight_ts = 0;
                }
                self.state.session_prefs_sync_needs_unlock = !unlocked;
                if unlocked && updated_at_ms > self.state.last_merged_session_prefs_ts {
                    self.state.last_merged_session_prefs_ts = updated_at_ms;
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::SessionPrefsCloudSynced(Ok((acc, note))) => {
                self.state.account = acc;
                self.state.session_prefs_sync_totp_code_input.clear();
                self.state.session_prefs_sync_needs_unlock = false;
                self.state.handle_account_session_prefs_sync_updated();
                if !note.is_empty() {
                    self.state.toast(note, false);
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::SessionPrefsCloudSynced(Err(err)) => {
                self.state.toast(err, true);
            }
            LiteMsg::AccountUpdated(Err(err)) => {
                #[cfg(feature = "cloud")]
                if let Some(json_str) = err.strip_prefix("MFA_REQUIRED:")
                    && let Ok(v) = serde_json::from_str::<serde_json::Value>(json_str)
                    && let Some(tok) = v.get("mfa_challenge_token").and_then(|x| x.as_str())
                    && !tok.trim().is_empty()
                {
                    self.state.mfa_challenge_token = Some(tok.to_owned());
                    self.state.mfa_email_hint = v
                        .get("user_email_hint")
                        .or_else(|| v.get("email"))
                        .and_then(|x| x.as_str())
                        .map(ToOwned::to_owned)
                        .unwrap_or_else(|| self.state.email_input.clone());
                    self.state.mfa_cloud_url = kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned();
                    self.state.mfa_code_input.clear();
                    self.state.mfa_use_recovery = false;
                    self.state.toast(
                        self.state
                            .lang
                            .pick("请输入 6 位动态验证码或恢复码", "Enter your 6-digit 2FA or recovery code"),
                        false,
                    );
                    return None;
                }
                self.state.toast(err, true);
            }
            #[cfg(feature = "cloud")]
            LiteMsg::SessionSignedOutRemotely(signed_out) => {
                self.state.account = signed_out;
                self.state.mesh_nodes.clear();
                self.state.shutdown_all_remotes();
                self.scaled_video_cache = video_decoder::ScaledVideoCache::default();
                self.state.toast(
                    self.state.lang.pick(
                        "当前设备已被移出账号，登录状态已失效",
                        "This device was signed out remotely",
                    ),
                    true,
                );
            }
            #[cfg(feature = "cloud")]
            LiteMsg::SessionMaintenanceIdle => {}
            #[cfg(feature = "cloud")]
            LiteMsg::MeshNodes(Ok(nodes)) => {
                if ops::sync_self_device_name_from_cloud_nodes(&self.state.backend, &nodes) {
                    let st = ops::get_agent_host_status_inner(&self.state.backend);
                    self.state.device_name_input = st.host_name.clone();
                    self.state.apply_host_status(st);
                }
                self.state.mesh_nodes = nodes;
            }
            #[cfg(feature = "cloud")]
            LiteMsg::MeshDeviceRenamed(Ok(resp)) => {
                self.state.set_busy("rename_device", false);
                for n in &mut self.state.mesh_nodes {
                    if n.device_id == resp.device_id {
                        n.display_name = resp.display_name.clone();
                        if resp.updated_at_ms > 0 {
                            n.set_display_name_updated_at_ms(resp.updated_at_ms);
                        }
                    }
                }
                for sess in &mut self.state.remote_sessions {
                    if sess.host_id == resp.device_id {
                        sess.host_name = resp.display_name.clone();
                    }
                }
                if resp.device_id == self.state.backend.device_id {
                    self.state.device_name_input = resp.display_name.clone();
                    let st = ops::get_agent_host_status_inner(&self.state.backend);
                    self.state.apply_host_status(st);
                }
                let msg = if self.state.lang == Lang::ZhCn {
                    format!("设备名称已更新为「{}」（全体同步生效）", resp.display_name)
                } else {
                    format!(
                        "Device name updated to \"{}\" (synced across all devices)",
                        resp.display_name
                    )
                };
                self.state.toast(msg, false);
            }
            #[cfg(feature = "cloud")]
            LiteMsg::MeshDeviceRenamed(Err(err)) => {
                self.state.set_busy("rename_device", false);
                self.state.toast(err, true);
            }
            #[cfg(feature = "cloud")]
            LiteMsg::MeshNodes(Err(err)) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "lite.mesh",
                    &format!("list_cloud_mesh_nodes failed: {err}"),
                );
            }
            #[cfg(feature = "cloud")]
            LiteMsg::QrChallenge(Ok(qr)) => {
                if let Some(sess) = qr.session.clone() {
                    self.state.stop_qr_poller();
                    self.state.account = sess;
                    self.state.qr_challenge = None;
                    self.state.refresh_all_async();
                    self.state.toast(
                        self.state.lang.pick("扫码登录成功", "QR login succeeded"),
                        false,
                    );
                } else {
                    let qr_id = qr.qr_id.clone();
                    let exp = qr.expires_at_ms;
                    let st = qr.status.clone();
                    self.state.qr_challenge = Some(qr);
                    self.state.ensure_qr_poller(&qr_id, exp, &st);
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::QrChallenge(Err(err)) => self.state.toast(err, true),
            #[cfg(feature = "cloud")]
            LiteMsg::QrPolled(Ok(qr)) => {
                if self.state.qr_poll_active_id.as_deref() == Some(qr.qr_id.as_str()) {
                    if let Some(sess) = qr.session.clone() {
                        self.state.stop_qr_poller();
                        self.state.account = sess;
                        self.state.qr_challenge = None;
                        self.state.refresh_all_async();
                        self.state.toast(
                            self.state.lang.pick("扫码登录成功", "QR login succeeded"),
                            false,
                        );
                    } else {
                        let qr_id = qr.qr_id.clone();
                        let exp = qr.expires_at_ms;
                        let st = qr.status.clone();
                        self.state.qr_challenge = Some(qr);
                        self.state.ensure_qr_poller(&qr_id, exp, &st);
                    }
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::QrPolled(Err(err)) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "lite.qr",
                    &format!("qr poll failed: {err}"),
                );
            }
            #[cfg(feature = "cloud")]
            LiteMsg::AppSsoChallenge(Ok(sso)) => {
                if let Some(sess) = sso.session.clone() {
                    self.state.account = sess;
                    self.state.app_sso_challenge = None;
                    self.state.refresh_all_async();
                    self.state.toast(
                        self.state.lang.pick("SSO 登录成功", "SSO login succeeded"),
                        false,
                    );
                } else {
                    self.state.app_sso_challenge = Some(sso);
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::AppSsoChallenge(Err(err)) => self.state.toast(err, true),
            #[cfg(feature = "cloud")]
            LiteMsg::AuthContextLoaded(Ok(ctx)) => {
                if !ctx.enable_email_code_login {
                    self.state.login_with_email_code = false;
                }
                self.state.auth_context = Some(ctx);
            }
            #[cfg(feature = "cloud")]
            LiteMsg::AuthContextLoaded(Err(_)) => {}
            #[cfg(feature = "cloud")]
            LiteMsg::EmailCodeSent(Ok(res)) => {
                let cd = res.cooldown_secs.max(1) * 1000;
                self.state.email_code_cooldown_until_ms = kuku_remote::now_epoch_ms() + cd;
                self.state.toast(
                    self.state
                        .lang
                        .pick("邮箱验证码已发送，请查收收件箱", "Verification code sent to your email"),
                    false,
                );
            }
            #[cfg(feature = "cloud")]
            LiteMsg::EmailCodeSent(Err(err)) => self.state.toast(err, true),
            #[cfg(feature = "cloud")]
            LiteMsg::OfficialRelays(Ok(list)) => self.state.official_relays = list,
            #[cfg(feature = "cloud")]
            LiteMsg::OfficialRelays(Err(_)) => {}
            LiteMsg::RelayRtts(results) => {
                self.state.set_busy("relay_probe", false);
                for (id, rtt) in results {
                    self.state.relay_rtts.insert(id, rtt);
                }
            }
            LiteMsg::RelayProbed(id, Ok(res)) => {
                self.state.set_busy("relay_probe_single", false);
                self.state.relay_rtts.insert(id.clone(), res.rtt_ms);
                self.state.relay_probe_results.insert(id, res.clone());
                self.state.private_cloud = ops::get_private_cloud_config(&self.state.backend);
                self.state.toast(
                    self.state.lang.pick(
                        "自建中继探测成功",
                        "Self-hosted relay probe succeeded",
                    ),
                    false,
                );
            }
            LiteMsg::RelayProbed(id, Err(err)) => {
                self.state.set_busy("relay_probe_single", false);
                self.state.relay_rtts.insert(id, None);
                self.state.toast(err, true);
            }
            LiteMsg::ProxyTest(Ok(res)) => self.state.proxy_test_result = Some(res),
            LiteMsg::ProxyTest(Err(err)) => self.state.toast(err, true),
            LiteMsg::DesktopPermissions(Ok(p)) => {
                if ui_host::take_pending_resume_hosting_after_perm() {
                    self.pending_resume_hosting_after_perm = true;
                }
                let sig = (
                    p.platform.clone(),
                    p.screen_capture_granted,
                    p.input_control_granted,
                    p.is_elevated,
                    p.session_type.clone(),
                    p.wayland_restore_token_saved,
                    p.portal_session_active,
                );
                if self.last_logged_perm_sig.as_ref() != Some(&sig) {
                    self.last_logged_perm_sig = Some(sig);
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "lite.perm",
                        &format!(
                            "platform={} screen={} input={} elevated={} session={:?} cap={:?} inp={:?} tok_saved={:?} portal_active={:?}",
                            p.platform,
                            p.screen_capture_granted,
                            p.input_control_granted,
                            p.is_elevated,
                            p.session_type,
                            p.capture_backend,
                            p.input_backend,
                            p.wayland_restore_token_saved,
                            p.portal_session_active
                        ),
                    );
                }
                let perm_req = ui_service::take_pending_perm_feedback();
                let lang = self.state.lang;
                match perm_req {
                    ui_service::PermRequestKind::None => {}
                    ui_service::PermRequestKind::Screen => {
                        if p.screen_capture_granted {
                            self.state.toast(
                                lang.pick("录屏权限已就绪", "Screen capture permission granted"),
                                false,
                            );
                        } else {
                            let msg = if p.platform == "linux" {
                                lang.pick(
                                    "录屏权限未就绪：Portal 不可用或未授权桌面共享；请点击授权桌面共享，或安装 Root DRM 预登录服务",
                                    "Screen permission unavailable: Portal unavailable or desktop share declined; authorize desktop share or install the Root DRM pre-login service",
                                )
                            } else {
                                lang.pick(
                                    "录屏权限尚未授予，请在系统设置中允许 KuKu Remote Lite",
                                    "Screen capture permission not granted; allow KuKu Remote Lite in System Settings",
                                )
                            };
                            self.state.toast(msg, true);
                        }
                    }
                    ui_service::PermRequestKind::Accessibility => {
                        if p.input_control_granted {
                            self.state.toast(
                                lang.pick(
                                    "辅助输入控制权限已就绪",
                                    "Input control permission granted",
                                ),
                                false,
                            );
                        } else {
                            let msg = if p.platform == "linux" {
                                lang.pick(
                                    "辅助输入权限未就绪：Wayland 请点击授权 RemoteDesktop Portal，或安装隔离的 Root DRM/KMS 系统级守护服务（无需加入 input 组）",
                                    "Input control unavailable: authorize Wayland RemoteDesktop Portal or install the isolated Root DRM/KMS systemd service (no input group needed)",
                                )
                            } else {
                                lang.pick(
                                    "辅助输入权限尚未授予，请在系统辅助功能设置中允许 KuKu Remote Lite",
                                    "Accessibility / input permission not granted; allow KuKu Remote Lite in System Settings",
                                )
                            };
                            self.state.toast(msg, true);
                        }
                    }
                    ui_service::PermRequestKind::All => {
                        if p.screen_capture_granted && p.input_control_granted {
                            let missing_restore_token = p.platform == "linux"
                                && p.session_type.as_deref() == Some("wayland")
                                && p.portal_session_active == Some(true)
                                && p.wayland_restore_token_saved == Some(false);
                            if missing_restore_token {
                                self.state.toast(
                                    lang.pick(
                                        "Wayland Portal 权限已授权，但当前桌面未签发持久化 RestoreToken；如需重启后免弹窗与锁屏被控，请安装隔离 Root 守护服务",
                                        "Wayland Portal permissions granted, but this desktop did not issue a persistent RestoreToken; install the isolated Root DRM/KMS service for restart & lockscreen hosting",
                                    ),
                                    false,
                                );
                            } else {
                                self.state.toast(
                                    lang.pick(
                                        "Wayland Portal 录屏与输入权限已授权",
                                        "Wayland Portal screen & input permissions granted",
                                    ),
                                    false,
                                );
                            }
                        } else if p.screen_capture_granted {
                            self.state.toast(
                                lang.pick(
                                    "录屏已就绪，但辅助输入权限未就绪：请授权 Wayland RemoteDesktop Portal，或安装隔离的 Root DRM/KMS 系统级守护服务（无需加入 input 组）",
                                    "Screen ready, but input control unavailable: authorize Wayland RemoteDesktop Portal or install the isolated Root DRM/KMS systemd service (no input group needed)",
                                ),
                                true,
                            );
                        } else {
                            self.state.toast(
                                lang.pick(
                                    "Portal 不可用或未授权桌面共享；可配置 Root DRM 预登录服务",
                                    "Portal unavailable or desktop share declined; configure the Root DRM pre-login service",
                                ),
                                true,
                            );
                        }
                    }
                }
                let perms_ready = p.screen_capture_granted && p.input_control_granted;
                let root_drm_service_installed = self
                    .state
                    .linux_prelogin
                    .as_ref()
                    .is_some_and(|l| l.service_installed)
                    || {
                        #[cfg(target_os = "linux")]
                        {
                            std::path::Path::new(
                                kuku_remote_backend::linux_service::LINUX_SYSTEMD_UNIT_PATH,
                            )
                            .is_file()
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            false
                        }
                    };
                let should_prompt_wayland_portal = !self.started_hidden
                    && !self.boot_wayland_portal_prompted
                    && !self.boot_host_restore_user_paused
                    && !root_drm_service_installed
                    && kuku_remote::portable::portable_allow_host_mode()
                    && (self
                        .state
                        .backend
                        .startup_handoff_armed
                        .load(std::sync::atomic::Ordering::SeqCst)
                        || self
                            .state
                            .backend
                            .agent_backend
                            .should_auto_restore_hosting())
                    && p.platform == "linux"
                    && p.session_type.as_deref() == Some("wayland")
                    && p.wayland_restore_token_saved == Some(false)
                    && !perms_ready;
                self.state.permissions = Some(p);
                if perms_ready {
                    if self.pending_resume_hosting_after_perm {
                        self.pending_resume_hosting_after_perm = false;
                        self.boot_host_restore_user_paused = false;
                        self.boot_host_restore_attempts = 0;
                        let b = Arc::clone(&self.state.backend);
                        self.state.spawn_backend(async move {
                            LiteMsg::HostStatus(ops::resume_agent_hosting(&b).await)
                        });
                    } else {
                        self.maybe_retry_boot_host_restore();
                    }
                } else if should_prompt_wayland_portal {
                    self.boot_wayland_portal_prompted = true;
                    self.pending_resume_hosting_after_perm = true;
                    ui_service::mark_pending_perm_feedback(ui_service::PermRequestKind::All);
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "lite.perm",
                        "auto-prompting Wayland Portal permission once on foreground relaunch",
                    );
                    let b = Arc::clone(&self.state.backend);
                    self.state.spawn_backend(async move {
                        LiteMsg::DesktopPermissions(
                            ops::request_desktop_permission("all".to_owned(), &b).await,
                        )
                    });
                } else {
                    self.pending_resume_hosting_after_perm = false;
                }
            }
            LiteMsg::DesktopPermissions(Err(err)) => {
                let _ = ui_service::take_pending_perm_feedback();
                let _ = ui_host::take_pending_resume_hosting_after_perm();
                self.pending_resume_hosting_after_perm = false;
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "lite.perm",
                    &format!("get_desktop_permissions failed: {err}"),
                );
                self.state.toast(err, true);
            }
            LiteMsg::MacosPrelogin(Ok(m)) => self.state.macos_prelogin = Some(m),
            LiteMsg::MacosPrelogin(Err(err)) => self.state.toast(err, true),
            LiteMsg::WindowsPrelogin(Ok(w)) => self.state.windows_prelogin = Some(w),
            LiteMsg::WindowsPrelogin(Err(err)) => self.state.toast(err, true),
            LiteMsg::LinuxPrelogin(Ok(l)) => {
                let helper_ready = l.helper_connected;
                self.state.linux_prelogin = Some(l);
                if helper_ready {
                    self.maybe_retry_boot_host_restore();
                }
                self.state.spawn_backend(async move {
                    LiteMsg::DesktopPermissions(ops::get_desktop_permissions().await)
                });
            }
            LiteMsg::LinuxPrelogin(Err(err)) => self.state.toast(err, true),
            #[cfg(feature = "cloud")]
            LiteMsg::UpdateCheck(Ok(chk)) => {
                if !chk.has_update
                    && state::is_update_version_skipped(
                        &chk.current_version,
                        self.state.skipped_update_version.as_deref(),
                    )
                {
                    state::clear_skipped_update_version(&self.state.backend.data_dir);
                    self.state.skipped_update_version = None;
                }
                self.state.update_check = Some(chk);
            }
            #[cfg(feature = "cloud")]
            LiteMsg::UpdateCheck(Err(err)) => self.state.toast(err, true),
            LiteMsg::UpdateProgress(ev) => self.state.update_progress = Some(ev),
            LiteMsg::LanPeers(peers) => self.state.lan_peers = peers,
            LiteMsg::EndpointProbeDone { device_id, results } => {
                self.state.endpoint_probing.remove(&device_id);
                self.state.endpoint_probes.insert(device_id, results);
            }
            LiteMsg::RemoteConnected(res) => {
                self.state.clear_remote_connect_busy();
                match res {
                    Ok(session) => {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Info,
                            "lite.remote",
                            &format!(
                                "connected host={} platform={} transport={} targets={}",
                                session.host_id,
                                session.host_platform,
                                session.transport_label(),
                                session.targets.len()
                            ),
                        );
                        kuku_remote::zeroize_string(&mut self.state.direct_pin_input);
                        self.state.failed_connect_ctx = None;
                        self.state.last_mesh_connect_attempt = None;
                        self.state.attach_connected_remote(session);
                        self.state.refresh_active_display_modes();
                        self.state.tab = Tab::Remote;
                        self.state.toast(
                            self.state.lang.pick("远程控制已连接", "Remote session connected"),
                            false,
                        );
                    }
                    Err(err) => {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "lite.remote",
                            &format!("connect failed: {err}"),
                        );
                        let last_attempt = self.state.last_mesh_connect_attempt.take();
                        let display_err = match crate::state::parse_lite_pinned_failed_error(&err) {
                            Some((addr, reason)) if reason.to_ascii_lowercase().contains("timeout") => {
                                if self.state.lang == Lang::ZhCn {
                                    format!("指定连接地址 {addr} 响应超时")
                                } else {
                                    format!("Pinned endpoint {addr} timed out")
                                }
                            }
                            Some((addr, reason)) => {
                                if self.state.lang == Lang::ZhCn {
                                    format!("指定连接地址 {addr} 连接失败（{reason}）")
                                } else {
                                    format!("Pinned endpoint {addr} failed ({reason})")
                                }
                            }
                            None => err.clone(),
                        };
                        if let Some((node, used_pinned)) = last_attempt
                            && crate::state::is_switchable_lite_connect_error(&err)
                        {
                            let failed_pinned = crate::state::parse_lite_pinned_failed_error(&err)
                                .map(|(a, _)| a)
                                .or(used_pinned);
                            let cands = self.state.collect_device_endpoints(&node, None);
                            let addrs: Vec<String> = cands.into_iter().map(|c| c.addr).collect();
                            let default_port = if node.krp_port > 0 {
                                node.krp_port
                            } else {
                                kuku_proto::DEFAULT_KRP_PORT
                            };
                            let dev_id = node.device_id.clone();
                            self.state.failed_connect_ctx = Some(crate::state::FailedConnectContext {
                                node,
                                error: display_err.clone(),
                                failed_pinned_addr: failed_pinned,
                            });
                            self.state.probe_device_endpoints(dev_id, addrs, default_port);
                        }
                        self.state.toast(display_err, true);
                    }
                }
            }
            LiteMsg::RemoteDisconnected { host_id, reason } => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "lite.remote",
                    &format!("disconnected host={host_id} reason={reason}"),
                );
                if let Some(removed_name) = self.state.disconnect_remote_session(&host_id) {
                    if !self.state.has_any_remote() {
                        self.scaled_video_cache = video_decoder::ScaledVideoCache::default();
                    }
                    let msg = if self.state.has_any_remote() {
                        format!("{removed_name}: {reason}")
                    } else {
                        reason
                    };
                    self.state.toast(msg, true);
                }
            }
            LiteMsg::RemoteUpgraded {
                host_id,
                session_uid,
                new_client,
                transport_kind,
                probe_node,
            } => {
                let new_cli = new_client.0;
                let backend = Arc::clone(&self.state.backend);
                let ui_port = Arc::clone(&self.state.ui_port);
                let tx = self.state.tx.clone();
                if let Some(sess) = self.state.remote_sessions.iter_mut().find(|s| {
                    s.host_id == host_id
                        && s.session_uid == session_uid
                        && s.client.is_connected()
                }) {
                    let prev_transport = sess.client.active_transport_kind();
                    let host_name = sess.host_name.clone();
                    sess.apply_hot_upgraded_client(
                        Arc::clone(&new_cli),
                        transport_kind,
                        probe_node,
                        &backend,
                        ui_port,
                        tx,
                    );
                    backend.clear_silent_upgrade_backoff(&host_id);
                    let active_addr = new_cli.active_addr();
                    if transport_kind == kuku_proto::TransportPathKind::DirectP2p
                        && !active_addr.trim().is_empty()
                        && !active_addr.starts_with("ws")
                        && !active_addr.starts_with("peer:")
                    {
                        let derived_code = kuku_proto::derive_peer_code(&host_id);
                        let mut candidates = new_cli.peer_candidate_addrs().to_vec();
                        if let Some(direct_norm) =
                            kuku_remote::vault::normalize_direct_endpoint_candidate(&active_addr)
                            && !candidates.iter().any(|c| c.eq_ignore_ascii_case(&direct_norm))
                        {
                            candidates.push(direct_norm);
                        }
                        ops::record_connected_host_bookmark_with_candidates(
                            &backend,
                            &host_id,
                            &host_name,
                            &new_cli.addr,
                            Some(&derived_code),
                            None,
                            new_cli.host_identity_pubkey_hex.as_deref(),
                            &candidates,
                        );
                    }
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Info,
                        "lite.remote",
                        &format!(
                            "hot-upgraded host={host_id} session_uid={session_uid} {prev_transport:?} -> {transport_kind:?} addr={}",
                            new_cli.addr
                        ),
                    );
                } else {
                    new_cli.disconnect();
                }
            }
            LiteMsg::RemoteHybridGfxAck {
                host_id,
                target_id,
                active_pipeline,
                fallback_reason,
            } => {
                let mut toast_msg = None;
                if let Some(sess) = self.state.find_remote_mut(&host_id)
                    && (target_id.is_empty() || sess.selected_target_id == target_id)
                {
                    sess.live_hybrid_mode = active_pipeline;
                    sess.video_buf.set_hybrid_active(
                        active_pipeline != kuku_proto::HybridGfxPipelineMode::ClassicVideo,
                    );
                    if active_pipeline == kuku_proto::HybridGfxPipelineMode::ClassicVideo
                        && let Some(reason) = fallback_reason
                        && reason != kuku_proto::HybridGfxFallbackReason::UserOff
                    {
                        toast_msg = Some(format!(
                            "KuKu-GFX fallback -> ClassicVideo ({reason:?})"
                        ));
                    }
                }
                if let Some(msg) = toast_msg {
                    self.state.toast(msg, false);
                }
            }
            LiteMsg::RemoteClipboardPulled(res) => {
                if let Some(txt) = ui_remote::sync_clipboard_msg(&mut self.state, res) {
                    // `cpui::Ui::copy_text` is deferred until after `update()`, so probing
                    // `poll_clipboard_seq_probe()` right after it cannot capture the new OS seq.
                    // When a session is active, write synchronously on `clip_sync_lock` in a
                    // background worker and seed both seq watermarks immediately after write to
                    // prevent self-echo and cross-tab clipboard leakage.
                    if let Some(sess) = self.state.active_remote() {
                        let cl = std::sync::Arc::clone(&sess.clip_sync_lock);
                        let lr = std::sync::Arc::clone(&sess.last_remote_written_clip_seq);
                        let ls = std::sync::Arc::clone(&sess.last_synced_local_clip_seq);
                        drop(kuku_remote_backend::spawn_bg(async move {
                            let _clip_guard = cl.lock().await;
                            let _ = tokio::task::spawn_blocking(move || {
                                if kuku_remote_backend::desktop_host::set_clipboard(&txt).is_ok() {
                                    let new_seq =
                                        kuku_remote_backend::desktop_host::poll_clipboard_seq_probe();
                                    if new_seq > 0 {
                                        lr.store(new_seq, std::sync::atomic::Ordering::Release);
                                        ls.store(new_seq, std::sync::atomic::Ordering::Release);
                                    }
                                }
                            })
                            .await;
                        }));
                    } else {
                        self.pending_copy_text = Some(txt);
                    }
                }
            }
            LiteMsg::Toast { message, is_error } => {
                self.state.toast(message, is_error);
            }
            LiteMsg::RemoteDisplayModes {
                host_id,
                target_id,
                result,
            } => {
                if let Some(session) = self.state.find_remote_mut(&host_id)
                    && session.selected_target_id == target_id
                {
                    session.display_modes_loading = false;
                    match result {
                        Ok(snap) => {
                            session.display_modes = Some(snap);
                            session.display_modes_target_id = target_id;
                        }
                        Err(err) => {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Warn,
                                "lite.display",
                                &format!(
                                    "list_display_modes failed host={host_id} target={target_id}: {err}"
                                ),
                            );
                        }
                    }
                }
            }
            LiteMsg::RemoteDisplayResolutionApplied {
                host_id,
                target_id,
                result,
            } => {
                let mut should_refresh = false;
                let mut pending_toast: Option<(String, bool)> = None;
                let is_active_host =
                    self.state.active_remote_host_id.as_deref() == Some(host_id.as_str());
                let lang = self.state.lang;
                if let Some(session) = self.state.find_remote_mut(&host_id) {
                    session.display_modes_applying = false;
                    match result {
                        Ok(msg) => {
                            let _ = session.client.request_keyframe();
                            should_refresh =
                                is_active_host && session.selected_target_id == target_id;
                            let toast_msg = if msg.trim().is_empty() {
                                lang.pick("已更新远程显示设置", "Remote display settings updated")
                                    .to_owned()
                            } else if lang == Lang::ZhCn {
                                format!("显示设置已应用: {msg}")
                            } else {
                                format!("Display updated: {msg}")
                            };
                            pending_toast = Some((toast_msg, false));
                        }
                        Err(err) => {
                            pending_toast = Some((err, true));
                        }
                    }
                }
                if let Some((msg, is_err)) = pending_toast {
                    self.state.toast(msg, is_err);
                }
                if should_refresh {
                    self.state.refresh_active_display_modes();
                }
            }
            LiteMsg::RemoteVirtualDisplayUpdated {
                host_id,
                created,
                result,
            } => {
                let mut pending_toast: Option<(String, bool)> = None;
                let mut resubscribe_info: Option<(
                    Arc<kuku_remote::client::KrpRemoteClient>,
                    String,
                    u32,
                    Vec<kuku_proto::VideoFrameCodec>,
                )> = None;
                let is_active_host =
                    self.state.active_remote_host_id.as_deref() == Some(host_id.as_str());
                let lang = self.state.lang;
                if let Some(session) = self.state.find_remote_mut(&host_id) {
                    session.virtual_display_busy = false;
                    match result {
                        Ok(updated_targets) => {
                            let before_ids: std::collections::HashSet<String> = session
                                .targets
                                .iter()
                                .map(|tg| tg.id.clone())
                                .collect();
                            let next_target_id = if created {
                                updated_targets
                                    .iter()
                                    .find(|tg| {
                                        !before_ids.contains(&tg.id)
                                            && tg
                                                .capabilities
                                                .desktop
                                                .as_ref()
                                                .is_some_and(|d| d.is_virtual)
                                    })
                                    .or_else(|| {
                                        updated_targets.iter().rev().find(|tg| {
                                            tg.capabilities
                                                .desktop
                                                .as_ref()
                                                .is_some_and(|d| d.is_virtual)
                                        })
                                    })
                                    .or_else(|| updated_targets.last())
                                    .map(|tg| tg.id.clone())
                            } else {
                                updated_targets
                                    .iter()
                                    .find(|tg| tg.id == session.selected_target_id)
                                    .or_else(|| updated_targets.first())
                                    .map(|tg| tg.id.clone())
                            };
                            session.targets = updated_targets;
                            if let Some(tid) = next_target_id {
                                session.selected_target_id = tid.clone();
                                session.client.ensure_input_target_bound(Some(&tid));
                                session.display_modes = None;
                                session.display_modes_target_id.clear();
                                if !session.is_hibernated() {
                                    resubscribe_info = Some((
                                        Arc::clone(&session.client),
                                        tid,
                                        session.max_fps,
                                        session.codec_pref.codecs(),
                                    ));
                                }
                            }
                            let msg = if created {
                                lang.pick("已创建虚拟显示器", "Virtual display created")
                                    .to_owned()
                            } else {
                                lang.pick("已移除虚拟显示器", "Virtual display removed")
                                    .to_owned()
                            };
                            pending_toast = Some((msg, false));
                        }
                        Err(err) => {
                            pending_toast = Some((err, true));
                        }
                    }
                }
                if let Some((msg, is_err)) = pending_toast {
                    self.state.toast(msg, is_err);
                }
                if let Some((cli, tid, fps, codecs)) = resubscribe_info {
                    self.state.rt.spawn(async move {
                        let _ = cli.subscribe_stream_with_codecs(&tid, fps, codecs).await;
                        let _ = cli.request_keyframe();
                    });
                    if is_active_host {
                        self.state.refresh_active_display_modes();
                    }
                }
            }
            LiteMsg::PivCard(card) => {
                self.state.set_busy("piv_detect", false);
                self.state.piv_card = Some(card);
            }
            LiteMsg::PivStatusUpdated(st) => {
                let prev_locked = self.state.piv_status.locked;
                self.state.piv_status = st;
                if self.state.piv_status.locked {
                    self.handle_piv_locked_transition(prev_locked);
                } else {
                    self.state.account = ops::get_account_session(&self.state.backend);
                    self.refresh_ram_views_from_backend();
                }
            }
            LiteMsg::PivUnlocked(res) => {
                self.state.set_busy("piv_unlock", false);
                self.state.piv_status = self.state.backend.piv.status();
                match res {
                    Ok(st) => {
                        self.state.piv_status = st;
                        self.state.account = ops::get_account_session(&self.state.backend);
                        self.refresh_ram_views_from_backend();
                        self.sync_network_inputs_from_ram();
                        self.state.refresh_all_async();
                        self.state.toast(
                            self.state
                                .lang
                                .pick("硬件安全密钥已解锁工作台", "Hardware PIV key unlocked"),
                            false,
                        );
                    }
                    Err(err) => self.state.toast(err, true),
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::PivSyncDone(res) => {
                self.state.set_busy("piv_sync", false);
                self.state.piv_status = self.state.backend.piv.status();
                match res {
                    Ok(out) => {
                        self.refresh_ram_views_from_backend();
                        self.sync_network_inputs_from_ram();
                        self.state.refresh_all_async();
                        self.state.toast(
                            format!(
                                "{} (rev v{}, prefs {}, {} bookmarks)",
                                self.state.lang.pick("双向加密同步完成", "Two-plane sync completed"),
                                out.revision,
                                out.prefs_fields_count,
                                out.bookmarks_count
                            ),
                            false,
                        );
                    }
                    Err(err) => self.state.toast(err, true),
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::PivProvisioned(res) => {
                self.state.set_busy("piv_provision", false);
                match res {
                    Ok(msg) => self.state.toast(msg, false),
                    Err(err) => self.state.toast(err, true),
                }
            }
            LiteMsg::IncomingApproval(pending) => {
                let has_pending = pending.is_some();
                self.state.host_status.pending_approval = pending;
                if has_pending {
                    return Some(WindowAction::RevealMain {
                        prefer_main_hub: true,
                    });
                }
            }
            LiteMsg::WolReadiness(Ok(rep)) => {
                if self.state.wol_selected_macs.is_empty()
                    && let Some(first_mac) = rep.recommended_macs.first()
                {
                    self.state.wol_selected_macs = vec![first_mac.clone()];
                }
                self.state.wol_readiness = Some(rep);
            }
            LiteMsg::WolReadiness(Err(err)) => self.state.toast(err, true),
            LiteMsg::WolOsSetup(Ok(res)) => {
                let msg = res.message.clone();
                let is_err = !res.applied && !res.requires_elevation;
                self.state.wol_readiness = Some(res.readiness.clone());
                self.state.wol_setup_result = Some(res);
                self.state.toast(msg, is_err);
            }
            LiteMsg::WolOsSetup(Err(err)) => self.state.toast(err, true),
            LiteMsg::WolVerify(Ok(res)) => {
                let lang = self.state.lang;
                self.state.wol_readiness = Some(res.readiness.clone());
                let st = ops::get_agent_host_status_inner(&self.state.backend);
                self.state.apply_host_status(st);
                if res.ok {
                    self.state.toast(
                        if lang == crate::state::Lang::ZhCn {
                            format!(
                                "WoL 可用性检测通过（派发 {} 组幻数据包 · 在线局域网转发节点 {} 台）",
                                res.packets_sent, res.online_lan_peer_count
                            )
                        } else {
                            format!(
                                "WoL availability verified ({} packet(s) sent · {} online LAN peer(s))",
                                res.packets_sent, res.online_lan_peer_count
                            )
                        },
                        false,
                    );
                } else {
                    self.state.toast(
                        res.failure_reason.clone().unwrap_or_else(|| {
                            lang.pick("WoL 可用性检测未通过", "WoL availability check failed")
                                .to_owned()
                        }),
                        true,
                    );
                }
                self.state.wol_verify_result = Some(res);
            }
            LiteMsg::WolVerify(Err(err)) => self.state.toast(err, true),
            #[cfg(feature = "cloud")]
            LiteMsg::WakeDeviceResult(Ok(res)) => {
                self.state.set_busy("wake_device", false);
                let lang = self.state.lang;
                let macs = res.normalized_macs.join(", ");
                if res.local_packets_sent == 0 && res.peer_forwarded_count == 0 {
                    let err_detail = res
                        .cloud_error
                        .as_deref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default();
                    self.state.toast(
                        if lang == crate::state::Lang::ZhCn {
                            format!("已尝试唤醒 {macs}，但本机直发 0 组且暂无在线局域网转发节点{err_detail}")
                        } else {
                            format!("Attempted WoL for {macs}, but 0 local packets sent and no online LAN peer available{err_detail}")
                        },
                        true,
                    );
                } else {
                    self.state.toast(
                        if lang == crate::state::Lang::ZhCn {
                            format!(
                                "已向 {macs} 发送唤醒包（本机 {} 组 · 同账号节点 {} 台）",
                                res.local_packets_sent, res.peer_forwarded_count
                            )
                        } else {
                            format!(
                                "Sent WoL packet to {macs} ({} local · {} peer(s))",
                                res.local_packets_sent, res.peer_forwarded_count
                            )
                        },
                        false,
                    );
                }
            }
            #[cfg(feature = "cloud")]
            LiteMsg::WakeDeviceResult(Err(err)) => {
                self.state.set_busy("wake_device", false);
                self.state.toast(err, true);
            }
            LiteMsg::ShowMainWindow => {
                return Some(WindowAction::RevealMain {
                    prefer_main_hub: true,
                });
            }
            LiteMsg::RequestExit(_code) => return Some(WindowAction::Quit),
        }
        None
    }

    fn drain_messages(&mut self, mut app: Option<&mut AppControl<'_>>) {
        while let Ok(msg) = self.rx.try_recv() {
            match self.process_state_msg(msg) {
                Some(WindowAction::RevealMain { prefer_main_hub }) => {
                    if let Some(ref mut a) = app {
                        self.reveal_main_window(a, prefer_main_hub);
                    } else {
                        self.pending_reveal_main = true;
                        self.pending_reveal_prefer_hub |= prefer_main_hub;
                    }
                }
                Some(WindowAction::Quit) => {
                    if let Some(ref mut a) = app {
                        self.shutdown_and_quit(a);
                    } else {
                        self.pending_quit = true;
                    }
                }
                None => {}
            }
        }
    }

    fn shutdown_and_quit(&mut self, app: &mut AppControl<'_>) {
        self.cleanup_before_quit();
        app.quit();
    }

    fn sync_tray(&mut self, app: &mut AppControl<'_>) {
        if self.tray.is_none() && self.tray_retry_attempts < 6 {
            let now_ms = kuku_remote::now_epoch_ms();
            if self.tray_retry_attempts == 0
                || now_ms.saturating_sub(self.last_tray_attempt_ms) >= 3_000
            {
                self.tray_retry_wake_scheduled = false;
                self.last_tray_attempt_ms = now_ms;
                match Tray::new("com.kukuvm.remote.lite", &build_tray_icon()) {
                    Ok(tray) => {
                        tray.wake_with(app.waker());
                        self.tray = Some(tray);
                        self.tray_retry_attempts = 0;
                    }
                    Err(err) => {
                        self.tray_retry_attempts = self.tray_retry_attempts.saturating_add(1);
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "lite.tray",
                            &format!(
                                "Tray::new failed (attempt {}/6): {err:?}",
                                self.tray_retry_attempts
                            ),
                        );
                    }
                }
            }
            if self.started_hidden
                && self.tray.is_none()
                && self.tray_retry_attempts > 0
                && self.tray_retry_attempts < 6
                && app.windows().is_empty()
                && !self.tray_retry_wake_scheduled
            {
                self.tray_retry_wake_scheduled = true;
                let w = app.waker();
                self.state.rt.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(3_100)).await;
                    w.wake();
                });
            }
        }
        let listening = self.state.host_status.listening && !self.state.host_status.shield_paused;
        let has_remote = self.state.has_any_remote();
        let Some(ref tray) = self.tray else {
            return;
        };
        if self.last_tray_listening != Some(listening)
            || self.last_tray_has_remote != Some(has_remote)
            || self.last_tray_lang != Some(self.state.lang)
        {
            self.last_tray_listening = Some(listening);
            self.last_tray_has_remote = Some(has_remote);
            self.last_tray_lang = Some(self.state.lang);
            let tooltip = if listening {
                self.state
                    .lang
                    .pick("KuKu Remote Lite — 后台待命中", "KuKu Remote Lite — Hosting Ready")
            } else {
                self.state
                    .lang
                    .pick("KuKu Remote Lite — 已暂停", "KuKu Remote Lite — Paused")
            };
            tray.set_tooltip(tooltip);
            let toggle_label = if listening {
                self.state.lang.pick("暂停全部被控", "Pause Hosting")
            } else {
                self.state.lang.pick("开启本机被控", "Start Hosting")
            };
            let mut menu = TrayMenu::new().item(TrayItem::new(
                "show",
                self.state.lang.pick("显示主界面", "Show KuKu Remote Lite"),
            ));
            if has_remote {
                menu = menu.item(TrayItem::new(
                    "resume_remote",
                    self.state.lang.pick("切回远控画面", "Return to Remote Screen"),
                ));
            }
            menu = menu
                .item(TrayItem::new("toggle_host", toggle_label))
                .item(TrayItem::new(
                    "disconnect_all",
                    self.state.lang.pick("断开当前控制会话", "Disconnect Sessions"),
                ))
                .separator()
                .item(TrayItem::new(
                    "quit",
                    self.state.lang.pick("退出 KuKu Lite", "Quit"),
                ));
            tray.set_menu(&menu);
        }

        let events: Vec<TrayEvent> = tray.events().collect();
        let mut tray_clicked = false;
        for ev in events {
            match ev {
                TrayEvent::Clicked => {
                    if !tray_clicked {
                        tray_clicked = true;
                        if self.state.has_any_remote() {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Info,
                                "lite.tray",
                                "tray clicked while active_remote is connected; showing main UI without disconnecting",
                            );
                        }
                        self.reveal_main_window(app, true);
                    }
                }
                TrayEvent::Menu(id) => match id.as_str() {
                    "show" => self.reveal_main_window(app, true),
                    "resume_remote" => {
                        self.state.tab = Tab::Remote;
                        self.state.remote_view_show_hub = false;
                        self.state.remote_needs_focus = true;
                        self.reveal_main_window(app, false);
                    }
                    "toggle_host" => {
                        let b = Arc::clone(&self.state.backend);
                        if listening {
                            self.boot_host_restore_user_paused = true;
                            self.state.spawn_backend(async move {
                                LiteMsg::HostStatus(
                                    ops::stop_all_agent_sessions(
                                        Some("tray_pause".to_owned()),
                                        &b,
                                    )
                                    .await,
                                )
                            });
                        } else {
                            self.boot_host_restore_user_paused = false;
                            self.boot_host_restore_attempts = 0;
                            let linux_wayland_needs_perm = cfg!(target_os = "linux")
                                && self.state.permissions.as_ref().is_some_and(|p| {
                                    p.platform == "linux"
                                        && p.session_type.as_deref() == Some("wayland")
                                        && (!p.screen_capture_granted || !p.input_control_granted)
                                });
                            if linux_wayland_needs_perm {
                                self.pending_resume_hosting_after_perm = true;
                                ui_service::mark_pending_perm_feedback(
                                    ui_service::PermRequestKind::All,
                                );
                                self.state.spawn_backend(async move {
                                    LiteMsg::DesktopPermissions(
                                        ops::request_desktop_permission("all".to_owned(), &b)
                                            .await,
                                    )
                                });
                            } else {
                                self.state.spawn_backend(async move {
                                    LiteMsg::HostStatus(ops::resume_agent_hosting(&b).await)
                                });
                            }
                        }
                    }
                    "disconnect_all" => {
                        let b = Arc::clone(&self.state.backend);
                        self.state.spawn_backend(async move {
                            LiteMsg::HostStatus(
                                ops::disconnect_active_agent_sessions(
                                    Some("tray_disconnect".to_owned()),
                                    &b,
                                )
                                .await,
                            )
                        });
                    }
                    "quit" => {
                        self.shutdown_and_quit(app);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn render_sidebar(&mut self, ui: &mut Ui<'_>) {
        let lang = self.state.lang;
        let t = ui.theme();
        let listening = self.state.host_status.listening && !self.state.host_status.shield_paused;
        #[cfg(feature = "cloud")]
        let connectable_count = {
            let online_cloud_ids: Vec<&str> = self
                .state
                .mesh_nodes
                .iter()
                .filter(|n| {
                    let is_self = n.device_id == self.state.backend.device_id;
                    let (st, _) =
                        ui_remote::classify_mesh_device(n, is_self, &self.state.lan_peers);
                    st == ui_remote::DeviceStatus::OnlineReady
                })
                .map(|n| n.device_id.as_str())
                .collect();
            let extra_lan = self
                .state
                .lan_peers
                .iter()
                .filter(|p| !online_cloud_ids.contains(&p.beacon.host_id.as_str()))
                .count();
            online_cloud_ids.len() + extra_lan
        };
        #[cfg(not(feature = "cloud"))]
        let connectable_count = self.state.lan_peers.len();
        #[cfg(feature = "cloud")]
        let relay_count = self.state.self_hosted_relays.len() + self.state.official_relays.len();
        #[cfg(not(feature = "cloud"))]
        let relay_count = self.state.self_hosted_relays.len();
        let host_badge = if !self.state.host_status.active_controllers.is_empty() {
            format!("{}", self.state.host_status.active_controllers.len())
        } else if listening {
            "ON".to_owned()
        } else {
            "OFF".to_owned()
        };

        ui.column()
            .w(SIDEBAR_WIDTH)
            .h_fill()
            .bg_surface()
            .p(12)
            .gap(8)
            .children(|ui| {
                // Brand header
                ui.row().w_fill().gap(10).items_center().px(4).py(4).children(|ui| {
                    ui.row()
                        .size(34, 34)
                        .rounded(8)
                        .bg(t.accent)
                        .center()
                        .children(|ui| {
                            ui.icon(IconName::Monitor)
                                .size(18)
                                .text_color(Color::hex(0xffffff));
                        });
                    ui.column().w_fill().min_w(0).gap(1).children(|ui| {
                        ui.text("KuKu Remote").font_bold().truncate();
                        ui.text(format!("Lite · v{}", kuku_proto::app_display_version()))
                            .text_sm()
                            .muted()
                            .truncate();
                    });
                });

                if self.state.piv_status.portable_mode {
                    let mut lock_clicked = false;
                    ui.row()
                        .w_fill()
                        .px(6)
                        .py(4)
                        .gap(6)
                        .items_center()
                        .bg_muted()
                        .rounded_md()
                        .children(|ui| {
                            if self.state.piv_status.read_only_ram {
                                ui.badge(lang.pick("只读内存态", "Read-Only RAM"))
                                    .warning();
                            } else {
                                ui.badge(lang.pick("USB 便携", "USB Portable"))
                                    .primary();
                            }
                            ui.spacer();
                            if self.state.piv_status.unlocked_key_id.is_some()
                                && ui
                                    .button(lang.pick("锁屏", "Lock"))
                                    .icon(IconName::Lock)
                                    .icon_only()
                                    .tooltip(lang.pick("立即锁定便携工作台", "Lock Portable Workspace"))
                                    .danger()
                                    .small()
                                    .clicked()
                            {
                                lock_clicked = true;
                            }
                        });
                    if lock_clicked {
                        self.lock_workspace_now();
                    }
                }

                // Live local host pill card
                let peer_code = kuku_proto::derive_peer_code(&self.state.host_status.host_id);
                let formatted_peer = kuku_proto::format_peer_code(&peer_code);
                ui.column()
                    .w_fill()
                    .bg_muted()
                    .rounded_md()
                    .px(10)
                    .py(8)
                    .gap(4)
                    .children(|ui| {
                        ui.row().w_fill().gap(6).items_center().children(|ui| {
                            if listening {
                                if self.state.account.signed_in && self.state.account.cloud_online {
                                    ui.badge(lang.pick("云端在线", "Cloud Ready")).success();
                                } else if self.state.account.signed_in {
                                    ui.badge(lang.pick("仅局域网", "LAN Only")).warning();
                                } else {
                                    ui.badge(lang.pick("仅局域网", "LAN Only"));
                                }
                            } else {
                                ui.badge(lang.pick("被控暂停", "Host Paused")).warning();
                            }
                            ui.spacer();
                            if self.state.host_status.krp_port > 0 {
                                ui.text(format!(":{}", self.state.host_status.krp_port))
                                    .text_sm()
                                    .muted()
                                    .mono();
                            }
                        });
                        ui.text(format!("ID: {formatted_peer}"))
                            .text_sm()
                            .font_semibold()
                            .mono()
                            .truncate();
                    });

                // Primary workspace navigation
                ui.sidebar_label(lang.pick("工作台", "WORKSPACE"));
                if connectable_count > 0 {
                    ui.sidebar_item(
                        &mut self.state.tab,
                        Tab::Remote,
                        lang.pick("设备与远控", "Devices"),
                    )
                    .icon(IconName::Monitor)
                    .badge(connectable_count);
                } else {
                    ui.sidebar_item(
                        &mut self.state.tab,
                        Tab::Remote,
                        lang.pick("设备与远控", "Devices"),
                    )
                    .icon(IconName::Monitor);
                }

                ui.sidebar_item(
                    &mut self.state.tab,
                    Tab::Host,
                    lang.pick("本机被控", "Local Host"),
                )
                .icon(IconName::ShieldCheck)
                .badge(host_badge);

                ui.sidebar_label(lang.pick("配置与网络", "CONFIGURATION"));
                #[cfg(feature = "cloud")]
                ui.sidebar_item(
                    &mut self.state.tab,
                    Tab::Account,
                    lang.pick("账号管理", "Account"),
                )
                .icon(IconName::User);

                if relay_count > 0 {
                    ui.sidebar_item(
                        &mut self.state.tab,
                        Tab::Relay,
                        lang.pick("中继与网络", "Relays"),
                    )
                    .icon(IconName::Globe)
                    .badge(relay_count);
                } else {
                    ui.sidebar_item(
                        &mut self.state.tab,
                        Tab::Relay,
                        lang.pick("中继与网络", "Relays"),
                    )
                    .icon(IconName::Globe);
                }

                ui.sidebar_item(
                    &mut self.state.tab,
                    Tab::Service,
                    lang.pick("设置与诊断", "Settings"),
                )
                .icon(IconName::Settings);

                ui.spacer();
                ui.separator();

                // Signed-in account snippet
                let acc_label = if self.state.account.signed_in {
                    self.state
                        .account
                        .display_name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .or_else(|| {
                            self.state
                                .account
                                .email
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                        })
                        .unwrap_or_else(|| lang.pick("已登录账号", "Signed in").to_owned())
                } else {
                    lang.pick("未登录账号", "Not signed in").to_owned()
                };
                ui.row().w_fill().px(4).gap(6).items_center().children(|ui| {
                    ui.icon(IconName::User).size(14).text_color(t.muted_foreground);
                    ui.text(acc_label).text_sm().muted().truncate();
                });

                // 10-language selector (native names) & Theme toggle
                let mut selected_lang = lang;
                let lang_opts: [(Lang, &'static str); 10] =
                    Lang::ALL.map(|l| (l, l.native_name()));
                if ui.select(&mut selected_lang, &lang_opts).small().w_fill().changed()
                    && selected_lang != lang
                {
                    self.state.lang = selected_lang;
                    self.last_tray_listening = None;
                    self.last_tray_has_remote = None;
                    self.last_tray_lang = None;
                    ui.set_locale(selected_lang.cpui_locale());
                    self.applied_locale_lang = Some(selected_lang);
                    ops::sync_ui_preferences_patch(
                        kuku_remote_backend::UiPreferencesPatch {
                            language: Some(selected_lang.code()),
                            ..Default::default()
                        },
                        &self.state.backend,
                    );
                }

                ui.row().w_fill().gap(6).children(|ui| {
                    if ui
                        .button(if self.state.dark_mode {
                            lang.pick("浅色", "Light")
                        } else {
                            lang.pick("深色", "Dark")
                        })
                        .icon(if self.state.dark_mode {
                            IconName::Sun
                        } else {
                            IconName::Moon
                        })
                        .outline()
                        .small()
                        .w_fill()
                        .clicked()
                    {
                        self.state.dark_mode = !self.state.dark_mode;
                        ops::sync_ui_preferences_patch(
                            kuku_remote_backend::UiPreferencesPatch {
                                theme: Some(if self.state.dark_mode {
                                    "dark"
                                } else {
                                    "light"
                                }),
                                ..Default::default()
                            },
                            &self.state.backend,
                        );
                    }
                });

                // Explicit Quit button (always works regardless of close-to-tray setting)
                if ui
                    .button(lang.pick("退出程序", "Quit"))
                    .icon(IconName::Power)
                    .outline()
                    .small()
                    .w_fill()
                    .clicked()
                {
                    self.cleanup_before_quit();
                    ui.quit();
                }
            });
    }

    fn render_content_header(&mut self, ui: &mut Ui<'_>) {
        let lang = self.state.lang;
        let (title, subtitle) = match self.state.tab {
            Tab::Remote => (
                lang.pick("设备与远程控制", "Devices & Remote Control"),
                lang.pick(
                    "一键连接账号设备、局域网主机或输入 IP / 中继识别码",
                    "Connect to account devices, LAN hosts, or direct IP / relay codes",
                ),
            ),
            Tab::Host => (
                lang.pick("本机被控与安全", "Local Host & Security"),
                lang.pick(
                    "查看本机识别码、6 位动态安全码及被控访问权限",
                    "Manage Host ID, dynamic verification code, and access permissions",
                ),
            ),
            #[cfg(feature = "cloud")]
            Tab::Account => (
                lang.pick("账号与多端同步", "Account & Sync"),
                lang.pick(
                    "登录 KuKu 云账号以同步设备列表与官方中继节点",
                    "Sign in to sync your devices and official relay routes",
                ),
            ),
            Tab::Relay => (
                lang.pick("中继、私有云与代理", "Relays, Private Cloud & Proxy"),
                lang.pick(
                    "管理自建中继节点、私有云信令服务器及网络代理规则",
                    "Configure self-hosted relays, private cloud nodes, and network proxy",
                ),
            ),
            Tab::Service => (
                lang.pick("设置、更新与诊断", "Settings, Updates & Diagnostics"),
                lang.pick(
                    "窗口关闭行为、开机服务、系统权限、在线更新与运行日志",
                    "Close behavior, background services, OS permissions, updates, and logs",
                ),
            ),
        };

        ui.row()
            .w_fill()
            .bg_surface()
            .px(22)
            .py(14)
            .gap(12)
            .items_center()
            .children(|ui| {
                ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                    ui.text(title).text_size(18).font_bold().truncate();
                    ui.text(subtitle).text_sm().muted().truncate();
                });

                let mut header_lock_clicked = false;
                if self.state.piv_status.portable_mode {
                    if self.state.piv_status.read_only_ram {
                        ui.badge(lang.pick("只读内存态", "Read-Only RAM"))
                            .warning();
                    } else {
                        ui.badge(lang.pick("USB 便携版", "USB Portable"))
                            .primary();
                    }
                    if self.state.piv_status.unlocked_key_id.is_some()
                        && ui
                            .button(lang.pick("锁屏", "Lock"))
                            .icon(IconName::Lock)
                            .danger()
                            .small()
                            .clicked()
                    {
                        header_lock_clicked = true;
                    }
                }
                if header_lock_clicked {
                    self.lock_workspace_now();
                }

                if let Some(remote) = self.state.active_remote()
                    && (self.state.tab != Tab::Remote || self.state.remote_view_show_hub)
                    && ui
                        .button(if self.state.remote_sessions.len() > 1 {
                            format!(
                                "{} ({} · {})",
                                lang.pick("返回远程画面", "Back to Remote"),
                                remote.host_name,
                                self.state.remote_sessions.len()
                            )
                        } else {
                            format!(
                                "{} ({})",
                                lang.pick("返回远程画面", "Back to Remote"),
                                remote.host_name
                            )
                        })
                        .icon(IconName::Monitor)
                        .primary()
                        .small()
                        .clicked()
                {
                    self.state.tab = Tab::Remote;
                    self.state.remote_view_show_hub = false;
                    self.state.remote_needs_focus = true;
                }

                match self.state.tab {
                    Tab::Remote => {
                        if ui
                            .button(lang.pick("刷新设备", "Refresh"))
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .clicked()
                        {
                            self.state.refresh_devices();
                        }
                        if ui
                            .button(lang.pick("扫描局域网", "Scan LAN"))
                            .icon(IconName::Wifi)
                            .outline()
                            .small()
                            .clicked()
                        {
                            self.state.scan_lan();
                        }
                    }
                    Tab::Host => {
                        let listening = self.state.host_status.listening
                            && !self.state.host_status.shield_paused;
                        let allow_host_mode = kuku_remote::portable::portable_allow_host_mode();
                        if listening {
                            if ui
                                .button(lang.pick("暂停被控", "Pause Host"))
                                .icon(IconName::Pause)
                                .danger()
                                .small()
                                .clicked()
                            {
                                self.boot_host_restore_user_paused = true;
                                let b = Arc::clone(&self.state.backend);
                                self.state.spawn_backend(async move {
                                    LiteMsg::HostStatus(
                                        ops::stop_all_agent_sessions(
                                            Some("lite_header_pause".to_owned()),
                                            &b,
                                        )
                                        .await,
                                    )
                                });
                            }
                        } else if ui
                            .button(lang.pick("开启被控", "Start Host"))
                            .icon(IconName::Play)
                            .primary()
                            .small()
                            .disabled(!allow_host_mode)
                            .clicked()
                        {
                            let win_needs_admin = cfg!(target_os = "windows")
                                && self
                                    .state
                                    .permissions
                                    .as_ref()
                                    .is_some_and(|p| !p.is_elevated && !p.service_bridge_ready);
                            let linux_wayland_needs_perm = cfg!(target_os = "linux")
                                && self.state.permissions.as_ref().is_some_and(|p| {
                                    p.platform == "linux"
                                        && p.session_type.as_deref() == Some("wayland")
                                        && (!p.screen_capture_granted || !p.input_control_granted)
                                });
                            if win_needs_admin {
                                self.state.win_host_elevate_prompt_open = true;
                            } else if linux_wayland_needs_perm {
                                self.boot_host_restore_user_paused = false;
                                self.boot_host_restore_attempts = 0;
                                self.pending_resume_hosting_after_perm = true;
                                ui_service::mark_pending_perm_feedback(
                                    ui_service::PermRequestKind::All,
                                );
                                let b = Arc::clone(&self.state.backend);
                                self.state.spawn_backend(async move {
                                    LiteMsg::DesktopPermissions(
                                        ops::request_desktop_permission("all".to_owned(), &b)
                                            .await,
                                    )
                                });
                            } else {
                                self.boot_host_restore_user_paused = false;
                                self.boot_host_restore_attempts = 0;
                                let b = Arc::clone(&self.state.backend);
                                self.state.spawn_backend(async move {
                                    LiteMsg::HostStatus(ops::resume_agent_hosting(&b).await)
                                });
                            }
                        }
                    }
                    #[cfg(feature = "cloud")]
                    Tab::Account => {
                        if ui
                            .button(lang.pick("刷新", "Refresh"))
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .clicked()
                        {
                            self.state.refresh_all_async();
                        }
                    }
                    Tab::Relay | Tab::Service => {
                        if ui
                            .button(lang.pick("刷新", "Refresh"))
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .clicked()
                        {
                            self.state.refresh_all_async();
                        }
                    }
                }
            });
    }
}

impl App for KuKuLiteApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        // Keep shared Waker synchronized with current UI loop
        if self.state.waker.is_none() {
            let w = ui.waker();
            self.state.waker = Some(w.clone());
            self.state.ui_port.set_waker(w);
        }
        if !self.initial_refresh_started {
            self.initial_refresh_started = true;
            self.state.refresh_all_async();
        }
        self.drain_messages(None);
        if self.pending_quit {
            self.pending_quit = false;
            self.cleanup_before_quit();
            ui.quit();
            return;
        }
        if self.pending_reveal_main {
            ui.waker().wake();
        }
        self.state.ui_port.set_window_visibility(true, true);

        if self.applied_dark_mode != Some(self.state.dark_mode) {
            self.applied_dark_mode = Some(self.state.dark_mode);
            let appearance = if self.state.dark_mode {
                Appearance::Dark
            } else {
                Appearance::Light
            };
            ui.set_appearance(appearance);
        }
        // Note: `cpui` accepts `FontSet::cjk_language` only at window creation; Han glyph
        // preference updates on next launch while widget locale strings update immediately here.
        if self.applied_locale_lang != Some(self.state.lang) {
            self.applied_locale_lang = Some(self.state.lang);
            ui.set_locale(self.state.lang.cpui_locale());
        }

        let want_fullscreen = self.state.tab == Tab::Remote
            && self.state.active_remote().is_some()
            && !self.state.remote_view_show_hub
            && self.state.remote_fullscreen;
        if self.applied_fullscreen != want_fullscreen {
            self.applied_fullscreen = want_fullscreen;
            ui.set_fullscreen(want_fullscreen);
        }

        // Emit any queued clipboard / toast actions on the active UI pass
        if let Some(clip) = self.pending_copy_text.take() {
            ui.copy_text(&clip);
        }
        ui.set_toast_position(cpui::ToastPosition::TopCenter);
        let top_inset = if matches!(self.state.tab, Tab::Remote)
            && self.state.active_remote().is_some()
            && !self.state.remote_view_show_hub
        {
            if !self.state.remote_hud_hidden || self.state.remote_hud_hover_revealed {
                self.state
                    .remote_hud_bottom_px
                    .map(|b| b + 8.0)
                    .unwrap_or(86.0)
            } else {
                12.0
            }
        } else {
            0.0
        };
        ui.set_toast_insets(cpui::Edges {
            top: top_inset,
            ..cpui::Edges::default()
        });
        remote_session::drain_host_logs_export_result(&mut self.state);
        if !self.state.pending_toasts.is_empty() {
            let toasts = std::mem::take(&mut self.state.pending_toasts);
            for t in toasts {
                if t.is_error {
                    ui.toast(&t.message).danger();
                } else {
                    ui.toast(&t.message).success();
                }
            }
        }

        if self.state.tab != self.last_tab {
            self.last_main_scroll_offset = 0.0;
            if self.state.tab == Tab::Remote
                && self.state.active_remote().is_some()
                && !self.state.remote_view_show_hub
            {
                self.state.remote_needs_focus = true;
            }
        }
        if self.state.tab == Tab::Service && self.last_tab != Tab::Service {
            #[cfg(feature = "readme-demo")]
            let skip_diag = self.state.demo_active;
            #[cfg(not(feature = "readme-demo"))]
            let skip_diag = false;
            if !skip_diag {
                self.state.diag_snapshot = Some(ops::get_diagnostic_log_snapshot(
                    Some(120),
                    Some(self.state.diag_warn_only),
                ));
            }
        }
        self.last_tab = self.state.tab;

        if self.state.piv_status.locked {
            win_key_hook::update_capture_state(false, None);
            ui_piv::render_piv_lock_screen(&mut self.state, ui);
            return;
        }

        // Full-viewport viewer mode when an active remote screen session is running
        if self.state.tab == Tab::Remote
            && self.state.active_remote().is_some()
            && !self.state.remote_view_show_hub
        {
            if self.state.remote_fullscreen || self.state.remote_hud_hidden {
                ui.column().fill().children(|ui| {
                    ui_remote::render_remote_tab(&mut self.state, ui);
                });
            } else {
                ui.column().fill().p(8).gap(6).children(|ui| {
                    ui_remote::render_remote_tab(&mut self.state, ui);
                });
            }
            self.applied_fullscreen = self.state.tab == Tab::Remote
                && self.state.active_remote().is_some()
                && !self.state.remote_view_show_hub
                && self.state.remote_fullscreen;
        } else {
            win_key_hook::update_capture_state(false, None);
            let border = ui.theme().border;
            ui.row().fill().children(|ui| {
                self.render_sidebar(ui);
                // 1px vertical divider between sidebar and main workspace
                ui.column().w(1).h_fill().bg(border);
                ui.column().w_fill().h_fill().min_w(0).children(|ui| {
                    self.render_content_header(ui);
                    ui.separator();
                    let (_, scroll_resp) =
                        ui.scroll().w_fill().h_fill().children_with_response(|ui| {
                            ui.column()
                                .w_fill()
                                .px(22)
                                .py(16)
                                .gap(14)
                                .children(|ui| match self.state.tab {
                                    Tab::Remote => ui_remote::render_remote_tab(&mut self.state, ui),
                                    Tab::Host => ui_host::render_host_tab(&mut self.state, ui),
                                    #[cfg(feature = "cloud")]
                                    Tab::Account => {
                                        ui_account::render_account_tab(&mut self.state, ui)
                                    }
                                    Tab::Relay => ui_relay::render_relay_tab(&mut self.state, ui),
                                    Tab::Service => {
                                        ui_service::render_service_tab(&mut self.state, ui)
                                    }
                                });
                        });
                    let cur_offset = ui.scroll_offset(&scroll_resp);
                    let max_offset = ui
                        .scroll_metrics(&scroll_resp)
                        .map_or(0.0, |m| m.max_offset());
                    let boosted = compute_main_scroll_boost(
                        cur_offset,
                        self.last_main_scroll_offset,
                        ui.input(),
                        max_offset,
                    );
                    if let Some(clamped) = boosted {
                        ui.set_scroll_offset(&scroll_resp, clamped);
                        self.last_main_scroll_offset = clamped;
                    } else {
                        self.last_main_scroll_offset = cur_offset;
                    }
                });
            });
        }

        // Periodic light poll for active hosting approval / session state
        if !self.state.host_status.active_controllers.is_empty()
            || self.state.host_status.pending_approval.is_some()
        {
            ui.request_repaint_after(std::time::Duration::from_millis(900));
        } else if self.state.account.signed_in
            && !self.state.account.cloud_online
            && !self.state.host_status.lan_only_mode
        {
            ui.request_repaint_after(std::time::Duration::from_millis(1500));
        }
    }

    fn paint(&mut self, tag: u32, frame: &mut Frame<'_>, rect: Rect) {
        if tag != REMOTE_SCREEN_TAG {
            return;
        }
        frame.rect(rect, Color::hex(0x0b0f17));
        let Some(session) = self.state.active_remote() else {
            return;
        };
        let session_uid = session.session_uid;
        if let Some(f) = session.video_buf.latest() {
            let rot = if let Some(prev) = session.last_frame_landscape
                && f.width != 0
                && f.height != 0
                && f.width != f.height
                && prev != (f.width > f.height)
            {
                0
            } else {
                remote_session::normalize_rotation_deg(session.manual_rotation_deg)
            };
            let dst = remote_session::compute_video_dst_rect(
                rect,
                f.width,
                f.height,
                session.scale_mode,
                rot,
            );
            let scale = frame.scale().max(0.5);
            let dst_w_px = (dst.w * scale).round().max(1.0) as u32;
            let dst_h_px = (dst.h * scale).round().max(1.0) as u32;
            session.video_buf.set_desired_dst_size(dst_w_px, dst_h_px);
            let rev = session.video_buf.revision();
            if rot == 0
                && let Some(bg_scaled) = session.video_buf.latest_scaled_for(rev, dst_w_px, dst_h_px)
            {
                frame.pixels_scaled(dst, dst_w_px, dst_h_px, &bg_scaled, rect);
                return;
            }
            let cache_rev = remote_session::video_paint_revision(rev, rot);
            let frame_weak = Arc::downgrade(&f.rgba);
            let src_frame = if rot == 0 {
                if let Some(sess) = self.state.active_remote_mut() {
                    sess.rotated_frame_cache = None;
                }
                &f
            } else {
                let needs_rotate = !matches!(
                    self.state
                        .active_remote()
                        .and_then(|s| s.rotated_frame_cache.as_ref()),
                    Some((cached_rev, cached_rot, cached_weak, _))
                        if *cached_rev == rev
                            && *cached_rot == rot
                            && std::sync::Weak::ptr_eq(cached_weak, &frame_weak)
                );
                if needs_rotate {
                    let (rw, rh, rotated_rgba) =
                        rotate_rgba_for_display(f.width, f.height, &f.rgba, rot);
                    if let Some(sess) = self.state.active_remote_mut() {
                        sess.rotated_frame_cache = Some((
                            rev,
                            rot,
                            frame_weak,
                            video_decoder::SharedVideoFrame {
                                width: rw,
                                height: rh,
                                codec_label: f.codec_label,
                                last_frame_yuv444: f.last_frame_yuv444,
                                rgba: Arc::new(rotated_rgba),
                            },
                        ));
                    }
                }
                &self
                    .state
                    .active_remote()
                    .and_then(|s| s.rotated_frame_cache.as_ref())
                    .expect("rotated frame cache populated")
                    .3
            };
            let pixels = self.scaled_video_cache.get_or_scale(
                session_uid,
                cache_rev,
                src_frame,
                dst_w_px,
                dst_h_px,
            );
            frame.pixels_scaled(dst, dst_w_px, dst_h_px, pixels, rect);
        }
    }

    fn close_requested(&mut self, _window: Window) -> bool {
        if self.recreating_main_window || self.pending_reopen_main {
            self.recreating_main_window = false;
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "lite.window",
                "close_requested during Wayland main window recreate; preserving active remote session",
            );
            return true;
        }
        let hide_to_tray = self.state.lite_hide_to_tray;
        let backend_close_to_tray = self.state.backend.agent_backend.close_to_tray();
        let tray_ready = self.tray.is_some();
        let listening =
            self.state.host_status.listening && !self.state.host_status.shield_paused;
        let has_remote = self.state.has_any_remote();
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "lite.window",
            &format!(
                "close_requested hide_to_tray={hide_to_tray} backend_close_to_tray={backend_close_to_tray} tray_ready={tray_ready} listening={listening} has_remote={has_remote} remote_count={} allow_quit={}",
                self.state.remote_sessions.len(),
                self.allow_quit,
            ),
        );
        match decide_lite_close_action(
            self.allow_quit,
            hide_to_tray,
            backend_close_to_tray,
            tray_ready,
        ) {
            LiteCloseAction::HideToTray => {
                self.pending_hide_main = true;
                if let Some(ref w) = self.state.waker {
                    w.wake();
                }
                return false;
            }
            LiteCloseAction::MinimizeToTaskbar => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "lite.tray",
                    "tray unavailable; minimizing main window to taskbar to keep host online",
                );
                self.pending_minimize_main = true;
                if let Some(ref w) = self.state.waker {
                    w.wake();
                }
                return false;
            }
            LiteCloseAction::Quit => {}
        }
        self.state.shutdown_all_remotes();
        self.user_closed_main_to_quit = true;
        self.cleanup_before_quit();
        true
    }

    fn update(&mut self, app: &mut AppControl<'_>) {
        if self.state.waker.is_none() {
            let w = app.waker();
            self.state.waker = Some(w.clone());
            self.state.ui_port.set_waker(w);
        }
        if !self.initial_refresh_started {
            self.initial_refresh_started = true;
            self.state.refresh_all_async();
        }
        if let Some(ref instance) = self.instance {
            instance.wake_with(app.waker());
        }
        if self.pending_minimize_main {
            self.pending_minimize_main = false;
            self.pending_focus_ticks = 0;
            app.minimize_window(Window::MAIN);
        }
        if self.pending_hide_main {
            self.pending_hide_main = false;
            self.pending_focus_ticks = 0;
            self.window_hidden = true;
            self.scaled_video_cache = video_decoder::ScaledVideoCache::default();
            if self.wayland_compositor_session {
                self.state.ui_port.set_window_visibility(false, false);
                app.close_window(Window::MAIN);
            } else {
                self.state.ui_port.set_window_visibility(true, false);
                app.hide_window(Window::MAIN);
            }
        }
        if self.pending_focus_ticks > 0
            && !self.pending_reopen_main
            && app.windows().contains(&Window::MAIN)
        {
            self.pending_focus_ticks -= 1;
            app.focus_window(Window::MAIN);
            if self.pending_focus_ticks > 0 {
                app.waker().wake();
            }
        }
        let instance_activated = self
            .instance
            .as_ref()
            .is_some_and(|inst| inst.activations().count() > 0);
        if app.reopened() || instance_activated || self.pending_reveal_main {
            let prefer_hub =
                self.pending_reveal_prefer_hub || app.reopened() || instance_activated;
            self.pending_reveal_main = false;
            self.pending_reveal_prefer_hub = false;
            self.reveal_main_window(app, prefer_hub);
        }
        self.drain_messages(Some(app));
        if self.pending_quit {
            self.pending_quit = false;
            self.shutdown_and_quit(app);
            return;
        }
        self.sync_tray(app);

        if self.pending_reopen_main && !app.windows().contains(&Window::MAIN) {
            self.pending_reopen_main = false;
            self.recreating_main_window = false;
            self.window_hidden = false;
            self.applied_fullscreen = false;
            self.state.ui_port.set_window_visibility(true, true);
            app.open_window(
                Window::MAIN,
                main_window_options(self.state.dark_mode, self.state.lang),
            );
            self.pending_focus_ticks = 2;
            app.waker().wake();
        }

        if self.started_hidden
            && self.tray.is_none()
            && self.tray_retry_attempts >= 6
            && app.windows().is_empty()
            && !self.pending_quit
            && !self.allow_quit
        {
            self.started_hidden = false;
            self.pending_reopen_main = false;
            self.window_hidden = false;
            self.applied_fullscreen = false;
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "lite.tray",
                "tray unavailable during hidden boot after retries; opening main window",
            );
            self.state.ui_port.set_window_visibility(true, true);
            app.open_window(
                Window::MAIN,
                main_window_options(self.state.dark_mode, self.state.lang),
            );
            self.pending_focus_ticks = 2;
            app.waker().wake();
        }

        if should_quit_when_windowless(
            self.allow_quit,
            self.user_closed_main_to_quit,
            self.pending_reopen_main,
            app.windows().is_empty(),
        ) {
            if !self.allow_quit {
                self.cleanup_before_quit();
            }
            app.quit();
            return;
        }

        #[cfg(feature = "readme-demo")]
        let skip_poll = self.state.demo_active;
        #[cfg(not(feature = "readme-demo"))]
        let skip_poll = false;
        let now = kuku_remote::now_epoch_ms();
        if !skip_poll && now.saturating_sub(self.last_tick_refresh_ms) >= 3_500 {
            self.last_tick_refresh_ms = now;
            #[cfg(feature = "cloud")]
            {
                if ops::cloud_session_needs_maintenance(&self.state.backend)
                    && let Some(maint_guard) =
                        self.state.backend.cloud.try_begin_session_maintenance()
                {
                    let b = std::sync::Arc::clone(&self.state.backend);
                    self.state.spawn_backend(async move {
                        let _guard = maint_guard;
                        match ops::maintain_cloud_session_health(&b).await {
                            ops::CloudSessionHealthAction::Refreshed(acc) => {
                                LiteMsg::AccountUpdated(Ok(acc))
                            }
                            ops::CloudSessionHealthAction::SignedOut(acc) => {
                                LiteMsg::SessionSignedOutRemotely(acc)
                            }
                            ops::CloudSessionHealthAction::Unchanged
                            | ops::CloudSessionHealthAction::TransientFailure(_) => {
                                LiteMsg::SessionMaintenanceIdle
                            }
                        }
                    });
                }
                let prev_cloud_online = self.state.account.cloud_online;
                self.state.account = ops::get_account_session(&self.state.backend);
                let cloud_changed = self.state.account.cloud_online != prev_cloud_online;
                let periodic_mesh_due = now.saturating_sub(self.last_mesh_poll_ms) >= 14_000;
                if cloud_changed || periodic_mesh_due {
                    self.last_mesh_poll_ms = now;
                    if self.state.account.signed_in {
                        let st2 = Arc::clone(&self.state.backend);
                        self.state.spawn_backend(async move {
                            LiteMsg::MeshNodes(ops::list_cloud_mesh_nodes(&st2).await)
                        });
                        if cloud_changed
                            && self.state.account.cloud_online
                            && self.state.official_relays.is_empty()
                        {
                            let st3 = Arc::clone(&self.state.backend);
                            self.state.spawn_backend(async move {
                                LiteMsg::OfficialRelays(ops::list_official_relay_nodes(&st3).await)
                            });
                        }
                    }
                    self.state.private_cloud = ops::get_private_cloud_config(&self.state.backend);
                }
            }
            #[cfg(not(feature = "cloud"))]
            {
                let periodic_mesh_due = now.saturating_sub(self.last_mesh_poll_ms) >= 14_000;
                if periodic_mesh_due {
                    self.last_mesh_poll_ms = now;
                    self.state.private_cloud = ops::get_private_cloud_config(&self.state.backend);
                }
            }
            let st = ops::get_agent_host_status_inner(&self.state.backend);
            self.state.apply_host_status(st);
            if self.state.tab == Tab::Service {
                self.state.diag_snapshot = Some(ops::get_diagnostic_log_snapshot(
                    Some(120),
                    Some(self.state.diag_warn_only),
                ));
            }
        }
        let needs_host_restore_poll = {
            let b = &self.state.backend;
            kuku_remote::portable::portable_allow_host_mode()
                && !self.boot_host_restore_user_paused
                && self.boot_host_restore_attempts < MAX_BOOT_HOST_RESTORE_ATTEMPTS
                && (b
                    .startup_handoff_armed
                    .load(std::sync::atomic::Ordering::SeqCst)
                    || b.agent_backend.should_auto_restore_hosting())
                && (b.agent_backend.is_shield_paused() || b.agent_backend.krp_port() == 0)
        };
        if !skip_poll
            && (matches!(self.state.tab, Tab::Host | Tab::Service) || needs_host_restore_poll)
        {
            let needs_perm_poll = self.state.permissions.as_ref().is_none_or(|p| {
                !p.screen_capture_granted
                    || !p.input_control_granted
                    || (cfg!(target_os = "windows") && !p.is_elevated && !p.service_bridge_ready)
            });
            if now.saturating_sub(self.last_perm_poll_ms) >= 5_000 {
                if needs_perm_poll {
                    self.last_perm_poll_ms = now;
                    self.state.spawn_backend(async move {
                        LiteMsg::DesktopPermissions(ops::get_desktop_permissions().await)
                    });
                } else if needs_host_restore_poll {
                    self.last_perm_poll_ms = now;
                    self.maybe_retry_boot_host_restore();
                }
            } else if needs_host_restore_poll
                && !needs_perm_poll
                && !self
                    .boot_host_restore_wake_scheduled
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
            {
                let flag = Arc::clone(&self.boot_host_restore_wake_scheduled);
                let w = app.waker();
                self.state.rt.spawn(async move {
                    tokio::time::sleep(std::time::Duration::from_millis(2_000)).await;
                    flag.store(false, std::sync::atomic::Ordering::Release);
                    w.wake();
                });
            }
        }

        // Background silent Relay -> Direct P2P upgrade scheduler (3-second cadence).
        if !skip_poll
            && !kuku_remote::active_network_profile().force_relay_only
            && kuku_remote::p2p_config::active_connection_route_mode()
                != kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay
        {
            let relay_snapshots: Vec<remote_session::LiteSilentUpgradeSnapshot> = self
                .state
                .remote_sessions
                .iter()
                .filter(|s| {
                    !s.is_hibernated()
                        && s.client.active_transport_kind()
                            != kuku_proto::TransportPathKind::DirectP2p
                        && s.client.is_connected()
                        && self.state.backend.device_route_override(&s.host_id)
                            != Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay)
                })
                .map(|s| s.silent_upgrade_snapshot())
                .collect();
            if !relay_snapshots.is_empty() {
                let cur_nic_hash = kuku_remote::discovery::cached_or_compute_local_nic_hash();
                let nic_changed = cur_nic_hash != self.last_silent_upgrade_nic_hash;
                if nic_changed {
                    self.last_silent_upgrade_nic_hash = cur_nic_hash;
                    kuku_remote::invalidate_udp_preflight_cache();
                    for snap in &relay_snapshots {
                        self.state.backend.clear_silent_upgrade_backoff(&snap.host_id);
                    }
                }
                if nic_changed || now.saturating_sub(self.last_silent_upgrade_poll_ms) >= 3_000 {
                    self.last_silent_upgrade_poll_ms = now;
                    for snap in relay_snapshots {
                        let backend = Arc::clone(&self.state.backend);
                        let ui_port = Arc::clone(&self.state.ui_port);
                        let tx = self.state.tx.clone();
                        self.state.rt.spawn(async move {
                            remote_session::try_lite_silent_upgrade(snap, backend, ui_port, tx)
                                .await;
                        });
                    }
                }
                if !self
                    .silent_upgrade_wake_scheduled
                    .swap(true, std::sync::atomic::Ordering::AcqRel)
                {
                    let flag = Arc::clone(&self.silent_upgrade_wake_scheduled);
                    let w = app.waker();
                    self.state.rt.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_millis(3_000)).await;
                        flag.store(false, std::sync::atomic::Ordering::Release);
                        w.wake();
                    });
                }
            }
        }
    }
}

impl KuKuLiteApp {
    fn reveal_main_window(&mut self, app: &mut AppControl<'_>, prefer_main_hub: bool) {
        self.started_hidden = false;
        self.state.ui_port.set_window_visibility(true, true);
        let has_pending_approval = self.state.host_status.pending_approval.is_some();
        let has_active_remote = self.state.has_any_remote();
        let nav = decide_reveal_nav_action(
            prefer_main_hub,
            has_pending_approval,
            has_active_remote,
            self.state.remote_view_show_hub,
        );
        if has_active_remote {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "lite.window",
                &format!(
                    "reveal_main_window prefer_main_hub={prefer_main_hub} nav={nav:?} remote_view_show_hub={} pending_approval={has_pending_approval}",
                    self.state.remote_view_show_hub
                ),
            );
        }
        match nav {
            RevealNavAction::ShowHostApproval => {
                self.state.tab = Tab::Host;
                if self.state.remote_fullscreen {
                    self.state.remote_fullscreen = false;
                    self.state.remote_hud_hidden = false;
                    self.state.remote_hud_hover_revealed = false;
                    self.state.remote_hud_popover_open = false;
                    self.state.remote_hud_bottom_px = None;
                }
            }
            RevealNavAction::ShowRemoteHub => {
                self.state.remote_view_show_hub = true;
                if self.state.remote_fullscreen {
                    self.state.remote_fullscreen = false;
                    self.state.remote_hud_hidden = false;
                    self.state.remote_hud_hover_revealed = false;
                    self.state.remote_hud_popover_open = false;
                    self.state.remote_hud_bottom_px = None;
                }
            }
            RevealNavAction::FocusActiveRemote => {
                self.state.tab = Tab::Remote;
                self.state.remote_needs_focus = true;
            }
            RevealNavAction::KeepCurrent => {}
        }
        let has_main = app.windows().contains(&Window::MAIN);
        let was_hidden = self.window_hidden;
        self.window_hidden = false;
        if has_main {
            if self.wayland_compositor_session && was_hidden {
                self.pending_reopen_main = true;
                self.recreating_main_window = true;
                app.close_window(Window::MAIN);
            } else {
                app.focus_window(Window::MAIN);
                self.pending_focus_ticks = 2;
                app.waker().wake();
            }
        } else {
            self.pending_reopen_main = false;
            self.applied_fullscreen = false;
            app.open_window(
                Window::MAIN,
                main_window_options(self.state.dark_mode, self.state.lang),
            );
            self.pending_focus_ticks = 2;
            app.waker().wake();
        }
    }
}

fn should_quit_when_windowless(
    allow_quit: bool,
    user_closed_main_to_quit: bool,
    pending_reopen_main: bool,
    windows_empty: bool,
) -> bool {
    allow_quit || (user_closed_main_to_quit && !pending_reopen_main && windows_empty)
}

fn compute_main_scroll_boost(
    cur_offset: f32,
    last_offset: f32,
    input: &cpui::Input,
    max_offset: f32,
) -> Option<f32> {
    if input.touch_scroll
        || input.command
        || input.pinch.is_some()
        || input.scroll.abs() <= 0.01
        || (cur_offset - last_offset) * input.scroll <= 0.0
    {
        return None;
    }
    let target = if input.scroll_notches {
        last_offset + input.scroll * 1.9
    } else {
        let boost = if cfg!(target_os = "linux") { 2.0 } else { 1.0 };
        cur_offset + input.scroll * boost
    };
    Some(target.clamp(0.0, max_offset.max(0.0)))
}

#[cfg(any(target_os = "linux", test))]
fn parse_x11_display_number(display: &str) -> Option<u32> {
    let trimmed = display.trim();
    let after_colon = trimmed
        .strip_prefix(':')
        .or_else(|| trimmed.strip_prefix("unix:"))?;
    let (disp_part, screen_part) = match after_colon.split_once('.') {
        Some((d, s)) => (d, Some(s)),
        None => (after_colon, None),
    };
    if disp_part.is_empty() || !disp_part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(screen) = screen_part
        && (screen.is_empty() || !screen.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    disp_part.parse::<u32>().ok()
}

#[cfg(any(target_os = "linux", test))]
fn infer_xmodifiers_value(
    current_xmodifiers: Option<&str>,
    qt_im_module: Option<&str>,
    gtk_im_module: Option<&str>,
    has_fcitx_binary: bool,
) -> Option<&'static str> {
    let needs_override = match current_xmodifiers.map(str::trim) {
        None | Some("") => true,
        Some(v) => v.eq_ignore_ascii_case("@im=none") || v.eq_ignore_ascii_case("@im=local"),
    };
    if !needs_override {
        return None;
    }

    for candidate in [qt_im_module, gtk_im_module].into_iter().flatten() {
        let low = candidate.trim().to_ascii_lowercase();
        if low.is_empty() {
            continue;
        }
        if low.starts_with("fcitx") || low.starts_with("sogou") {
            return Some("@im=fcitx");
        }
        if low.starts_with("ibus") {
            return Some("@im=ibus");
        }
    }

    if has_fcitx_binary {
        Some("@im=fcitx")
    } else {
        None
    }
}

#[cfg(target_os = "linux")]
fn non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

#[cfg(target_os = "linux")]
fn probe_x11_socket(display_num: u32) -> bool {
    use std::os::linux::net::SocketAddrExt;
    use std::os::unix::net::{SocketAddr, UnixStream};

    let fs_path = format!("/tmp/.X11-unix/X{display_num}");
    if UnixStream::connect(&fs_path).is_ok() {
        return true;
    }
    if let Ok(abstract_addr) = SocketAddr::from_abstract_name(fs_path.as_bytes())
        && UnixStream::connect_addr(&abstract_addr).is_ok()
    {
        return true;
    }
    false
}

#[cfg(any(target_os = "linux", test))]
fn parse_uid_from_proc_status(status: &str) -> Option<u32> {
    status.lines().find_map(|line| {
        let rest = line.strip_prefix("Uid:")?;
        rest.split_whitespace().next()?.parse::<u32>().ok()
    })
}

#[cfg(target_os = "linux")]
fn configure_linux_desktop_env() {
    // Recover missing session runtime dir / D-Bus address (e.g. stripped desktop launcher /
    // sudo/pkexec) so Wayland Portal & tray remain reachable.
    let uid_opt = non_empty_env("SUDO_UID")
        .and_then(|s| s.parse::<u32>().ok())
        .or_else(|| non_empty_env("PKEXEC_UID").and_then(|s| s.parse::<u32>().ok()))
        .or_else(|| {
            std::fs::read_to_string("/proc/self/status")
                .ok()
                .and_then(|s| parse_uid_from_proc_status(&s))
        });
    if let Some(uid) = uid_opt {
        let candidate_runtime_dir = format!("/run/user/{uid}");
        let runtime_dir_exists = std::path::Path::new(&candidate_runtime_dir).is_dir();
        let cur_xdg_runtime = non_empty_env("XDG_RUNTIME_DIR");
        let eff_runtime_dir = cur_xdg_runtime
            .clone()
            .unwrap_or_else(|| candidate_runtime_dir.clone());
        if cur_xdg_runtime.is_none() && runtime_dir_exists {
            // SAFETY: Called once in single-threaded `main()` before Tokio/cpui spawn any threads.
            unsafe {
                std::env::set_var("XDG_RUNTIME_DIR", &candidate_runtime_dir);
            }
        }
        let bus_socket_path = format!("{eff_runtime_dir}/bus");
        if non_empty_env("DBUS_SESSION_BUS_ADDRESS").is_none()
            && std::path::Path::new(&bus_socket_path).exists()
        {
            // SAFETY: Called once in single-threaded `main()` before Tokio/cpui spawn any threads.
            unsafe {
                std::env::set_var(
                    "DBUS_SESSION_BUS_ADDRESS",
                    format!("unix:path={bus_socket_path}"),
                );
            }
        }
    }

    let force_wayland = non_empty_env("KUKU_LITE_BACKEND")
        .is_some_and(|v| v.eq_ignore_ascii_case("wayland"));

    let orig_wayland_display = non_empty_env("WAYLAND_DISPLAY");
    let orig_wayland_socket = non_empty_env("WAYLAND_SOCKET");

    if !force_wayland
        && (orig_wayland_display.is_some() || orig_wayland_socket.is_some())
        && let Some(display) = non_empty_env("DISPLAY")
        && let Some(disp_num) = parse_x11_display_number(&display)
        && probe_x11_socket(disp_num)
    {
        // SAFETY: Called once in single-threaded `main()` before Tokio/cpui spawn any threads.
        unsafe {
            if let Some(val) = orig_wayland_display {
                std::env::set_var("KUKU_ORIG_WAYLAND_DISPLAY", val);
            }
            if let Some(val) = orig_wayland_socket {
                std::env::set_var("KUKU_ORIG_WAYLAND_SOCKET", val);
            }
            std::env::remove_var("WAYLAND_DISPLAY");
            std::env::remove_var("WAYLAND_SOCKET");
        }
    }

    if non_empty_env("WAYLAND_DISPLAY").is_none() && non_empty_env("WAYLAND_SOCKET").is_none() {
        let cur_xmod = non_empty_env("XMODIFIERS");
        let qt_im = non_empty_env("QT_IM_MODULE");
        let gtk_im = non_empty_env("GTK_IM_MODULE");
        let has_fcitx = std::path::Path::new("/usr/bin/fcitx5").exists()
            || std::path::Path::new("/usr/bin/fcitx").exists();
        if let Some(xmod) = infer_xmodifiers_value(
            cur_xmod.as_deref(),
            qt_im.as_deref(),
            gtk_im.as_deref(),
            has_fcitx,
        ) {
            // SAFETY: Called once in single-threaded `main()` before Tokio/cpui spawn any threads.
            unsafe {
                std::env::set_var("XMODIFIERS", xmod);
            }
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn configure_linux_desktop_env() {}

#[cfg(any(target_os = "linux", test))]
fn is_wayland_compositor_session_from_env(
    wayland_display: Option<&str>,
    wayland_socket: Option<&str>,
    orig_wayland_display: Option<&str>,
    orig_wayland_socket: Option<&str>,
    xdg_session_type: Option<&str>,
) -> bool {
    let has_non_empty = |v: Option<&str>| v.is_some_and(|s| !s.trim().is_empty());
    has_non_empty(wayland_display)
        || has_non_empty(wayland_socket)
        || has_non_empty(orig_wayland_display)
        || has_non_empty(orig_wayland_socket)
        || xdg_session_type
            .map(str::trim)
            .is_some_and(|v| v.eq_ignore_ascii_case("wayland"))
}

#[cfg(target_os = "linux")]
fn is_wayland_compositor_session() -> bool {
    is_wayland_compositor_session_from_env(
        non_empty_env("WAYLAND_DISPLAY").as_deref(),
        non_empty_env("WAYLAND_SOCKET").as_deref(),
        non_empty_env("KUKU_ORIG_WAYLAND_DISPLAY").as_deref(),
        non_empty_env("KUKU_ORIG_WAYLAND_SOCKET").as_deref(),
        non_empty_env("XDG_SESSION_TYPE").as_deref(),
    )
}

#[cfg(not(target_os = "linux"))]
fn is_wayland_compositor_session() -> bool {
    false
}

fn build_kuku_theme(dark: bool) -> Theme {
    let white = Color::hex(0xffffff);
    if dark {
        let base = Theme::dark()
            .with_base_color(BaseColor::Slate)
            .with_accent(Color::hex(0x2563eb))
            .with_radius(8.0);
        Theme {
            background: Color::hex(0x0b0f17),
            surface: Color::hex(0x131b29),
            muted: Color::hex(0x1a2538),
            border: Color::hex(0x253349),
            border_strong: Color::hex(0x364966),
            accent: Color::hex(0x2563eb),
            accent_hover: Color::hex(0x3b82f6),
            accent_active: Color::hex(0x1d4ed8),
            accent_foreground: white,
            danger: Color::hex(0xdc2626),
            danger_hover: Color::hex(0xef4444),
            danger_foreground: white,
            ..base
        }
    } else {
        let base = Theme::light()
            .with_base_color(BaseColor::Slate)
            .with_accent(Color::hex(0x2563eb))
            .with_radius(8.0);
        Theme {
            background: Color::hex(0xf3f6fb),
            surface: white,
            muted: Color::hex(0xe8eef6),
            border: Color::hex(0xdbe4f0),
            border_strong: Color::hex(0xbfd0e4),
            accent_foreground: white,
            danger_foreground: white,
            ..base
        }
    }
}

fn build_kuku_fonts(lang: Lang) -> FontSet {
    let mut fonts = FontSet::default();
    fonts.cjk_language = Some(lang.cjk_tag().to_owned());
    fonts
}

fn build_window_icon() -> Bitmap {
    let w = 64usize;
    let h = 64usize;
    let rx = 14.0f32;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            let cx = (rx - x as f32 - 0.5)
                .max(0.0)
                .max(x as f32 + 0.5 - (w as f32 - rx));
            let cy = (rx - y as f32 - 0.5)
                .max(0.0)
                .max(y as f32 + 0.5 - (h as f32 - rx));
            if cx * cx + cy * cy > rx * rx {
                continue;
            }
            let in_stem = (19..27).contains(&x) && (15..49).contains(&y);
            let in_top = (15..32).contains(&y)
                && (27 + (32 - y)).saturating_sub(7) <= x
                && x < 27 + (32 - y) + 4
                && x >= 27;
            let in_bot = (32..49).contains(&y)
                && (27 + (y - 32)).saturating_sub(7) <= x
                && x < 27 + (y - 32) + 4
                && x >= 27;
            if in_stem || in_top || in_bot {
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 37;
                rgba[idx + 1] = 99;
                rgba[idx + 2] = 235;
                rgba[idx + 3] = 255;
            }
        }
    }
    Bitmap::from_rgba(w as u32, h as u32, rgba)
        .unwrap_or_else(|| Bitmap::from_rgba(1, 1, vec![37, 99, 235, 255]).expect("1x1 bitmap"))
}

fn main_window_options(dark_mode: bool, lang: Lang) -> Options {
    Options::new("KuKu Remote Lite")
        .app_id("kuku-remote-lite")
        .icon(build_window_icon())
        .fonts(build_kuku_fonts(lang))
        .locale(lang.cpui_locale())
        .size(DEFAULT_WIDTH, DEFAULT_HEIGHT)
        .min_size(MIN_WIDTH, MIN_HEIGHT)
        .centered()
        .themes(build_kuku_theme(false), build_kuku_theme(true))
        .appearance(if dark_mode {
            Appearance::Dark
        } else {
            Appearance::Light
        })
}

#[cfg(target_os = "macos")]
fn build_tray_icon() -> Bitmap {
    const TEMPLATE_PNG: &[u8] = include_bytes!("../../src-tauri/icons/tray-icon-macos-template.png");
    Bitmap::from_png(TEMPLATE_PNG)
        .unwrap_or_else(|_| Bitmap::from_rgba(1, 1, vec![0, 0, 0, 255]).expect("1x1 template"))
}

#[cfg(not(target_os = "macos"))]
fn build_tray_icon() -> Bitmap {
    let w = 24usize;
    let h = 24usize;
    let mut rgba = vec![0u8; w * h * 4];
    for y in 0..h {
        for x in 0..w {
            let idx = (y * w + x) * 4;
            let in_pad = (2..22).contains(&x) && (2..22).contains(&y);
            if !in_pad {
                continue;
            }
            // Blue badge with a simple white stylized K
            let is_k = (x == 7 || x == 8) && (6..=18).contains(&y)
                || ((y <= 12) && ((12 - y) + 9 == x || (12 - y) + 10 == x))
                || ((y >= 12) && ((y - 12) + 9 == x || (y - 12) + 10 == x));
            if is_k {
                rgba[idx] = 255;
                rgba[idx + 1] = 255;
                rgba[idx + 2] = 255;
                rgba[idx + 3] = 255;
            } else {
                rgba[idx] = 37;
                rgba[idx + 1] = 99;
                rgba[idx + 2] = 235;
                rgba[idx + 3] = 255;
            }
        }
    }
    Bitmap::from_rgba(w as u32, h as u32, rgba)
        .unwrap_or_else(|| Bitmap::from_rgba(1, 1, vec![37, 99, 235, 255]).expect("1x1 bitmap"))
}

enum SingleInstanceOutcome {
    Held(SingleInstance),
    Forwarded,
    Unavailable(String),
}

fn acquire_single_instance_with_relaunch_retry(is_relaunch: bool) -> SingleInstanceOutcome {
    if is_relaunch {
        // Give the exiting previous instance (e.g. `request_desktop_permission("admin")` 80ms wait)
        // time to exit and drop its single-instance pipe/socket before we probe.
        std::thread::sleep(std::time::Duration::from_millis(180));
        for attempt in 0..25 {
            match SingleInstance::acquire("com.kukuvm.remote.lite") {
                Ok(Acquired::Held(inst)) => return SingleInstanceOutcome::Held(inst),
                Ok(Acquired::Forwarded) | Err(_) => {
                    if attempt + 1 < 25 {
                        std::thread::sleep(std::time::Duration::from_millis(80));
                    }
                }
            }
        }
    }
    match SingleInstance::acquire("com.kukuvm.remote.lite") {
        Ok(Acquired::Held(inst)) => SingleInstanceOutcome::Held(inst),
        Ok(Acquired::Forwarded) => SingleInstanceOutcome::Forwarded,
        Err(err) => SingleInstanceOutcome::Unavailable(err.to_string()),
    }
}

fn parse_crash_dialog_arg<I>(args: I) -> Option<Option<std::path::PathBuf>>
where
    I: IntoIterator<Item = std::ffi::OsString>,
{
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg == "--crash-dialog" {
            let path = it.next().and_then(|next| {
                let s = next.to_string_lossy();
                (!next.is_empty() && !s.starts_with('-')).then(|| std::path::PathBuf::from(next))
            });
            return Some(path);
        }
        if let Some(s) = arg.to_str()
            && let Some(val) = s.strip_prefix("--crash-dialog=")
        {
            let path = (!val.is_empty()).then(|| std::path::PathBuf::from(val));
            return Some(path);
        }
    }
    None
}

fn parse_portable_cli_args() -> (bool, Option<std::path::PathBuf>) {
    let mut portable = false;
    let mut data_dir = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--portable" {
            portable = true;
        } else if arg == "--data-dir" {
            if let Some(val) = args.next()
                && !val.is_empty()
            {
                data_dir = Some(std::path::PathBuf::from(val));
            }
        } else if let Some(s) = arg.to_str()
            && let Some(val) = s.strip_prefix("--data-dir=")
            && !val.is_empty()
        {
            data_dir = Some(std::path::PathBuf::from(val));
        }
    }
    (portable, data_dir)
}

fn main() -> Result<(), cpui::Error> {
    kuku_proto::register_native_build_version(env!("KUKU_NATIVE_BUILD_VERSION"));
    kuku_proto::register_native_release_key(env!("KUKU_DERIVED_RELEASE_KEY"));
    kuku_remote_backend::ops::mark_lite_edition();
    if let Some(code) = kuku_remote_backend::run_early_headless_cli_if_needed() {
        std::process::exit(code);
    }
    if let Some(crash_report_path) = parse_crash_dialog_arg(std::env::args_os().skip(1)) {
        let (cli_portable, cli_data_dir) = parse_portable_cli_args();
        let _ = kuku_remote::portable::init_portable_runtime(
            cli_data_dir.as_deref(),
            cli_portable,
            cfg!(feature = "portable-default"),
        );
        let data_dir = kuku_remote_backend::resolve_remote_data_dir();
        let disp_ver = kuku_proto::app_display_version();
        kuku_proto::init_diagnostic_logger("kuku-remote-lite", &disp_ver, &data_dir);
        let summary = match kuku_proto::load_pending_crash_report(
            crash_report_path.as_deref(),
            &data_dir,
        ) {
            Some(rep) => format!(
                "suppressed --crash-dialog relaunch in lite shell: id={} kind={} code={:?} summary={}",
                rep.report_id, rep.crash_kind, rep.signal_or_code, rep.error_summary
            ),
            None => format!(
                "suppressed --crash-dialog relaunch in lite shell: path={}",
                crash_report_path
                    .as_deref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "<none>".to_owned())
            ),
        };
        kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "app.crash_dialog", &summary);
        return Ok(());
    }
    configure_linux_desktop_env();
    #[cfg(feature = "readme-demo")]
    if demo::should_run_headless() {
        if let Err(err) = demo::run_headless_demo() {
            eprintln!("ERROR: {err}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let is_relaunch = std::env::args()
        .any(|a| a == "--relaunch-elevated" || a == "--ota-relaunch" || a == "--handoff");
    let (instance, single_instance_warn) =
        match acquire_single_instance_with_relaunch_retry(is_relaunch) {
            SingleInstanceOutcome::Held(inst) => (Some(inst), None),
            SingleInstanceOutcome::Forwarded => return Ok(()),
            SingleInstanceOutcome::Unavailable(err) => {
                eprintln!("WARN: SingleInstance acquire failed: {err}");
                (None, Some(err))
            }
        };

    let (cli_portable, cli_data_dir) = parse_portable_cli_args();
    let portable_resolved = kuku_remote::portable::init_portable_runtime(
        cli_data_dir.as_deref(),
        cli_portable,
        cfg!(feature = "portable-default"),
    );
    if portable_resolved.mode.is_read_only_abort()
        || kuku_remote::portable::portable_fatal_abort_error().is_some()
    {
        let err = kuku_remote::portable::portable_fatal_abort_error()
            .or(portable_resolved.fatal_error)
            .unwrap_or_else(|| {
                "Portable mode aborted: data directory is read-only".to_owned()
            });
        eprintln!("FATAL: {err}");
        if !std::env::args().any(|a| a == "--hidden" || a == "--background") {
            struct PortableFatalApp {
                err: String,
            }
            impl App for PortableFatalApp {
                fn ui(&mut self, ui: &mut Ui<'_>) {
                    let theme = ui.theme();
                    ui.column()
                        .fill()
                        .p(24)
                        .items_center()
                        .justify_center()
                        .children(|ui| {
                            ui.card().w(480).p(20).children(|ui| {
                                ui.column().w_fill().gap(12).children(|ui| {
                                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                                        ui.icon(IconName::Warning)
                                            .size(22)
                                            .text_color(theme.danger);
                                        ui.heading(
                                            "KuKu Remote Portable · 启动中止 / Startup Aborted",
                                        );
                                    });
                                    ui.text(&self.err).text_sm();
                                    ui.row().w_fill().children(|ui| {
                                        ui.spacer();
                                        if ui.button("退出 / Exit").danger().clicked() {
                                            ui.quit();
                                        }
                                    });
                                });
                            });
                        });
                }
            }
            let opts = Options::new("KuKu Remote Portable — Fatal Error")
                .size(540, 260)
                .min_size(420, 220)
                .centered()
                .themes(build_kuku_theme(false), build_kuku_theme(true))
                .appearance(Appearance::Dark);
            let _ = cpui::run(opts, PortableFatalApp { err });
        }
        let data_dir = kuku_remote_backend::resolve_remote_data_dir();
        kuku_proto::mark_clean_process_exit(&data_dir);
        drop(instance);
        std::process::exit(1);
    }
    let data_dir = kuku_remote_backend::resolve_remote_data_dir();
    if matches!(
        kuku_remote_backend::ota_rollback::run_stage0_ota_boot_gate(&data_dir),
        kuku_remote_backend::ota_rollback::Stage0BootAction::ExitAfterRollback
    ) {
        kuku_proto::mark_clean_process_exit(&data_dir);
        drop(instance);
        return Ok(());
    }
    let disp_ver = kuku_proto::app_display_version();
    kuku_proto::init_diagnostic_logger("kuku-remote-lite", &disp_ver, &data_dir);
    #[cfg(target_os = "windows")]
    kuku_remote_backend::desktop_host::platform::init_user_data_dir_and_recover_display_overrides(
        &data_dir,
    );
    if let Some(ref err) = single_instance_warn {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "app.single_instance",
            &format!("SingleInstance unavailable, continuing without single-instance lock: {err}"),
        );
    }
    let crash_dir = kuku_proto::init_in_process_crash_hooks("kuku-remote-lite", &disp_ver, &data_dir);
    kuku_proto::spawn_detached_crash_watchdog(&crash_dir);

    kuku_remote_backend::desktop_host::init_process_dpi_awareness();
    kuku_remote_backend::desktop_host::startup_recover_host_cursor_cloak();
    #[cfg(target_os = "linux")]
    kuku_remote_backend::linux_service::install_linux_gui_privacy_signal_handlers();
    #[cfg(target_os = "linux")]
    let took_over_linux_prelogin = if !kuku_remote::portable::is_portable_mode() {
        kuku_remote_backend::linux_service::notify_prelogin_service_user_gui_ready(&data_dir)
    } else {
        false
    };

    let explicit_hidden_boot = std::env::args().any(|a| a == "--hidden" || a == "--background");
    let autostart_boot = std::env::args().any(|a| a == "--autostart");
    let lan_ips = kuku_remote::discovery::detect_local_lan_ips(kuku_proto::DEFAULT_KRP_PORT);
    let tun_active = kuku_remote::discovery::is_any_tun_adapter_active();
    let phys_egress = kuku_remote::discovery::find_primary_physical_egress_v4_if_tun_active();
    let phys_egress_v6 = kuku_remote::discovery::find_primary_physical_egress_v6_if_tun_active();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.env",
        &format!(
            "shell=lite lan_ips={:?} tun_active={} phys_egress={:?} phys_egress_v6={:?}",
            lan_ips, tun_active, phys_egress, phys_egress_v6
        ),
    );
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "lite.boot",
        &format!(
            "explicit_hidden={} autostart={} relaunch={} data_dir={}",
            explicit_hidden_boot,
            autostart_boot,
            is_relaunch,
            data_dir.display()
        ),
    );

    let rt_workers = std::thread::available_parallelism()
        .map(|n| n.get().clamp(2, 4))
        .unwrap_or(2);
    let rt = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(rt_workers)
            .enable_all()
            .build()
            .unwrap_or_else(|e| panic!("failed to start Tokio runtime: {e}")),
    );
    kuku_remote_backend::register_runtime_handle(rt.handle().clone());
    let _rt_guard = rt.enter();
    {
        let health_dir = data_dir.clone();
        rt.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(4)).await;
            kuku_remote_backend::ota_rollback::confirm_app_boot_healthy(&health_dir);
        });
    }

    let (tx, rx) = mpsc::unbounded_channel::<LiteMsg>();
    let ui_port = Arc::new(LiteUiPort::new(tx.clone(), !explicit_hidden_boot));

    #[cfg(target_os = "windows")]
    let took_over_prelogin = if !kuku_remote::portable::is_portable_mode() {
        kuku_remote_backend::win_service::notify_prelogin_agent_yield_on_windows()
    } else {
        false
    };
    let clean_exit_data_dir = data_dir.clone();
    let backend = Arc::new(RemoteAppState::with_data_dir(data_dir));
    #[cfg(target_os = "windows")]
    if took_over_prelogin {
        backend
            .startup_handoff_armed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    #[cfg(target_os = "linux")]
    if took_over_linux_prelogin {
        backend
            .startup_handoff_armed
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    ui_port.bind_state(Arc::clone(&backend));
    let dyn_ui: Arc<dyn kuku_remote_backend::ui_port::UiPort> = ui_port.clone();
    backend.set_ui_port(Arc::clone(&dyn_ui));
    backend.agent_backend.attach_ui_port(dyn_ui);

    kuku_remote_backend::desktop_host::log_macos_tcc_boot_diagnostics();
    if kuku_remote::portable::portable_allow_host_mode() {
        ops::try_auto_restore_agent_hosting(&backend);
    }
    ops::apply_effective_cloud_base_url(&backend);
    ops::sync_cloud_mesh_registration_inner(&backend);

    #[cfg(feature = "cloud")]
    let lan_only_boot = backend.is_lan_only_mode();
    let has_cloud_token = backend.account.read().ok().is_some_and(|a| {
        a.access_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
    });
    let self_hosted_active = ops::resolve_preferred_self_hosted_relay(&backend, None).is_some();
    let skip_official_network_profile_boot = !has_cloud_token && self_hosted_active;
    #[cfg(feature = "cloud")]
    if !lan_only_boot && !skip_official_network_profile_boot {
        let boot_cloud_url = backend
            .account
            .read()
            .ok()
            .and_then(|a| a.cloud_url.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
        rt.spawn(async move {
            let _ = kuku_remote::refresh_network_profile_from_cloud(&boot_cloud_url).await;
        });
    }
    #[cfg(not(feature = "cloud"))]
    let _ = skip_official_network_profile_boot;

    let lite_state = LiteAppState::new(Arc::clone(&rt), Arc::clone(&backend), ui_port, tx);
    #[cfg(feature = "cloud")]
    if !backend.is_lan_only_mode()
        && !lite_state.account.signed_in
        && lite_state.account.refresh_token.is_some()
    {
        let b = Arc::clone(&backend);
        lite_state.spawn_backend(async move {
            match ops::refresh_cloud_session(&b).await {
                Ok(acc) => LiteMsg::AccountUpdated(Ok(acc)),
                Err(err) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "lite.auth",
                        &format!("startup refresh_cloud_session failed: {err}"),
                    );
                    LiteMsg::RefreshAll
                }
            }
        });
    }
    let hidden_boot =
        explicit_hidden_boot || (autostart_boot && lite_state.silent_autostart_toggle);
    lite_state
        .ui_port
        .set_window_visibility(!hidden_boot, !hidden_boot);
    let options = main_window_options(lite_state.dark_mode, lite_state.lang);
    let app = KuKuLiteApp::new(lite_state, rx, instance, hidden_boot);
    let run_res = if hidden_boot {
        cpui::run_in_background(options, app)
    } else {
        cpui::run(options, app)
    };
    kuku_remote_backend::desktop_host::shutdown_for_process_exit();
    kuku_remote_backend::desktop_host::restore_all_display_resolutions();
    if run_res.is_ok() {
        kuku_proto::mark_clean_process_exit(&clean_exit_data_dir);
    } else if let Err(ref err) = run_res {
        let msg = format!("cpui event loop failed (hidden_boot={hidden_boot}): {err}");
        kuku_proto::record_diag(kuku_proto::DiagLevel::Error, "app.boot", &msg);
        eprintln!("ERROR: {msg}");
    }
    run_res
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LiteCloseAction {
    HideToTray,
    MinimizeToTaskbar,
    Quit,
}

fn decide_lite_close_action(
    allow_quit: bool,
    lite_hide_to_tray: bool,
    backend_close_to_tray: bool,
    tray_ready: bool,
) -> LiteCloseAction {
    if !allow_quit && (lite_hide_to_tray || backend_close_to_tray) {
        if tray_ready {
            LiteCloseAction::HideToTray
        } else {
            LiteCloseAction::MinimizeToTaskbar
        }
    } else {
        LiteCloseAction::Quit
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_BOOT_HOST_RESTORE_ATTEMPTS, RevealNavAction, compute_main_scroll_boost,
        decide_reveal_nav_action, infer_xmodifiers_value, is_wayland_compositor_session_from_env,
        parse_crash_dialog_arg, parse_uid_from_proc_status, parse_x11_display_number,
        should_attempt_boot_host_restore, should_quit_when_windowless,
    };
    use kuku_remote_backend::ops;

    #[test]
    fn is_wayland_compositor_session_from_env_checks_wayland_and_xwayland_vars() {
        assert!(is_wayland_compositor_session_from_env(
            Some("wayland-0"),
            None,
            None,
            None,
            None,
        ));
        assert!(is_wayland_compositor_session_from_env(
            None,
            Some("4"),
            None,
            None,
            None,
        ));
        // Kylin ukui-kwin XWayland mode: WAYLAND_DISPLAY moved to KUKU_ORIG_WAYLAND_DISPLAY
        assert!(is_wayland_compositor_session_from_env(
            None,
            None,
            Some("wayland-0"),
            None,
            Some("x11"),
        ));
        assert!(is_wayland_compositor_session_from_env(
            None,
            None,
            None,
            Some("5"),
            None,
        ));
        assert!(is_wayland_compositor_session_from_env(
            None,
            None,
            None,
            None,
            Some("Wayland"),
        ));
        assert!(!is_wayland_compositor_session_from_env(
            Some("  "),
            None,
            Some(""),
            None,
            Some("x11"),
        ));
        assert!(!is_wayland_compositor_session_from_env(
            None, None, None, None, None,
        ));
    }

    #[test]
    fn fb_d7980769_close_action_minimizes_when_tray_unavailable_instead_of_killing_host() {
        use super::{LiteCloseAction, decide_lite_close_action};
        assert_eq!(
            decide_lite_close_action(false, true, true, true),
            LiteCloseAction::HideToTray
        );
        assert_eq!(
            decide_lite_close_action(false, true, false, false),
            LiteCloseAction::MinimizeToTaskbar
        );
        assert_eq!(
            decide_lite_close_action(false, false, true, false),
            LiteCloseAction::MinimizeToTaskbar
        );
        assert_eq!(
            decide_lite_close_action(false, false, false, false),
            LiteCloseAction::Quit
        );
        assert_eq!(
            decide_lite_close_action(true, true, true, false),
            LiteCloseAction::Quit
        );
    }

    #[test]
    fn should_quit_when_windowless_respects_hidden_boot_and_reopen() {
        // Hidden boot tick 1 with no windows must NOT exit even if lite_hide_to_tray is false
        assert!(!should_quit_when_windowless(false, false, false, true));
        // Pending reopen while window is transiently absent must NOT exit
        assert!(!should_quit_when_windowless(false, true, true, true));
        // User explicitly closed the last window to quit -> quit when windowless
        assert!(should_quit_when_windowless(false, true, false, true));
        // Still has an open window -> do not quit via windowless check
        assert!(!should_quit_when_windowless(false, true, false, false));
        // Explicit quit always wins
        assert!(should_quit_when_windowless(true, false, false, true));
        assert!(should_quit_when_windowless(true, false, false, false));
    }

    #[test]
    fn connecting_target_key_isolates_per_row_spinner_state() {
        let mut busy_flags = std::collections::HashMap::<&'static str, bool>::new();
        let is_connecting_target = |flags: &std::collections::HashMap<&'static str, bool>,
                                    key_opt: &Option<String>,
                                    target: &str| {
            flags.get("remote_connect").copied().unwrap_or(false)
                && key_opt.as_deref() == Some(target)
        };
        busy_flags.insert("remote_connect", true);
        let mut connecting_key = Some("bm:host-1:192.168.1.10:17582".to_owned());

        assert!(is_connecting_target(
            &busy_flags,
            &connecting_key,
            "bm:host-1:192.168.1.10:17582"
        ));
        assert!(!is_connecting_target(
            &busy_flags,
            &connecting_key,
            "bm:host-2:192.168.1.20:17582"
        ));
        assert!(!is_connecting_target(&busy_flags, &connecting_key, "quick:direct"));
        assert!(!is_connecting_target(&busy_flags, &connecting_key, "mesh:host-1"));

        busy_flags.insert("remote_connect", false);
        connecting_key = None;
        assert!(!is_connecting_target(
            &busy_flags,
            &connecting_key,
            "bm:host-1:192.168.1.10:17582"
        ));
    }

    #[test]
    fn parse_x11_display_number_handles_standard_and_screen_forms() {
        assert_eq!(parse_x11_display_number(":0"), Some(0));
        assert_eq!(parse_x11_display_number(":1.0"), Some(1));
        assert_eq!(parse_x11_display_number("unix:0"), Some(0));
        assert_eq!(parse_x11_display_number(" unix:12.3 "), Some(12));
        assert_eq!(parse_x11_display_number(""), None);
        assert_eq!(parse_x11_display_number(":"), None);
        assert_eq!(parse_x11_display_number(":1."), None);
        assert_eq!(parse_x11_display_number(":abc"), None);
        assert_eq!(parse_x11_display_number("localhost:10.0"), None);
    }

    #[test]
    fn infer_xmodifiers_value_handles_fcitx_sogou_and_ibus() {
        assert_eq!(
            infer_xmodifiers_value(None, Some("fcitx"), None, false),
            Some("@im=fcitx")
        );
        assert_eq!(
            infer_xmodifiers_value(Some("@im=none"), Some("sogoupinyin"), None, false),
            Some("@im=fcitx")
        );
        assert_eq!(
            infer_xmodifiers_value(Some("@im=local"), None, Some("fcitx5"), false),
            Some("@im=fcitx")
        );
        assert_eq!(
            infer_xmodifiers_value(Some(""), None, Some("ibus"), false),
            Some("@im=ibus")
        );
        assert_eq!(
            infer_xmodifiers_value(None, None, None, true),
            Some("@im=fcitx")
        );
        assert_eq!(
            infer_xmodifiers_value(Some("@im=ibus"), Some("fcitx"), None, true),
            None
        );
        assert_eq!(infer_xmodifiers_value(None, None, None, false), None);
    }

    #[test]
    fn compute_main_scroll_boost_boosts_wheel_and_skips_gestures() {
        let mut wheel_inp = cpui::Input::default();
        wheel_inp.scroll = 40.0;
        wheel_inp.scroll_notches = true;
        assert_eq!(
            compute_main_scroll_boost(140.0, 100.0, &wheel_inp, 500.0),
            Some(176.0)
        );
        // Clamped at max_offset
        assert_eq!(
            compute_main_scroll_boost(140.0, 100.0, &wheel_inp, 160.0),
            Some(160.0)
        );

        let mut touch_inp = cpui::Input::default();
        touch_inp.scroll = 40.0;
        touch_inp.touch_scroll = true;
        assert_eq!(
            compute_main_scroll_boost(140.0, 100.0, &touch_inp, 500.0),
            None
        );

        let mut cmd_inp = cpui::Input::default();
        cmd_inp.scroll = 40.0;
        cmd_inp.command = true;
        assert_eq!(
            compute_main_scroll_boost(140.0, 100.0, &cmd_inp, 500.0),
            None
        );

        // No delta movement (e.g. already at boundary) -> no boost
        assert_eq!(
            compute_main_scroll_boost(100.0, 100.0, &wheel_inp, 500.0),
            None
        );
    }

    #[test]
    fn diagnostic_logger_records_and_snapshots_non_empty_logs() {
        let tmp_dir = std::env::temp_dir().join(format!(
            "kuku-lite-diag-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp_dir);
        std::fs::create_dir_all(&tmp_dir).expect("create temp dir");

        kuku_proto::init_diagnostic_logger("kuku-remote-lite", "0.1.9.001", &tmp_dir);
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "lite.test",
            "lite diagnostic logger test probe",
        );

        let snap = ops::get_diagnostic_log_snapshot(Some(120), Some(false));
        assert!(snap.total_lines > 0, "expected diagnostic lines > 0");
        assert!(
            snap.log_file_path.ends_with("kuku-diag.log"),
            "unexpected log_file_path: {}",
            snap.log_file_path
        );
        assert!(
            snap.log_text.contains("lite diagnostic logger test probe"),
            "missing recorded test message in log_text: {}",
            snap.log_text
        );

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn parse_crash_dialog_arg_handles_path_equals_and_bare_flag() {
        let as_os = |v: &[&str]| v.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        assert_eq!(parse_crash_dialog_arg(as_os(&["--hidden"])), None);
        assert_eq!(parse_crash_dialog_arg(as_os(&["--crash-dialog"])), Some(None));
        assert_eq!(
            parse_crash_dialog_arg(as_os(&["--crash-dialog", "--hidden"])),
            Some(None)
        );
        assert_eq!(
            parse_crash_dialog_arg(as_os(&["--crash-dialog", "/tmp/pending_123.json"])),
            Some(Some(std::path::PathBuf::from("/tmp/pending_123.json")))
        );
        assert_eq!(
            parse_crash_dialog_arg(as_os(&["--crash-dialog=/tmp/pending_456.json"])),
            Some(Some(std::path::PathBuf::from("/tmp/pending_456.json")))
        );
    }

    #[test]
    fn reveal_nav_action_preserves_remote_viewer_on_tray_click() {
        // Tray / taskbar click (prefer_main_hub = true) with active remote viewer shows main UI / Hub without disconnecting.
        assert_eq!(
            decide_reveal_nav_action(true, false, true, false),
            RevealNavAction::ShowRemoteHub
        );
        assert_eq!(
            decide_reveal_nav_action(true, false, true, true),
            RevealNavAction::ShowRemoteHub
        );
        // Explicit "resume_remote" menu item (prefer_main_hub = false) focuses active remote viewer.
        assert_eq!(
            decide_reveal_nav_action(false, false, true, false),
            RevealNavAction::FocusActiveRemote
        );
        // Explicit focus request while already on Remote Hub leaves Hub alone.
        assert_eq!(
            decide_reveal_nav_action(false, false, true, true),
            RevealNavAction::KeepCurrent
        );
        // Pending approval always jumps to Host tab regardless of prefer_main_hub.
        assert_eq!(
            decide_reveal_nav_action(false, true, true, false),
            RevealNavAction::ShowHostApproval
        );
        assert_eq!(
            decide_reveal_nav_action(true, true, false, false),
            RevealNavAction::ShowHostApproval
        );
        // No active remote session keeps current view.
        assert_eq!(
            decide_reveal_nav_action(false, false, false, false),
            RevealNavAction::KeepCurrent
        );
        assert_eq!(
            decide_reveal_nav_action(true, false, false, false),
            RevealNavAction::KeepCurrent
        );
    }

    #[test]
    fn parse_uid_from_proc_status_extracts_real_uid() {
        let sample = "Name:\tkuku-remote-lite\nState:\tS (sleeping)\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\n";
        assert_eq!(parse_uid_from_proc_status(sample), Some(1000));
        assert_eq!(parse_uid_from_proc_status("Name:\ttest\n"), None);
    }

    #[test]
    fn boot_host_restore_retry_guard_state_machine() {
        assert!(should_attempt_boot_host_restore(true, true, true, false, 0, false));
        assert!(should_attempt_boot_host_restore(
            true,
            true,
            true,
            false,
            MAX_BOOT_HOST_RESTORE_ATTEMPTS - 1,
            false
        ));
        // Stop when attempt cap is reached
        assert!(!should_attempt_boot_host_restore(
            true,
            true,
            true,
            false,
            MAX_BOOT_HOST_RESTORE_ATTEMPTS,
            false
        ));
        // Do not overlap in-flight restore attempts
        assert!(!should_attempt_boot_host_restore(true, true, true, true, 1, false));
        // Stop immediately on explicit user pause
        assert!(!should_attempt_boot_host_restore(true, true, true, false, 1, true));
        // Stop once listener is already healthy (!is_shield_paused && krp_port > 0)
        assert!(!should_attempt_boot_host_restore(true, true, false, false, 1, false));
        // Stop when host mode is disallowed or auto-restore is disabled
        assert!(!should_attempt_boot_host_restore(false, true, true, false, 0, false));
        assert!(!should_attempt_boot_host_restore(true, false, true, false, 0, false));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_lite_tray_icon_is_valid_monochrome_template_bitmap() {
        let bmp = super::build_tray_icon();
        assert_eq!(bmp.size(), (64, 64));
        let rgba = bmp.rgba();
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
                        "cpui macOS template image requires RGB==[0,0,0] at ({x}, {y}): ({r}, {g}, {b}, {a})"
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
}
