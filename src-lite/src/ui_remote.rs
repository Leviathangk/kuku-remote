//! Remote Controller (`主控端`) Device Hub & Live Screen Viewer for `kuku-remote-lite`.

use std::sync::Arc;

#[cfg(feature = "cloud")]
use cpui::Color;
use cpui::{IconName, Place, Rect, Side, Sizing, Ui};
#[cfg(feature = "cloud")]
use kuku_proto::MeshNodeSummary;
use kuku_proto::{NavActionCode, StreamQualityPreset, TransportPathKind};
#[cfg(feature = "cloud")]
use kuku_remote::DiscoveredPeer;
use kuku_remote::{DirectNetwork, SavedHostBookmark};
use kuku_remote_backend::ops;

use crate::remote_session::{
    self, ALL_REMOTE_KEYS, CodecPref, REMOTE_SCREEN_TAG, ScaleMode,
};
#[cfg(feature = "cloud")]
use crate::state::{DeviceFilter, Lang};
use crate::state::{short_id, ConnectMode, LiteAppState, LiteMsg, Tab};

pub(crate) const HUD_FPS_OPTIONS: [(u32, &str); 3] =
    [(15u32, "15 FPS"), (30u32, "30 FPS"), (60u32, "60 FPS")];

pub(crate) fn stream_quality_max_height_px(
    preset: StreamQualityPreset,
    data_saver: bool,
) -> Option<u32> {
    match preset {
        StreamQualityPreset::Smooth => Some(720),
        StreamQualityPreset::Balanced => Some(1080),
        // `kuku-remote-lite` decodes H.264 strictly in software via single-threaded OpenH264:
        // cap `Auto` at `1440p` (`1080p` under Data Saver) to prevent 4K/5K 100 Mbps CPU starvation
        // on Win7 / Kylin ARM64 / UOS 20 while keeping 1080p/2K displays 1:1 native; `Ultra` and
        // `Original` remain unscaled (`None`) when explicitly selected by the user.
        StreamQualityPreset::Auto => Some(if data_saver { 1080 } else { 1440 }),
        _ => data_saver.then_some(1080),
    }
}

pub fn render_remote_tab(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    if state.active_remote().is_some() && !state.remote_view_show_hub {
        render_active_viewer(state, ui);
    } else {
        render_device_hub(state, ui);
    }
}

fn os_icon_for_platform(os: &str) -> IconName {
    let lower = os.to_ascii_lowercase();
    if lower.contains("android") || lower.contains("ios") || lower.contains("harmony") {
        IconName::Smartphone
    } else if lower.contains("mac") || lower.contains("darwin") {
        IconName::Laptop
    } else if lower.contains("linux") {
        IconName::Server
    } else {
        IconName::Monitor
    }
}

fn matches_query(query: &str, fields: &[&str]) -> bool {
    let q = query.trim();
    if q.is_empty() {
        return true;
    }
    let q_lower = q.to_ascii_lowercase();
    fields
        .iter()
        .any(|f| f.to_ascii_lowercase().contains(&q_lower))
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceStatus {
    LocalSelf,
    OnlineReady,
    OnlineHostPaused,
    Offline,
}

#[cfg(feature = "cloud")]
pub fn classify_mesh_device(
    node: &MeshNodeSummary,
    is_self: bool,
    lan_peers: &[DiscoveredPeer],
) -> (DeviceStatus, Option<String>) {
    let live_lan_addr = lan_peers
        .iter()
        .find(|p| p.beacon.host_id == node.device_id)
        .map(|p| p.addr.clone());

    let status = if is_self {
        DeviceStatus::LocalSelf
    } else if live_lan_addr.is_some()
        || (node.online && (node.krp_port > 0 || !node.targets.is_empty()))
    {
        DeviceStatus::OnlineReady
    } else if node.online {
        DeviceStatus::OnlineHostPaused
    } else {
        DeviceStatus::Offline
    };
    (status, live_lan_addr)
}

#[cfg(feature = "cloud")]
fn format_last_seen_ago(last_seen_ms: u64, lang: Lang) -> String {
    if last_seen_ms == 0 {
        return lang
            .pick("暂无在线记录", "Never seen online")
            .to_owned();
    }
    let now_ms = kuku_remote::now_epoch_ms();
    let elapsed_sec = now_ms.saturating_sub(last_seen_ms) / 1000;
    if elapsed_sec < 60 {
        lang.pick("刚刚离线", "Just went offline").to_owned()
    } else if elapsed_sec < 3600 {
        let m = elapsed_sec / 60;
        if lang == Lang::ZhCn {
            format!("{m} 分钟前在线")
        } else {
            format!("{m}m ago")
        }
    } else if elapsed_sec < 86_400 {
        let h = elapsed_sec / 3600;
        if lang == Lang::ZhCn {
            format!("{h} 小时前在线")
        } else {
            format!("{h}h ago")
        }
    } else {
        let d = elapsed_sec / 86_400;
        if lang == Lang::ZhCn {
            format!("{d} 天前在线")
        } else {
            format!("{d}d ago")
        }
    }
}

fn find_connected_remote_for_device(state: &LiteAppState, device_id: &str) -> Option<String> {
    if device_id.is_empty() {
        return None;
    }
    state
        .remote_sessions
        .iter()
        .find(|s| s.host_id == device_id)
        .map(|s| s.host_id.clone())
}

fn extract_bookmark_peer_code(bm: &SavedHostBookmark) -> Option<String> {
    if let Some(code) = bm
        .peer_code
        .as_deref()
        .map(kuku_proto::normalize_peer_code)
        .filter(|c| !c.is_empty())
    {
        return Some(code);
    }
    if let Some(raw) = bm.host_id.strip_prefix("peer:") {
        let code = kuku_proto::normalize_peer_code(raw);
        if !code.is_empty() {
            return Some(code);
        }
    }
    if let Some(raw) = bm.host_id.strip_prefix("peer-") {
        let code = kuku_proto::normalize_peer_code(raw);
        if !code.is_empty() {
            return Some(code);
        }
    }
    if let Some(raw) = bm.addr.strip_prefix("peer:") {
        let raw = raw.trim();
        let code = if remote_session::is_kcremote_host_id(raw) {
            kuku_proto::derive_peer_code(raw)
        } else {
            kuku_proto::normalize_peer_code(raw)
        };
        if !code.is_empty() {
            return Some(code);
        }
    }
    None
}

fn normalize_bookmark_addr(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower
        .strip_prefix("udp://")
        .or_else(|| lower.strip_prefix("tcp://"))
        .unwrap_or(&lower)
        .trim()
        .to_owned()
}

fn find_connected_remote_for_bookmark(
    state: &LiteAppState,
    bm: &SavedHostBookmark,
) -> Option<String> {
    if let Some(id) = find_connected_remote_for_device(state, &bm.host_id) {
        return Some(id);
    }
    let bm_code = extract_bookmark_peer_code(bm);
    let bm_addr = normalize_bookmark_addr(&bm.addr);
    for s in &state.remote_sessions {
        if let Some(ref code) = bm_code {
            let active_code = kuku_proto::derive_peer_code(&s.host_id);
            if !active_code.is_empty() && *code == active_code {
                return Some(s.host_id.clone());
            }
        }
        let active_addr = normalize_bookmark_addr(&s.addr);
        if !bm_addr.is_empty() && !active_addr.is_empty() && bm_addr == active_addr {
            return Some(s.host_id.clone());
        }
    }
    None
}

#[cfg(feature = "cloud")]
/// Reusable non-clipping Mesh / Private-Cloud device row with unmistakable Online vs Offline status.
pub fn render_mesh_device_row(
    state: &mut LiteAppState,
    ui: &mut Ui<'_>,
    node: MeshNodeSummary,
    is_self: bool,
    connecting: bool,
) {
    let lang = state.lang;
    let t = ui.theme();
    let icon = os_icon_for_platform(&node.os_platform);
    let (status, live_lan_addr) = classify_mesh_device(&node, is_self, &state.lan_peers);

    let (dot_color, icon_color, row_opacity, is_surface) = match status {
        DeviceStatus::OnlineReady => (Color::hex(0x22c55e), Color::hex(0x16a34a), 1.0, true),
        DeviceStatus::LocalSelf => (t.accent, t.accent, 1.0, true),
        DeviceStatus::OnlineHostPaused => (Color::hex(0xf59e0b), Color::hex(0xd97706), 0.92, true),
        DeviceStatus::Offline => (Color::hex(0x64748b), t.muted_foreground, 0.62, false),
    };

    let subtitle = match status {
        DeviceStatus::Offline => format!(
            "{}  ·  ID {}",
            format_last_seen_ago(node.last_seen_ms, lang),
            short_id(&node.device_id)
        ),
        DeviceStatus::OnlineHostPaused => format!(
            "{}  ·  ID {}",
            lang.pick("对方已登录但未开启被控", "Signed in · Host paused"),
            short_id(&node.device_id)
        ),
        DeviceStatus::OnlineReady | DeviceStatus::LocalSelf => {
            let lan_hint = live_lan_addr
                .as_ref()
                .map(|a| format!("  ·  LAN {a}"))
                .or_else(|| node.lan_addrs.first().map(|a| format!("  ·  {a}")))
                .unwrap_or_default();
            format!("ID {}{lan_hint}", short_id(&node.device_id))
        }
    };

    let mut row = ui.row().w_fill().px(12).py(10).gap(12).items_center().rounded_md();
    row = if is_surface {
        row.bg_surface().bordered()
    } else {
        row.bg_muted()
    };
    if row_opacity < 1.0 {
        row = row.opacity(row_opacity);
    }

    row.children(|ui| {
        // Platform icon tile
        ui.row()
            .size(34, 34)
            .bg(t.muted)
            .rounded_md()
            .center()
            .children(|ui| {
                ui.icon(icon).size(18).text_color(icon_color);
            });

        // Truncated device name + status indicator + metadata
        ui.column().w_fill().min_w(0).gap(3).children(|ui| {
            ui.row().w_fill().min_w(0).gap(6).items_center().children(|ui| {
                ui.row().size(8, 8).rounded(4).bg(dot_color);
                let title_el = ui.text(&node.display_name).font_semibold();
                if status == DeviceStatus::Offline {
                    title_el.text_color(t.muted_foreground).truncate();
                } else {
                    title_el.truncate();
                }
                ui.badge(&node.os_platform);
                match status {
                    DeviceStatus::LocalSelf => {
                        ui.badge(lang.pick("本机", "This Device")).primary();
                    }
                    DeviceStatus::OnlineReady => {
                        ui.badge(lang.pick("在线", "Online")).success();
                        if live_lan_addr.is_some() {
                            ui.badge("LAN").success();
                        }
                    }
                    DeviceStatus::OnlineHostPaused => {
                        ui.badge(lang.pick("未开被控", "Host Paused")).warning();
                    }
                    DeviceStatus::Offline => {
                        ui.badge(lang.pick("离线", "Offline"));
                    }
                }
            });
            ui.text(&subtitle).text_sm().muted().mono().truncate();
        });

        // Action buttons
        ui.row().gap(6).items_center().children(|ui| {
            match status {
                DeviceStatus::LocalSelf => {
                    ui.button(lang.pick("当前本机", "Local Host"))
                        .outline()
                        .small()
                        .disabled(true);
                }
                DeviceStatus::OnlineReady => {
                    let route_override = state.device_route_overrides.get(&node.device_id).copied();
                    let is_force_relay =
                        route_override == Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay);
                    let pinned_addr = state.preferred_endpoints.get(&node.device_id).cloned();
                    let candidates = state.collect_device_endpoints(&node, None);
                    let default_port = if node.krp_port > 0 {
                        node.krp_port
                    } else {
                        kuku_proto::DEFAULT_KRP_PORT
                    };
                    let route_btn_label = if is_force_relay {
                        lang.pick("中继", "Relay").to_owned()
                    } else if let Some(ref p) = pinned_addr {
                        p.strip_suffix(&format!(":{default_port}"))
                            .unwrap_or(p.as_str())
                            .to_owned()
                    } else {
                        lang.pick("线路", "Route").to_owned()
                    };
                    let route_btn = ui
                        .button(&route_btn_label)
                        .icon(IconName::Globe)
                        .outline()
                        .small()
                        .tooltip(lang.pick(
                            "探测并切换连接 IP / 线路（默认自动探测最优）",
                            "Probe & switch connection IP / route (Auto optimal by default)",
                        ))
                        .response();
                    if route_btn.clicked() && !candidates.is_empty() {
                        let addrs = candidates.iter().map(|c| c.addr.clone()).collect();
                        state.probe_device_endpoints(node.device_id.clone(), addrs, default_port);
                    }
                    let probing = state.endpoint_probing.contains(&node.device_id);
                    let probe_results = state.endpoint_probes.get(&node.device_id).cloned().unwrap_or_default();
                    let _ = ui.popover(&route_btn).w(330).children(|ui| {
                        render_endpoint_popover_body(
                            state,
                            &node,
                            &candidates,
                            &probe_results,
                            probing,
                            default_port,
                            pinned_addr.as_deref(),
                            is_force_relay,
                            false,
                            None,
                            ui,
                        );
                    });

                    let row_key = format!("mesh:{}", node.device_id);
                    let row_connecting = state.is_connecting_target(&row_key);
                    let matched_host_id =
                        find_connected_remote_for_device(state, &node.device_id);
                    let is_active_here = matched_host_id.is_some();
                    let is_current_tab = matched_host_id.as_deref()
                        == state.active_remote_host_id.as_deref()
                        && is_active_here;
                    let btn_label = if is_current_tab {
                        lang.pick("返回远控", "Resume")
                    } else if is_active_here {
                        lang.pick("切换画面", "Switch")
                    } else {
                        lang.pick("连接控制", "Connect")
                    };
                    let btn_icon = if is_active_here {
                        IconName::Monitor
                    } else {
                        IconName::Play
                    };
                    if ui
                        .button(btn_label)
                        .icon(btn_icon)
                        .primary()
                        .small()
                        .loading(!is_active_here && row_connecting)
                        .disabled(!is_active_here && connecting && !row_connecting)
                        .clicked()
                    {
                        if let Some(hid) = matched_host_id {
                            state.switch_active_remote(&hid);
                        } else if !connecting {
                            if let Some(addr) = live_lan_addr.clone()
                                && !node.online
                            {
                                state.connect_direct_addr_with_key(addr, None, row_key);
                            } else {
                                state.connect_mesh_node(node.clone());
                            }
                        }
                    }
                }
                DeviceStatus::OnlineHostPaused => {
                    ui.button(lang.pick("未开被控", "Paused"))
                        .outline()
                        .small()
                        .disabled(true);
                }
                DeviceStatus::Offline => {
                    if node.is_wol_ready() {
                        let waking = state.is_busy("wake_device");
                        if ui
                            .button(lang.pick("远程开机 (WoL)", "Wake (WoL)"))
                            .icon(IconName::Power)
                            .outline()
                            .small()
                            .loading(waking)
                            .clicked()
                            && !waking
                        {
                            let b = Arc::clone(&state.backend);
                            let did = node.device_id.clone();
                            let macs = node.wol_macs.clone();
                            let bcasts = node.wol_broadcast_addrs.clone();
                            state.set_busy("wake_device", true);
                            state.spawn_backend(async move {
                                LiteMsg::WakeDeviceResult(
                                    kuku_remote_backend::ops::wake_remote_device(
                                        &b,
                                        did,
                                        Some(macs),
                                        Some(bcasts),
                                    )
                                    .await,
                                )
                            });
                        }
                    } else {
                        ui.button(lang.pick("设备离线", "Offline"))
                            .outline()
                            .small()
                            .disabled(true);
                    }
                }
            }

            let rename_btn = ui
                .button(lang.pick("改名", "Rename"))
                .outline()
                .small()
                .tooltip(lang.pick(
                    "修改设备名称（全体同步生效）",
                    "Rename device (synced across all clients)",
                ))
                .response();
            if rename_btn.clicked() {
                state.rename_device_target_id = Some(node.device_id.clone());
                state.rename_device_input = node.display_name.clone();
            }
            let rename_did = node.device_id.clone();
            let rename_orig = node.display_name.clone();
            let _ = ui.popover(&rename_btn).w(300).children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.text(lang.pick("修改设备名称（全体同步）", "Rename Device (Global Sync)"))
                        .font_semibold()
                        .text_sm();
                    ui.text(lang.pick(
                        "保存后同步至本账号所有客户端与该设备本机，换机或重新登录无需再命名",
                        "Synced to all clients under your account and the host itself",
                    ))
                    .text_sm()
                    .muted();
                    if state.rename_device_target_id.as_deref() != Some(rename_did.as_str()) {
                        state.rename_device_target_id = Some(rename_did.clone());
                        state.rename_device_input = rename_orig.clone();
                    }
                    ui.text_input(&mut state.rename_device_input)
                        .placeholder(lang.pick("输入设备名称（最多 48 字）", "Enter device name (max 48)"))
                        .w_fill();
                    let renaming = state.is_busy("rename_device");
                    let trimmed = state.rename_device_input.trim().to_owned();
                    let can_save = !renaming && !trimmed.is_empty() && trimmed != rename_orig.trim();
                    ui.row().w_fill().gap(6).items_center().children(|ui| {
                        ui.spacer();
                        if ui
                            .button(lang.pick("保存名称", "Save Name"))
                            .primary()
                            .small()
                            .loading(renaming)
                            .disabled(!can_save)
                            .clicked()
                            && can_save
                        {
                            let b = Arc::clone(&state.backend);
                            let did = rename_did.clone();
                            let next_name = trimmed.clone();
                            state.set_busy("rename_device", true);
                            state.spawn_backend(async move {
                                LiteMsg::MeshDeviceRenamed(
                                    ops::rename_mesh_device(did, next_name, &b).await,
                                )
                            });
                        }
                    });
                });
            });

            if ui
                .button(lang.pick("复制ID", "Copy ID"))
                .icon(IconName::Copy)
                .icon_only()
                .tooltip(lang.pick("复制完整设备 ID", "Copy full Device ID"))
                .outline()
                .small()
                .clicked()
            {
                ui.copy_text(&node.device_id);
                state.toast(lang.pick("已复制设备 ID", "Device ID copied"), false);
            }
        });
    });
}

