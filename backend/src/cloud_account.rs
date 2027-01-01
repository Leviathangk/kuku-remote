//! Compile-time gated KuKu Cloud runtime state and account persistence helpers.
//!
//! When the `cloud` Cargo feature is enabled (default), this module owns the
//! `CloudMeshHandle`, QR challenge state, OTA update check cache, and account/lease
//! persistence. When `cloud` is disabled (`--no-default-features`), all types compile
//! down to zero-sized no-ops and no `CloudClient` / cloud mesh code is linked.

use std::path::Path;
#[cfg(feature = "cloud")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(feature = "cloud")]
use std::sync::{Arc, Mutex, RwLock};

use crate::AccountSessionView;
#[cfg(feature = "cloud")]
use crate::{
    active_apk_flavor, current_os_label, resolve_local_device_name, save_account,
};

/// Whether KuKu Cloud features were compiled into `kuku-remote-backend`.
pub const CLOUD_ENABLED: bool = kuku_remote::CLOUD_ENABLED;

/// Canonical error returned when a cloud-only operation is invoked without the `cloud` feature.
pub const CLOUD_DISABLED_ERR: &str = kuku_remote::CLOUD_DISABLED_ERR;

/// Runtime helper returning whether KuKu Cloud support is compiled in.
pub const fn is_cloud_enabled() -> bool {
    kuku_remote::is_cloud_enabled()
}

#[cfg(feature = "cloud")]
pub struct SessionMaintenanceGuard(Arc<AtomicBool>);

#[cfg(feature = "cloud")]
impl Drop for SessionMaintenanceGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Encapsulates all mutable KuKu Cloud runtime handles stored on `RemoteAppState`.
#[cfg(feature = "cloud")]
pub struct CloudRuntimeState {
    pub handle: Mutex<Option<kuku_remote::CloudMeshHandle>>,
    pub handle_gen: AtomicU64,
    pub qr_challenge: Arc<Mutex<Option<crate::qr_login::ActiveDesktopQrChallenge>>>,
    #[allow(clippy::type_complexity)]
    pub cached_update_check:
        RwLock<Option<(String, String, kuku_remote::AppUpdateCheckView, std::time::Instant)>>,
    pub refresh_lock: Arc<tokio::sync::Mutex<()>>,
    pub refresh_in_flight: Arc<AtomicBool>,
    pub last_refresh_attempt_ms: AtomicU64,
    pub last_synced_profile_rev: AtomicU64,
    pub last_synced_self_name_ts_ms: AtomicU64,
}

#[cfg(feature = "cloud")]
impl Default for CloudRuntimeState {
    fn default() -> Self {
        Self::new(None)
    }
}

/// Zero-sized placeholder when compiled without the `cloud` feature.
#[cfg(not(feature = "cloud"))]
#[derive(Default)]
pub struct CloudRuntimeState;

#[cfg(feature = "cloud")]
impl CloudRuntimeState {
    /// Creates a new cloud runtime state wrapping an optional live mesh handle.
    pub fn new(handle: Option<kuku_remote::CloudMeshHandle>) -> Self {
        let initial_gen = u64::from(handle.is_some());
        Self {
            handle: Mutex::new(handle),
            handle_gen: AtomicU64::new(initial_gen),
            qr_challenge: Arc::new(Mutex::new(None)),
            cached_update_check: RwLock::new(None),
            refresh_lock: Arc::new(tokio::sync::Mutex::new(())),
            refresh_in_flight: Arc::new(AtomicBool::new(false)),
            last_refresh_attempt_ms: AtomicU64::new(0),
            last_synced_profile_rev: AtomicU64::new(0),
            last_synced_self_name_ts_ms: AtomicU64::new(0),
        }
    }

