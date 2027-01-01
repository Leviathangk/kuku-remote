//! `kuku-remote`: Cross-platform KRP v1 transport engine, LAN discovery, `RemotePhoneVmControl`
//! (`VmInstanceControl` adapter for `KuKuVM`), and 5-OS native desktop shortcut builder
//! (`docs/08-KUKU-REMOTE-ARCHITECTURE.md`).
//!
//! Strictly decoupled from `kuku-qemu`, `kuku-image`, and `kuku-graphics` so it compiles cleanly
//! on Windows, Linux, macOS, iOS, and Android.

pub mod bridge;
pub mod client;
pub mod cloud;
pub mod cloud_gate;
pub mod discovery;
pub mod e2ee;
pub mod file_transfer;
pub mod frame_ws;
pub mod gfx_hybrid;
pub mod h264_vt;
pub mod host_totp;
pub mod hw_fingerprint;
#[cfg(any(target_os = "linux", test))]
pub(crate) mod linux_enc;
pub mod mcp_core;
pub mod mobile_antifraud;
pub mod net_profile;
#[cfg(any(target_os = "linux", target_os = "windows", test))]
pub(crate) mod nvenc_abi;
pub mod p2p;
pub mod p2p_config;
#[cfg(feature = "piv")]
pub mod piv;
mod piv_software;
pub mod plugin_pkg;
pub mod portmap;
pub mod portable;
pub mod preflight;
pub mod pty;
pub mod relay_bundle;
pub mod server;
pub mod session_pop;
pub mod shortcut;
#[cfg(feature = "ssh-fallback")]
pub mod ssh_client;
pub mod ssh_fallback;
pub mod sync;
pub mod system_proxy;
pub mod udp_fast;
pub mod udp_stream;
pub mod vault;
pub mod win_enc;
pub mod wol;
pub mod ws;

/// Atomically updates an [`AtomicUsize`] via CAS without relying on unstable/deprecated aliases.
#[inline]
pub(crate) fn atomic_usize_update(
    atom: &std::sync::atomic::AtomicUsize,
    set_order: std::sync::atomic::Ordering,
    fetch_order: std::sync::atomic::Ordering,
    mut f: impl FnMut(usize) -> Option<usize>,
) -> Result<usize, usize> {
    let mut prev = atom.load(fetch_order);
    loop {
        match f(prev) {
            Some(next) => match atom.compare_exchange_weak(prev, next, set_order, fetch_order) {
                Ok(actual) => return Ok(actual),
                Err(actual) => prev = actual,
            },
            None => return Err(prev),
        }
    }
}

/// Atomically updates an [`AtomicU64`] via CAS without relying on unstable/deprecated aliases.
#[inline]
pub(crate) fn atomic_u64_update(
    atom: &std::sync::atomic::AtomicU64,
    set_order: std::sync::atomic::Ordering,
    fetch_order: std::sync::atomic::Ordering,
    mut f: impl FnMut(u64) -> Option<u64>,
) -> Result<u64, u64> {
    let mut prev = atom.load(fetch_order);
    loop {
        match f(prev) {
            Some(next) => match atom.compare_exchange_weak(prev, next, set_order, fetch_order) {
                Ok(actual) => return Ok(actual),
                Err(actual) => prev = actual,
            },
            None => return Err(prev),
        }
    }
}

pub use bridge::{RemotePhoneVmControl, SingleRemotePhoneLauncher, build_phone_shadow_vm_config};
pub use client::{
    AuthPendingNotice, ClientPipelineTelemetry, ClipboardBundle, DecodedRemoteFrame, DirectNetwork,
    EncodedH264Frame, KRP_HELLO_FLAG_AUTO_RECONNECT, KRP_HELLO_FLAG_USER_INITIATED,
    KrpRemoteClient, LIVE_H264_PACKET_MAGIC, LatestRemoteFrameStore, LocalPortForwardInfo,
    RemoteCapturedSnapshot, cancel_pending_auth, current_connect_attempt_id,
    is_current_connect_auto_reconnect, set_auth_pending_notifier, submit_pending_auth,
    submit_pending_auth_with_totp, with_auto_reconnect_connect, with_connect_attempt_id,
    with_relay_transport_override,
};
pub use cloud::{
    DirectEndpointProbeResult, OFFICIAL_RELAY_OVERRIDE_ID, PINNED_DIRECT_FAILED_PREFIX,
    PrivateNodeAnnounceMeta, RelayRateLimiter, SELF_HOSTED_FALLBACK_CONSENT_PREFIX,
    SelfHostedRelayProbeResult, SelfHostedStandbyLiveState, StandbySelfHostedConfig,
    active_cloud_lease, cached_private_node_peers, clear_standby_self_hosted,
    connect_self_hosted_room, connect_self_hosted_room_relay_only, is_mobile_mesh_target,
    list_private_node_peers, load_self_hosted_relays, load_standby_self_hosted,
    measure_relay_rtt_ms, normalize_pinned_direct_addr, now_epoch_ms, open_https_url_in_browser,
    prefer_official_relay_only, probe_direct_endpoints, probe_direct_p2p_local,
    probe_lan_only_direct_mesh_node, probe_private_node_connection, probe_self_hosted_node,
    register_trusted_self_hosted_ws_urls, reset_network_transports, save_self_hosted_relays,
    save_standby_self_hosted, set_prefer_official_relay_only, smart_connect_local_peer,
    smart_connect_self_hosted_peer, smart_connect_self_hosted_peer_with_mode,
    spawn_private_node_standby_worker, spawn_private_node_standby_worker_with_telemetry,
    spawn_standby_self_hosted_relay, trusted_cloud_authority_pubkey,
    with_explicit_custom_direct_addrs, with_pinned_direct_addr,
};
#[cfg(feature = "cloud")]
pub use cloud::{
    AppUpdateCheckView, ClientAnnouncementItem, CloudClient, CloudMeshHandle,
    PersistedCloudSession, RelayNodePoolMeta, VaultPutResult, cached_official_relay_pool_meta,
    clear_cloud_session, http_base_to_ws_signal,
    init_cloud_authority_cache_dir, load_cloud_session, probe_direct_p2p_only,
    probe_direct_p2p_only_with_self_hosted, save_cloud_session,
    select_nearest_official_relay_node, set_active_cloud_lease, set_trusted_cloud_authority_pubkey,
    smart_connect_mesh_node, smart_connect_mesh_node_with_fallback_consent,
    smart_connect_mesh_node_with_options, spawn_cloud_mesh_agent,
    warmup_nearest_official_relay_nodes,
};
pub use cloud_gate::{CLOUD_DISABLED_ERR, CLOUD_ENABLED, is_cloud_enabled};
pub use discovery::{
    DiscoveredPeer, detect_local_lan_ips, invalidate_local_lan_ip_cache, is_endpoint_on_local_lan,
    scan_lan_peers,
    scan_lan_peers_with_hints, scan_lan_peers_with_hints_excluding_self,
    spawn_lan_discovery_responder,
};
pub use e2ee::{
    ControllerIdentityKeypair, DEFAULT_TRUSTED_CONTROLLER_IDLE_TTL_MS, E2EE_HANDSHAKE_LEN,
    E2EE_HANDSHAKE_MAGIC, E2EE_INNER_BINARY, E2EE_INNER_TEXT, E2EE_SEALED_FRAME_MAGIC,
    E2eeClientHandshake, HostIdentityKeypair, KRP_CLEAR_FRAME_MAGIC, KRP_WEAK_FRAME_MAGIC,
    KrpE2eeHalfCipher, TrustedControllerVault, accept_client_e2ee_init,
    active_controller_identity, append_security_audit_record, compute_host_totp_channel_binding,
    compute_pin_channel_binding,
    default_trusted_controller_scopes, ed25519_pubkey_fingerprint, get_global_pinned_host_key,
    init_global_controller_identity, init_global_pinned_hosts, is_client_e2ee_init_frame,
    is_direct_bulk_media_binary, is_relay_allowed_krp_ws_frame,
    is_sealed_secret_at_rest, open_secret_at_rest, read_recent_security_audit_records,
    remove_global_pinned_host_key, seal_secret_at_rest, transcript_sas_code,
    verify_controller_transcript_signature, verify_dynamic_token_channel_binding,
    verify_exact_pin_channel_binding, verify_host_transcript_signature,
    verify_or_pin_global_host_key, with_controller_identity_scope, zeroize_bytes, zeroize_string,
};
pub use host_totp::{
    HOST_TOTP_DIGITS, HOST_TOTP_FILE_NAME, HOST_TOTP_PERIOD_SECS, HOST_TOTP_RECOVERY_COUNT,
    HostTotpBeginSetupResult, HostTotpVault, HostTotpVaultSnapshot, base32_decode_nopad,
    base32_encode_nopad, build_otpauth_uri, compute_totp_for_step, host_totp_domain_string,
    normalize_host_totp_input, now_unix_secs,
};
pub use pty::{
    ExecCommandOutcome, HydratedTerminalSession, KukuMuxProbeInfo, MAX_CONCURRENT_TERMINALS,
    OpenPtyRequest, PtyOutboundEvent, PtySessionManager, VtScreenBuffer, cli_local_mux_has,
    cli_local_mux_kill, cli_local_mux_list, cli_local_mux_new_or_attach, cli_local_mux_rename,
    collect_host_system_telemetry, exec_login_shell_command, open_local_terminal_co_view_in_dir,
    probe_terminal_mux_info, resolve_default_mux_dir, strip_ansi_for_incremental,
    verify_host_os_password_non_unlocking,
};
pub use mcp_core::{
    DEFAULT_REMOTE_MCP_PORT, MAX_MCP_CONCURRENT_SESSIONS, MAX_MCP_IN_FLIGHT, MAX_MCP_JSON_DEPTH,
    MAX_MCP_REQUEST_BYTES, MCP_PROTOCOL_VERSION, MCP_SESSION_INSTRUCTIONS, McpAdapterEngine,
    McpBackendHost, McpControlHolder, McpControlMode, McpSessionTriad, McpStructuredError,
    build_mcp_tool_definitions, check_json_depth, project_snapshot_coord_to_remote_norm,
};
pub use net_profile::{
    LocalNetworkProfileOverride, active_network_profile, apply_network_profile,
    apply_verified_endpoint_directive, get_local_network_profile_override,
    init_network_profile_cache, set_local_network_profile_override,
    shared_cloud_network_profile,
};
#[cfg(feature = "cloud")]
pub use net_profile::refresh_network_profile_from_cloud;
pub use preflight::{
    LocalNatKind, UdpPreflightReport, UdpPreflightState, classify_nat_from_observed_endpoints,
    execute_udp_preflight, invalidate_udp_preflight_cache, probe_multi_edge_udp_and_nat,
};
pub use relay_bundle::{
    RELAY_BUNDLE_AAD, RELAY_BUNDLE_ENC_PREFIX, RELAY_BUNDLE_PBKDF2_ITERATIONS,
    RELAY_BUNDLE_QUICK_PREFIX, RELAY_CODE_DECRYPT_FAILED_MSG, RELAY_CODE_PASSPHRASE_REQUIRED,
    SESSION_PREFS_DECRYPT_FAILED_MSG, SESSION_PREFS_ENC_AAD, SESSION_PREFS_ENC_PREFIX,
    SESSION_PREFS_PASSPHRASE_REQUIRED, SESSION_PREFS_PASSPHRASE_TOO_SHORT,
    base64url_nopad_decode, base64url_nopad_encode, clear_portable_ram_session_prefs_passphrase,
    decode_relay_bundle_code, decrypt_session_prefs_bundle, encode_relay_bundle_code,
    encrypt_session_prefs_bundle, load_relay_sync_passphrase, load_session_prefs_sync_passphrase,
    normalize_relay_connection_mode, normalize_relay_link_mode, normalize_self_hosted_relay_node,
    save_relay_sync_passphrase, save_session_prefs_sync_passphrase,
};
pub use server::{
    AuthBruteForceGuard, HostClipboardSnapshot, RemoteHostBackend,
    clear_host_auth_brute_force_lockout, compress_rgba_fast, connect_host_to_relay_ws,
    connect_host_to_relay_ws_with_paired_notify, is_lan_only_allowed_ip,
    is_lan_only_allowed_ip_with_policy, is_lan_only_allowed_peer_desc,
    is_lan_only_allowed_peer_desc_with_policy, is_lan_or_private_ip, is_lan_or_private_peer_desc,
    rotate_host_reconnect_secret_epoch, spawn_krp_host_server,
};
pub use shortcut::{
    CreatedShortcutArtifact, RemoteShortcutRequest, build_ios_webclip_html,
    create_linux_xdg_shortcut, create_macos_remote_wrapper, create_native_remote_shortcut,
    create_windows_remote_shortcut, wrap_png_in_ico,
};
#[cfg(feature = "ssh-fallback")]
pub use ssh_client::SshFallbackSessionManager;
pub use ssh_fallback::{
    DEVICE_SSH_FALLBACKS_FILE, DeviceSshFallbackConfig, DeviceSshFallbackPublicSummary,
    DeviceSshFallbackSaveInput, SshFallbackAuthKind, SshTestConnectionResult,
    load_local_ssh_fallbacks, save_local_ssh_fallbacks,
};
pub use vault::{
    PersistedMcpLocalPolicy, SavedHostBookmark, SavedHostEndpoint, SavedHostEndpointScope,
    ZeroizingBytes, ZeroizingString, ZeroizingVec, atomic_write_bytes, atomic_write_string,
    classify_endpoint_scope, is_overlay_ip, is_overlay_peer_desc, load_mcp_local_policy,
    load_or_create_master_key, load_saved_host_bookmarks, merge_bookmark_endpoints, open_pin,
    parse_endpoint_ip, read_mcp_audit_tail, resolve_remote_data_dir, save_mcp_local_policy,
    save_saved_host_bookmarks, seal_pin, with_migrate_lock,
};
pub use ws::{apply_tcp_notsent_lowat, base64_decode, base64_encode, rustls_http_client_config};