/// Renders a list of mesh devices partitioned cleanly into Online and Offline groups.
#[cfg(feature = "cloud")]
pub fn render_grouped_mesh_devices(
    state: &mut LiteAppState,
    ui: &mut Ui<'_>,
    nodes: Vec<MeshNodeSummary>,
    connecting: bool,
) {
    let lang = state.lang;
    let self_id = state.backend.device_id.clone();

    let mut online_nodes = Vec::new();
    let mut offline_nodes = Vec::new();
    for node in nodes {
        let is_self = node.device_id == self_id;
        let (status, _) = classify_mesh_device(&node, is_self, &state.lan_peers);
        if matches!(status, DeviceStatus::Offline) {
            offline_nodes.push((node, is_self));
        } else {
            online_nodes.push((node, is_self));
        }
    }

    let has_online = !online_nodes.is_empty();
    if has_online {
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            ui.row().size(8, 8).rounded(4).bg(Color::hex(0x22c55e));
            ui.text(format!(
                "{} ({})",
                lang.pick("在线设备", "Online Devices"),
                online_nodes.len()
            ))
            .text_sm()
            .font_semibold();
        });
        for (node, is_self) in online_nodes {
            render_mesh_device_row(state, ui, node, is_self, connecting);
        }
    }

    if !offline_nodes.is_empty() {
        if has_online {
            ui.separator();
        }
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            ui.row().size(8, 8).rounded(4).bg(Color::hex(0x64748b));
            ui.text(format!(
                "{} ({})",
                lang.pick("离线设备", "Offline Devices"),
                offline_nodes.len()
            ))
            .text_sm()
            .muted()
            .font_semibold();
        });
        for (node, is_self) in offline_nodes {
            render_mesh_device_row(state, ui, node, is_self, connecting);
        }
    }
}

#[cfg(feature = "cloud")]
fn render_quick_relay_bar(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let theme = ui.theme();
    let probing = state.is_busy("relay_probe");
    let effective_sh_id = state.effective_self_hosted_relay_id();
    let has_sh_or_private = !state.self_hosted_relays.is_empty();

    #[cfg(feature = "cloud")]
    let mut opts: Vec<(String, String)> = vec![(
        "official:".to_owned(),
        lang.pick("官方中继 · 自动选优", "Official · Auto Best")
            .to_owned(),
    )];
    #[cfg(not(feature = "cloud"))]
    let mut opts: Vec<(String, String)> = vec![(
        "official:".to_owned(),
        lang.pick("自动选择自建/直连", "Auto (Self-Hosted / Direct)")
            .to_owned(),
    )];
    #[cfg(feature = "cloud")]
    for node in &state.official_relays {
        let rtt_txt = match state.relay_rtts.get(&node.node_id) {
            Some(Some(ms)) => format!(" · {ms} ms"),
            Some(None) => format!(" · {}", lang.pick("超时", "Timeout")),
            None => String::new(),
        };
        opts.push((
            format!("official:{}", node.node_id),
            format!(
                "{}: {} ({}){rtt_txt}",
                lang.pick("官方", "Official"),
                node.display_name,
                node.region
            ),
        ));
    }
    for sh in &state.self_hosted_relays {
        let rtt_txt = match state.relay_rtts.get(&sh.id) {
            Some(Some(ms)) => format!(" · {ms} ms"),
            Some(None) => format!(" · {}", lang.pick("超时", "Timeout")),
            None => String::new(),
        };
        opts.push((
            format!("sh:{}", sh.id),
            format!("{}: {}{rtt_txt}", lang.pick("自建", "Self-Hosted"), sh.name),
        ));
    }

    let current_val = if !effective_sh_id.is_empty()
        && effective_sh_id != kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID
    {
        format!("sh:{effective_sh_id}")
    } else if !state.preferred_official_relay_id.is_empty() {
        let val = format!("official:{}", state.preferred_official_relay_id);
        if !opts.iter().any(|(k, _)| k == &val) {
            opts.push((
                val.clone(),
                format!(
                    "{}: {}",
                    lang.pick("官方", "Official"),
                    state.preferred_official_relay_id
                ),
            ));
        }
        val
    } else {
        "official:".to_owned()
    };

    let mut picked = current_val;
    ui.row()
        .w_fill()
        .px(10)
        .py(6)
        .gap(8)
        .bg_muted()
        .rounded_md()
        .items_center()
        .flex_wrap()
        .children(|ui| {
            ui.icon(IconName::Globe).size(15).text_color(theme.accent);
            ui.text(lang.pick("中继节点", "Relay Node"))
                .text_sm()
                .font_semibold();
            if ui.select(&mut picked, &opts).changed() {
                if let Some(sh_id) = picked.strip_prefix("sh:") {
                    state.select_preferred_self_hosted_relay(sh_id.to_owned());
                } else if let Some(off_id) = picked.strip_prefix("official:") {
                    if has_sh_or_private {
                        state.select_preferred_self_hosted_relay(
                            kuku_remote::OFFICIAL_RELAY_OVERRIDE_ID.to_owned(),
                        );
                    }
                    state.select_preferred_official_relay(off_id.to_owned());
                }
            }
            ui.spacer();
            if ui
                .button(lang.pick("测速", "Ping"))
                .icon(IconName::Zap)
                .outline()
                .small()
                .loading(probing)
                .clicked()
            {
                state.probe_all_relay_rtts();
            }
            if ui
                .button(lang.pick("中继设置", "Relay Settings"))
                .outline()
                .small()
                .clicked()
            {
                state.tab = Tab::Relay;
            }
        });
}