    /// Acquires a non-overlapping guard for background/reactive session maintenance.
    pub fn try_begin_session_maintenance(&self) -> Option<SessionMaintenanceGuard> {
        if self
            .refresh_in_flight
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            Some(SessionMaintenanceGuard(Arc::clone(&self.refresh_in_flight)))
        } else {
            None
        }
    }

    /// Replaces the active `CloudMeshHandle`, shutting down any previous handle first.
    pub fn replace_handle(&self, next: Option<kuku_remote::CloudMeshHandle>) {
        if let Ok(mut ch) = self.handle.lock() {
            if let Some(prev) = ch.take() {
                prev.shutdown();
            }
            *ch = next;
            self.last_synced_profile_rev.store(0, Ordering::SeqCst);
            self.last_synced_self_name_ts_ms.store(0, Ordering::SeqCst);
            self.handle_gen.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Updates the live handle's cached profile/prefs snapshot after a confirmed HTTP write
    /// and advances `last_synced_profile_rev` so subsequent sync ticks never revert the local edit.
    pub fn record_local_profile_update(
        &self,
        display_name: &str,
        avatar: &str,
        client_prefs_json: Option<&str>,
    ) {
        if let Ok(ch) = self.handle.lock()
            && let Some(ref handle) = *ch
        {
            let next_rev = handle.update_cached_profile(display_name, avatar, client_prefs_json);
            self.last_synced_profile_rev
                .fetch_max(next_rev, Ordering::SeqCst);
        }
    }
}

impl CloudRuntimeState {
    /// Shuts down the active cloud mesh handle if cloud support is compiled in.
    pub fn shutdown(&self) {
        #[cfg(feature = "cloud")]
        if let Ok(mut ch) = self.handle.lock()
            && let Some(prev) = ch.take()
        {
            prev.shutdown();
            self.last_synced_profile_rev.store(0, Ordering::SeqCst);
            self.last_synced_self_name_ts_ms.store(0, Ordering::SeqCst);
            self.handle_gen.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Requests an immediate cloud signaling reconnect when cloud support is compiled in.
    pub fn reconnect_now(&self) {
        #[cfg(feature = "cloud")]
        if let Ok(ch) = self.handle.lock()
            && let Some(h) = ch.as_ref()
        {
            h.reconnect_now();
        }
    }

    /// Collects LAN address hints from the live cloud node directory, if available.
    pub fn push_lan_hints<F: FnMut(&str)>(&self, mut push_hint: F) {
        #[cfg(feature = "cloud")]
        if let Ok(ch) = self.handle.lock()
            && let Some(ref handle) = *ch
        {
            let (_, nodes) = handle.latest_nodes();
            for node in &nodes {
                for addr in &node.lan_addrs {
                    push_hint(addr);
                }
            }
        }
        #[cfg(not(feature = "cloud"))]
        let _ = &mut push_hint;
    }

    /// Returns the monotonic generation counter for handle replacements (`0` when cloud is disabled).
    pub fn handle_gen_value(&self) -> u64 {
        #[cfg(feature = "cloud")]
        {
            self.handle_gen.load(Ordering::SeqCst)
        }
        #[cfg(not(feature = "cloud"))]
        {
            0
        }
    }
}

/// Initializes the cloud authority cache directory and active signed lease when cloud is enabled.
pub fn init_authority_cache_and_lease(
    data_dir: &Path,
    lease: Option<kuku_proto::DeviceMeshLease>,
) {
    #[cfg(feature = "cloud")]
    {
        kuku_remote::init_cloud_authority_cache_dir(data_dir);
        kuku_remote::set_active_cloud_lease(lease);
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (data_dir, lease);
    }
}

/// Clears any persisted cloud session file (`cloud_session.json`) on disk.
pub fn clear_persisted_cloud_session(data_dir: &Path) {
    #[cfg(feature = "cloud")]
    {
        kuku_remote::clear_cloud_session(data_dir);
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = std::fs::remove_file(data_dir.join("cloud_session.json"));
    }
}

/// Loads persisted `account.json` when cloud is enabled; returns empty session otherwise.
pub fn load_persisted_account(data_dir: &Path) -> AccountSessionView {
    #[cfg(feature = "cloud")]
    {
        kuku_remote::init_cloud_authority_cache_dir(data_dir);
        let acc: AccountSessionView = std::fs::read_to_string(data_dir.join("account.json"))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        #[cfg(test)]
        if acc.lease.is_some() {
            kuku_remote::set_active_cloud_lease(acc.lease.clone());
        }
        #[cfg(not(test))]
        kuku_remote::set_active_cloud_lease(acc.lease.clone());
        acc
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = data_dir;
        AccountSessionView::default()
    }
}

/// Persists `account.json` when cloud is enabled (no-op when disabled or in portable mode).
pub fn save_persisted_account(data_dir: &Path, acc: &AccountSessionView) {
    #[cfg(feature = "cloud")]
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST_ACCOUNT_JSON_HASH: AtomicU64 = AtomicU64::new(0);
        kuku_remote::init_cloud_authority_cache_dir(data_dir);
        #[cfg(test)]
        if acc.lease.is_some() {
            kuku_remote::set_active_cloud_lease(acc.lease.clone());
        }
        #[cfg(not(test))]
        kuku_remote::set_active_cloud_lease(acc.lease.clone());
        if kuku_remote::portable::is_portable_mode() || acc.trust_mode == "piv_portable" {
            return;
        }
        if let Ok(json) = serde_json::to_vec_pretty(acc) {
            let mut h: u64 = 0xcbf2_9ce4_8422_2325;
            for &b in &json {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x0100_0000_01b3);
            }
            let tag = h.max(1);
            let target = data_dir.join("account.json");
            if LAST_ACCOUNT_JSON_HASH.load(Ordering::Acquire) == tag && target.exists() {
                return;
            }
            if kuku_remote::atomic_write_bytes(&target, &json).is_ok() {
                LAST_ACCOUNT_JSON_HASH.store(tag, Ordering::Release);
            }
        }
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (data_dir, acc);
    }
}

/// Refreshes the dynamic network QoS profile from KuKu Cloud when cloud support is compiled in.
pub async fn refresh_network_profile_if_enabled(cloud_url: &str) {
    #[cfg(feature = "cloud")]
    {
        let _ = kuku_remote::refresh_network_profile_from_cloud(cloud_url).await;
    }
    #[cfg(not(feature = "cloud"))]
    {
        let _ = cloud_url;
    }
}

/// Initializes cloud session state and optional mesh handle during `RemoteAppState` boot.
#[allow(clippy::too_many_arguments)]
pub fn boot_cloud_runtime(
    data_dir: &Path,
    device_id: &str,
    device_pubkey_hex: &str,
    portable_mode: bool,
    piv_locked_boot: bool,
    publish_cloud_mesh: bool,
    defer_controller_cloud_mesh: bool,
    account: &mut AccountSessionView,
    #[cfg(feature = "role-agent")] agent_backend: &std::sync::Arc<
        crate::agent_host::LocalAgentHostBackend,
    >,
) -> CloudRuntimeState {
    #[cfg(feature = "cloud")]
    {
        let mut cloud_handle = None;

        // Temporary & PivPortable device sessions MUST never survive an app close / restart in plaintext!
        if account.trust_mode == "temporary"
            || account.trust_mode == "piv_portable"
            || piv_locked_boot
            || portable_mode
        {
            kuku_remote::clear_cloud_session(data_dir);
            *account = AccountSessionView::default();
            if !portable_mode {
                save_account(data_dir, account);
            }
        }

        if !piv_locked_boot
            && !portable_mode
            && let Some(persisted) = kuku_remote::load_cloud_session(data_dir)
        {
            let refresh_opt = Some(persisted.refresh_token.clone()).filter(|s| !s.is_empty());
            if persisted.lease.is_valid_at(kuku_remote::now_epoch_ms()) {
                account.signed_in = true;
                account.email = Some(persisted.lease.email.clone());
                account.cloud_url = Some(persisted.cloud_base_url.clone());
                account.device_id = device_id.to_owned();
                account.access_token = Some(persisted.access_token.clone());
                account.refresh_token = refresh_opt;
                account.policy = persisted.lease.policy.clone();
                if account.policy.plan_id == "pioneer_free" {
                    let latest = kuku_proto::EntitlementPolicy::pioneer_free();
                    account.policy.max_wan_fps =
                        account.policy.max_wan_fps.max(latest.max_wan_fps);
                    account.policy.max_stream_bitrate_kbps = account
                        .policy
                        .max_stream_bitrate_kbps
                        .max(latest.max_stream_bitrate_kbps);
                    account.policy.relay_rate_limit_kbps = account
                        .policy
                        .relay_rate_limit_kbps
                        .max(latest.relay_rate_limit_kbps);
                }
                account.lease = Some(persisted.lease.clone());

                #[cfg(feature = "role-agent")]
                agent_backend.set_bound_user_id(Some(persisted.lease.user_id.clone()));

                let (wol_enabled, wol_macs, wol_broadcast_addrs) = {
                    #[cfg(feature = "role-agent")]
                    {
                        agent_backend.wol_registration_tuple()
                    }
                    #[cfg(not(feature = "role-agent"))]
                    {
                        (false, Vec::new(), Vec::new())
                    }
                };
                let reg = kuku_proto::MeshDeviceRegistration {
                    device_id: device_id.to_owned(),
                    display_name: resolve_local_device_name(data_dir),
                    os_platform: current_os_label().to_owned(),
                    node_kind: crate::ops::current_node_kind(),
                    apk_flavor: Some(active_apk_flavor()),
                    public_key_hex: device_pubkey_hex.to_owned(),
                    krp_port: 0,
                    lan_addrs: Vec::new(),
                    wan_addrs: Vec::new(),
                    wol_enabled,
                    wol_macs,
                    wol_broadcast_addrs,
                    requires_pin: {
                        #[cfg(feature = "role-agent")]
                        {
                            agent_backend.requires_pin()
                        }
                        #[cfg(not(feature = "role-agent"))]
                        {
                            false
                        }
                    },
                    targets: Vec::new(),
                    ext: kuku_proto::KrpExtBag::new(),
                };
                #[cfg(feature = "role-agent")]
                let lan_only_boot = agent_backend.is_lan_only_mode();
                #[cfg(not(feature = "role-agent"))]
                let lan_only_boot = false;
                if publish_cloud_mesh && !defer_controller_cloud_mesh && !lan_only_boot {
                    cloud_handle = Some(kuku_remote::spawn_cloud_mesh_agent(
                        persisted.cloud_base_url,
                        persisted.access_token,
                        reg,
                        account.policy.clone(),
                        None,
                    ));
                }
            } else if refresh_opt.is_some() {
                account.signed_in = false;
                account.email = Some(persisted.lease.email.clone());
                account.cloud_url = Some(persisted.cloud_base_url.clone());
                account.device_id = device_id.to_owned();
                account.refresh_token = refresh_opt;
            }
        }

        CloudRuntimeState::new(cloud_handle)
    }

    #[cfg(not(feature = "cloud"))]
    {
        let _ = (
            data_dir,
            device_id,
            device_pubkey_hex,
            portable_mode,
            piv_locked_boot,
            publish_cloud_mesh,
            defer_controller_cloud_mesh,
        );
        #[cfg(feature = "role-agent")]
        let _ = agent_backend;
        *account = AccountSessionView::default();
        CloudRuntimeState
    }
}