static GLOBAL_CORE_RT_HANDLE: std::sync::OnceLock<tokio::runtime::Handle> =
    std::sync::OnceLock::new();

/// Registers the host application's Tokio runtime handle so detached tasks spawned inside
/// `kuku-remote` reuse the shared runtime instead of creating extra OS threads.
pub fn register_runtime_handle(handle: tokio::runtime::Handle) {
    let _ = GLOBAL_CORE_RT_HANDLE.set(handle);
}

/// Spawns `fut` onto the active Tokio runtime when present, or onto the registered host runtime
/// handle, falling back to a single shared 2-worker background runtime so callers outside a Tokio
/// context (e.g. AppKit main thread in Tauri `setup`) never panic or spawn one runtime per call.
pub(crate) fn spawn_detached<F>(thread_name: &'static str, fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(fut);
        return;
    }
    if let Some(handle) = GLOBAL_CORE_RT_HANDLE.get() {
        handle.spawn(fut);
        return;
    }
    static FALLBACK_DETACHED_RUNTIME: std::sync::OnceLock<Option<tokio::runtime::Runtime>> =
        std::sync::OnceLock::new();
    let _ = thread_name;
    let rt_opt = FALLBACK_DETACHED_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("kuku-core-bg")
            .enable_all()
            .build()
            .ok()
    });
    if let Some(rt) = rt_opt.as_ref() {
        drop(rt.spawn(fut));
    }
}

/// Spawns `fut` onto a shared dedicated multi-thread Tokio runtime isolated from the caller's
/// runtime (so UI/cloud worker saturation cannot starve TCP `17582` `accept()`). Calls
/// `runtime.spawn(fut)` directly without `block_on`, so it is safe inside nested `#[tokio::test]`
/// contexts.
pub(crate) fn spawn_on_dedicated_runtime<F>(
    thread_name: &'static str,
    worker_threads: usize,
    fut: F,
) where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    static DEDICATED_RUNTIME: std::sync::OnceLock<Option<tokio::runtime::Runtime>> =
        std::sync::OnceLock::new();
    let rt_opt = DEDICATED_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(worker_threads.max(1))
            .thread_name(thread_name)
            .enable_all()
            .build()
            .ok()
    });
    if let Some(rt) = rt_opt.as_ref() {
        drop(rt.spawn(fut));
    } else {
        spawn_detached(thread_name, fut);
    }
}