fn render_device_hub(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let backend = Arc::clone(&state.backend);
    #[cfg(feature = "readme-demo")]
    let is_demo = state.demo_active;
    #[cfg(not(feature = "readme-demo"))]
    let is_demo = false;
    if !is_demo {
        state.bookmarks = ops::list_bookmarks(&backend);
    }
    let connecting = state.is_busy("remote_connect");
    let theme = ui.theme();

    ui.column().w_fill().gap(14).children(|ui| {
        // Active Sessions Banner when returning to Device Hub without disconnecting
        if state.has_any_remote() {
            let active_hid = state
                .active_remote()
                .map(|s| s.host_id.clone())
                .unwrap_or_default();
            let sessions_meta: Vec<(String, String, String, &'static str, u32, bool, bool)> = state
                .remote_sessions
                .iter()
                .map(|s| {
                    (
                        s.host_id.clone(),
                        s.host_name.clone(),
                        s.host_platform.clone(),
                        s.transport_label(),
                        s.client.live_rtt_ms(),
                        s.host_id == active_hid,
                        s.is_hibernated(),
                    )
                })
                .collect();
            let mut switch_to: Option<String> = None;
            let mut disconnect_one: Option<String> = None;
            let mut disconnect_all = false;
            let sess_count = sessions_meta.len();
            ui.card().w_fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.row()
                        .w_fill()
                        .gap(8)
                        .items_center()
                        .flex_wrap()
                        .children(|ui| {
                            ui.icon(IconName::Monitor)
                                .size(16)
                                .text_color(theme.accent);
                            ui.text(format!(
                                "{} ({sess_count})",
                                lang.pick("已连接远程桌面", "Active Remote Sessions")
                            ))
                            .font_semibold();
                            ui.spacer();
                            if sess_count > 1
                                && ui
                                    .button(lang.pick("全部断开", "Disconnect All"))
                                    .icon(IconName::Close)
                                    .danger()
                                    .outline()
                                    .small()
                                    .clicked()
                            {
                                disconnect_all = true;
                            }
                        });

                    for (hid, host_name, host_platform, transport_lbl, live_rtt, is_cur, is_hib) in
                        &sessions_meta
                    {
                        ui.row()
                            .w_fill()
                            .gap(8)
                            .items_center()
                            .flex_wrap()
                            .children(|ui| {
                                ui.column()
                                    .w(8)
                                    .h(8)
                                    .rounded_full()
                                    .bg(Color::hex(0x22c55e));
                                ui.column().w_fill().min_w(0).gap(1).children(|ui| {
                                    ui.row().gap(6).items_center().flex_wrap().children(|ui| {
                                        ui.text(format!("{host_name} [{host_platform}]"))
                                            .font_semibold()
                                            .truncate();
                                        if *is_cur {
                                            ui.badge(lang.pick("当前", "Active")).primary();
                                        } else if *is_hib {
                                            ui.badge(lang.pick("后台休眠", "Hibernated"));
                                        }
                                    });
                                    ui.text(format!("{transport_lbl} · {live_rtt} ms"))
                                        .text_sm()
                                        .muted()
                                        .truncate();
                                });
                                if ui
                                    .button(if *is_cur {
                                        lang.pick("返回远控", "Resume")
                                    } else {
                                        lang.pick("切换画面", "Switch")
                                    })
                                    .icon(IconName::Monitor)
                                    .primary()
                                    .small()
                                    .clicked()
                                {
                                    switch_to = Some(hid.clone());
                                }
                                if ui
                                    .button(lang.pick("断开", "Disconnect"))
                                    .icon(IconName::Close)
                                    .danger()
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    disconnect_one = Some(hid.clone());
                                }
                            });
                    }

                    let perf_tip = lang.pick(
                        "提示：后台标签会自动休眠视频软解以节省资源；ARM 或低配 CPU 纯软解可能存在性能瓶颈，不建议同时开启过多桌面。",
                        "Tip: Background tabs hibernate decoding to save CPU. Software decoding on ARM or low-end CPUs may bottleneck; avoid opening too many sessions at once.",
                    );
                    if sess_count >= 3 {
                        ui.badge(perf_tip).warning();
                    } else {
                        ui.text(perf_tip).text_sm().muted();
                    }
                });
            });
            if disconnect_all {
                state.shutdown_all_remotes();
                state.toast(
                    lang.pick("已断开全部远程控制", "Disconnected all sessions"),
                    false,
                );
            } else if let Some(hid) = disconnect_one {
                state.disconnect_remote_session(&hid);
                state.toast(lang.pick("已断开远程控制", "Disconnected"), false);
            } else if let Some(hid) = switch_to {
                state.switch_active_remote(&hid);
            }
        }

        // Inline Failure / Timeout Switch-IP Retry Card (Option 1a)
        if let Some(ctx) = state.failed_connect_ctx.clone() {
            let candidates = state.collect_device_endpoints(&ctx.node, None);
            let default_port = if ctx.node.krp_port > 0 {
                ctx.node.krp_port
            } else {
                kuku_proto::DEFAULT_KRP_PORT
            };
            let probing = state.endpoint_probing.contains(&ctx.node.device_id);
            let probes = state
                .endpoint_probes
                .get(&ctx.node.device_id)
                .cloned()
                .unwrap_or_default();
            let mut dismiss = false;
            ui.card().w_fill().children(|ui| {
                ui.column().w_fill().gap(8).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.icon(IconName::Warning)
                            .size(18)
                            .text_color(Color::hex(0xf59e0b));
                        ui.heading(if ctx.failed_pinned_addr.is_some() {
                            if lang == Lang::ZhCn {
                                format!("指定地址连接「{}」失败", ctx.node.display_name)
                            } else {
                                format!("Pinned address failed for {}", ctx.node.display_name)
                            }
                        } else if lang == Lang::ZhCn {
                            format!("连接「{}」失败 — 换条线路试试", ctx.node.display_name)
                        } else {
                            format!("Failed to connect to {} — Try another route", ctx.node.display_name)
                        });
                        ui.spacer();
                        if ui
                            .button(lang.pick("测速", "Probe"))
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .loading(probing)
                            .clicked()
                        {
                            let addrs = candidates.iter().map(|c| c.addr.clone()).collect();
                            state.probe_device_endpoints(
                                ctx.node.device_id.clone(),
                                addrs,
                                default_port,
                            );
                        }
                        if ui
                            .button(lang.pick("关闭", "Dismiss"))
                            .icon(IconName::Close)
                            .icon_only()
                            .outline()
                            .small()
                            .clicked()
                        {
                            dismiss = true;
                        }
                    });
                    ui.text(&ctx.error).text_sm().muted();
                    ui.row().w_fill().gap(6).flex_wrap().items_center().children(|ui| {
                        if ctx.failed_pinned_addr.is_some() {
                            if ui
                                .button(lang.pick(
                                    "一键切回自动探测最优并重试",
                                    "Switch back to Auto Optimal & Retry",
                                ))
                                .icon(IconName::Refresh)
                                .primary()
                                .small()
                                .disabled(connecting)
                                .clicked()
                            {
                                state.set_preferred_endpoint(&ctx.node.device_id, None);
                                state.set_device_route_override(&ctx.node.device_id, None);
                                state.failed_connect_ctx = None;
                                state.connect_mesh_node_with_options(
                                    ctx.node.clone(),
                                    Some(None),
                                    Some(None),
                                );
                            }
                        } else if ui
                            .button(lang.pick("自动探测重试", "Retry Auto Optimal"))
                            .primary()
                            .small()
                            .disabled(connecting)
                            .clicked()
                        {
                            state.failed_connect_ctx = None;
                            state.connect_mesh_node_with_options(
                                ctx.node.clone(),
                                Some(None),
                                Some(None),
                            );
                        }

                        if ui
                            .button(lang.pick("强制中继重试", "Retry via Relay"))
                            .outline()
                            .small()
                            .disabled(connecting)
                            .clicked()
                        {
                            state.failed_connect_ctx = None;
                            state.connect_mesh_node_with_options(
                                ctx.node.clone(),
                                Some(Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay)),
                                Some(None),
                            );
                        }
                    });
                    if !candidates.is_empty() {
                        ui.row().w_fill().gap(6).flex_wrap().children(|ui| {
                            for cand in &candidates {
                                let probe = probes
                                    .iter()
                                    .find(|p| p.addr.eq_ignore_ascii_case(&cand.addr));
                                let rtt_suffix = if probing && probe.is_none() {
                                    " …".to_owned()
                                } else if let Some(p) = probe {
                                    if p.reachable {
                                        format!(" · {}ms", p.rtt_ms.unwrap_or(1))
                                    } else {
                                        lang.pick(" · 超时", " · timeout").to_owned()
                                    }
                                } else {
                                    String::new()
                                };
                                let label = format!(
                                    "[{}] {}{}",
                                    cand.kind_label, cand.display_addr, rtt_suffix
                                );
                                if ui
                                    .button(&label)
                                    .outline()
                                    .small()
                                    .disabled(connecting)
                                    .clicked()
                                {
                                    state.failed_connect_ctx = None;
                                    state.connect_mesh_node_with_options(
                                        ctx.node.clone(),
                                        Some(Some(
                                            kuku_remote::p2p_config::ConnectionRouteMode::P2pFirst,
                                        )),
                                        Some(Some(cand.addr.clone())),
                                    );
                                }
                            }
                        });
                    }
                });
            });
            if dismiss {
                state.failed_connect_ctx = None;
            }
        }

        // Card 1: Quick Remote Connect (Direct IP:Port or Self-Hosted Relay Peer Code)
        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Zap).size(18).text_color(theme.accent);
                    ui.heading(lang.pick("快速发起控制", "Quick Connect"));
                    ui.spacer();
                    ui.segmented(&mut state.connect_mode)
                        .small()
                        .children(|g| {
                            g.item(ConnectMode::Direct, lang.pick("IP 直连", "Direct IP"))
                                .icon(IconName::Link);
                            g.item(ConnectMode::Relay, lang.pick("对方识别码", "Peer ID"))
                                .icon(IconName::Globe);
                        });
                });

                match state.connect_mode {
                    ConnectMode::Direct => {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text_input(&mut state.direct_addr_input)
                                .icon(IconName::Link)
                                .placeholder(lang.pick(
                                    "192.168.1.100:19850 或 9位识别码 / kcremote-*",
                                    "192.168.1.100:19850 or Peer ID",
                                ))
                                .w_fill();
                            ui.text_input(&mut state.direct_pin_input)
                                .placeholder(lang.pick("安全码 (可选)", "PIN (opt)"))
                                .password()
                                .revealable()
                                .w(165);
                            let qc_connecting = state.is_connecting_target("quick:direct");
                            if ui
                                .button(lang.pick("连接控制", "Connect"))
                                .icon(IconName::Play)
                                .primary()
                                .loading(qc_connecting)
                                .disabled(connecting && !qc_connecting)
                                .clicked()
                                && !connecting
                            {
                                let addr = state.direct_addr_input.trim().to_owned();
                                if !is_demo && remote_session::is_quick_connect_peer_input(&addr) {
                                    let pin = (!state.direct_pin_input.trim().is_empty())
                                        .then(|| state.direct_pin_input.trim().to_owned());
                                    let preferred_official = (!state
                                        .preferred_official_relay_id
                                        .trim()
                                        .is_empty())
                                    .then(|| {
                                        state.preferred_official_relay_id.trim().to_owned()
                                    });
                                    let b = Arc::clone(&backend);
                                    let ui_port = Arc::clone(&state.ui_port);
                                    let tx = state.tx.clone();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "lite.remote",
                                        &format!(
                                            "quick_connect routed to peer_id target={addr}"
                                        ),
                                    );
                                    state.begin_remote_connect("quick:direct");
                                    state.spawn_backend(async move {
                                        LiteMsg::RemoteConnected(
                                            remote_session::connect_quick_peer_id(
                                                addr,
                                                pin,
                                                preferred_official,
                                                b,
                                                ui_port,
                                                tx,
                                            )
                                            .await,
                                        )
                                    });
                                } else {
                                    state.connect_direct_addr_with_key(
                                        addr,
                                        None,
                                        "quick:direct".to_owned(),
                                    );
                                }
                            }
                            if ui
                                .button(lang.pick("收藏", "Save"))
                                .icon(IconName::Bookmark)
                                .icon_only()
                                .tooltip(lang.pick("保存为常用书签", "Save as bookmark"))
                                .outline()
                                .clicked()
                            {
                                let addr = state.direct_addr_input.trim().to_owned();
                                if !addr.is_empty() {
                                    let pin = (!state.direct_pin_input.trim().is_empty())
                                        .then(|| state.direct_pin_input.trim().to_owned());
                                    let (bm_host_id, bm_addr, bm_peer_code) =
                                        if remote_session::is_quick_connect_peer_input(&addr) {
                                            let is_hid =
                                                remote_session::is_kcremote_host_id(&addr);
                                            let code = if is_hid {
                                                kuku_proto::derive_peer_code(&addr)
                                            } else {
                                                kuku_proto::normalize_peer_code(&addr)
                                            };
                                            let hid = if is_hid {
                                                addr.clone()
                                            } else {
                                                format!("peer-{code}")
                                            };
                                            (hid, format!("peer:{addr}"), Some(code))
                                        } else {
                                            (format!("direct-{addr}"), addr.clone(), None)
                                        };
                                    if !state.bookmarks.iter().any(|b| b.addr == bm_addr) {
                                        let bm = SavedHostBookmark {
                                            host_id: bm_host_id,
                                            host_name: addr.clone(),
                                            addr: bm_addr,
                                            security_pin: pin,
                                            host_identity_pubkey_hex: None,
                                            peer_code: bm_peer_code,
                                            ..Default::default()
                                        };
                                        match ops::upsert_bookmark(bm, &backend) {
                                            Ok(list) => {
                                                state.bookmarks = list;
                                                state.toast(
                                                    lang.pick("已保存至常用主机", "Bookmark saved"),
                                                    false,
                                                );
                                            }
                                            Err(err) => state.toast(err, true),
                                        }
                                    }
                                }
                            }
                        });
                    }
                    ConnectMode::Relay => {
                        let relays = state.self_hosted_relays.clone();
                        let mut relay_opts: Vec<(usize, String)> = vec![(
                            0,
                            lang.pick("官方云端 / 自动寻址", "Official Cloud / Auto")
                                .to_owned(),
                        )];
                        for (i, r) in relays.iter().enumerate() {
                            relay_opts.push((i + 1, format!("{} ({})", r.name, r.ws_url)));
                        }
                        if state.selected_relay_idx >= relay_opts.len() {
                            state.selected_relay_idx = 0;
                        }
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.select(&mut state.selected_relay_idx, &relay_opts);
                            ui.text_input(&mut state.peer_code_input)
                                .placeholder(lang.pick(
                                    "输入 9 位识别码 / kcremote-*",
                                    "9-digit Peer ID / kcremote-*",
                                ))
                                .w_fill();
                            ui.text_input(&mut state.direct_pin_input)
                                .placeholder(lang.pick("安全码 (可选)", "PIN (opt)"))
                                .password()
                                .revealable()
                                .w(150);
                            let qr_connecting = state.is_connecting_target("quick:relay");
                            if ui
                                .button(lang.pick("连接控制", "Connect"))
                                .icon(IconName::Play)
                                .primary()
                                .loading(qr_connecting)
                                .disabled(connecting && !qr_connecting)
                                .clicked()
                                && !connecting
                            {
                                let code = state.peer_code_input.trim().to_owned();
                                let pin = (!state.direct_pin_input.trim().is_empty())
                                    .then(|| state.direct_pin_input.trim().to_owned());
                                let b = Arc::clone(&backend);
                                let ui_port = Arc::clone(&state.ui_port);
                                let tx = state.tx.clone();
                                if state.selected_relay_idx == 0 {
                                    let preferred_official = (!state
                                        .preferred_official_relay_id
                                        .trim()
                                        .is_empty())
                                    .then(|| {
                                        state.preferred_official_relay_id.trim().to_owned()
                                    });
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "lite.remote",
                                        &format!(
                                            "connect_quick_peer_id start target={code}"
                                        ),
                                    );
                                    state.begin_remote_connect("quick:relay");
                                    state.spawn_backend(async move {
                                        LiteMsg::RemoteConnected(
                                            remote_session::connect_quick_peer_id(
                                                code,
                                                pin,
                                                preferred_official,
                                                b,
                                                ui_port,
                                                tx,
                                            )
                                            .await,
                                        )
                                    });
                                } else {
                                    let relay = relays[state.selected_relay_idx - 1].clone();
                                    kuku_proto::record_diag(
                                        kuku_proto::DiagLevel::Info,
                                        "lite.remote",
                                        &format!(
                                            "connect_self_hosted_peer start relay={} code={code}",
                                            relay.name,
                                        ),
                                    );
                                    state.begin_remote_connect("quick:relay");
                                    state.spawn_backend(async move {
                                        LiteMsg::RemoteConnected(
                                            remote_session::connect_self_hosted_peer(
                                                relay, code, pin, b, ui_port, tx,
                                            )
                                            .await,
                                        )
                                    });
                                }
                            }
                        });
                        if relays.is_empty() && !state.account.signed_in {
                            ui.row()
                                .w_fill()
                                .px(10)
                                .py(6)
                                .gap(8)
                                .items_center()
                                .bg_muted()
                                .rounded_md()
                                .children(|ui| {
                                    ui.column().w_fill().min_w(0).children(|ui| {
                                        #[cfg(feature = "cloud")]
                                        let hint = lang.pick(
                                            "未登录官方账号时仅可搜索局域网识别码；登录账号或配置自建中继后可跨网连接。",
                                            "Signed out: Peer ID lookup falls back to LAN only. Sign in or add a self-hosted relay for WAN access.",
                                        );
                                        #[cfg(not(feature = "cloud"))]
                                        let hint = lang.pick(
                                            "尚未配置自建中继：识别码连接当前仅搜索局域网主机，添加自建中继后可跨网连接。",
                                            "No self-hosted relay configured: Peer ID lookup searches LAN only. Add a self-hosted relay for WAN access.",
                                        );
                                        ui.text(hint).text_sm().muted().truncate();
                                    });
                                    #[cfg(feature = "cloud")]
                                    if ui
                                        .button(lang.pick("去登录", "Sign In"))
                                        .outline()
                                        .small()
                                        .clicked()
                                    {
                                        state.tab = Tab::Account;
                                    }
                                    if ui
                                        .button(lang.pick("配置中继", "Relays"))
                                        .outline()
                                        .small()
                                        .clicked()
                                    {
                                        state.tab = Tab::Relay;
                                    }
                                });
                        }
                    }
                }
            });
        });

        // Search & online filter bar
        ui.row().w_fill().gap(8).items_center().children(|ui| {
            ui.text_input(&mut state.device_search_input)
                .icon(IconName::Search)
                .clearable()
                .placeholder(lang.pick(
                    "筛选设备名称、系统、IP 或识别码...",
                    "Filter devices by name, OS, IP, or ID...",
                ))
                .w_fill();
            #[cfg(feature = "cloud")]
            ui.segmented(&mut state.device_filter)
                .small()
                .children(|g| {
                    g.item(DeviceFilter::All, lang.pick("全部设备", "All"));
                    g.item(DeviceFilter::Online, lang.pick("仅在线", "Online"));
                });
        });

        let query = state.device_search_input.clone();
        #[cfg(feature = "cloud")]
        {
            // Card 2: Account Cloud Devices
            let mut cloud_devices = state.mesh_nodes.clone();
            cloud_devices.sort_by(|a, b| {
                let a_self = a.device_id == backend.device_id;
                let b_self = b.device_id == backend.device_id;
                let (a_st, _) = classify_mesh_device(a, a_self, &state.lan_peers);
                let (b_st, _) = classify_mesh_device(b, b_self, &state.lan_peers);
                let tier = |s: DeviceStatus| match s {
                    DeviceStatus::OnlineReady => 0u8,
                    DeviceStatus::LocalSelf => 1u8,
                    DeviceStatus::OnlineHostPaused => 2u8,
                    DeviceStatus::Offline => 3u8,
                };
                tier(a_st)
                    .cmp(&tier(b_st))
                    .then_with(|| b.last_seen_ms.cmp(&a.last_seen_ms))
                    .then_with(|| a.display_name.cmp(&b.display_name))
            });

            let online_only = state.device_filter == DeviceFilter::Online;
            let filtered_cloud: Vec<MeshNodeSummary> = cloud_devices
                .iter()
                .filter(|n| {
                    if !online_only {
                        return true;
                    }
                    let is_self = n.device_id == backend.device_id;
                    let (st, _) = classify_mesh_device(n, is_self, &state.lan_peers);
                    !matches!(st, DeviceStatus::Offline)
                })
                .filter(|n| {
                    matches_query(
                        &query,
                        &[
                            &n.display_name,
                            &n.os_platform,
                            &n.device_id,
                            &n.lan_addrs.join(" "),
                        ],
                    )
                })
                .cloned()
                .collect();

            ui.card().w_fill().children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.icon(IconName::Cloud).size(18).text_color(theme.accent);
                        ui.heading(format!(
                            "{} ({})",
                            lang.pick("账号名下设备", "Account Devices"),
                            filtered_cloud.len()
                        ));
                        ui.spacer();
                        if !state.account.signed_in
                            && ui
                                .button(lang.pick("登录同步设备", "Sign In"))
                                .icon(IconName::LogIn)
                                .outline()
                                .small()
                                .clicked()
                        {
                            state.tab = Tab::Account;
                        }
                        if ui
                            .button(lang.pick("刷新", "Refresh"))
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .clicked()
                        {
                            state.refresh_devices();
                        }
                    });
                    render_quick_relay_bar(state, ui);

                    if cloud_devices.is_empty() {
                        ui.column()
                            .w_fill()
                            .py(18)
                            .gap(8)
                            .items_center()
                            .children(|ui| {
                                ui.icon(IconName::Monitor)
                                    .size(28)
                                    .text_color(theme.muted_foreground);
                                ui.text(if state.account.signed_in {
                                    lang.pick("当前账号下暂无远控设备", "No devices in this account yet")
                                } else {
                                    lang.pick(
                                        "尚未登录账号，登录后可一键连接名下所有设备",
                                        "Sign in to sync and connect your devices in one click",
                                    )
                                })
                                .font_medium();
                                ui.text(lang.pick(
                                    "也可以使用上方「快速发起控制」或下方「局域网发现」进行直连。",
                                    "You can also connect directly via Quick Connect above or LAN discovery below.",
                                ))
                                .text_sm()
                                .muted();
                                ui.row().gap(8).children(|ui| {
                                    if !state.account.signed_in
                                        && ui
                                            .button(lang.pick("前往登录账号", "Go to Account"))
                                            .icon(IconName::LogIn)
                                            .primary()
                                            .small()
                                            .clicked()
                                    {
                                        state.tab = Tab::Account;
                                    }
                                    if ui
                                        .button(lang.pick("扫描局域网设备", "Scan LAN"))
                                        .icon(IconName::Wifi)
                                        .outline()
                                        .small()
                                        .clicked()
                                    {
                                        state.scan_lan();
                                    }
                                });
                            });
                    } else if filtered_cloud.is_empty() {
                        ui.text(lang.pick(
                            "没有符合筛选条件的设备，请清空搜索词或切换为「全部设备」。",
                            "No devices match your current search or filter.",
                        ))
                        .text_sm()
                        .muted();
                    } else {
                        render_grouped_mesh_devices(state, ui, filtered_cloud, connecting);
                    }
                });
            });
        }

        // Card 3: LAN Discovered Devices
        let filtered_lan: Vec<_> = state
            .lan_peers
            .iter()
            .filter(|p| {
                matches_query(
                    &query,
                    &[&p.beacon.host_name, &p.beacon.platform, &p.addr, &p.beacon.host_id],
                )
            })
            .cloned()
            .collect();

        ui.card().w_fill().children(|ui| {
            ui.column().w_fill().gap(10).children(|ui| {
                ui.row().w_fill().gap(8).items_center().children(|ui| {
                    ui.icon(IconName::Wifi).size(18).text_color(theme.success);
                    ui.heading(format!(
                        "{} ({})",
                        lang.pick("局域网发现设备", "LAN Discovered Hosts"),
                        filtered_lan.len()
                    ));
                    ui.spacer();
                    if ui
                        .button(lang.pick("扫描局域网", "Scan LAN"))
                        .icon(IconName::Wifi)
                        .outline()
                        .small()
                        .clicked()
                    {
                        state.scan_lan();
                    }
                });

                if filtered_lan.is_empty() {
                    ui.text(lang.pick(
                        "暂未发现同局域网内正在监听的 KuKu 被控端。",
                        "No active KuKu hosts detected on the local network yet.",
                    ))
                    .text_sm()
                    .muted();
                } else {
                    for peer in filtered_lan {
                        let t = ui.theme();
                        let icon = os_icon_for_platform(&peer.beacon.platform);
                        ui.row()
                            .w_fill()
                            .px(12)
                            .py(10)
                            .gap(12)
                            .items_center()
                            .bg_muted()
                            .rounded_md()
                            .children(|ui| {
                                ui.row()
                                    .size(34, 34)
                                    .bg_surface()
                                    .bordered()
                                    .rounded_md()
                                    .center()
                                    .children(|ui| {
                                        ui.icon(icon).size(18).text_color(t.success);
                                    });
                                ui.column().w_fill().min_w(0).gap(3).children(|ui| {
                                    ui.row().w_fill().min_w(0).gap(6).items_center().children(
                                        |ui| {
                                            ui.text(&peer.beacon.host_name)
                                                .font_semibold()
                                                .truncate();
                                            ui.badge(&peer.beacon.platform);
                                            ui.badge("LAN").success();
                                        },
                                    );
                                    ui.text(format!(
                                        "{}  ·  ID {}",
                                        peer.addr,
                                        short_id(&peer.beacon.host_id)
                                    ))
                                    .text_sm()
                                    .muted()
                                    .mono()
                                    .truncate();
                                });
                                ui.row().gap(6).items_center().children(|ui| {
                                    let row_key = format!("lan:{}", peer.addr);
                                    let row_connecting = state.is_connecting_target(&row_key);
                                    let matched_host_id = find_connected_remote_for_device(
                                        state,
                                        &peer.beacon.host_id,
                                    );
                                    let is_active_here = matched_host_id.is_some();
                                    let is_current_tab = matched_host_id.as_deref()
                                        == state.active_remote_host_id.as_deref()
                                        && is_active_here;
                                    let btn_label = if is_current_tab {
                                        lang.pick("返回远控", "Resume")
                                    } else if is_active_here {
                                        lang.pick("切换画面", "Switch")
                                    } else {
                                        lang.pick("局域网连接", "Connect")
                                    };
                                    let btn_icon = if is_active_here {
                                        IconName::Monitor
                                    } else {
                                        IconName::Play
                                    };
                                    if ui
                                        .button(btn_label)
                                        .icon(btn_icon)
                                        .primary()
                                        .small()
                                        .loading(!is_active_here && row_connecting)
                                        .disabled(!is_active_here && connecting && !row_connecting)
                                        .clicked()
                                    {
                                        if let Some(hid) = matched_host_id {
                                            state.switch_active_remote(&hid);
                                        } else if !connecting {
                                            state.connect_direct_addr_with_key(
                                                peer.addr.clone(),
                                                None,
                                                row_key,
                                            );
                                        }
                                    }
                                    if ui
                                        .button(lang.pick("收藏", "Bookmark"))
                                        .icon(IconName::Bookmark)
                                        .icon_only()
                                        .tooltip(lang.pick("收藏到常用主机", "Save bookmark"))
                                        .outline()
                                        .small()
                                        .clicked()
                                        && !state.bookmarks.iter().any(|b| b.addr == peer.addr)
                                    {
                                        let bm = SavedHostBookmark {
                                            host_id: peer.beacon.host_id.clone(),
                                            host_name: peer.beacon.host_name.clone(),
                                            addr: peer.addr.clone(),
                                            security_pin: None,
                                            host_identity_pubkey_hex: None,
                                            peer_code: Some(kuku_proto::derive_peer_code(
                                                &peer.beacon.host_id,
                                            )),
                                            updated_at_ms: kuku_remote::now_epoch_ms(),
                                            endpoints: kuku_remote::merge_bookmark_endpoints(
                                                &[],
                                                &peer.addr,
                                                &peer.beacon.candidate_addrs,
                                                kuku_remote::now_epoch_ms(),
                                            ),
                                        };
                                        match ops::upsert_bookmark(bm, &backend) {
                                            Ok(list) => {
                                                state.bookmarks = list;
                                                state.toast(
                                                    lang.pick("已添加至常用书签", "Bookmark saved"),
                                                    false,
                                                );
                                            }
                                            Err(err) => state.toast(err, true),
                                        }
                                    }
                                });
                            });
                    }
                }
            });
        });

        // Card 4: Saved Bookmarks (when present)
        let filtered_bookmarks: Vec<_> = state
            .bookmarks
            .iter()
            .filter(|b| {
                let code = b.peer_code.as_deref().unwrap_or("");
                let fmt_code = if code.is_empty() {
                    String::new()
                } else {
                    kuku_proto::format_peer_code(code)
                };
                matches_query(
                    &query,
                    &[&b.host_name, &b.addr, &b.host_id, code, &fmt_code],
                )
            })
            .cloned()
            .collect();
        if !filtered_bookmarks.is_empty() {
            ui.card().w_fill().children(|ui| {
                ui.column().w_fill().gap(10).children(|ui| {
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        ui.icon(IconName::Bookmark)
                            .size(18)
                            .text_color(theme.accent);
                        ui.heading(format!(
                            "{} ({})",
                            lang.pick("常用地址书签", "Saved Bookmarks"),
                            filtered_bookmarks.len()
                        ));
                    });
                    for bm in filtered_bookmarks {
                        let subtitle = match bm
                            .peer_code
                            .as_deref()
                            .map(str::trim)
                            .filter(|c| !c.is_empty())
                        {
                            Some(code) => {
                                format!("{}  ·  ID {}", bm.addr, kuku_proto::format_peer_code(code))
                            }
                            None => bm.addr.clone(),
                        };
                        ui.row()
                            .w_fill()
                            .px(12)
                            .py(10)
                            .gap(12)
                            .items_center()
                            .bg_muted()
                            .rounded_md()
                            .children(|ui| {
                                ui.column().w_fill().min_w(0).gap(3).children(|ui| {
                                    ui.text(&bm.host_name).font_semibold().truncate();
                                    ui.text(&subtitle).text_sm().muted().mono().truncate();
                                });
                                ui.row().gap(6).items_center().children(|ui| {
                                    let row_key = format!("bm:{}:{}", bm.host_id, bm.addr);
                                    let row_connecting = state.is_connecting_target(&row_key);
                                    let matched_host_id =
                                        find_connected_remote_for_bookmark(state, &bm);
                                    let is_active_here = matched_host_id.is_some();
                                    let is_current_tab = matched_host_id.as_deref()
                                        == state.active_remote_host_id.as_deref()
                                        && is_active_here;
                                    let btn_label = if is_current_tab {
                                        lang.pick("返回远控", "Resume")
                                    } else if is_active_here {
                                        lang.pick("切换画面", "Switch")
                                    } else {
                                        lang.pick("连接控制", "Connect")
                                    };
                                    let btn_icon = if is_active_here {
                                        IconName::Monitor
                                    } else {
                                        IconName::Play
                                    };
                                    if ui
                                        .button(btn_label)
                                        .icon(btn_icon)
                                        .primary()
                                        .small()
                                        .loading(!is_active_here && row_connecting)
                                        .disabled(!is_active_here && connecting && !row_connecting)
                                        .clicked()
                                    {
                                        if let Some(hid) = matched_host_id {
                                            state.switch_active_remote(&hid);
                                        } else if !connecting {
                                            if is_demo {
                                                state.connect_direct_addr_with_key(
                                                    bm.addr.clone(),
                                                    bm.security_pin.clone(),
                                                    row_key,
                                                );
                                            } else {
                                                let bm_c = bm.clone();
                                                let pref_off = (!state
                                                    .preferred_official_relay_id
                                                    .trim()
                                                    .is_empty())
                                                .then(|| {
                                                    state
                                                        .preferred_official_relay_id
                                                        .trim()
                                                        .to_owned()
                                                });
                                                let b = Arc::clone(&backend);
                                                let ui_port = Arc::clone(&state.ui_port);
                                                let tx = state.tx.clone();
                                                state.begin_remote_connect(row_key);
                                                state.spawn_backend(async move {
                                                    LiteMsg::RemoteConnected(
                                                        remote_session::connect_bookmark(
                                                            bm_c, pref_off, b, ui_port, tx,
                                                        )
                                                        .await,
                                                    )
                                                });
                                            }
                                        }
                                    }
                                    if ui
                                        .button(lang.pick("删除", "Remove"))
                                        .icon(IconName::Trash)
                                        .icon_only()
                                        .tooltip(lang.pick("删除书签", "Remove bookmark"))
                                        .danger()
                                        .small()
                                        .clicked()
                                    {
                                        match ops::remove_bookmark(&bm.host_id, &backend) {
                                            Ok(list) => state.bookmarks = list,
                                            Err(err) => state.toast(err, true),
                                        }
                                    }
                                });
                            });
                    }
                });
            });
        }
    });
}

