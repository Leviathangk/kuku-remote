//! Controlled Host (`本机被控`) & Security Management view for `kuku-remote-lite`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use cpui::{IconName, Ui};
use kuku_remote_backend::ops;

use crate::state::{short_id, LiteAppState, LiteMsg};
#[cfg(feature = "cloud")]
use crate::state::localize_lite_error;

static PENDING_RESUME_HOSTING_AFTER_PERM: AtomicBool = AtomicBool::new(false);

pub(crate) fn mark_pending_resume_hosting_after_perm() {
    PENDING_RESUME_HOSTING_AFTER_PERM.store(true, Ordering::Release);
}

pub(crate) fn take_pending_resume_hosting_after_perm() -> bool {
    PENDING_RESUME_HOSTING_AFTER_PERM.swap(false, Ordering::AcqRel)
}

pub fn render_host_tab(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let st = state.host_status.clone();
    let backend = Arc::clone(&state.backend);
    let theme = ui.theme();
    let allow_host_mode = kuku_remote::portable::portable_allow_host_mode();

    ui.column().w_fill().gap(14).children(|ui| {
        if !allow_host_mode {
            ui.card().w_fill().children(|ui| {
                ui.column().w_fill().gap(6).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.icon(IconName::ShieldCheck)
                            .size(18)
                            .text_color(theme.accent);
                        ui.heading(lang.pick(
                            "便携模式 · 仅主控端策略（已禁用本机被控）",
                            "Portable Controller-Only Policy (Host Mode Disabled)",
                        ));
                        ui.spacer();
                        ui.badge(lang.pick("仅主控", "Controller Only")).warning();
                    });
                    ui.text(lang.pick(
                        "当前处于绿色便携安全策略（kuku-portable.toml: portable_allow_host_mode = false），本机不会监听入站被控连接或暴露宿主机桌面，仅用于安全主控远程设备。",
                        "Portable security policy (portable_allow_host_mode = false) disables inbound hosting so this USB instance operates strictly as a controller.",
                    ))
                    .text_sm()
                    .muted();
                });
            });
        }
        // OS Permission & Elevation Alert Banner (macOS TCC / Windows UIPI / Linux Portal Isolation)
        if let Some(ref perm) = state.permissions {
            let needs_screen = !perm.screen_capture_granted;
            let needs_input = !perm.input_control_granted;
            let needs_admin =
                cfg!(target_os = "windows") && !perm.is_elevated && !perm.service_bridge_ready;
            let is_linux_wayland =
                perm.platform == "linux" && perm.session_type.as_deref() == Some("wayland");
            let wayland_missing_restore_token = is_linux_wayland
                && perm.portal_session_active == Some(true)
                && perm.wayland_restore_token_saved == Some(false);
            let linux_prelogin_snap = state.linux_prelogin.clone();
            if needs_screen || needs_input || needs_admin || wayland_missing_restore_token {
                ui.card().w_fill().children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.icon(IconName::Warning).size(18).text_color(theme.warning);
                            if !needs_screen && !needs_input && !needs_admin && wayland_missing_restore_token {
                                ui.heading(lang.pick(
                                    "Wayland 未签发持久化 RestoreToken（建议安装 Root 守护服务）",
                                    "Wayland RestoreToken Not Persisted (Root Service Recommended)",
                                ));
                            } else {
                                ui.heading(lang.pick(
                                    "系统权限或提权未就绪（可能无法点击/操作本机）",
                                    "OS Permissions or Elevation Required",
                                ));
                            }
                        });
                        let can_show_install_root_btn = perm.platform == "linux"
                            && linux_prelogin_snap.as_ref().is_some_and(|ls| {
                                ls.supported
                                    && (!ls.service_installed || !ls.service_running)
                                    && !ls.is_appimage
                            });
                        if wayland_missing_restore_token && !needs_screen && !needs_input {
                            ui.text(if can_show_install_root_btn {
                                lang.pick(
                                    "当前 Wayland 桌面未签发持久化 RestoreToken，重启后将无法自动静默恢复被控。点击下方安装隔离的 Root DRM/KMS 守护服务，即可支持重启自动恢复与锁屏/登录界面被控（UI 保持普通用户权限，仅通过 SO_PEERCRED 本地 IPC 通信）。",
                                    "This Wayland desktop did not issue a persistent RestoreToken, so hosting cannot silently restore after restart. Install the isolated Root DRM/KMS daemon to enable automatic restart recovery and lockscreen/login-screen hosting (UI stays unprivileged via SO_PEERCRED IPC).",
                                )
                            } else {
                                lang.pick(
                                    "当前 Wayland 桌面未签发持久化 RestoreToken，重启后将无法自动静默恢复被控。如需重启自动恢复或锁屏被控，请在支持 systemd 的系统中使用 .deb 安装包部署隔离的 Root DRM/KMS 守护服务。",
                                    "This Wayland desktop did not issue a persistent RestoreToken, so hosting cannot silently restore after restart. Use a .deb installation on a systemd host to deploy the isolated Root DRM/KMS daemon for unattended restart and lockscreen hosting.",
                                )
                            })
                            .text_sm()
                            .muted();
                        }
                        if needs_screen || needs_input {
                            if perm.platform == "linux" {
                                ui.row().gap(6).flex_wrap().children(|ui| {
                                    if let Some(ref stype) = perm.session_type {
                                        ui.badge(format!("Session: {stype}"));
                                    }
                                    if let Some(ref cap) = perm.capture_backend {
                                        let badge = ui.badge(format!("Capture: {cap}"));
                                        if cap != "none" {
                                            badge.success();
                                        }
                                    }
                                    if let Some(ref inp) = perm.input_backend {
                                        let badge = ui.badge(format!("Input: {inp}"));
                                        if inp != "none" {
                                            badge.success();
                                        }
                                    }
                                });
                                ui.text(perm.permission_hint.as_deref().unwrap_or_else(|| {
                                    if is_linux_wayland {
                                        lang.pick(
                                            "当前为 Linux Wayland 安全隔离会话：① 默认优先使用 xdg-desktop-portal（PipeWire + RemoteDesktop + ConnectToEIS，保存 RestoreToken 免二次弹窗，无需 root 与 input 组）；② 如需无人值守/锁屏/开机前控制，可安装权限隔离的 systemd Root DRM/KMS 守护服务（仅通过 SO_PEERCRED 本地 IPC 通信，UI 保持普通用户权限）。",
                                            "Linux Wayland privilege-isolated modes: (1) default xdg-desktop-portal (PipeWire + RemoteDesktop + ConnectToEIS with RestoreToken, no root or input group needed); (2) optional isolated systemd Root DRM/KMS daemon (SO_PEERCRED local IPC, UI stays unprivileged) for lockscreen / unattended control.",
                                        )
                                    } else {
                                        lang.pick(
                                            "当前为 Linux 会话：请检查 X11/Wayland 录屏与输入权限，或安装隔离的 systemd Root DRM/KMS 登录前守护服务（无需将用户加入 input 组）。",
                                            "Linux session: check X11/Wayland capture & input access, or install the optional isolated systemd Root DRM/KMS pre-login service (no input group needed).",
                                        )
                                    }
                                }))
                                .text_sm()
                                .muted();
                            } else if perm.platform == "macos" {
                                ui.text(lang.pick(
                                    "KuKu Remote Lite (com.kukuvm.remote.lite) 需单独授权系统录屏与辅助功能/输入控制权限，否则远控连接后无法看到画面或无法点击/键盘操作。",
                                    "KuKu Remote Lite requires separate Screen Recording and Accessibility/Input Control permissions; otherwise remote clicks and keyboard input will be blocked.",
                                ))
                                .text_sm()
                                .muted();
                                if perm.macos_app_translocated || perm.macos_outside_applications {
                                    let reason_zh = if perm.macos_app_translocated {
                                        "检测到应用正从 macOS 随机隔离路径 (App Translocation) 运行"
                                    } else {
                                        "检测到应用不在 /Applications 目录中"
                                    };
                                    let reason_en = if perm.macos_app_translocated {
                                        "App is running from a macOS App Translocation path"
                                    } else {
                                        "App is running outside /Applications"
                                    };
                                    let path_suffix = perm
                                        .macos_bundle_path
                                        .as_deref()
                                        .filter(|s| !s.is_empty())
                                        .map(|p| format!(" ({p})"))
                                        .unwrap_or_default();
                                    ui.text(format!(
                                        "{}{path_suffix} — {}",
                                        lang.pick(reason_zh, reason_en),
                                        lang.pick(
                                            "请先将 KuKu Remote Lite 移入「应用程序 (/Applications)」并从该位置重新打开，再重新授权。",
                                            "Move KuKu Remote Lite into /Applications and relaunch from there before granting permissions.",
                                        )
                                    ))
                                    .text_sm()
                                    .text_color(theme.warning);
                                }
                                ui.text(lang.pick(
                                    "若升级后开关仍显示已勾选但实际无效，请点击「重置旧授权并重新申请」，并在系统设置中重新打开录屏与辅助功能开关后重启应用。",
                                    "If permissions appear enabled after an update but still fail, click 'Reset TCC & Re-request', re-enable Screen Recording and Accessibility in System Settings, and relaunch.",
                                ))
                                .text_sm()
                                .muted();
                            } else {
                                ui.text(lang.pick(
                                    "KuKu Remote Lite (com.kukuvm.remote.lite) 需单独授权系统录屏与辅助功能/输入控制权限，否则远控连接后无法看到画面或无法点击/键盘操作。",
                                    "KuKu Remote Lite requires separate Screen Recording and Accessibility/Input Control permissions; otherwise remote clicks and keyboard input will be blocked.",
                                ))
                                .text_sm()
                                .muted();
                            }
                        }
                        if needs_admin {
                            ui.text(lang.pick(
                                "当前以受限普通用户权限运行（未提权），UAC 弹窗、任务管理器/高权限窗口可能无法操作，且无法在 Windows 登录/锁屏界面被控。建议立即以管理员身份重启提权。",
                                "Running with limited user privileges (not elevated): UAC prompts and elevated windows may be inoperable, and the Windows login/lock screen cannot be controlled. Restarting as Administrator is strongly recommended.",
                            ))
                            .text_sm()
                            .muted();
                        }
                        ui.row().gap(8).flex_wrap().children(|ui| {
                            if is_linux_wayland {
                                if (needs_screen || needs_input)
                                    && ui
                                        .button(lang.pick(
                                            "授权 Wayland 屏幕与输入 (Portal)",
                                            "Grant Wayland Screen & Input (Portal)",
                                        ))
                                        .primary()
                                        .small()
                                        .clicked()
                                {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        let res = ops::request_desktop_permission(
                                            "all".to_owned(),
                                            &b,
                                        )
                                        .await;
                                        crate::ui_service::mark_pending_perm_feedback(
                                            crate::ui_service::PermRequestKind::All,
                                        );
                                        LiteMsg::DesktopPermissions(res)
                                    });
                                }
                            } else {
                                if needs_screen
                                    && ui
                                        .button(lang.pick("请求录屏权限", "Grant Screen"))
                                        .primary()
                                        .small()
                                        .clicked()
                                {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        LiteMsg::DesktopPermissions(
                                            ops::request_desktop_permission("screen".to_owned(), &b)
                                                .await,
                                        )
                                    });
                                }
                                if needs_input
                                    && ui
                                        .button(lang.pick("请求辅助输入权限", "Grant Input"))
                                        .primary()
                                        .small()
                                        .clicked()
                                {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        LiteMsg::DesktopPermissions(
                                            ops::request_desktop_permission(
                                                "accessibility".to_owned(),
                                                &b,
                                            )
                                            .await,
                                        )
                                    });
                                }
                                if perm.platform == "macos"
                                    && (needs_screen || needs_input)
                                    && ui
                                        .button(lang.pick(
                                            "重置旧授权并重新申请",
                                            "Reset TCC & Re-request",
                                        ))
                                        .outline()
                                        .small()
                                        .clicked()
                                {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        LiteMsg::DesktopPermissions(
                                            ops::request_desktop_permission(
                                                "macos_tcc_reset".to_owned(),
                                                &b,
                                            )
                                            .await,
                                        )
                                    });
                                }
                            }
                            if perm.platform == "linux"
                                && (needs_screen || needs_input || wayland_missing_restore_token)
                                && let Some(ref ls) = linux_prelogin_snap
                                && ls.supported
                                && (!ls.service_installed || !ls.service_running)
                                && !ls.is_appimage
                                && ui
                                    .button(lang.pick(
                                        "安装隔离 Root 守护服务",
                                        "Install Isolated Root Service",
                                    ))
                                    .outline()
                                    .small()
                                    .clicked()
                            {
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::LinuxPrelogin(
                                        ops::install_linux_prelogin_service(&b).await,
                                    )
                                });
                            }
                            if needs_admin
                                && ui
                                    .button(lang.pick("以管理员权限重启", "Restart as Admin"))
                                    .primary()
                                    .small()
                                    .clicked()
                            {
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::DesktopPermissions(
                                        ops::request_desktop_permission("admin".to_owned(), &b)
                                            .await,
                                    )
                                });
                            }
                            if perm.platform == "linux"
                                && (is_linux_wayland || perm.wayland_restore_token_saved == Some(true))
                            {
                                if ui
                                    .button(lang.pick("重置 Wayland 屏幕授权", "Reset Wayland Auth"))
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        LiteMsg::DesktopPermissions(
                                            ops::reset_linux_wayland_portal_token(&b).await,
                                        )
                                    });
                                }
                                if !(is_linux_wayland && (needs_screen || needs_input))
                                    && ui
                                        .button(lang.pick(
                                            "重新弹窗授权 Wayland Portal",
                                            "Re-authorize Wayland Portal",
                                        ))
                                        .outline()
                                        .small()
                                        .clicked()
                                {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        let res = ops::request_desktop_permission(
                                            "all".to_owned(),
                                            &b,
                                        )
                                        .await;
                                        crate::ui_service::mark_pending_perm_feedback(
                                            crate::ui_service::PermRequestKind::All,
                                        );
                                        LiteMsg::DesktopPermissions(res)
                                    });
                                }
                            }
                            if ui
                                .button(lang.pick("刷新权限状态", "Refresh Status"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                state.spawn_backend(async move {
                                    LiteMsg::DesktopPermissions(ops::get_desktop_permissions().await)
                                });
                            }
                        });
                    });
                });
            }
        }

        // Pending manual incoming control approval alert
        if let Some(pending) = st.pending_approval.clone() {
            ui.card().w_fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.badge(lang.pick("等待接收确认", "Incoming Control Request"))
                            .warning();
                        ui.heading(format!(
                            "{} ({})",
                            pending.client_name, pending.client_platform
                        ));
                    });
                    ui.text(format!(
                        "{}: {}",
                        lang.pick("来源地址", "Peer Address"),
                        pending.peer_addr
                    ))
                    .text_sm()
                    .muted();
                    ui.row().gap(8).children(|ui| {
                        if ui
                            .button(lang.pick("允许控制", "Approve"))
                            .icon(IconName::Check)
                            .primary()
                            .clicked()
                        {
                            let req_id = pending.request_id.clone();
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostStatus(
                                    ops::resolve_incoming_control_approval(req_id, true, &b).await,
                                )
                            });
                        }
                        if ui
                            .button(lang.pick("拒绝", "Reject"))
                            .icon(IconName::Close)
                            .danger()
                            .clicked()
                        {
                            let req_id = pending.request_id.clone();
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostStatus(
                                    ops::resolve_incoming_control_approval(req_id, false, &b).await,
                                )
                            });
                        }
                    });
                });
            });
        }

        // Card 1: Hero Host Credentials (Host ID + 6-Digit Dynamic Code)
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(12).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::ShieldCheck)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick("本机被控状态与识别码", "Host Identity & Status"));
                    ui.spacer();
                    if !allow_host_mode {
                        ui.badge(lang.pick("便携策略禁用被控", "Portable: Host Disabled"))
                            .warning();
                    } else if !st.supported {
                        ui.badge(lang.pick("不支持被控", "Unsupported")).warning();
                    } else if st.listening && !st.shield_paused {
                        if st.lan_only_mode {
                            ui.badge(lang.pick("仅局域网模式", "LAN-Only Mode"));
                        } else if state.account.signed_in && state.account.cloud_online {
                            ui.badge(lang.pick("被控在线 · 云端就绪", "Hosting · Cloud Online"))
                                .success();
                        } else if state.account.signed_in {
                            ui.badge(lang.pick(
                                "仅局域网就绪（云信令离线）",
                                "LAN Ready (Cloud Offline)",
                            ))
                            .warning();
                        } else {
                            ui.badge(lang.pick(
                                "仅局域网就绪（未登录）",
                                "LAN Ready (Signed Out)",
                            ));
                        }
                    } else {
                        ui.badge(lang.pick("已暂停被控", "Hosting Paused")).warning();
                    }
                });
                #[cfg(feature = "cloud")]
                if allow_host_mode
                    && st.supported
                    && st.listening
                    && !st.shield_paused
                    && !st.lan_only_mode
                    && state.account.signed_in
                    && !state.account.cloud_online
                {
                    ui.row()
                        .w_fill()
                        .px(10)
                        .py(6)
                        .gap(8)
                        .items_center()
                        .bg_muted()
                        .rounded_md()
                        .children(|ui| {
                            ui.icon(IconName::Warning)
                                .size(14)
                                .text_color(theme.warning);
                            let detail = state
                                .account
                                .cloud_error
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(|s| localize_lite_error(lang, s))
                                .unwrap_or_else(|| {
                                    lang.pick(
                                        "云端信令离线，跨网设备暂无法通过识别码连接本机。",
                                        "Cloud signaling is offline; remote devices cannot reach this host by Peer ID.",
                                    )
                                    .to_owned()
                                });
                            ui.column().w_fill().min_w(0).children(|ui| {
                                ui.text(detail).text_sm().muted().truncate();
                            });
                            if ui
                                .button(lang.pick("重连云端", "Reconnect Cloud"))
                                .icon(IconName::Refresh)
                                .outline()
                                .small()
                                .clicked()
                            {
                                let b = Arc::clone(&backend);
                                state.toast(
                                    lang.pick(
                                        "正在重连云端信令...",
                                        "Reconnecting cloud signaling...",
                                    ),
                                    false,
                                );
                                state.spawn_backend(async move {
                                    let has_refresh = b
                                        .account
                                        .read()
                                        .ok()
                                        .and_then(|g| g.refresh_token.clone())
                                        .is_some_and(|s| !s.trim().is_empty());
                                    let res = if has_refresh {
                                        match ops::refresh_cloud_session(&b).await {
                                            Ok(acc) => {
                                                ops::sync_cloud_mesh_registration_inner(&b);
                                                ops::wake_cloud_signal_reconnect(&b);
                                                Ok(acc)
                                            }
                                            Err(err) => {
                                                ops::sync_cloud_mesh_registration_inner(&b);
                                                ops::wake_cloud_signal_reconnect(&b);
                                                Err(err)
                                            }
                                        }
                                    } else {
                                        ops::sync_cloud_mesh_registration_inner(&b);
                                        ops::wake_cloud_signal_reconnect(&b);
                                        Ok(ops::get_account_session(&b))
                                    };
                                    LiteMsg::AccountUpdated(res)
                                });
                            }
                        });
                }
                if let Some(ref perm) = state.permissions
                    && perm.platform == "linux"
                {
                    ui.row().w_fill().gap(6).flex_wrap().children(|ui| {
                        if let Some(ref stype) = perm.session_type {
                            ui.badge(format!("Session: {stype}"));
                        }
                        if let Some(ref cap) = perm.capture_backend {
                            let badge = ui.badge(format!("Capture: {cap}"));
                            if cap != "none" {
                                badge.success();
                            }
                        }
                        if let Some(ref inp) = perm.input_backend {
                            let badge = ui.badge(format!("Input: {inp}"));
                            if inp != "none" {
                                badge.success();
                            }
                        }
                        if perm.session_type.as_deref() == Some("wayland") {
                            if perm.wayland_restore_token_saved == Some(true) {
                                ui.badge(lang.pick("RestoreToken: 已保存", "RestoreToken: Saved"))
                                    .success();
                            } else {
                                ui.badge(lang.pick("RestoreToken: 未保存", "RestoreToken: Missing"));
                            }
                        }
                    });
                }

                // Two-column credential grid
                ui.row().w_fill().gap(12).children(|ui| {
                    // Box 1: 9-Digit Peer ID, Secondary Host ID & Endpoints
                    let peer_code = kuku_proto::derive_peer_code(&st.host_id);
                    let formatted_peer = kuku_proto::format_peer_code(&peer_code);
                    ui.column()
                        .w_fill()
                        .min_w(0)
                        .p(12)
                        .gap(6)
                        .bg_muted()
                        .rounded_md()
                        .children(|ui| {
                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                ui.text(lang.pick("本机识别码 (Peer ID)", "Device Peer ID"))
                                    .text_sm()
                                    .muted();
                                ui.spacer();
                                if ui
                                    .button(lang.pick("复制", "Copy"))
                                    .icon(IconName::Copy)
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    ui.copy_text(&peer_code);
                                    state.toast(
                                        lang.pick(
                                            "已复制 9 位设备识别码",
                                            "9-digit Peer ID copied",
                                        ),
                                        false,
                                    );
                                }
                            });
                            ui.text(&formatted_peer)
                                .text_size(22)
                                .mono()
                                .font_bold()
                                .text_color(theme.accent)
                                .truncate();
                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                ui.column().w_fill().min_w(0).children(|ui| {
                                    ui.text(format!("Host ID: {}", short_id(&st.host_id)))
                                        .text_sm()
                                        .muted()
                                        .mono()
                                        .truncate();
                                });
                                if ui
                                    .button(lang.pick("复制 Host ID", "Copy Host ID"))
                                    .icon(IconName::Copy)
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    ui.copy_text(&st.host_id);
                                    state.toast(
                                        lang.pick("已复制完整 Host ID", "Host ID copied"),
                                        false,
                                    );
                                }
                            });
                            let lan_str = if st.local_lan_ips.is_empty() {
                                "-".to_owned()
                            } else {
                                st.local_lan_ips.join(", ")
                            };
                            ui.text(format!(
                                "KRP :{}  ·  LAN {lan_str}",
                                st.krp_port
                            ))
                            .text_sm()
                            .muted()
                            .mono()
                            .truncate();
                        });

                    // Box 2: Dynamic 6-digit Security Code
                    ui.column()
                        .w_fill()
                        .min_w(0)
                        .p(12)
                        .gap(6)
                        .bg_muted()
                        .rounded_md()
                        .children(|ui| {
                            ui.row().w_fill().items_center().gap(6).children(|ui| {
                                ui.text(lang.pick("5 分钟动态安全码", "5-Min Dynamic Code"))
                                    .text_sm()
                                    .muted();
                                ui.spacer();
                                if let Some(ref tok) = st.dynamic_token {
                                    if ui
                                        .button(lang.pick("复制", "Copy"))
                                        .icon(IconName::Copy)
                                        .outline()
                                        .small()
                                        .clicked()
                                    {
                                        ui.copy_text(tok);
                                        state.toast(
                                            lang.pick(
                                                "动态验证码已复制",
                                                "Dynamic code copied",
                                            ),
                                            false,
                                        );
                                    }
                                    if ui
                                        .button(lang.pick("换一个", "Rotate"))
                                        .icon(IconName::Refresh)
                                        .outline()
                                        .small()
                                        .clicked()
                                    {
                                        let b = Arc::clone(&backend);
                                        state.spawn_backend(async move {
                                            LiteMsg::HostStatus(
                                                ops::rotate_agent_dynamic_token(&b).await,
                                            )
                                        });
                                    }
                                }
                            });
                            if let Some(ref tok) = st.dynamic_token {
                                ui.text(tok)
                                    .text_size(22)
                                    .mono()
                                    .font_bold()
                                    .text_color(theme.accent);
                            } else {
                                ui.text(lang.pick("已关闭动态安全码", "Dynamic code disabled"))
                                    .text_size(16)
                                    .muted();
                            }
                            ui.text(lang.pick(
                                "将本机识别码或 LAN IP 与安全码提供给主控端即可连接",
                                "Share Host ID or LAN IP together with this code to connect",
                            ))
                            .text_sm()
                            .muted()
                            .truncate();
                        });
                });

                // Editable Host Name & Hosting Actions
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text(lang.pick("设备备注名:", "Device Name:")).text_sm().muted();
                    ui.text_input(&mut state.device_name_input)
                        .placeholder(lang.pick("输入设备名称", "Device alias"))
                        .w(220);
                    if ui
                        .button(lang.pick("保存名称", "Save Name"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let name = Some(state.device_name_input.clone());
                        let b = Arc::clone(&backend);
                        state.spawn_backend(async move {
                            LiteMsg::HostStatus(ops::set_local_device_name(name, &b).await)
                        });
                    }
                    ui.spacer();
                    if st.listening && !st.shield_paused {
                        if ui
                            .button(lang.pick("暂停全部被控", "Pause Hosting"))
                            .icon(IconName::Pause)
                            .danger()
                            .small()
                            .clicked()
                        {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostStatus(
                                    ops::stop_all_agent_sessions(
                                        Some("lite_user_pause".to_owned()),
                                        &b,
                                    )
                                    .await,
                                )
                            });
                        }
                    } else if ui
                        .button(lang.pick("开启本机被控", "Start Hosting"))
                        .icon(IconName::Play)
                        .primary()
                        .small()
                        .disabled(!allow_host_mode)
                        .clicked()
                    {
                        let win_needs_admin = cfg!(target_os = "windows")
                            && state
                                .permissions
                                .as_ref()
                                .is_some_and(|p| !p.is_elevated && !p.service_bridge_ready);
                        let linux_wayland_needs_perm = cfg!(target_os = "linux")
                            && state.permissions.as_ref().is_some_and(|p| {
                                p.platform == "linux"
                                    && p.session_type.as_deref() == Some("wayland")
                                    && (!p.screen_capture_granted || !p.input_control_granted)
                            });
                        if win_needs_admin {
                            state.win_host_elevate_prompt_open = true;
                        } else if linux_wayland_needs_perm {
                            mark_pending_resume_hosting_after_perm();
                            crate::ui_service::mark_pending_perm_feedback(
                                crate::ui_service::PermRequestKind::All,
                            );
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::DesktopPermissions(
                                    ops::request_desktop_permission("all".to_owned(), &b).await,
                                )
                            });
                        } else {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostStatus(ops::resume_agent_hosting(&b).await)
                            });
                        }
                    }

                    if st.mic_uplink_active {
                        let who = st
                            .mic_uplink_controller_name
                            .as_deref()
                            .filter(|s| !s.is_empty())
                            .unwrap_or("Remote");
                        let cut_label = format!(
                            "{} · {who}",
                            lang.pick("切断远程麦克风", "Cut Remote Mic")
                        );
                        if ui.button(cut_label).danger().small().clicked() {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                b.agent_backend
                                    .host_mute_mic_uplink_now(Some("lite_host_mute"));
                                LiteMsg::HostStatus(Ok(ops::get_agent_host_status_inner(&b)))
                            });
                        }
                    } else if st.mic_uplink_supported {
                        let next_allow = !st.allow_mic_uplink;
                        let allow_label = if st.allow_mic_uplink {
                            lang.pick("允许远程麦克风: 开", "Remote Mic: On")
                        } else {
                            lang.pick("允许远程麦克风: 关", "Remote Mic: Off")
                        };
                        if ui.button(allow_label).outline().small().clicked() {
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                b.agent_backend.set_allow_mic_uplink(next_allow);
                                LiteMsg::HostStatus(Ok(ops::get_agent_host_status_inner(&b)))
                            });
                        }
                    }

                    if !st.active_controllers.is_empty()
                        && ui
                            .button(lang.pick("断开全部主控", "Disconnect All"))
                            .outline()
                            .small()
                            .clicked()
                    {
                        let b = Arc::clone(&backend);
                        state.spawn_backend(async move {
                            LiteMsg::HostStatus(
                                ops::disconnect_active_agent_sessions(
                                    Some("lite_user_disconnect".to_owned()),
                                    &b,
                                )
                                .await,
                            )
                        });
                    }
                });
                if cfg!(target_os = "windows") && state.win_host_elevate_prompt_open {
                    ui.column()
                        .w_fill()
                        .p(10)
                        .gap(8)
                        .bg_muted()
                        .rounded_md()
                        .children(|ui| {
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.icon(IconName::Warning).size(16).text_color(theme.warning);
                                ui.text(lang.pick(
                                    "建议提权到管理员身份后开启被控",
                                    "Administrator Elevation Recommended",
                                ))
                                .font_bold();
                            });
                            ui.text(lang.pick(
                                "当前以受限普通权限运行：不提权将无法操作 UAC 弹窗、任务管理器等管理员窗口，且无法在 Windows 登录/锁屏界面使用远控。",
                                "Currently running with limited privileges: UAC prompts and elevated windows may be inoperable, and the Windows login/lock screen cannot be controlled.",
                            ))
                            .text_sm()
                            .muted();
                            ui.row().gap(8).flex_wrap().children(|ui| {
                                if ui
                                    .button(lang.pick(
                                        "提权为管理员并开启",
                                        "Elevate to Admin & Enable",
                                    ))
                                    .primary()
                                    .small()
                                    .clicked()
                                {
                                    state.win_host_elevate_prompt_open = false;
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        let _ = ops::resume_agent_hosting(&b).await;
                                        LiteMsg::DesktopPermissions(
                                            ops::request_desktop_permission(
                                                "admin".to_owned(),
                                                &b,
                                            )
                                            .await,
                                        )
                                    });
                                }
                                if ui
                                    .button(lang.pick(
                                        "仅受限权限开启",
                                        "Enable with Limited Privileges",
                                    ))
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    state.win_host_elevate_prompt_open = false;
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        LiteMsg::HostStatus(ops::resume_agent_hosting(&b).await)
                                    });
                                }
                                if ui
                                    .button(lang.pick("取消", "Cancel"))
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    state.win_host_elevate_prompt_open = false;
                                }
                            });
                        });
                }
            });
        });

        // Card 2: Security Verification
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Lock).size(18).text_color(theme.accent);
                    ui.heading(lang.pick("安全验证与访问控制", "Security & Access Verification"));
                });

                let mut security_changed = false;
                ui.row().w_fill().gap(16).flex_wrap().children(|ui| {
                    if ui
                        .switch(
                            &mut state.dynamic_token_toggle,
                            lang.pick("启用 6 位动态安全码", "6-digit dynamic code"),
                        )
                        .changed()
                    {
                        security_changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.manual_approval_toggle,
                            lang.pick("连接前弹窗手动确认", "Manual approval prompt"),
                        )
                        .changed()
                    {
                        security_changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.same_account_verify_toggle,
                            lang.pick("同账号免密（关闭=始终校验）", "Verify same-account"),
                        )
                        .changed()
                    {
                        security_changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.lan_only_toggle,
                            lang.pick("仅允许局域网 (LAN Only)", "LAN-only mode"),
                        )
                        .changed()
                    {
                        security_changed = true;
                    }
                    if state.lan_only_toggle
                        && ui
                            .switch(
                                &mut state.lan_allow_overlay_toggle,
                                lang.pick(
                                    "允许虚拟组网直连 (Tailscale/WireGuard)",
                                    "Allow overlay mesh direct (Tailscale/WireGuard)",
                                ),
                            )
                            .changed()
                    {
                        security_changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.require_piv_hardware_controller_toggle,
                            lang.pick(
                                "要求主控端通过硬件安全密钥 PIV 鉴权",
                                "Require controller hardware PIV auth",
                            ),
                        )
                        .changed()
                    {
                        security_changed = true;
                    }
                    ui.text(lang.pick(
                        "本机 Authenticator 验证器（100% 离线，仅存本机加密库）",
                        "Local Authenticator TOTP (100% offline, sealed locally)",
                    ))
                    .text_sm()
                    .font_semibold();
                    let totp_enabled = state.host_status.host_totp_enabled;
                    let totp_mode = state.host_status.host_totp_mode;
                    let totp_status_label = if totp_enabled {
                        format!(
                            "{} ({}) · {}{}",
                            lang.pick("已启用", "Enabled"),
                            totp_mode.as_str(),
                            lang.pick("剩余恢复码 ", "Recovery left: "),
                            state.host_status.host_totp_recovery_codes_remaining
                        )
                    } else {
                        lang.pick("未启用", "Disabled").to_owned()
                    };
                    ui.text(totp_status_label).text_sm().muted();
                    if !state.host_totp_last_recovery_codes.is_empty() {
                        ui.text(format!(
                            "{}: {}",
                            lang.pick("应急恢复码（仅展示一次，请保存）", "Recovery codes (save now)"),
                            state.host_totp_last_recovery_codes.join("  ")
                        ))
                        .text_sm();
                    }
                    if !totp_enabled {
                        if state.host_status.has_static_pin && state.host_totp_setup.is_none() {
                            ui.text_input(&mut state.host_totp_password_input)
                                .password()
                                .revealable()
                                .placeholder(lang.pick("当前静态连接密码", "Current static password"));
                        }
                        if let Some(ref setup) = state.host_totp_setup {
                            ui.text(format!("Base32: {}", setup.secret_base32)).text_sm();
                            ui.text_input(&mut state.host_totp_code_input)
                                .placeholder(lang.pick("输入 6 位验证码", "6-digit TOTP code"));
                            if ui
                                .button(lang.pick("确认激活验证器", "Confirm & Enable"))
                                .primary()
                                .small()
                                .clicked()
                            {
                                let code = state.host_totp_code_input.trim().to_owned();
                                let default_mode = if state.host_status.has_static_pin {
                                    Some(kuku_proto::HostTotpMode::PasswordAndTotp)
                                } else {
                                    Some(kuku_proto::HostTotpMode::TotpOnly)
                                };
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::HostTotpConfirmed(ops::confirm_host_totp(
                                        code,
                                        default_mode,
                                        &b,
                                    ))
                                });
                            }
                        } else if ui
                            .button(lang.pick("启用本机验证器", "Enable Host TOTP"))
                            .outline()
                            .small()
                            .clicked()
                        {
                            let pwd = {
                                let t = state.host_totp_password_input.trim().to_owned();
                                (!t.is_empty()).then_some(t)
                            };
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostTotpSetup(ops::setup_host_totp(pwd, &b))
                            });
                        }
                    } else {
                        let mut totp_policy_changed = false;
                        if ui
                            .switch(
                                &mut state.host_totp_require_same_account_toggle,
                                lang.pick(
                                    "同账号设备每次连接也需校验验证器",
                                    "Require TOTP on every same-account connection",
                                ),
                            )
                            .changed()
                        {
                            totp_policy_changed = true;
                        }
                        if ui
                            .switch(
                                &mut state.host_totp_require_trusted_toggle,
                                lang.pick(
                                    "已信任设备每次连接也需校验验证器",
                                    "Require TOTP for trusted controllers",
                                ),
                            )
                            .changed()
                        {
                            totp_policy_changed = true;
                        }
                        if ui
                            .switch(
                                &mut state.host_totp_require_piv_toggle,
                                lang.pick(
                                    "硬件 PIV 主控也需校验验证器",
                                    "Require TOTP even with hardware PIV",
                                ),
                            )
                            .changed()
                        {
                            totp_policy_changed = true;
                        }
                        if totp_policy_changed {
                            let req_tr = Some(state.host_totp_require_trusted_toggle);
                            let req_pv = Some(state.host_totp_require_piv_toggle);
                            let req_sa = Some(state.host_totp_require_same_account_toggle);
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostTotpPolicy(ops::set_host_totp_policy(
                                    None, req_tr, req_pv, req_sa, &b,
                                ))
                            });
                        }
                        ui.row().gap(6).flex_wrap().children(|ui| {
                            for (mode, zh, en) in [
                                (kuku_proto::HostTotpMode::TotpOnly, "仅验证器", "TOTP Only"),
                                (
                                    kuku_proto::HostTotpMode::PasswordAndTotp,
                                    "密码 + 验证器",
                                    "Password + TOTP",
                                ),
                            ] {
                                let active = totp_mode == mode;
                                let btn = if active {
                                    ui.button(lang.pick(zh, en)).primary().small()
                                } else {
                                    ui.button(lang.pick(zh, en)).outline().small()
                                };
                                if btn.clicked() && !active {
                                    let b = Arc::clone(&backend);
                                    state.spawn_backend(async move {
                                        LiteMsg::HostTotpPolicy(ops::set_host_totp_policy(
                                            Some(mode),
                                            None,
                                            None,
                                            None,
                                            &b,
                                        ))
                                    });
                                }
                            }
                        });
                        if state.host_status.has_static_pin {
                            ui.text_input(&mut state.host_totp_password_input)
                                .password()
                                .revealable()
                                .placeholder(lang.pick("静态密码（关闭验证器时必填）", "Static password (for disable)"));
                        }
                        ui.text_input(&mut state.host_totp_code_input)
                            .placeholder(lang.pick("6 位动态码（关闭/重生成）", "6-digit TOTP code"));
                        ui.text_input(&mut state.host_totp_recovery_input)
                            .placeholder(lang.pick("或恢复码 XXXX-XXXX", "Or recovery code"));
                        ui.row().gap(6).flex_wrap().children(|ui| {
                            if ui
                                .button(lang.pick("重生成恢复码", "Regen Recovery"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                let code = state.host_totp_code_input.trim().to_owned();
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::HostTotpRecovery(
                                        ops::regenerate_host_totp_recovery(code, &b),
                                    )
                                });
                            }
                            if ui
                                .button(lang.pick("关闭本机验证器", "Disable TOTP"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                let pwd = {
                                    let t = state.host_totp_password_input.trim().to_owned();
                                    (!t.is_empty()).then_some(t)
                                };
                                let code = {
                                    let t = state.host_totp_code_input.trim().to_owned();
                                    (!t.is_empty()).then_some(t)
                                };
                                let rc = {
                                    let t = state.host_totp_recovery_input.trim().to_owned();
                                    (!t.is_empty()).then_some(t)
                                };
                                let b = Arc::clone(&backend);
                                state.spawn_backend(async move {
                                    LiteMsg::HostTotpPolicy(ops::disable_host_totp(
                                        pwd, code, rc, &b,
                                    ))
                                });
                            }
                        });
                    }
                    ui.text(lang.pick(
                        "被控直连最低加密门槛（仅对连入本机的局域网/P2P 生效，中继始终完全加密）",
                        "Host Minimum Direct Encryption Floor (Inbound LAN/P2P; Relays always Full E2EE)",
                    ))
                    .text_sm()
                    .muted();
                    let mut next_floor: Option<&'static str> = None;
                    ui.row().gap(6).flex_wrap().children(|ui| {
                        for (code, zh, en) in [
                            ("none", "允许不加密（默认）", "Allow Unencrypted (Default)"),
                            ("weak", "最低弱加密", "Min Light Enc"),
                            ("full", "强制完全加密", "Require Full E2EE"),
                        ] {
                            let active = state.host_min_direct_encryption_mode == code;
                            let btn = if active {
                                ui.button(lang.pick(zh, en)).primary().small()
                            } else {
                                ui.button(lang.pick(zh, en)).outline().small()
                            };
                            if btn.clicked() && !active {
                                next_floor = Some(code);
                            }
                        }
                    });
                    if let Some(chosen) = next_floor {
                        state.host_min_direct_encryption_mode = chosen.to_owned();
                        ops::sync_ui_preferences_patch(
                            kuku_remote_backend::UiPreferencesPatch {
                                host_min_direct_encryption_mode: Some(chosen),
                                ..Default::default()
                            },
                            &backend,
                        );
                        state.toast(
                            lang.pick(
                                "被控直连最低加密门槛已保存",
                                "Host minimum direct encryption saved",
                            ),
                            false,
                        );
                    }
                });

                if security_changed {
                    let dyn_tok = Some(state.dynamic_token_toggle);
                    let man = Some(state.manual_approval_toggle);
                    let same_acc = Some(state.same_account_verify_toggle);
                    let lan = Some(state.lan_only_toggle);
                    let lan_overlay = Some(state.lan_allow_overlay_toggle);
                    let req_piv = Some(state.require_piv_hardware_controller_toggle);
                    let b = Arc::clone(&backend);
                    state.spawn_backend(async move {
                        LiteMsg::HostStatus(
                            ops::set_agent_security_options(
                                dyn_tok,
                                man,
                                same_acc,
                                lan,
                                None,
                                req_piv,
                                lan_overlay,
                                &b,
                            )
                            .await,
                        )
                    });
                }

                ui.separator();
                // Permanent security PIN
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text(if st.has_static_pin {
                        lang.pick("固定安全密码 (已设置):", "Permanent PIN (Set):")
                    } else {
                        lang.pick("固定安全密码 (未设置):", "Permanent PIN (Unset):")
                    })
                    .text_sm()
                    .muted();
                    ui.text_input(&mut state.static_pin_input)
                        .placeholder(lang.pick("输入 4~32 位固定密码", "4-32 char PIN"))
                        .password()
                        .revealable()
                        .w(210);
                    if ui
                        .button(lang.pick("设置密码", "Set PIN"))
                        .outline()
                        .small()
                        .clicked()
                    {
                        let pin = state.static_pin_input.trim().to_owned();
                        if !pin.is_empty() {
                            state.static_pin_input.clear();
                            let b = Arc::clone(&backend);
                            state.spawn_backend(async move {
                                LiteMsg::HostStatus(
                                    ops::set_agent_security_pin(Some(pin), &b).await,
                                )
                            });
                        }
                    }
                    if st.has_static_pin
                        && ui
                            .button(lang.pick("清除密码", "Clear PIN"))
                            .danger()
                            .small()
                            .clicked()
                    {
                        let b = Arc::clone(&backend);
                        state.spawn_backend(async move {
                            LiteMsg::HostStatus(ops::set_agent_security_pin(None, &b).await)
                        });
                    }
                });
            });
        });

        // Card 3: Capabilities (Terminal / Power / MCP)
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Terminal)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick("远程能力授权", "Remote Capabilities & MCP"));
                });
                let mut cap_changed = false;
                ui.row().w_fill().gap(16).flex_wrap().children(|ui| {
                    if ui
                        .switch(
                            &mut state.allow_terminal_toggle,
                            lang.pick("允许远程终端 (PTY)", "Remote Terminal"),
                        )
                        .changed()
                    {
                        cap_changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.allow_power_toggle,
                            lang.pick("允许远程锁屏/关机", "Power Control"),
                        )
                        .changed()
                    {
                        cap_changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.mcp_allowed_toggle,
                            lang.pick("允许远程 MCP 网关", "Remote MCP Gateway"),
                        )
                        .changed()
                    {
                        cap_changed = true;
                    }
                    if ui
                        .switch(
                            &mut state.allow_host_hybrid_gfx_toggle,
                            lang.pick(
                                "允许 KuKu-GFX 混合无损编码",
                                "Allow KuKu-GFX Hybrid Lossless",
                            ),
                        )
                        .changed()
                    {
                        let allow = state.allow_host_hybrid_gfx_toggle;
                        let _ = ops::set_host_hybrid_gfx_policy(allow, &backend);
                    }
                });
                #[cfg(target_os = "windows")]
                {
                    if let Some(rx) = state.win_adapters_rx.as_ref()
                        && let Ok(list) = rx.try_recv()
                    {
                        state.win_video_adapters = list;
                        state.win_adapters_rx = None;
                        state.win_adapters_loaded = true;
                    }
                    let mut trigger_refresh = !state.win_adapters_loaded && state.win_adapters_rx.is_none();
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                            ui.text(lang.pick(
                                "Windows 硬件编码后端:",
                                "Windows Video Encoder Backend:",
                            ))
                            .text_sm()
                            .muted();
                            for (b_val, zh_lbl, en_lbl) in [
                                (kuku_remote::win_enc::HostVideoEncoderBackendPref::Auto, "自动", "Auto"),
                                (kuku_remote::win_enc::HostVideoEncoderBackendPref::Nvenc, "原生 NVENC", "Native NVENC"),
                                (kuku_remote::win_enc::HostVideoEncoderBackendPref::Mft, "硬件 MFT", "Hardware MFT"),
                                (kuku_remote::win_enc::HostVideoEncoderBackendPref::Software, "CPU 软编", "Software CPU"),
                            ] {
                                let active = state.win_encoder_pref.backend == b_val;
                                let clicked = if active {
                                    ui.button(lang.pick(zh_lbl, en_lbl)).primary().small().clicked()
                                } else {
                                    ui.button(lang.pick(zh_lbl, en_lbl)).outline().small().clicked()
                                };
                                if clicked && !active {
                                    let mut next = state.win_encoder_pref.clone();
                                    next.backend = b_val;
                                    if let Ok(saved) = ops::set_host_video_encoder_preference(next, &backend) {
                                        state.win_encoder_pref = saved;
                                    }
                                }
                            }
                            if ui
                                .button(lang.pick("刷新显卡", "Refresh GPUs"))
                                .outline()
                                .small()
                                .clicked()
                            {
                                trigger_refresh = true;
                            }
                        });
                        if state.win_encoder_pref.backend != kuku_remote::win_enc::HostVideoEncoderBackendPref::Software {
                            ui.row().w_fill().gap(6).items_center().flex_wrap().children(|ui| {
                                ui.text(lang.pick("编码显卡适配器:", "Encoder GPU:"))
                                    .text_sm()
                                    .muted();
                                let auto_active = state.win_encoder_pref.adapter_key.is_none();
                                let auto_clicked = if auto_active {
                                    ui.button(lang.pick("自动选择", "Auto")).primary().small().clicked()
                                } else {
                                    ui.button(lang.pick("自动选择", "Auto")).outline().small().clicked()
                                };
                                if auto_clicked && !auto_active {
                                    let mut next = state.win_encoder_pref.clone();
                                    next.adapter_key = None;
                                    if let Ok(saved) = ops::set_host_video_encoder_preference(next, &backend) {
                                        state.win_encoder_pref = saved;
                                    }
                                }
                                for ad in state.win_video_adapters.clone() {
                                    let active = state
                                        .win_encoder_pref
                                        .adapter_key
                                        .as_deref()
                                        .is_some_and(|k| k.eq_ignore_ascii_case(&ad.adapter_key));
                                    let disp = if ad.has_display_output {
                                        lang.pick("主显/VDD", "Display/VDD")
                                    } else {
                                        lang.pick("无显示输出", "Headless")
                                    };
                                    let tag = if !ad.nvenc_codecs.is_empty() {
                                        " · NVENC"
                                    } else {
                                        ""
                                    };
                                    let lbl = format!("{} ({disp}{tag})", ad.friendly_name);
                                    let clicked = if active {
                                        ui.button(&lbl).primary().small().clicked()
                                    } else {
                                        ui.button(&lbl).outline().small().clicked()
                                    };
                                    if clicked && !active {
                                        let mut next = state.win_encoder_pref.clone();
                                        next.adapter_key = Some(ad.adapter_key);
                                        if let Ok(saved) = ops::set_host_video_encoder_preference(next, &backend) {
                                            state.win_encoder_pref = saved;
                                        }
                                    }
                                }
                            });
                        }
                        if ui
                            .switch(
                                &mut state.win_encoder_pref.fallback_on_failure,
                                lang.pick(
                                    "失败自动回退保底（防黑屏）",
                                    "Auto-fallback on failure (prevents black screen)",
                                ),
                            )
                            .changed()
                        {
                            let next = state.win_encoder_pref.clone();
                            if let Ok(saved) = ops::set_host_video_encoder_preference(next, &backend) {
                                state.win_encoder_pref = saved;
                            }
                        }
                    });
                    if trigger_refresh {
                        state.win_adapters_loaded = true;
                        let (tx, rx) = std::sync::mpsc::channel();
                        state.win_adapters_rx = Some(rx);
                        std::thread::Builder::new()
                            .name("kuku-lite-gpu-probe".into())
                            .spawn(move || {
                                let _ = tx.send(ops::list_host_video_adapters());
                            })
                            .ok();
                    }
                }
                if state.mcp_allowed_toggle {
                    ui.row().w_fill().gap(16).flex_wrap().children(|ui| {
                        if ui
                            .switch(&mut state.mcp_exec_toggle, lang.pick("MCP 命令执行", "MCP Exec"))
                            .changed()
                        {
                            cap_changed = true;
                        }
                        if ui
                            .switch(&mut state.mcp_read_toggle, lang.pick("MCP 文件读取", "MCP Read"))
                            .changed()
                        {
                            cap_changed = true;
                        }
                        if ui
                            .switch(&mut state.mcp_write_toggle, lang.pick("MCP 文件写入", "MCP Write"))
                            .changed()
                        {
                            cap_changed = true;
                        }
                    });
                }
                ui.row().w_fill().gap(8).items_center().flex_wrap().children(|ui| {
                    ui.text(lang.pick("远程文件访问范围:", "Remote File Scope:"))
                        .text_sm()
                        .muted();
                    for (scope_id, zh_lbl, en_lbl) in [
                        ("full_filesystem", "完整文件系统 (全部磁盘)", "Full Filesystem"),
                        ("user_home", "仅用户目录", "User Home Only"),
                        ("sandbox_shared", "仅共享沙箱", "Shared Sandbox"),
                    ] {
                        let active = state.filesystem_scope == scope_id;
                        let clicked = if active {
                            ui.button(lang.pick(zh_lbl, en_lbl)).primary().small().clicked()
                        } else {
                            ui.button(lang.pick(zh_lbl, en_lbl)).outline().small().clicked()
                        };
                        if clicked {
                            state.filesystem_scope = scope_id.to_owned();
                            cap_changed = true;
                        }
                    }
                });
                if cap_changed {
                    let b = Arc::clone(&backend);
                    let rt = Some(state.allow_terminal_toggle);
                    let rp = Some(state.allow_power_toggle);
                    let ma = Some(state.mcp_allowed_toggle);
                    let me = Some(state.mcp_exec_toggle);
                    let mr = Some(state.mcp_read_toggle);
                    let mw = Some(state.mcp_write_toggle);
                    let fs_scope = Some(state.filesystem_scope.clone());
                    state.spawn_backend(async move {
                        LiteMsg::HostStatus(
                            ops::set_agent_terminal_and_mcp_options(
                                rt, rp, ma, me, mr, mw, None, None, fs_scope, &b,
                            )
                            .await,
                        )
                    });
                }
            });
        });

        // Card 3.5: Controlled-Host Wake-on-LAN (WoL) Configuration & Verification Gate
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Power)
                        .size(18)
                        .text_color(theme.accent);
                    ui.heading(lang.pick(
                        "远程开机 (Wake-on-LAN) 被控端配置",
                        "Controlled-Host Wake-on-LAN (WoL)",
                    ));
                    if st.wol_enabled {
                        ui.badge(lang.pick("已验证并开启", "Verified & Enabled"))
                            .success();
                    } else {
                        ui.badge(lang.pick("未开启 · 按钮隐藏", "Off · Hidden"));
                    }
                    ui.spacer();
                    if ui
                        .button(lang.pick("重新检测", "Re-check"))
                        .icon(IconName::Refresh)
                        .outline()
                        .small()
                        .clicked()
                    {
                        let b = Arc::clone(&backend);
                        let sel = Some(state.wol_selected_macs.clone());
                        state.spawn_backend(async move {
                            LiteMsg::WolReadiness(ops::inspect_local_wol_readiness(sel, &b).await)
                        });
                    }
                });

                ui.text(lang.pick(
                    "默认对所有设备隐藏 WoL 按钮。需在本机完成网卡选择、系统检测、可用性自检与 BIOS/供电确认后才可开启。",
                    "WoL buttons stay hidden by default until this host passes NIC selection, OS checks, availability verification, and BIOS/power confirmation.",
                ))
                .text_sm()
                .muted();

                let readiness_opt = state.wol_readiness.clone();
                if let Some(ref rep) = readiness_opt {
                    if rep.adapters.is_empty() {
                        ui.text(lang.pick(
                            "未检测到可用的物理有线/无线网卡。",
                            "No physical network adapter detected.",
                        ))
                        .text_sm()
                        .text_color(theme.danger);
                    } else {
                        let mut toggled_mac: Option<String> = None;
                        for ad in &rep.adapters {
                            let mut checked = state.wol_selected_macs.contains(&ad.mac);
                            let kind_tag = if ad.is_wireless { "Wi-Fi" } else { "Wired" };
                            let label = format!(
                                "{} [{}] — {} ({})",
                                ad.display_name, kind_tag, ad.mac, ad.os_detail
                            );
                            if ui.switch(&mut checked, label).changed() {
                                toggled_mac = Some(ad.mac.clone());
                            }
                        }
                        if let Some(mac) = toggled_mac {
                            if state.wol_selected_macs.contains(&mac) {
                                state.wol_selected_macs.retain(|m| m != &mac);
                            } else {
                                state.wol_selected_macs.push(mac);
                            }
                            state.wol_verify_result = None;
                            let b = Arc::clone(&backend);
                            let sel = state.wol_selected_macs.clone();
                            let disable_if_on = st.wol_enabled;
                            let bios_ok = state.wol_bios_confirmed;
                            state.spawn_backend(async move {
                                if disable_if_on {
                                    let _ = ops::set_agent_wol_config(
                                        false,
                                        sel.clone(),
                                        Vec::new(),
                                        bios_ok,
                                        &b,
                                    )
                                    .await;
                                }
                                LiteMsg::WolReadiness(
                                    ops::inspect_local_wol_readiness(Some(sel), &b).await,
                                )
                            });
                        }
                    }

                    for chk in &rep.checks {
                        let badge_label = match chk.status.as_str() {
                            "pass" => lang.pick("通过", "Pass"),
                            "warn" => lang.pick("提示", "Warn"),
                            _ => lang.pick("未通过", "Fail"),
                        };
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            let bdg = ui.badge(badge_label);
                            match chk.status.as_str() {
                                "pass" => {
                                    bdg.success();
                                }
                                "warn" => {
                                    bdg.warning();
                                }
                                _ => {
                                    bdg.danger();
                                }
                            }
                            ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                                let title_txt = match (chk.key.as_str(), chk.status.as_str()) {
                                    ("platform_support", _) => lang.pick(
                                        "当前系统不支持作为远程开机被控端",
                                        chk.title.as_str(),
                                    ),
                                    ("nic_available", "pass") => {
                                        lang.pick("已选择有效物理网卡", chk.title.as_str())
                                    }
                                    ("nic_available", _) => {
                                        lang.pick("未选择可用的物理网卡", chk.title.as_str())
                                    }
                                    ("nic_link_up", "pass") => {
                                        lang.pick("所选网卡物理链路已连接", chk.title.as_str())
                                    }
                                    ("nic_link_up", "warn") => lang.pick(
                                        "部分所选网卡当前未连接网线或已断开",
                                        chk.title.as_str(),
                                    ),
                                    ("nic_link_up", _) => {
                                        lang.pick("所选网卡当前均未连接网络", chk.title.as_str())
                                    }
                                    ("wired_nic", "pass") => {
                                        lang.pick("已选择有线以太网卡", chk.title.as_str())
                                    }
                                    ("wired_nic", _) => lang.pick(
                                        "当前包含无线网卡（Wi-Fi 唤醒依赖硬件/BIOS 支持）",
                                        chk.title.as_str(),
                                    ),
                                    ("os_wol_setting", "pass") => {
                                        lang.pick("系统与网卡 WoL 唤醒已开启", chk.title.as_str())
                                    }
                                    ("os_wol_setting", "warn") => {
                                        lang.pick("部分系统网卡 WoL 状态待人工确认", chk.title.as_str())
                                    }
                                    ("os_wol_setting", _) => {
                                        lang.pick("系统或网卡 WoL 唤醒未就绪", chk.title.as_str())
                                    }
                                    ("fast_startup", "pass") => lang.pick(
                                        "Windows 快速启动已关闭（兼容冷关机唤醒）",
                                        chk.title.as_str(),
                                    ),
                                    ("fast_startup", "warn") => lang.pick(
                                        "未能读取 Windows 快速启动注册表状态",
                                        chk.title.as_str(),
                                    ),
                                    ("fast_startup", _) => lang.pick(
                                        "Windows 快速启动处于开启状态（可能阻止冷关机唤醒）",
                                        chk.title.as_str(),
                                    ),
                                    _ => chk.title.as_str(),
                                };
                                ui.text(title_txt).text_sm().font_semibold();
                                ui.text(&chk.detail).text_sm().muted();
                                if let Some(ref hint) = chk.fix_hint {
                                    let hint_txt = match chk.key.as_str() {
                                        "nic_available" => lang.pick(
                                            "请先接入物理有线或无线网卡并在上方勾选至少一张网卡。",
                                            hint.as_str(),
                                        ),
                                        "nic_link_up" => lang.pick(
                                            "请插入网线或保持至少一张所选有线网卡处于连接状态。",
                                            hint.as_str(),
                                        ),
                                        "wired_nic" => lang.pick(
                                            "建议优先选择有线 RJ45 以太网卡，稳定支持休眠/关机唤醒。",
                                            hint.as_str(),
                                        ),
                                        "os_wol_setting" => lang.pick(
                                            "可点击“一键配置系统 WoL”或按下方命令在系统/终端中开启 Wake-on-LAN。",
                                            hint.as_str(),
                                        ),
                                        "fast_startup" => lang.pick(
                                            "点击“一键配置系统 WoL”或前往 控制面板 -> 电源选项 关闭“启用快速启动”。",
                                            hint.as_str(),
                                        ),
                                        _ => hint.as_str(),
                                    };
                                    ui.text(hint_txt).text_sm().text_color(theme.warning);
                                }
                            });
                        });
                    }

                    let bcasts_for_sel: Vec<String> = rep
                        .adapters
                        .iter()
                        .filter(|a| state.wol_selected_macs.contains(&a.mac))
                        .filter_map(|a| a.broadcast_addr.clone())
                        .collect();
                    let os_ready = rep.supported && rep.os_ready;
                    let verified_ok = state
                        .wol_verify_result
                        .as_ref()
                        .is_some_and(|v| v.ok && v.verified_macs == state.wol_selected_macs)
                        || (st.wol_verified_at_ms > 0
                            && st.wol_verified_os_ready
                            && !state.wol_selected_macs.is_empty()
                            && st.wol_verified_macs == state.wol_selected_macs);

                    ui.row().w_fill().gap(8).flex_wrap().children(|ui| {
                        if rep.can_auto_configure_os
                            && !os_ready
                            && ui
                                .button(if rep.platform == "macos" {
                                    lang.pick("打开系统电源设置", "Open Energy Settings")
                                } else {
                                    lang.pick("一键配置系统 WoL", "Auto-Configure OS WoL")
                                })
                                .outline()
                                .small()
                                .clicked()
                        {
                            let adapter_ids: Vec<String> = rep
                                .adapters
                                .iter()
                                .filter(|a| state.wol_selected_macs.contains(&a.mac))
                                .map(|a| a.id.clone())
                                .collect();
                            let b = Arc::clone(&backend);
                            let _ = &b;
                            state.spawn_backend(async move {
                                LiteMsg::WolOsSetup(
                                    ops::apply_local_wol_os_setup(adapter_ids, true, &b).await,
                                )
                            });
                        }

                        let verify_btn = ui
                            .button(lang.pick("执行可用性检测", "Run Availability Check"))
                            .icon(IconName::ShieldCheck)
                            .small()
                            .disabled(state.wol_selected_macs.is_empty() || !os_ready);
                        if verify_btn.clicked() {
                            let b = Arc::clone(&backend);
                            let macs = state.wol_selected_macs.clone();
                            let bcasts = bcasts_for_sel.clone();
                            state.spawn_backend(async move {
                                LiteMsg::WolVerify(
                                    ops::verify_local_wol_availability(macs, Some(bcasts), &b)
                                        .await,
                                )
                            });
                        }
                    });

                    if let Some(ref setup) = state.wol_setup_result
                        && !setup.applied
                        && !setup.manual_commands.is_empty()
                    {
                        ui.text(format!(
                            "{}: {}",
                            lang.pick("管理员命令", "Admin command"),
                            setup.manual_commands.join(" ; ")
                        ))
                        .text_sm()
                        .mono();
                    }

                    if ui
                        .switch(
                            &mut state.wol_bios_confirmed,
                            lang.pick(
                                "已确认主板 BIOS/UEFI 开启 WoL 且主机接通交流电源",
                                "Confirmed BIOS/UEFI WoL & AC power readiness",
                            ),
                        )
                        .changed()
                        && !state.wol_bios_confirmed
                        && st.wol_enabled
                    {
                        let b = Arc::clone(&backend);
                        let macs = state.wol_selected_macs.clone();
                        let bcasts = bcasts_for_sel.clone();
                        state.spawn_backend(async move {
                            LiteMsg::HostStatus(
                                ops::set_agent_wol_config(false, macs, bcasts, false, &b).await,
                            )
                        });
                    }

                    let can_enable =
                        !state.wol_selected_macs.is_empty()
                            && os_ready
                            && verified_ok
                            && state.wol_bios_confirmed;
                    let mut toggle_val = st.wol_enabled;
                    if ui
                        .switch(
                            &mut toggle_val,
                            lang.pick(
                                "启用本机远程开机 (WoL)",
                                "Enable Wake-on-LAN for This Host",
                            ),
                        )
                        .changed()
                    {
                        if toggle_val && !can_enable {
                            state.toast(
                                lang.pick(
                                    "请先完成网卡选择、系统检测、可用性自检与 BIOS/供电确认后再开启",
                                    "Complete NIC selection, OS checks, availability check, and BIOS confirmation first",
                                ),
                                true,
                            );
                        } else {
                            let b = Arc::clone(&backend);
                            let macs = state.wol_selected_macs.clone();
                            let bcasts = bcasts_for_sel;
                            let bios_ok = state.wol_bios_confirmed;
                            state.spawn_backend(async move {
                                LiteMsg::HostStatus(
                                    ops::set_agent_wol_config(
                                        toggle_val,
                                        macs,
                                        bcasts,
                                        bios_ok,
                                        &b,
                                    )
                                    .await,
                                )
                            });
                        }
                    }
                }
            });
        });

        // Card 4: Active Remote Sessions & Trusted Controllers
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.heading(format!(
                    "{} ({})",
                    lang.pick("当前连接主控端", "Active Controllers"),
                    st.active_controllers.len()
                ));
                if st.active_controllers.is_empty() {
                    ui.text(lang.pick("暂无正在控制本机的主控端。", "No active remote controllers."))
                        .text_sm()
                        .muted();
                } else {
                    for sess in &st.active_controllers {
                        ui.row()
                            .w_fill()
                            .px(10)
                            .py(8)
                            .gap(8)
                            .items_center()
                            .bg_muted()
                            .rounded_md()
                            .children(|ui| {
                                ui.badge(if sess.is_lan {
                                    "LAN"
                                } else if sess.is_relay {
                                    "Relay"
                                } else {
                                    "P2P"
                                })
                                .success();
                                ui.text(format!(
                                    "{} ({}) — {}",
                                    sess.client_name, sess.client_platform, sess.peer_addr
                                ))
                                .truncate();
                            });
                    }
                }

                ui.separator();
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.heading(format!(
                        "{} ({})",
                        lang.pick("已信任设备免验证列表", "Trusted Controllers"),
                        state.trusted_controllers.len()
                    ));
                    ui.spacer();
                    if !state.trusted_controllers.is_empty()
                        && ui
                            .button(lang.pick("全部撤销", "Revoke All"))
                            .danger()
                            .small()
                            .clicked()
                    {
                        let _ = ops::clear_trusted_controllers(&backend);
                        state.trusted_controllers = ops::list_trusted_controllers(&backend);
                        state.toast(
                            lang.pick("已清空信任列表", "Cleared trusted controllers"),
                            false,
                        );
                    }
                });
                if state.trusted_controllers.is_empty() {
                    ui.text(lang.pick("暂无免密信任记录。", "No trusted controllers recorded."))
                        .text_sm()
                        .muted();
                } else {
                    let items = state.trusted_controllers.clone();
                    for entry in items {
                        ui.row()
                            .w_fill()
                            .px(10)
                            .py(8)
                            .gap(8)
                            .items_center()
                            .bg_muted()
                            .rounded_md()
                            .children(|ui| {
                                ui.column().w_fill().min_w(0).gap(2).children(|ui| {
                                    ui.text(format!(
                                        "{} ({})",
                                        entry.display_name, entry.platform
                                    ))
                                    .font_semibold()
                                    .truncate();
                                    ui.text(&entry.pubkey_fingerprint)
                                        .text_sm()
                                        .muted()
                                        .mono()
                                        .truncate();
                                });
                                if ui
                                    .button(lang.pick("撤销", "Revoke"))
                                    .outline()
                                    .small()
                                    .clicked()
                                    && let Ok(updated) = ops::revoke_trusted_controller(
                                        entry.pubkey_hex.clone(),
                                        &backend,
                                    )
                                {
                                    state.trusted_controllers = updated;
                                }
                            });
                    }
                }
            });
        });
    });
}