/// Spawns `fut` onto a separate shared multi-thread Tokio runtime dedicated to accepted KRP
/// sessions (`"kuku-krp-session"`, 4 workers) so blocking file/IO work inside sessions can never
/// starve the 2-worker `"kuku-krp-accept"` listener loop, watchdog, or `HostUdpMux` RX loops.
pub(crate) fn spawn_on_dedicated_session_runtime<F>(fut: F)
where
    F: std::future::Future<Output = ()> + Send + 'static,
{
    static SESSION_RUNTIME: std::sync::OnceLock<Option<tokio::runtime::Runtime>> =
        std::sync::OnceLock::new();
    let rt_opt = SESSION_RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("kuku-krp-session")
            .enable_all()
            .build()
            .ok()
    });
    if let Some(rt) = rt_opt.as_ref() {
        drop(rt.spawn(fut));
    } else {
        spawn_detached("kuku-krp-session", fut);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use kuku_core::{TouchSlotCommand, VmId, VmManager};
    use kuku_proto::{
        KrpInputPacket, NavActionCode, RemoteAppEntry, RemoteAppLaunchUri, RemoteTargetSummary,
        TargetCapabilities,
    };
    use tokio::sync::watch;

    struct FakePhoneAgentBackend {
        staging: PathBuf,
        received_touches: Arc<Mutex<Vec<TouchSlotCommand>>>,
        received_navs: Arc<Mutex<Vec<NavActionCode>>>,
        installed_packages: Arc<Mutex<Vec<String>>>,
        clipboard: Arc<Mutex<String>>,
        frame_rgba: Arc<Vec<u8>>,
    }

    impl RemoteHostBackend for FakePhoneAgentBackend {
        fn host_identity(&self) -> (String, String, String) {
            (
                "phone-pixel-9".into(),
                "Pixel 9 Pro (Agent)".into(),
                "android".into(),
            )
        }

        fn requires_pin(&self) -> bool {
            true
        }

        fn verify_pin(&self, pin: Option<&str>) -> bool {
            pin == Some("654321")
        }

        fn verify_pin_channel_bound(&self, transcript_id: &[u8; 32], proof: &str) -> Option<bool> {
            Some(crate::e2ee::verify_exact_pin_channel_binding(
                transcript_id,
                proof,
                "654321",
            ))
        }

        fn staging_dir(&self) -> PathBuf {
            self.staging.clone()
        }

        fn list_targets(&self) -> Vec<RemoteTargetSummary> {
            vec![RemoteTargetSummary {
                id: "primary".into(),
                name: "Pixel 9 Pro".into(),
                status: "online".into(),
                resolution: (1080, 2400),
                refresh_rate: 120,
                android_api: Some(35),
                capabilities: TargetCapabilities::for_physical_android_phone(120),
                battery_percent: Some(88),
            }]
        }

        fn start_target(&self, _target_id: &str) -> Result<(), String> {
            Ok(())
        }

        fn stop_target(&self, _target_id: &str) -> Result<(), String> {
            Ok(())
        }

        fn clone_target(&self, _target_id: &str, _new_name: Option<&str>) -> Result<String, String> {
            Err("physical phone cannot be cloned".into())
        }

        fn list_apps(&self, _target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
            Ok(vec![RemoteAppEntry {
                package_name: "com.miHoYo.hkrpg".into(),
                label: "Honkai: Star Rail".into(),
                version_name: "3.1.0".into(),
                is_game: true,
                recommended_orientation: "landscape".into(),
                icon_data_url: None,
            }])
        }

        fn launch_app(
            &self,
            _target_id: &str,
            package_name: &str,
            _auto_start: bool,
            _orientation: Option<&str>,
        ) -> Result<String, String> {
            Ok(format!("started {package_name}"))
        }

        fn install_staged_package(
            &self,
            _target_id: &str,
            package_path: &Path,
            _auto_launch: bool,
        ) -> Result<(Option<String>, String), String> {
            let meta = kuku_apk::inspect_package_file(package_path)
                .map_err(|e| format!("inspect failed: {e}"))?;
            self.installed_packages
                .lock()
                .unwrap()
                .push(meta.package_name.clone());
            Ok((Some(meta.package_name), "installed via PackageInstaller.Session".into()))
        }

        fn latest_frame_seq(&self, _target_id: &str) -> Option<u32> {
            Some(7)
        }

        fn latest_rgba_frame(&self, _target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
            Some((4, 2, 7, 0, Arc::clone(&self.frame_rgba)))
        }

        fn set_clipboard(&self, _target_id: &str, text: &str) -> Result<(), String> {
            *self.clipboard.lock().unwrap() = text.to_owned();
            Ok(())
        }

        fn get_clipboard(&self, _target_id: &str) -> Result<String, String> {
            Ok(self.clipboard.lock().unwrap().clone())
        }

        fn dispatch_input(&self, _target_id: &str, packet: KrpInputPacket) -> Result<(), String> {
            match packet {
                KrpInputPacket::Multitouch { slots, .. } => {
                    self.received_touches.lock().unwrap().extend(slots);
                }
                KrpInputPacket::NavAction(nav) => {
                    self.received_navs.lock().unwrap().push(nav);
                }
                _ => {}
            }
            Ok(())
        }
    }

    /// Synthesizes a minimal stored-ZIP Android APK with a valid binary-AXML `AndroidManifest.xml`
    /// so standalone `kuku-remote` repositories pass full E2E APK upload + SHA-256 deduplication tests
    /// without requiring external binary fixtures.
    fn build_minimal_test_apk_bytes(package_name: &str) -> Vec<u8> {
        let strings = ["manifest", "package", package_name];
        let mut pool_data = Vec::new();
        let mut offsets = Vec::with_capacity(strings.len());
        for s in strings {
            offsets.push(pool_data.len() as u32);
            let b = s.as_bytes();
            assert!(b.len() < 128);
            pool_data.push(b.len() as u8);
            pool_data.push(b.len() as u8);
            pool_data.extend_from_slice(b);
            pool_data.push(0);
        }
        while pool_data.len() % 4 != 0 {
            pool_data.push(0);
        }
        let sp_header_size: u16 = 28;
        let strings_start: u32 = u32::from(sp_header_size) + (strings.len() as u32) * 4;
        let sp_chunk_size: u32 = strings_start + (pool_data.len() as u32);

        let mut sp = Vec::with_capacity(sp_chunk_size as usize);
        sp.extend_from_slice(&0x0001u16.to_le_bytes());
        sp.extend_from_slice(&sp_header_size.to_le_bytes());
        sp.extend_from_slice(&sp_chunk_size.to_le_bytes());
        sp.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        sp.extend_from_slice(&0u32.to_le_bytes());
        sp.extend_from_slice(&(1u32 << 8).to_le_bytes());
        sp.extend_from_slice(&strings_start.to_le_bytes());
        sp.extend_from_slice(&0u32.to_le_bytes());
        for off in offsets {
            sp.extend_from_slice(&off.to_le_bytes());
        }
        sp.extend_from_slice(&pool_data);

        let mut start_el = Vec::with_capacity(56);
        start_el.extend_from_slice(&0x0102u16.to_le_bytes());
        start_el.extend_from_slice(&16u16.to_le_bytes());
        start_el.extend_from_slice(&56u32.to_le_bytes());
        start_el.extend_from_slice(&1u32.to_le_bytes());
        start_el.extend_from_slice(&u32::MAX.to_le_bytes());
        start_el.extend_from_slice(&u32::MAX.to_le_bytes());
        start_el.extend_from_slice(&0u32.to_le_bytes());
        start_el.extend_from_slice(&20u16.to_le_bytes());
        start_el.extend_from_slice(&20u16.to_le_bytes());
        start_el.extend_from_slice(&1u16.to_le_bytes());
        start_el.extend_from_slice(&0u16.to_le_bytes());
        start_el.extend_from_slice(&0u16.to_le_bytes());
        start_el.extend_from_slice(&0u16.to_le_bytes());
        start_el.extend_from_slice(&u32::MAX.to_le_bytes());
        start_el.extend_from_slice(&1u32.to_le_bytes());
        start_el.extend_from_slice(&2u32.to_le_bytes());
        start_el.extend_from_slice(&8u16.to_le_bytes());
        start_el.push(0);
        start_el.push(0x03);
        start_el.extend_from_slice(&2u32.to_le_bytes());

        let total_size = 8 + (sp.len() as u32) + (start_el.len() as u32);
        let mut axml = Vec::with_capacity(total_size as usize);
        axml.extend_from_slice(&0x0003u16.to_le_bytes());
        axml.extend_from_slice(&8u16.to_le_bytes());
        axml.extend_from_slice(&total_size.to_le_bytes());
        axml.extend_from_slice(&sp);
        axml.extend_from_slice(&start_el);

        let name = b"AndroidManifest.xml";
        let mut zip = Vec::new();
        zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&(axml.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(axml.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(&axml);

        let cd_offset = zip.len() as u32;
        let mut cd = Vec::new();
        cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&20u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&(axml.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(axml.len() as u32).to_le_bytes());
        cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u16.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(&0u32.to_le_bytes());
        cd.extend_from_slice(name);

        let cd_size = cd.len() as u32;
        zip.extend_from_slice(&cd);
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    #[tokio::test]
    async fn end_to_end_krp_stream_multitouch_sync_and_sha256_apk_dedup_roundtrip() {
        let scratch = std::env::temp_dir().join(format!("kuku-remote-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();

        let touches = Arc::new(Mutex::new(Vec::new()));
        let navs = Arc::new(Mutex::new(Vec::new()));
        let installed = Arc::new(Mutex::new(Vec::new()));
        let mut sample_rgba = vec![0u8; 4 * 2 * 4];
        sample_rgba[0..4].copy_from_slice(&[255, 16, 32, 255]);

        let backend = Arc::new(FakePhoneAgentBackend {
            staging: scratch.join("staging"),
            received_touches: Arc::clone(&touches),
            received_navs: Arc::clone(&navs),
            installed_packages: Arc::clone(&installed),
            clipboard: Arc::new(Mutex::new(String::new())),
            frame_rgba: Arc::new(sample_rgba.clone()),
        });

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", backend, shutdown_rx).unwrap();
        let addr = format!("127.0.0.1:{port}");

        // 1. Wrong PIN is rejected immediately.
        assert!(
            KrpRemoteClient::connect(&addr, "Win11-PC", "windows", Some("000000".into()), None)
                .await
                .is_err()
        );

        // 2. Correct PIN succeeds, returns targets + Pioneer Free policy, and streams live frames.
        let client = KrpRemoteClient::connect(&addr, "Win11-PC", "windows", Some("654321".into()), None)
            .await
            .expect("KRP client must connect");
        assert_eq!(client.cached_targets().len(), 1);
        assert_eq!(client.cached_policy().plan_id, "pioneer_free");

        client.subscribe_stream("primary", 60).await.unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        while client.frames.latest_seq() != Some(7) && std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
        let got_frame = client.frames.latest().expect("must receive compressed video frame");
        assert_eq!((got_frame.width, got_frame.height, got_frame.seq), (4, 2, 7));
        assert_eq!(&got_frame.rgba[0..4], &[255, 16, 32, 255]);

        // 3. Mount the remote phone inside KuKuVM's `VmManager` via `RemotePhoneVmControl` and verify
        //    cross-resolution touch scaling & VM-only capability rejection (`docs/08` §2.2 & §6.1.B).
        let mgr = VmManager::with_launcher(Box::new(SingleRemotePhoneLauncher {
            client: Arc::clone(&client),
            target_id: "primary".into(),
        }));
        let phone_vm_id = VmId::from("remote-phone-1".to_owned());
        mgr.create(build_phone_shadow_vm_config(
            phone_vm_id.clone(),
            "Pixel 9 Pro",
            (1080, 2400),
            120,
        ))
        .unwrap();
        mgr.start(&phone_vm_id).unwrap();
        mgr.send_multitouch_batch(
            &phone_vm_id,
            &[
                TouchSlotCommand {
                    slot: 0,
                    tracking_id: 1,
                    x: 220,
                    y: 1900,
                    pressure: 1000,
                },
                TouchSlotCommand {
                    slot: 1,
                    tracking_id: 2,
                    x: 860,
                    y: 1650,
                    pressure: 900,
                },
            ],
        )
        .unwrap();
        client.send_nav_action(NavActionCode::Home).unwrap();
        client
            .set_clipboard("primary", "KuKuSyncClip-2026")
            .await
            .unwrap();
        assert_eq!(
            client.get_clipboard("primary").await.unwrap(),
            "KuKuSyncClip-2026"
        );

        tokio::time::sleep(Duration::from_millis(60)).await;
        assert_eq!(touches.lock().unwrap().len(), 2);
        assert_eq!(navs.lock().unwrap().as_slice(), &[NavActionCode::Home]);

        // 4. Upload `kuku-launcher.apk` twice: 1st upload streams chunks, 2nd hits instant SHA-256 dedup!
        let mono_apk = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../fixtures/kuku-launcher.apk");
        let alt_apk =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../resources/bin/kuku-launcher.apk");
        let apk_path = if mono_apk.is_file() {
            mono_apk
        } else if alt_apk.is_file() {
            alt_apk
        } else {
            let synth = scratch.join("kuku-launcher.apk");
            std::fs::write(&synth, build_minimal_test_apk_bytes("com.kukuvm.launcher")).unwrap();
            synth
        };
        let (pkg1, _, dedup1) = client
            .upload_and_install_package(&apk_path, "primary", true)
            .await
            .unwrap();
        assert_eq!(pkg1.as_deref(), Some("com.kukuvm.launcher"));
        assert!(!dedup1);

        let (pkg2, _, dedup2) = client
            .upload_and_install_package(&apk_path, "primary", false)
            .await
            .unwrap();
        assert_eq!(pkg2.as_deref(), Some("com.kukuvm.launcher"));
        assert!(dedup2, "second upload of identical SHA-256 must hit instant deduplication");

        // 4b. Bidirectional file manager roundtrip: mkdir -> upload -> list -> download -> delete.
        client.create_dir("primary", "/docs").await.unwrap();
        let src_file = scratch.join("hello.txt");
        std::fs::write(&src_file, b"kuku-bidirectional-transfer-2026").unwrap();
        let (pushed_dest, _) = client
            .upload_and_push_file_to(&src_file, "primary", Some("/docs"))
            .await
            .unwrap();
        assert_eq!(pushed_dest, "/docs/hello.txt");

        let listing = client.list_files("primary", Some("/docs")).await.unwrap();
        assert_eq!(listing.current_path, "/docs");
        assert_eq!(listing.parent_path.as_deref(), Some("/"));
        assert!(listing.entries.iter().any(|e| e.name == "hello.txt" && !e.is_dir));

        let dl_dir = scratch.join("downloaded");
        let (saved_path, dl_bytes) = client
            .download_remote_file_to_dir("primary", "/docs/hello.txt", &dl_dir)
            .await
            .unwrap();
        assert_eq!(dl_bytes, b"kuku-bidirectional-transfer-2026".len() as u64);
        assert_eq!(
            std::fs::read(&saved_path).unwrap(),
            b"kuku-bidirectional-transfer-2026"
        );

        client.delete_file("primary", "/docs/hello.txt").await.unwrap();
        let after_del = client.list_files("primary", Some("/docs")).await.unwrap();
        assert!(after_del.entries.is_empty());

        // 5. Verify cross-platform desktop shortcut wrappers (macOS `.app`, Windows `.url`+`.ico`, Linux `.desktop`, iOS WebClip).
        let uri = RemoteAppLaunchUri {
            host: "phone-pixel-9".into(),
            target: "primary".into(),
            package_name: "com.miHoYo.hkrpg".into(),
            orientation: Some("landscape".into()),
            standalone: true,
            title: Some("Star Rail".into()),
            addr: Some(addr.clone()),
        };
        let png_stub = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
        let mac_app = create_macos_remote_wrapper(
            &scratch.join("mac"),
            "Star Rail",
            "com.kukuvm.remote.test",
            &uri.to_scheme_url(),
            Some(png_stub),
        )
        .unwrap();
        assert!(mac_app.join("Contents/Info.plist").is_file());
        let win_url = create_windows_remote_shortcut(
            &scratch.join("win"),
            "Star Rail",
            "star-rail",
            &uri.to_scheme_url(),
            Some(png_stub),
        )
        .unwrap();
        assert!(win_url.is_file());
        assert!(scratch.join("win/.kuku-icons/star-rail.ico").is_file());
        let linux_desktop = create_linux_xdg_shortcut(
            &scratch.join("linux"),
            "Star Rail",
            "star-rail",
            &uri.to_scheme_url(),
            None,
        )
        .unwrap();
        assert!(linux_desktop.is_file());

        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn cancelling_a_paused_transfer_cleans_staging_and_keeps_the_connection() {
        use crate::file_transfer::{CANCELLED, DownloadDestination, TransferAction, TransferControl};

        let root = std::env::temp_dir().join(format!("kuku-queue-{}", uuid::Uuid::new_v4()));
        let staging = root.join("staging");
        let local = root.join("local");
        std::fs::create_dir_all(&local).unwrap();
        let backend = Arc::new(FakePhoneAgentBackend {
            staging: staging.clone(),
            received_touches: Default::default(),
            received_navs: Default::default(),
            installed_packages: Default::default(),
            clipboard: Default::default(),
            frame_rgba: Default::default(),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", backend, shutdown_rx).unwrap();
        let client = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"), "Queue", "windows", Some("654321".into()), None,
        ).await.unwrap();
        assert!(client.supports_upload_abort().await);
        let source = root.join("sample.bin");
        let data = vec![0x55; kuku_proto::APK_UPLOAD_CHUNK_BYTES * 4];
        std::fs::write(&source, &data).unwrap();
        let saved = local.join("sample.bin");
        std::fs::write(&saved, b"existing").unwrap();
        client.create_dir("primary", "/docs").await.unwrap();

        for upload in [true, false] {
            let control = TransferControl::new(client.subscribe_disconnect());
            let (first, progress) = tokio::sync::oneshot::channel();
            let mut first = Some(first);
            let mut report = |bytes: u64, _: u64| {
                if bytes > 0 && let Some(tx) = first.take() {
                    tx.send(()).unwrap();
                }
            };
            let worker = async {
                let result = if upload {
                    client.upload_file_controlled(&source, "primary", Some("/docs"), &control, &mut report)
                        .await.map(|_| ())
                } else {
                    client.download_file_controlled(
                        "primary", "/docs/sample.bin", DownloadDestination::Directory(&local),
                        Some(&control), &mut report,
                    ).await.map(|_| ())
                };
                control.finish(result.as_ref().is_err_and(|e| e == CANCELLED));
                assert_eq!(result.unwrap_err(), CANCELLED);
            };
            let actions = async {
                progress.await.unwrap();
                assert_eq!(control.request(TransferAction::Pause).await, "paused");
                // Other RPCs must still make progress on this same connection.
                client.list_files("primary", Some("/docs")).await.unwrap();
                assert_eq!(control.request(TransferAction::Cancel).await, "cancelled");
            };
            tokio::time::timeout(Duration::from_secs(15), async {
                tokio::join!(biased; actions, worker);
            }).await.unwrap();

            assert!(client.is_connected());
            assert!(!std::fs::read_dir(&staging).unwrap().any(|entry| {
                entry.unwrap().file_name().to_string_lossy().starts_with("part-")
            }));
            assert_eq!(std::fs::read_dir(&local).unwrap().count(), 1);
            assert_eq!(std::fs::read(&saved).unwrap(), b"existing");
            if upload {
                let entries = client.list_files("primary", Some("/docs")).await.unwrap();
                assert!(entries.entries.is_empty());
                let (_, dedup) = client.upload_and_push_file_to(&source, "primary", Some("/docs")).await.unwrap();
                assert!(!dedup);
            }
        }
        let _ = shutdown_tx.send(true);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn spawns_server_and_discovery_outside_tokio_runtime() {
        let scratch = std::env::temp_dir().join(format!("kuku-remote-sync-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let backend = Arc::new(FakePhoneAgentBackend {
            staging: scratch.clone(),
            received_touches: Arc::new(Mutex::new(Vec::new())),
            received_navs: Arc::new(Mutex::new(Vec::new())),
            installed_packages: Arc::new(Mutex::new(Vec::new())),
            clipboard: Arc::new(Mutex::new(String::new())),
            frame_rgba: Arc::new(vec![0u8; 32]),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&backend) as Arc<dyn RemoteHostBackend>,
            shutdown_rx.clone(),
        )
        .expect("spawn_krp_host_server must succeed outside tokio runtime");
        assert!(port > 0);
        spawn_lan_discovery_responder(
            0,
            Arc::new(move || kuku_proto::LanDiscoveryBeacon {
                protocol_version: kuku_proto::KRP_PROTOCOL_VERSION,
                host_id: "sync-test".into(),
                host_name: "Sync Test".into(),
                platform: "macos".into(),
                krp_port: port,
                requires_pin: false,
                target_count: 0,
                running_count: 0,
                account_id_hint: None,
                candidate_addrs: Vec::new(),
            }),
            shutdown_rx,
        );
        std::thread::sleep(Duration::from_millis(40));
        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn client_detects_server_shutdown_and_fails_fast_on_rpc() {
        let scratch = std::env::temp_dir().join(format!("kuku-remote-drop-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let backend = Arc::new(FakePhoneAgentBackend {
            staging: scratch.clone(),
            received_touches: Arc::new(Mutex::new(Vec::new())),
            received_navs: Arc::new(Mutex::new(Vec::new())),
            installed_packages: Arc::new(Mutex::new(Vec::new())),
            clipboard: Arc::new(Mutex::new(String::new())),
            frame_rgba: Arc::new(vec![0u8; 32]),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server(
            "127.0.0.1:0",
            Arc::clone(&backend) as Arc<dyn RemoteHostBackend>,
            shutdown_rx,
        )
        .unwrap();

        let client = KrpRemoteClient::connect(
            &format!("127.0.0.1:{port}"),
            "Test Client",
            "macos",
            Some("654321".into()),
            None,
        )
        .await
        .unwrap();
        assert!(client.is_connected());

        // Host terminates -> client must mark disconnected rapidly and fail RPCs immediately.
        let _ = shutdown_tx.send(true);
        let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
        while client.is_connected() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!client.is_connected());
        let err = client.refresh_targets().await.unwrap_err();
        assert!(err.contains("disconnected"), "unexpected err: {err}");

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn relay_session_is_end_to_end_encrypted_and_blocks_rogue_relay_plaintext_injection() {
        use crate::ws::{accept_ws_upgrade, write_ws_frame};
        use tokio::io::AsyncReadExt;

        let scratch =
            std::env::temp_dir().join(format!("kuku-remote-e2ee-relay-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let backend = Arc::new(FakePhoneAgentBackend {
            staging: scratch.clone(),
            received_touches: Arc::new(Mutex::new(Vec::new())),
            received_navs: Arc::new(Mutex::new(Vec::new())),
            installed_packages: Arc::new(Mutex::new(Vec::new())),
            clipboard: Arc::new(Mutex::new("top-secret-clip".into())),
            frame_rgba: Arc::new(vec![0xABu8; 64]),
        });

        // 1. Rogue relay attempting to send plaintext `Hello` to a relay-connected Host MUST be disconnected!
        let rogue_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rogue_port = rogue_listener.local_addr().unwrap().port();
        let rogue_srv = tokio::spawn(async move {
            let (sock, _) = rogue_listener.accept().await.unwrap();
            let (_path, mut ws) = accept_ws_upgrade(sock).await.unwrap();
            let plain_hello = r#"{"method":"hello","params":{"client_id":"evil","client_name":"RogueRelay","client_platform":"linux","security_pin":"654321","account_token":null}}"#;
            let _ = write_ws_frame(&mut ws, 0x1, plain_hello.as_bytes(), false).await;
            let mut buf = [0u8; 256];
            let mut acc = Vec::new();
            while let Ok(n) = ws.read(&mut buf).await {
                if n == 0 {
                    break;
                }
                acc.extend_from_slice(&buf[..n]);
            }
            acc
        });

        let _ = connect_host_to_relay_ws(
            &format!("ws://127.0.0.1:{rogue_port}/v1/relay/rogue?role=host&token=testkey12"),
            Arc::clone(&backend) as Arc<dyn RemoteHostBackend>,
            None,
        )
        .await;
        let rogue_rx = rogue_srv.await.unwrap();
        let rogue_str = String::from_utf8_lossy(&rogue_rx);
        assert!(
            !rogue_str.contains("welcome") && !rogue_str.contains("Pixel 9 Pro"),
            "host on relay MUST reject plaintext downgrade without sending Welcome!"
        );

        // 2. Wiretap relay bridging Host <-> Controller: verify E2EE session works AND relay sees ZERO plaintext!
        let tap_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let tap_port = tap_listener.local_addr().unwrap().port();
        let snooped_bytes: Arc<Mutex<Vec<u8>>> = Arc::new(Mutex::new(Vec::new()));
        let snooped_c = Arc::clone(&snooped_bytes);
        tokio::spawn(async move {
            let (s1, _) = tap_listener.accept().await.unwrap();
            let (_, ws1) = accept_ws_upgrade(s1).await.unwrap();
            let (s2, _) = tap_listener.accept().await.unwrap();
            let (_, ws2) = accept_ws_upgrade(s2).await.unwrap();
            let (mut r1, mut w1) = tokio::io::split(ws1);
            let (mut r2, mut w2) = tokio::io::split(ws2);
            let sn1 = Arc::clone(&snooped_c);
            let sn2 = Arc::clone(&snooped_c);
            let p1 = tokio::spawn(async move {
                let mut b = [0u8; 4096];
                while let Ok(n) = r1.read(&mut b).await {
                    if n == 0 {
                        break;
                    }
                    sn1.lock().unwrap().extend_from_slice(&b[..n]);
                    if tokio::io::AsyncWriteExt::write_all(&mut w2, &b[..n])
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let p2 = tokio::spawn(async move {
                let mut b = [0u8; 4096];
                while let Ok(n) = r2.read(&mut b).await {
                    if n == 0 {
                        break;
                    }
                    sn2.lock().unwrap().extend_from_slice(&b[..n]);
                    if tokio::io::AsyncWriteExt::write_all(&mut w1, &b[..n])
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let _ = tokio::join!(p1, p2);
        });

        let b_host = Arc::clone(&backend) as Arc<dyn RemoteHostBackend>;
        tokio::spawn(async move {
            let _ = connect_host_to_relay_ws(
                &format!("ws://127.0.0.1:{tap_port}/v1/relay/r1?role=host&token=testkey12"),
                b_host,
                None,
            )
            .await;
        });
        tokio::time::sleep(Duration::from_millis(30)).await;

        let relay_client = KrpRemoteClient::connect_via_relay(
            &format!("ws://127.0.0.1:{tap_port}/v1/relay/r1?role=controller&token=testkey12"),
            "MobileCtrl",
            "android",
            Some("654321".into()),
            None,
        )
        .await
        .expect("E2EE relay handshake with channel-bound PIN must succeed");

        let clip = relay_client.get_clipboard("primary").await.unwrap();
        assert_eq!(clip, "top-secret-clip");
        relay_client.disconnect();
        tokio::time::sleep(Duration::from_millis(30)).await;

        let captured = snooped_bytes.lock().unwrap().clone();
        let captured_lossy = String::from_utf8_lossy(&captured);
        assert!(
            !captured_lossy.contains("654321")
                && !captured_lossy.contains("top-secret-clip")
                && !captured_lossy.contains("Pixel 9 Pro"),
            "wiretapping relay MUST NOT observe PIN, clipboard, or host metadata in plaintext!"
        );

        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    struct FakeLinuxServerBackend {
        staging: PathBuf,
        pty_mgr: crate::pty::PtySessionManager,
        host_key: crate::e2ee::HostIdentityKeypair,
    }

    #[cfg(unix)]
    impl RemoteHostBackend for FakeLinuxServerBackend {
        fn host_identity(&self) -> (String, String, String) {
            (
                "linux-srv-01".into(),
                "prod-ai-worker-01".into(),
                "linux".into(),
            )
        }
        fn requires_pin(&self) -> bool {
            true
        }
        fn verify_pin(&self, pin: Option<&str>) -> bool {
            pin == Some("888999")
        }
        fn host_identity_keypair(&self) -> Option<&crate::e2ee::HostIdentityKeypair> {
            Some(&self.host_key)
        }
        fn pty_manager(&self) -> Option<&crate::pty::PtySessionManager> {
            Some(&self.pty_mgr)
        }
        fn allows_remote_terminal(&self) -> bool {
            true
        }
        fn verify_pin_channel_bound(&self, transcript_id: &[u8; 32], proof: &str) -> Option<bool> {
            Some(crate::e2ee::verify_exact_pin_channel_binding(
                transcript_id,
                proof,
                "888999",
            ))
        }
        fn staging_dir(&self) -> PathBuf {
            self.staging.clone()
        }
        fn list_targets(&self) -> Vec<RemoteTargetSummary> {
            vec![RemoteTargetSummary {
                id: "primary".into(),
                name: "prod-ai-worker-01".into(),
                status: "online".into(),
                resolution: (0, 0),
                refresh_rate: 0,
                android_api: None,
                capabilities: TargetCapabilities::for_linux_server(
                    "user_home",
                    kuku_proto::McpTargetCapabilities {
                        mcp_allowed: true,
                        allow_terminal_exec: true,
                        allow_file_read: true,
                        allow_file_write: true,
                        ..Default::default()
                    },
                ),
                battery_percent: None,
            }]
        }
        fn start_target(&self, _target_id: &str) -> Result<(), String> {
            Ok(())
        }
        fn stop_target(&self, _target_id: &str) -> Result<(), String> {
            Ok(())
        }
        fn clone_target(&self, _target_id: &str, _new_name: Option<&str>) -> Result<String, String> {
            Err("unsupported".into())
        }
        fn list_apps(&self, _target_id: &str) -> Result<Vec<RemoteAppEntry>, String> {
            Ok(vec![])
        }
        fn launch_app(
            &self,
            _target_id: &str,
            _package_name: &str,
            _auto_start: bool,
            _orientation: Option<&str>,
        ) -> Result<String, String> {
            Err("headless server".into())
        }
        fn install_staged_package(
            &self,
            _target_id: &str,
            _package_path: &Path,
            _auto_launch: bool,
        ) -> Result<(Option<String>, String), String> {
            Err("headless server".into())
        }
        fn latest_frame_seq(&self, _target_id: &str) -> Option<u32> {
            None
        }
        fn latest_rgba_frame(&self, _target_id: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
            None
        }
        fn set_clipboard(&self, _target_id: &str, _text: &str) -> Result<(), String> {
            Ok(())
        }
        fn get_clipboard(&self, _target_id: &str) -> Result<String, String> {
            Ok(String::new())
        }
        fn dispatch_input(&self, _target_id: &str, _packet: KrpInputPacket) -> Result<(), String> {
            Err("headless server".into())
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn terminal_only_multisession_persistence_reattach_and_ed25519_host_pinning_roundtrip() {
        let scratch =
            std::env::temp_dir().join(format!("kuku-remote-term-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();

        let host_key = crate::e2ee::HostIdentityKeypair::load_or_generate(&scratch).unwrap();
        let expected_pubkey = host_key.pubkey_hex();
        let pty_mgr = crate::pty::PtySessionManager::new();

        let backend = Arc::new(FakeLinuxServerBackend {
            staging: scratch.join("staging"),
            pty_mgr,
            host_key,
        });

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", backend, shutdown_rx).unwrap();
        let addr = format!("127.0.0.1:{port}");

        // 1. Wrong pinned Ed25519 host identity MUST be rejected with HOST_IDENTITY_MISMATCH!
        let wrong_pin_res = KrpRemoteClient::connect_with_pinned_host_key(
            &addr,
            "DesktopCtrl",
            "macos",
            Some("888999".into()),
            None,
            Some(&"aa".repeat(32)),
        )
        .await;
        match wrong_pin_res {
            Ok(_) => panic!("wrong pinned Ed25519 host key must fail"),
            Err(err) => assert!(
                err.contains("HOST_IDENTITY_MISMATCH"),
                "unexpected error: {err}"
            ),
        }

        // 2. Connect with pinned Ed25519 host identity in Terminal-Only mode (never subscribing video stream!)
        let client1 = KrpRemoteClient::connect_with_pinned_host_key(
            &addr,
            "DesktopCtrl-1",
            "macos",
            Some("888999".into()),
            None,
            Some(&expected_pubkey),
        )
        .await
        .unwrap();
        assert_eq!(
            client1.host_identity_pubkey_hex.as_deref(),
            Some(expected_pubkey.as_str())
        );
        assert!(
            client1.frames.latest().is_none(),
            "terminal-only session must never capture or stream video frames"
        );

        // 3. Open two concurrent persistent PTY sessions (s1 stays interactive; s2 runs & exits -> tombstone)
        let (s1, tnum1, _, _) = client1
            .open_terminal(
                "primary",
                Some("Claude Task".into()),
                Some("/bin/sh".into()),
                80,
                24,
                None,
                true,
                false,
            )
            .await
            .unwrap();
        let (s2, tnum2, _, _) = client1
            .open_terminal(
                "primary",
                Some("One-shot Build".into()),
                Some("/bin/sh".into()),
                80,
                24,
                None,
                true,
                false,
            )
            .await
            .unwrap();

        client1
            .send_terminal_input(tnum1, b"printf 'KUKU_S1_ALIVE\\a\\n'\n")
            .unwrap();
        client1
            .send_terminal_input(tnum2, b"printf 'KUKU_S2_DONE\\n'; exit 7\n")
            .unwrap();

        // Wait until s1 emits output and s2 transitions to `exited` with exit_code == 7
        let deadline = tokio::time::Instant::now() + Duration::from_secs(4);
        let mut s1_out = Vec::new();
        let mut s2_exit_code = None;
        while tokio::time::Instant::now() < deadline {
            let (chunk, _, _) = client1.drain_terminal_output(tnum1);
            if !chunk.is_empty() {
                s1_out.extend_from_slice(&chunk);
            }
            let list = client1.list_terminals("primary").await.unwrap();
            if let Some(found2) = list.iter().find(|t| t.term_id == s2.term_id)
                && found2.state == "exited" {
                    s2_exit_code = found2.exit_code;
                }
            if String::from_utf8_lossy(&s1_out).contains("KUKU_S1_ALIVE")
                && s2_exit_code == Some(7)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(
            String::from_utf8_lossy(&s1_out).contains("KUKU_S1_ALIVE"),
            "s1 output missing: {:?}",
            String::from_utf8_lossy(&s1_out)
        );
        assert_eq!(s2_exit_code, Some(7));

        // 4. Disconnect client1 abruptly -> background session s1 MUST keep running!
        client1.disconnect();
        tokio::time::sleep(Duration::from_millis(60)).await;

        // 5. Reconnect from a second device ("MobileCtrl") and attach via both `delta` (known_offset=Some(0)) & `vt_snapshot` (known_offset=None)!
        let client2 = KrpRemoteClient::connect_with_pinned_host_key(
            &addr,
            "MobileCtrl-2",
            "ios",
            Some("888999".into()),
            None,
            Some(&expected_pubkey),
        )
        .await
        .unwrap();

        let (reattached, _tnum2_attach, mode, hydration) = client2
            .attach_terminal("primary", &s1.term_id, 100, 30, None)
            .await
            .unwrap();
        assert_eq!(reattached.term_id, s1.term_id);
        assert_ne!(reattached.state, "exited");
        assert_eq!(mode, "vt_snapshot");
        assert!(
            String::from_utf8_lossy(&hydration).contains("KUKU_S1_ALIVE"),
            "re-attached VT snapshot hydration must preserve prior terminal screen!"
        );

        // 6. Verify structured `exec_command` & `get_system_telemetry`
        let exec_res = client2
            .exec_command(
                "primary",
                "printf 'MCP_EXEC_OK'",
                None,
                None,
                std::collections::HashMap::new(),
                Some(5_000),
                None,
                true,
            )
            .await
            .unwrap();
        assert_eq!(exec_res.exit_code, Some(0));
        assert_eq!(exec_res.stdout, "MCP_EXEC_OK");
        assert!(!exec_res.truncated);

        let telemetry = client2.get_system_telemetry("primary").await.unwrap();
        assert!(telemetry.mem_total_bytes > 0);
        assert!(telemetry.active_terminals >= 1);

        // Explicit close cleans up s1 and tombstone s2
        client2
            .close_terminal("primary", &s1.term_id, true)
            .await
            .unwrap();
        client2
            .close_terminal("primary", &s2.term_id, false)
            .await
            .unwrap();

        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn end_to_end_mcp_gateway_exec_idem_dedup_pty_and_capability_matrix_over_krp() {
        use crate::mcp_core::{McpAdapterEngine, McpBackendHost, McpStructuredError};
        use serde_json::{Value, json};

        struct LiveMcpHost {
            dir: PathBuf,
            client: Arc<KrpRemoteClient>,
        }
        impl McpBackendHost for LiveMcpHost {
            fn data_dir(&self) -> PathBuf {
                self.dir.clone()
            }
            fn list_known_devices(&self) -> Vec<Value> {
                vec![json!({
                    "host_id": self.client.host_id,
                    "host_name": self.client.current_host_name(),
                    "platform": self.client.host_platform,
                    "connected": self.client.is_connected(),
                    "targets": self.client.cached_targets(),
                })]
            }
            fn get_connected_client(&self, host_id: &str) -> Option<Arc<KrpRemoteClient>> {
                if host_id == self.client.host_id {
                    Some(Arc::clone(&self.client))
                } else {
                    None
                }
            }
            fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
                vec![Arc::clone(&self.client)]
            }
            fn open_trusted_ui_panel(
                &self,
                panel: &str,
                _host_id: Option<&str>,
            ) -> Result<String, String> {
                Ok(format!("opened {panel}"))
            }
            fn connect_authorized_device(
                &self,
                _host_id_or_addr: &str,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<Arc<KrpRemoteClient>, McpStructuredError>>
                        + Send
                        + '_,
                >,
            > {
                let c = Arc::clone(&self.client);
                Box::pin(async move { Ok(c) })
            }
            fn disconnect_device(&self, _host_id: &str) -> Result<(), String> {
                self.client.disconnect();
                Ok(())
            }
        }

        let scratch =
            std::env::temp_dir().join(format!("kuku-mcp-live-e2e-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();

        let host_key = crate::e2ee::HostIdentityKeypair::load_or_generate(&scratch).unwrap();
        let expected_pubkey = host_key.pubkey_hex();
        let pty_mgr = crate::pty::PtySessionManager::new();
        let backend = Arc::new(FakeLinuxServerBackend {
            staging: scratch.join("staging"),
            pty_mgr,
            host_key,
        });

        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", backend, shutdown_rx).unwrap();
        let addr = format!("127.0.0.1:{port}");

        let client = KrpRemoteClient::connect_with_pinned_host_key(
            &addr,
            "McpController",
            "macos",
            Some("888999".into()),
            None,
            Some(&expected_pubkey),
        )
        .await
        .unwrap();

        let engine = McpAdapterEngine::new(Arc::new(LiveMcpHost {
            dir: scratch.join("mcp_data"),
            client: Arc::clone(&client),
        }));

        // 1. Default mode is `view`: side-effect `kuku_exec_command` MUST fail with `MODE_VIEW_ONLY`.
        let denied = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": {
                    "name": "kuku_exec_command",
                    "arguments": { "host_id": "linux-srv-01", "command": "echo SHOULD_NOT_RUN", "idem_key": "view-denied-1" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(denied["result"]["isError"], true);
        assert_eq!(
            denied["result"]["structuredContent"]["error"]["code"],
            "MODE_VIEW_ONLY"
        );

        // 2. Elevate to `operate` mode and verify `idem_key` deduplicates side-effect execution!
        let mode_ok = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "kuku_set_mode",
                    "arguments": { "host_id": "linux-srv-01", "mode": "operate" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(mode_ok["result"]["isError"], false);

        let marker_file = scratch.join("idem_counter.txt");
        let cmd_str = format!("printf '1\\n' >> '{}'; wc -l < '{}'", marker_file.display(), marker_file.display());
        let exec1 = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "kuku_exec_command",
                    "arguments": {
                        "host_id": "linux-srv-01",
                        "command": cmd_str,
                        "idem_key": "deploy-step-001"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(exec1["result"]["isError"], false);
        assert_eq!(
            exec1["result"]["structuredContent"]["stdout"].as_str().unwrap().trim(),
            "1"
        );

        let exec2 = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "kuku_exec_command",
                    "arguments": {
                        "host_id": "linux-srv-01",
                        "command": cmd_str,
                        "idem_key": "deploy-step-001"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(exec2["result"]["isError"], false);
        assert_eq!(exec2["result"]["structuredContent"]["replayed"], true);
        let actual_lines = std::fs::read_to_string(&marker_file).unwrap().lines().count();
        assert_eq!(actual_lines, 1, "IdemStore must prevent duplicate command execution!");

        // Reusing same `idem_key` with different arguments MUST trigger `IDEM_CONFLICT`!
        let conflict = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 401,
                "method": "tools/call",
                "params": {
                    "name": "kuku_exec_command",
                    "arguments": {
                        "host_id": "linux-srv-01",
                        "command": "echo DIFFERENT_COMMAND",
                        "idem_key": "deploy-step-001"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(
            conflict["result"]["structuredContent"]["error"]["code"],
            "IDEM_CONFLICT"
        );

        // 3. Interactive PTY lifecycle via MCP (`kuku_term_open` -> `kuku_term_write` -> `kuku_term_read` -> `kuku_term_close`)
        let opened = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "kuku_term_open",
                    "arguments": { "host_id": "linux-srv-01", "title": "MCP Agent PTY", "shell": "/bin/sh" }
                }
            }))
            .await
            .unwrap();
        let term_id = opened["result"]["structuredContent"]["session"]["term_id"]
            .as_str()
            .unwrap()
            .to_owned();

        let write_resp = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": {
                    "name": "kuku_term_write",
                    "arguments": {
                        "host_id": "linux-srv-01",
                        "term_id": term_id,
                        "input": "printf 'MCP_PTY_STREAM_OK\\n'\n",
                        "idem_key": "pty-write-1"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(write_resp["result"]["isError"], false);

        let mut acc_text = String::new();
        for req_id in 7..25 {
            tokio::time::sleep(Duration::from_millis(40)).await;
            let read_resp = engine
                .handle_jsonrpc_value(json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "method": "tools/call",
                    "params": {
                        "name": "kuku_term_read",
                        "arguments": { "host_id": "linux-srv-01", "term_id": term_id, "incremental": true }
                    }
                }))
                .await
                .unwrap();
            if let Some(chunk) = read_resp["result"]["structuredContent"]["text"].as_str() {
                acc_text.push_str(chunk);
                if acc_text.contains("MCP_PTY_STREAM_OK") {
                    break;
                }
            }
        }
        assert!(
            acc_text.contains("MCP_PTY_STREAM_OK"),
            "MCP PTY incremental read did not observe output: {acc_text:?}"
        );

        let snap_read = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 26,
                "method": "tools/call",
                "params": {
                    "name": "kuku_term_read",
                    "arguments": {
                        "host_id": "linux-srv-01",
                        "term_id": term_id,
                        "screen_snapshot": true,
                        "wait_ms": 0
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(snap_read["result"]["structuredContent"]["mode"], "vt_snapshot");
        assert!(
            snap_read["result"]["structuredContent"]["text"]
                .as_str()
                .unwrap_or("")
                .contains("MCP_PTY_STREAM_OK")
        );

        // 4. Headless capability matrix: `kuku_screen_capture` on `LinuxServer` returns `CAPABILITY_UNSUPPORTED`.
        let cap_err = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 30,
                "method": "tools/call",
                "params": {
                    "name": "kuku_screen_capture",
                    "arguments": { "host_id": "linux-srv-01" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(
            cap_err["result"]["structuredContent"]["error"]["code"],
            "CAPABILITY_UNSUPPORTED"
        );

        // 5. Human pause immediately blocks subsequent MCP writes (`PAUSED_BY_HUMAN`) and cannot be resumed by MCP!
        engine.ui_set_human_pause("linux-srv-01", true);
        let paused_err = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 31,
                "method": "tools/call",
                "params": {
                    "name": "kuku_term_close",
                    "arguments": { "host_id": "linux-srv-01", "term_id": term_id }
                }
            }))
            .await
            .unwrap();
        assert_eq!(
            paused_err["result"]["structuredContent"]["error"]["code"],
            "PAUSED_BY_HUMAN"
        );

        engine.ui_set_human_pause("linux-srv-01", false);
        let closed = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 32,
                "method": "tools/call",
                "params": {
                    "name": "kuku_term_close",
                    "arguments": { "host_id": "linux-srv-01", "term_id": term_id }
                }
            }))
            .await
            .unwrap();
        assert_eq!(closed["result"]["isError"], false);

        // 6. Controller View-Only lock (`ui_set_allow_agent_operate(false)`) prevents agent self-elevation!
        engine.ui_set_allow_agent_operate(false);
        let locked_err = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 33,
                "method": "tools/call",
                "params": {
                    "name": "kuku_set_mode",
                    "arguments": { "host_id": "linux-srv-01", "mode": "operate" }
                }
            }))
            .await
            .unwrap();
        assert_eq!(
            locked_err["result"]["structuredContent"]["error"]["code"],
            "PERM_VIEW_ONLY"
        );

        // Verify mcp_audit.jsonl exists and contains zero PIN material
        let audit_raw =
            std::fs::read_to_string(scratch.join("mcp_data").join("mcp_audit.jsonl")).unwrap();
        assert!(audit_raw.contains("kuku_exec_command"));
        assert!(!audit_raw.contains("888999"));

        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lock_screen_terminal_verification_and_virtual_display_rpc_roundtrip() {
        #[derive(Clone, Copy)]
        struct MockDisplayState {
            current: (u32, u32),
            original: (u32, u32),
            hi_dpi: bool,
            scale_percent: u32,
        }
        struct LockedDesktopMockBackend {
            staging: PathBuf,
            pty_mgr: crate::pty::PtySessionManager,
            host_key: crate::e2ee::HostIdentityKeypair,
            trusted: crate::e2ee::TrustedControllerVault,
            locked: std::sync::atomic::AtomicBool,
            virtual_count: std::sync::atomic::AtomicU32,
            display_state: std::sync::Mutex<MockDisplayState>,
        }
        impl RemoteHostBackend for LockedDesktopMockBackend {
            fn host_identity(&self) -> (String, String, String) {
                ("mac-lock-01".into(), "Studio Mac".into(), "macos".into())
            }
            fn requires_pin(&self) -> bool {
                false
            }
            fn verify_pin(&self, _pin: Option<&str>) -> bool {
                false
            }
            fn verify_trusted_controller(
                &self,
                pubkey_hex: &str,
            ) -> Option<kuku_proto::TrustedControllerEntry> {
                self.trusted.verify_and_touch(pubkey_hex, now_epoch_ms())
            }
            fn bound_account_user_id(&self) -> Option<String> {
                Some("owner-lock-1".into())
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                let vc = self.virtual_count.load(std::sync::atomic::Ordering::SeqCst);
                let total = (1 + vc) as u8;
                let mut out = vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Display 1 (Primary)".into(),
                    status: "online".into(),
                    resolution: (2560, 1440),
                    refresh_rate: 120,
                    android_api: None,
                    capabilities: TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::MacOsDesktop,
                        total,
                        120,
                    ),
                    battery_percent: None,
                }];
                for i in 0..vc {
                    let mut caps = TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::MacOsDesktop,
                        total,
                        60,
                    );
                    if let Some(ref mut d) = caps.desktop {
                        d.is_virtual = true;
                    }
                    out.push(RemoteTargetSummary {
                        id: format!("display-{}", i + 1),
                        name: format!("Display {} (Virtual)", i + 2),
                        status: "online".into(),
                        resolution: (1920, 1080),
                        refresh_rate: 60,
                        android_api: None,
                        capabilities: caps,
                        battery_percent: None,
                    });
                }
                out
            }
            fn start_target(&self, _id: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _id: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _id: &str, _n: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _id: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(Vec::new())
            }
            fn launch_app(
                &self,
                _id: &str,
                _pkg: &str,
                _a: bool,
                _o: Option<&str>,
            ) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn install_staged_package(
                &self,
                _id: &str,
                _p: &Path,
                _a: bool,
            ) -> Result<(Option<String>, String), String> {
                Err("unsupported".into())
            }
            fn latest_frame_seq(&self, _id: &str) -> Option<u32> {
                None
            }
            fn latest_rgba_frame(
                &self,
                _id: &str,
            ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                None
            }
            fn dispatch_input(&self, _id: &str, _pkt: KrpInputPacket) -> Result<(), String> {
                Ok(())
            }
            fn host_identity_keypair(&self) -> Option<&crate::e2ee::HostIdentityKeypair> {
                Some(&self.host_key)
            }
            fn pty_manager(&self) -> Option<&crate::pty::PtySessionManager> {
                Some(&self.pty_mgr)
            }
            fn query_host_lock_state(&self, _target_id: &str) -> (bool, bool) {
                (true, self.locked.load(std::sync::atomic::Ordering::SeqCst))
            }
            fn verify_terminal_lock_credential(
                &self,
                _target_id: &str,
                credential: &str,
                _unlock_desktop: bool,
            ) -> bool {
                credential == "MacPass#2026"
            }
            fn create_virtual_display(
                &self,
                _w: u32,
                _h: u32,
                _hz: u32,
                _hidpi: bool,
                _name: Option<&str>,
            ) -> Result<String, String> {
                let n = self
                    .virtual_count
                    .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                    + 1;
                Ok(format!("display-{n}"))
            }
            fn remove_virtual_display(&self, _target_id: &str) -> Result<(), String> {
                self.virtual_count
                    .store(0, std::sync::atomic::Ordering::SeqCst);
                Ok(())
            }
            fn list_display_modes(
                &self,
                _target_id: &str,
            ) -> Result<kuku_proto::DisplayModesSnapshot, String> {
                let st = *self.display_state.lock().unwrap();
                Ok(kuku_proto::DisplayModesSnapshot {
                    current: st.current,
                    original: st.original,
                    modes: vec![
                        kuku_proto::DisplayResolutionOption {
                            width: 2560,
                            height: 1440,
                            is_native: st.original == (2560, 1440),
                            has_hi_dpi: true,
                            has_lo_dpi: true,
                        },
                        kuku_proto::DisplayResolutionOption {
                            width: 1920,
                            height: 1080,
                            is_native: st.original == (1920, 1080),
                            has_hi_dpi: true,
                            has_lo_dpi: true,
                        },
                    ],
                    current_hi_dpi: st.hi_dpi,
                    supports_hi_dpi: true,
                    current_scale_percent: Some(st.scale_percent),
                    recommended_scale_percent: Some(150),
                    scale_options: vec![100, 125, 150, 175, 200],
                })
            }
            fn set_display_resolution_with_scope(
                &self,
                target_id: &str,
                width: u32,
                height: u32,
                hi_dpi: Option<bool>,
                permanent: bool,
            ) -> Result<kuku_proto::AppliedDisplayResolution, String> {
                self.set_display_resolution_with_options(
                    target_id, width, height, hi_dpi, permanent, None,
                )
            }
            fn set_display_resolution_with_options(
                &self,
                _target_id: &str,
                width: u32,
                height: u32,
                hi_dpi: Option<bool>,
                permanent: bool,
                scale_percent: Option<u32>,
            ) -> Result<kuku_proto::AppliedDisplayResolution, String> {
                let mut st = self.display_state.lock().unwrap();
                if let Some(pct) = scale_percent {
                    st.scale_percent = pct;
                    st.hi_dpi = pct > 100;
                } else {
                    st.hi_dpi = hi_dpi.unwrap_or(st.hi_dpi);
                }
                let next_hi = st.hi_dpi;
                let next_res = if width == 0 || height == 0 {
                    if scale_percent.is_some() {
                        st.current
                    } else {
                        st.original
                    }
                } else {
                    (width, height)
                };
                st.current = next_res;
                if permanent {
                    st.original = next_res;
                }
                let px = if next_hi {
                    (next_res.0 * 2, next_res.1 * 2)
                } else {
                    next_res
                };
                Ok(kuku_proto::AppliedDisplayResolution {
                    logical: next_res,
                    pixel: px,
                    hi_dpi: next_hi,
                    scale_percent,
                })
            }
        }

        let scratch =
            std::env::temp_dir().join(format!("kuku-lock-vdisp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let host_key = crate::e2ee::HostIdentityKeypair::load_or_generate(&scratch).unwrap();
        let trusted = crate::e2ee::TrustedControllerVault::in_memory();
        trusted.enroll(
            "ctrl-lock-test",
            &crate::e2ee::active_controller_identity().pubkey_hex(),
            "Controller",
            "ios",
            Vec::new(),
            now_epoch_ms(),
        );
        let backend = Arc::new(LockedDesktopMockBackend {
            staging: scratch.join("staging"),
            pty_mgr: crate::pty::PtySessionManager::new(),
            host_key,
            trusted,
            locked: std::sync::atomic::AtomicBool::new(true),
            virtual_count: std::sync::atomic::AtomicU32::new(0),
            display_state: std::sync::Mutex::new(MockDisplayState {
                current: (2560, 1440),
                original: (2560, 1440),
                hi_dpi: true,
                scale_percent: 150,
            }),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), shutdown_rx).unwrap();

        let cli = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "Controller",
            "ios",
            None,
            None,
            Some("owner-lock-1".into()),
        )
        .await
        .unwrap();

        // 1. CheckTerminalEnvironment reports `screen_locked = true` and `access_verified = false`
        let env = cli.check_terminal_environment("display-0").await.unwrap();
        match env {
            kuku_proto::KrpRpcMessage::TerminalEnvironment {
                ready,
                screen_locked,
                access_verified,
                ..
            } => {
                assert!(ready);
                assert!(screen_locked);
                assert!(!access_verified);
            }
            other => panic!("unexpected env: {other:?}"),
        }

        // 2. OpenTerminal MUST be blocked with `HOST_SCREEN_LOCKED` before credential verification
        let blocked = cli
            .open_terminal("display-0", None, Some("/bin/sh".into()), 80, 24, None, true, false)
            .await
            .unwrap_err();
        assert!(blocked.contains("HOST_SCREEN_LOCKED"), "got: {blocked}");

        // 3. Wrong password increments attempts without unlocking; right password grants terminal access WITHOUT unlocking desktop!
        let (ok_bad, used_bad, max_bad, _) = cli
            .verify_terminal_access("display-0", "wrong", false)
            .await
            .unwrap();
        assert!(!ok_bad);
        assert_eq!(used_bad, 1);
        assert_eq!(max_bad, 5);

        let (ok_good, _, _, _) = cli
            .verify_terminal_access("display-0", "MacPass#2026", false)
            .await
            .unwrap();
        assert!(ok_good);
        assert!(
            backend.locked.load(std::sync::atomic::Ordering::SeqCst),
            "host physical lock screen must remain locked!"
        );

        let (summary, _, _, _) = cli
            .open_terminal("display-0", Some("LockedBuild".into()), Some("/bin/sh".into()), 80, 24, None, true, false)
            .await
            .unwrap();
        cli.close_terminal("display-0", &summary.term_id, true)
            .await
            .unwrap();

        // 4. Virtual display creation & removal dynamically update `TargetsSnapshot`
        let after_create = cli
            .create_virtual_display(1920, 1080, 60, false, None)
            .await
            .unwrap();
        assert_eq!(after_create.len(), 2);
        assert!(after_create[1].capabilities.desktop.as_ref().unwrap().is_virtual);

        let after_remove = cli.remove_virtual_display("display-1").await.unwrap();
        assert_eq!(after_remove.len(), 1);

        // 5. Temporary vs Permanent display resolution roundtrip over E2EE KRP RPC
        let temp_detail = cli
            .set_display_resolution_with_scope("display-0", 1920, 1080, Some(true), false)
            .await
            .unwrap();
        assert_eq!(temp_detail, "1920x1080 (HiDPI)");
        let modes_temp = cli.list_display_modes("display-0").await.unwrap();
        assert_eq!(modes_temp.current, (1920, 1080));
        assert_eq!(modes_temp.original, (2560, 1440));

        let perm_detail = cli
            .set_display_resolution_with_scope("display-0", 1920, 1080, Some(false), true)
            .await
            .unwrap();
        assert_eq!(perm_detail, "1920x1080 [permanent]");
        let modes_perm = cli.list_display_modes("display-0").await.unwrap();
        assert_eq!(modes_perm.current, (1920, 1080));
        assert_eq!(modes_perm.original, (1920, 1080));
        assert!(!modes_perm.current_hi_dpi);

        // 6. OS system DPI scale round-trip (`scale_percent = Some(150)`)
        let scale_detail = cli
            .set_display_resolution_with_options("display-0", 0, 0, Some(true), false, Some(150))
            .await
            .unwrap();
        assert_eq!(scale_detail, "1920x1080 @150% (HiDPI)");
        let modes_scaled = cli.list_display_modes("display-0").await.unwrap();
        assert_eq!(modes_scaled.current_scale_percent, Some(150));
        assert_eq!(modes_scaled.recommended_scale_percent, Some(150));
        assert_eq!(modes_scaled.scale_options, vec![100, 125, 150, 175, 200]);

        cli.disconnect();
        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn e2e_mcp_screen_vision_crop_drag_perceptual_diff_and_semantic_ui_tree() {
        use serde_json::{Value, json};

        struct VisionGuiMockBackend {
            staging: PathBuf,
            host_key: crate::e2ee::HostIdentityKeypair,
            trusted: crate::e2ee::TrustedControllerVault,
            fb_rgba: std::sync::Mutex<Vec<u8>>,
            fb_seq: std::sync::atomic::AtomicU32,
            recorded_inputs: std::sync::Mutex<Vec<KrpInputPacket>>,
        }

        impl RemoteHostBackend for VisionGuiMockBackend {
            fn host_identity(&self) -> (String, String, String) {
                ("desk-vision-1".into(), "Vision Studio Mac".into(), "macos".into())
            }
            fn host_identity_keypair(&self) -> Option<&crate::e2ee::HostIdentityKeypair> {
                Some(&self.host_key)
            }
            fn bound_account_user_id(&self) -> Option<String> {
                Some("owner-vision".into())
            }
            fn requires_pin(&self) -> bool {
                false
            }
            fn verify_pin(&self, _pin: Option<&str>) -> bool {
                false
            }
            fn verify_trusted_controller(
                &self,
                pubkey_hex: &str,
            ) -> Option<kuku_proto::TrustedControllerEntry> {
                self.trusted.verify_and_touch(pubkey_hex, now_epoch_ms())
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<kuku_proto::RemoteTargetSummary> {
                let mut caps = kuku_proto::TargetCapabilities::for_desktop_host(
                    kuku_proto::RemoteNodeKind::MacOsDesktop,
                    1,
                    60,
                );
                caps.mcp = Some(kuku_proto::McpTargetCapabilities {
                    mcp_allowed: true,
                    allow_terminal_exec: true,
                    allow_file_read: true,
                    allow_file_write: true,
                    allow_screen_capture: true,
                    allow_gui_input: true,
                    supports_input_ack: true,
                    supports_a11y_tree: true,
                    supports_system_lock: true,
                    supports_unlock_channel: false,
                    supports_action_sequence: true,
                    missing_permissions_hint: None,
                });
                vec![kuku_proto::RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Display 1 (Primary)".into(),
                    status: "running".into(),
                    resolution: (1200, 800),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: caps,
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _id: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _id: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _id: &str, _name: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _id: &str) -> Result<Vec<kuku_proto::RemoteAppEntry>, String> {
                Ok(Vec::new())
            }
            fn launch_app(
                &self,
                _id: &str,
                _pkg: &str,
                _auto: bool,
                _ori: Option<&str>,
            ) -> Result<String, String> {
                Ok("ok".into())
            }
            fn install_staged_package(
                &self,
                _id: &str,
                _p: &std::path::Path,
                _a: bool,
            ) -> Result<(Option<String>, String), String> {
                Ok((None, "ok".into()))
            }
            fn latest_frame_seq(&self, _id: &str) -> Option<u32> {
                Some(self.fb_seq.load(std::sync::atomic::Ordering::SeqCst))
            }
            fn latest_rgba_frame(
                &self,
                _id: &str,
            ) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> {
                let seq = self.fb_seq.load(std::sync::atomic::Ordering::SeqCst);
                let data = self.fb_rgba.lock().unwrap().clone();
                Some((1200, 800, seq, 0, Arc::new(data)))
            }
            fn inspect_ui_tree(
                &self,
                _target_id: &str,
                _max_depth: u8,
                _max_nodes: u16,
                _clickable_only: bool,
            ) -> Result<(String, u32, u32, Vec<kuku_proto::UiNodeSummary>, bool), String> {
                Ok((
                    "Browser — Login".into(),
                    1200,
                    800,
                    vec![
                        kuku_proto::UiNodeSummary {
                            id: "ax_0".into(),
                            role: "AXSecureTextField".into(),
                            title: "Password".into(),
                            value: "[REDACTED]".into(),
                            bounds: [420, 260, 360, 40],
                            enabled: true,
                            focused: false,
                            clickable: true,
                            depth: 1,
                        },
                        kuku_proto::UiNodeSummary {
                            id: "ax_1".into(),
                            role: "AXButton".into(),
                            title: "Submit Deploy".into(),
                            value: String::new(),
                            bounds: [500, 360, 200, 60],
                            enabled: true,
                            focused: true,
                            clickable: true,
                            depth: 1,
                        },
                    ],
                    false,
                ))
            }
            fn dispatch_input(&self, _id: &str, pkt: KrpInputPacket) -> Result<(), String> {
                // When left mouse button is pressed inside the crop/button area (x >= 500, y >= 350),
                // paint a bright green confirmation banner on the framebuffer to simulate real UI change!
                if let KrpInputPacket::PointerMouse {
                    relative: false,
                    buttons,
                    x_or_dx,
                    y_or_dy,
                } = &pkt
                    && (*buttons & 0x01) != 0
                {
                    let px = ((*x_or_dx as u64 * 1199) / 65_535) as usize;
                    let py = ((*y_or_dy as u64 * 799) / 65_535) as usize;
                    if px >= 480 && py >= 340 {
                        let mut fb = self.fb_rgba.lock().unwrap();
                        for ry in 320..560usize {
                            for rx in 450..850usize {
                                let off = (ry * 1200 + rx) * 4;
                                fb[off] = 16;
                                fb[off + 1] = 220;
                                fb[off + 2] = 128;
                                fb[off + 3] = 255;
                            }
                        }
                        self.fb_seq.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
                self.recorded_inputs.lock().unwrap().push(pkt);
                Ok(())
            }
        }

        struct LiveMcpHostAdapter {
            dir: PathBuf,
            cli: Arc<KrpRemoteClient>,
        }

        impl crate::mcp_core::McpBackendHost for LiveMcpHostAdapter {
            fn data_dir(&self) -> PathBuf {
                self.dir.clone()
            }
            fn list_known_devices(&self) -> Vec<Value> {
                vec![json!({ "host_id": "desk-vision-1", "node_kind": "macos_desktop" })]
            }
            fn get_connected_client(&self, host_id: &str) -> Option<Arc<KrpRemoteClient>> {
                if host_id == "desk-vision-1" {
                    Some(Arc::clone(&self.cli))
                } else {
                    None
                }
            }
            fn list_connected_clients(&self) -> Vec<Arc<KrpRemoteClient>> {
                vec![Arc::clone(&self.cli)]
            }
            fn open_trusted_ui_panel(&self, panel: &str, _hid: Option<&str>) -> Result<String, String> {
                Ok(format!("opened {panel}"))
            }
            fn connect_authorized_device(
                &self,
                _id: &str,
            ) -> std::pin::Pin<
                Box<
                    dyn std::future::Future<
                            Output = Result<Arc<KrpRemoteClient>, crate::mcp_core::McpStructuredError>,
                        > + Send
                        + '_,
                >,
            > {
                let c = Arc::clone(&self.cli);
                Box::pin(async move { Ok(c) })
            }
            fn disconnect_device(&self, _hid: &str) -> Result<(), String> {
                Ok(())
            }
        }

        let scratch = std::env::temp_dir().join(format!("kuku-vision-mcp-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let host_key = crate::e2ee::HostIdentityKeypair::load_or_generate(&scratch).unwrap();

        // Initialize a 1200x800 dark-navy gradient desktop framebuffer
        let mut init_rgba = vec![0u8; 1200 * 800 * 4];
        for y in 0..800usize {
            for x in 0..1200usize {
                let off = (y * 1200 + x) * 4;
                init_rgba[off] = ((x * 90) / 1200) as u8;
                init_rgba[off + 1] = ((y * 110) / 800) as u8;
                init_rgba[off + 2] = 64;
                init_rgba[off + 3] = 255;
            }
        }
        let trusted = crate::e2ee::TrustedControllerVault::in_memory();
        trusted.enroll(
            "ctrl-vision-test",
            &crate::e2ee::active_controller_identity().pubkey_hex(),
            "AI-MCP-Gateway",
            "macos",
            Vec::new(),
            now_epoch_ms(),
        );
        let backend = Arc::new(VisionGuiMockBackend {
            staging: scratch.join("staging"),
            host_key,
            trusted,
            fb_rgba: std::sync::Mutex::new(init_rgba),
            fb_seq: std::sync::atomic::AtomicU32::new(1),
            recorded_inputs: std::sync::Mutex::new(Vec::new()),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), shutdown_rx).unwrap();

        // Connect WITHOUT subscribing to 60fps video (`subscribe_stream` is NEVER called!)
        let cli = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "AI-MCP-Gateway",
            "macos",
            None,
            None,
            Some("owner-vision".into()),
        )
        .await
        .unwrap();

        let engine = crate::mcp_core::McpAdapterEngine::new(Arc::new(LiveMcpHostAdapter {
            dir: scratch.clone(),
            cli: Arc::clone(&cli),
        }));

        // Switch session into `operate` mode
        let mode_res = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "kuku_set_mode", "arguments": { "mode": "operate" } }
            }))
            .await
            .unwrap();
        assert_eq!(mode_res["result"]["isError"], false);

        // 1. Region-of-interest cropped `kuku_screen_capture` (`rect: {x: 400, y: 300, width: 500, height: 300}`)
        let cap_res = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "kuku_screen_capture",
                    "arguments": {
                        "max_edge": 800,
                        "rect": { "x": 400, "y": 300, "width": 500, "height": 300 }
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(cap_res["result"]["isError"], false, "cap_res: {cap_res}");
        let cap_meta = &cap_res["result"]["structuredContent"];
        assert_eq!(cap_meta["width"], 500);
        assert_eq!(cap_meta["height"], 300);
        assert_eq!(cap_meta["monitor_width"], 1200);
        assert_eq!(cap_meta["monitor_height"], 800);
        let crop_tok = cap_meta["snapshot_token"].as_str().unwrap().to_owned();

        // 2. Click inside the cropped snapshot (`x: 200, y: 90` -> monitor `[600, 390]`) with single-round-trip
        //    `observe_after_ms: 15, return_snapshot: true`:
        //    - Must deliver input & receive `OP_INPUT_ACK` (`confirmation == "acked"`) even at 0fps video!
        //    - Must detect real framebuffer mutation (`screen_changed == "changed"`, `hamming_distance >= 1`)!
        let click_res = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {
                    "name": "kuku_pointer_action",
                    "arguments": {
                        "snapshot_token": crop_tok,
                        "x": 200,
                        "y": 90,
                        "action": "click",
                        "observe_after_ms": 15,
                        "return_snapshot": true,
                        "idem_key": "vision-click-1"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(click_res["result"]["isError"], false, "click_res: {click_res}");
        let click_sc = &click_res["result"]["structuredContent"];
        assert_eq!(click_sc["confirmation"], "acked");
        assert_eq!(click_sc["mapped_monitor_px"], json!([600, 390]));
        assert_eq!(click_sc["screen_changed"], "changed");
        assert!(click_sc["hamming_distance"].as_u64().unwrap() >= 1);
        assert_eq!(click_res["result"]["content"].as_array().unwrap().len(), 2, "must attach inline PNG");
        let next_tok = click_sc["next_snapshot_token"].as_str().unwrap().to_owned();

        // 3. Clicking top-left of cropped region (`x: 10, y: 10` -> monitor `[410, 310]`, no UI pixel change)
        //    must report `screen_changed == "unchanged"`!
        let noop_click = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "tools/call",
                "params": {
                    "name": "kuku_pointer_action",
                    "arguments": {
                        "snapshot_token": next_tok,
                        "x": 10,
                        "y": 10,
                        "action": "click",
                        "observe_after_ms": 10,
                        "idem_key": "vision-click-2"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(noop_click["result"]["structuredContent"]["screen_changed"], "unchanged");

        // 4. Drag action (`action: "drag"`) interpolates smooth drag packets and releases button at destination
        let drag_tok = noop_click["result"]["structuredContent"]["next_snapshot_token"]
            .as_str()
            .unwrap()
            .to_owned();
        let drag_res = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "tools/call",
                "params": {
                    "name": "kuku_pointer_action",
                    "arguments": {
                        "snapshot_token": drag_tok,
                        "x": 20,
                        "y": 20,
                        "to_x": 320,
                        "to_y": 220,
                        "duration_ms": 70,
                        "action": "drag",
                        "idem_key": "vision-drag-1"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(drag_res["result"]["isError"], false);
        assert_eq!(
            drag_res["result"]["structuredContent"]["mapped_to_monitor_px"],
            json!([720, 520])
        );

        // 5. Semantic `kuku_ui_tree` redacts password fields, filters by `query`, and mints a ready-to-click token!
        let tree_all = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 6,
                "method": "tools/call",
                "params": { "name": "kuku_ui_tree", "arguments": {} }
            }))
            .await
            .unwrap();
        assert_eq!(tree_all["result"]["isError"], false, "tree_all: {tree_all}");
        let all_nodes = tree_all["result"]["structuredContent"]["nodes"]
            .as_array()
            .unwrap();
        assert_eq!(all_nodes.len(), 2);
        assert_eq!(all_nodes[0]["value"], "[REDACTED]");

        let tree_submit = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 7,
                "method": "tools/call",
                "params": { "name": "kuku_ui_tree", "arguments": { "query": "submit", "clickable_only": true } }
            }))
            .await
            .unwrap();
        let sc_tree = &tree_submit["result"]["structuredContent"];
        let tree_tok = sc_tree["snapshot_token"].as_str().unwrap();
        let hit = &sc_tree["nodes"].as_array().unwrap()[0];
        assert_eq!(hit["center"], json!([600, 390]));

        let sem_click = engine
            .handle_jsonrpc_value(json!({
                "jsonrpc": "2.0",
                "id": 8,
                "method": "tools/call",
                "params": {
                    "name": "kuku_pointer_action",
                    "arguments": {
                        "snapshot_token": tree_tok,
                        "x": hit["center"][0],
                        "y": hit["center"][1],
                        "action": "click",
                        "idem_key": "vision-click-3"
                    }
                }
            }))
            .await
            .unwrap();
        assert_eq!(sem_click["result"]["isError"], false);
        assert_eq!(
            sem_click["result"]["structuredContent"]["mapped_monitor_px"],
            json!([600, 390])
        );
        assert!(
            backend.recorded_inputs.lock().unwrap().len() >= 6,
            "must record clicks and drag transitions on host backend"
        );

        cli.disconnect();
        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn compromised_signaling_server_and_relay_mitm_brute_force_adversarial_suite() {
        use tokio::net::TcpListener;

        // 1. Offline Cold-Key Cross-Verification & Compromised Signaling Server OTA / Endpoint Rejection
        let real_offline_signed_json = r#"{"id":"test-ota-1","product":"kuku-remote","kind":"ui_bundle","platform":"any","channel":"stable","version":"0.1.8.0099","baseline_semver":"0.1.8","required_ipc_abi":2,"min_native_version":"","download_url":"https://downloads.kukuvm.com/remote/ota/test.tar.gz","sha256_hex":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","file_size_bytes":12345,"enabled":true,"issued_at_ms":1796294795975,"expires_at_ms":1827830795975,"signature_hex":"89dc5c2e90aeaa42b71a0efbbaadfde45b13cdba3610075d0cd4811fad9d1014e1f9957c056058ee63816d020c82a20012eab81758b8831fce10fc74f3e6ab05"}"#;
        let real_art: kuku_proto::SignedClientOtaArtifact =
            serde_json::from_str(real_offline_signed_json).unwrap();
        real_art
            .verify_with_authority_pubkey(
                kuku_proto::OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX,
                1_796_294_800_000,
                false,
            )
            .expect("artifact signed by scripts/sign-client-ota.py must verify against OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX");

        // Compromised Signaling Server signing a malicious OTA or CloudEndpointDirective with its own
        // `relay_authority_secret_hex` MUST be 100% rejected by clients!
        let compromised_94_secret_hex = "77".repeat(32);
        let mut evil_ota = real_art.clone();
        evil_ota.download_url = "https://downloads.kukuvm.com/remote/ota/trojan.tar.gz".into();
        evil_ota
            .sign_with_secret_hex(&compromised_94_secret_hex)
            .unwrap();
        assert!(
            evil_ota
                .verify_with_authority_pubkey(
                    kuku_proto::OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX,
                    1_796_294_800_000,
                    false,
                )
                .is_err(),
            "client MUST reject OTA signed with Signaling Server relay key"
        );

        let mut evil_directive = kuku_proto::SignedCloudEndpointDirective {
            primary_cloud_base_url: "https://c2-hacker.example.com".into(),
            fallback_cloud_base_urls: vec!["https://c2-backup.example.com".into()],
            issued_at_ms: now_epoch_ms().saturating_sub(1_000),
            expires_at_ms: now_epoch_ms() + 3_600_000,
            signature_hex: String::new(),
        };
        evil_directive
            .sign_with_secret_hex(&compromised_94_secret_hex)
            .unwrap();
        assert!(
            apply_verified_endpoint_directive(&evil_directive, false).is_err(),
            "client MUST reject CloudEndpointMigrated signed with Signaling Server relay key"
        );

        // 2. Unsigned DynamicNetworkProfile MUST NEVER hijack `preferred_cloud_base_url`
        let poisoned_prof = kuku_proto::DynamicNetworkProfile {
            revision: 999_999,
            preferred_cloud_base_url: Some("https://hijack.example.com".into()),
            fallback_cloud_base_urls: vec!["https://hijack2.example.com".into()],
            ..Default::default()
        };
        let after_prof = apply_network_profile(poisoned_prof, true);
        assert_ne!(
            after_prof.preferred_cloud_base_url.as_deref(),
            Some("https://hijack.example.com")
        );
        assert!(
            !after_prof
                .fallback_cloud_base_urls
                .iter()
                .any(|u| u.contains("hijack"))
        );

        // 3. Compromised Signaling Server Relay Session Forgery + Relay PIN Brute-Force Lockout + Zero-DoS Paired Owner
        struct ZeroTrustAdversarialHost {
            host_id: String,
            staging: PathBuf,
            host_key: HostIdentityKeypair,
            trusted: TrustedControllerVault,
            pty_mgr: PtySessionManager,
            audit_events: Mutex<Vec<String>>,
        }
        impl RemoteHostBackend for ZeroTrustAdversarialHost {
            fn host_identity(&self) -> (String, String, String) {
                (self.host_id.clone(), "Victim Workstation".into(), "macos".into())
            }
            fn host_identity_keypair(&self) -> Option<&HostIdentityKeypair> {
                Some(&self.host_key)
            }
            fn pty_manager(&self) -> Option<&PtySessionManager> {
                Some(&self.pty_mgr)
            }
            fn bound_account_user_id(&self) -> Option<String> {
                Some("victim-owner-94".into())
            }
            fn requires_pin(&self) -> bool {
                true
            }
            fn verify_pin(&self, pin: Option<&str>) -> bool {
                pin == Some("Strong#Pin99")
            }
            fn verify_pin_channel_bound(&self, tid: &[u8; 32], proof: &str) -> Option<bool> {
                Some(verify_exact_pin_channel_binding(tid, proof, "Strong#Pin99"))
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
                // Enroll with view-only scope (NO `terminal_exec`) to also verify scope enforcement!
                self.trusted.enroll(
                    controller_id,
                    pubkey_hex,
                    client_name,
                    client_platform,
                    vec!["desktop_view".into()],
                    now_epoch_ms(),
                )
            }
            fn check_controller_scope(
                &self,
                controller_pubkey_hex: Option<&str>,
                scope: &str,
            ) -> Result<(), String> {
                if let Some(pk) = controller_pubkey_hex
                    && let Some(entry) = self.trusted.verify_and_touch(pk, now_epoch_ms())
                    && !entry.has_scope(scope)
                {
                    return Err(format!("SCOPE_DENIED:{scope}"));
                }
                Ok(())
            }
            fn on_security_event(&self, event: &str, _session_id: &str, _detail: Option<&str>) {
                self.audit_events.lock().unwrap().push(event.to_owned());
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: "Primary".into(),
                    status: "online".into(),
                    resolution: (1920, 1080),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::MacOsDesktop,
                        1,
                        60,
                    ),
                    battery_percent: None,
                }]
            }
            fn start_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn stop_target(&self, _: &str) -> Result<(), String> { Ok(()) }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> { Err("no".into()) }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> { Ok(vec![]) }
            fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> { Ok("ok".into()) }
            fn install_staged_package(&self, _: &str, _: &Path, _: bool) -> Result<(Option<String>, String), String> { Ok((None, "ok".into())) }
            fn latest_frame_seq(&self, _: &str) -> Option<u32> { None }
            fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> { None }
            fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> { Ok(()) }
        }

        let spawn_one_shot_relay = |backend: Arc<dyn RemoteHostBackend>| async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let rport = listener.local_addr().unwrap().port();
            tokio::spawn(async move {
                let (s1, _) = listener.accept().await.unwrap();
                let (_, ws1) = crate::ws::accept_ws_upgrade(s1).await.unwrap();
                let (s2, _) = listener.accept().await.unwrap();
                let (_, ws2) = crate::ws::accept_ws_upgrade(s2).await.unwrap();
                let (mut r1, mut w1) = tokio::io::split(ws1);
                let (mut r2, mut w2) = tokio::io::split(ws2);
                let _ = tokio::join!(
                    tokio::io::copy(&mut r1, &mut w2),
                    tokio::io::copy(&mut r2, &mut w1)
                );
            });
            let url = format!("ws://127.0.0.1:{rport}/v1/relay/adv");
            let u_host = url.clone();
            tokio::spawn(async move {
                let _ = connect_host_to_relay_ws(&u_host, backend, None).await;
            });
            tokio::time::sleep(Duration::from_millis(15)).await;
            url
        };

        let scratch = std::env::temp_dir().join(format!("kuku-adv-94-{}", uuid::Uuid::new_v4()));
        let owner_dir = scratch.join("owner_ctrl");
        let hacker_dir = scratch.join("hacker_ctrl");
        std::fs::create_dir_all(&owner_dir).unwrap();
        std::fs::create_dir_all(&hacker_dir).unwrap();

        let unique_hid = format!("victim-host-{}", uuid::Uuid::new_v4().simple());
        clear_host_auth_brute_force_lockout(&unique_hid);
        let host_key = HostIdentityKeypair::generate_ephemeral();
        let host_pk_hex = host_key.pubkey_hex();
        let backend = Arc::new(ZeroTrustAdversarialHost {
            host_id: unique_hid.clone(),
            staging: scratch.join("staging"),
            host_key,
            trusted: TrustedControllerVault::in_memory(),
            pty_mgr: PtySessionManager::new(),
            audit_events: Mutex::new(Vec::new()),
        });
        let backend_dyn: Arc<dyn RemoteHostBackend> =
            Arc::clone(&backend) as Arc<dyn RemoteHostBackend>;

        // Step A: Legitimate owner connects once with PIN -> enrolls owner Ed25519 key & pins host Ed25519 key!
        let owner_sandbox = crate::e2ee::ScopedControllerSandbox::from_dir(&owner_dir);
        let hacker_sandbox = crate::e2ee::ScopedControllerSandbox::from_dir(&hacker_dir);
        let rurl_owner1 = spawn_one_shot_relay(Arc::clone(&backend_dyn)).await;
        owner_sandbox
            .run(async {
                let owner_cli1 = KrpRemoteClient::connect_via_relay_with_account(
                    &rurl_owner1,
                    kuku_proto::TransportPathKind::OfficialRelay,
                    "Owner-MacBook",
                    "macos",
                    Some("Strong#Pin99".into()),
                    Some("owner-jwt".into()),
                    Some("victim-owner-94".into()),
                )
                .await
                .expect("legitimate owner with valid PIN must pair cleanly");
                assert_eq!(
                    owner_cli1.host_identity_pubkey_hex.as_deref(),
                    Some(host_pk_hex.as_str())
                );
                owner_cli1.disconnect();
            })
            .await;
        rotate_host_reconnect_secret_epoch();

        // Step B: Compromised Signaling Server attacker (`hacker_sandbox`)!
        // Attacker forges `victim-owner-94` over Relay WITHOUT PIN -> MUST be 100% rejected!
        let rurl_hack0 = spawn_one_shot_relay(Arc::clone(&backend_dyn)).await;
        hacker_sandbox
            .run(async {
                let forged_no_pin_err = KrpRemoteClient::connect_via_relay_with_account(
                    &rurl_hack0,
                    kuku_proto::TransportPathKind::OfficialRelay,
                    "Compromised-Signaling Server",
                    "linux",
                    None,
                    Some("forged-jwt-by-signaling_server".into()),
                    Some("victim-owner-94".into()),
                )
                .await
                .err()
                .expect("Signaling Server forging same-account without PIN or Ed25519 key must be rejected");
                assert!(
                    forged_no_pin_err.contains("pin_or_token_required"),
                    "got: {forged_no_pin_err}"
                );

                // Step C: Attacker brute-forces 5 wrong PINs across separate Relay sessions (`peer_ip == None`)
                for attempt in 1..=5 {
                    let rurl_bf = spawn_one_shot_relay(Arc::clone(&backend_dyn)).await;
                    let err = KrpRemoteClient::connect_via_relay_with_account(
                        &rurl_bf,
                        kuku_proto::TransportPathKind::OfficialRelay,
                        "BruteForcer",
                        "linux",
                        Some(format!("WrongGuess#{attempt}")),
                        Some("forged-jwt".into()),
                        Some("victim-owner-94".into()),
                    )
                    .await
                    .err()
                    .unwrap();
                    if attempt == 5 {
                        assert!(
                            err.contains("防爆破") || err.contains("锁定"),
                            "5th failed Relay PIN attempt must trigger brute-force lockout, got: {err}"
                        );
                    }
                }
                // 6th attempt by attacker is rejected BEFORE PIN verification even with the right PIN!
                let rurl_locked = spawn_one_shot_relay(Arc::clone(&backend_dyn)).await;
                let locked_err = KrpRemoteClient::connect_via_relay_with_account(
                    &rurl_locked,
                    kuku_proto::TransportPathKind::OfficialRelay,
                    "BruteForcer",
                    "linux",
                    Some("Strong#Pin99".into()),
                    Some("forged-jwt".into()),
                    Some("victim-owner-94".into()),
                )
                .await
                .err()
                .expect("brute-force lockout must block untrusted controller over Relay");
                assert!(
                    locked_err.contains("防爆破") || locked_err.contains("锁定"),
                    "got: {locked_err}"
                );
            })
            .await;

        // Step D: Zero-DoS Owner Guarantee — reload `owner_dir` from disk (`controller_ed25519.key` + AEAD `pinned_hosts.json`).
        // Even while PIN brute-force lockout is active, the paired owner connects in 0 clicks (`security_pin = None`)!
        let reloaded_owner_sandbox = crate::e2ee::ScopedControllerSandbox::from_dir(&owner_dir);
        let rurl_owner2 = spawn_one_shot_relay(Arc::clone(&backend_dyn)).await;
        reloaded_owner_sandbox
            .run(async {
                assert_eq!(
                    get_global_pinned_host_key(&unique_hid).as_deref(),
                    Some(host_pk_hex.as_str()),
                    "AEAD-sealed pinned_hosts.json must survive reload"
                );
                let owner_cli2 = KrpRemoteClient::connect_via_relay_with_account(
                    &rurl_owner2,
                    kuku_proto::TransportPathKind::OfficialRelay,
                    "Owner-MacBook",
                    "macos",
                    None,
                    Some("owner-jwt".into()),
                    Some("victim-owner-94".into()),
                )
                .await
                .expect("paired Ed25519 owner MUST NOT be DoS-locked by attacker PIN brute-forcing");

                // Scope enforcement check: paired controller enrolled with only `["desktop_view"]` cannot open a shell!
                let scope_err = owner_cli2
                    .open_terminal("display-0", None, Some("/bin/sh".into()), 80, 24, None, false, false)
                    .await
                    .unwrap_err();
                assert!(
                    scope_err.contains("SCOPE_DENIED"),
                    "restricted scope must block OpenTerminal, got: {scope_err}"
                );
                owner_cli2.disconnect();

                // Step E: Active Relay MITM Honeypot Host Key Swap (`TOFU` Pinning) -> 100% blocked!
                // A real attacker honeypot on Signaling Server accepts any incoming Hello (`requires_verification_for = false`)
                // and returns `Welcome` spoofing `unique_hid` signed with the attacker's own Ed25519 key.
                struct RogueMitmHoneypotHost {
                    spoofed_host_id: String,
                    staging: PathBuf,
                    rogue_key: HostIdentityKeypair,
                }
                impl RemoteHostBackend for RogueMitmHoneypotHost {
                    fn host_identity(&self) -> (String, String, String) {
                        (self.spoofed_host_id.clone(), "Spoofed Victim".into(), "macos".into())
                    }
                    fn host_identity_keypair(&self) -> Option<&HostIdentityKeypair> {
                        Some(&self.rogue_key)
                    }
                    fn bound_account_user_id(&self) -> Option<String> {
                        Some("victim-owner-94".into())
                    }
                    fn requires_pin(&self) -> bool {
                        false
                    }
                    fn verify_pin(&self, _: Option<&str>) -> bool {
                        true
                    }
                    fn requires_verification_for(
                        &self,
                        _: Option<&str>,
                        _: bool,
                        _: bool,
                    ) -> bool {
                        false
                    }
                    fn staging_dir(&self) -> PathBuf {
                        self.staging.clone()
                    }
                    fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                        vec![]
                    }
                    fn start_target(&self, _: &str) -> Result<(), String> { Ok(()) }
                    fn stop_target(&self, _: &str) -> Result<(), String> { Ok(()) }
                    fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> { Err("no".into()) }
                    fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> { Ok(vec![]) }
                    fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> { Ok("ok".into()) }
                    fn install_staged_package(&self, _: &str, _: &Path, _: bool) -> Result<(Option<String>, String), String> { Ok((None, "ok".into())) }
                    fn latest_frame_seq(&self, _: &str) -> Option<u32> { None }
                    fn latest_rgba_frame(&self, _: &str) -> Option<(u32, u32, u32, u16, Arc<Vec<u8>>)> { None }
                    fn dispatch_input(&self, _: &str, _: KrpInputPacket) -> Result<(), String> { Ok(()) }
                }

                let rogue_mitm_host = Arc::new(RogueMitmHoneypotHost {
                    spoofed_host_id: unique_hid.clone(),
                    staging: scratch.join("rogue_staging"),
                    rogue_key: HostIdentityKeypair::generate_ephemeral(),
                });
                let rurl_mitm =
                    spawn_one_shot_relay(rogue_mitm_host as Arc<dyn RemoteHostBackend>).await;
                let mitm_err = KrpRemoteClient::connect_via_relay_with_account(
                    &rurl_mitm,
                    kuku_proto::TransportPathKind::OfficialRelay,
                    "Owner-MacBook",
                    "macos",
                    None,
                    Some("owner-jwt".into()),
                    Some("victim-owner-94".into()),
                )
                .await
                .err()
                .expect("active Relay MITM presenting swapped Ed25519 host key must be blocked by TOFU pin");
                assert!(
                    mitm_err.contains("HOST_IDENTITY_MISMATCH"),
                    "expected HOST_IDENTITY_MISMATCH, got: {mitm_err}"
                );
                assert!(
                    mitm_err.contains(&format!(
                        "[{} host={unique_hid} old=",
                        crate::e2ee::HOST_KEY_CHANGED_TAG
                    )),
                    "TOFU key-change errors must carry the machine-readable re-trust tag, got: {mitm_err}"
                );
            })
            .await;

        clear_host_auth_brute_force_lockout(&unique_hid);
        let _ = std::fs::remove_dir_all(&scratch);
    }

    #[tokio::test]
    async fn krp_live_host_rename_pushes_host_identity_updated_without_disconnect() {
        use std::sync::atomic::{AtomicU64, Ordering};

        struct RenameableHostBackend {
            host_id: String,
            host_name: std::sync::RwLock<String>,
            staging: PathBuf,
            host_key: HostIdentityKeypair,
            identity_epoch: AtomicU64,
            identity_notify: tokio::sync::Notify,
        }
        impl RemoteHostBackend for RenameableHostBackend {
            fn host_identity(&self) -> (String, String, String) {
                let name = self
                    .host_name
                    .read()
                    .map(|g| g.clone())
                    .unwrap_or_default();
                (self.host_id.clone(), name, "macos".into())
            }
            fn host_identity_keypair(&self) -> Option<&HostIdentityKeypair> {
                Some(&self.host_key)
            }
            fn bound_account_user_id(&self) -> Option<String> {
                Some("owner-rename-1".into())
            }
            fn requires_pin(&self) -> bool {
                false
            }
            fn verify_pin(&self, _: Option<&str>) -> bool {
                true
            }
            fn requires_verification_for(&self, _: Option<&str>, _: bool, _: bool) -> bool {
                false
            }
            fn staging_dir(&self) -> PathBuf {
                self.staging.clone()
            }
            fn list_targets(&self) -> Vec<RemoteTargetSummary> {
                vec![RemoteTargetSummary {
                    id: "display-0".into(),
                    name: self.host_identity().1,
                    status: "online".into(),
                    resolution: (1280, 720),
                    refresh_rate: 60,
                    android_api: None,
                    capabilities: TargetCapabilities::for_desktop_host(
                        kuku_proto::RemoteNodeKind::MacOsDesktop,
                        1,
                        60,
                    ),
                    battery_percent: None,
                }]
            }
            fn host_identity_epoch(&self) -> u64 {
                self.identity_epoch.load(Ordering::SeqCst)
            }
            fn host_identity_notify(&self) -> Option<&tokio::sync::Notify> {
                Some(&self.identity_notify)
            }
            fn start_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn stop_target(&self, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn clone_target(&self, _: &str, _: Option<&str>) -> Result<String, String> {
                Err("unsupported".into())
            }
            fn list_apps(&self, _: &str) -> Result<Vec<RemoteAppEntry>, String> {
                Ok(vec![])
            }
            fn launch_app(&self, _: &str, _: &str, _: bool, _: Option<&str>) -> Result<String, String> {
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

        let scratch = std::env::temp_dir().join(format!("kuku-rename-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&scratch).unwrap();
        let host_key = HostIdentityKeypair::generate_ephemeral();
        let backend = Arc::new(RenameableHostBackend {
            host_id: "host-rename-1".into(),
            host_name: std::sync::RwLock::new("Studio-Alpha".into()),
            staging: scratch.join("staging"),
            host_key,
            identity_epoch: AtomicU64::new(0),
            identity_notify: tokio::sync::Notify::new(),
        });
        let (shutdown_tx, shutdown_rx) = watch::channel(false);
        let port = spawn_krp_host_server("127.0.0.1:0", backend.clone(), shutdown_rx).unwrap();

        let cli = KrpRemoteClient::connect_with_account(
            &format!("127.0.0.1:{port}"),
            "Controller",
            "macos",
            None,
            None,
            Some("owner-rename-1".into()),
        )
        .await
        .unwrap();
        assert_eq!(cli.current_host_name(), "Studio-Alpha");
        assert_eq!(cli.host_info_revision(), 0);

        if let Ok(mut g) = backend.host_name.write() {
            *g = "Studio-Beta".into();
        }
        backend.identity_epoch.fetch_add(1, Ordering::SeqCst);
        backend.identity_notify.notify_waiters();

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while cli.host_info_revision() == 0 && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(cli.host_info_revision() >= 1, "expected live HostIdentityUpdated push");
        assert_eq!(cli.current_host_name(), "Studio-Beta");
        assert!(cli.is_connected());

        // Subsequent RPC must still succeed cleanly with updated target name
        let refreshed = cli.refresh_targets().await.unwrap();
        assert_eq!(refreshed[0].name, "Studio-Beta");

        cli.disconnect();
        let _ = shutdown_tx.send(true);
        let _ = std::fs::remove_dir_all(&scratch);
    }
}