struct ApplyDisplayRequest {
    width: u32,
    height: u32,
    hi_dpi: Option<bool>,
    scale_percent: Option<u32>,
}

struct HudBarActions {
    target_changed: bool,
    codec_or_fps_changed: bool,
    quality_changed: bool,
    yuv444_changed: bool,
    data_saver_changed: bool,
    scale_mode_changed: bool,
    rotation_changed: bool,
    hybrid_gfx_changed: bool,
    refresh_display_modes: bool,
    apply_display: Option<ApplyDisplayRequest>,
    create_virtual_display: Option<(u32, u32, u32, bool)>,
    remove_virtual_display: Option<String>,
    display_popover_open: bool,
    switch_route: Option<(Option<kuku_remote::p2p_config::ConnectionRouteMode>, Option<String>)>,
    show_device_hub: bool,
    disconnect_now: bool,
    toggle_fullscreen: bool,
}

#[allow(clippy::too_many_arguments)]
fn render_endpoint_popover_body(
    state: &mut LiteAppState,
    node: &MeshNodeSummary,
    candidates: &[crate::state::LiteEndpointCandidate],
    probes: &[kuku_remote::DirectEndpointProbeResult],
    probing: bool,
    default_port: u16,
    pinned_addr: Option<&str>,
    is_force_relay: bool,
    in_session: bool,
    mut hud_out: Option<&mut HudBarActions>,
    ui: &mut Ui<'_>,
) {
    let lang = state.lang;
    let is_auto = !is_force_relay && pinned_addr.is_none();
    ui.column().w_fill().gap(6).children(|ui| {
        ui.row().w_fill().gap(6).items_center().children(|ui| {
            ui.text(lang.pick("选择连接线路 / IP", "Choose Route / IP"))
                .font_semibold();
            ui.spacer();
            if !candidates.is_empty()
                && ui
                    .button(lang.pick("测速", "Probe"))
                    .icon(IconName::Refresh)
                    .outline()
                    .small()
                    .loading(probing)
                    .clicked()
            {
                let addrs = candidates.iter().map(|c| c.addr.clone()).collect();
                state.probe_device_endpoints(node.device_id.clone(), addrs, default_port);
            }
        });

        let auto_btn = ui
            .button(lang.pick("自动探测最优", "Auto Optimal"))
            .small()
            .w_fill();
        let auto_resp = if is_auto {
            auto_btn.primary()
        } else {
            auto_btn.outline()
        };
        if auto_resp.clicked() {
            state.set_preferred_endpoint(&node.device_id, None);
            state.set_device_route_override(&node.device_id, None);
            if let Some(ref mut out) = hud_out {
                out.switch_route = Some((None, None));
            } else {
                state.toast(
                    lang.pick("已恢复自动探测最优线路", "Reset to Auto Optimal"),
                    false,
                );
            }
        }

        if !candidates.is_empty() {
            ui.scroll().w_fill().max_h(170).children(|ui| {
                ui.column().w_fill().gap(4).children(|ui| {
                    for cand in candidates {
                        let is_selected = !is_force_relay
                            && pinned_addr.is_some_and(|p| p.eq_ignore_ascii_case(&cand.addr));
                        let probe = probes
                            .iter()
                            .find(|p| p.addr.eq_ignore_ascii_case(&cand.addr));
                        let rtt_suffix = if probing && probe.is_none() {
                            " · …".to_owned()
                        } else if let Some(p) = probe {
                            if p.reachable {
                                format!(" · {} ms", p.rtt_ms.unwrap_or(1))
                            } else {
                                lang.pick(" · 超时", " · timeout").to_owned()
                            }
                        } else {
                            String::new()
                        };
                        let active_tag = if cand.is_active {
                            lang.pick(" · 当前", " · Active")
                        } else {
                            ""
                        };
                        let label = format!(
                            "[{}] {}{}{}",
                            cand.kind_label, cand.display_addr, active_tag, rtt_suffix
                        );
                        let btn = ui.button(&label).small().w_fill();
                        let resp = if is_selected {
                            btn.primary()
                        } else {
                            btn.outline()
                        };
                        if resp.clicked() {
                            state.set_preferred_endpoint(&node.device_id, Some(cand.addr.clone()));
                            if let Some(ref mut out) = hud_out {
                                out.switch_route = Some((
                                    Some(kuku_remote::p2p_config::ConnectionRouteMode::P2pFirst),
                                    Some(cand.addr.clone()),
                                ));
                            } else {
                                state.toast(
                                    if lang == Lang::ZhCn {
                                        format!("已设为优先直连：{}", cand.display_addr)
                                    } else {
                                        format!("Pinned endpoint: {}", cand.display_addr)
                                    },
                                    false,
                                );
                            }
                        }
                    }
                });
            });
        }

        let relay_btn = ui
            .button(lang.pick("强制走中继", "Force Relay"))
            .small()
            .w_fill();
        let relay_resp = if is_force_relay {
            relay_btn.primary()
        } else {
            relay_btn.outline()
        };
        if relay_resp.clicked() {
            state.set_device_route_override(
                &node.device_id,
                Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay),
            );
            if let Some(ref mut out) = hud_out {
                out.switch_route = Some((
                    Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay),
                    None,
                ));
            } else {
                state.toast(
                    lang.pick("已设为强制走中继", "Set to Force Relay"),
                    false,
                );
            }
        }

        if !in_session {
            ui.separator();
            ui.row().w_fill().gap(4).items_center().children(|ui| {
                ui.text_input(&mut state.custom_endpoint_draft)
                    .placeholder(lang.pick("输入 IP 或 IP:端口", "IP or IP:port"))
                    .w_fill();
                if ui
                    .button(lang.pick("使用", "Use"))
                    .outline()
                    .small()
                    .disabled(state.custom_endpoint_draft.trim().is_empty())
                    .clicked()
                {
                    if let Some(norm) = kuku_remote::normalize_pinned_direct_addr(
                        &state.custom_endpoint_draft,
                        default_port,
                    ) {
                        state.custom_endpoint_draft.clear();
                        state.set_preferred_endpoint(&node.device_id, Some(norm.clone()));
                        state.toast(
                            if lang == Lang::ZhCn {
                                format!("已设为优先直连：{norm}")
                            } else {
                                format!("Pinned endpoint: {norm}")
                            },
                            false,
                        );
                    } else {
                        state.toast(
                            lang.pick("地址格式无效", "Invalid endpoint address"),
                            true,
                        );
                    }
                }
            });
        }
    });
}

pub(crate) fn hud_hover_hide_y(measured_bottom_px: Option<f32>) -> f32 {
    match measured_bottom_px {
        Some(bottom) if bottom.is_finite() && bottom > 0.0 => bottom + 8.0,
        _ => 88.0,
    }
}

pub(crate) fn should_hide_revealed_hud(
    area_hovered: bool,
    pointer: Option<(f32, f32)>,
    measured_bottom_px: Option<f32>,
) -> bool {
    area_hovered && pointer.is_some_and(|(_, py)| py > hud_hover_hide_y(measured_bottom_px))
}

#[allow(clippy::too_many_arguments)]
fn render_hud_bar(
    state: &mut LiteAppState,
    session: &mut crate::remote_session::ActiveRemoteSession,
    ui: &mut Ui<'_>,
    latest_frame: &Option<crate::video_decoder::SharedVideoFrame>,
    fps_measured: u32,
    rtt: u32,
    out: &mut HudBarActions,
) -> Rect {
    let lang = state.lang;
    let (_, resp) = ui
        .row()
        .w_fill()
        .bg_surface()
        .bordered()
        .rounded_md()
        .px(8)
        .py(5)
        .gap(6)
        .items_center()
        .flex_wrap()
        .children_with_response(|ui| {
            let (transport_short, transport_full) = match session.client.active_transport_kind() {
                TransportPathKind::DirectP2p => match session.client.active_direct_network() {
                    Some(DirectNetwork::Lan) => (
                        lang.pick("局域网 P2P", "LAN P2P"),
                        lang.pick("局域网 P2P · 同子网", "LAN P2P · Same subnet"),
                    ),
                    Some(DirectNetwork::RoutedLan) => (
                        lang.pick("局域网 P2P", "LAN P2P"),
                        lang.pick("局域网 P2P · 跨子网", "LAN P2P · Routed"),
                    ),
                    Some(DirectNetwork::Wan) => (
                        lang.pick("公网 P2P", "WAN P2P"),
                        lang.pick("公网 P2P", "WAN P2P"),
                    ),
                    Some(DirectNetwork::Overlay) => (
                        lang.pick("虚拟组网", "Overlay"),
                        lang.pick("虚拟组网 P2P", "Overlay P2P"),
                    ),
                    Some(DirectNetwork::Other) => (
                        lang.pick("跨网 P2P", "Off-LAN P2P"),
                        lang.pick("跨网 P2P", "Off-LAN P2P"),
                    ),
                    None => (
                        "P2P",
                        lang.pick("P2P · 未确认", "P2P · Unknown"),
                    ),
                },
                _ => {
                    let lbl = session.transport_label();
                    (lbl, lbl)
                }
            };
            let enc_label = match session.client.active_effective_encryption_mode() {
                kuku_proto::DirectCipherMode::Full => lang.pick("完全加密", "Full E2EE"),
                kuku_proto::DirectCipherMode::Weak => lang.pick("弱加密", "Light Enc"),
                kuku_proto::DirectCipherMode::None => lang.pick("不加密", "Unencrypted"),
            };
            if let Some(src_node) = session.source_node.clone() {
                let active_session_addr = session.client.active_addr();
                let candidates =
                    state.collect_device_endpoints(&src_node, Some(&active_session_addr));
                let default_port = if src_node.krp_port > 0 {
                    src_node.krp_port
                } else {
                    kuku_proto::DEFAULT_KRP_PORT
                };
                let pinned_addr = state.preferred_endpoints.get(&src_node.device_id).cloned();
                let is_force_relay = state.device_route_overrides.get(&src_node.device_id).copied()
                    == Some(kuku_remote::p2p_config::ConnectionRouteMode::ForceRelay);
                let probing = state.endpoint_probing.contains(&src_node.device_id);
                let probes = state
                    .endpoint_probes
                    .get(&src_node.device_id)
                    .cloned()
                    .unwrap_or_default();
                let route_tip = format!(
                    "{transport_full} · {enc_label}\n{}",
                    lang.pick(
                        "点击探测并热切换连接 IP / 中继",
                        "Click to probe & hot-switch connection IP / relay",
                    )
                );
                let route_btn = ui
                    .button(transport_short)
                    .icon(IconName::Globe)
                    .outline()
                    .small()
                    .tooltip(&route_tip)
                    .response();
                if route_btn.clicked() && !candidates.is_empty() {
                    let addrs = candidates.iter().map(|c| c.addr.clone()).collect();
                    state.probe_device_endpoints(src_node.device_id.clone(), addrs, default_port);
                }
                if ui
                    .popover(&route_btn)
                    .w(330)
                    .children(|ui| {
                        render_endpoint_popover_body(
                            state,
                            &src_node,
                            &candidates,
                            &probes,
                            probing,
                            default_port,
                            pinned_addr.as_deref(),
                            is_force_relay,
                            true,
                            Some(out),
                            ui,
                        );
                    })
                    .is_some()
                {
                    out.display_popover_open = true;
                }
            } else {
                ui.badge(transport_short).success();
            }
            if session.client.active_effective_encryption_mode()
                == kuku_proto::DirectCipherMode::None
            {
                ui.badge(lang.pick("不加密", "Unencrypted")).warning();
            }
            ui.text(format!("{} · {} ms", session.host_name, rtt))
                .font_semibold()
                .truncate();
            if let Some(ref f) = *latest_frame {
                ui.badge(format!("{}×{} · {}fps", f.width, f.height, fps_measured))
                    .primary();
            } else {
                ui.badge(lang.pick("等待画面...", "Waiting..."))
                    .warning();
            }
            ui.spacer();

            if session.targets.len() > 1 {
                let target_opts: Vec<(String, String)> = session
                    .targets
                    .iter()
                    .map(|t| (t.id.clone(), t.name.clone()))
                    .collect();
                if ui.select(&mut session.selected_target_id, &target_opts).changed() {
                    out.target_changed = true;
                }
            }

            let cur_res = session
                .display_modes
                .as_ref()
                .filter(|s| s.current.0 > 0 && s.current.1 > 0)
                .map(|s| s.current)
                .or_else(|| {
                    session
                        .targets
                        .iter()
                        .find(|t| t.id == session.selected_target_id)
                        .map(|t| t.resolution)
                        .filter(|&(w, h)| w > 0 && h > 0)
                })
                .or_else(|| latest_frame.as_ref().map(|f| (f.width, f.height)));
            let disp_label = match cur_res {
                Some((w, h)) => format!("{w}×{h}"),
                None => lang.pick("分辨率", "Display").to_owned(),
            };
            let disp_btn = ui
                .button(&disp_label)
                .icon(IconName::Monitor)
                .outline()
                .small()
                .tooltip(lang.pick(
                    "调整远程显示器分辨率、HiDPI 与系统缩放",
                    "Adjust remote display resolution, HiDPI & OS DPI scale",
                ))
                .response();
            if disp_btn.clicked()
                && session.display_modes.is_none()
                && !session.display_modes_loading
            {
                out.refresh_display_modes = true;
            }
            if ui
                .popover(&disp_btn)
                .w(330)
                .children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(lang.pick("分辨率与缩放", "Display & Scale"))
                                .font_semibold();
                            ui.spacer();
                            if session.display_modes_applying {
                                ui.badge(lang.pick("应用中...", "Applying...")).primary();
                            }
                            if ui
                                .button(lang.pick("刷新", "Refresh"))
                                .icon(IconName::Refresh)
                                .icon_only()
                                .tooltip(lang.pick(
                                    "刷新可用分辨率与缩放",
                                    "Refresh display modes",
                                ))
                                .outline()
                                .small()
                                .loading(session.display_modes_loading)
                                .clicked()
                            {
                                out.refresh_display_modes = true;
                            }
                        });

                        if let Some(snap) = session.display_modes.clone() {
                            let mut summary = format!(
                                "{} {}×{}  ·  {} {}×{}",
                                lang.pick("当前:", "Current:"),
                                snap.current.0,
                                snap.current.1,
                                lang.pick("原始:", "Original:"),
                                snap.original.0,
                                snap.original.1,
                            );
                            if snap.current_hi_dpi {
                                summary.push_str(" · HiDPI");
                            }
                            if let Some(pct) = snap.current_scale_percent {
                                summary.push_str(&format!(" · {pct}%"));
                            }
                            ui.text(summary).text_sm().muted();

                            if snap.current != snap.original
                                && ui
                                    .button(format!(
                                        "{} ({}×{})",
                                        lang.pick("恢复原始", "Restore Original"),
                                        snap.original.0,
                                        snap.original.1
                                    ))
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .small()
                                    .w_fill()
                                    .disabled(session.display_modes_applying)
                                    .clicked()
                            {
                                out.apply_display = Some(ApplyDisplayRequest {
                                    width: 0,
                                    height: 0,
                                    hi_dpi: None,
                                    scale_percent: None,
                                });
                            }

                            if !snap.modes.is_empty() {
                                ui.text(lang.pick("分辨率模式", "Resolution Modes"))
                                    .text_sm()
                                    .font_medium();
                                ui.scroll().w_fill().max_h(190).children(|ui| {
                                    ui.column().w_fill().gap(4).children(|ui| {
                                        for mode in &snap.modes {
                                            let is_current = mode.width == snap.current.0
                                                && mode.height == snap.current.1;
                                            let mut label =
                                                format!("{}×{}", mode.width, mode.height);
                                            if mode.is_native {
                                                label.push_str(lang.pick(" · 原生", " · Native"));
                                            }
                                            if is_current {
                                                label.push_str(lang.pick(" · 当前", " · Current"));
                                            }
                                            if mode.has_hi_dpi && !mode.has_lo_dpi {
                                                label.push_str(" · HiDPI");
                                            }
                                            let btn = ui
                                                .button(label)
                                                .small()
                                                .w_fill()
                                                .disabled(session.display_modes_applying);
                                            let resp = if is_current {
                                                btn.primary()
                                            } else {
                                                btn.outline()
                                            };
                                            if resp.clicked() {
                                                let hi_dpi = if !snap.scale_options.is_empty() {
                                                    None
                                                } else if mode.has_hi_dpi && !mode.has_lo_dpi {
                                                    Some(true)
                                                } else if !mode.has_hi_dpi && mode.has_lo_dpi {
                                                    Some(false)
                                                } else if snap.supports_hi_dpi {
                                                    Some(snap.current_hi_dpi)
                                                } else {
                                                    None
                                                };
                                                out.apply_display = Some(ApplyDisplayRequest {
                                                    width: mode.width,
                                                    height: mode.height,
                                                    hi_dpi,
                                                    scale_percent: None,
                                                });
                                            }
                                        }
                                    });
                                });
                            }

                            if snap.supports_hi_dpi {
                                ui.separator();
                                ui.row().w_fill().gap(8).items_center().children(|ui| {
                                    ui.text(lang.pick("HiDPI / Retina 缩放", "HiDPI / Retina"))
                                        .text_sm()
                                        .font_medium();
                                    ui.spacer();
                                    let label = if snap.current_hi_dpi {
                                        lang.pick("已开启 HiDPI", "HiDPI On")
                                    } else {
                                        lang.pick("未开启 (1x)", "HiDPI Off (1x)")
                                    };
                                    let btn = ui
                                        .button(label)
                                        .small()
                                        .disabled(session.display_modes_applying);
                                    let resp = if snap.current_hi_dpi {
                                        btn.primary()
                                    } else {
                                        btn.outline()
                                    };
                                    if resp.clicked() {
                                        out.apply_display = Some(ApplyDisplayRequest {
                                            width: snap.current.0,
                                            height: snap.current.1,
                                            hi_dpi: Some(!snap.current_hi_dpi),
                                            scale_percent: None,
                                        });
                                    }
                                });
                            }

                            if !snap.scale_options.is_empty() {
                                ui.separator();
                                ui.text(lang.pick("系统 DPI 缩放", "OS DPI Scale"))
                                    .text_sm()
                                    .font_medium();
                                ui.row().w_fill().gap(6).flex_wrap().children(|ui| {
                                    for &pct in &snap.scale_options {
                                        let is_cur = snap.current_scale_percent == Some(pct);
                                        let is_rec = snap.recommended_scale_percent == Some(pct);
                                        let label = if is_rec {
                                            format!("{pct}% ({})", lang.pick("推荐", "Rec"))
                                        } else {
                                            format!("{pct}%")
                                        };
                                        let btn = ui
                                            .button(label)
                                            .small()
                                            .disabled(session.display_modes_applying);
                                        let resp = if is_cur {
                                            btn.primary()
                                        } else {
                                            btn.outline()
                                        };
                                        if resp.clicked() {
                                            let hi_dpi = if snap.supports_hi_dpi {
                                                Some(pct > 100)
                                            } else {
                                                None
                                            };
                                            out.apply_display = Some(ApplyDisplayRequest {
                                                width: snap.current.0,
                                                height: snap.current.1,
                                                hi_dpi,
                                                scale_percent: Some(pct),
                                            });
                                        }
                                    }
                                });
                            }

                            ui.separator();
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(lang.pick("生效范围", "Scope"))
                                    .text_sm()
                                    .font_medium();
                                ui.spacer();
                                let prev_scope = session.display_resolution_scope;
                                ui.segmented(&mut session.display_resolution_scope)
                                    .small()
                                    .children(|g| {
                                        g.item(
                                            crate::host_display_prefs::LiteDisplayScope::SessionOnly,
                                            lang.pick("仅本次", "Session"),
                                        );
                                        g.item(
                                            crate::host_display_prefs::LiteDisplayScope::OnConnect,
                                            lang.pick("每次连接", "On Connect"),
                                        );
                                        g.item(
                                            crate::host_display_prefs::LiteDisplayScope::Permanent,
                                            lang.pick("永久", "Permanent"),
                                        );
                                    });
                                if session.display_resolution_scope != prev_scope
                                    && matches!(
                                        session.display_resolution_scope,
                                        crate::host_display_prefs::LiteDisplayScope::SessionOnly
                                            | crate::host_display_prefs::LiteDisplayScope::OnConnect
                                    )
                                {
                                    crate::host_display_prefs::save_lite_preferred_display_scope_on_connect(
                                        &state.backend.data_dir,
                                        session.display_resolution_scope
                                            == crate::host_display_prefs::LiteDisplayScope::OnConnect,
                                    );
                                    #[cfg(feature = "cloud")]
                                    state.schedule_lite_session_prefs_cloud_push();
                                }
                            });
                        } else if session.display_modes_loading {
                            ui.text(lang.pick(
                                "正在读取被控端显示器模式...",
                                "Loading remote display modes...",
                            ))
                            .text_sm()
                            .muted();
                        } else {
                            ui.text(lang.pick(
                                "暂未获取到显示模式，请点击右上角刷新。",
                                "No display modes loaded yet; click refresh.",
                            ))
                            .text_sm()
                            .muted();
                        }

                        let supports_virt = session.targets.iter().any(|tg| {
                            tg.capabilities
                                .desktop
                                .as_ref()
                                .is_some_and(|d| d.supports_virtual_display)
                        });
                        if supports_virt {
                            let cur_is_virt = session
                                .targets
                                .iter()
                                .find(|tg| tg.id == session.selected_target_id)
                                .is_some_and(|tg| {
                                    tg.capabilities
                                        .desktop
                                        .as_ref()
                                        .is_some_and(|d| d.is_virtual)
                                });
                            ui.separator();
                            ui.row().w_fill().gap(8).items_center().children(|ui| {
                                ui.text(lang.pick("虚拟显示器", "Virtual Display"))
                                    .text_sm()
                                    .font_medium();
                                ui.spacer();
                                let hd_btn = ui
                                    .button(if session.virtual_display_hidpi {
                                        "HiDPI ON"
                                    } else {
                                        "HiDPI OFF"
                                    })
                                    .small()
                                    .disabled(session.virtual_display_busy);
                                let hd_resp = if session.virtual_display_hidpi {
                                    hd_btn.primary()
                                } else {
                                    hd_btn.outline()
                                };
                                if hd_resp.clicked() {
                                    session.virtual_display_hidpi = !session.virtual_display_hidpi;
                                }
                            });
                            ui.row().w_fill().gap(6).children(|ui| {
                                for (w, h, hz, label) in [
                                    (1920u32, 1080u32, 60u32, "+ 1080p"),
                                    (2560u32, 1440u32, 60u32, "+ 2K"),
                                    (3840u32, 2160u32, 60u32, "+ 4K"),
                                ] {
                                    if ui
                                        .button(label)
                                        .outline()
                                        .small()
                                        .disabled(session.virtual_display_busy)
                                        .clicked()
                                    {
                                        out.create_virtual_display =
                                            Some((w, h, hz, session.virtual_display_hidpi));
                                    }
                                }
                            });
                            if cur_is_virt
                                && ui
                                    .button(lang.pick("移除当前虚拟屏", "Remove Virtual Display"))
                                    .danger()
                                    .small()
                                    .w_fill()
                                    .disabled(session.virtual_display_busy)
                                    .clicked()
                            {
                                out.remove_virtual_display =
                                    Some(session.selected_target_id.clone());
                            }
                        }
                    });
                })
                .is_some()
            {
                out.display_popover_open = true;
            }

            let gfx_active =
                session.live_hybrid_mode != kuku_proto::HybridGfxPipelineMode::ClassicVideo;
            let quality_btn_label = if gfx_active {
                format!("GFX {}%", session.video_buf.sharp_coverage_pct().round() as u32)
            } else if session.data_saver {
                lang.pick("省流", "Saver").to_owned()
            } else {
                lang.pick("画质", "Quality").to_owned()
            };
            let quality_btn_raw = ui
                .button(&quality_btn_label)
                .icon(IconName::Settings)
                .small()
                .tooltip(lang.pick(
                    "画质预设、编码器、帧率、4:4:4、省流、KuKu-GFX 与缩放模式",
                    "Quality preset, codec, FPS, 4:4:4, Data Saver, KuKu-GFX & scaling",
                ));
            let quality_btn = if gfx_active || session.data_saver {
                quality_btn_raw.primary().response()
            } else {
                quality_btn_raw.outline().response()
            };
            if ui
                .popover(&quality_btn)
                .w(300)
                .children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text(lang.pick("画质与编码", "Quality & Codec"))
                            .font_semibold();
                        let active_codec = latest_frame
                            .as_ref()
                            .map(|f| f.codec_label)
                            .unwrap_or("H.264 / Auto");
                        ui.text(format!(
                            "{} · {} · {active_codec} · {enc_label}",
                            session.host_platform, transport_full
                        ))
                        .text_sm()
                        .muted();

                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(lang.pick("画质", "Preset")).text_sm().muted();
                            ui.spacer();
                            let quality_opts = [
                                (StreamQualityPreset::Original, lang.pick("原画", "Original")),
                                (StreamQualityPreset::Ultra, lang.pick("超清", "Ultra")),
                                (StreamQualityPreset::Balanced, lang.pick("均衡", "Balanced")),
                                (StreamQualityPreset::Smooth, lang.pick("流畅", "Smooth")),
                                (StreamQualityPreset::Auto, lang.pick("自动", "Auto")),
                            ];
                            if ui.select(&mut session.quality_preset, &quality_opts).changed() {
                                out.quality_changed = true;
                            }
                        });

                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(lang.pick("编码", "Codec")).text_sm().muted();
                            ui.spacer();
                            let codec_opts = [
                                (CodecPref::AutoH264, "H.264 / Auto"),
                                (CodecPref::LosslessZlib, "Zlib RGBA"),
                            ];
                            if ui.select(&mut session.codec_pref, &codec_opts).changed() {
                                out.codec_or_fps_changed = true;
                            }
                        });

                        ui.row().w_fill().gap(8).items_center().children(|ui| {
                            ui.text(lang.pick("帧率", "Max FPS")).text_sm().muted();
                            ui.spacer();
                            if ui.select(&mut session.max_fps, &HUD_FPS_OPTIONS).changed() {
                                out.codec_or_fps_changed = true;
                            }
                        });

                        ui.separator();
                        ui.row().w_fill().gap(6).flex_wrap().children(|ui| {
                            if session.codec_pref == CodecPref::AutoH264 {
                                let eff_yuv444 = session.yuv444_enabled && !session.data_saver;
                                let yuv_label = if eff_yuv444 && session.live_yuv444 {
                                    "4:4:4 ✓"
                                } else {
                                    "4:4:4"
                                };
                                let yuv_tip = if session.data_saver && session.yuv444_enabled {
                                    lang.pick(
                                        "省流模式下已自动暂停 4:4:4（点击退出省流并恢复 4:4:4）",
                                        "4:4:4 paused by Data Saver (click to disable Saver & resume 4:4:4)",
                                    )
                                } else if eff_yuv444 {
                                    lang.pick(
                                        "已开启 YUV 4:4:4 无损色度（点击切回 4:2:0）",
                                        "YUV 4:4:4 full chroma enabled (click to switch to 4:2:0)",
                                    )
                                } else {
                                    lang.pick(
                                        "开启 YUV 4:4:4 锐利文字色度（双路 H.264）",
                                        "Enable YUV 4:4:4 crisp text chroma (dual H.264)",
                                    )
                                };
                                let btn = ui.button(yuv_label).small().tooltip(yuv_tip);
                                let resp = if eff_yuv444 {
                                    btn.primary()
                                } else {
                                    btn.outline()
                                };
                                if resp.clicked() {
                                    if session.data_saver {
                                        session.data_saver = false;
                                        session.yuv444_enabled = true;
                                        out.data_saver_changed = true;
                                    } else {
                                        session.yuv444_enabled = !session.yuv444_enabled;
                                    }
                                    out.yuv444_changed = true;
                                }
                            }

                            let saver_label = if session.data_saver {
                                lang.pick("省流 ✓", "Saver ✓")
                            } else {
                                lang.pick("省流", "Saver")
                            };
                            let saver_tip = if session.data_saver {
                                lang.pick(
                                    "省流模式已开启：优先保清晰度、限制帧率并暂停 4:4:4（点击关闭）",
                                    "Data Saver active: preserves text clarity while capping FPS & pausing 4:4:4 (click to disable)",
                                )
                            } else {
                                lang.pick(
                                    "开启省流模式（优先保证文字清晰度，自动收敛帧率与流量）",
                                    "Enable Data Saver (preserves text clarity while reducing FPS & traffic)",
                                )
                            };
                            let saver_btn = ui.button(saver_label).small().tooltip(saver_tip);
                            let saver_resp = if session.data_saver {
                                saver_btn.primary()
                            } else {
                                saver_btn.outline()
                            };
                            if saver_resp.clicked() {
                                session.data_saver = !session.data_saver;
                                out.data_saver_changed = true;
                            }

                            let gfx_label = match session.live_hybrid_mode {
                                kuku_proto::HybridGfxPipelineMode::PureTileLite => {
                                    format!("GFX Tile {}%", session.video_buf.sharp_coverage_pct().round() as u32)
                                }
                                kuku_proto::HybridGfxPipelineMode::HybridGfxV1 => {
                                    format!("GFX {}%", session.video_buf.sharp_coverage_pct().round() as u32)
                                }
                                kuku_proto::HybridGfxPipelineMode::ClassicVideo => {
                                    if session.hybrid_gfx_enabled {
                                        "GFX ...".to_owned()
                                    } else {
                                        "GFX".to_owned()
                                    }
                                }
                            };
                            let gfx_tip = if gfx_active {
                                let dec_ms = session.video_buf.tile_decode_us() as f32 / 1000.0;
                                format!(
                                    "{} ({dec_ms:.2} ms)",
                                    lang.pick(
                                        "KuKu-GFX 无损图块文字锐化生效中",
                                        "KuKu-GFX lossless tile sharpening active",
                                    )
                                )
                            } else {
                                lang.pick(
                                    "实验性 KuKu-GFX 无损图块文字锐化（支持无硬编设备 PureTileLite）",
                                    "Experimental KuKu-GFX lossless tile text sharpening (supports PureTileLite)",
                                )
                                .to_owned()
                            };
                            let gfx_btn = ui.button(&gfx_label).small().tooltip(&gfx_tip);
                            let gfx_resp = if gfx_active {
                                gfx_btn.primary()
                            } else {
                                gfx_btn.outline()
                            };
                            if gfx_resp.clicked() {
                                session.hybrid_gfx_enabled = !session.hybrid_gfx_enabled;
                                if !session.hybrid_gfx_enabled {
                                    session.live_hybrid_mode = kuku_proto::HybridGfxPipelineMode::ClassicVideo;
                                    session.video_buf.set_hybrid_active(false);
                                }
                                out.hybrid_gfx_changed = true;
                            }

                            if ui
                                .button(match session.scale_mode {
                                    ScaleMode::Fit => lang.pick("适应", "Fit"),
                                    ScaleMode::OneToOne => "1:1",
                                })
                                .outline()
                                .small()
                                .clicked()
                            {
                                session.scale_mode = match session.scale_mode {
                                    ScaleMode::Fit => ScaleMode::OneToOne,
                                    ScaleMode::OneToOne => ScaleMode::Fit,
                                };
                                out.scale_mode_changed = true;
                            }

                            let rot_deg = session.manual_rotation_deg;
                            let rot_label = match rot_deg {
                                90 => "90°".to_owned(),
                                180 => "180°".to_owned(),
                                270 => "270°".to_owned(),
                                _ => lang.pick("旋转", "Rotate").to_owned(),
                            };
                            let rot_tip = lang.pick(
                                "手动旋转远程画面 (0°/90°/180°/270°)，主机自动横竖屏切换时会自动归零",
                                "Manually rotate remote screen (0°/90°/180°/270°); auto-resets on host orientation flip",
                            );
                            let rot_btn = ui.button(&rot_label).small().tooltip(rot_tip);
                            let rot_resp = if rot_deg != 0 {
                                rot_btn.primary()
                            } else {
                                rot_btn.outline()
                            };
                            if rot_resp.clicked() {
                                session.cycle_manual_rotation();
                                out.rotation_changed = true;
                            }
                        });
                    });
                })
                .is_some()
            {
                out.display_popover_open = true;
            }

            let tools_btn = ui
                .button(lang.pick("操作", "Tools"))
                .icon(IconName::Zap)
                .outline()
                .small()
                .tooltip(lang.pick(
                    "剪贴板同步、快捷键、输入法模式与说明",
                    "Clipboard sync, shortcuts, IME mode & notes",
                ))
                .response();
            if ui
                .popover(&tools_btn)
                .w(260)
                .children(|ui| {
                    ui.column().w_fill().gap(8).children(|ui| {
                        ui.text(lang.pick("远程操作与工具", "Actions & Tools"))
                            .font_semibold();

                        ui.row().w_fill().gap(6).items_center().children(|ui| {
                            if ui
                                .switch(
                                    &mut session.auto_clipboard,
                                    lang.pick("自动同步剪贴板", "Auto Clipboard"),
                                )
                                .changed()
                            {
                                let enabled = session.auto_clipboard;
                                session
                                    .auto_clipboard_flag
                                    .store(enabled, std::sync::atomic::Ordering::Release);
                                let cli = Arc::clone(&session.client);
                                state.rt.spawn(async move {
                                    let _ = cli.set_auto_clipboard(enabled).await;
                                });
                            }
                        });
                        if cfg!(target_os = "windows") {
                            ui.row().w_fill().gap(6).items_center().children(|ui| {
                                ui.switch(
                                    &mut session.capture_system_shortcuts,
                                    lang.pick(
                                        "拦截系统快捷键 (Alt+Tab/Win)",
                                        "Capture System Keys (Alt+Tab/Win)",
                                    ),
                                );
                            });
                        }

                        ui.row().w_fill().gap(6).children(|ui| {
                            if ui
                                .button(lang.pick("取剪贴板", "Pull Clip"))
                                .icon(IconName::Clipboard)
                                .outline()
                                .small()
                                .w_fill()
                                .clicked()
                            {
                                let cli = Arc::clone(&session.client);
                                let tid = session.selected_target_id.clone();
                                state.spawn_backend(async move {
                                    LiteMsg::RemoteClipboardPulled(cli.get_clipboard(&tid).await)
                                });
                            }
                            if ui
                                .button(lang.pick("推剪贴板", "Push Clip"))
                                .icon(IconName::Upload)
                                .outline()
                                .small()
                                .w_fill()
                                .clicked()
                            {
                                let cli = Arc::clone(&session.client);
                                let tid = session.selected_target_id.clone();
                                let is_desktop = remote_session::is_target_desktop_host(
                                    &session.targets,
                                    &session.selected_target_id,
                                    &session.host_platform,
                                );
                                let ls = Arc::clone(&session.last_synced_local_clip_seq);
                                let ls_files = Arc::clone(&session.last_synced_local_file_clip_seq);
                                let lr = Arc::clone(&session.last_remote_written_clip_seq);
                                let cl = Arc::clone(&session.clip_sync_lock);
                                let fallback_clip = ui.clipboard_text();
                                let sink = remote_session::ClipboardToastSink {
                                    tx: state.tx.clone(),
                                    ui_port: Arc::clone(&state.ui_port),
                                    lang,
                                };
                                state.rt.spawn(async move {
                                    let outcome = remote_session::sync_local_clipboard_with_files(
                                        Arc::clone(&cli),
                                        tid.clone(),
                                        is_desktop,
                                        ls,
                                        ls_files,
                                        lr,
                                        cl,
                                        true,
                                        Some(sink.clone()),
                                    )
                                    .await;
                                    if matches!(outcome, remote_session::LocalClipSyncOutcome::Error(ref e) if e == "read_local_clipboard_failed")
                                        && let Some(clip) = fallback_clip
                                        && cli.set_clipboard(&tid, &clip).await.is_ok()
                                    {
                                        sink.emit("已推送本机剪贴板", "Clipboard sent", false);
                                    }
                                });
                            }
                        });

                        ui.row().w_fill().gap(6).children(|ui| {
                            if ui.button("Ctrl+Alt+Del").outline().small().w_fill().clicked() {
                                let cli = Arc::clone(&session.client);
                                let tid = session.selected_target_id.clone();
                                state.rt.spawn(async move {
                                    let _ = cli.send_key_combo(&tid, "ctrl+alt+del").await;
                                });
                            }
                            if ui
                                .button(lang.pick("返回键", "Back"))
                                .outline()
                                .small()
                                .w_fill()
                                .clicked()
                            {
                                let _ = session.client.send_nav_action(NavActionCode::Back);
                            }
                        });

                        if ui
                            .button(if session.use_local_ime {
                                lang.pick("输入法：本机模式", "IME: Local")
                            } else {
                                lang.pick("输入法：远端模式", "IME: Remote")
                            })
                            .outline()
                            .small()
                            .w_fill()
                            .clicked()
                        {
                            session.use_local_ime = !session.use_local_ime;
                            state.toast(
                                if session.use_local_ime {
                                    lang.pick(
                                        "已切换为本机输入法（文本提交至远端，候选框随点击位置对齐）",
                                        "Switched to Local IME (text commit; candidate box anchors to click)",
                                    )
                                } else {
                                    lang.pick(
                                        "已切换为远端输入法（按键直传被控端输入法，候选框随远端光标）",
                                        "Switched to Remote IME (raw keys forwarded to remote host IME)",
                                    )
                                },
                                false,
                            );
                        }

                        let exporting_host_logs = state.is_busy("export_host_logs");
                        let export_host_logs_label = if exporting_host_logs {
                            lang.pick("正在导出被控端日志...", "Exporting host logs...")
                        } else {
                            lang.pick("导出被控端日志 (.zip)", "Export Host Logs (.zip)")
                        };
                        if ui
                            .button(export_host_logs_label)
                            .icon(IconName::Download)
                            .outline()
                            .small()
                            .w_fill()
                            .loading(exporting_host_logs)
                            .disabled(exporting_host_logs)
                            .tooltip(lang.pick(
                                "导出当前已连接被控端的脱敏诊断日志 (.zip，含崩溃记录，零画面也可导出)",
                                "Export sanitized diagnostic logs (.zip, incl. crash reports) from the connected host (works even with 0 video frames)",
                            ))
                            .clicked()
                            && !exporting_host_logs
                        {
                            let host_id = session.host_id.clone();
                            remote_session::spawn_export_remote_host_logs(state, host_id);
                        }

                        // Lite does not yet implement native microphone capture; document it here
                        // instead of occupying top-bar width with a disabled button.
                        let _mic_host_supported =
                            crate::remote_session::session_supports_mic_uplink(session);
                        ui.separator();
                        ui.text(lang.pick(
                            "麦克风上行：Lite 暂不支持，请使用完整版",
                            "Mic uplink is not available in Lite; use the full client",
                        ))
                        .text_sm()
                        .muted();
                    });
                })
                .is_some()
            {
                out.display_popover_open = true;
            }

            if state.remote_hud_hidden {
                if ui
                    .button(lang.pick("固定", "Pin"))
                    .icon(IconName::Pin)
                    .outline()
                    .small()
                    .tooltip(lang.pick("固定顶部状态栏", "Pin top HUD bar"))
                    .clicked()
                {
                    state.remote_hud_hidden = false;
                    state.remote_hud_hover_revealed = false;
                    state.remote_hud_popover_open = false;
                    state.remote_hud_bottom_px = None;
                }
            } else if ui
                .button(lang.pick("隐藏", "Hide"))
                .icon(IconName::EyeOff)
                .outline()
                .small()
                .tooltip(lang.pick(
                    "隐藏顶栏（鼠标移至顶部边缘可呼出）",
                    "Hide top bar (move mouse to top edge to reveal)",
                ))
                .clicked()
            {
                state.remote_hud_hidden = true;
                state.remote_hud_hover_revealed = false;
                state.remote_hud_popover_open = false;
                state.remote_hud_bottom_px = None;
                state.toast(
                    lang.pick(
                        "已隐藏顶栏：将鼠标移至屏幕顶部边缘可随时呼出",
                        "Top bar hidden — move mouse to top edge to reveal",
                    ),
                    false,
                );
            }

            if ui
                .button(lang.pick("主界面", "Hub"))
                .icon(IconName::Server)
                .outline()
                .small()
                .tooltip(lang.pick(
                    "返回设备主界面（保持当前远控不断开）",
                    "Back to Device Hub (keep session connected)",
                ))
                .clicked()
            {
                out.show_device_hub = true;
            }

            if ui
                .button(if state.remote_fullscreen {
                    lang.pick("窗口", "Window")
                } else {
                    lang.pick("全屏", "Full")
                })
                .icon(if state.remote_fullscreen {
                    IconName::Shrink
                } else {
                    IconName::Expand
                })
                .outline()
                .small()
                .clicked()
            {
                out.toggle_fullscreen = true;
            }

            if ui
                .button(lang.pick("断开", "Disconnect"))
                .icon(IconName::Close)
                .danger()
                .small()
                .clicked()
            {
                out.disconnect_now = true;
            }
        });
    resp.rect()
}

#[derive(Default)]
struct SessionTabBarAction {
    switch_to_host_id: Option<String>,
    close_host_id: Option<String>,
    open_hub: bool,
}

fn render_session_tab_bar(
    tabs: &[(String, String, bool)],
    lang: Lang,
    ui: &mut Ui<'_>,
    out: &mut SessionTabBarAction,
) {
    ui.row()
        .w_fill()
        .gap(6)
        .items_center()
        .flex_wrap()
        .px(2)
        .children(|ui| {
            for (hid, hname, is_active) in tabs {
                ui.row().gap(2).items_center().children(|ui| {
                    let mut tab_btn = ui
                        .button(hname)
                        .icon(IconName::Monitor)
                        .small();
                    tab_btn = if *is_active {
                        tab_btn.primary()
                    } else {
                        tab_btn.outline()
                    };
                    if tab_btn.clicked() && !*is_active {
                        out.switch_to_host_id = Some(hid.clone());
                    }
                    if ui
                        .button("×")
                        .ghost()
                        .small()
                        .tooltip(lang.pick("断开此会话", "Close session"))
                        .clicked()
                    {
                        out.close_host_id = Some(hid.clone());
                    }
                });
            }
            if ui
                .button(lang.pick("添加桌面", "New Tab"))
                .icon(IconName::Plus)
                .outline()
                .small()
                .tooltip(lang.pick(
                    "打开设备列表以连接更多桌面（后台标签自动休眠以节省 CPU）",
                    "Open device list to connect another desktop (background tabs hibernate automatically)",
                ))
                .clicked()
            {
                out.open_hub = true;
            }
            if tabs.len() >= 3 {
                ui.spacer();
                ui.badge(lang.pick(
                    "软解较多会话可能卡顿",
                    "Many software-decoded tabs may lag",
                ))
                .warning();
            }
        });
}

fn render_active_viewer(state: &mut LiteAppState, ui: &mut Ui<'_>) {
    let lang = state.lang;
    let Some((active_idx, mut session)) = state.take_active_remote() else {
        return;
    };
    let mut tab_items: Vec<(String, String, bool)> = state
        .remote_sessions
        .iter()
        .map(|s| (s.host_id.clone(), s.host_name.clone(), false))
        .collect();
    let insert_at = active_idx.min(tab_items.len());
    tab_items.insert(
        insert_at,
        (session.host_id.clone(), session.host_name.clone(), true),
    );

    let latest_frame = session.video_buf.latest();
    if let Some(ref f) = latest_frame
        && session.sync_frame_orientation(f.width, f.height)
    {
        state.prev_mouse_norm = None;
    }
    session.live_yuv444 = latest_frame.as_ref().is_some_and(|f| f.last_frame_yuv444);
    let video_rev = session.video_buf.revision();
    let fps_measured = session.video_buf.fps();
    let rtt = session.client.live_rtt_ms();
    let decode_err = session.video_buf.last_error();

    let mut hud_out = HudBarActions {
        target_changed: false,
        codec_or_fps_changed: false,
        quality_changed: false,
        yuv444_changed: false,
        data_saver_changed: false,
        scale_mode_changed: false,
        rotation_changed: false,
        hybrid_gfx_changed: false,
        refresh_display_modes: false,
        apply_display: None,
        create_virtual_display: None,
        remove_virtual_display: None,
        display_popover_open: false,
        switch_route: None,
        show_device_hub: false,
        disconnect_now: false,
        toggle_fullscreen: false,
    };
    let mut tab_out = SessionTabBarAction::default();

    let was_popover_open = state.remote_hud_popover_open;
    let prev_hud_hidden = state.remote_hud_hidden;
    let edge_to_edge = state.remote_fullscreen || state.remote_hud_hidden;
    ui.column()
        .w_fill()
        .h_fill()
        .gap(if edge_to_edge { 0 } else { 6 })
        .children(|ui| {
            if !state.remote_hud_hidden {
                let (_, bar_resp) = ui.column().w_fill().gap(6).children_with_response(|ui| {
                    render_session_tab_bar(&tab_items, lang, ui, &mut tab_out);
                    let _ = render_hud_bar(
                        state,
                        &mut session,
                        ui,
                        &latest_frame,
                        fps_measured,
                        rtt,
                        &mut hud_out,
                    );
                });
                let bar_rect = bar_resp.rect();
                if bar_rect.h > 0.0 {
                    state.remote_hud_bottom_px = Some(bar_rect.bottom());
                }
            }

            if let Some(ref reject_note) = session.last_input_reject_note {
                ui.row().w_fill().gap(8).items_center().px(6).children(|ui| {
                    ui.badge(lang.pick("输入未生效", "Input Rejected")).danger();
                    ui.text(reject_note).text_sm();
                });
            }
            if let Some(ref err) = decode_err {
                ui.text(format!("{}: {err}", lang.pick("解码提示", "Decoder note")))
                    .text_sm()
                    .muted();
            }

            // Interactive framebuffer custom area painted directly by App::paint()
            let paint_rev = remote_session::video_paint_revision_for_session(
                session.session_uid,
                video_rev,
                session.manual_rotation_deg,
            );
            let mut area_builder = ui
                .custom_area(REMOTE_SCREEN_TAG, Sizing::FILL, Sizing::FILL)
                .revision(paint_rev)
                .opaque()
                .focusable();
            if session.use_local_ime {
                area_builder = area_builder.ime();
            }
            let area = area_builder.keys(ALL_REMOTE_KEYS).response();
            let viewport = area.rect();
            let toast_sink = Some(remote_session::ClipboardToastSink {
                tx: state.tx.clone(),
                ui_port: Arc::clone(&state.ui_port),
                lang,
            });
            remote_session::handle_remote_input(
                &mut session,
                &area,
                ui,
                viewport,
                &mut state.prev_mouse_buttons,
                &mut state.prev_mouse_norm,
                &mut state.remote_needs_focus,
                state.remote_hud_popover_open,
                toast_sink,
            );
            if session.use_local_ime && area.focused() && viewport.w > 1.0 && viewport.h > 1.0 {
                let (cx, cy) = session
                    .last_click_local_pos
                    .unwrap_or((viewport.w * 0.5, viewport.h * 0.5));
                ui.set_ime_caret(
                    &area,
                    cpui::Rect::new(
                        cx.clamp(0.0, (viewport.w - 1.0).max(0.0)),
                        cy.clamp(0.0, (viewport.h - 20.0).max(0.0)),
                        1.0,
                        20.0,
                    ),
                );
            }

            if state.remote_hud_hidden {
                let pointer = ui.input().pointer;
                if !state.remote_hud_hover_revealed
                    && state.prev_mouse_buttons == 0
                    && pointer.is_some_and(|(_, py)| py <= 8.0)
                {
                    state.remote_hud_hover_revealed = true;
                } else if state.remote_hud_hover_revealed
                    && !state.remote_hud_popover_open
                    && should_hide_revealed_hud(
                        area.hovered(),
                        pointer,
                        state.remote_hud_bottom_px,
                    )
                {
                    state.remote_hud_hover_revealed = false;
                }
                if state.remote_hud_hover_revealed {
                    let (_, bar_resp) = ui
                        .overlay(Place::Edge(Side::Top))
                        .w_fill()
                        .p(6)
                        .children_with_response(|ui| {
                            ui.column().w_fill().gap(4).children(|ui| {
                                render_session_tab_bar(&tab_items, lang, ui, &mut tab_out);
                                render_hud_bar(
                                    state,
                                    &mut session,
                                    ui,
                                    &latest_frame,
                                    fps_measured,
                                    rtt,
                                    &mut hud_out,
                                );
                            });
                        });
                    let bar_rect = bar_resp.rect();
                    if bar_rect.h > 0.0 {
                        state.remote_hud_bottom_px = Some(bar_rect.bottom());
                    }
                }
            }

            // `cpui` suppresses `CursorMoved` redraws while hovered with no button held; keep a 60 Hz
            // repaint cadence over the remote screen so cursor hover moves reach static remote hosts.
            if area.hovered() || state.prev_mouse_buttons != 0 {
                ui.request_repaint_after(std::time::Duration::from_millis(16));
            } else {
                ui.request_repaint_after(std::time::Duration::from_millis(250));
            }
        });

    state.remote_hud_popover_open = hud_out.display_popover_open;
    if (was_popover_open && !hud_out.display_popover_open)
        || state.remote_hud_hidden != prev_hud_hidden
        || hud_out.toggle_fullscreen
        || hud_out.target_changed
        || hud_out.scale_mode_changed
        || hud_out.rotation_changed
        || hud_out.codec_or_fps_changed
        || hud_out.quality_changed
        || hud_out.yuv444_changed
        || hud_out.data_saver_changed
        || hud_out.hybrid_gfx_changed
    {
        state.remote_needs_focus = true;
    }

    if hud_out.rotation_changed {
        state.prev_mouse_norm = None;
        ui.request_repaint();
    }

    if hud_out.toggle_fullscreen {
        state.remote_fullscreen = !state.remote_fullscreen;
        ui.set_fullscreen(state.remote_fullscreen);
        crate::win_key_hook::request_hook_refresh();
        if state.remote_fullscreen {
            state.remote_hud_hidden = true;
            state.remote_hud_hover_revealed = false;
            state.remote_hud_popover_open = false;
            state.remote_hud_bottom_px = None;
            state.toast(
                lang.pick(
                    "已进入全屏并隐藏顶栏：将鼠标移至屏幕顶部边缘可呼出工具栏",
                    "Fullscreen active — move mouse to top edge to reveal toolbar",
                ),
                false,
            );
        } else {
            state.remote_hud_hidden = false;
            state.remote_hud_hover_revealed = false;
            state.remote_hud_popover_open = false;
            state.remote_hud_bottom_px = None;
        }
    }

    if hud_out.target_changed {
        session
            .client
            .ensure_input_target_bound(Some(&session.selected_target_id));
        session.display_modes = None;
        session.display_modes_target_id.clear();
    }
    if hud_out.target_changed || hud_out.refresh_display_modes {
        session.display_modes_loading = true;
        session.display_modes_target_id = session.selected_target_id.clone();
        let cli = Arc::clone(&session.client);
        let host_id = session.host_id.clone();
        let tid = session.selected_target_id.clone();
        state.spawn_backend(async move {
            let result = cli.list_display_modes(&tid).await;
            LiteMsg::RemoteDisplayModes {
                host_id,
                target_id: tid,
                result,
            }
        });
    }
    if let Some(req) = hud_out.apply_display {
        session.display_modes_applying = true;
        let cli = Arc::clone(&session.client);
        let host_id = session.host_id.clone();
        let tid = session.selected_target_id.clone();
        let scope = session.display_resolution_scope;
        let permanent = scope == crate::host_display_prefs::LiteDisplayScope::Permanent;
        match scope {
            crate::host_display_prefs::LiteDisplayScope::OnConnect => {
                crate::host_display_prefs::update_lite_host_display_resolution(
                    &state.backend.data_dir,
                    &session.host_id,
                    req.width,
                    req.height,
                    req.hi_dpi,
                    req.scale_percent,
                );
                #[cfg(feature = "cloud")]
                state.schedule_lite_session_prefs_cloud_push();
            }
            crate::host_display_prefs::LiteDisplayScope::Permanent => {
                crate::host_display_prefs::update_lite_host_display_resolution(
                    &state.backend.data_dir,
                    &session.host_id,
                    0,
                    0,
                    None,
                    None,
                );
                #[cfg(feature = "cloud")]
                state.schedule_lite_session_prefs_cloud_push();
            }
            crate::host_display_prefs::LiteDisplayScope::SessionOnly => {}
        }
        state.spawn_backend(async move {
            let result = cli
                .set_display_resolution_with_options(
                    &tid,
                    req.width,
                    req.height,
                    req.hi_dpi,
                    permanent,
                    req.scale_percent,
                )
                .await;
            LiteMsg::RemoteDisplayResolutionApplied {
                host_id,
                target_id: tid,
                result,
            }
        });
    }
    if let Some((w, h, hz, hi_dpi)) = hud_out.create_virtual_display {
        session.virtual_display_busy = true;
        let cli = Arc::clone(&session.client);
        let host_id = session.host_id.clone();
        state.spawn_backend(async move {
            let result = cli.create_virtual_display(w, h, hz, hi_dpi, None).await;
            LiteMsg::RemoteVirtualDisplayUpdated {
                host_id,
                created: true,
                result,
            }
        });
    }
    if let Some(tid) = hud_out.remove_virtual_display {
        session.virtual_display_busy = true;
        let cli = Arc::clone(&session.client);
        let host_id = session.host_id.clone();
        state.spawn_backend(async move {
            let result = cli.remove_virtual_display(&tid).await;
            LiteMsg::RemoteVirtualDisplayUpdated {
                host_id,
                created: false,
                result,
            }
        });
    }
    if hud_out.quality_changed
        || hud_out.codec_or_fps_changed
        || hud_out.yuv444_changed
        || hud_out.data_saver_changed
        || hud_out.scale_mode_changed
        || hud_out.target_changed
    {
        let existing = crate::host_display_prefs::load_lite_host_display_prefs(
            &state.backend.data_dir,
            &session.host_id,
        )
        .unwrap_or_default();
        crate::host_display_prefs::save_lite_host_display_prefs(
            &state.backend.data_dir,
            &session.host_id,
            crate::host_display_prefs::LiteHostDisplayPrefs {
                quality_preset: crate::host_display_prefs::quality_preset_to_key(
                    session.quality_preset,
                )
                .to_owned(),
                codec_pref: crate::host_display_prefs::codec_pref_to_key(session.codec_pref)
                    .to_owned(),
                max_fps: session.max_fps,
                scale_mode: crate::host_display_prefs::scale_mode_to_key(session.scale_mode)
                    .to_owned(),
                yuv444_enabled: session.yuv444_enabled,
                data_saver: session.data_saver,
                selected_target_id: if hud_out.target_changed {
                    Some(session.selected_target_id.clone())
                } else {
                    existing.selected_target_id
                },
                display_res_width: existing.display_res_width,
                display_res_height: existing.display_res_height,
                display_res_hi_dpi: existing.display_res_hi_dpi,
                display_res_scale_percent: existing.display_res_scale_percent,
                updated_at_ms: 0,
            },
        );
        #[cfg(feature = "cloud")]
        state.schedule_lite_session_prefs_cloud_push();
    }

    if hud_out.target_changed
        || hud_out.codec_or_fps_changed
        || hud_out.quality_changed
        || hud_out.yuv444_changed
        || hud_out.data_saver_changed
    {
        let cli = Arc::clone(&session.client);
        let tid = session.selected_target_id.clone();
        let fps = session.max_fps;
        let codecs = session.codec_pref.codecs();
        let quality = session.quality_preset;
        let yuv444 = session.yuv444_enabled;
        let data_saver = session.data_saver;
        let resubscribe = hud_out.target_changed || hud_out.codec_or_fps_changed;
        state.rt.spawn(async move {
            if resubscribe {
                let _ = cli.subscribe_stream_with_codecs(&tid, fps, codecs).await;
            }
            let max_height_px = stream_quality_max_height_px(quality, data_saver);
            let _ = cli
                .set_stream_quality_with_saver(
                    &tid,
                    quality,
                    Some(fps),
                    max_height_px,
                    None,
                    None,
                    Some(yuv444 && !data_saver),
                    Some(data_saver),
                )
                .await;
            let _ = cli.request_keyframe();
        });
        if hud_out.data_saver_changed && !hud_out.yuv444_changed {
            state.toast(
                if session.data_saver {
                    lang.pick("已开启省流模式", "Data Saver mode enabled")
                } else {
                    lang.pick("已关闭省流模式", "Data Saver mode disabled")
                },
                false,
            );
        } else if hud_out.yuv444_changed {
            state.toast(
                if session.yuv444_enabled && !session.data_saver {
                    lang.pick("已开启 YUV 4:4:4 高清色度模式", "YUV 4:4:4 chroma mode enabled")
                } else {
                    lang.pick("已切回 YUV 4:2:0 标准色度模式", "Switched to YUV 4:2:0 mode")
                },
                false,
            );
        }
    }

    if hud_out.hybrid_gfx_changed {
        let cli = Arc::clone(&session.client);
        let hid = session.host_id.clone();
        let tid = session.selected_target_id.clone();
        let enable = session.hybrid_gfx_enabled;
        let max_kbps = session.hybrid_max_patch_kbps;
        let target_supports_hybrid_v1 = session
            .targets
            .iter()
            .find(|t| t.id == tid)
            .is_some_and(|t| t.capabilities.media.supports_hybrid_gfx_v1);
        let allow_pure_tile_lite =
            enable && (session.codec_pref == CodecPref::LosslessZlib || !target_supports_hybrid_v1);
        let tx = state.tx.clone();
        let ui_port = Arc::clone(&state.ui_port);
        let _ = ops::sync_ui_preferences_patch(
            kuku_remote_backend::UiPreferencesPatch {
                experimental_hybrid_gfx: Some(enable),
                ..Default::default()
            },
            &state.backend,
        );
        state.rt.spawn(async move {
            if let Ok((active_pipeline, fallback_reason)) = cli
                .set_hybrid_gfx_mode(&tid, None, enable, true, Some(max_kbps), allow_pure_tile_lite)
                .await
            {
                kuku_proto::record_diag(
                    if enable && active_pipeline == kuku_proto::HybridGfxPipelineMode::ClassicVideo {
                        kuku_proto::DiagLevel::Warn
                    } else {
                        kuku_proto::DiagLevel::Info
                    },
                    "lite.gfx",
                    &format!(
                        "toggle host={} target={} enable={} allow_pure={} max_kbps={} active={:?} reason={:?}",
                        hid,
                        tid,
                        enable,
                        allow_pure_tile_lite,
                        max_kbps,
                        active_pipeline,
                        fallback_reason
                    ),
                );
                let _ = tx.send(LiteMsg::RemoteHybridGfxAck {
                    host_id: hid,
                    target_id: tid,
                    active_pipeline,
                    fallback_reason,
                });
                ui_port.wake();
            }
        });
    }

    if let Some((next_route, next_pinned)) = hud_out.switch_route.take()
        && let Some(src_node) = session.source_node.clone()
    {
        crate::win_key_hook::update_capture_state(false, None);
        session.shutdown();
        state.promote_next_active_after_drop();
        state.toast(
            lang.pick("正在切换连接线路…", "Switching connection route…"),
            false,
        );
        state.connect_mesh_node_with_options(src_node, Some(next_route), Some(next_pinned));
        return;
    }

    if hud_out.show_device_hub || tab_out.open_hub {
        if state.remote_fullscreen {
            state.remote_fullscreen = false;
            ui.set_fullscreen(false);
        }
        state.remote_hud_hidden = false;
        state.remote_hud_hover_revealed = false;
        state.remote_hud_popover_open = false;
        state.remote_hud_bottom_px = None;
        state.remote_view_show_hub = true;
        state.remote_needs_focus = false;
    }

    if hud_out.disconnect_now {
        let host_id = session.host_id.clone();
        state.restore_active_remote(active_idx, session);
        state.disconnect_remote_session(&host_id);
        if !state.has_any_remote() && state.remote_fullscreen {
            state.remote_fullscreen = false;
            ui.set_fullscreen(false);
        }
        state.toast(lang.pick("已断开远程控制", "Disconnected"), false);
    } else {
        state.restore_active_remote(active_idx, session);
        if let Some(close_id) = tab_out.close_host_id {
            state.disconnect_remote_session(&close_id);
            if !state.has_any_remote() && state.remote_fullscreen {
                state.remote_fullscreen = false;
                ui.set_fullscreen(false);
            }
            state.toast(lang.pick("已断开远程控制", "Disconnected"), false);
            ui.request_repaint();
        } else if let Some(target_id) = tab_out.switch_to_host_id {
            state.switch_active_remote(&target_id);
            ui.request_repaint();
        }
    }
}

pub fn sync_clipboard_msg(state: &mut LiteAppState, res: Result<String, String>) -> Option<String> {
    match res {
        Ok(text) => {
            state.toast(
                state
                    .lang
                    .pick("已获取远程剪贴板并准备写入本机", "Pulled remote clipboard"),
                false,
            );
            Some(text)
        }
        Err(err) => {
            state.toast(err, true);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{hud_hover_hide_y, should_hide_revealed_hud};

    #[test]
    fn smooth_quality_preset_caps_max_height_to_720p() {
        use super::stream_quality_max_height_px;
        use kuku_proto::StreamQualityPreset;

        assert_eq!(
            stream_quality_max_height_px(StreamQualityPreset::Smooth, false),
            Some(720)
        );
        assert_eq!(
            stream_quality_max_height_px(StreamQualityPreset::Balanced, false),
            Some(1080)
        );
        assert_eq!(
            stream_quality_max_height_px(StreamQualityPreset::Auto, false),
            Some(1440)
        );
        assert_eq!(
            stream_quality_max_height_px(StreamQualityPreset::Auto, true),
            Some(1080)
        );
        assert_eq!(
            stream_quality_max_height_px(StreamQualityPreset::Ultra, false),
            None
        );
        assert_eq!(
            stream_quality_max_height_px(StreamQualityPreset::Original, false),
            None
        );
        assert_eq!(
            stream_quality_max_height_px(StreamQualityPreset::Original, true),
            Some(1080)
        );
    }

    #[test]
    fn hud_hover_hide_adapts_to_single_and_wrapped_hud_heights() {
        // Fallback before the first measured overlay frame
        assert_eq!(hud_hover_hide_y(None), 88.0);
        assert_eq!(hud_hover_hide_y(Some(0.0)), 88.0);

        // Single-row HUD (~44px bottom) hides right below 52px
        let one_row_bottom = Some(44.0);
        assert!(!should_hide_revealed_hud(true, Some((500.0, 50.0)), one_row_bottom));
        assert!(should_hide_revealed_hud(true, Some((500.0, 53.0)), one_row_bottom));

        // Wrapped 2-row HUD (~85px bottom) must NOT hide at y=80 (old 76px cutoff bug)
        let two_row_bottom = Some(85.0);
        assert!(!should_hide_revealed_hud(true, Some((500.0, 80.0)), two_row_bottom));
        assert!(!should_hide_revealed_hud(true, Some((500.0, 92.0)), two_row_bottom));
        assert!(should_hide_revealed_hud(true, Some((500.0, 94.0)), two_row_bottom));

        // Never hides while pointer is not hovering the underlying remote area (e.g. open Select menu)
        assert!(!should_hide_revealed_hud(false, Some((500.0, 150.0)), two_row_bottom));
    }

    #[test]
    fn hud_fps_options_include_15_30_60_fps_presets() {
        use super::HUD_FPS_OPTIONS;

        assert_eq!(
            HUD_FPS_OPTIONS,
            [(15u32, "15 FPS"), (30u32, "30 FPS"), (60u32, "60 FPS")]
        );
    }
}
