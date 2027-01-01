//! UI-agnostic shared operations for `kuku-remote-backend`.
//! Used identically by `kuku-remote-app` (Tauri 2 Full) and `kuku-remote-lite` (`cpui` Lite).

use std::path::Path;
use std::sync::Arc;

#[cfg(feature = "cloud")]
use kuku_proto::{
    CloudAuthCaptchaResponse, CloudAuthContextResponse, CloudEmailCodeLoginRequest,
    CloudLoginRequest, CloudRegisterRequest, CloudSendAuthEmailCodeRequest,
    CloudSendAuthEmailCodeResponse, EntitlementPolicy, MeshDeviceRegistration,
    OfficialRelayNodeCert,
};
use kuku_proto::{
    DEFAULT_OFFICIAL_CLOUD_URL, MeshNodeSummary, RemoteNodeKind, RemoteTargetSummary,
    SelfHostedRelayNode,
};
#[cfg(feature = "role-agent")]
use kuku_remote::RemoteHostBackend;
#[cfg(feature = "cloud")]
use kuku_remote::{
    CloudClient, PersistedCloudSession, clear_cloud_session, save_cloud_session,
    spawn_cloud_mesh_agent,
};
use kuku_remote::{
    OFFICIAL_RELAY_OVERRIDE_ID, SelfHostedRelayProbeResult, StandbySelfHostedConfig,
    decode_relay_bundle_code, encode_relay_bundle_code, load_relay_sync_passphrase,
    load_session_prefs_sync_passphrase, normalize_relay_connection_mode, normalize_relay_link_mode,
    normalize_self_hosted_relay_node, probe_self_hosted_node, save_relay_sync_passphrase,
    save_self_hosted_relays, save_session_prefs_sync_passphrase,
};

#[cfg(any(feature = "cloud", feature = "role-agent"))]
use crate::active_apk_flavor;
use crate::{AccountSessionView, AgentHostStatusView, RemoteAppState, current_os_label, save_account};

#[cfg_attr(not(feature = "cloud"), allow(dead_code))]
type HostRegistrationTuple = (
    u16,
    Vec<String>,
    Vec<RemoteTargetSummary>,
    Option<Arc<dyn kuku_remote::RemoteHostBackend>>,
);

/// Persists `AccountSessionView` while enforcing zero-disk-footprint rules for temporary sessions:
/// - When `session.signed_in && session.trust_mode == "temporary"`, wipes `cloud_session.json` and
///   writes a blank `AccountSessionView::default()` to `account.json`, then restores `session.lease`
///   into process RAM (`set_active_cloud_lease`) so outbound KRP handshakes carry `account_lease`.
/// - Otherwise delegates to `save_account`, persisting `account.json` and updating `active_cloud_lease`.
pub fn persist_account_respecting_trust_mode(
    data_dir: &Path,
    session: &AccountSessionView,
) {
    if kuku_remote::portable::is_portable_mode()
        || (session.signed_in
            && (session.trust_mode == "temporary" || session.trust_mode == "piv_portable"))
    {
        if !kuku_remote::portable::is_read_only_portable() {
            crate::cloud_account::clear_persisted_cloud_session(data_dir);
        }
        if !kuku_remote::portable::is_portable_mode() {
            save_account(data_dir, &AccountSessionView::default());
        }
        crate::cloud_account::init_authority_cache_and_lease(data_dir, session.lease.clone());
    } else {
        save_account(data_dir, session);
    }
}

/// Defensively restores `kuku_remote::active_cloud_lease()` from `state.account` when empty so
/// in-memory-only temporary sessions never drift before an outbound KRP handshake.
pub fn ensure_active_cloud_lease_synced(state: &RemoteAppState) {
    #[cfg(feature = "cloud")]
    if kuku_remote::active_cloud_lease().is_none()
        && let Ok(acc) = state.account.read()
        && acc.signed_in
        && let Some(ref lease) = acc.lease
    {
        kuku_remote::set_active_cloud_lease(Some(lease.clone()));
    }
    #[cfg(not(feature = "cloud"))]
    let _ = state;
}

pub fn sync_account_from_cloud_handle(state: &RemoteAppState) -> Option<AccountSessionView> {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = state;
        None
    }
    #[cfg(feature = "cloud")]
    {
        let (latest_prof, latest_prefs, latest_policy) = {
            let ch = state.cloud.handle.lock().ok()?;
            let handle = ch.as_ref()?;
            (
                handle.latest_profile(),
                handle.latest_client_prefs_json(),
                handle.current_policy(),
            )
        };
        sync_account_from_cloud_handle_parts(state, latest_prof, latest_prefs, latest_policy)
    }
}

#[cfg(feature = "cloud")]
fn sync_account_from_cloud_handle_parts(
    state: &RemoteAppState,
    latest_prof: Option<(u64, String, String)>,
    latest_prefs: Option<String>,
    latest_policy: EntitlementPolicy,
) -> Option<AccountSessionView> {
    let (latest_prof, latest_prefs, latest_policy) = (latest_prof, latest_prefs, latest_policy);
    let mut updated = state.account.read().ok()?.clone();
    if !updated.signed_in {
        return None;
    }
    let mut changed = false;
    let last_rev = state
        .cloud
        .last_synced_profile_rev
        .load(std::sync::atomic::Ordering::SeqCst);
    let prof_is_newer = latest_prof
        .as_ref()
        .is_some_and(|(rev, _, _)| *rev > last_rev);
    if let Some((rev, disp_name, avatar)) = latest_prof
        && rev > last_rev
    {
        state
            .cloud
            .last_synced_profile_rev
            .fetch_max(rev, std::sync::atomic::Ordering::SeqCst);
        let next_name = disp_name.trim().to_owned();
        if !next_name.is_empty() && updated.display_name.as_deref() != Some(next_name.as_str()) {
            updated.display_name = Some(next_name);
            changed = true;
        }
        let next_avatar = if avatar.trim().is_empty() {
            None
        } else {
            Some(avatar.trim().to_owned())
        };
        if updated.avatar != next_avatar {
            updated.avatar = next_avatar;
            changed = true;
        }
    }
    if prof_is_newer
        && let Some(cp) = latest_prefs.filter(|s| !s.is_empty())
        && updated.client_prefs_json.as_deref() != Some(cp.as_str())
    {
        updated.client_prefs_json = Some(cp);
        changed = true;
    }
    if updated.policy != latest_policy {
        updated.policy = latest_policy;
        changed = true;
    }
    if !changed {
        return None;
    }
    if let Ok(mut g) = state.account.write() {
        *g = updated.clone();
    }
    persist_account_respecting_trust_mode(&state.data_dir, &updated);
    Some(updated)
}

pub fn get_account_session(state: &RemoteAppState) -> AccountSessionView {
    let _ = sync_account_from_cloud_handle(state);
    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut view = state
        .account
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    #[cfg(feature = "cloud")]
    if let Ok(ch) = state.cloud.handle.lock() {
        if let Some(ref handle) = *ch {
            view.cloud_online = handle.is_online();
            view.cloud_error = handle.last_error();
        } else {
            view.cloud_online = false;
            if state.is_lan_only_mode() {
                view.cloud_error = None;
            }
        }
    }
    view
}

/// Pioneer Early-Access account registration / sign-in (`docs/08` §8.1):
/// - Defaults to `DEFAULT_OFFICIAL_CLOUD_URL` (`https://api.kukuvm.com`) unless `mode == "lan"`.
/// - Authenticates or registers against `KuKu Cloud`, persists a 7-day `DeviceMeshLease`,
///   and maintains live `/v1/signal` device mesh sync so VMs & phones connect with zero IP setup.
pub fn current_node_kind() -> RemoteNodeKind {
    if cfg!(target_os = "android") || cfg!(target_os = "ios") {
        RemoteNodeKind::AndroidDevice
    } else if cfg!(target_os = "macos") {
        RemoteNodeKind::MacOsDesktop
    } else if cfg!(target_os = "linux") {
        RemoteNodeKind::LinuxDesktop
    } else {
        RemoteNodeKind::WindowsDesktop
    }
}

#[cfg(feature = "cloud")]
pub async fn get_cloud_auth_context(
    cloud_url: Option<String>,
    state: &RemoteAppState,
) -> Result<CloudAuthContextResponse, String> {
    let url = cloud_url
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            state
                .account
                .read()
                .ok()
                .and_then(|a| a.cloud_url.clone())
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    CloudClient::new(&url).get_auth_context().await
}

#[cfg(feature = "cloud")]
pub async fn get_cloud_auth_captcha(
    cloud_url: Option<String>,
    state: &RemoteAppState,
) -> Result<CloudAuthCaptchaResponse, String> {
    let url = cloud_url
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            state
                .account
                .read()
                .ok()
                .and_then(|a| a.cloud_url.clone())
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    CloudClient::new(&url).get_auth_captcha().await
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
pub async fn send_cloud_auth_email_code(
    purpose: String,
    email: String,
    captcha_id: Option<String>,
    captcha_code: Option<String>,
    turnstile_token: Option<String>,
    locale: Option<String>,
    cloud_url: Option<String>,
    state: &RemoteAppState,
) -> Result<CloudSendAuthEmailCodeResponse, String> {
    let url = cloud_url
        .map(|s| s.trim().trim_end_matches('/').to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            state
                .account
                .read()
                .ok()
                .and_then(|a| a.cloud_url.clone())
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    CloudClient::new(&url)
        .send_auth_email_code(&CloudSendAuthEmailCodeRequest {
            purpose,
            email,
            captcha_id,
            captcha_code,
            turnstile_token,
            locale,
        })
        .await
}

#[cfg(feature = "cloud")]
pub async fn sign_in_pioneer_account(
    email: String,
    password: Option<String>,
    display_name: Option<String>,
    mode: Option<String>,
    cloud_url: Option<String>,
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    Box::pin(sign_in_pioneer_account_inner(
        email,
        password,
        display_name,
        mode,
        cloud_url,
        None,
        None,
        None,
        state,
    ))
    .await
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
pub async fn sign_in_pioneer_account_with_verification(
    email: String,
    password: Option<String>,
    display_name: Option<String>,
    mode: Option<String>,
    cloud_url: Option<String>,
    email_code: Option<String>,
    turnstile_token: Option<String>,
    login_method: Option<String>,
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    Box::pin(sign_in_pioneer_account_inner(
        email,
        password,
        display_name,
        mode,
        cloud_url,
        email_code,
        turnstile_token,
        login_method,
        state,
    ))
    .await
}

#[cfg(feature = "cloud")]
#[allow(clippy::too_many_arguments)]
async fn sign_in_pioneer_account_inner(
    email: String,
    password: Option<String>,
    display_name: Option<String>,
    mode: Option<String>,
    cloud_url: Option<String>,
    email_code: Option<String>,
    turnstile_token: Option<String>,
    login_method: Option<String>,
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    let clean = email.trim().to_owned();
    if !clean.contains('@') || clean.len() < 5 {
        return Err("please enter a valid email address".into());
    }
    let clean_mode = mode
        .as_deref()
        .unwrap_or("login")
        .trim()
        .to_ascii_lowercase();
    let clean_login_method = login_method
        .as_deref()
        .unwrap_or("password")
        .trim()
        .to_ascii_lowercase();
    let clean_password = password.unwrap_or_default();
    let clean_email_code = email_code
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let clean_turnstile = turnstile_token
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let clean_display_name = display_name
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let clean_cloud = if clean_mode == "lan" {
        None
    } else {
        Some(
            cloud_url
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned()),
        )
    };

    let node_kind = current_node_kind();

    let session = if let Some(ref url) = clean_cloud {
        let is_email_code_login = clean_mode != "register" && clean_login_method == "email_code";
        if clean_mode == "register" && clean_password.chars().count() < 6 {
            return Err("password must be at least 6 characters".into());
        }
        if is_email_code_login {
            if clean_email_code.is_none() {
                return Err("请输入发送至您邮箱的 6 位数字验证码".into());
            }
        } else if clean_password.is_empty() {
            return Err("password is required to sign in to KuKu Cloud".into());
        }

        let cli = CloudClient::new(url);
        let device_name = crate::resolve_local_device_name(&state.data_dir);
        let pk_hex = state.device_pubkey_hex.clone();
        let res = if clean_mode == "register" {
            cli.register_with_verification(
                &CloudRegisterRequest {
                    email: clean.clone(),
                    password: clean_password,
                    display_name: clean_display_name.unwrap_or_default(),
                    device_id: state.device_id.clone(),
                    device_name,
                    os_platform: current_os_label().to_owned(),
                    node_kind,
                    apk_flavor: Some(active_apk_flavor()),
                    public_key_hex: pk_hex,
                },
                clean_email_code.as_deref(),
                clean_turnstile.as_deref(),
            )
            .await?
        } else if is_email_code_login {
            match cli
                .login_with_email_code_mfa(
                    &CloudEmailCodeLoginRequest {
                        email: clean.clone(),
                        email_code: clean_email_code.unwrap_or_default(),
                        device_id: state.device_id.clone(),
                        device_name,
                        os_platform: current_os_label().to_owned(),
                        node_kind,
                        apk_flavor: Some(active_apk_flavor()),
                        public_key_hex: pk_hex,
                    },
                    clean_turnstile.as_deref(),
                )
                .await?
            {
                kuku_proto::cloud::CloudLoginOrMfaResponse::Authenticated(login_res) => *login_res,
                kuku_proto::cloud::CloudLoginOrMfaResponse::MfaRequired(challenge) => {
                    return Err(format!(
                        "MFA_REQUIRED:{}",
                        serde_json::to_string(&challenge).unwrap_or_default()
                    ));
                }
            }
        } else {
            match cli
                .login_mfa_with_turnstile(
                    &CloudLoginRequest {
                        email: clean.clone(),
                        password: clean_password,
                        device_id: state.device_id.clone(),
                        device_name,
                        os_platform: current_os_label().to_owned(),
                        node_kind,
                        apk_flavor: Some(active_apk_flavor()),
                        public_key_hex: pk_hex,
                    },
                    clean_turnstile.as_deref(),
                )
                .await?
            {
                kuku_proto::cloud::CloudLoginOrMfaResponse::Authenticated(login_res) => *login_res,
                kuku_proto::cloud::CloudLoginOrMfaResponse::MfaRequired(challenge) => {
                    return Err(format!(
                        "MFA_REQUIRED:{}",
                        serde_json::to_string(&challenge).unwrap_or_default()
                    ));
                }
            }
        };

        if kuku_remote::portable::is_portable_mode() {
            clear_cloud_session(&state.data_dir);
        } else {
            let _ = save_cloud_session(
                &state.data_dir,
                &PersistedCloudSession {
                    cloud_base_url: url.clone(),
                    access_token: res.access_token.clone(),
                    refresh_token: res.refresh_token.clone(),
                    lease: res.lease.clone(),
                },
            );
        }

        #[cfg(all(
            feature = "role-agent",
            any(
                target_os = "android",
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            )
        ))]
        let (krp_port, lan_addrs, targets, host_backend): HostRegistrationTuple = {
            state
                .agent_backend
                .set_bound_user_id(Some(res.lease.user_id.clone()));
            #[cfg(not(mobile))]
            maybe_auto_restore_hosting_after_login(state, "trusted");
            if !state.agent_backend.is_shield_paused() {
                if state.agent_backend.krp_port() == 0 {
                    state
                        .agent_backend
                        .start_lan_listener(state.agent_backend.preferred_krp_port());
                }
                (
                    state.agent_backend.krp_port(),
                    state.agent_backend.lan_addrs_if_listening(),
                    state.agent_backend.list_targets(),
                    Some(Arc::clone(&state.agent_backend) as Arc<dyn kuku_remote::RemoteHostBackend>),
                )
            } else {
                (0, Vec::new(), Vec::new(), None)
            }
        };
        #[cfg(not(all(
            feature = "role-agent",
            any(
                target_os = "android",
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            )
        )))]
        let (krp_port, lan_addrs, targets, host_backend): HostRegistrationTuple = (0, Vec::new(), Vec::new(), None);

        let (wol_enabled, wol_macs, wol_broadcast_addrs) = {
            #[cfg(feature = "role-agent")]
            {
                state.agent_backend.wol_registration_tuple()
            }
            #[cfg(not(feature = "role-agent"))]
            {
                (false, Vec::new(), Vec::new())
            }
        };

        let reg = MeshDeviceRegistration {
            device_id: state.device_id.clone(),
            display_name: crate::resolve_local_device_name(&state.data_dir),
            os_platform: current_os_label().to_owned(),
            node_kind,
            apk_flavor: Some(active_apk_flavor()),
            public_key_hex: state.device_pubkey_hex.clone(),
            krp_port,
            lan_addrs,
            wan_addrs: Vec::new(),
            wol_enabled,
            wol_macs,
            wol_broadcast_addrs,
            requires_pin: {
                #[cfg(all(
                    feature = "role-agent",
                    any(
                        target_os = "android",
                        target_os = "macos",
                        target_os = "windows",
                        target_os = "linux"
                    )
                ))]
                {
                    state.agent_backend.requires_pin()
                }
                #[cfg(not(all(
                    feature = "role-agent",
                    any(
                        target_os = "android",
                        target_os = "macos",
                        target_os = "windows",
                        target_os = "linux"
                    )
                )))]
                {
                    false
                }
            },
            targets,
            ext: kuku_proto::KrpExtBag::new(),
        };
        let (initial_online, initial_err) = if !state.is_lan_only_mode() {
            let handle = spawn_cloud_mesh_agent(
                url.clone(),
                res.access_token.clone(),
                reg,
                res.policy.clone(),
                host_backend,
            );
            let on = handle.is_online();
            let err = handle.last_error();
            state.replace_cloud_handle(Some(handle));
            (on, err)
        } else {
            state.replace_cloud_handle(None);
            (false, None)
        };

        AccountSessionView {
            signed_in: true,
            email: Some(res.email),
            display_name: Some(res.display_name),
            avatar: Some(res.avatar).filter(|s| !s.is_empty()),
            client_prefs_json: None,
            cloud_url: Some(url.clone()),
            device_id: state.device_id.clone(),
            access_token: Some(res.access_token),
            refresh_token: Some(res.refresh_token),
            lease: Some(res.lease),
            policy: res.policy,
            cloud_online: initial_online,
            cloud_error: initial_err,
            trust_mode: "trusted".into(),
            temp_idle_timeout_mins: 30,
        }
    } else {
        #[cfg(feature = "role-agent")]
        state.agent_backend.set_bound_user_id(Some(clean.clone()));

        let name = clean.split('@').next().unwrap_or("KuKu User").to_owned();
        AccountSessionView {
            signed_in: true,
            email: Some(clean),
            display_name: Some(name),
            avatar: None,
            client_prefs_json: None,
            cloud_url: None,
            device_id: state.device_id.clone(),
            access_token: None,
            refresh_token: None,
            lease: None,
            policy: EntitlementPolicy::pioneer_free(),
            cloud_online: false,
            cloud_error: None,
            trust_mode: "trusted".into(),
            temp_idle_timeout_mins: 30,
        }
    };

    if let Ok(mut g) = state.account.write() {
        *g = session.clone();
    }
    #[cfg(all(feature = "role-agent", not(mobile)))]
    if !state.agent_backend.is_shield_paused() {
        reconfigure_private_cloud_standby(state);
    }
    apply_effective_cloud_base_url(state);
    persist_account_respecting_trust_mode(&state.data_dir, &session);
    if kuku_remote::trusted_cloud_authority_pubkey().is_none()
        && let Some(ref url) = session.cloud_url
    {
        let url_for_pk = url.clone();
        crate::spawn_bg(async move {
            if let Ok(pk) = CloudClient::new(&url_for_pk).fetch_authority_pubkey().await {
                kuku_remote::set_trusted_cloud_authority_pubkey(Some(&pk));
            }
        });
    }
    Ok(session)
}

#[cfg(all(feature = "cloud", feature = "role-agent", not(mobile)))]
fn maybe_auto_restore_hosting_after_login(state: &RemoteAppState, trust_mode: &str) {
    if !kuku_remote::portable::portable_allow_host_mode()
        || matches!(trust_mode, "temporary" | "piv_portable")
    {
        return;
    }
    if state.agent_backend.should_auto_restore_hosting()
        && (state.agent_backend.is_shield_paused() || state.agent_backend.krp_port() == 0)
        && let Err(err) = resume_agent_hosting_core(state, false)
    {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "host.restore",
            &format!("post-login auto-restore hosting skipped/failed: {err}"),
        );
    }
}

#[cfg(feature = "cloud")]
pub fn activate_logged_in_session(
    state: &RemoteAppState,
    res: kuku_proto::CloudLoginResponse,
    cloud_url: Option<String>,
    trust_mode: kuku_proto::DeviceTrustMode,
    idle_timeout_mins: u32,
) -> AccountSessionView {
    let is_ephemeral = matches!(
        trust_mode,
        kuku_proto::DeviceTrustMode::Temporary | kuku_proto::DeviceTrustMode::PivPortable
    ) || kuku_remote::portable::is_portable_mode();
    let tm_str = match trust_mode {
        kuku_proto::DeviceTrustMode::Temporary => "temporary",
        kuku_proto::DeviceTrustMode::PivPortable => "piv_portable",
        kuku_proto::DeviceTrustMode::Trusted => "trusted",
    }
    .to_owned();
    let clamped_idle = idle_timeout_mins.clamp(5, 720);
    let node_kind = current_node_kind();

    let mut cloud_online = false;
    let mut cloud_err = None;

    if let Some(ref url) = cloud_url {
        if !is_ephemeral {
            let _ = save_cloud_session(
                &state.data_dir,
                &PersistedCloudSession {
                    cloud_base_url: url.clone(),
                    access_token: res.access_token.clone(),
                    refresh_token: res.refresh_token.clone(),
                    lease: res.lease.clone(),
                },
            );
        } else {
            clear_cloud_session(&state.data_dir);
            kuku_remote::set_active_cloud_lease(Some(res.lease.clone()));
        }
        if kuku_remote::trusted_cloud_authority_pubkey().is_none() {
            let url_for_pk = url.clone();
            crate::spawn_bg(async move {
                if let Ok(pk) = CloudClient::new(&url_for_pk).fetch_authority_pubkey().await {
                    kuku_remote::set_trusted_cloud_authority_pubkey(Some(&pk));
                }
            });
        }

        #[cfg(all(
            feature = "role-agent",
            any(
                target_os = "android",
                target_os = "ios",
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            )
        ))]
        let (krp_port, lan_addrs, targets, host_backend): HostRegistrationTuple = {
            state
                .agent_backend
                .set_bound_user_id(Some(res.lease.user_id.clone()));
            #[cfg(not(mobile))]
            maybe_auto_restore_hosting_after_login(state, &tm_str);
            if !state.agent_backend.is_shield_paused() {
                if state.agent_backend.krp_port() == 0 {
                    state
                        .agent_backend
                        .start_lan_listener(state.agent_backend.preferred_krp_port());
                }
                (
                    state.agent_backend.krp_port(),
                    state.agent_backend.lan_addrs_if_listening(),
                    state.agent_backend.list_targets(),
                    Some(Arc::clone(&state.agent_backend) as Arc<dyn kuku_remote::RemoteHostBackend>),
                )
            } else {
                (0, Vec::new(), Vec::new(), None)
            }
        };
        #[cfg(not(all(
            feature = "role-agent",
            any(
                target_os = "android",
                target_os = "ios",
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            )
        )))]
        let (krp_port, lan_addrs, targets, host_backend): HostRegistrationTuple = (0, Vec::new(), Vec::new(), None);

        if !res.access_token.is_empty() && !state.is_lan_only_mode() {
            let (wol_enabled, wol_macs, wol_broadcast_addrs) = {
                #[cfg(feature = "role-agent")]
                {
                    state.agent_backend.wol_registration_tuple()
                }
                #[cfg(not(feature = "role-agent"))]
                {
                    (false, Vec::new(), Vec::new())
                }
            };
            let reg = MeshDeviceRegistration {
                device_id: state.device_id.clone(),
                display_name: crate::resolve_local_device_name(&state.data_dir),
                os_platform: current_os_label().to_owned(),
                node_kind,
                apk_flavor: Some(active_apk_flavor()),
                public_key_hex: state.device_pubkey_hex.clone(),
                krp_port,
                lan_addrs,
                wan_addrs: Vec::new(),
                wol_enabled,
                wol_macs,
                wol_broadcast_addrs,
                requires_pin: {
                    #[cfg(feature = "role-agent")]
                    {
                        state.agent_backend.requires_pin()
                    }
                    #[cfg(not(feature = "role-agent"))]
                    {
                        false
                    }
                },
                targets,
                ext: kuku_proto::KrpExtBag::new(),
            };
            let handle = spawn_cloud_mesh_agent(
                url.clone(),
                res.access_token.clone(),
                reg,
                res.policy.clone(),
                host_backend,
            );
            cloud_online = handle.is_online();
            cloud_err = handle.last_error();
            state.replace_cloud_handle(Some(handle));
        }
    } else {
        #[cfg(feature = "role-agent")]
        state.agent_backend.set_bound_user_id(Some(res.user_id.clone()));
    }

    let session = AccountSessionView {
        signed_in: true,
        email: Some(res.email),
        display_name: Some(res.display_name),
        avatar: Some(res.avatar).filter(|s| !s.is_empty()),
        client_prefs_json: None,
        cloud_url,
        device_id: state.device_id.clone(),
        access_token: Some(res.access_token).filter(|s| !s.is_empty()),
        refresh_token: if is_ephemeral {
            None
        } else {
            Some(res.refresh_token).filter(|s| !s.is_empty())
        },
        lease: Some(res.lease),
        policy: res.policy,
        cloud_online,
        cloud_error: cloud_err,
        trust_mode: tm_str,
        temp_idle_timeout_mins: clamped_idle,
    };

    if let Ok(mut g) = state.account.write() {
        *g = session.clone();
    }
    #[cfg(all(feature = "role-agent", not(mobile)))]
    if !state.agent_backend.is_shield_paused() {
        reconfigure_private_cloud_standby(state);
    }
    apply_effective_cloud_base_url(state);
    persist_account_respecting_trust_mode(&state.data_dir, &session);
    session
}

pub fn force_sign_out_state(state: &RemoteAppState, reason: &str) -> AccountSessionView {
    state
        .startup_handoff_armed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    state.shutdown_cloud();
    if let Ok(mut ch) = state.mobile_host_antifraud_challenge.lock() {
        *ch = None;
    }
    #[cfg(feature = "role-agent")]
    {
        if crate::agent_host::is_mobile_self_account_only_enforced(&state.data_dir) {
            state.agent_backend.mark_hosting_remembered(false);
        }
        state.agent_backend.clear_mobile_antifraud_ack();
        state.agent_backend.set_bound_user_id(None);
        state.agent_backend.emergency_stop(reason);
    }
    #[cfg(not(feature = "role-agent"))]
    let _ = reason;
    if let Ok(mut map) = state.clients.lock() {
        for (_, cli) in map.drain() {
            cli.disconnect();
        }
    }
    #[cfg(feature = "ssh-fallback")]
    state.ssh_sessions.close_all_sessions();
    if let Ok(mut ssh_cfgs) = state.cloud_ssh_fallbacks.write() {
        for cfg in ssh_cfgs.values_mut() {
            cfg.zeroize_secrets();
        }
        ssh_cfgs.clear();
    }
    crate::piv_auth::clear_sync_dek_on_sign_out(state);
    crate::ssh_fallback::clear_trusted_sync_dek_cache(&state.data_dir);
    state.port_mapping.on_all_hosts_disconnected();
    if let Ok(mut ws) = state.active_window_streams.lock() {
        ws.clear();
    }
    if let Ok(mut backoff) = state.silent_upgrade_backoff.lock() {
        backoff.clear();
    }
    if let Ok(guard) = state.mcp_engine.lock()
        && let Some(ref eng) = *guard
    {
        eng.reset_all_sessions();
    }
    state.clear_authorized_session_leases();
    state.clear_all_handoff_grace();
    #[cfg(target_os = "windows")]
    crate::win_service::clear_system_host_cloud_session(&state.data_dir);
    #[cfg(target_os = "linux")]
    crate::linux_service::clear_linux_system_host_cloud_session(&state.data_dir);
    let _ = std::fs::remove_file(state.data_dir.join("mesh_peers_cache.json"));
    crate::cloud_account::clear_persisted_cloud_session(&state.data_dir);
    let fresh = AccountSessionView::default();
    if let Ok(mut g) = state.account.write() {
        *g = fresh.clone();
    }
    save_account(&state.data_dir, &fresh);
    crate::ssh_fallback::emit_ssh_fallbacks_updated(state);
    reconfigure_private_cloud_standby(state);
    fresh
}

#[cfg(feature = "cloud")]
fn snapshot_logout_credentials(
    state: &RemoteAppState,
) -> Option<(String, String, Option<String>, String)> {
    let (url_opt, tok_opt, rtok_opt) = state
        .account
        .read()
        .map(|a| {
            (
                a.cloud_url.clone(),
                a.access_token.clone(),
                a.refresh_token.clone(),
            )
        })
        .unwrap_or((None, None, None));
    let (Some(url), Some(tok)) = (
        url_opt.filter(|s| !s.trim().is_empty()),
        tok_opt.filter(|s| !s.trim().is_empty()),
    ) else {
        return None;
    };
    let rtok = rtok_opt.or_else(|| {
        kuku_remote::load_cloud_session(&state.data_dir)
            .map(|s| s.refresh_token)
            .filter(|s| !s.trim().is_empty())
    });
    Some((url, tok, rtok, state.device_id.clone()))
}

pub async fn sign_out_account(
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    #[cfg(feature = "cloud")]
    let creds = snapshot_logout_credentials(state);
    let signed_out = force_sign_out_state(state, "account_signed_out");
    state.ui_port().emit_json(
        "account-remotely-signed-out",
        serde_json::json!({ "by": "local_user" }),
    );
    #[cfg(feature = "cloud")]
    if let Some((url, tok, rtok, did)) = creds {
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            CloudClient::new(&url).logout(&tok, rtok.as_deref(), Some(&did)),
        )
        .await;
    }
    Ok(signed_out)
}

pub fn expire_temporary_session(state: &RemoteAppState) -> AccountSessionView {
    let is_temp = state
        .account
        .read()
        .map(|a| a.trust_mode == "temporary")
        .unwrap_or(false);
    if is_temp {
        #[cfg(feature = "cloud")]
        let creds = snapshot_logout_credentials(state);
        let reset = force_sign_out_state(state, "temporary_session_expired");
        #[cfg(feature = "cloud")]
        if let Some((url, tok, rtok, did)) = creds {
            crate::spawn_bg(async move {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    CloudClient::new(&url).logout(&tok, rtok.as_deref(), Some(&did)),
                )
                .await;
            });
        }
        reset
    } else {
        get_account_session(state)
    }
}

#[cfg(feature = "cloud")]
pub async fn start_desktop_qr_login(
    cloud_url: Option<String>,
    state: &RemoteAppState,
) -> Result<crate::qr_login::DesktopQrLoginChallengeView, String> {
    crate::qr_login::start_desktop_qr_challenge(state, cloud_url).await
}

#[cfg(feature = "cloud")]
pub async fn list_control_oauth_providers(
    cloud_url: Option<String>,
    state: &RemoteAppState,
) -> Result<Vec<kuku_proto::PublicOAuthProviderBrief>, String> {
    crate::app_sso::list_oauth_providers(state, cloud_url).await
}

#[cfg(feature = "cloud")]
pub async fn start_control_app_sso_login(
    provider_hint: Option<String>,
    cloud_url: Option<String>,
    auth_scope: Option<String>,
    state: &RemoteAppState,
) -> Result<crate::app_sso::AppSsoChallengeView, String> {
    Box::pin(crate::app_sso::start_app_sso_flow(
        state,
        provider_hint,
        cloud_url,
        auth_scope,
    ))
    .await
}

#[cfg(feature = "cloud")]
pub async fn poll_control_app_sso_login(
    ticket_id: String,
    state: &RemoteAppState,
) -> Result<crate::app_sso::AppSsoChallengeView, String> {
    Box::pin(crate::app_sso::poll_app_sso_flow(state, &ticket_id)).await
}

#[cfg(feature = "cloud")]
pub fn cancel_control_app_sso_login() {
    crate::app_sso::cancel_app_sso_flow();
}

#[cfg(feature = "cloud")]
fn snapshot_oauth_cloud_credentials(state: &RemoteAppState) -> (Option<String>, Option<String>) {
    let (mut url, mut tok) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    if (url.is_none() || tok.is_none())
        && !kuku_remote::portable::is_portable_mode()
        && let Some(persisted) = kuku_remote::load_cloud_session(&state.data_dir)
    {
        if url.is_none() && !persisted.cloud_base_url.trim().is_empty() {
            url = Some(persisted.cloud_base_url);
        }
        if tok.is_none() && !persisted.access_token.trim().is_empty() {
            tok = Some(persisted.access_token);
        }
    }
    (url, tok)
}

#[cfg(feature = "cloud")]
pub async fn list_my_oauth_identities(
    state: &RemoteAppState,
) -> Result<crate::app_sso::OAuthIdentitiesSnapshot, String> {
    let (cloud_url, access_token) = snapshot_oauth_cloud_credentials(state);
    Box::pin(crate::app_sso::list_my_oauth_identities(
        &state.data_dir,
        cloud_url.as_deref(),
        access_token.as_deref(),
    ))
    .await
}

#[cfg(feature = "cloud")]
pub async fn start_oauth_bind_flow(
    provider_code: String,
    state: &RemoteAppState,
) -> Result<crate::app_sso::OAuthBindStartResult, String> {
    let (cloud_url, access_token) = snapshot_oauth_cloud_credentials(state);
    Box::pin(crate::app_sso::start_oauth_bind_flow(
        state.ui_port(),
        &state.data_dir,
        cloud_url.as_deref(),
        access_token.as_deref(),
        &provider_code,
    ))
    .await
}

#[cfg(feature = "cloud")]
pub async fn poll_oauth_bind_status(
    bind_state: String,
    state: &RemoteAppState,
) -> Result<crate::app_sso::OAuthBindStatusResult, String> {
    let (cloud_url, access_token) = snapshot_oauth_cloud_credentials(state);
    Box::pin(crate::app_sso::poll_oauth_bind_status(
        cloud_url.as_deref(),
        access_token.as_deref(),
        &bind_state,
    ))
    .await
}

#[cfg(feature = "cloud")]
fn is_cloud_auth_expired_err(err: &str) -> bool {
    err.contains("401")
        || err.contains("Unauthorized")
        || err.contains("invalid or expired user token")
        || err.contains("token expired")
}

#[cfg(feature = "cloud")]
pub async fn send_account_email_change_code(
    state: &RemoteAppState,
    new_email: String,
) -> Result<kuku_remote::cloud::AccountEmailChangeCodeResponse, String> {
    let clean_email = new_email.trim().to_owned();
    if clean_email.is_empty() || !clean_email.contains('@') {
        return Err("please enter a valid email address".into());
    }
    let (url_opt, token_opt) = snapshot_oauth_cloud_credentials(state);
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Err("not signed in to a KuKu Cloud server".into());
    };
    let mut res = CloudClient::new(&url)
        .send_account_email_change_code(&tok, &clean_email)
        .await;
    if let Err(ref err) = res
        && is_cloud_auth_expired_err(err)
        && let Ok(refreshed) = refresh_cloud_session(state).await
        && let Some(new_tok) = refreshed
            .access_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    {
        res = CloudClient::new(&url)
            .send_account_email_change_code(new_tok, &clean_email)
            .await;
    }
    res
}

#[cfg(feature = "cloud")]
pub async fn change_account_email(
    state: &RemoteAppState,
    new_email: String,
    code: Option<String>,
    current_password: Option<String>,
    set_password: Option<String>,
    totp_code: Option<String>,
) -> Result<kuku_remote::cloud::AccountEmailChangeResponse, String> {
    let clean_email = new_email.trim().to_owned();
    if clean_email.is_empty() || !clean_email.contains('@') {
        return Err("please enter a valid email address".into());
    }
    let (url_opt, token_opt) = snapshot_oauth_cloud_credentials(state);
    let (Some(url), Some(mut active_tok)) = (url_opt, token_opt) else {
        return Err("not signed in to a KuKu Cloud server".into());
    };
    let mut res = CloudClient::new(&url)
        .change_account_email(
            &active_tok,
            &clean_email,
            code.as_deref(),
            current_password.as_deref(),
            set_password.as_deref(),
            totp_code.as_deref(),
        )
        .await;
    if let Err(ref err) = res
        && is_cloud_auth_expired_err(err)
        && let Ok(refreshed) = refresh_cloud_session(state).await
        && let Some(new_tok) = refreshed
            .access_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    {
        active_tok = new_tok.to_owned();
        res = CloudClient::new(&url)
            .change_account_email(
                &active_tok,
                &clean_email,
                code.as_deref(),
                current_password.as_deref(),
                set_password.as_deref(),
                totp_code.as_deref(),
            )
            .await;
    }
    let out = res?;
    let next_email = if !out.email.trim().is_empty() {
        out.email.trim().to_owned()
    } else {
        clean_email
    };
    let mut updated = state.account.read().map(|g| g.clone()).unwrap_or_default();
    updated.email = Some(next_email);
    if let Ok(mut g) = state.account.write() {
        *g = updated.clone();
    }
    persist_account_respecting_trust_mode(&state.data_dir, &updated);
    // Best-effort policy refresh so the server re-issues a validly signed `DeviceMeshLease`
    // containing the new email without ever tampering with `lease.email` locally.
    let _ = refresh_cloud_policy_inner(state).await;
    Ok(out)
}

#[cfg(feature = "cloud")]
pub async fn unbind_oauth_provider(
    provider_code: String,
    state: &RemoteAppState,
) -> Result<(), String> {
    let (cloud_url, access_token) = snapshot_oauth_cloud_credentials(state);
    Box::pin(crate::app_sso::unbind_oauth_provider(
        cloud_url.as_deref(),
        access_token.as_deref(),
        &provider_code,
    ))
    .await
}

pub fn parse_stream_quality_preset_arg(
    preset: &str,
    max_height_px: Option<u32>,
) -> (kuku_proto::StreamQualityPreset, Option<u32>) {
    let (parsed, implied_height) = match preset.trim().to_ascii_lowercase().as_str() {
        "original" | "lossless" | "native" => (kuku_proto::StreamQualityPreset::Original, None),
        "p4k" => (kuku_proto::StreamQualityPreset::Ultra, Some(2160)),
        "p3k" | "3k" => (kuku_proto::StreamQualityPreset::Ultra, Some(1800)),
        "p2k" => (kuku_proto::StreamQualityPreset::Ultra, Some(1440)),
        "ultra" => (kuku_proto::StreamQualityPreset::Ultra, None),
        "p15k" | "p1_5k" | "1.5k" | "15k" => {
            (kuku_proto::StreamQualityPreset::Balanced, Some(1260))
        }
        "p1080" | "balanced" => (kuku_proto::StreamQualityPreset::Balanced, Some(1080)),
        "p720" | "smooth" | "low" | "ultra_low" => {
            (kuku_proto::StreamQualityPreset::Smooth, Some(720))
        }
        _ => (kuku_proto::StreamQualityPreset::Auto, None),
    };
    let eff_height = max_height_px
        .filter(|&h| h > 0)
        .or(implied_height)
        .map(|h| h.clamp(720, 4320));
    (parsed, eff_height)
}

#[allow(clippy::too_many_arguments)]
pub async fn set_remote_stream_quality(
    host_id: &str,
    target_id: &str,
    preset: &str,
    max_fps: Option<u32>,
    max_height_px: Option<u32>,
    bitrate_kbps: Option<u32>,
    dynamic_fps: Option<bool>,
    yuv444: Option<bool>,
    data_saver: Option<bool>,
    state: &RemoteAppState,
) -> Result<(), String> {
    set_remote_stream_quality_with_codec(
        host_id,
        target_id,
        preset,
        max_fps,
        max_height_px,
        bitrate_kbps,
        dynamic_fps,
        yuv444,
        data_saver,
        None,
        state,
    )
    .await
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct HybridGfxModeStatusView {
    pub active_pipeline: String,
    pub fallback_reason: Option<String>,
}

fn hybrid_pipeline_wire_name(mode: kuku_proto::HybridGfxPipelineMode) -> &'static str {
    match mode {
        kuku_proto::HybridGfxPipelineMode::ClassicVideo => "classic_video",
        kuku_proto::HybridGfxPipelineMode::HybridGfxV1 => "hybrid_gfx_v1",
        kuku_proto::HybridGfxPipelineMode::PureTileLite => "pure_tile_lite",
    }
}

fn hybrid_fallback_wire_name(reason: kuku_proto::HybridGfxFallbackReason) -> &'static str {
    match reason {
        kuku_proto::HybridGfxFallbackReason::UserOff => "user_off",
        kuku_proto::HybridGfxFallbackReason::DecodeError => "decode_error",
        kuku_proto::HybridGfxFallbackReason::CompositorError => "compositor_error",
        kuku_proto::HybridGfxFallbackReason::CpuOverload => "cpu_overload",
        kuku_proto::HybridGfxFallbackReason::MemoryPressure => "memory_pressure",
        kuku_proto::HybridGfxFallbackReason::PrivacyBlackout => "privacy_blackout",
        kuku_proto::HybridGfxFallbackReason::HostPolicyDisabled => "host_policy_disabled",
        kuku_proto::HybridGfxFallbackReason::Unsupported => "unsupported",
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn set_remote_hybrid_gfx_mode(
    host_id: &str,
    target_id: &str,
    stream_slot: Option<u16>,
    enable_hybrid: bool,
    request_idr: bool,
    max_patch_kbps: Option<u32>,
    allow_pure_tile_lite: bool,
    state: &RemoteAppState,
) -> Result<HybridGfxModeStatusView, String> {
    let client = crate::get_client(state, host_id)?;
    let (mode, reason) = client
        .set_hybrid_gfx_mode(
            target_id,
            stream_slot,
            enable_hybrid,
            request_idr,
            max_patch_kbps,
            allow_pure_tile_lite,
        )
        .await?;
    Ok(HybridGfxModeStatusView {
        active_pipeline: hybrid_pipeline_wire_name(mode).to_owned(),
        fallback_reason: reason.map(|r| hybrid_fallback_wire_name(r).to_owned()),
    })
}

pub fn get_host_hybrid_gfx_policy(state: &RemoteAppState) -> bool {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.allow_host_hybrid_gfx()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        kuku_remote::gfx_hybrid::host_allows_hybrid_gfx()
    }
}

pub fn set_host_hybrid_gfx_policy(allow: bool, state: &RemoteAppState) -> bool {
    #[cfg(feature = "role-agent")]
    {
        let val = state.agent_backend.set_allow_host_hybrid_gfx(allow);
        sync_cloud_mesh_registration_inner(state);
        val
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        kuku_remote::gfx_hybrid::set_host_allows_hybrid_gfx(allow)
    }
}

pub fn list_host_video_adapters() -> Vec<kuku_remote::win_enc::HostVideoAdapterInfo> {
    kuku_remote::win_enc::list_host_video_adapters()
}

pub fn get_host_video_encoder_preference(
    state: &RemoteAppState,
) -> kuku_remote::win_enc::HostVideoEncoderPreference {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.video_encoder_preference()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        kuku_remote::win_enc::active_win_encoder_preference()
    }
}

pub fn set_host_video_encoder_preference(
    pref: kuku_remote::win_enc::HostVideoEncoderPreference,
    state: &RemoteAppState,
) -> Result<kuku_remote::win_enc::HostVideoEncoderPreference, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_video_encoder_preference(pref)
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        let mut normalized = pref;
        normalized.adapter_key = normalized
            .adapter_key
            .take()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        kuku_remote::win_enc::set_active_win_encoder_preference(normalized.clone());
        Ok(normalized)
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct WallThumbnailCaptureResult {
    pub unchanged: bool,
    pub data_url: Option<String>,
    pub dhash_hex: Option<String>,
}

/// Captures a screen-wall thumbnail only when its perceptual `dhash64` differs from
/// `known_dhash_hex` (16-char lowercase hex string so JS 53-bit `Number` never truncates it).
pub async fn capture_target_thumbnail_if_changed(
    host_id: &str,
    target_id: &str,
    max_width: u32,
    known_dhash_hex: Option<String>,
    state: &RemoteAppState,
) -> Result<WallThumbnailCaptureResult, String> {
    let client = crate::get_client(state, host_id)?;
    let known = known_dhash_hex
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| u64::from_str_radix(s, 16).ok());
    let snap = client
        .capture_snapshot_png_if_changed(target_id, max_width, known)
        .await?;
    let dhash_hex = snap.dhash64.map(|v| format!("{v:016x}"));
    if snap.png_base64.is_empty() && known.is_some() && snap.dhash64 == known {
        return Ok(WallThumbnailCaptureResult {
            unchanged: true,
            data_url: None,
            dhash_hex,
        });
    }
    let data_url = if snap.png_base64.is_empty() {
        None
    } else if snap.png_base64.starts_with("data:") {
        Some(snap.png_base64)
    } else {
        Some(format!("data:image/png;base64,{}", snap.png_base64))
    };
    Ok(WallThumbnailCaptureResult {
        unchanged: false,
        data_url,
        dhash_hex,
    })
}

#[allow(clippy::too_many_arguments)]
pub async fn set_remote_stream_quality_with_codec(
    host_id: &str,
    target_id: &str,
    preset: &str,
    max_fps: Option<u32>,
    max_height_px: Option<u32>,
    bitrate_kbps: Option<u32>,
    dynamic_fps: Option<bool>,
    yuv444: Option<bool>,
    data_saver: Option<bool>,
    preferred_codec: Option<&str>,
    state: &RemoteAppState,
) -> Result<(), String> {
    let client = crate::get_client(state, host_id)?;
    let (parsed, eff_height) = parse_stream_quality_preset_arg(preset, max_height_px);
    let pref = preferred_codec.map(kuku_proto::PreferredVideoCodec::parse_lossy);
    client
        .set_stream_quality_with_codec(
            target_id,
            parsed,
            max_fps,
            eff_height,
            bitrate_kbps,
            dynamic_fps,
            yuv444,
            data_saver,
            pref,
        )
        .await
}

#[cfg(feature = "cloud")]
pub async fn poll_desktop_qr_login(
    qr_id: String,
    state: &RemoteAppState,
) -> Result<crate::qr_login::DesktopQrLoginChallengeView, String> {
    crate::qr_login::poll_desktop_qr_challenge(&qr_id, state).await
}

pub fn live_cloud_mesh_nodes_snapshot(state: &RemoteAppState) -> Option<Vec<MeshNodeSummary>> {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = state;
        None
    }
    #[cfg(feature = "cloud")]
    {
        let guard = state.cloud.handle.lock().ok()?;
        let handle = guard.as_ref()?;
        let (cur_rev, nodes) = handle.latest_nodes();
        (cur_rev > 0).then_some(nodes)
    }
}

pub fn load_cached_mesh_peers(state: &RemoteAppState) -> Vec<MeshNodeSummary> {
    if kuku_remote::portable::is_portable_mode() || kuku_remote::portable::is_read_only_portable() {
        return Vec::new();
    }
    std::fs::read(state.data_dir.join("mesh_peers_cache.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Vec<MeshNodeSummary>>(&bytes).ok())
        .unwrap_or_default()
}

#[cfg(feature = "cloud")]
pub async fn list_cloud_mesh_nodes(state: &RemoteAppState) -> Result<Vec<MeshNodeSummary>, String> {
    let (url_opt, token_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Ok(Vec::new());
    };
    let mut nodes_res = CloudClient::new(&url).list_nodes(&tok).await;
    if let Err(ref err) = nodes_res
        && (err.contains("401")
            || err.contains("Unauthorized")
            || err.contains("invalid or expired user token"))
        && let Ok(refreshed) = refresh_cloud_session(state).await
        && let Some(new_tok) = refreshed
            .access_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    {
        nodes_res = CloudClient::new(&url).list_nodes(new_tok).await;
    }
    let nodes = match nodes_res {
        Ok(nodes) => {
            if let Ok(mut acc) = state.account.write() {
                acc.cloud_error = None;
            }
            nodes
        }
        Err(err) => {
            if let Some(live_nodes) = live_cloud_mesh_nodes_snapshot(state) {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "cloud.nodes",
                    &format!(
                        "list_nodes failed transiently ({err}); falling back to {} live snapshot nodes",
                        live_nodes.len()
                    ),
                );
                return Ok(live_nodes);
            }
            if !state.is_lan_only_mode()
                && let Ok(mut acc) = state.account.write()
                && acc.cloud_error.is_none()
            {
                acc.cloud_error = Some(err.clone());
            }
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "cloud.nodes",
                &format!("list_nodes failed ({err}) with no live cloud_handle snapshot"),
            );
            return Err(err);
        }
    };
    if !kuku_remote::portable::is_portable_mode()
        && !kuku_remote::portable::is_read_only_portable()
        && let Ok(bytes) = serde_json::to_vec(&nodes)
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static LAST_MESH_PEERS_HASH: AtomicU64 = AtomicU64::new(0);
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for &b in &bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        let tag = h.max(1);
        let target = state.data_dir.join("mesh_peers_cache.json");
        if (LAST_MESH_PEERS_HASH.load(Ordering::Acquire) != tag || !target.exists())
            && kuku_remote::atomic_write_bytes(&target, &bytes).is_ok()
        {
            LAST_MESH_PEERS_HASH.store(tag, Ordering::Release);
        }
    }
    sync_self_device_name_from_cloud_nodes(state, &nodes);
    Ok(nodes)
}

/// Converges this machine's local `device-name.txt` + active `agent_backend` host name whenever
/// the cloud directory carries a newer authoritative rename (`display_name_updated_at_ms`) for
/// this device (`self_did`). Returns `true` if the local device name changed.
pub fn sync_self_device_name_from_cloud_nodes(
    state: &RemoteAppState,
    nodes: &[MeshNodeSummary],
) -> bool {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (state, nodes);
        false
    }
    #[cfg(feature = "cloud")]
    {
        use std::sync::atomic::Ordering;
        let self_did = state
            .account
            .read()
            .ok()
            .map(|a| a.device_id.clone())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                let id = state.device_id.trim();
                (!id.is_empty()).then(|| id.to_owned())
            });
        let Some(self_did) = self_did else {
            return false;
        };
        let Some(self_node) = nodes.iter().find(|n| n.device_id == self_did) else {
            return false;
        };
        let ts = self_node.display_name_updated_at_ms();
        if ts == 0 {
            return false;
        }
        let prev_ts = state.cloud.last_synced_self_name_ts_ms.load(Ordering::SeqCst);
        if ts <= prev_ts {
            return false;
        }
        let Some(clean) = crate::sanitize_custom_device_name(Some(&self_node.display_name)) else {
            return false;
        };
        state
            .cloud
            .last_synced_self_name_ts_ms
            .fetch_max(ts, Ordering::SeqCst);
        let cur_local = crate::resolve_local_device_name(&state.data_dir);
        if cur_local == clean {
            if let Ok(ch) = state.cloud.handle.lock()
                && let Some(ref h) = *ch
            {
                h.update_local_registration_display_name_silent(&clean);
            }
            return false;
        }
        let resolved = crate::persist_local_device_name(&state.data_dir, Some(&clean));
        #[cfg(feature = "role-agent")]
        {
            state.agent_backend.set_host_name(resolved.clone(), true);
        }
        if let Ok(ch) = state.cloud.handle.lock()
            && let Some(ref h) = *ch
        {
            h.update_local_registration_display_name_silent(&resolved);
        }
        reconfigure_private_cloud_standby(state);
        #[cfg(not(mobile))]
        state.ui_port().refresh_tray_and_guard();
        true
    }
}

#[cfg(feature = "cloud")]
pub async fn rename_mesh_device(
    device_id: String,
    display_name: String,
    state: &RemoteAppState,
) -> Result<kuku_proto::CloudRenameMeshDeviceResponse, String> {
    let clean_did = device_id.trim().to_owned();
    if clean_did.is_empty() {
        return Err("device_id is required".into());
    }
    let clean_name = crate::sanitize_custom_device_name(Some(&display_name))
        .ok_or_else(|| "设备名称不能为空".to_owned())?;

    let (url_opt, token_opt, self_did) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone(), a.device_id.clone()))
        .unwrap_or((None, None, String::new()));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Err("请先登录账号后再修改云端设备名称".into());
    };

    let mut res = CloudClient::new(&url)
        .rename_mesh_device(&tok, &clean_did, &clean_name)
        .await;
    if let Err(ref err) = res
        && (err.contains("401")
            || err.contains("Unauthorized")
            || err.contains("invalid or expired user token"))
        && let Ok(refreshed) = refresh_cloud_session(state).await
        && let Some(new_tok) = refreshed
            .access_token
            .as_deref()
            .filter(|s| !s.trim().is_empty())
    {
        res = CloudClient::new(&url)
            .rename_mesh_device(new_tok, &clean_did, &clean_name)
            .await;
    }
    let resp = res?;

    if let Ok(ch) = state.cloud.handle.lock()
        && let Some(ref handle) = *ch
    {
        handle.update_cached_node_display_name(
            &resp.device_id,
            &resp.display_name,
            resp.updated_at_ms,
        );
    }

    if let Ok(map) = state.clients.lock()
        && let Some(c) = map.get(&resp.device_id)
    {
        c.update_host_name(&resp.display_name);
    }
    if let Ok(mut leases) = state.authorized_leases.write() {
        for lease in leases.values_mut() {
            if lease.host_id == resp.device_id {
                lease.host_name = resp.display_name.clone();
                if let Some(ref mut n) = lease.mesh_node {
                    n.display_name = resp.display_name.clone();
                    if resp.updated_at_ms > 0 {
                        n.set_display_name_updated_at_ms(resp.updated_at_ms);
                    }
                }
            }
        }
    }
    let bm_dirty = if let Ok(mut bms) = state.bookmarks.write() {
        let mut dirty = false;
        for bm in bms.iter_mut() {
            if bm.host_id == resp.device_id && bm.host_name != resp.display_name {
                bm.host_name = resp.display_name.clone();
                dirty = true;
            }
        }
        dirty
    } else {
        false
    };
    if bm_dirty {
        let _ = crate::persist_bookmarks_in_state(state);
    }

    // Also update local cached peer list on disk so next cold boot immediately shows the new name.
    if !kuku_remote::portable::is_portable_mode()
        && !kuku_remote::portable::is_read_only_portable()
    {
        let mut cached = load_cached_mesh_peers(state);
        let mut updated_cache = false;
        for node in &mut cached {
            if node.device_id == resp.device_id {
                node.display_name = resp.display_name.clone();
                if resp.updated_at_ms > 0 {
                    node.set_display_name_updated_at_ms(resp.updated_at_ms);
                }
                updated_cache = true;
            }
        }
        if updated_cache && let Ok(bytes) = serde_json::to_vec(&cached) {
            let _ = kuku_remote::atomic_write_bytes(
                &state.data_dir.join("mesh_peers_cache.json"),
                &bytes,
            );
        }
    }

    let is_self = (!self_did.trim().is_empty() && self_did == resp.device_id)
        || (!state.device_id.trim().is_empty() && state.device_id == resp.device_id);
    if is_self {
        use std::sync::atomic::Ordering;
        if resp.updated_at_ms > 0 {
            state
                .cloud
                .last_synced_self_name_ts_ms
                .fetch_max(resp.updated_at_ms, Ordering::SeqCst);
        }
        let resolved = crate::persist_local_device_name(&state.data_dir, Some(&resp.display_name));
        #[cfg(feature = "role-agent")]
        {
            state.agent_backend.set_host_name(resolved.clone(), true);
        }
        if let Ok(ch) = state.cloud.handle.lock()
            && let Some(ref handle) = *ch
        {
            handle.update_local_registration_display_name_silent(&resolved);
        }
        reconfigure_private_cloud_standby(state);
        #[cfg(not(mobile))]
        state.ui_port().refresh_tray_and_guard();
    }

    Ok(resp)
}

#[cfg(not(feature = "cloud"))]
pub async fn rename_mesh_device(
    _device_id: String,
    _display_name: String,
    _state: &RemoteAppState,
) -> Result<kuku_proto::CloudRenameMeshDeviceResponse, String> {
    Err(kuku_remote::CLOUD_DISABLED_ERR.to_owned())
}

#[cfg(feature = "cloud")]
pub async fn refresh_cloud_policy(state: &RemoteAppState) -> Result<AccountSessionView, String> {
    Box::pin(refresh_cloud_policy_inner(state)).await
}

#[cfg(feature = "cloud")]
async fn refresh_cloud_policy_inner(
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    let (url_opt, token_opt, cur_dev) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone(), a.device_id.clone()))
        .unwrap_or((None, None, String::new()));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Err("not signed in to a KuKu Cloud server".into());
    };
    let dev = if cur_dev.is_empty() {
        state.device_id.clone()
    } else {
        cur_dev
    };
    let refreshed = CloudClient::new(&url).refresh_policy(&tok, &dev).await?;
    let mut updated = state.account.read().map(|g| g.clone()).unwrap_or_default();
    updated.policy = refreshed.policy.clone();
    updated.lease = Some(refreshed.lease.clone());
    if !refreshed.lease.email.trim().is_empty() {
        updated.email = Some(refreshed.lease.email.trim().to_owned());
    }
    if !refreshed.display_name.trim().is_empty() {
        updated.display_name = Some(refreshed.display_name.clone());
    }
    updated.avatar = Some(refreshed.avatar.clone()).filter(|s| !s.is_empty());
    if let Ok(mut g) = state.account.write() {
        *g = updated.clone();
    }
    state.cloud.record_local_profile_update(
        updated.display_name.as_deref().unwrap_or(""),
        updated.avatar.as_deref().unwrap_or(""),
        updated.client_prefs_json.as_deref(),
    );
    let is_ephemeral = updated.trust_mode == "temporary"
        || updated.trust_mode == "piv_portable"
        || kuku_remote::portable::is_portable_mode();
    if !is_ephemeral {
        let _ = save_cloud_session(
            &state.data_dir,
            &PersistedCloudSession {
                cloud_base_url: url,
                access_token: tok,
                refresh_token: updated.refresh_token.clone().unwrap_or_default(),
                lease: refreshed.lease,
            },
        );
    } else if !kuku_remote::portable::is_read_only_portable() {
        clear_cloud_session(&state.data_dir);
    }
    persist_account_respecting_trust_mode(&state.data_dir, &updated);
    Ok(updated)
}

#[cfg(feature = "cloud")]
pub const PROACTIVE_SESSION_REFRESH_LEAD_MS: u64 = 36 * 60 * 60 * 1000;
#[cfg(feature = "cloud")]
pub const BACKGROUND_SESSION_REFRESH_COOLDOWN_MS: u64 = 5 * 60 * 1000;
#[cfg(feature = "cloud")]
pub const EXPIRED_SESSION_REFRESH_COOLDOWN_MS: u64 = 30 * 1000;

#[cfg(feature = "cloud")]
pub fn is_permanent_refresh_rejection(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    lower.contains("invalid refresh token")
        || lower.contains("refresh token expired")
        || lower.contains("refresh token device mismatch")
        || lower.contains("device not registered or revoked")
        || lower.contains("user not found")
        || lower.contains("cannot refresh")
        || lower.contains("no cloud refresh token available")
        || lower.contains("http 401")
        || lower.contains("http 403")
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone)]
pub enum CloudSessionHealthAction {
    Unchanged,
    Refreshed(AccountSessionView),
    SignedOut(AccountSessionView),
    TransientFailure(String),
}

#[cfg(feature = "cloud")]
pub async fn refresh_cloud_session(
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    Box::pin(refresh_cloud_session_inner(state)).await
}

#[cfg(feature = "cloud")]
async fn refresh_cloud_session_inner(
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    let prev_access_token = state
        .account
        .read()
        .ok()
        .and_then(|a| a.access_token.clone())
        .filter(|s| !s.trim().is_empty());
    let _refresh_guard = state.cloud.refresh_lock.lock().await;
    if let Some(ref prev_tok) = prev_access_token
        && let Ok(cur) = state.account.read()
        && cur.signed_in
        && cur
            .access_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty() && t != prev_tok)
        && cur.lease.as_ref().is_some_and(|l| {
            l.expires_at_ms
                > kuku_remote::now_epoch_ms().saturating_add(PROACTIVE_SESSION_REFRESH_LEAD_MS)
        })
    {
        return Ok(cur.clone());
    }
    let (url_opt, refresh_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.refresh_token.clone()))
        .unwrap_or((None, None));
    let (Some(url), Some(refresh_tok)) = (url_opt, refresh_opt.filter(|s| !s.is_empty())) else {
        return Err("no cloud refresh token available".into());
    };
    let res = CloudClient::new(&url)
        .refresh_session(&refresh_tok, &state.device_id)
        .await?;
    let next_refresh = if res.refresh_token.is_empty() {
        refresh_tok
    } else {
        res.refresh_token.clone()
    };
    let (cur_trust, cur_idle) = state
        .account
        .read()
        .map(|a| (a.trust_mode.clone(), a.temp_idle_timeout_mins))
        .unwrap_or_else(|_| ("trusted".into(), 30));
    let is_ephemeral = cur_trust == "temporary"
        || cur_trust == "piv_portable"
        || kuku_remote::portable::is_portable_mode();
    if !is_ephemeral {
        let _ = save_cloud_session(
            &state.data_dir,
            &PersistedCloudSession {
                cloud_base_url: url.clone(),
                access_token: res.access_token.clone(),
                refresh_token: next_refresh.clone(),
                lease: res.lease.clone(),
            },
        );
    } else if !kuku_remote::portable::is_read_only_portable() {
        clear_cloud_session(&state.data_dir);
    }
    let view = AccountSessionView {
        signed_in: true,
        email: Some(res.email),
        display_name: Some(res.display_name),
        avatar: Some(res.avatar).filter(|s| !s.is_empty()),
        client_prefs_json: state
            .account
            .read()
            .ok()
            .and_then(|g| g.client_prefs_json.clone()),
        cloud_url: Some(url),
        device_id: state.device_id.clone(),
        access_token: Some(res.access_token),
        refresh_token: if is_ephemeral { None } else { Some(next_refresh) },
        lease: Some(res.lease),
        policy: res.policy,
        cloud_online: false,
        cloud_error: None,
        trust_mode: cur_trust,
        temp_idle_timeout_mins: cur_idle,
    };
    if let Ok(mut g) = state.account.write() {
        *g = view.clone();
    }
    persist_account_respecting_trust_mode(&state.data_dir, &view);
    try_auto_restore_agent_hosting(state);
    sync_cloud_mesh_registration_inner(state);
    Ok(view)
}

#[cfg(feature = "cloud")]
fn session_maintenance_inputs(state: &RemoteAppState) -> (bool, bool) {
    state
        .cloud
        .handle
        .lock()
        .ok()
        .and_then(|g| {
            g.as_ref()
                .map(|h| (h.is_remote_signout(), h.is_auth_expired()))
        })
        .unwrap_or((false, false))
}

#[cfg(feature = "cloud")]
fn is_trusted_refreshable_account(acc: &AccountSessionView) -> bool {
    acc.trust_mode != "temporary"
        && acc.trust_mode != "piv_portable"
        && !kuku_remote::portable::is_portable_mode()
        && acc
            .cloud_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty())
        && acc
            .refresh_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
}

#[cfg(feature = "cloud")]
pub fn cloud_session_needs_maintenance(state: &RemoteAppState) -> bool {
    let (remote_signout, auth_expired) = session_maintenance_inputs(state);
    if remote_signout {
        return true;
    }
    let now = kuku_remote::now_epoch_ms();
    let last_attempt = state
        .cloud
        .last_refresh_attempt_ms
        .load(std::sync::atomic::Ordering::SeqCst);
    let acc = state.account.read().map(|g| g.clone()).unwrap_or_default();
    let refreshable = is_trusted_refreshable_account(&acc);
    if auth_expired {
        if !refreshable {
            return true;
        }
        return now.saturating_sub(last_attempt) >= EXPIRED_SESSION_REFRESH_COOLDOWN_MS;
    }
    if state.is_lan_only_mode() || !refreshable {
        return false;
    }
    if !acc.signed_in {
        return now.saturating_sub(last_attempt) >= EXPIRED_SESSION_REFRESH_COOLDOWN_MS;
    }
    if acc.lease.as_ref().is_some_and(|l| {
        l.expires_at_ms <= now.saturating_add(PROACTIVE_SESSION_REFRESH_LEAD_MS)
    }) {
        return now.saturating_sub(last_attempt) >= BACKGROUND_SESSION_REFRESH_COOLDOWN_MS;
    }
    false
}

#[cfg(feature = "cloud")]
pub async fn maintain_cloud_session_health(state: &RemoteAppState) -> CloudSessionHealthAction {
    let (remote_signout, auth_expired) = session_maintenance_inputs(state);
    if remote_signout {
        let signed_out = force_sign_out_state(state, "cloud_remote_signout");
        return CloudSessionHealthAction::SignedOut(signed_out);
    }
    let now = kuku_remote::now_epoch_ms();
    let acc = state.account.read().map(|g| g.clone()).unwrap_or_default();
    let refreshable = is_trusted_refreshable_account(&acc);

    if auth_expired {
        if !refreshable {
            let signed_out = force_sign_out_state(state, "cloud_auth_expired");
            return CloudSessionHealthAction::SignedOut(signed_out);
        }
        state
            .cloud
            .last_refresh_attempt_ms
            .store(now, std::sync::atomic::Ordering::SeqCst);
        return match refresh_cloud_session(state).await {
            Ok(refreshed) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "cloud.auth",
                    "recovered expired access_token via refresh_cloud_session",
                );
                CloudSessionHealthAction::Refreshed(refreshed)
            }
            Err(err) => {
                if is_permanent_refresh_rejection(&err) {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "cloud.auth",
                        &format!("refresh_cloud_session permanently rejected: {err}"),
                    );
                    let signed_out = force_sign_out_state(state, "cloud_refresh_rejected");
                    CloudSessionHealthAction::SignedOut(signed_out)
                } else {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "cloud.auth",
                        &format!("transient refresh_cloud_session failure after auth_expired (credentials preserved): {err}"),
                    );
                    CloudSessionHealthAction::TransientFailure(err)
                }
            }
        };
    }

    if state.is_lan_only_mode() || !refreshable {
        return CloudSessionHealthAction::Unchanged;
    }
    let due_for_proactive_renew = !acc.signed_in
        || acc.lease.as_ref().is_some_and(|l| {
            l.expires_at_ms <= now.saturating_add(PROACTIVE_SESSION_REFRESH_LEAD_MS)
        });
    if !due_for_proactive_renew {
        return CloudSessionHealthAction::Unchanged;
    }

    state
        .cloud
        .last_refresh_attempt_ms
        .store(now, std::sync::atomic::Ordering::SeqCst);
    match refresh_cloud_session(state).await {
        Ok(refreshed) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "cloud.auth",
                "proactively refreshed cloud session",
            );
            CloudSessionHealthAction::Refreshed(refreshed)
        }
        Err(err) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "cloud.auth",
                &format!("proactive refresh_cloud_session failed (session preserved): {err}"),
            );
            CloudSessionHealthAction::TransientFailure(err)
        }
    }
}


/// Concurrently probes relay endpoints `(id, ws_url)` via `kuku_remote::measure_relay_rtt_ms`
/// and returns `(id, Option<rtt_ms>)` pairs with bounded concurrency.
pub async fn probe_relay_nodes_rtt(endpoints: Vec<(String, String)>) -> Vec<(String, Option<u32>)> {
    use std::collections::HashSet;

    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for (id, ws_url) in endpoints {
        let key = id.trim().to_owned();
        let url = ws_url.trim().to_owned();
        if key.is_empty() || url.is_empty() || !seen.insert(key.clone()) {
            continue;
        }
        unique.push((key, url));
    }

    let mut set = tokio::task::JoinSet::new();
    let mut results = Vec::with_capacity(unique.len());
    let mut iter = unique.into_iter();
    const MAX_CONCURRENT_PROBES: usize = 8;

    for _ in 0..MAX_CONCURRENT_PROBES {
        if let Some((key, url)) = iter.next() {
            set.spawn(async move {
                let rtt = kuku_remote::measure_relay_rtt_ms(&url).await;
                (key, rtt)
            });
        }
    }
    while let Some(joined) = set.join_next().await {
        if let Ok(item) = joined {
            results.push(item);
        }
        if let Some((key, url)) = iter.next() {
            set.spawn(async move {
                let rtt = kuku_remote::measure_relay_rtt_ms(&url).await;
                (key, rtt)
            });
        }
    }
    results
}

#[cfg(feature = "cloud")]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct OfficialRelayNodeView {
    #[serde(flatten)]
    pub cert: OfficialRelayNodeCert,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub https_url: Option<String>,
    #[serde(default)]
    pub supports_http_tunnel: bool,
    #[serde(default)]
    pub tls_enabled: bool,
    #[serde(default)]
    pub pool_kind: String,
    #[serde(default)]
    pub pool_tier: String,
    #[serde(default)]
    pub max_parallel_lanes: u32,
}

#[cfg(feature = "cloud")]
pub async fn list_official_relay_nodes(
    state: &RemoteAppState,
) -> Result<Vec<OfficialRelayNodeCert>, String> {
    let (url_opt, token_opt) = state
        .account
        .read()
        .map(|a| (a.cloud_url.clone(), a.access_token.clone()))
        .unwrap_or((None, None));
    let (Some(url), Some(tok)) = (url_opt, token_opt) else {
        return Ok(Vec::new());
    };
    let (_, verified) = CloudClient::new(&url).list_official_relay_nodes(&tok).await?;
    let warm_url = url.clone();
    let warm_certs = verified.clone();
    crate::spawn_bg(async move {
        kuku_remote::warmup_nearest_official_relay_nodes(&warm_url, warm_certs).await;
    });
    Ok(verified)
}

#[cfg(feature = "cloud")]
pub async fn list_official_relay_nodes_with_meta(
    state: &RemoteAppState,
) -> Result<Vec<OfficialRelayNodeView>, String> {
    let certs = list_official_relay_nodes(state).await?;
    Ok(certs
        .into_iter()
        .map(|cert| {
            let meta = kuku_remote::cached_official_relay_pool_meta(&cert.node_id);
            let derived_https = cert.https_base_url();
            OfficialRelayNodeView {
                https_url: meta
                    .as_ref()
                    .and_then(|m| m.https_url.clone())
                    .or_else(|| derived_https.clone()),
                supports_http_tunnel: meta.as_ref().is_some_and(|m| m.supports_http_tunnel),
                tls_enabled: meta
                    .as_ref()
                    .map(|m| m.tls_enabled)
                    .unwrap_or(derived_https.is_some()),
                pool_kind: meta
                    .as_ref()
                    .map(|m| m.pool_kind.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "official_managed".to_owned()),
                pool_tier: meta
                    .as_ref()
                    .map(|m| m.pool_tier.clone())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "standard".to_owned()),
                max_parallel_lanes: meta
                    .as_ref()
                    .map(|m| m.max_parallel_lanes)
                    .filter(|&v| v > 0)
                    .unwrap_or(8),
                cert,
            }
        })
        .collect())
}

fn persist_self_hosted_relays_in_state(
    state: &RemoteAppState,
    list: &[SelfHostedRelayNode],
) -> Result<(), String> {
    if kuku_remote::portable::is_portable_mode() {
        crate::piv_auth::persist_portable_vault_if_writable(state)
    } else {
        save_self_hosted_relays(&state.data_dir, list)
    }
}

pub fn list_bookmarks(state: &RemoteAppState) -> Vec<crate::SavedHostBookmark> {
    state
        .bookmarks
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn upsert_bookmark(
    mut bookmark: crate::SavedHostBookmark,
    state: &RemoteAppState,
) -> Result<Vec<crate::SavedHostBookmark>, String> {
    let now_ms = kuku_remote::now_epoch_ms();
    kuku_remote::vault::backfill_saved_host_bookmark_peer_code(&mut bookmark);
    bookmark.updated_at_ms = now_ms;
    let hid = bookmark.host_id.clone();
    let list = {
        let mut g = state
            .bookmarks
            .write()
            .map_err(|_| "bookmarks lock poisoned".to_owned())?;
        if let Some(existing) = g.iter_mut().find(|b| b.host_id == bookmark.host_id) {
            let mut combined = existing.endpoints.clone();
            combined.extend(bookmark.endpoints.iter().cloned());
            bookmark.endpoints = kuku_remote::vault::merge_bookmark_endpoints(
                &combined,
                &bookmark.addr,
                &[],
                now_ms,
            );
            *existing = bookmark;
        } else {
            bookmark.endpoints = kuku_remote::vault::merge_bookmark_endpoints(
                &bookmark.endpoints,
                &bookmark.addr,
                &[],
                now_ms,
            );
            g.push(bookmark);
        }
        g.clone()
    };
    crate::piv_auth::record_bookmark_timestamp(state, &hid, now_ms);
    reset_saved_endpoint_probe_backoff_for_host(&hid);
    crate::persist_bookmarks_in_state(state)?;
    Ok(list)
}

/// Records or updates a saved bookmark upon a successful connection, deduplicating ONLY by
/// `host_id` (never evicting unrelated hosts when DHCP `addr` collides), preserving existing
/// non-empty `security_pin`, `host_identity_pubkey_hex`, `peer_code`, and `endpoints`, and
/// persisting `updated_at_ms` + `peer_code` + `endpoints` to disk.
pub fn record_connected_host_bookmark(
    state: &RemoteAppState,
    host_id: &str,
    host_name: &str,
    addr: &str,
    peer_code: Option<&str>,
    security_pin: Option<&str>,
    host_identity_pubkey_hex: Option<&str>,
) -> Vec<crate::SavedHostBookmark> {
    record_connected_host_bookmark_with_candidates(
        state,
        host_id,
        host_name,
        addr,
        peer_code,
        security_pin,
        host_identity_pubkey_hex,
        &[],
    )
}

/// Like [`record_connected_host_bookmark`], also merging `extra_candidate_addrs` (such as
/// `Welcome.candidate_addrs` or discovered LAN/Tailscale endpoints) into `SavedHostBookmark.endpoints`.
#[allow(clippy::too_many_arguments)]
pub fn record_connected_host_bookmark_with_candidates(
    state: &RemoteAppState,
    host_id: &str,
    host_name: &str,
    addr: &str,
    peer_code: Option<&str>,
    security_pin: Option<&str>,
    host_identity_pubkey_hex: Option<&str>,
    extra_candidate_addrs: &[String],
) -> Vec<crate::SavedHostBookmark> {
    let clean_hid = host_id.trim();
    if clean_hid.is_empty() {
        return list_bookmarks(state);
    }
    reset_saved_endpoint_probe_backoff_for_host(clean_hid);
    let clean_addr = addr.trim().to_owned();
    let clean_name = host_name.trim().to_owned();
    let incoming_pin = security_pin
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let incoming_pk = host_identity_pubkey_hex
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let incoming_code = peer_code
        .map(kuku_proto::normalize_peer_code)
        .filter(|s| !s.is_empty());
    let now_ms = kuku_remote::now_epoch_ms().max(2);

    let list = match state.bookmarks.write() {
        Ok(mut g) => {
            let existing = g
                .iter()
                .find(|b| b.host_id == clean_hid)
                .cloned();
            let resolved_name = if !clean_name.is_empty() {
                clean_name
            } else if let Some(ref ex) = existing
                && !ex.host_name.trim().is_empty()
            {
                ex.host_name.clone()
            } else if !clean_addr.is_empty() {
                clean_addr.clone()
            } else {
                clean_hid.to_owned()
            };
            let resolved_addr = if !clean_addr.is_empty() {
                clean_addr
            } else {
                existing.as_ref().map(|b| b.addr.clone()).unwrap_or_default()
            };
            let resolved_pin = incoming_pin.or_else(|| {
                existing
                    .as_ref()
                    .and_then(|b| b.security_pin.clone())
                    .filter(|s| !s.trim().is_empty())
            });
            let resolved_pk = incoming_pk.or_else(|| {
                existing
                    .as_ref()
                    .and_then(|b| b.host_identity_pubkey_hex.clone())
                    .filter(|s| !s.trim().is_empty())
            });
            let resolved_code = incoming_code.or_else(|| {
                existing
                    .as_ref()
                    .and_then(|b| b.peer_code.clone())
                    .map(|c| kuku_proto::normalize_peer_code(&c))
                    .filter(|c| !c.is_empty())
            });
            let existing_endpoints = existing
                .as_ref()
                .map(|b| b.endpoints.as_slice())
                .unwrap_or(&[]);
            let merged_endpoints = kuku_remote::vault::merge_bookmark_endpoints(
                existing_endpoints,
                &resolved_addr,
                extra_candidate_addrs,
                now_ms,
            );
            let mut updated = crate::SavedHostBookmark {
                host_id: clean_hid.to_owned(),
                host_name: resolved_name,
                addr: resolved_addr,
                security_pin: resolved_pin,
                host_identity_pubkey_hex: resolved_pk,
                peer_code: resolved_code,
                updated_at_ms: now_ms,
                endpoints: merged_endpoints,
            };
            kuku_remote::vault::backfill_saved_host_bookmark_peer_code(&mut updated);

            g.retain(|b| b.host_id != clean_hid);
            g.push(updated);
            g.clone()
        }
        Err(_) => return list_bookmarks(state),
    };

    crate::piv_auth::record_bookmark_timestamp(state, clean_hid, now_ms);
    if let Err(err) = crate::persist_bookmarks_in_state(state) {
        tracing::warn!(
            host_id = %clean_hid,
            error = %err,
            "failed to persist connected host bookmark"
        );
    }
    list
}

/// Adds and/or removes explicit endpoint addresses on a host bookmark (`host_id`),
/// validating addresses with default port `:17582`, upserting an entry when adding
/// to a non-bookmarked cloud/discovered `host_id`, and persisting `hosts.json`.
pub fn update_saved_host_endpoints_inner(
    host_id: &str,
    add_addr: Option<&str>,
    remove_addr: Option<&str>,
    host_name: Option<&str>,
    state: &RemoteAppState,
) -> Result<Vec<crate::SavedHostBookmark>, String> {
    let clean_hid = host_id.trim();
    if clean_hid.is_empty() {
        return Err("host_id is required".to_owned());
    }
    reset_saved_endpoint_probe_backoff_for_host(clean_hid);
    let add_norm = match add_addr.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let norm = kuku_remote::vault::normalize_direct_endpoint_candidate(raw)
                .ok_or_else(|| format!("invalid endpoint address: {raw}"))?;
            Some(norm)
        }
        None => None,
    };
    let remove_clean = remove_addr.map(str::trim).filter(|s| !s.is_empty());
    let remove_norm = remove_clean.and_then(kuku_remote::vault::normalize_direct_endpoint_candidate);
    let hint_name = host_name.map(str::trim).filter(|s| !s.is_empty());
    let now_ms = kuku_remote::now_epoch_ms().max(2);

    let mut mutated = false;
    let list = {
        let mut g = state
            .bookmarks
            .write()
            .map_err(|_| "bookmarks lock poisoned".to_owned())?;
        if let Some(bm) = g.iter_mut().find(|b| b.host_id == clean_hid) {
            if let Some(rem) = remove_clean {
                let rem_lower = rem.to_ascii_lowercase();
                let rem_no_scheme = if rem_lower.starts_with("udp://") || rem_lower.starts_with("tcp://") {
                    rem[6..].trim()
                } else {
                    rem
                };
                bm.endpoints.retain(|ep| {
                    !ep.addr.eq_ignore_ascii_case(rem)
                        && !ep.addr.eq_ignore_ascii_case(rem_no_scheme)
                        && !remove_norm
                            .as_deref()
                            .is_some_and(|n| ep.addr.eq_ignore_ascii_case(n))
                });
                if bm.addr.eq_ignore_ascii_case(rem)
                    || bm.addr.eq_ignore_ascii_case(rem_no_scheme)
                    || remove_norm
                        .as_deref()
                        .is_some_and(|n| bm.addr.eq_ignore_ascii_case(n))
                {
                    if let Some(first_ep) = bm.endpoints.first() {
                        bm.addr = first_ep.addr.clone();
                    } else if let Some(ref code) = bm.peer_code {
                        bm.addr = format!("peer:{code}");
                    } else {
                        bm.addr.clear();
                    }
                }
                mutated = true;
            }
            if let Some(ref add) = add_norm {
                let extra = [add.clone()];
                bm.endpoints =
                    kuku_remote::vault::merge_bookmark_endpoints(&bm.endpoints, "", &extra, 0);
                if (bm.addr.trim().is_empty()
                    || bm.addr.trim().to_ascii_lowercase().starts_with("peer:"))
                    && let Some(first_ep) = bm.endpoints.first()
                {
                    bm.addr = first_ep.addr.clone();
                }
                mutated = true;
            }
            if mutated {
                bm.updated_at_ms = now_ms;
            }
        } else if let Some(ref add) = add_norm {
            let extra = [add.clone()];
            let endpoints = kuku_remote::vault::merge_bookmark_endpoints(&[], add, &extra, 0);
            let derived_code = (!clean_hid.starts_with("direct-") && !clean_hid.starts_with("peer-"))
                .then(|| kuku_proto::derive_peer_code(clean_hid))
                .filter(|c| !c.is_empty());
            let resolved_name = hint_name
                .map(str::to_owned)
                .unwrap_or_else(|| clean_hid.to_owned());
            let mut created = crate::SavedHostBookmark {
                host_id: clean_hid.to_owned(),
                host_name: resolved_name,
                addr: add.clone(),
                security_pin: None,
                host_identity_pubkey_hex: None,
                peer_code: derived_code,
                updated_at_ms: now_ms,
                endpoints,
            };
            kuku_remote::vault::backfill_saved_host_bookmark_peer_code(&mut created);
            g.push(created);
            mutated = true;
        }
        g.clone()
    };
    if mutated {
        crate::piv_auth::record_bookmark_timestamp(state, clean_hid, now_ms);
        crate::persist_bookmarks_in_state(state)?;
    }
    Ok(list)
}

/// Collects known physical LAN (and permitted overlay mesh) unicast discovery hints from saved
/// bookmarks, active clients, authorized leases, live cloud nodes, standby private cloud, and the
/// persisted offline mesh cache (capped at 48 hints).
pub fn collect_known_lan_unicast_hints(state: &RemoteAppState) -> Vec<String> {
    const MAX_UNICAST_HINTS: usize = 96;
    let lan_only = state.is_lan_only_mode();
    let allow_overlay = !lan_only || state.is_lan_allow_overlay_mesh();
    let mut hints: Vec<String> = Vec::new();
    let mut push_hint = |raw: &str| {
        if hints.len() >= MAX_UNICAST_HINTS {
            return;
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if !allow_overlay && kuku_remote::is_overlay_peer_desc(trimmed) {
            return;
        }
        if !hints.iter().any(|h| h == trimmed) {
            hints.push(trimmed.to_owned());
        }
    };
    if let Ok(bms) = state.bookmarks.read() {
        for b in bms.iter() {
            push_hint(&b.addr);
            for ep in &b.endpoints {
                push_hint(&ep.addr);
            }
        }
    }
    if let Ok(clients) = state.clients.lock() {
        for c in clients.values() {
            push_hint(&c.addr);
        }
    }
    if let Ok(leases) = state.authorized_leases.read() {
        for l in leases.values() {
            if let Some(ref addr) = l.direct_addr {
                push_hint(addr);
            }
            if let Some(ref node) = l.mesh_node {
                for addr in &node.lan_addrs {
                    push_hint(addr);
                }
            }
        }
    }
    state.cloud.push_lan_hints(&mut push_hint);
    let sh_cfg_opt = state
        .standby_sh_config
        .read()
        .ok()
        .and_then(|g| g.clone());
    if let Some(cfg) = sh_cfg_opt
        && let Some(peers) =
            kuku_remote::cached_private_node_peers(&cfg.ws_url, cfg.access_token.as_deref())
    {
        for peer in &peers {
            for addr in &peer.lan_addrs {
                push_hint(addr);
            }
        }
    }
    for peer in load_cached_mesh_peers(state) {
        for addr in &peer.lan_addrs {
            push_hint(addr);
        }
    }
    hints
}

fn normalize_tcp_probe_addr(raw: &str, default_port: u16) -> Option<(String, u16)> {
    let trimmed_raw = raw.trim();
    if trimmed_raw.len() >= 6 && trimmed_raw[..6].eq_ignore_ascii_case("udp://") {
        // S06: Never strip `udp://` (e.g. ephemeral STUN/HostUdpMux port `:59664`) and probe it as TCP.
        return None;
    }
    let trimmed = if trimmed_raw.len() >= 6 && trimmed_raw[..6].eq_ignore_ascii_case("tcp://") {
        trimmed_raw[6..].trim()
    } else {
        trimmed_raw
    };
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains(' ') {
        return None;
    }
    if let Ok(sa) = trimmed.parse::<std::net::SocketAddr>() {
        if sa.port() == 0 {
            return None;
        }
        return Some((sa.to_string(), sa.port()));
    }
    if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
        let sa = std::net::SocketAddr::new(ip, default_port);
        return Some((sa.to_string(), default_port));
    }
    if trimmed.starts_with('[') {
        if let Some(inner) = trimmed.strip_suffix(']')
            && let Ok(ip) = inner[1..].parse::<std::net::IpAddr>()
        {
            let sa = std::net::SocketAddr::new(ip, default_port);
            return Some((sa.to_string(), default_port));
        }
        return None;
    }
    if let Some((host, port_str)) = trimmed.rsplit_once(':')
        && !host.is_empty()
        && !host.contains(':')
        && let Ok(port) = port_str.parse::<u16>()
        && port > 0
    {
        return Some((format!("{host}:{port}"), port));
    }
    if !trimmed.contains(':') {
        return Some((format!("{trimmed}:{default_port}"), default_port));
    }
    None
}

static SAVED_ENDPOINT_PROBE_BACKOFF: std::sync::OnceLock<
    std::sync::Mutex<kuku_remote::ws::SavedEndpointProbeBackoffTracker>,
> = std::sync::OnceLock::new();

fn saved_endpoint_probe_backoff()
-> &'static std::sync::Mutex<kuku_remote::ws::SavedEndpointProbeBackoffTracker> {
    SAVED_ENDPOINT_PROBE_BACKOFF.get_or_init(|| {
        std::sync::Mutex::new(kuku_remote::ws::SavedEndpointProbeBackoffTracker::new())
    })
}

/// Clears background TCP liveness probe failure backoff for `host_id` (e.g. after a manual
/// connect or bookmark update).
pub fn reset_saved_endpoint_probe_backoff_for_host(host_id: &str) {
    if let Ok(mut guard) = saved_endpoint_probe_backoff().lock() {
        guard.clear_host(host_id);
    }
}

/// Clears all background TCP liveness probe failure backoff entries.
pub fn reset_all_saved_endpoint_probe_backoff() {
    if let Ok(mut guard) = saved_endpoint_probe_backoff().lock() {
        guard.clear_all();
    }
}

/// Concurrently probes user-configured bookmark endpoints over OS-routed TCP (no physical-NIC
/// TUN bypass) so hosts reachable across enterprise VPNs like Sangfor ATrust / EasyConnect
/// (where UDP 17583/17584 discovery probes are blocked) automatically appear online (#65).
pub async fn probe_saved_custom_endpoints_tcp(
    state: &RemoteAppState,
    exclude_host_ids: &std::collections::HashSet<String>,
    timeout_ms: u64,
) -> Vec<kuku_remote::DiscoveredPeer> {
    const MAX_CUSTOM_TCP_PROBES: usize = 36;
    let allow_overlay = !state.is_lan_only_mode() || state.is_lan_allow_overlay_mesh();
    let net_epoch = kuku_remote::p2p::env::NetworkEnvManager::global().current_epoch();
    let probe_now = std::time::Instant::now();
    let mut candidates: Vec<(String, String, bool, String, u16)> = Vec::new();
    let mut seen_pairs: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
    if let Ok(bms) = state.bookmarks.read() {
        for bm in bms.iter() {
            let hid = bm.host_id.trim();
            if hid.is_empty()
                || hid.eq_ignore_ascii_case(&state.device_id)
                || exclude_host_ids.contains(hid)
            {
                continue;
            }
            let requires_pin = bm
                .security_pin
                .as_deref()
                .is_some_and(|p| !p.trim().is_empty());
            let mut push_ep = |raw: &str| {
                if candidates.len() >= MAX_CUSTOM_TCP_PROBES {
                    return;
                }
                if !allow_overlay && kuku_remote::is_overlay_peer_desc(raw) {
                    return;
                }
                if let Some((addr, port)) =
                    normalize_tcp_probe_addr(raw, kuku_proto::DEFAULT_KRP_PORT)
                    && seen_pairs.insert((hid.to_owned(), addr.clone()))
                {
                    let eligible = saved_endpoint_probe_backoff()
                        .lock()
                        .map(|mut t| t.should_probe(net_epoch, hid, &addr, probe_now))
                        .unwrap_or(true);
                    if !eligible {
                        return;
                    }
                    candidates.push((
                        hid.to_owned(),
                        bm.host_name.clone(),
                        requires_pin,
                        addr,
                        port,
                    ));
                }
            };
            push_ep(&bm.addr);
            for ep in &bm.endpoints {
                push_ep(&ep.addr);
            }
            if candidates.len() >= MAX_CUSTOM_TCP_PROBES {
                break;
            }
        }
    }
    // Also TCP-probe overlay mesh addresses (e.g. Tailscale 100.64.0.0/10) and local physical-LAN
    // addresses for cached/cloud nodes that haven't been saved as bookmarks, so same-LAN devices
    // flip to `online` over verified TCP `:17582` (`X-KuKu-Host-Proof` + E2EE handshake) even when
    // Cloud `/v1/signal` and UDP `17583` broadcast discovery are unavailable (`#71`, `fb_b81b1190`).
    if candidates.len() < MAX_CUSTOM_TCP_PROBES {
        #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
        let mut cloud_nodes = load_cached_mesh_peers(state);
        #[cfg(feature = "cloud")]
        {
            if let Ok(ch) = state.cloud.handle.lock()
                && let Some(ref handle) = *ch
            {
                let (_, live) = handle.latest_nodes();
                for n in live {
                    if !cloud_nodes.iter().any(|c| c.device_id == n.device_id) {
                        cloud_nodes.push(n);
                    }
                }
            }
        }
        let mut added_mesh_lan = 0usize;
        for node in cloud_nodes {
            if candidates.len() >= MAX_CUSTOM_TCP_PROBES || added_mesh_lan >= 16 {
                break;
            }
            let hid = node.device_id.trim();
            if hid.is_empty()
                || hid.eq_ignore_ascii_case(&state.device_id)
                || exclude_host_ids.contains(hid)
            {
                continue;
            }
            for raw in &node.lan_addrs {
                if candidates.len() >= MAX_CUSTOM_TCP_PROBES || added_mesh_lan >= 16 {
                    break;
                }
                let is_overlay = kuku_remote::is_overlay_peer_desc(raw);
                let allowed_mesh_or_lan = (allow_overlay && is_overlay)
                    || (!is_overlay
                        && kuku_remote::discovery::is_endpoint_on_local_lan(raw, false));
                if !allowed_mesh_or_lan {
                    continue;
                }
                if let Some((addr, port)) =
                    normalize_tcp_probe_addr(raw, kuku_proto::DEFAULT_KRP_PORT)
                    && !addr
                        .parse::<std::net::SocketAddr>()
                        .is_ok_and(|sa| kuku_remote::ws::is_fake_tun_ipv4(sa.ip()))
                    && seen_pairs.insert((hid.to_owned(), addr.clone()))
                {
                    let eligible = saved_endpoint_probe_backoff()
                        .lock()
                        .map(|mut t| t.should_probe(net_epoch, hid, &addr, probe_now))
                        .unwrap_or(true);
                    if !eligible {
                        continue;
                    }
                    candidates.push((
                        hid.to_owned(),
                        node.display_name.clone(),
                        false,
                        addr,
                        port,
                    ));
                    added_mesh_lan += 1;
                }
            }
        }
    }
    if candidates.is_empty() {
        return Vec::new();
    }
    let dur = std::time::Duration::from_millis(timeout_ms.clamp(400, 1500));
    let mut join_set = tokio::task::JoinSet::new();
    for (host_id, host_name, requires_pin, addr, port) in candidates {
        join_set.spawn(async move {
            let ok =
                kuku_remote::ws::probe_krp_endpoint_alive_os_default(&addr, Some(&host_id), dur)
                    .await;
            (ok, host_id, host_name, requires_pin, addr, port)
        });
    }
    let mut by_host: std::collections::HashMap<String, kuku_remote::DiscoveredPeer> =
        std::collections::HashMap::new();
    while let Some(res) = join_set.join_next().await {
        if let Ok((ok, host_id, host_name, requires_pin, addr, port)) = res {
            if let Ok(mut guard) = saved_endpoint_probe_backoff().lock() {
                if ok {
                    guard.record_success(net_epoch, &host_id, &addr);
                } else {
                    guard.record_failure(net_epoch, &host_id, &addr, std::time::Instant::now());
                }
            }
            if !ok {
                continue;
            }
            if let Some(existing) = by_host.get_mut(&host_id) {
                if kuku_remote::is_overlay_peer_desc(&existing.addr)
                    && !kuku_remote::is_overlay_peer_desc(&addr)
                {
                    existing.addr = addr.clone();
                    existing.beacon.krp_port = port;
                }
                if !existing.beacon.candidate_addrs.contains(&addr) {
                    existing.beacon.candidate_addrs.push(addr);
                }
            } else {
                by_host.insert(
                    host_id.clone(),
                    kuku_remote::DiscoveredPeer {
                        addr: addr.clone(),
                        beacon: kuku_proto::LanDiscoveryBeacon {
                            protocol_version: 1,
                            host_id,
                            host_name,
                            platform: String::new(),
                            krp_port: port,
                            requires_pin,
                            target_count: 1,
                            running_count: 1,
                            account_id_hint: None,
                            candidate_addrs: vec![addr],
                        },
                    },
                );
            }
        }
    }
    let mut out: Vec<kuku_remote::DiscoveredPeer> = by_host.into_values().collect();
    out.sort_by(|a, b| a.beacon.host_name.cmp(&b.beacon.host_name));
    out
}

pub fn remove_bookmark(
    host_id: &str,
    state: &RemoteAppState,
) -> Result<Vec<crate::SavedHostBookmark>, String> {
    let clean = host_id.trim();
    let list = {
        let mut g = state
            .bookmarks
            .write()
            .map_err(|_| "bookmarks lock poisoned".to_owned())?;
        g.retain(|b| b.host_id != clean);
        g.clone()
    };
    crate::piv_auth::record_bookmark_tombstone(state, clean);
    crate::persist_bookmarks_in_state(state)?;
    Ok(list)
}

const MAX_DISCOVERED_LAN_HOSTS: usize = 256;

fn normalize_lan_addr_key(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    lower
        .strip_prefix("udp://")
        .unwrap_or(&lower)
        .trim()
        .to_owned()
}

/// Caches `addr -> host_id` mappings from LAN discovery beacons (capped at 256 entries)
/// so direct `connect_remote_host` attempts can resolve target `host_id`s without a bookmark.
pub fn record_discovered_lan_peers(
    state: &RemoteAppState,
    peers: &[kuku_remote::DiscoveredPeer],
) {
    if peers.is_empty() {
        return;
    }
    let Ok(mut map) = state.discovered_lan_hosts.write() else {
        return;
    };
    let mut insert_bounded = |raw_addr: &str, host_id: &str| {
        let key = normalize_lan_addr_key(raw_addr);
        if key.is_empty() {
            return;
        }
        if !map.contains_key(&key) {
            while map.len() >= MAX_DISCOVERED_LAN_HOSTS {
                let Some(evict) = map.keys().next().cloned() else {
                    break;
                };
                map.remove(&evict);
            }
        }
        map.insert(key, host_id.to_owned());
    };
    for peer in peers {
        let hid = peer.beacon.host_id.trim();
        if hid.is_empty() {
            continue;
        }
        for cand in &peer.beacon.candidate_addrs {
            insert_bounded(cand, hid);
        }
        insert_bounded(&peer.addr, hid);
    }
}

/// Looks up a previously discovered LAN `host_id` by `ip:port` or `udp://ip:port`.
pub fn lookup_discovered_lan_host_id(state: &RemoteAppState, addr: &str) -> Option<String> {
    let key = normalize_lan_addr_key(addr);
    if key.is_empty() {
        return None;
    }
    state.discovered_lan_hosts.read().ok()?.get(&key).cloned()
}

/// Looks up a saved non-empty `security_pin` from `state.bookmarks` by `known_host_id`,
/// `host_id`, normalized `peer_code`, or normalized `addr`/`endpoints`, returning `(host_id, pin)`.
pub fn lookup_saved_bookmark_pin(
    state: &RemoteAppState,
    raw_target_or_addr: &str,
    clean_peer_code: &str,
    known_host_id: Option<&str>,
) -> Option<(String, String)> {
    let raw_trimmed = raw_target_or_addr.trim();
    let known_hid = known_host_id.map(str::trim).filter(|s| !s.is_empty());
    let addr_norm = normalize_lan_addr_key(raw_trimmed);
    let bms = state.bookmarks.read().ok()?;

    let pin_of = |b: &crate::SavedHostBookmark| -> Option<(String, String)> {
        let pin = b
            .security_pin
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((b.host_id.clone(), pin.to_owned()))
    };

    if let Some(hid) = known_hid
        && let Some(found) = bms
            .iter()
            .find(|b| b.host_id.eq_ignore_ascii_case(hid) && pin_of(b).is_some())
            .and_then(pin_of)
    {
        return Some(found);
    }

    if !raw_trimmed.is_empty()
        && let Some(found) = bms
            .iter()
            .find(|b| b.host_id.eq_ignore_ascii_case(raw_trimmed) && pin_of(b).is_some())
            .and_then(pin_of)
    {
        return Some(found);
    }

    if !clean_peer_code.is_empty()
        && let Some(found) = bms
            .iter()
            .find(|b| {
                (b.peer_code
                    .as_deref()
                    .map(kuku_proto::normalize_peer_code)
                    .as_deref()
                    == Some(clean_peer_code)
                    || kuku_proto::derive_peer_code(&b.host_id) == clean_peer_code)
                    && pin_of(b).is_some()
            })
            .and_then(pin_of)
    {
        return Some(found);
    }

    if !addr_norm.is_empty() {
        let matches_addr = |cand: &str| -> bool {
            let c = normalize_lan_addr_key(cand);
            !c.is_empty() && c == addr_norm
        };
        if let Some(found) = bms
            .iter()
            .filter(|b| known_hid.is_none_or(|hid| b.host_id.eq_ignore_ascii_case(hid)))
            .find(|b| {
                (matches_addr(&b.addr) || b.endpoints.iter().any(|ep| matches_addr(&ep.addr)))
                    && pin_of(b).is_some()
            })
            .and_then(pin_of)
        {
            return Some(found);
        }
    }

    None
}

/// Clears and zeroizes a saved bookmark `security_pin` when it matches `failed_pin`
/// (e.g. an expired dynamic token rejected with `invalid_pin_or_token`).
pub fn clear_stale_bookmark_pin(
    state: &RemoteAppState,
    host_id: &str,
    failed_pin: &str,
) -> bool {
    let clean_hid = host_id.trim();
    let clean_failed = failed_pin.trim();
    if clean_hid.is_empty() || clean_failed.is_empty() {
        return false;
    }
    let now_ms = kuku_remote::now_epoch_ms().max(2);
    let cleared_hid = {
        let Ok(mut g) = state.bookmarks.write() else {
            return false;
        };
        let Some(bm) = g.iter_mut().find(|b| {
            b.host_id.eq_ignore_ascii_case(clean_hid)
                && b.security_pin.as_deref().map(str::trim) == Some(clean_failed)
        }) else {
            return false;
        };
        if let Some(mut old_pin) = bm.security_pin.take() {
            kuku_remote::zeroize_string(&mut old_pin);
        }
        bm.security_pin = None;
        bm.updated_at_ms = now_ms;
        bm.host_id.clone()
    };
    crate::piv_auth::record_bookmark_timestamp(state, &cleared_hid, now_ms);
    if let Err(err) = crate::persist_bookmarks_in_state(state) {
        tracing::warn!(
            host_id = %cleared_hid,
            error = %err,
            "failed to persist bookmark after clearing stale PIN"
        );
    }
    true
}

fn refresh_agent_self_hosted_enforced(state: &RemoteAppState, list: &[SelfHostedRelayNode]) {
    #[cfg(feature = "role-agent")]
    {
        let has_standby = state
            .standby_sh_config
            .read()
            .ok()
            .and_then(|g| g.clone())
            .is_some();
        state
            .agent_backend
            .set_self_hosted_enforced(has_standby || !list.is_empty());
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (state, list);
    }
}

pub fn relay_node_to_standby_cfg(
    node: &SelfHostedRelayNode,
    device_id: &str,
) -> Option<StandbySelfHostedConfig> {
    let clean_key = kuku_proto::validate_self_hosted_access_key(node.access_token.as_deref()).ok()?;
    let clean_ws = kuku_proto::normalize_private_node_ws_url(&node.ws_url).ok()?;
    Some(StandbySelfHostedConfig {
        ws_url: clean_ws,
        room_id: kuku_proto::derive_peer_code(device_id),
        access_token: Some(clean_key),
        relay_node_id: Some(node.id.clone()),
        server_pubkey_hex: node.server_pubkey_hex.clone(),
        connection_mode: node.connection_mode.clone(),
    })
}

pub fn standby_cfg_to_relay_node(cfg: StandbySelfHostedConfig) -> SelfHostedRelayNode {
    SelfHostedRelayNode {
        id: cfg
            .relay_node_id
            .unwrap_or_else(|| "private-cloud".to_owned()),
        name: "Self-Hosted Relay".to_owned(),
        ws_url: cfg.ws_url,
        access_token: cfg.access_token,
        server_pubkey_hex: cfg.server_pubkey_hex,
        connection_mode: cfg.connection_mode,
        link_mode: None,
        updated_at_ms: 0,
    }
}

/// Resolves the active Self-Hosted Relay node according to strict user priority:
/// - Explicit `Some("__official__")` -> `None` (user explicitly chose Official Relay on this device).
/// - Else:
///   1) matching `explicit_relay_id` in `sh_list` (or `"private-cloud"` -> `standby_sh`), OR
///   2) saved `ui_preferences.preferred_self_hosted_relay_id` (`"__official__"` -> `None`; else matching `id`), OR
///   3) first node in `sh_list` with a non-empty `access_token` (or `sh_list.first().cloned()`), OR
///   4) `standby_sh`.
pub fn resolve_preferred_self_hosted_relay_from_parts(
    sh_list: &[SelfHostedRelayNode],
    standby_sh: Option<SelfHostedRelayNode>,
    pref_relay_id: Option<&str>,
    explicit_relay_id: Option<&str>,
) -> Option<SelfHostedRelayNode> {
    let explicit_clean = explicit_relay_id.map(str::trim).filter(|s| !s.is_empty());
    if explicit_clean == Some(OFFICIAL_RELAY_OVERRIDE_ID) {
        return None;
    }
    if let Some(req_id) = explicit_clean {
        if req_id == "private-cloud" && standby_sh.is_some() {
            return standby_sh;
        }
        if let Some(found) = sh_list.iter().find(|n| n.id == req_id).cloned() {
            return Some(found);
        }
    }
    let pref_clean = pref_relay_id.map(str::trim).filter(|s| !s.is_empty());
    if pref_clean == Some(OFFICIAL_RELAY_OVERRIDE_ID) {
        return None;
    }
    if let Some(pid) = pref_clean {
        if pid == "private-cloud" && standby_sh.is_some() {
            return standby_sh;
        }
        if let Some(found) = sh_list.iter().find(|n| n.id == pid).cloned() {
            return Some(found);
        }
    }
    sh_list
        .iter()
        .find(|n| {
            n.access_token
                .as_deref()
                .is_some_and(|t| !t.trim().is_empty())
        })
        .cloned()
        .or_else(|| sh_list.first().cloned())
        .or(standby_sh)
}

pub fn resolve_preferred_self_hosted_relay(
    state: &RemoteAppState,
    explicit_relay_id: Option<&str>,
) -> Option<SelfHostedRelayNode> {
    let sh_list = state
        .self_hosted_relays
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let standby_sh = state
        .standby_sh_config
        .read()
        .ok()
        .and_then(|g| g.clone())
        .map(standby_cfg_to_relay_node);
    let pref_relay_id = state
        .ui_preferences
        .read()
        .ok()
        .and_then(|g| g.preferred_self_hosted_relay_id.clone());
    resolve_preferred_self_hosted_relay_from_parts(
        &sh_list,
        standby_sh,
        pref_relay_id.as_deref(),
        explicit_relay_id,
    )
}

fn upsert_self_hosted_relay_nodes_into(
    list: &mut Vec<SelfHostedRelayNode>,
    incoming: Vec<SelfHostedRelayNode>,
    now_ms: u64,
) {
    for mut item in incoming {
        if item.updated_at_ms == 0 {
            item.updated_at_ms = now_ms;
        }
        if let Some(existing) = list
            .iter_mut()
            .find(|e| e.id == item.id || e.ws_url == item.ws_url)
        {
            if !item.name.trim().is_empty() && item.name != item.ws_url {
                existing.name = item.name;
            } else if existing.name.trim().is_empty() {
                existing.name = item.ws_url.clone();
            }
            existing.ws_url = item.ws_url;
            if item.access_token.is_some() {
                existing.access_token = item.access_token;
            }
            if item.server_pubkey_hex.is_some() {
                existing.server_pubkey_hex = item.server_pubkey_hex;
            }
            if item.connection_mode.is_some() {
                existing.connection_mode = item.connection_mode;
            }
            if item.link_mode.is_some() {
                existing.link_mode = item.link_mode;
            }
            existing.updated_at_ms = now_ms.max(item.updated_at_ms);
        } else {
            list.push(item);
        }
    }
}

pub fn list_self_hosted_relays(state: &RemoteAppState) -> Vec<SelfHostedRelayNode> {
    state
        .self_hosted_relays
        .read()
        .map(|g| g.clone())
        .unwrap_or_default()
}

pub fn add_self_hosted_relay(
    name: String,
    ws_url: String,
    access_token: Option<String>,
    server_pubkey_hex: Option<String>,
    connection_mode: Option<String>,
    link_mode: Option<String>,
    state: &RemoteAppState,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    let now_ms = kuku_remote::now_epoch_ms();
    let trimmed_ws = ws_url.trim();
    if trimmed_ws
        .get(..13)
        .is_some_and(|p| p.eq_ignore_ascii_case("kuku-relay://"))
    {
        let mut decoded = decode_relay_bundle_code(trimmed_ws, access_token.as_deref())?;
        if decoded.len() == 1
            && let Some(first) = decoded.first_mut()
        {
            if !name.trim().is_empty() {
                first.name = name.trim().to_owned();
            }
            if let Some(pk_raw) = server_pubkey_hex
                .as_deref()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
            {
                if pk_raw.len() != 64 || !pk_raw.chars().all(|c| c.is_ascii_hexdigit()) {
                    return Err(
                        "server_pubkey_hex must be 64 hex chars (Ed25519 public key)".into(),
                    );
                }
                first.server_pubkey_hex = Some(pk_raw);
            }
            if let Some(cm) = normalize_relay_connection_mode(connection_mode.as_deref()) {
                first.connection_mode = Some(cm);
            }
            if let Some(lm) = normalize_relay_link_mode(link_mode.as_deref()) {
                first.link_mode = Some(lm);
            }
            first.updated_at_ms = now_ms;
        }
        let mut list = list_self_hosted_relays(state);
        upsert_self_hosted_relay_nodes_into(&mut list, decoded, now_ms);
        for item in &list {
            crate::piv_auth::record_relay_timestamp(state, &item.id, item.updated_at_ms.max(now_ms));
        }
        if let Ok(mut g) = state.self_hosted_relays.write() {
            *g = list.clone();
        }
        persist_self_hosted_relays_in_state(state, &list)?;
        refresh_agent_self_hosted_enforced(state, &list);
        reconfigure_private_cloud_standby(state);
        return Ok(list);
    }

    let clean_ws = kuku_proto::normalize_private_node_ws_url(&ws_url)?;
    let clean_key = kuku_proto::validate_self_hosted_access_key(access_token.as_deref())?;
    let clean_pk = server_pubkey_hex
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    if let Some(ref pk) = clean_pk
        && (pk.len() != 64 || !pk.chars().all(|c| c.is_ascii_hexdigit()))
    {
        return Err("server_pubkey_hex must be 64 hex chars (Ed25519 public key)".into());
    }
    let label = if name.trim().is_empty() {
        clean_ws.clone()
    } else {
        name.trim().to_owned()
    };
    let mut list = list_self_hosted_relays(state);
    let node_id = format!("sh-{}", uuid::Uuid::new_v4().simple());
    let node = SelfHostedRelayNode {
        id: node_id.clone(),
        name: label,
        ws_url: clean_ws,
        access_token: Some(clean_key),
        server_pubkey_hex: clean_pk,
        connection_mode: normalize_relay_connection_mode(connection_mode.as_deref()),
        link_mode: normalize_relay_link_mode(link_mode.as_deref()),
        updated_at_ms: now_ms,
    };
    list.push(node);
    crate::piv_auth::record_relay_timestamp(state, &node_id, now_ms);
    if let Ok(mut g) = state.self_hosted_relays.write() {
        *g = list.clone();
    }
    persist_self_hosted_relays_in_state(state, &list)?;
    refresh_agent_self_hosted_enforced(state, &list);
    reconfigure_private_cloud_standby(state);
    Ok(list)
}

#[allow(clippy::too_many_arguments)]
pub fn update_self_hosted_relay(
    id: String,
    name: Option<String>,
    ws_url: Option<String>,
    access_token: Option<String>,
    clear_access_token: Option<bool>,
    server_pubkey_hex: Option<String>,
    connection_mode: Option<String>,
    link_mode: Option<String>,
    state: &RemoteAppState,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    let clean_id = id.trim();
    if clean_id.is_empty() {
        return Err("自建节点 ID 不能为空".into());
    }
    let mut list = list_self_hosted_relays(state);
    let Some(target) = list.iter_mut().find(|n| n.id == clean_id) else {
        return Err(format!("未找到指定的自建节点 ({clean_id})"));
    };
    if let Some(raw_ws) = ws_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        target.ws_url = kuku_proto::normalize_private_node_ws_url(raw_ws)?;
    }
    if let Some(raw_name) = name.as_deref() {
        let trimmed = raw_name.trim();
        target.name = if trimmed.is_empty() {
            target.ws_url.clone()
        } else {
            trimmed.to_owned()
        };
    }
    if clear_access_token == Some(true) {
        target.access_token = None;
    } else if let Some(raw_tok) = access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let clean_key = kuku_proto::validate_self_hosted_access_key(Some(raw_tok))?;
        target.access_token = Some(clean_key);
    }
    if let Some(raw_pk) = server_pubkey_hex.as_deref() {
        let trimmed = raw_pk.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            target.server_pubkey_hex = None;
        } else if trimmed.len() != 64 || !trimmed.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("server_pubkey_hex must be 64 hex chars (Ed25519 public key)".into());
        } else {
            target.server_pubkey_hex = Some(trimmed);
        }
    }
    if let Some(raw_cm) = connection_mode.as_deref() {
        target.connection_mode = normalize_relay_connection_mode(Some(raw_cm));
    }
    if let Some(raw_lm) = link_mode.as_deref() {
        target.link_mode = normalize_relay_link_mode(Some(raw_lm));
    }
    let now_ms = kuku_remote::now_epoch_ms();
    target.updated_at_ms = now_ms;
    crate::piv_auth::record_relay_timestamp(state, clean_id, now_ms);
    if let Ok(mut g) = state.self_hosted_relays.write() {
        *g = list.clone();
    }
    persist_self_hosted_relays_in_state(state, &list)?;
    refresh_agent_self_hosted_enforced(state, &list);
    reconfigure_private_cloud_standby(state);
    Ok(list)
}

pub fn update_self_hosted_relay_link_mode(
    id: String,
    link_mode: String,
    state: &RemoteAppState,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    update_self_hosted_relay(
        id,
        None,
        None,
        None,
        None,
        None,
        None,
        Some(link_mode),
        state,
    )
}

pub fn replace_self_hosted_relays(
    nodes: Vec<SelfHostedRelayNode>,
    state: &RemoteAppState,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    let existing_list = list_self_hosted_relays(state);
    let now_ms = kuku_remote::now_epoch_ms();
    let mut next_list: Vec<SelfHostedRelayNode> = Vec::with_capacity(nodes.len());
    for raw_node in nodes {
        let mut norm = normalize_self_hosted_relay_node(raw_node)?;
        if norm.access_token.is_none()
            && let Some(local_tok) = existing_list
                .iter()
                .find(|e| e.id == norm.id || e.ws_url == norm.ws_url)
                .and_then(|e| e.access_token.clone())
                .filter(|t| !t.trim().is_empty())
        {
            norm.access_token = Some(local_tok);
        }
        if let Some(dup) = next_list
            .iter_mut()
            .find(|e| e.id == norm.id || e.ws_url == norm.ws_url)
        {
            if norm.updated_at_ms >= dup.updated_at_ms {
                let fallback_tok = dup.access_token.take();
                *dup = norm;
                if dup.access_token.is_none() {
                    dup.access_token = fallback_tok;
                }
            } else if dup.access_token.is_none() && norm.access_token.is_some() {
                dup.access_token = norm.access_token;
            }
        } else {
            next_list.push(norm);
        }
    }
    for old in &existing_list {
        if !next_list.iter().any(|n| n.id == old.id) {
            crate::piv_auth::record_relay_tombstone(state, &old.id);
        }
    }
    for n in &next_list {
        crate::piv_auth::record_relay_timestamp(state, &n.id, n.updated_at_ms.max(now_ms));
    }
    if let Ok(mut g) = state.self_hosted_relays.write() {
        *g = next_list.clone();
    }
    persist_self_hosted_relays_in_state(state, &next_list)?;
    refresh_agent_self_hosted_enforced(state, &next_list);
    reconfigure_private_cloud_standby(state);
    Ok(next_list)
}

pub fn export_self_hosted_relay_code(
    ids: Option<Vec<String>>,
    passphrase: Option<String>,
    state: &RemoteAppState,
) -> Result<String, String> {
    let list = list_self_hosted_relays(state);
    let selected: Vec<SelfHostedRelayNode> = match ids.filter(|v| !v.is_empty()) {
        Some(filter_ids) => list
            .into_iter()
            .filter(|n| filter_ids.iter().any(|fid| fid.trim() == n.id))
            .collect(),
        None => list,
    };
    if selected.is_empty() {
        return Err("未找到可导出的自建节点".into());
    }
    encode_relay_bundle_code(&selected, passphrase.as_deref())
}

pub fn import_self_hosted_relay_code(
    code: String,
    passphrase: Option<String>,
    state: &RemoteAppState,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    let decoded = decode_relay_bundle_code(&code, passphrase.as_deref())?;
    let now_ms = kuku_remote::now_epoch_ms();
    let mut list = list_self_hosted_relays(state);
    upsert_self_hosted_relay_nodes_into(&mut list, decoded, now_ms);
    for item in &list {
        crate::piv_auth::record_relay_timestamp(state, &item.id, item.updated_at_ms.max(now_ms));
    }
    if let Ok(mut g) = state.self_hosted_relays.write() {
        *g = list.clone();
    }
    persist_self_hosted_relays_in_state(state, &list)?;
    refresh_agent_self_hosted_enforced(state, &list);
    reconfigure_private_cloud_standby(state);
    Ok(list)
}

pub fn get_relay_sync_passphrase(state: &RemoteAppState) -> Option<String> {
    if kuku_remote::portable::is_portable_mode() {
        return None;
    }
    load_relay_sync_passphrase(&state.data_dir)
}

pub fn set_relay_sync_passphrase(
    passphrase: Option<String>,
    state: &RemoteAppState,
) -> Result<(), String> {
    if kuku_remote::portable::is_portable_mode() {
        return if passphrase.as_deref().is_none_or(|s| s.trim().is_empty()) {
            Ok(())
        } else {
            Err("便携模式下请使用加密安全库同步口令".into())
        };
    }
    save_relay_sync_passphrase(&state.data_dir, passphrase.as_deref())
}

pub fn get_session_prefs_sync_passphrase(state: &RemoteAppState) -> Option<String> {
    load_session_prefs_sync_passphrase(&state.data_dir)
}

pub fn set_session_prefs_sync_passphrase(
    passphrase: Option<String>,
    state: &RemoteAppState,
) -> Result<(), String> {
    save_session_prefs_sync_passphrase(&state.data_dir, passphrase.as_deref())
}

#[cfg(feature = "cloud")]
fn active_account_cloud_credentials(state: &RemoteAppState) -> Result<(String, String), String> {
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
pub async fn get_account_totp_2fa_status(
    state: &RemoteAppState,
) -> Result<kuku_proto::cloud::TotpStatusResponse, String> {
    let (url, tok) = active_account_cloud_credentials(state)?;
    CloudClient::new(&url).totp_status(&tok).await
}

#[cfg(feature = "cloud")]
pub async fn verify_account_totp_2fa_step_up(
    code: Option<String>,
    recovery_code: Option<String>,
    state: &RemoteAppState,
) -> Result<kuku_proto::cloud::TotpStepUpVerifyResponse, String> {
    let (url, tok) = active_account_cloud_credentials(state)?;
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

#[cfg(feature = "cloud")]
pub async fn update_account_client_prefs_json(
    client_prefs_json: String,
    state: &RemoteAppState,
) -> Result<AccountSessionView, String> {
    let (url, tok) = active_account_cloud_credentials(state)?;
    let req = kuku_proto::CloudUpdateProfileRequest {
        display_name: None,
        avatar: None,
        client_prefs_json: Some(client_prefs_json.clone()),
    };
    let profile = CloudClient::new(&url).update_profile(&tok, &req).await?;
    let mut updated = state.account.read().map(|g| g.clone()).unwrap_or_default();
    updated.display_name = Some(profile.display_name);
    if let Some(cp) = profile.client_prefs_json.or(Some(client_prefs_json)) {
        updated.client_prefs_json = if cp.trim().is_empty() { None } else { Some(cp) };
    }
    if let Ok(mut g) = state.account.write() {
        *g = updated.clone();
    }
    state.cloud.record_local_profile_update(
        updated.display_name.as_deref().unwrap_or(""),
        updated.avatar.as_deref().unwrap_or(""),
        updated.client_prefs_json.as_deref(),
    );
    persist_account_respecting_trust_mode(&state.data_dir, &updated);
    Ok(get_account_session(state))
}

pub fn remove_self_hosted_relay(
    id: String,
    state: &RemoteAppState,
) -> Result<Vec<SelfHostedRelayNode>, String> {
    let mut list = list_self_hosted_relays(state);
    list.retain(|n| n.id != id);
    crate::piv_auth::record_relay_tombstone(state, &id);
    if let Ok(mut g) = state.self_hosted_relays.write() {
        *g = list.clone();
    }
    persist_self_hosted_relays_in_state(state, &list)?;
    refresh_agent_self_hosted_enforced(state, &list);
    reconfigure_private_cloud_standby(state);
    Ok(list)
}


#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct PrivateCloudStatusView {
    pub enabled: bool,
    pub ws_url: String,
    pub has_key: bool,
    pub peer_code: String,
    pub device_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_name: Option<String>,
    #[serde(default)]
    pub connection_state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_pubkey_hex: Option<String>,
    #[serde(default)]
    pub pubkey_pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rtt_ms: Option<u32>,
    #[serde(default)]
    pub mobile_controller_only: bool,
}

fn current_private_cloud_status(state: &RemoteAppState) -> PrivateCloudStatusView {
    let active_node = resolve_preferred_self_hosted_relay(state, None);
    let telemetry = state
        .standby_sh_telemetry
        .read()
        .ok()
        .map(|g| g.clone())
        .unwrap_or_default();
    let mobile_controller_only =
        crate::mobile_policy::is_mobile_self_account_only_enforced(&state.data_dir);
    #[cfg(feature = "role-agent")]
    let lan_only = state.agent_backend.is_lan_only_mode();
    #[cfg(not(feature = "role-agent"))]
    let lan_only = false;
    #[cfg(feature = "role-agent")]
    let shield_paused = state.agent_backend.is_shield_paused();
    #[cfg(not(feature = "role-agent"))]
    let shield_paused = false;

    let has_key = active_node
        .as_ref()
        .and_then(|n| n.access_token.as_deref())
        .is_some_and(|s| !s.trim().is_empty());
    let enabled = active_node.is_some() && has_key;
    let pubkey_pinned = active_node
        .as_ref()
        .and_then(|n| n.server_pubkey_hex.as_deref())
        .is_some_and(|s| !s.trim().is_empty());

    let connection_state = if active_node.is_none() {
        "disabled"
    } else if mobile_controller_only {
        "mobile_controller_only"
    } else if lan_only {
        "paused_lan_only"
    } else if shield_paused {
        "paused_shield"
    } else if !has_key {
        "degraded"
    } else if telemetry.signal_online || telemetry.announce_ok {
        "online"
    } else if telemetry.last_error.is_some() {
        "degraded"
    } else {
        "connecting"
    }
    .to_owned();

    let server_pubkey_hex = telemetry.server_pubkey_hex.or_else(|| {
        active_node
            .as_ref()
            .and_then(|n| n.server_pubkey_hex.clone())
    });

    PrivateCloudStatusView {
        enabled,
        ws_url: active_node
            .as_ref()
            .map(|n| n.ws_url.clone())
            .unwrap_or_default(),
        has_key,
        peer_code: kuku_proto::derive_peer_code(&state.device_id),
        device_id: state.device_id.clone(),
        relay_node_id: active_node.as_ref().map(|n| n.id.clone()),
        node_name: active_node.as_ref().map(|n| n.name.clone()),
        connection_state,
        last_error: telemetry.last_error,
        server_version: telemetry.server_version,
        server_pubkey_hex,
        pubkey_pinned,
        rtt_ms: telemetry.rtt_ms,
        mobile_controller_only,
    }
}

pub fn reconfigure_private_cloud_standby(state: &RemoteAppState) {
    if let Ok(mut guard) = state.standby_sh_shutdown.lock()
        && let Some(prev) = guard.take()
    {
        let _ = prev.send(true);
    }
    if let Ok(mut t) = state.standby_sh_telemetry.write() {
        *t = kuku_remote::SelfHostedStandbyLiveState::default();
    }
    let active_node = resolve_preferred_self_hosted_relay(state, None);
    let cfg_opt = active_node
        .as_ref()
        .and_then(|n| relay_node_to_standby_cfg(n, &state.device_id));
    if let Ok(mut g) = state.standby_sh_config.write() {
        *g = cfg_opt.clone();
    }
    #[cfg(feature = "role-agent")]
    {
        let any_sh = !list_self_hosted_relays(state).is_empty();
        state.agent_backend.set_self_hosted_enforced(any_sh);

        let lease_uid = state
            .account
            .read()
            .ok()
            .and_then(|a| a.lease.as_ref().map(|l| l.user_id.clone()));
        if state
            .agent_backend
            .bound_account_user_id()
            .as_deref()
            .is_some_and(|u| u.starts_with("private:"))
            || lease_uid.is_none()
        {
            state.agent_backend.set_bound_user_id(lease_uid);
        }

        #[cfg(any(
            target_os = "android",
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        ))]
        if !state.agent_backend.is_lan_only_mode()
            && !crate::mobile_policy::is_mobile_self_account_only_enforced(&state.data_dir)
            && !state.agent_backend.is_shield_paused()
            && let Some(cfg) = cfg_opt
        {
            let port = if state.agent_backend.krp_port() > 0 {
                state.agent_backend.krp_port()
            } else {
                state
                    .agent_backend
                    .start_lan_listener(state.agent_backend.preferred_krp_port())
            };
            let tx = kuku_remote::spawn_private_node_standby_worker_with_telemetry(
                cfg,
                kuku_remote::PrivateNodeAnnounceMeta {
                    node_kind: current_node_kind(),
                    apk_flavor: Some(active_apk_flavor()),
                    krp_port: port,
                },
                Arc::clone(&state.agent_backend) as Arc<dyn RemoteHostBackend>,
                Arc::clone(&state.standby_sh_telemetry),
            );
            if let Ok(mut guard) = state.standby_sh_shutdown.lock() {
                *guard = Some(tx);
            }
        }
        #[cfg(not(any(
            target_os = "android",
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        )))]
        let _ = cfg_opt;
    }
    #[cfg(not(feature = "role-agent"))]
    let _ = cfg_opt;
}

pub fn get_private_cloud_config(state: &RemoteAppState) -> PrivateCloudStatusView {
    current_private_cloud_status(state)
}

pub async fn probe_self_hosted_relay(
    id: Option<String>,
    ws_url: Option<String>,
    access_token: Option<String>,
    server_pubkey_hex: Option<String>,
    state: &RemoteAppState,
) -> Result<SelfHostedRelayProbeResult, String> {
    let saved_node = id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|rid| {
            list_self_hosted_relays(state)
                .into_iter()
                .find(|n| n.id == rid)
        });
    if id.as_deref().is_some_and(|s| !s.trim().is_empty()) && saved_node.is_none() {
        return Err("未找到指定的自建中继节点".into());
    }
    let eff_ws = ws_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| saved_node.as_ref().map(|n| n.ws_url.clone()))
        .ok_or_else(|| "自建中继节点地址不能为空".to_owned())?;
    let eff_tok = access_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| saved_node.as_ref().and_then(|n| n.access_token.clone()));
    let eff_pk = server_pubkey_hex
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| saved_node.as_ref().and_then(|n| n.server_pubkey_hex.clone()));

    let res = probe_self_hosted_node(&eff_ws, eff_tok.as_deref(), eff_pk.as_deref()).await?;

    let norm_ws = kuku_proto::normalize_private_node_ws_url(&eff_ws).unwrap_or(eff_ws);
    let matches_active = state
        .standby_sh_config
        .read()
        .ok()
        .and_then(|g| g.clone())
        .is_some_and(|cfg| cfg.ws_url.trim_end_matches('/') == norm_ws.trim_end_matches('/'));
    if matches_active && let Ok(mut t) = state.standby_sh_telemetry.write() {
        if let Some(rtt) = res.rtt_ms {
            t.rtt_ms = Some(rtt);
        }
        if res.server_version.is_some() {
            t.server_version = res.server_version.clone();
        }
        if res.server_pubkey_hex.is_some() {
            t.server_pubkey_hex = res.server_pubkey_hex.clone();
        }
        t.last_error = None;
    }
    Ok(res)
}

pub async fn set_private_cloud_config(
    node_addr: String,
    access_key: Option<String>,
    state: &RemoteAppState,
) -> Result<PrivateCloudStatusView, String> {
    Box::pin(set_private_cloud_config_inner(node_addr, access_key, state)).await
}

async fn set_private_cloud_config_inner(
    node_addr: String,
    access_key: Option<String>,
    state: &RemoteAppState,
) -> Result<PrivateCloudStatusView, String> {
    let (effective_addr, effective_key_opt, effective_name) = if node_addr
        .trim()
        .get(..16)
        .is_some_and(|p| p.eq_ignore_ascii_case("kuku-relay://v1/"))
    {
        let decoded = decode_relay_bundle_code(&node_addr, None)?;
        let first = decoded
            .into_iter()
            .next()
            .ok_or_else(|| "导入编码中未包含自建节点".to_owned())?;
        let merged_key = access_key
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .or(first.access_token);
        (first.ws_url, merged_key, first.name)
    } else {
        (node_addr, access_key, String::new())
    };
    let clean_ws = kuku_proto::normalize_private_node_ws_url(&effective_addr)?;
    let clean_key = kuku_proto::validate_self_hosted_access_key(effective_key_opt.as_deref())?;
    let probe_res = probe_self_hosted_node(&clean_ws, Some(&clean_key), None).await?;

    let existing_id = list_self_hosted_relays(state)
        .into_iter()
        .find(|n| n.ws_url.trim_end_matches('/') == clean_ws.trim_end_matches('/'))
        .map(|n| n.id);
    let target_id = if let Some(eid) = existing_id {
        let _ = update_self_hosted_relay(
            eid.clone(),
            (!effective_name.trim().is_empty()).then_some(effective_name),
            Some(clean_ws),
            Some(clean_key),
            None,
            probe_res.server_pubkey_hex.clone(),
            None,
            None,
            state,
        )?;
        eid
    } else {
        let updated = add_self_hosted_relay(
            if effective_name.trim().is_empty() {
                "Self-Hosted Relay".to_owned()
            } else {
                effective_name
            },
            clean_ws.clone(),
            Some(clean_key),
            probe_res.server_pubkey_hex.clone(),
            None,
            None,
            state,
        )?;
        updated
            .into_iter()
            .rfind(|n| n.ws_url.trim_end_matches('/') == clean_ws.trim_end_matches('/'))
            .map(|n| n.id)
            .unwrap_or_default()
    };
    if !target_id.is_empty() {
        sync_ui_preferences_patch(
            crate::UiPreferencesPatch {
                preferred_self_hosted_relay_id: Some(&target_id),
                ..Default::default()
            },
            state,
        );
    } else {
        reconfigure_private_cloud_standby(state);
    }
    Ok(current_private_cloud_status(state))
}

pub fn clear_private_cloud_config(state: &RemoteAppState) -> PrivateCloudStatusView {
    sync_ui_preferences_patch(
        crate::UiPreferencesPatch {
            preferred_self_hosted_relay_id: Some(OFFICIAL_RELAY_OVERRIDE_ID),
            ..Default::default()
        },
        state,
    );
    current_private_cloud_status(state)
}

pub async fn list_private_cloud_peers(
    _state: &RemoteAppState,
) -> Result<Vec<MeshNodeSummary>, String> {
    Ok(Vec::new())
}

fn nic_hash_cache() -> &'static std::sync::Mutex<(std::time::Instant, u64)> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<(std::time::Instant, u64)>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| {
        std::sync::Mutex::new((
            std::time::Instant::now() - std::time::Duration::from_secs(10),
            0,
        ))
    })
}

pub fn normalize_lan_ips_for_nic_hash(raw_ips: &[String]) -> Vec<String> {
    let mut normalized = Vec::with_capacity(raw_ips.len());
    for entry in raw_ips {
        let trimmed = entry.trim();
        let ip_opt = trimmed
            .parse::<std::net::SocketAddr>()
            .map(|sa| sa.ip())
            .ok()
            .or_else(|| {
                trimmed
                    .trim_start_matches('[')
                    .trim_end_matches(']')
                    .parse::<std::net::IpAddr>()
                    .ok()
            });
        let Some(ip) = ip_opt else {
            continue;
        };
        match ip {
            std::net::IpAddr::V4(v4) => {
                let octets = v4.octets();
                let is_fake_ip = octets[0] == 198 && (octets[1] & 0xfe) == 18;
                if v4.is_loopback() || v4.is_unspecified() || v4.is_link_local() || is_fake_ip {
                    continue;
                }
                normalized.push(format!("v4:{v4}"));
            }
            std::net::IpAddr::V6(v6) => {
                let segs = v6.segments();
                let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
                let is_ula = (segs[0] & 0xfe00) == 0xfc00;
                let is_tailscale_ula =
                    segs[0] == 0xfd7a && segs[1] == 0x115c && segs[2] == 0xa1e0;
                if v6.is_loopback()
                    || v6.is_unspecified()
                    || v6.is_multicast()
                    || is_link_local
                    || (is_ula && !is_tailscale_ula)
                {
                    continue;
                }
                normalized.push(format!(
                    "v6:{:04x}:{:04x}:{:04x}:{:04x}",
                    segs[0], segs[1], segs[2], segs[3]
                ));
            }
        }
    }
    if normalized.is_empty() && !raw_ips.is_empty() {
        normalized = raw_ips
            .iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
    }
    normalized.sort();
    normalized.dedup();
    normalized
}

fn hash_normalized_lan_ips(raw_ips: &[String]) -> u64 {
    use std::hash::{Hash, Hasher};
    let normalized = normalize_lan_ips_for_nic_hash(raw_ips);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    normalized.hash(&mut h);
    h.finish().max(1)
}

pub fn compute_local_nic_hash_uncached() -> u64 {
    kuku_remote::invalidate_local_lan_ip_cache();
    let ips = kuku_remote::detect_local_lan_ips(0);
    let val = hash_normalized_lan_ips(&ips);
    if let Ok(mut g) = nic_hash_cache().lock() {
        *g = (std::time::Instant::now(), val);
    }
    val
}

pub fn compute_local_nic_hash_cached() -> u64 {
    if let Ok(g) = nic_hash_cache().lock()
        && g.0.elapsed() < std::time::Duration::from_millis(10_000)
        && g.1 != 0
    {
        return g.1;
    }
    compute_local_nic_hash_uncached()
}

pub fn get_agent_host_status_inner(state: &RemoteAppState) -> AgentHostStatusView {
    let observed_country = kuku_remote::mobile_antifraud::observed_client_country();
    let ui_lang = get_ui_preferences(state).language;
    let mobile_antifraud_required = crate::mobile_policy::is_mobile_platform(current_os_label())
        && kuku_remote::mobile_antifraud::requires_mobile_antifraud_quiz(
            ui_lang.as_deref(),
            observed_country.as_deref(),
        );
    #[cfg(feature = "role-agent")]
    {
        let mut view = state.agent_backend.status_view();
        let official_uid = signed_in_official_account_uid(state);
        let self_only = crate::mobile_policy::is_mobile_self_account_only_enforced(&state.data_dir);
        let effective_uid = official_uid
            .as_deref()
            .or(view.bound_account_user_id.as_deref());
        view.mobile_antifraud_acked = state
            .agent_backend
            .has_valid_mobile_antifraud_ack(effective_uid, self_only);
        view.mobile_antifraud_required = mobile_antifraud_required;
        view.observed_client_country = observed_country;
        view
    }
    #[cfg(not(feature = "role-agent"))]
    {
        AgentHostStatusView {
            supported: false,
            host_id: state.device_id.clone(),
            host_name: crate::resolve_local_device_name(&state.data_dir),
            listening: false,
            shield_paused: true,
            krp_port: 0,
            hosting_remembered: false,
            remember_hosting_state: true,
            launch_at_login: false,
            close_to_tray: true,
            silent_autostart: true,
            headless_virtual_display: true,
            linux_prefer_drm_capture: false,
            linux_close_portal_on_idle: false,
            active_controllers: Vec::new(),
            bound_account_user_id: None,
            blackout_enabled: false,
            emergency_revoked_count: 0,
            requires_pin: false,
            has_static_pin: false,
            has_custom_password: false,
            dynamic_token_enabled: false,
            dynamic_token: None,
            dynamic_token_expires_at_ms: 0,
            manual_approval_enabled: false,
            require_verify_for_same_account: false,
            self_hosted_security_enforced: false,
            pending_approval: None,
            restricted_settings_likely: false,
            harmony_os_compat: false,
            harmony_os_version: None,
            screen_capture_granted: false,
            input_control_granted: false,
            last_disconnect_reason: None,
            input_events_received: 0,
            launched_packages: Vec::new(),
            allow_remote_terminal: false,
            allow_guest_power_control: false,
            filesystem_scope: "full_filesystem".to_owned(),
            all_files_access_granted: true,
            mcp_allowed: false,
            mcp_allow_terminal_exec: false,
            mcp_allow_file_read: false,
            mcp_allow_file_write: false,
            mcp_allow_screen_capture: false,
            mcp_allow_gui_input: false,
            active_pty_sessions: 0,
            host_identity_pubkey_hex: None,
            trusted_controller_count: 0,
            lan_only_mode: false,
            lan_allow_overlay_mesh: true,
            guard_banner_mode: "lan_silent".to_owned(),
            mobile_guard_overlay_mode: "expanded".to_owned(),
            sensitive_app_privacy_shield: true,
            allow_mic_uplink: false,
            mic_uplink_supported: false,
            mic_uplink_active: false,
            mic_uplink_muted_by_host: false,
            mic_uplink_controller_name: None,
            local_lan_ips: Vec::new(),
            allow_port_mapping: false,
            port_mapping_scope: "disabled".to_owned(),
            active_port_mapping_streams: 0,
            custom_p2p_port: 0,
            external_wan_host: None,
            external_wan_port: 0,
            enable_local_upnp: false,
            upnp_mapped_addr: None,
            wol_enabled: false,
            wol_selected_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            wol_bios_confirmed: false,
            wol_verified_at_ms: 0,
            wol_verified_macs: Vec::new(),
            wol_verified_os_ready: false,
            require_piv_hardware_controller: false,
            agent_only_mode_enabled: false,
            mobile_self_account_only: crate::mobile_policy::is_mobile_platform(current_os_label()),
            mobile_antifraud_acked: false,
            mobile_antifraud_required,
            observed_client_country: observed_country,
            host_totp_enabled: false,
            host_totp_mode: kuku_proto::HostTotpMode::Off,
            host_totp_pending_setup: false,
            host_totp_recovery_codes_remaining: 0,
            require_totp_for_trusted: false,
            require_totp_even_with_piv: false,
            require_totp_for_same_account: false,
            allow_host_hybrid_gfx: kuku_remote::gfx_hybrid::host_allows_hybrid_gfx(),
        }
    }
}


pub fn get_host_totp_status(state: &RemoteAppState) -> crate::HostTotpStatusView {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.host_totp_status()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        crate::HostTotpStatusView::default()
    }
}

pub fn setup_host_totp(
    current_password: Option<String>,
    state: &RemoteAppState,
) -> Result<crate::HostTotpSetupView, String> {
    #[cfg(feature = "role-agent")]
    {
        state
            .agent_backend
            .setup_host_totp(current_password.as_deref())
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (current_password, state);
        Err("当前安装包为纯主控端，不支持配置本机被控验证器".into())
    }
}

pub fn confirm_host_totp(
    code: String,
    mode: Option<kuku_proto::HostTotpMode>,
    state: &RemoteAppState,
) -> Result<crate::HostTotpConfirmView, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.confirm_host_totp(&code, mode)
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (code, mode, state);
        Err("当前安装包为纯主控端，不支持配置本机被控验证器".into())
    }
}

pub fn disable_host_totp(
    current_password: Option<String>,
    code: Option<String>,
    recovery_code: Option<String>,
    state: &RemoteAppState,
) -> Result<crate::HostTotpStatusView, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.disable_host_totp(
            current_password.as_deref(),
            code.as_deref(),
            recovery_code.as_deref(),
        )
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (current_password, code, recovery_code, state);
        Err("当前安装包为纯主控端，不支持配置本机被控验证器".into())
    }
}

pub fn regenerate_host_totp_recovery(
    code: String,
    state: &RemoteAppState,
) -> Result<crate::HostTotpRecoveryCodesView, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.regenerate_host_totp_recovery(&code)
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (code, state);
        Err("当前安装包为纯主控端，不支持配置本机被控验证器".into())
    }
}

pub fn set_host_totp_policy(
    mode: Option<kuku_proto::HostTotpMode>,
    require_totp_for_trusted: Option<bool>,
    require_totp_even_with_piv: Option<bool>,
    require_totp_for_same_account: Option<bool>,
    state: &RemoteAppState,
) -> Result<crate::HostTotpStatusView, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_host_totp_policy(
            mode,
            require_totp_for_trusted,
            require_totp_even_with_piv,
            require_totp_for_same_account,
        )
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (
            mode,
            require_totp_for_trusted,
            require_totp_even_with_piv,
            require_totp_for_same_account,
            state,
        );
        Err("当前安装包为纯主控端，不支持配置本机被控验证器".into())
    }
}

pub async fn submit_pending_auth(
    attempt_id: Option<&str>,
    host_id: Option<&str>,
    pin: &str,
    trust_device: Option<bool>,
    totp_code: Option<String>,
) -> Result<(), String> {
    kuku_remote::submit_pending_auth_with_totp(attempt_id, host_id, pin, trust_device, totp_code)
        .await
}

pub async fn get_agent_host_status(
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    Ok(get_agent_host_status_inner(state))
}

pub async fn set_agent_security_pin(
    pin: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (pin, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        let cleaned = pin.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        if let Some(ref p) = cleaned {
            kuku_proto::validate_strong_security_pin(p)?;
        }
        state.agent_backend.set_security_pin(cleaned);
        if state.agent_backend.bound_account_user_id().is_none()
            && !state.agent_backend.has_explicit_local_verification()
        {
            state.agent_backend.stop_lan_listener();
        } else if cfg!(target_os = "android")
            && !state.agent_backend.is_shield_paused()
            && state.agent_backend.krp_port() == 0
        {
            state
                .agent_backend
                .start_lan_listener(state.agent_backend.preferred_krp_port());
        }
        Ok(state.agent_backend.status_view())
    }
}

#[cfg(feature = "role-agent")]
fn apply_lan_only_transition_with_overlay(
    state: &RemoteAppState,
    prev_lan_only: bool,
    next_lan_only: bool,
    prev_allow_overlay: bool,
    next_allow_overlay: bool,
) {
    if next_lan_only {
        if !state.agent_backend.is_shield_paused() && state.agent_backend.krp_port() == 0 {
            let _ = state
                .agent_backend
                .start_lan_listener(state.agent_backend.preferred_krp_port());
        }
        if !prev_lan_only {
            reconfigure_private_cloud_standby(state);
            sync_cloud_mesh_registration_inner(state);
        }
        if !prev_lan_only || (prev_allow_overlay && !next_allow_overlay) {
            let reason = if !prev_lan_only {
                "lan_only_mode_enabled"
            } else {
                "lan_overlay_disabled"
            };
            let _ = state.agent_backend.disconnect_non_lan_controllers(reason);
        }
        state.agent_backend.notify_guard_ui_changed();
    } else if prev_lan_only {
        reconfigure_private_cloud_standby(state);
        sync_cloud_mesh_registration_inner(state);
        state.agent_backend.notify_guard_ui_changed();
    }
}

#[allow(clippy::too_many_arguments)]
pub async fn set_agent_security_options(
    dynamic_token_enabled: Option<bool>,
    manual_approval_enabled: Option<bool>,
    require_verify_for_same_account: Option<bool>,
    lan_only_mode: Option<bool>,
    guard_banner_mode: Option<String>,
    require_piv_hardware_controller: Option<bool>,
    lan_allow_overlay_mesh: Option<bool>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    Box::pin(async move {
        #[cfg(not(feature = "role-agent"))]
        {
            let _ = (
                dynamic_token_enabled,
                manual_approval_enabled,
                require_verify_for_same_account,
                lan_only_mode,
                guard_banner_mode,
                require_piv_hardware_controller,
                lan_allow_overlay_mesh,
                state,
            );
            Err("agent host role is not enabled in this edition".into())
        }
        #[cfg(feature = "role-agent")]
        {
            state.agent_backend.set_security_options(
                dynamic_token_enabled,
                manual_approval_enabled,
                require_verify_for_same_account,
            );
            if let Some(req_piv) = require_piv_hardware_controller {
                state
                    .agent_backend
                    .set_require_piv_hardware_controller(req_piv);
            }
            if lan_only_mode.is_some()
                || guard_banner_mode.is_some()
                || lan_allow_overlay_mesh.is_some()
            {
                let (prev_lan, next_lan, prev_overlay, next_overlay) = state
                    .agent_backend
                    .set_lan_only_and_guard_banner_options_with_overlay(
                        lan_only_mode,
                        guard_banner_mode.as_deref(),
                        lan_allow_overlay_mesh,
                    );
                apply_lan_only_transition_with_overlay(
                    state,
                    prev_lan,
                    next_lan,
                    prev_overlay,
                    next_overlay,
                );
            }
            if state.agent_backend.bound_account_user_id().is_none()
                && !state.agent_backend.has_explicit_local_verification()
            {
                state.agent_backend.stop_lan_listener();
            }
            Ok(state.agent_backend.status_view())
        }
    })
    .await
}

pub fn ensure_not_agent_only_mode(state: &RemoteAppState) -> Result<(), String> {
    #[cfg(feature = "role-agent")]
    {
        if state.agent_backend.is_agent_only_mode_enabled() {
            return Err(
                "AGENT_ONLY_MODE_LOCKED: 本机已开启「纯被控模式」，已禁止向其他设备发起远程控制"
                    .to_owned(),
            );
        }
    }
    #[cfg(not(feature = "role-agent"))]
    let _ = state;
    Ok(())
}

pub async fn set_agent_only_mode(
    enabled: bool,
    unlock_pin: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (enabled, unlock_pin, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        state
            .agent_backend
            .set_agent_only_mode(enabled, unlock_pin.as_deref())?;
        if enabled {
            let clients_to_disconnect: Vec<Arc<kuku_remote::KrpRemoteClient>> = state
                .clients
                .lock()
                .map(|mut map| map.drain().map(|(_, c)| c).collect())
                .unwrap_or_default();
            for c in clients_to_disconnect {
                c.disconnect();
            }
        }
        Ok(state.agent_backend.status_view())
    }
}

pub async fn rotate_agent_dynamic_token(
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.rotate_dynamic_token_now();
        Ok(state.agent_backend.status_view())
    }
}

pub async fn resolve_incoming_control_approval(
    request_id: String,
    approved: bool,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (request_id, approved, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        #[cfg(target_os = "windows")]
        if approved {
            let now_ms = kuku_remote::now_epoch_ms();
            if now_ms.saturating_sub(crate::desktop_host::platform::last_remote_pointer_inject_ms())
                < 140
            {
                return Err(
                    "已拦截远端模拟鼠标点击授权，请使用被控端本地物理鼠标点击同意".into(),
                );
            }
        }
        let _ = state
            .agent_backend
            .resolve_manual_approval(&request_id, approved);
        Ok(state.agent_backend.status_view())
    }
}

pub fn list_trusted_controllers(
    state: &RemoteAppState,
) -> Vec<kuku_proto::TrustedControllerEntry> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        Vec::new()
    }
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.list_trusted_controllers()
    }
}

pub fn revoke_trusted_controller(
    id_or_pubkey: String,
    state: &RemoteAppState,
) -> Result<Vec<kuku_proto::TrustedControllerEntry>, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (id_or_pubkey, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        let _ = state.agent_backend.revoke_trusted_controller(&id_or_pubkey);
        Ok(state.agent_backend.list_trusted_controllers())
    }
}

pub fn clear_trusted_controllers(
    state: &RemoteAppState,
) -> Result<usize, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        Ok(state.agent_backend.clear_trusted_controllers())
    }
}

pub fn list_security_audit_logs(
    limit: Option<usize>,
    state: &RemoteAppState,
) -> Vec<kuku_proto::SecurityAuditRecord> {
    let capped = limit.unwrap_or(80).clamp(1, 300);
    #[cfg(not(feature = "role-agent"))]
    {
        kuku_remote::read_recent_security_audit_records(&state.data_dir, capped)
    }
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.list_security_audit_logs(capped)
    }
}

pub fn apply_effective_cloud_base_url(state: &RemoteAppState) {
    let base = official_update_cloud_base_url(state);
    #[cfg(feature = "role-agent")]
    state.agent_backend.set_cloud_base_url(&base);
    #[cfg(not(feature = "role-agent"))]
    let _ = base;
}

pub fn sync_cloud_mesh_registration_inner(state: &RemoteAppState) {
    apply_effective_cloud_base_url(state);
    #[cfg(not(feature = "cloud"))]
    {
        state.shutdown_cloud();
    }
    #[cfg(feature = "cloud")]
    {
        sync_cloud_mesh_registration_inner_cloud(state);
    }
}

#[cfg(feature = "cloud")]
fn sync_cloud_mesh_registration_inner_cloud(state: &RemoteAppState) {
    let acc = state.account.read().map(|g| g.clone()).unwrap_or_default();
    #[cfg(feature = "role-agent")]
    if let Some(ref lease) = acc.lease {
        state
            .agent_backend
            .set_bound_user_id(Some(lease.user_id.clone()));
    }
    #[cfg(feature = "role-agent")]
    if state.agent_backend.is_lan_only_mode() {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "cloud.signal",
            "sync_cloud_mesh_registration skipped: lan_only_mode=true",
        );
        state.replace_cloud_handle(None);
        return;
    }
    let (Some(url), Some(tok), Some(_lease)) = (acc.cloud_url, acc.access_token, acc.lease) else {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "cloud.signal",
            "sync_cloud_mesh_registration skipped: missing cloud_url, access_token, or lease",
        );
        return;
    };

    #[cfg(all(
        feature = "role-agent",
        any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        )
    ))]
    let (krp_port, lan_addrs, targets, host_backend): HostRegistrationTuple = if !state.agent_backend.is_shield_paused() {
        (
            state.agent_backend.krp_port(),
            state.agent_backend.lan_addrs_if_listening(),
            state.agent_backend.list_targets(),
            Some(Arc::clone(&state.agent_backend) as Arc<dyn RemoteHostBackend>),
        )
    } else {
        (0, Vec::new(), Vec::new(), None)
    };
    #[cfg(not(all(
        feature = "role-agent",
        any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        )
    )))]
    let (krp_port, lan_addrs, targets, host_backend): HostRegistrationTuple = (0, Vec::new(), Vec::new(), None);

    let resolved_name = crate::resolve_local_device_name(&state.data_dir);
    let requires_pin = {
        #[cfg(feature = "role-agent")]
        {
            state.agent_backend.requires_pin()
        }
        #[cfg(not(feature = "role-agent"))]
        {
            false
        }
    };

    let (wol_enabled, wol_macs, wol_broadcast_addrs) = {
        #[cfg(feature = "role-agent")]
        {
            state.agent_backend.wol_registration_tuple()
        }
        #[cfg(not(feature = "role-agent"))]
        {
            (false, Vec::new(), Vec::new())
        }
    };

    if let Ok(ch) = state.cloud.handle.lock()
        && let Some(ref existing_handle) = *ch
        && !existing_handle.is_auth_expired()
        && existing_handle.matches_session(&url, &tok)
        && existing_handle.matches_registration_endpoint(krp_port, host_backend.is_some())
    {
        existing_handle.update_live_wol_registration(
            wol_enabled,
            wol_macs,
            wol_broadcast_addrs,
        );
        let _ = existing_handle.push_live_registration(
            &resolved_name,
            Some(requires_pin),
            Some(targets),
        );
        if !existing_handle.is_online() {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "cloud.signal",
                &format!(
                    "sync_cloud_mesh_registration waking offline handle krp_port={krp_port} has_host_backend={}",
                    host_backend.is_some()
                ),
            );
            existing_handle.reconnect_now();
        }
        return;
    }

    let reg = MeshDeviceRegistration {
        device_id: state.device_id.clone(),
        display_name: resolved_name,
        os_platform: current_os_label().to_owned(),
        node_kind: current_node_kind(),
        apk_flavor: Some(active_apk_flavor()),
        public_key_hex: state.device_pubkey_hex.clone(),
        krp_port,
        lan_addrs,
        wan_addrs: Vec::new(),
        wol_enabled,
        wol_macs,
        wol_broadcast_addrs,
        requires_pin,
        targets,
        ext: kuku_proto::KrpExtBag::new(),
    };
    let fast_initial_register = state
        .startup_handoff_armed
        .load(std::sync::atomic::Ordering::SeqCst);
    let has_host_backend = host_backend.is_some();
    match kuku_remote::cloud::spawn_cloud_mesh_agent_with_options(
        url,
        tok,
        reg,
        host_backend,
        fast_initial_register,
    ) {
        Ok(handle) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "cloud.signal",
                &format!(
                    "spawned CloudMeshHandle krp_port={krp_port} has_host_backend={has_host_backend}"
                ),
            );
            state.replace_cloud_handle(Some(handle));
        }
        Err(err) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "cloud.signal",
                &format!(
                    "failed to spawn CloudMeshHandle krp_port={krp_port} has_host_backend={has_host_backend}: {err}"
                ),
            );
        }
    }
}

/// Triggers an immediate `/v1/signal` WebSocket reconnect on the active cloud mesh handle
/// (if present), e.g., upon Android foreground resume after Doze.
pub fn wake_cloud_signal_reconnect(state: &RemoteAppState) {
    state.cloud.reconnect_now();
}

/// Automatically restores local controlled hosting on startup / session refresh when the user had
/// previously enabled hosting (`hosting_remembered && remember_hosting_state`) and OS permissions
/// are granted.
pub fn try_auto_restore_agent_hosting(state: &RemoteAppState) {
    #[cfg(not(any(feature = "cloud", feature = "role-agent")))]
    let _ = state;
    #[cfg(any(feature = "cloud", feature = "role-agent"))]
    if kuku_remote::portable::is_portable_mode()
        && !kuku_remote::portable::portable_allow_host_mode()
    {
        return;
    }
    #[cfg(all(
        feature = "role-agent",
        any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        )
    ))]
    {
        let handoff_armed = state
            .startup_handoff_armed
            .load(std::sync::atomic::Ordering::SeqCst);
        let status_before = state.agent_backend.status_view();
        let should_restore = handoff_armed || state.agent_backend.should_auto_restore_hosting();
        let paused_before = status_before.shield_paused;
        let port_before = status_before.krp_port;
        let outcome = if !should_restore {
            "skipped"
        } else if !paused_before && port_before != 0 {
            "already_active"
        } else {
            match resume_agent_hosting_inner(state) {
                Ok(_) => "restored",
                Err(err) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.restore",
                        &format!("auto-restore hosting skipped/failed: {err}"),
                    );
                    "skipped"
                }
            }
        };
        if matches!(outcome, "restored" | "already_active") {
            state
                .startup_handoff_armed
                .store(false, std::sync::atomic::Ordering::SeqCst);
        }
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "host.restore",
            &format!(
                "handoff_armed={handoff_armed} remember_hosting_state={} hosting_remembered={} allow_remote_terminal={} paused={paused_before} port={port_before} outcome={outcome}",
                status_before.remember_hosting_state,
                status_before.hosting_remembered,
                status_before.allow_remote_terminal,
            ),
        );
    }
    #[cfg(feature = "cloud")]
    {
        let needs_cloud_sync = state
            .cloud
            .handle
            .lock()
            .ok()
            .is_some_and(|ch| ch.is_none());
        if needs_cloud_sync {
            sync_cloud_mesh_registration_inner(state);
        }
    }
    #[cfg(feature = "role-agent")]
    {
        let needs_private_standby = !state.agent_backend.is_shield_paused()
            && !state.agent_backend.is_lan_only_mode()
            && state
                .standby_sh_config
                .read()
                .ok()
                .is_some_and(|g| g.is_some())
            && state
                .standby_sh_shutdown
                .lock()
                .ok()
                .is_some_and(|g| g.is_none());
        if needs_private_standby {
            reconfigure_private_cloud_standby(state);
        }
    }
}

/// Starts KRP LAN listener + Private Cloud / Official Cloud mesh registration unconditionally
/// when launched as the macOS `LoginWindow` or Windows `Winlogon` pre-login daemon (`--loginwindow-agent`),
/// before any user logs into the desktop session.
pub fn force_start_loginwindow_hosting(state: &RemoteAppState) {
    #[cfg(all(feature = "role-agent", any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        let has_account_uid = state
            .account
            .read()
            .ok()
            .and_then(|a| a.lease.as_ref().map(|l| l.user_id.clone()));
        if let Some(uid) = has_account_uid {
            state.agent_backend.set_bound_user_id(Some(uid));
        }
        let _ = state
            .agent_backend
            .start_lan_listener(state.agent_backend.preferred_krp_port());
        state.agent_backend.mark_hosting_remembered(true);
        reconfigure_private_cloud_standby(state);
        sync_cloud_mesh_registration_inner(state);
    }
    #[cfg(not(all(feature = "role-agent", any(target_os = "macos", target_os = "windows", target_os = "linux"))))]
    let _ = state;
}

pub fn stop_all_agent_sessions_inner(
    state: &RemoteAppState,
    reason: &str,
) -> AgentHostStatusView {
    state
        .startup_handoff_armed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    state.shutdown_cloud();
    if let Ok(mut sh) = state.standby_sh_shutdown.lock()
        && let Some(prev) = sh.take() {
            let _ = prev.send(true);
        }
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.mark_hosting_remembered(false);
        state.agent_backend.emergency_stop(reason);
        sync_cloud_mesh_registration_inner(state);
        state.agent_backend.status_view()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = reason;
        AgentHostStatusView {
            supported: false,
            host_id: state.device_id.clone(),
            host_name: crate::resolve_local_device_name(&state.data_dir),
            listening: false,
            shield_paused: true,
            krp_port: 0,
            hosting_remembered: false,
            remember_hosting_state: true,
            launch_at_login: false,
            close_to_tray: true,
            silent_autostart: true,
            headless_virtual_display: true,
            linux_prefer_drm_capture: false,
            linux_close_portal_on_idle: false,
            active_controllers: Vec::new(),
            bound_account_user_id: None,
            blackout_enabled: false,
            emergency_revoked_count: 0,
            requires_pin: false,
            has_static_pin: false,
            has_custom_password: false,
            dynamic_token_enabled: false,
            dynamic_token: None,
            dynamic_token_expires_at_ms: 0,
            manual_approval_enabled: false,
            require_verify_for_same_account: false,
            self_hosted_security_enforced: false,
            pending_approval: None,
            restricted_settings_likely: false,
            harmony_os_compat: false,
            harmony_os_version: None,
            screen_capture_granted: false,
            input_control_granted: false,
            last_disconnect_reason: None,
            input_events_received: 0,
            launched_packages: Vec::new(),
            allow_remote_terminal: false,
            allow_guest_power_control: false,
            filesystem_scope: "full_filesystem".to_owned(),
            all_files_access_granted: true,
            mcp_allowed: false,
            mcp_allow_terminal_exec: false,
            mcp_allow_file_read: false,
            mcp_allow_file_write: false,
            mcp_allow_screen_capture: false,
            mcp_allow_gui_input: false,
            active_pty_sessions: 0,
            host_identity_pubkey_hex: None,
            trusted_controller_count: 0,
            lan_only_mode: false,
            lan_allow_overlay_mesh: true,
            guard_banner_mode: "lan_silent".to_owned(),
            mobile_guard_overlay_mode: "expanded".to_owned(),
            sensitive_app_privacy_shield: true,
            allow_mic_uplink: false,
            mic_uplink_supported: false,
            mic_uplink_active: false,
            mic_uplink_muted_by_host: false,
            mic_uplink_controller_name: None,
            local_lan_ips: Vec::new(),
            allow_port_mapping: false,
            port_mapping_scope: "disabled".to_owned(),
            active_port_mapping_streams: 0,
            custom_p2p_port: 0,
            external_wan_host: None,
            external_wan_port: 0,
            enable_local_upnp: false,
            upnp_mapped_addr: None,
            wol_enabled: false,
            wol_selected_macs: Vec::new(),
            wol_broadcast_addrs: Vec::new(),
            wol_bios_confirmed: false,
            wol_verified_at_ms: 0,
            wol_verified_macs: Vec::new(),
            wol_verified_os_ready: false,
            require_piv_hardware_controller: false,
            agent_only_mode_enabled: false,
            mobile_self_account_only: crate::mobile_policy::is_mobile_platform(current_os_label()),
            mobile_antifraud_acked: false,
            mobile_antifraud_required: false,
            observed_client_country: None,
            host_totp_enabled: false,
            host_totp_mode: kuku_proto::HostTotpMode::Off,
            host_totp_pending_setup: false,
            host_totp_recovery_codes_remaining: 0,
            require_totp_for_trusted: false,
            require_totp_even_with_piv: false,
            require_totp_for_same_account: false,
            allow_host_hybrid_gfx: kuku_remote::gfx_hybrid::host_allows_hybrid_gfx(),
        }
    }
}


pub fn signed_in_official_account_uid(state: &RemoteAppState) -> Option<String> {
    let acc = state.account.read().ok()?;
    if !acc.signed_in {
        return None;
    }
    let lease_uid = acc
        .lease
        .as_ref()
        .map(|l| l.user_id.trim())
        .filter(|s| !s.is_empty() && !s.starts_with("private:"))?;
    if acc
        .access_token
        .as_deref()
        .map(str::trim)
        .is_none_or(str::is_empty)
    {
        return None;
    }
    Some(lease_uid.to_owned())
}

pub fn canonical_mobile_antifraud_declaration(os_label: &str, locale: Option<&str>) -> String {
    kuku_remote::mobile_antifraud::canonical_mobile_antifraud_declaration(os_label, locale)
}

pub fn mobile_antifraud_declaration_matches(typed: &str, expected: &str) -> bool {
    kuku_remote::mobile_antifraud::mobile_antifraud_declaration_matches(typed, expected)
}

pub fn begin_mobile_host_antifraud_challenge(
    locale: Option<String>,
    state: &RemoteAppState,
) -> Result<crate::MobileHostAntiFraudChallengeView, String> {
    let mobile_self_only =
        crate::mobile_policy::is_mobile_self_account_only_for_platform(current_os_label(), &state.data_dir);
    let (challenge_state, view) = kuku_remote::mobile_antifraud::create_challenge(
        current_os_label(),
        locale.as_deref(),
        mobile_self_only,
    );
    if let Ok(mut guard) = state.mobile_host_antifraud_challenge.lock() {
        *guard = Some(challenge_state);
    }
    Ok(view)
}

pub fn advance_mobile_host_antifraud_step(
    challenge_id: String,
    step: u8,
    state: &RemoteAppState,
) -> Result<crate::MobileAntiFraudStepAdvanceView, String> {
    let mut guard = state
        .mobile_host_antifraud_challenge
        .lock()
        .map_err(|_| "MOBILE_ANTIFRAUD_CHALLENGE_EXPIRED: 反诈状态锁异常".to_owned())?;
    kuku_remote::mobile_antifraud::advance_step(&mut guard, &challenge_id, step)
}

pub fn submit_mobile_host_antifraud_quiz(
    challenge_id: String,
    step: u8,
    option_id: String,
    state: &RemoteAppState,
) -> Result<crate::MobileAntiFraudQuizSubmitView, String> {
    let mut guard = state
        .mobile_host_antifraud_challenge
        .lock()
        .map_err(|_| "MOBILE_ANTIFRAUD_CHALLENGE_EXPIRED: 反诈状态锁异常".to_owned())?;
    kuku_remote::mobile_antifraud::submit_quiz(&mut guard, &challenge_id, step, &option_id)
}

pub fn cancel_mobile_host_antifraud_challenge(state: &RemoteAppState) {
    if let Ok(mut guard) = state.mobile_host_antifraud_challenge.lock() {
        *guard = None;
    }
}

#[cfg(feature = "role-agent")]
fn verify_and_consume_mobile_antifraud_challenge(
    state: &RemoteAppState,
    challenge_id: Option<&str>,
    declaration: Option<&str>,
) -> Result<(), String> {
    let mut guard = state
        .mobile_host_antifraud_challenge
        .lock()
        .map_err(|_| "MOBILE_ANTIFRAUD_CHALLENGE_EXPIRED: 反诈状态锁异常".to_owned())?;
    kuku_remote::mobile_antifraud::verify_and_consume(&mut guard, challenge_id, declaration)
}

/// Disconnects all currently active remote controllers immediately via `SessionKicked`
/// while keeping LAN & Cloud standby online so manual reconnection succeeds at any time.
pub fn disconnect_active_agent_sessions_inner(
    state: &RemoteAppState,
    reason: &str,
) -> AgentHostStatusView {
    #[cfg(feature = "role-agent")]
    {
        let was_listening = !state.agent_backend.is_shield_paused();
        state.agent_backend.disconnect_active_controllers(reason);
        if was_listening && state.agent_backend.krp_port() == 0 {
            let _ = state
                .agent_backend
                .start_lan_listener(state.agent_backend.preferred_krp_port());
        }
        state.agent_backend.notify_guard_ui_changed();
        state.agent_backend.status_view()
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = reason;
        stop_all_agent_sessions_inner(state, "unsupported")
    }
}

pub fn resume_agent_hosting_inner(
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    resume_agent_hosting_core(state, true)
}

fn resume_agent_hosting_core(
    state: &RemoteAppState,
    sync_transports: bool,
) -> Result<AgentHostStatusView, String> {
    if !kuku_remote::portable::portable_allow_host_mode() {
        return Err(
            "便携模式下默认禁止开启宿主机被控端 (portable_allow_host_mode = false)".into(),
        );
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (state, sync_transports);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(all(
        feature = "role-agent",
        any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        )
    ))]
    {
        let os_lbl = current_os_label();
        let mobile_self_only =
            crate::agent_host::is_mobile_self_account_only_for_platform(os_lbl, &state.data_dir);
        let (screen_ok, input_ok) = state.agent_backend.permission_grants();
        let desktop_terminal_ready = matches!(os_lbl, "macos" | "windows" | "linux")
            && state.agent_backend.status_view().allow_remote_terminal;
        if !desktop_terminal_ready {
            crate::agent_host::validate_host_permissions(os_lbl, screen_ok, input_ok)?;
        }

        let official_uid = signed_in_official_account_uid(state);
        if mobile_self_only {
            if let Some(uid) = official_uid {
                state.agent_backend.set_bound_user_id(Some(uid));
            } else {
                state.agent_backend.set_bound_user_id(None);
                if !state.agent_backend.has_explicit_local_verification() {
                    return Err(
                        "请先开启 5分钟安全令牌、自定义连接密码、手动接收申请或单机动态口令（TOTP），或登录官方账号"
                            .into(),
                    );
                }
            }
        } else {
            let has_sh_relay = resolve_preferred_self_hosted_relay(state, None).is_some();
            if sync_transports {
                let has_account_uid = state
                    .account
                    .read()
                    .ok()
                    .and_then(|a| a.lease.as_ref().map(|l| l.user_id.clone()));
                if let Some(uid) = has_account_uid {
                    state.agent_backend.set_bound_user_id(Some(uid));
                }
            }
            if state.agent_backend.bound_account_user_id().is_none()
                && !state.agent_backend.has_any_active_verification()
                && !has_sh_relay
            {
                return Err("请先登录账号，或开启安全码 / 5分钟安全令牌 / 手动接收申请".into());
            }
        }
        let port = state
            .agent_backend
            .start_lan_listener(state.agent_backend.preferred_krp_port());
        if port == 0 {
            return Err("failed to bind KRP host listener port".into());
        }
        if state.agent_backend.status_view().remember_hosting_state {
            state.agent_backend.mark_hosting_remembered(true);
        } else {
            state.agent_backend.notify_guard_ui_changed();
        }
        if sync_transports {
            reconfigure_private_cloud_standby(state);
            sync_cloud_mesh_registration_inner(state);
        }
        Ok(state.agent_backend.status_view())
    }
    #[cfg(all(
        feature = "role-agent",
        not(any(
            target_os = "android",
            target_os = "ios",
            target_os = "macos",
            target_os = "windows",
            target_os = "linux"
        ))
    ))]
    {
        let _ = (state, sync_transports);
        Err("agent host role is only active on Android, iOS, macOS, and Windows devices".into())
    }
}

/// Immediately cuts off all active KRP host listeners, Cloud relay tunnels, and AMOLED blackout
/// (`docs/08` anti-spy kill switch). If signed into KuKu Cloud, keeps the session online in
/// controller-only mode (`targets = []`, `host_backend = None`) so remote hosting is revoked while
/// outbound device browsing remains functional.
pub async fn stop_all_agent_sessions(
    reason: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    let why = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("manual_emergency_stop");
    Ok(stop_all_agent_sessions_inner(state, why))
}

pub async fn disconnect_active_agent_sessions(
    reason: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    let why = reason
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("host_user_disconnect_session");
    Ok(disconnect_active_agent_sessions_inner(state, why))
}

/// Enables (or re-arms) the local Agent KRP listener and re-syncs Cloud / Private Cloud presence
/// ONLY after verifying that all required OS permissions are granted.
pub async fn resume_agent_hosting(
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    resume_agent_hosting_with_proof(None, None, false, true, None, state).await
}

pub async fn resume_agent_hosting_with_proof(
    antifraud_challenge_id: Option<String>,
    antifraud_declaration: Option<String>,
    auto_restore: bool,
    remember_antifraud_ack: bool,
    locale: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    if crate::mobile_policy::is_mobile_platform(current_os_label()) {
        #[cfg(feature = "role-agent")]
        {
            let already_active = !state.agent_backend.is_shield_paused();
            let official_uid = signed_in_official_account_uid(state);
            let self_only =
                crate::mobile_policy::is_mobile_self_account_only_enforced(&state.data_dir);
            let already_acked = state
                .agent_backend
                .has_valid_mobile_antifraud_ack(official_uid.as_deref(), self_only);
            let auto_allowed = auto_restore
                && state.agent_backend.should_auto_restore_hosting()
                && (!self_only
                    || official_uid.is_some()
                    || (already_acked && state.agent_backend.has_explicit_local_verification()));
            if !already_active && !auto_allowed && !already_acked {
                let effective_locale = locale
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        get_ui_preferences(state)
                            .language
                            .filter(|s| !s.trim().is_empty())
                    });
                #[cfg(feature = "cloud")]
                let observed_country = {
                    let cur = kuku_remote::mobile_antifraud::observed_client_country();
                    if !kuku_remote::mobile_antifraud::is_chinese_locale(effective_locale.as_deref())
                        && cur.is_none()
                        && official_uid.is_some()
                    {
                        let cloud_url = state
                            .account
                            .read()
                            .ok()
                            .and_then(|a| a.cloud_url.clone())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
                        let _ = tokio::time::timeout(
                            std::time::Duration::from_millis(2500),
                            kuku_remote::refresh_network_profile_from_cloud(&cloud_url),
                        )
                        .await;
                        kuku_remote::mobile_antifraud::observed_client_country()
                    } else {
                        cur
                    }
                };
                #[cfg(not(feature = "cloud"))]
                let observed_country = kuku_remote::mobile_antifraud::observed_client_country();
                let quiz_required =
                    kuku_remote::mobile_antifraud::requires_mobile_antifraud_quiz_enforced(
                        effective_locale.as_deref(),
                        observed_country.as_deref(),
                    );
                if quiz_required {
                    verify_and_consume_mobile_antifraud_challenge(
                        state,
                        antifraud_challenge_id.as_deref(),
                        antifraud_declaration.as_deref(),
                    )?;
                    if remember_antifraud_ack {
                        state
                            .agent_backend
                            .record_mobile_antifraud_ack(official_uid.as_deref());
                    }
                }
            }
        }
        #[cfg(not(feature = "role-agent"))]
        {
            let _ = (
                antifraud_challenge_id,
                antifraud_declaration,
                auto_restore,
                remember_antifraud_ack,
                locale,
            );
        }
    } else {
        let _ = (
            antifraud_challenge_id,
            antifraud_declaration,
            auto_restore,
            remember_antifraud_ack,
            locale,
        );
    }
    resume_agent_hosting_inner(state)
}

pub async fn set_local_device_name(
    device_name: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    let custom_clean = crate::sanitize_custom_device_name(device_name.as_deref());
    let resolved = crate::persist_local_device_name(&state.data_dir, custom_clean.as_deref());
    #[cfg(feature = "role-agent")]
    {
        state
            .agent_backend
            .set_host_name(resolved.clone(), custom_clean.is_some());
    }

    reconfigure_private_cloud_standby(state);
    sync_cloud_mesh_registration_inner(state);

    #[cfg(feature = "cloud")]
    {
        let cloud_commit = {
            let acc = state.account.read().map(|g| g.clone()).unwrap_or_default();
            match (acc.signed_in, acc.cloud_url, acc.access_token) {
                (true, Some(url), Some(tok)) if !tok.trim().is_empty() => {
                    let reg_snapshot = state.cloud.handle.lock().ok().and_then(|ch| {
                        ch.as_ref()
                            .map(|h| h.push_live_registration(&resolved, None, None))
                    });
                    let self_did = (!acc.device_id.trim().is_empty())
                        .then_some(acc.device_id)
                        .or_else(|| {
                            (!state.device_id.trim().is_empty()).then(|| state.device_id.clone())
                        })
                        .or_else(|| {
                            reg_snapshot
                                .as_ref()
                                .map(|r| r.device_id.clone())
                                .filter(|s| !s.trim().is_empty())
                        });
                    Some((url, tok, self_did, reg_snapshot))
                }
                _ => None,
            }
        };
        if let Some((url, tok, self_did, reg_opt)) = cloud_commit {
            let client = CloudClient::new(&url);
            if let Some(did) = self_did
                && let Ok(Ok(renamed)) = tokio::time::timeout(
                    std::time::Duration::from_millis(1800),
                    client.rename_mesh_device(&tok, &did, &resolved),
                )
                .await
            {
                use std::sync::atomic::Ordering;
                if renamed.updated_at_ms > 0 {
                    state
                        .cloud
                        .last_synced_self_name_ts_ms
                        .fetch_max(renamed.updated_at_ms, Ordering::SeqCst);
                }
                if let Ok(ch) = state.cloud.handle.lock()
                    && let Some(ref handle) = *ch
                {
                    handle.update_cached_node_display_name(
                        &renamed.device_id,
                        &renamed.display_name,
                        renamed.updated_at_ms,
                    );
                }
            } else if let Some(reg) = reg_opt {
                let _ = tokio::time::timeout(
                    std::time::Duration::from_millis(1800),
                    client.register_device(&tok, &reg),
                )
                .await;
            }
        }
    }
    #[cfg(not(feature = "cloud"))]
    let _ = resolved;

    #[cfg(not(mobile))]
    state.ui_port().refresh_tray_and_guard();
    Ok(get_agent_host_status_inner(state))
}

#[allow(clippy::too_many_arguments)]
pub async fn set_agent_host_preferences(
    remember_hosting_state: Option<bool>,
    launch_at_login: Option<bool>,
    close_to_tray: Option<bool>,
    silent_autostart: Option<bool>,
    lan_only_mode: Option<bool>,
    guard_banner_mode: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    set_agent_host_preferences_with_overlay_and_mobile_guard(
        remember_hosting_state,
        launch_at_login,
        close_to_tray,
        silent_autostart,
        lan_only_mode,
        guard_banner_mode,
        None,
        None,
        state,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn set_agent_host_preferences_with_overlay(
    remember_hosting_state: Option<bool>,
    launch_at_login: Option<bool>,
    close_to_tray: Option<bool>,
    silent_autostart: Option<bool>,
    lan_only_mode: Option<bool>,
    guard_banner_mode: Option<String>,
    lan_allow_overlay_mesh: Option<bool>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    set_agent_host_preferences_with_overlay_and_mobile_guard(
        remember_hosting_state,
        launch_at_login,
        close_to_tray,
        silent_autostart,
        lan_only_mode,
        guard_banner_mode,
        lan_allow_overlay_mesh,
        None,
        state,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn set_agent_host_preferences_with_overlay_and_mobile_guard(
    remember_hosting_state: Option<bool>,
    launch_at_login: Option<bool>,
    close_to_tray: Option<bool>,
    silent_autostart: Option<bool>,
    lan_only_mode: Option<bool>,
    guard_banner_mode: Option<String>,
    lan_allow_overlay_mesh: Option<bool>,
    mobile_guard_overlay_mode: Option<String>,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    Box::pin(async move {
        if let Some(autostart) = launch_at_login {
            let _ = crate::autostart::set_autostart_enabled(autostart)?;
        }
        #[cfg(feature = "role-agent")]
        {
            state.agent_backend.set_host_preferences(
                remember_hosting_state,
                close_to_tray,
                silent_autostart,
            );
            if let Some(ref mode) = mobile_guard_overlay_mode {
                state.agent_backend.set_mobile_guard_overlay_mode(mode);
            }
            if lan_only_mode.is_some()
                || guard_banner_mode.is_some()
                || lan_allow_overlay_mesh.is_some()
            {
                let (prev_lan, next_lan, prev_overlay, next_overlay) = state
                    .agent_backend
                    .set_lan_only_and_guard_banner_options_with_overlay(
                        lan_only_mode,
                        guard_banner_mode.as_deref(),
                        lan_allow_overlay_mesh,
                    );
                apply_lan_only_transition_with_overlay(
                    state,
                    prev_lan,
                    next_lan,
                    prev_overlay,
                    next_overlay,
                );
            }
            state.ui_port().refresh_tray_and_guard();
            Ok(get_agent_host_status_inner(state))
        }
        #[cfg(not(feature = "role-agent"))]
        {
            let _ = (
                remember_hosting_state,
                close_to_tray,
                silent_autostart,
                lan_only_mode,
                guard_banner_mode,
                lan_allow_overlay_mesh,
                mobile_guard_overlay_mode,
            );
            Ok(get_agent_host_status_inner(state))
        }
    })
    .await
}

pub async fn get_desktop_permissions() -> Result<crate::desktop_host::DesktopPermissionStatus, String> {
    tokio::task::spawn_blocking(crate::desktop_host::permission_status)
        .await
        .map_err(|e| e.to_string())
}

pub async fn get_macos_prelogin_status() -> Result<crate::autostart::MacosPreloginStatus, String> {
    tokio::task::spawn_blocking(crate::autostart::get_macos_prelogin_status)
        .await
        .map_err(|e| e.to_string())
}

pub async fn get_keep_awake_status(
    state: &RemoteAppState,
) -> Result<crate::keep_awake::KeepAwakeStatus, String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || crate::keep_awake::get_status(&data_dir))
        .await
        .map_err(|e| e.to_string())
}

pub async fn set_keep_awake_preferences(
    state: &RemoteAppState,
    enabled: Option<bool>,
    prevent_lid_sleep: Option<bool>,
    only_on_ac_power: Option<bool>,
) -> Result<crate::keep_awake::KeepAwakeStatus, String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || {
        crate::keep_awake::set_preferences(
            &data_dir,
            enabled,
            prevent_lid_sleep,
            only_on_ac_power,
        )
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn install_macos_prelogin_service(
    state: &RemoteAppState,
) -> Result<crate::autostart::MacosPreloginStatus, String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || crate::autostart::install_macos_prelogin_service(&data_dir))
        .await
        .map_err(|e| e.to_string())?
}

pub async fn uninstall_macos_prelogin_service() -> Result<crate::autostart::MacosPreloginStatus, String> {
    tokio::task::spawn_blocking(crate::autostart::uninstall_macos_prelogin_service)
        .await
        .map_err(|e| e.to_string())?
}

pub async fn trigger_macos_filevault_authrestart() -> Result<(), String> {
    tokio::task::spawn_blocking(crate::autostart::trigger_macos_filevault_authrestart)
        .await
        .map_err(|e| e.to_string())?
}

pub async fn get_windows_prelogin_status() -> Result<crate::win_service::WindowsPreloginStatus, String> {
    tokio::task::spawn_blocking(crate::win_service::get_windows_prelogin_status)
        .await
        .map_err(|e| e.to_string())
}

pub async fn install_windows_prelogin_service(
    state: &RemoteAppState,
) -> Result<crate::win_service::WindowsPreloginStatus, String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || crate::win_service::install_windows_prelogin_service(&data_dir))
        .await
        .map_err(|e| e.to_string())?
}

pub async fn uninstall_windows_prelogin_service() -> Result<crate::win_service::WindowsPreloginStatus, String> {
    tokio::task::spawn_blocking(crate::win_service::uninstall_windows_prelogin_service)
        .await
        .map_err(|e| e.to_string())?
}

pub async fn get_linux_prelogin_status() -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    tokio::task::spawn_blocking(crate::linux_service::get_linux_prelogin_status)
        .await
        .map_err(|e| e.to_string())
}

pub async fn install_linux_prelogin_service(
    state: &RemoteAppState,
) -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    #[cfg(target_os = "linux")]
    let should_auto_prefer_drm = {
        let perm = crate::desktop_host::permission_status();
        let native_missing = !perm.screen_capture_granted || !perm.input_control_granted;
        let wayland_no_token = perm.session_type.as_deref() == Some("wayland")
            && perm.wayland_restore_token_saved != Some(true);
        native_missing || wayland_no_token
    };
    let data_dir = state.data_dir.clone();
    #[cfg_attr(not(target_os = "linux"), allow(unused_mut))]
    let mut status = tokio::task::spawn_blocking(move || {
        crate::linux_service::install_linux_prelogin_service(&data_dir)
    })
    .await
    .map_err(|e| e.to_string())??;
    #[cfg(target_os = "linux")]
    if should_auto_prefer_drm && (status.service_running || status.helper_connected) {
        #[cfg(feature = "role-agent")]
        {
            state.agent_backend.set_linux_prefer_drm_capture(true);
        }
        #[cfg(not(feature = "role-agent"))]
        {
            crate::desktop_host::set_linux_prefer_drm_capture(true);
        }
        crate::desktop_host::platform::invalidate_linux_capture_caches();
        status.prefer_drm_capture = true;
    }
    Ok(status)
}

pub async fn uninstall_linux_prelogin_service() -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    tokio::task::spawn_blocking(crate::linux_service::uninstall_linux_prelogin_service)
        .await
        .map_err(|e| e.to_string())?
}

pub async fn set_linux_prefer_drm_capture(
    enabled: bool,
    state: &RemoteAppState,
) -> Result<crate::linux_service::LinuxPreloginStatus, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_linux_prefer_drm_capture(enabled);
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        crate::desktop_host::set_linux_prefer_drm_capture(enabled);
    }
    #[cfg(target_os = "linux")]
    if enabled {
        crate::desktop_host::platform::invalidate_linux_capture_caches();
        if crate::linux::helper_ipc::is_helper_connected_or_available() {
            crate::linux::pipewire_capture::shutdown_portal_session();
        }
    }
    tokio::task::spawn_blocking(crate::linux_service::get_linux_prelogin_status)
        .await
        .map_err(|e| e.to_string())
}

pub async fn set_linux_close_portal_on_idle(
    state: &RemoteAppState,
    enabled: bool,
) -> Result<AgentHostStatusView, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_linux_close_portal_on_idle(enabled);
        #[cfg(target_os = "linux")]
        if enabled && state.agent_backend.active_controller_count() == 0 {
            crate::linux::pipewire_capture::shutdown_portal_session();
        }
        Ok(state.agent_backend.status_view())
    }
    #[cfg(not(feature = "role-agent"))]
    {
        crate::desktop_host::set_linux_close_portal_on_idle(enabled);
        #[cfg(target_os = "linux")]
        if enabled {
            crate::linux::pipewire_capture::shutdown_portal_session();
        }
        Ok(get_agent_host_status_inner(state))
    }
}

pub async fn reset_linux_wayland_portal_token(
    state: &RemoteAppState,
) -> Result<crate::desktop_host::DesktopPermissionStatus, String> {
    let data_dir = state.data_dir.clone();
    tokio::task::spawn_blocking(move || {
        #[cfg(target_os = "linux")]
        {
            crate::desktop_host::shutdown_linux_portal_session();
            let _ = crate::linux::portal_token_store::clear_all_restore_tokens(&data_dir);
            crate::linux::portal_dbus::invalidate_portal_probe_cache();
            crate::desktop_host::platform::invalidate_monitor_cache();
        }
        #[cfg(not(target_os = "linux"))]
        let _ = data_dir;
        crate::desktop_host::permission_status()
    })
    .await
    .map_err(|e| e.to_string())
}

pub async fn get_virtual_display_host_status() -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    tokio::task::spawn_blocking(crate::desktop_host::virtual_display_host_status)
        .await
        .map_err(|e| e.to_string())
}

pub async fn set_headless_virtual_display_pref(
    enabled: bool,
    state: &RemoteAppState,
) -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_headless_virtual_display(enabled);
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = state;
        crate::desktop_host::set_headless_virtual_display_enabled(enabled);
    }
    tokio::task::spawn_blocking(crate::desktop_host::virtual_display_host_status)
        .await
        .map_err(|e| e.to_string())
}

pub async fn prepare_local_virtual_display_driver(
    activate_now: Option<bool>,
) -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    let activate = activate_now.unwrap_or(false);
    tokio::task::spawn_blocking(move || crate::desktop_host::prepare_virtual_display_driver(activate))
        .await
        .map_err(|e| e.to_string())?
}

pub async fn set_local_virtual_display_active(
    active: bool,
) -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    set_local_virtual_display_active_with_preset(active, None, None, None).await
}

pub async fn set_local_virtual_display_active_with_preset(
    active: bool,
    width: Option<u32>,
    height: Option<u32>,
    hi_dpi: Option<bool>,
) -> Result<crate::desktop_host::VirtualDisplayHostStatus, String> {
    tokio::task::spawn_blocking(move || {
        if active {
            crate::desktop_host::prepare_virtual_display_driver_with_preset(
                true, width, height, hi_dpi,
            )
        } else {
            let _ = crate::desktop_host::remove_virtual_display("all");
            Ok(crate::desktop_host::virtual_display_host_status())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

pub async fn request_desktop_permission(
    kind: String,
    state: &RemoteAppState,
) -> Result<crate::desktop_host::DesktopPermissionStatus, String> {
    let k = kind.clone();
    let ok = tokio::task::spawn_blocking(move || crate::desktop_host::request_permission(&k))
        .await
        .unwrap_or(false);
    if kind == "admin" && ok {
        #[cfg(target_os = "windows")]
        {
            crate::desktop_host::release_single_instance_mutex();
            #[cfg(feature = "role-agent")]
            state.agent_backend.stop_lan_listener();
            let ui = state.ui_port();
            crate::spawn_bg(async move {
                tokio::time::sleep(std::time::Duration::from_millis(80)).await;
                ui.mark_quitting();
                ui.close_or_destroy_all_windows();
                ui.request_exit(0);
            });
        }
        #[cfg(not(target_os = "windows"))]
        let _ = state;
    } else {
        let _ = state;
    }
    tokio::task::spawn_blocking(crate::desktop_host::permission_status)
        .await
        .map_err(|e| e.to_string())
}

static LITE_EDITION: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Marks the running process as `KuKu Remote Lite` (`cpui`) so update slots,
/// split-OTA checks, and in-place installer logic follow Lite rules at runtime.
pub fn mark_lite_edition() {
    LITE_EDITION.store(true, std::sync::atomic::Ordering::Release);
}

/// Returns `true` when the current process runs as `KuKu Remote Lite`.
pub fn is_lite_edition() -> bool {
    LITE_EDITION.load(std::sync::atomic::Ordering::Acquire)
}

pub const fn macos_update_platform_slot_for_arch(arch: &str) -> &'static str {
    if arch.len() == 6 {
        let b = arch.as_bytes();
        if b[0] == b'x'
            && b[1] == b'8'
            && b[2] == b'6'
            && b[3] == b'_'
            && b[4] == b'6'
            && b[5] == b'4'
        {
            return "darwin-x64";
        }
    }
    "darwin-arm64"
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinuxInstallKind {
    AppImage,
    DebPackage,
    StandaloneBinary,
}

pub fn detect_linux_install_kind_with(
    appimage_env: Option<&str>,
    canonical_exe: Option<&std::path::Path>,
    dpkg_owns_exe: impl FnOnce(&std::path::Path) -> bool,
) -> LinuxInstallKind {
    if appimage_env.is_some_and(|v| !v.trim().is_empty()) {
        return LinuxInstallKind::AppImage;
    }
    if let Some(exe) = canonical_exe
        && (exe.starts_with("/usr/") || dpkg_owns_exe(exe))
    {
        return LinuxInstallKind::DebPackage;
    }
    LinuxInstallKind::StandaloneBinary
}

pub fn detect_linux_install_kind() -> LinuxInstallKind {
    #[cfg(target_os = "linux")]
    {
        let appimage_env = std::env::var("APPIMAGE").ok();
        let canonical_exe = std::env::current_exe()
            .ok()
            .map(|p| std::fs::canonicalize(&p).unwrap_or(p));
        detect_linux_install_kind_with(
            appimage_env.as_deref(),
            canonical_exe.as_deref(),
            |exe| {
                std::process::Command::new("dpkg")
                    .arg("-S")
                    .arg(exe)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            },
        )
    }
    #[cfg(not(target_os = "linux"))]
    {
        LinuxInstallKind::StandaloneBinary
    }
}

pub fn is_linux_core_patch_eligible(kind: LinuxInstallKind) -> bool {
    !matches!(kind, LinuxInstallKind::DebPackage)
}

pub fn linux_update_platform_slot_for_arch_and_kind(
    arch: &str,
    kind: LinuxInstallKind,
) -> &'static str {
    match (arch, kind) {
        ("aarch64", LinuxInstallKind::DebPackage) => "linux-arm64-deb",
        (_, LinuxInstallKind::DebPackage) => "linux-deb",
        ("aarch64", _) => "linux-arm64",
        _ => "linux-x64",
    }
}

pub fn linux_update_platform_slot_for_arch(arch: &str) -> &'static str {
    linux_update_platform_slot_for_arch_and_kind(arch, LinuxInstallKind::StandaloneBinary)
}

pub fn lite_platform_slot_for_base(base_slot: &str) -> &'static str {
    match base_slot {
        "win-x64" => "win-x64-lite",
        "darwin-arm64" => "darwin-arm64-lite",
        "darwin-x64" => "darwin-x64-lite",
        "linux-x64" => "linux-x64-lite",
        "linux-arm64" => "linux-arm64-lite",
        "ios" => "ios",
        "android-controller" => "android-controller",
        "android-agent" => "android-agent",
        "android-full" => "android-full",
        _ => "darwin-arm64-lite",
    }
}

pub fn update_platform_slot_for(os: &str, arch: &str, is_lite: bool) -> &'static str {
    update_platform_slot_for_linux_kind(os, arch, is_lite, LinuxInstallKind::StandaloneBinary)
}

pub fn update_platform_slot_for_linux_kind(
    os: &str,
    arch: &str,
    is_lite: bool,
    linux_kind: LinuxInstallKind,
) -> &'static str {
    if is_lite {
        let base = match os {
            "windows" => "win-x64",
            "linux" => linux_update_platform_slot_for_arch(arch),
            _ => macos_update_platform_slot_for_arch(arch),
        };
        return lite_platform_slot_for_base(base);
    }
    match os {
        "windows" => "win-x64",
        "linux" => linux_update_platform_slot_for_arch_and_kind(arch, linux_kind),
        _ => macos_update_platform_slot_for_arch(arch),
    }
}

pub fn current_update_platform_slot() -> &'static str {
    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    {
        let linux_kind = if cfg!(target_os = "linux") {
            detect_linux_install_kind()
        } else {
            LinuxInstallKind::StandaloneBinary
        };
        update_platform_slot_for_linux_kind(
            std::env::consts::OS,
            std::env::consts::ARCH,
            is_lite_edition(),
            linux_kind,
        )
    }
    #[cfg(target_os = "ios")]
    {
        "ios"
    }
    #[cfg(target_os = "android")]
    {
        match crate::active_apk_flavor() {
            kuku_proto::AndroidApkFlavor::Controller => "android-controller",
            kuku_proto::AndroidApkFlavor::Agent => "android-agent",
            kuku_proto::AndroidApkFlavor::Full => "android-full",
        }
    }
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "ios",
        target_os = "android"
    )))]
    {
        if is_lite_edition() {
            "darwin-arm64-lite"
        } else {
            "darwin-arm64"
        }
    }
}

pub fn active_cloud_base_url(state: &RemoteAppState) -> String {
    state
        .account
        .read()
        .ok()
        .and_then(|a| a.cloud_url.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned())
}

pub fn get_hot_ui_boot_descriptor(
    state: &RemoteAppState,
) -> crate::ota_updater::HotUiBootDescriptor {
    crate::ota_updater::get_hot_ui_boot_descriptor_inner(&state.data_dir)
}

pub fn confirm_hot_ui_healthy(version: String, state: &RemoteAppState) {
    crate::ota_updater::confirm_hot_ui_healthy_inner(&state.data_dir, &version);
}

pub fn report_hot_ui_boot_failure(
    version: String,
    reason: String,
    state: &RemoteAppState,
) {
    crate::ota_updater::report_hot_ui_boot_failure_inner(&state.data_dir, &version, &reason);
}

pub fn confirm_app_boot_healthy(state: &RemoteAppState) {
    crate::ota_rollback::confirm_app_boot_healthy(&state.data_dir);
}

pub fn get_ota_rollback_status(
    state: &RemoteAppState,
) -> crate::ota_rollback::OtaRollbackStatusView {
    crate::ota_rollback::get_ota_rollback_status(&state.data_dir)
}

pub fn dismiss_auto_rollback_notice(state: &RemoteAppState) {
    crate::ota_rollback::dismiss_auto_rollback_notice(&state.data_dir);
}

#[cfg(all(
    feature = "cloud",
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
struct RollbackFeedbackBuildArgs<'a> {
    from_version: &'a str,
    to_version: &'a str,
    track: &'a str,
    trigger: &'a str,
    reasons: &'a [String],
    user_note: &'a str,
    include_diag_log: bool,
    anonymous: bool,
    diag_log_excerpt: Option<String>,
    crash_summary: Option<String>,
}

#[cfg(all(
    feature = "cloud",
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn build_rollback_feedback_request(
    args: RollbackFeedbackBuildArgs<'_>,
) -> kuku_proto::CloudFeedbackSubmitRequest {
    let RollbackFeedbackBuildArgs {
        from_version,
        to_version,
        track,
        trigger,
        reasons,
        user_note,
        include_diag_log,
        anonymous,
        diag_log_excerpt,
        crash_summary,
    } = args;
    let reason_label = |code: &str| -> &'static str {
        match code.trim() {
            "crash" => "启动/运行闪退",
            "display_glitch" => "画面黑屏/花屏/卡顿",
            "connection" => "无法连接/频繁断连",
            "input_ime" => "键鼠/输入法异常",
            "ui_broken" => "界面错乱/功能失效",
            "other" => "其他问题",
            _ => "版本异常",
        }
    };
    let readable_reasons: Vec<&str> = reasons.iter().map(|r| reason_label(r)).collect();
    let summary_part = if readable_reasons.is_empty() {
        if trigger == "manual" {
            "用户主动回退".to_owned()
        } else {
            "启动异常自动回退".to_owned()
        }
    } else {
        readable_reasons.join("、")
    };

    let category = if reasons.len() == 1 && reasons[0] == "connection" {
        "connection".to_owned()
    } else if reasons.len() == 1 && reasons[0] == "display_glitch" {
        "performance".to_owned()
    } else {
        "bug".to_owned()
    };

    let title = format!("[OTA回退 v{to_version} → v{from_version}] {summary_part}");
    let mut desc_lines = vec![
        format!("触发方式: {trigger} (轨道: {track})"),
        format!("问题版本: v{to_version} → 回退至: v{from_version}"),
    ];
    if !readable_reasons.is_empty() {
        desc_lines.push(format!("回退原因: {}", readable_reasons.join("、")));
    }
    if let Some(ref crash) = crash_summary
        && !crash.trim().is_empty()
    {
        desc_lines.push(format!("异常摘要: {}", crash.trim()));
    }
    if !user_note.trim().is_empty() {
        desc_lines.push(format!("用户补充说明:\n{}", user_note.trim()));
    } else {
        desc_lines.push("用户补充说明: （未填写）".to_owned());
    }

    let mut consented_fields = vec!["app_version".to_owned()];
    let system_info = if include_diag_log {
        consented_fields.push("system_info".to_owned());
        let env = kuku_proto::collect_local_environment_preview();
        Some(kuku_proto::FeedbackSystemDiagnostics {
            os_platform: env.os_platform,
            os_version: env.os_version,
            cpu_arch: env.cpu_arch,
            memory_gb: env.memory_gb,
            screen_info: None,
            extra_summary: Some(format!(
                "rollback_from={from_version} rollback_to={to_version} track={track} trigger={trigger} reasons={}",
                reasons.join(",")
            )),
        })
    } else {
        None
    };

    let diag_log = if include_diag_log {
        if let Some(txt) = diag_log_excerpt.filter(|s| !s.trim().is_empty()) {
            consented_fields.push("diagnostic_log".to_owned());
            Some(txt)
        } else {
            None
        }
    } else {
        None
    };

    if !anonymous {
        consented_fields.push("account_identity".to_owned());
    }

    kuku_proto::CloudFeedbackSubmitRequest {
        product: "kuku-remote".to_owned(),
        category,
        title,
        description: desc_lines.join("\n"),
        app_version: Some(to_version.to_owned()),
        system_info,
        contact_email: None,
        email_notify: Some(false),
        screenshots: Vec::new(),
        diagnostic_log: diag_log,
        consented_fields,
        bind_account: Some(!anonymous),
    }
}

pub async fn rollback_last_hot_update(
    feedback: Option<crate::ota_rollback::RollbackFeedbackInput>,
    state: &RemoteAppState,
) -> Result<String, String> {
    Box::pin(rollback_last_hot_update_inner(feedback, state)).await
}

async fn rollback_last_hot_update_inner(
    feedback: Option<crate::ota_rollback::RollbackFeedbackInput>,
    state: &RemoteAppState,
) -> Result<String, String> {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (feedback, state);
        Err("当前商店/iOS 版本不支持热更新回退".into())
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !crate::ota_updater::split_ota_enabled() {
            return Err("当前版本或运行模式不支持热更新回退".into());
        }
        let status = crate::ota_rollback::get_ota_rollback_status(&state.data_dir);
        if !status.can_rollback {
            return Err("当前没有可回退的上一级热更新版本".into());
        }
        let track = status.track.unwrap_or_default();
        let from_ver = status.from_version.unwrap_or_default();
        let to_ver = status.to_version.unwrap_or_default();
        if from_ver.is_empty() || to_ver.is_empty() {
            return Err("回退版本元数据不完整".into());
        }

        if let Some(ref fb) = feedback
            && fb.submit_feedback
        {
            crate::ota_rollback::save_pending_rollback_feedback(
                &state.data_dir,
                &from_ver,
                &to_ver,
                &track,
                "manual",
                fb,
                None,
            )?;
        }

        if track == "ui_hot" {
            let restored = crate::ota_updater::rollback_hot_ui_to_previous_or_factory(
                &state.data_dir,
                &to_ver,
            )?;
            let _ = crate::ota_rollback::consume_ui_rollback_tx(&state.data_dir, "manual_rollback");
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "ota.manual_rollback",
                &format!("rolled back UI OTA v{to_ver} -> v{restored}"),
            );
            return Ok(format!("ui_rolled_back:{restored}"));
        }

        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if track == "core_silent" {
            let Some(tx) = crate::ota_rollback::read_active_core_tx(&state.data_dir) else {
                return Err("未找到有效核心热更事务".into());
            };
            let data_dir = state.data_dir.clone();
            let ui = state.ui_port();
            let tx_clone = tx.clone();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                crate::ota_rollback::restore_core_backup_for_tx(&data_dir, &tx_clone)?;
                let _ = crate::ota_rollback::consume_core_rollback_tx(&data_dir, "manual_rollback");
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "ota.manual_rollback",
                    &format!("rolled back Core OTA v{} -> v{}", tx_clone.to_version, tx_clone.from_version),
                );
                let _ = crate::ota_updater::prepare_core_patch_handoff_before_spawn(
                    ui.as_ref(),
                    &tx_clone.from_version,
                    1200,
                );
                crate::thread_guard::execute_global_ordered_shutdown(400);
                ui.mark_quitting();
                kuku_proto::mark_clean_process_exit(&data_dir);
                crate::desktop_host::restore_all_display_resolutions();
                crate::desktop_host::release_single_instance_mutex();
                ui.close_or_destroy_all_windows();
                crate::ota_rollback::relaunch_restored_core_binary(&tx_clone, true);
                ui.request_exit(0);
                Ok(())
            })
            .await
            .map_err(|e| format!("核心回退任务异常: {e}"))??;
            return Ok(format!("core_rolling_back:{}", tx.from_version));
        }

        Err("未知的热更新回退轨道".into())
    }
}

pub async fn flush_pending_rollback_feedback(
    state: &RemoteAppState,
) -> Result<Option<kuku_proto::CloudFeedbackSubmitResponse>, String> {
    Box::pin(flush_pending_rollback_feedback_inner(state)).await
}

async fn flush_pending_rollback_feedback_inner(
    state: &RemoteAppState,
) -> Result<Option<kuku_proto::CloudFeedbackSubmitResponse>, String> {
    #[cfg(any(
        not(feature = "cloud"),
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = state;
        Ok(None)
    }

    #[cfg(all(
        feature = "cloud",
        not(any(
            target_os = "ios",
            all(target_os = "android", not(feature = "role-agent"))
        ))
    ))]
    {
        let Some(draft) = crate::ota_rollback::load_pending_rollback_feedback(&state.data_dir)
        else {
            return Ok(None);
        };
        let payload = build_rollback_feedback_request(RollbackFeedbackBuildArgs {
            from_version: &draft.from_version,
            to_version: &draft.to_version,
            track: &draft.track,
            trigger: &draft.trigger,
            reasons: &draft.reasons,
            user_note: &draft.user_note,
            include_diag_log: draft.include_diag_log,
            anonymous: draft.anonymous,
            diag_log_excerpt: draft.diag_log_excerpt.clone(),
            crash_summary: draft.crash_summary.clone(),
        });
        let base_url = official_update_cloud_base_url(state);
        let tok_opt = state
            .account
            .read()
            .ok()
            .and_then(|a| a.access_token.clone());
        let effective_tok = if draft.anonymous {
            None
        } else {
            tok_opt.as_deref()
        };
        match CloudClient::new(&base_url)
            .submit_feedback(effective_tok, &payload)
            .await
        {
            Ok(resp) => {
                crate::ota_rollback::increment_or_clear_pending_rollback_feedback(
                    &state.data_dir,
                    true,
                );
                Ok(Some(resp))
            }
            Err(err) => {
                crate::ota_rollback::increment_or_clear_pending_rollback_feedback(
                    &state.data_dir,
                    false,
                );
                Err(err)
            }
        }
    }
}

pub async fn submit_auto_rollback_feedback(
    input: crate::ota_rollback::RollbackFeedbackInput,
    state: &RemoteAppState,
) -> Result<kuku_proto::CloudFeedbackSubmitResponse, String> {
    Box::pin(submit_auto_rollback_feedback_inner(input, state)).await
}

async fn submit_auto_rollback_feedback_inner(
    input: crate::ota_rollback::RollbackFeedbackInput,
    state: &RemoteAppState,
) -> Result<kuku_proto::CloudFeedbackSubmitResponse, String> {
    #[cfg(any(
        not(feature = "cloud"),
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (input, state);
        Err(if cfg!(not(feature = "cloud")) {
            crate::cloud_account::CLOUD_DISABLED_ERR.into()
        } else {
            "当前版本不支持回退反馈".into()
        })
    }

    #[cfg(all(
        feature = "cloud",
        not(any(
            target_os = "ios",
            all(target_os = "android", not(feature = "role-agent"))
        ))
    ))]
    {
        let Some(notice) = crate::ota_rollback::load_auto_rollback_notice(&state.data_dir) else {
            return Err("未找到自动回退记录".into());
        };
        let payload = build_rollback_feedback_request(RollbackFeedbackBuildArgs {
            from_version: &notice.from_version,
            to_version: &notice.to_version,
            track: &notice.track,
            trigger: &notice.trigger,
            reasons: &input.reasons,
            user_note: &input.user_note,
            include_diag_log: input.include_diag_log,
            anonymous: input.anonymous,
            diag_log_excerpt: if input.include_diag_log {
                notice.diag_log_excerpt.clone()
            } else {
                None
            },
            crash_summary: Some(notice.crash_summary.clone()),
        });
        let base_url = official_update_cloud_base_url(state);
        let tok_opt = state
            .account
            .read()
            .ok()
            .and_then(|a| a.access_token.clone());
        let effective_tok = if input.anonymous {
            None
        } else {
            tok_opt.as_deref()
        };
        let resp = CloudClient::new(&base_url)
            .submit_feedback(effective_tok, &payload)
            .await?;
        crate::ota_rollback::dismiss_auto_rollback_notice(&state.data_dir);
        Ok(resp)
    }
}

pub fn official_update_cloud_base_url(state: &RemoteAppState) -> String {
    let raw = active_cloud_base_url(state);
    let clean = raw.trim().trim_end_matches('/').to_ascii_lowercase();
    if matches!(
        clean.as_str(),
        "https://api.kukuvm.com"
            | "https://cloud.kukuvm.com"
            | "https://control-remote.kukuvm.com"
    ) {
        return raw;
    }
    if cfg!(any(test, debug_assertions))
        && (clean.starts_with("http://127.0.0.1") || clean.starts_with("http://localhost"))
    {
        return raw;
    }
    DEFAULT_OFFICIAL_CLOUD_URL.to_owned()
}

#[cfg(feature = "cloud")]
pub async fn check_app_update(
    state: &RemoteAppState,
) -> Result<kuku_remote::AppUpdateCheckView, String> {
    Box::pin(check_app_update_inner(state)).await
}

pub fn is_pure_self_hosted_or_community_mode(state: &RemoteAppState) -> bool {
    if !crate::cloud_account::CLOUD_ENABLED || crate::ota_updater::is_community_build() {
        return true;
    }
    let signed_in = state.account.read().map(|a| a.signed_in).unwrap_or(false);
    !signed_in
        && !state
            .self_hosted_relays
            .read()
            .map(|g| g.is_empty())
            .unwrap_or(true)
}

#[cfg(feature = "cloud")]
pub(crate) async fn downgrade_ui_hot_view_fallback(
    data_dir: &Path,
    base: &str,
    slot: &str,
    native_ver: &str,
    update_channel: &str,
    view: &mut kuku_remote::AppUpdateCheckView,
    force_downgrade: bool,
) {
    if view.update_mode != "ui_hot" {
        return;
    }
    let blacklisted = crate::ota_updater::is_hot_ui_version_blacklisted(
        data_dir,
        &view.latest_version,
    ) || view
        .ota_ui_bundle
        .as_ref()
        .is_some_and(|b| crate::ota_updater::is_hot_ui_version_blacklisted(data_dir, &b.version));
    if !force_downgrade && !blacklisted {
        return;
    }
    view.ota_ui_bundle = None;

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    if let Some(ref patch) = view.ota_core_patch {
        let core_patch_allowed = !cfg!(target_os = "linux")
            || is_linux_core_patch_eligible(detect_linux_install_kind());
        if core_patch_allowed {
            view.update_mode = "core_silent".to_owned();
            if patch.file_size_bytes > 0 {
                view.file_size_bytes = patch.file_size_bytes;
            }
            return;
        }
    }

    if !view.download_url.trim().is_empty()
        && crate::ota_updater::is_native_full_installer_artifact(&view.file_name, &view.download_url)
    {
        view.update_mode = "full_installer".to_owned();
        return;
    }

    if let Ok(full_fallback) = CloudClient::new(base)
        .check_latest_release_with_channel("kuku-remote", slot, native_ver, update_channel)
        .await
        && full_fallback.has_update
        && !full_fallback.download_url.trim().is_empty()
    {
        let mut next = full_fallback;
        if next.update_mode.trim().is_empty() || next.update_mode == "ui_hot" {
            next.update_mode = "full_installer".to_owned();
        }
        next.ota_ui_bundle = None;
        *view = next;
        return;
    }

    view.update_mode = "none".to_owned();
    view.has_update = false;
}

#[cfg(feature = "cloud")]
async fn check_app_update_inner(
    state: &RemoteAppState,
) -> Result<kuku_remote::AppUpdateCheckView, String> {
    let slot = current_update_platform_slot();
    let native_ver = kuku_proto::native_build_version();
    let effective_ver = kuku_proto::app_display_version();
    if crate::ota_updater::is_community_build() {
        return Ok(kuku_remote::AppUpdateCheckView {
            current_version: effective_ver.clone(),
            latest_version: effective_ver,
            has_update: false,
            product: "kuku-remote".to_owned(),
            platform_slot: slot.to_owned(),
            file_name: String::new(),
            file_size_bytes: 0,
            sha256: String::new(),
            download_url: "https://github.com/kukuvm/kuku-remote/releases/latest".to_owned(),
            download_mirrors: Vec::new(),
            published_at: String::new(),
            update_mode: "none".to_owned(),
            is_major_baseline_update: false,
            native_version: native_ver,
            active_ui_version: None,
            authority_pubkey_hex: String::new(),
            ota_ui_bundle: None,
            ota_core_patch: None,
            target_changelog: None,
        });
    }
    let base = official_update_cloud_base_url(state);
    let allow_split = crate::ota_updater::split_ota_enabled();
    let update_channel = if allow_split {
        state
            .ui_preferences
            .read()
            .map(|p| crate::sanitize_update_channel(&p.update_channel))
            .unwrap_or_else(|_| "stable".to_owned())
    } else {
        "stable".to_owned()
    };
    let mut view = CloudClient::new(&base)
        .check_smart_app_update_with_channel(
            "kuku-remote",
            slot,
            &native_ver,
            &effective_ver,
            kuku_proto::KUKU_REMOTE_IPC_ABI,
            allow_split,
            &update_channel,
        )
        .await?;
    downgrade_ui_hot_view_fallback(
        &state.data_dir,
        &base,
        slot,
        &native_ver,
        &update_channel,
        &mut view,
        false,
    )
    .await;
    if let Ok(mut guard) = state.cloud.cached_update_check.write() {
        *guard = Some((base, effective_ver, view.clone(), std::time::Instant::now()));
    }
    Ok(view)
}

#[cfg(any(feature = "cloud", test))]
fn resolve_force_official_update_flags(
    latest_version: &str,
    native_version: &str,
    is_community: bool,
) -> (bool, &'static str) {
    if !is_community && !kuku_proto::is_newer_semver(latest_version, native_version) {
        (false, "none")
    } else {
        (true, "full_installer")
    }
}

#[cfg(feature = "cloud")]
pub async fn force_official_update_check(
    state: &RemoteAppState,
) -> Result<kuku_remote::AppUpdateCheckView, String> {
    let slot = current_update_platform_slot();
    let native_ver = kuku_proto::native_build_version();
    let effective_ver = kuku_proto::app_display_version();
    let base = official_update_cloud_base_url(state);
    let mut view = CloudClient::new(&base)
        .check_latest_release("kuku-remote", slot, "0.0.0.000")
        .await?;
    view.current_version = effective_ver.clone();
    let (has_update, update_mode) = resolve_force_official_update_flags(
        &view.latest_version,
        &native_ver,
        crate::ota_updater::is_community_build(),
    );
    view.has_update = has_update;
    view.update_mode = update_mode.to_owned();
    view.ota_ui_bundle = None;
    view.ota_core_patch = None;
    if let Ok(mut guard) = state.cloud.cached_update_check.write() {
        *guard = Some((base, effective_ver, view.clone(), std::time::Instant::now()));
    }
    Ok(view)
}

pub fn open_platform_external_url(ui: &dyn crate::ui_port::UiPort, clean: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let _ = ui;
        let _ = std::process::Command::new("/usr/bin/open")
            .arg(clean)
            .spawn()
            .map_err(|e| format!("无法打开浏览器: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "windows")]
    {
        let _ = ui;
        let _ = std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", clean])
            .spawn()
            .map_err(|e| format!("无法打开浏览器: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "linux")]
    {
        let _ = ui;
        let _ = std::process::Command::new("xdg-open")
            .arg(clean)
            .spawn()
            .map_err(|e| format!("无法打开浏览器: {e}"))?;
        Ok(())
    }
    #[cfg(target_os = "android")]
    {
        ui.android_open_external_url(clean)
    }
    #[cfg(target_os = "ios")]
    {
        let _ = ui;
        unsafe extern "C" {
            fn kuku_ios_open_external_url(url_utf8: *const std::ffi::c_char) -> i32;
        }
        let cstr = std::ffi::CString::new(clean).map_err(|e| e.to_string())?;
        if unsafe { kuku_ios_open_external_url(cstr.as_ptr()) } != 0 {
            Ok(())
        } else {
            Err("无法拉起 iOS Safari 浏览器".into())
        }
    }
}

pub fn open_external_url(ui: &dyn crate::ui_port::UiPort, url: String) -> Result<(), String> {
    let clean = url.trim();
    if !clean.starts_with("https://") && !clean.starts_with("http://") {
        return Err("仅支持打开 http/https 链接".into());
    }
    open_platform_external_url(ui, clean)
}

#[cfg(feature = "cloud")]
struct ActiveOtaRunWaiter {
    run_id: u64,
    rx: tokio::sync::watch::Receiver<Option<Result<String, String>>>,
}

#[cfg(feature = "cloud")]
static INFLIGHT_OTA_WAITER: std::sync::Mutex<Option<ActiveOtaRunWaiter>> =
    std::sync::Mutex::new(None);

#[cfg(feature = "cloud")]
fn inflight_ota_waiter_slot() -> &'static std::sync::Mutex<Option<ActiveOtaRunWaiter>> {
    &INFLIGHT_OTA_WAITER
}

#[cfg(all(
    feature = "cloud",
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
struct FallbackSuppressErrorUiPort(Arc<dyn crate::ui_port::UiPort>);

#[cfg(all(
    feature = "cloud",
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
impl crate::ui_port::UiPort for FallbackSuppressErrorUiPort {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        if event == "app-update-progress"
            && payload.get("stage").and_then(|v| v.as_str()) == Some("error")
        {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "ota.tier_fallback_suppressed",
                payload
                    .get("detail")
                    .and_then(|v| v.as_str())
                    .unwrap_or("suppressed intermediate tier error"),
            );
            return;
        }
        self.0.emit_json(event, payload);
    }

    fn request_exit(&self, code: i32) {
        self.0.request_exit(code);
    }

    fn mark_quitting(&self) {
        self.0.mark_quitting();
    }

    fn refresh_tray_and_guard(&self) {
        self.0.refresh_tray_and_guard();
    }

    fn show_main_window(&self, section: Option<&str>) {
        self.0.show_main_window(section);
    }

    fn has_window(&self, label: &str) -> bool {
        self.0.has_window(label)
    }

    fn is_window_visible(&self, label: &str) -> bool {
        self.0.is_window_visible(label)
    }

    fn close_or_destroy_all_windows(&self) {
        self.0.close_or_destroy_all_windows();
    }

    fn on_data_dir_ready(&self, data_dir: &Path) {
        self.0.on_data_dir_ready(data_dir);
    }

    fn spawn_app_sso_poller(
        &self,
        ticket_id: String,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
        expires_at_ms: u64,
    ) {
        self.0
            .spawn_app_sso_poller(ticket_id, shutdown_rx, expires_at_ms);
    }

    fn stop_agent_sessions(&self, stop_all: bool, reason: &str) {
        self.0.stop_agent_sessions(stop_all, reason);
    }

    fn force_sign_out_state(&self, reason: &str) -> bool {
        self.0.force_sign_out_state(reason)
    }

    fn broadcast_ota_handoff(&self, new_version: &str, estimated_ms: u32) -> bool {
        self.0.broadcast_ota_handoff(new_version, estimated_ms)
    }

    fn stop_host_network_handles(&self) {
        self.0.stop_host_network_handles();
    }

    fn is_lite_shell(&self) -> bool {
        self.0.is_lite_shell()
    }

    #[cfg(target_os = "android")]
    fn android_agent_call(
        &self,
        method: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        self.0.android_agent_call(method, payload)
    }

    #[cfg(target_os = "android")]
    fn android_install_apk(&self, apk_path: &str) -> Result<(), String> {
        self.0.android_install_apk(apk_path)
    }

    #[cfg(target_os = "android")]
    fn android_open_external_url(&self, url: &str) -> Result<(), String> {
        self.0.android_open_external_url(url)
    }
}

pub fn get_app_update_state(state: &RemoteAppState) -> crate::ota_updater::AppUpdateStateView {
    crate::ota_updater::get_app_update_state(Some(&state.data_dir))
}

pub async fn download_and_install_app_update(
    state: &RemoteAppState,
) -> Result<String, String> {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = state;
        Err(crate::cloud_account::CLOUD_DISABLED_ERR.into())
    }
    #[cfg(feature = "cloud")]
    {
        Box::pin(download_and_install_app_update_outer(state)).await
    }
}

#[cfg(any(feature = "cloud", test))]
pub(crate) fn check_lite_inplace_update_supported(is_lite: bool) -> Result<(), String> {
    if is_lite {
        return Err(
            "KuKu Remote Lite does not support in-place installer replacement; open the release URL in your browser to download the new Lite version."
                .to_owned(),
        );
    }
    Ok(())
}

#[cfg(feature = "cloud")]
async fn download_and_install_app_update_outer(
    state: &RemoteAppState,
) -> Result<String, String> {
    check_lite_inplace_update_supported(is_lite_edition())?;
    let ui = state.ui_port();
    let base = official_update_cloud_base_url(state);
    let data_dir = state.data_dir.clone();
    let slot = current_update_platform_slot();
    let effective_ver = kuku_proto::app_display_version();
    let cached_fresh = state
        .cloud
        .cached_update_check
        .read()
        .ok()
        .and_then(|g| {
            let (ref c_base, ref c_ver, ref view, ts) = *g.as_ref()?;
            if c_base == &base
                && c_ver == &effective_ver
                && view.has_update
                && ts.elapsed() < std::time::Duration::from_secs(90)
            {
                Some(view.clone())
            } else {
                None
            }
        });
    let fallback_ver = cached_fresh
        .as_ref()
        .map(|v| v.latest_version.clone())
        .unwrap_or_default();
    let fallback_total = cached_fresh
        .as_ref()
        .map(|v| v.file_size_bytes)
        .unwrap_or(0);

    let run_id = match crate::ota_updater::acquire_ota_update_run(Some(&data_dir)) {
        crate::ota_updater::OtaAcquireResult::Acquired { run_id } => run_id,
        crate::ota_updater::OtaAcquireResult::Active(active_view) => {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "ota.join_inflight",
                &format!("joining existing in-flight run_id={}", active_view.run_id),
            );
            let rx_opt = inflight_ota_waiter_slot()
                .lock()
                .ok()
                .and_then(|g| g.as_ref().filter(|w| w.run_id == active_view.run_id).map(|w| w.rx.clone()));
            if let Some(mut rx) = rx_opt {
                loop {
                    if let Some(done) = rx.borrow_and_update().clone() {
                        return done;
                    }
                    if rx.changed().await.is_err() {
                        break;
                    }
                }
            }
            let after = crate::ota_updater::get_app_update_state(Some(&data_dir));
            if let Some(fail) = after.last_failure {
                return Err(fail.error);
            }
            return Ok(format!("ota_in_progress:{}", active_view.run_id));
        }
    };

    let (wait_tx, wait_rx) = tokio::sync::watch::channel::<Option<Result<String, String>>>(None);
    if let Ok(mut g) = inflight_ota_waiter_slot().lock() {
        *g = Some(ActiveOtaRunWaiter {
            run_id,
            rx: wait_rx,
        });
    }

    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "ota.start",
        &format!("run_id={run_id} slot={slot} current={effective_ver} target={fallback_ver}"),
    );
    crate::ota_updater::emit_app_update_progress_for_run(
        Some(ui.as_ref()),
        run_id,
        crate::ota_updater::OtaProgressUpdate {
            stage: "downloading",
            version: &fallback_ver,
            downloaded_bytes: 0,
            total_bytes: fallback_total,
            speed_bps: 0,
            detail: "正在准备下载更新...",
        },
    );

    // Run inside `tokio::spawn` so even an unexpected panic in an HTTP/TLS/IO worker is caught
    // cleanly by `JoinHandle` instead of dropping caller IPC resolvers at 0%.
    let ui_for_task = Arc::clone(&ui);
    let base_for_task = base.clone();
    let data_dir_for_task = data_dir.clone();
    let fallback_ver_for_task = fallback_ver.clone();
    let wait_tx_for_task = wait_tx.clone();
    let join_res = crate::spawn_bg(async move {
        let (res, next_cache) = Box::pin(download_and_install_app_update_inner(
            Arc::clone(&ui_for_task),
            base_for_task,
            data_dir_for_task.clone(),
            cached_fresh,
        ))
        .await;
        match &res {
            Ok(msg) => {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "ota.success",
                    &format!("run_id={run_id} slot={slot} result={msg}"),
                );
                crate::ota_updater::finish_ota_update_run(
                    run_id,
                    Some(&data_dir_for_task),
                    None,
                );
            }
            Err(err_msg) => {
                let snap = crate::ota_updater::get_app_update_state(None);
                let stage = snap
                    .latest_progress
                    .as_ref()
                    .map(|p| p.stage.as_str())
                    .filter(|s| !s.is_empty() && *s != "error" && *s != "failed")
                    .unwrap_or("downloading")
                    .to_owned();
                let fail_ver = snap
                    .latest_progress
                    .as_ref()
                    .map(|p| p.version.clone())
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| fallback_ver_for_task.clone());
                let mirror_errors =
                    crate::ota_updater::ota_update_coordinator().last_mirror_errors();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Error,
                    "ota.failed",
                    &format!(
                        "run_id={run_id} slot={slot} version={fail_ver} stage={stage} mirror_errors={} err={err_msg}",
                        mirror_errors.len()
                    ),
                );
                crate::ota_updater::emit_app_update_progress_for_run(
                    Some(ui_for_task.as_ref()),
                    run_id,
                    crate::ota_updater::OtaProgressUpdate {
                        stage: "error",
                        version: &fail_ver,
                        downloaded_bytes: 0,
                        total_bytes: 0,
                        speed_bps: 0,
                        detail: err_msg,
                    },
                );
                let persisted = crate::ota_updater::PersistedOtaFailure {
                    version: fail_ver,
                    stage,
                    error: err_msg.clone(),
                    mirror_errors,
                    platform_slot: slot.to_owned(),
                    timestamp_ms: kuku_remote::now_epoch_ms(),
                };
                crate::ota_updater::finish_ota_update_run(
                    run_id,
                    Some(&data_dir_for_task),
                    Some(&persisted),
                );
            }
        }
        if let Ok(mut g) = inflight_ota_waiter_slot().lock()
            && g.as_ref().is_some_and(|w| w.run_id == run_id)
        {
            *g = None;
        }
        let _ = wait_tx_for_task.send(Some(res.clone()));
        (res, next_cache)
    })
    .await;

    match join_res {
        Ok((res, next_cache)) => {
            if let Ok(mut guard) = state.cloud.cached_update_check.write() {
                *guard = next_cache.map(|v| (base, effective_ver, v, std::time::Instant::now()));
            }
            res
        }
        Err(join_err) => {
            let msg = format!("更新任务异常中断，请重试或前往官网下载新版本 ({join_err})");
            let mirror_errors = crate::ota_updater::ota_update_coordinator().last_mirror_errors();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Error,
                "ota.failed",
                &format!("run_id={run_id} slot={slot} version={fallback_ver} panic={msg}"),
            );
            crate::ota_updater::emit_app_update_progress_for_run(
                Some(ui.as_ref()),
                run_id,
                crate::ota_updater::OtaProgressUpdate {
                    stage: "error",
                    version: &fallback_ver,
                    downloaded_bytes: 0,
                    total_bytes: 0,
                    speed_bps: 0,
                    detail: &msg,
                },
            );
            let persisted = crate::ota_updater::PersistedOtaFailure {
                version: fallback_ver,
                stage: "downloading".to_owned(),
                error: msg.clone(),
                mirror_errors,
                platform_slot: slot.to_owned(),
                timestamp_ms: kuku_remote::now_epoch_ms(),
            };
            crate::ota_updater::finish_ota_update_run(
                run_id,
                Some(&data_dir),
                Some(&persisted),
            );
            if let Ok(mut g) = inflight_ota_waiter_slot().lock()
                && g.as_ref().is_some_and(|w| w.run_id == run_id)
            {
                *g = None;
            }
            let _ = wait_tx.send(Some(Err(msg.clone())));
            Err(msg)
        }
    }
}

pub fn is_non_recoverable_ota_security_error(err: &str) -> bool {
    crate::ota_updater::is_non_recoverable_ota_security_error(err)
}

#[cfg(all(feature = "cloud", not(target_os = "ios")))]
fn fail_update_and_silent_flash_exit(
    ui: &Arc<dyn crate::ui_port::UiPort>,
    data_dir: &std::path::Path,
    _target_version: &str,
) -> String {
    let msg = "更新失败".to_owned();
    // Do NOT emit stage="error" here: `download_and_install_app_update_outer` reads the real
    // failing stage (e.g. "applying") before emitting "error" and writing ota.failed.
    kuku_proto::mark_clean_process_exit(data_dir);
    ui.mark_quitting();
    let ui_exit = Arc::clone(ui);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(380));
        ui_exit.request_exit(1);
        std::thread::sleep(std::time::Duration::from_millis(150));
        std::process::exit(1);
    });
    msg
}

#[cfg(feature = "cloud")]
async fn download_and_install_app_update_inner(
    ui: Arc<dyn crate::ui_port::UiPort>,
    base: String,
    data_dir: std::path::PathBuf,
    cached_fresh: Option<kuku_remote::AppUpdateCheckView>,
) -> (Result<String, String>, Option<kuku_remote::AppUpdateCheckView>) {
    let slot = current_update_platform_slot();
    let native_ver = kuku_proto::native_build_version();
    let effective_ver = kuku_proto::app_display_version();
    let update_channel = crate::ota_updater::resolve_host_update_channel(&data_dir);
    let (info, updated_cache) = match cached_fresh {
        Some(cached) => {
            let c = cached.clone();
            (cached, Some(c))
        }
        None => match CloudClient::new(&base)
            .check_smart_app_update_with_channel(
                "kuku-remote",
                slot,
                &native_ver,
                &effective_ver,
                kuku_proto::KUKU_REMOTE_IPC_ABI,
                crate::ota_updater::split_ota_enabled(),
                &update_channel,
            )
            .await
        {
            Ok(fetched) => {
                let c = fetched.clone();
                (fetched, Some(c))
            }
            Err(e) => return (Err(e), None),
        },
    };

    let genuine_target = !crate::ota_updater::is_community_build()
        && crate::mobile_policy::is_exact_official_mobile_runtime_package(
            current_os_label(),
            active_apk_flavor(),
            &data_dir,
        );
    if !genuine_target {
        #[cfg(target_os = "ios")]
        {
            return (
                Err("当前版本不支持应用内官方更新，请前往官网或项目发布页下载最新版本".into()),
                None,
            );
        }
        #[cfg(not(target_os = "ios"))]
        {
            crate::ota_updater::emit_app_update_progress(
                Some(ui.as_ref()),
                "verifying",
                &info.latest_version,
                0,
                info.file_size_bytes,
                0,
                "正在校验更新包...",
            );
            tokio::time::sleep(std::time::Duration::from_millis(320)).await;
            let err_msg = fail_update_and_silent_flash_exit(&ui, &data_dir, &info.latest_version);
            return (Err(err_msg), None);
        }
    }

    // 1. Tier 1: Sub-second `UI OTA` hot-update (Desktop + Website Android `full`/`agent`, 0 installer!)
    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    let info = if info.update_mode == "ui_hot"
        && let Some(ref bundle) = info.ota_ui_bundle
    {
        if crate::ota_updater::is_hot_ui_version_blacklisted(&data_dir, &bundle.version) {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "ota.ui_hot_skip_blacklisted",
                &format!(
                    "skipping blacklisted ui_hot v{}, falling back to core/full",
                    bundle.version
                ),
            );
            let mut downgraded = info.clone();
            downgrade_ui_hot_view_fallback(
                &data_dir,
                &base,
                slot,
                &native_ver,
                &update_channel,
                &mut downgraded,
                true,
            )
            .await;
            if downgraded.update_mode == "none" {
                let msg = format!(
                    "版本 {} 曾因热更启动异常已被跳过，且暂无可用的完整或核心安装包",
                    bundle.version
                );
                return (Err(msg), updated_cache);
            }
            downgraded
        } else {
            let tier_ui: Arc<dyn crate::ui_port::UiPort> =
                Arc::new(FallbackSuppressErrorUiPort(Arc::clone(&ui)));
            match crate::ota_updater::download_and_stage_ui_bundle(
                Some(&tier_ui),
                &data_dir,
                &base,
                bundle,
                &info.authority_pubkey_hex,
            )
            .await
            {
                Ok(ver) => return (Ok(format!("ui_hot_applied:{ver}")), None),
                Err(ui_err) => {
                    if is_non_recoverable_ota_security_error(&ui_err) {
                        return (Err(ui_err), updated_cache);
                    }
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "ota.tier_fallback",
                        &format!(
                            "ui_hot v{} failed ({ui_err}), attempting core/full fallback",
                            bundle.version
                        ),
                    );
                    let mut fallback = info.clone();
                    downgrade_ui_hot_view_fallback(
                        &data_dir,
                        &base,
                        slot,
                        &native_ver,
                        &update_channel,
                        &mut fallback,
                        true,
                    )
                    .await;
                    if fallback.update_mode == "none" {
                        return (Err(ui_err), updated_cache);
                    }
                    fallback
                }
            }
        }
    } else {
        info
    };

    // 2. Tier 2: Desktop `Core Silent OTA` (~2s atomic self-swap, 0 NSIS/DMG wizard!)
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let info = if info.update_mode == "core_silent"
        && let Some(ref patch) = info.ota_core_patch
    {
        let core_patch_allowed = !cfg!(target_os = "linux")
            || is_linux_core_patch_eligible(detect_linux_install_kind());
        if !core_patch_allowed {
            if !info.download_url.trim().is_empty()
                && crate::ota_updater::is_native_full_installer_artifact(
                    &info.file_name,
                    &info.download_url,
                )
            {
                info
            } else if let Ok(full_fallback) = CloudClient::new(&base)
                .check_latest_release_with_channel(
                    "kuku-remote",
                    slot,
                    &native_ver,
                    &update_channel,
                )
                .await
                && full_fallback.has_update
                && !full_fallback.download_url.trim().is_empty()
            {
                full_fallback
            } else {
                return (
                    Err("Linux .deb 安装包版本不支持核心热补丁，且未获取到完整 .deb 下载地址".into()),
                    updated_cache,
                );
            }
        } else {
            let tier_ui: Arc<dyn crate::ui_port::UiPort> =
                Arc::new(FallbackSuppressErrorUiPort(Arc::clone(&ui)));
            match crate::ota_updater::download_and_apply_desktop_core_patch(
                &tier_ui,
                &data_dir,
                &base,
                patch,
                &info.authority_pubkey_hex,
            )
            .await
            {
                Ok(applied) => return (Ok(applied), None),
                Err(core_err) => {
                    // Never bypass cryptographic/signature/downgrade/checksum rejections via Tier 3 fallback.
                    if is_non_recoverable_ota_security_error(&core_err) {
                        return (Err(core_err), updated_cache);
                    }
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "ota.tier_fallback",
                        &format!(
                            "core_silent v{} failed ({core_err}), attempting Tier 3 full fallback",
                            patch.version
                        ),
                    );
                    // Gracefully fall back to full installer if local dir is read-only (e.g. Linux /usr/bin .deb)
                    if let Ok(full_fallback) = CloudClient::new(&base)
                        .check_latest_release_with_channel(
                            "kuku-remote",
                            slot,
                            &native_ver,
                            &update_channel,
                        )
                        .await
                        && full_fallback.has_update
                        && !full_fallback.download_url.trim().is_empty()
                    {
                        full_fallback
                    } else {
                        return (Err(core_err), updated_cache);
                    }
                }
            }
        }
    } else {
        info
    };

    // 3. Tier 3: Full Baseline Installer (`0.1.9.xxxx` major update, Store Android `controller`, or merged `iOS` `.ipa`)
    if info.download_url.trim().is_empty() {
        return (Err("暂无当前平台的更新包下载地址".into()), updated_cache);
    }

    #[cfg(target_os = "ios")]
    {
        let _ = &data_dir;
        let res = open_platform_external_url(ui.as_ref(), info.download_url.trim()).map(|()| {
            crate::ota_updater::emit_app_update_progress(
                Some(ui.as_ref()),
                "done",
                &info.latest_version,
                info.file_size_bytes,
                info.file_size_bytes,
                0,
                "已在浏览器中打开新版下载链接",
            );
            format!("external_opened:{}", info.download_url.trim())
        });
        (res, updated_cache)
    }

    #[cfg(all(target_os = "android", not(feature = "role-agent")))]
    {
        let _ = &data_dir;
        let res = open_platform_external_url(ui.as_ref(), info.download_url.trim()).map(|()| {
            crate::ota_updater::emit_app_update_progress(
                Some(ui.as_ref()),
                "done",
                &info.latest_version,
                info.file_size_bytes,
                info.file_size_bytes,
                0,
                "已在浏览器中打开新版下载链接",
            );
            format!("external_opened:{}", info.download_url.trim())
        });
        (res, updated_cache)
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let safe_name: String = crate::ota_updater::resolve_ota_artifact_safe_name(
            &info.file_name,
            &info.download_url,
            &info.latest_version,
        );
        let expected_sha = info.sha256.trim();
        let dl_lower = info.download_url.trim().to_ascii_lowercase();
        let is_loopback =
            dl_lower.starts_with("http://127.0.0.1") || dl_lower.starts_with("http://localhost");
        if !is_loopback
            && (expected_sha.len() != 64 || !expected_sha.chars().all(|c| c.is_ascii_hexdigit()))
        {
            let msg = "更新元数据缺少有效的 64 位 SHA-256 校验值，已拒绝下载未校验安装包".to_owned();
            return (Err(msg), updated_cache);
        }
        let dest = data_dir.join("updates").join(&safe_name);
        let ver_for_prog = info.latest_version.clone();
        let ui_for_prog = Arc::clone(&ui);
        let saved = match crate::ota_updater::download_verified_ota_artifact_candidates_with_progress(
            &info.download_mirrors,
            &info.download_url,
            &info.sha256,
            &dest,
            move |dl, tot, bps| {
                crate::ota_updater::emit_app_update_progress(
                    Some(ui_for_prog.as_ref()),
                    "downloading",
                    &ver_for_prog,
                    dl,
                    tot,
                    bps,
                    "正在高速下载完整更新安装包...",
                );
            },
        )
        .await
        {
            Ok(p) => p,
            Err(e) => return (Err(e), updated_cache),
        };
        let saved_len = std::fs::metadata(&saved).map(|m| m.len()).unwrap_or(0);
        crate::ota_updater::emit_app_update_progress(
            Some(ui.as_ref()),
            "applying",
            &info.latest_version,
            saved_len,
            saved_len,
            0,
            "已完成校验，正在启动系统安装程序...",
        );

        #[cfg(target_os = "macos")]
        {
            let _ = &ui;
            let res = std::process::Command::new("/usr/bin/open")
                .arg(&saved)
                .spawn()
                .map(|_| saved.to_string_lossy().into_owned())
                .map_err(|e| format!("无法打开更新镜像: {e}"));
            (res, updated_cache)
        }
        #[cfg(target_os = "windows")]
        {
            let lower_name = saved.to_string_lossy().to_ascii_lowercase();
            // Elevate NSIS `/S` via `runas` when running un-elevated (perMachine installers fail
            // direct `CreateProcess` with ERROR_ELEVATION_REQUIRED=740); `hooks.nsh` relaunches the
            // user-session GUI via `explorer.exe` automatically right after silent installation.
            if lower_name.ends_with(".exe") {
                crate::ota_updater::prepare_pre_installer_handoff(
                    ui.as_ref(),
                    &info.latest_version,
                    4500,
                )
                .await;
                crate::desktop_host::restore_all_display_resolutions();
                if crate::ota_updater::launch_windows_installer_elevated_or_direct(&saved, "/S") {
                    ui.mark_quitting();
                    kuku_proto::mark_clean_process_exit(&data_dir);
                    crate::desktop_host::release_single_instance_mutex();
                    ui.request_exit(0);
                    return (
                        Ok(format!("installer_silent:{}", saved.to_string_lossy())),
                        None,
                    );
                }
                let msg = "已取消管理员授权或无法启动静默安装程序，请允许 UAC 权限后重试".to_owned();
                return (Err(msg), updated_cache);
            }
            if lower_name.ends_with(".msi") {
                crate::ota_updater::prepare_pre_installer_handoff(
                    ui.as_ref(),
                    &info.latest_version,
                    4500,
                )
                .await;
                let cur_exe_str = std::env::current_exe()
                    .ok()
                    .map(|p| p.to_string_lossy().replace('"', ""))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        r"%ProgramFiles%\KuKu Remote\kuku-remote-app.exe".to_owned()
                    });
                let msi_quoted = saved.to_string_lossy().replace('"', "");
                let chain = format!(
                    "/C msiexec.exe /i \"{msi_quoted}\" /passive /norestart && \"%WINDIR%\\explorer.exe\" \"{cur_exe_str}\" --ota-relaunch --handoff"
                );
                crate::desktop_host::restore_all_display_resolutions();
                if crate::ota_updater::launch_windows_installer_elevated_or_direct(
                    std::path::Path::new("cmd.exe"),
                    &chain,
                ) {
                    ui.mark_quitting();
                    kuku_proto::mark_clean_process_exit(&data_dir);
                    crate::desktop_host::release_single_instance_mutex();
                    ui.request_exit(0);
                    return (
                        Ok(format!("installer_silent:{}", saved.to_string_lossy())),
                        None,
                    );
                }
                let msg = "已取消管理员授权或无法启动 MSI 静默安装程序，请允许 UAC 权限后重试".to_owned();
                return (Err(msg), updated_cache);
            }
            let res = std::process::Command::new("cmd")
                .args(["/C", "start", "", &saved.to_string_lossy()])
                .spawn()
                .map(|_| saved.to_string_lossy().into_owned())
                .map_err(|e| format!("无法启动安装向导: {e}"));
            (res, updated_cache)
        }
        #[cfg(target_os = "linux")]
        {
            let res = crate::ota_updater::install_linux_tier3_package(
                ui.as_ref(),
                &data_dir,
                &saved,
                &info.latest_version,
            )
            .await;
            let next_cache = if res.is_ok() { None } else { updated_cache };
            (res, next_cache)
        }
        #[cfg(all(target_os = "android", feature = "role-agent"))]
        {
            let res = match ui.android_install_apk(&saved.to_string_lossy()) {
                Ok(()) => Ok(saved.to_string_lossy().into_owned()),
                Err(msg) => {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "ota.android",
                        &format!("android_install_apk rejected: {msg}"),
                    );
                    if msg.contains("UPDATE_INSTALL_FAILED") {
                        let _ = std::fs::remove_file(&saved);
                        let err_msg =
                            fail_update_and_silent_flash_exit(&ui, &data_dir, &info.latest_version);
                        return (Err(err_msg), None);
                    } else if msg.contains("UNKNOWN_SOURCES_REQUIRED") {
                        Err("请先开启「允许来自此来源的应用」权限后再次点击立刻安装".into())
                    } else if open_platform_external_url(ui.as_ref(), info.download_url.trim()).is_ok() {
                        Ok(format!("external_opened:{}", info.download_url.trim()))
                    } else {
                        Err(format!("拉起安卓安装器失败: {msg}"))
                    }
                }
            };
            (res, updated_cache)
        }
    }
}

#[allow(clippy::too_many_arguments)]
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
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (
            allow_remote_terminal,
            allow_guest_power_control,
            mcp_allowed,
            mcp_allow_terminal_exec,
            mcp_allow_file_read,
            mcp_allow_file_write,
            mcp_allow_screen_capture,
            mcp_allow_gui_input,
            filesystem_scope,
            state,
        );
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_terminal_and_mcp_options(
            allow_remote_terminal,
            allow_guest_power_control,
            mcp_allowed,
            mcp_allow_terminal_exec,
            mcp_allow_file_read,
            mcp_allow_file_write,
            mcp_allow_screen_capture,
            mcp_allow_gui_input,
            filesystem_scope.as_deref(),
        );
        sync_cloud_mesh_registration_inner(state);
        Ok(state.agent_backend.status_view())
    }
}

pub fn update_p2p_port_settings_inner(
    custom_p2p_port: u16,
    external_wan_host: Option<String>,
    external_wan_port: u16,
    enable_local_upnp: bool,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (
            custom_p2p_port,
            external_wan_host,
            external_wan_port,
            enable_local_upnp,
            state,
        );
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        let port_changed = state.agent_backend.set_p2p_port_settings(
            custom_p2p_port,
            external_wan_host,
            external_wan_port,
            enable_local_upnp,
        )?;
        let st = state.agent_backend.status_view();
        if port_changed && st.listening && !st.shield_paused {
            let _ = state
                .agent_backend
                .start_lan_listener(state.agent_backend.preferred_krp_port());
        }
        if enable_local_upnp {
            kuku_remote::portmap::trigger_portmap_refresh_now();
        }
        sync_cloud_mesh_registration_inner(state);
        Ok(state.agent_backend.status_view())
    }
}

pub fn get_diagnostic_log_snapshot(
    max_lines: Option<usize>,
    warn_only: Option<bool>,
) -> kuku_proto::DiagnosticLogSnapshot {
    kuku_proto::get_diagnostic_log_snapshot(
        max_lines.unwrap_or(250),
        warn_only.unwrap_or(false),
        true,
    )
}

pub fn record_diagnostic_event(level: String, category: String, message: String) {
    kuku_proto::record_diag(kuku_proto::DiagLevel::parse_str(&level), &category, &message);
}

pub fn clear_diagnostic_logs() {
    kuku_proto::clear_diagnostic_logs();
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExportedDiagnosticZip {
    pub zip_path: String,
    pub file_name: String,
    pub size_bytes: u64,
    pub entries_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_arch: Option<String>,
}

/// In-memory redacted diagnostic `.zip` bundle shared by local & remote host exports (`#74`, `#82`).
#[cfg_attr(not(feature = "role-agent"), allow(dead_code))]
pub(crate) struct BuiltDiagZip {
    pub file_name: String,
    pub zip_bytes: Vec<u8>,
    pub entries_count: u32,
    pub total_lines: u32,
    pub warn_error_count: u32,
    pub host_version: String,
    pub host_os: String,
    pub host_arch: String,
}

const DIAG_DISK_TAIL_MAX_BYTES: usize = 128 * 1024;
const FORBIDDEN_DIAG_FILE_NAMES: &[&str] = &[
    "host_security.json",
    "trusted_controllers.json",
    "host_totp.enc",
    "security_audit.log",
];

pub(crate) fn read_diag_disk_tail_scrubbed(data_dir: &Path, max_bytes: usize) -> Option<String> {
    use std::io::{Read, Seek, SeekFrom};

    let path = data_dir.join("diagnostics").join("kuku-diag.log");
    let mut file = std::fs::File::open(&path).ok()?;
    let len = file.metadata().ok()?.len();
    if len == 0 {
        return None;
    }
    let read_start = len.saturating_sub(max_bytes as u64);
    if read_start > 0 {
        file.seek(SeekFrom::Start(read_start)).ok()?;
    }
    let to_read = usize::try_from(len.saturating_sub(read_start)).unwrap_or(max_bytes);
    let mut buf = Vec::with_capacity(to_read);
    file.take(max_bytes as u64).read_to_end(&mut buf).ok()?;
    let lossy = String::from_utf8_lossy(&buf);
    let aligned = if read_start > 0 {
        lossy.find('\n').map_or(lossy.as_ref(), |i| &lossy[i + 1..])
    } else {
        lossy.as_ref()
    };
    let scrubbed = kuku_proto::scrub_diagnostic_upload_text(aligned);
    if scrubbed.trim().is_empty() {
        None
    } else {
        Some(scrubbed)
    }
}

fn trim_utf8_tail_to_half(bytes: &mut Vec<u8>) -> bool {
    if bytes.is_empty() {
        return false;
    }
    let half = bytes.len() / 2;
    if half == 0 {
        bytes.clear();
        return true;
    }
    let mut drop_prefix = bytes.len() - half;
    while drop_prefix < bytes.len() && (bytes[drop_prefix] & 0b1100_0000) == 0b1000_0000 {
        drop_prefix += 1;
    }
    if let Some(rel_nl) = bytes[drop_prefix..].iter().position(|&b| b == b'\n')
        && drop_prefix + rel_nl + 1 < bytes.len()
    {
        drop_prefix += rel_nl + 1;
    }
    bytes.drain(..drop_prefix);
    true
}

fn is_forbidden_diag_file_name(name: &str) -> bool {
    FORBIDDEN_DIAG_FILE_NAMES
        .iter()
        .any(|&f| name.eq_ignore_ascii_case(f))
}

fn build_zip_from_owned_entries(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let entry_refs: Vec<(&str, &[u8])> = entries
        .iter()
        .map(|(n, b)| (n.as_str(), b.as_slice()))
        .collect();
    build_deflate_zip_bytes(&entry_refs)
}

/// Builds a redacted `.zip` bundle from in-memory diagnostic logs, an optional scrubbed on-disk
/// `kuku-diag.log` tail (~128 KiB), environment metadata, and (optionally) up to 3 latest crash
/// reports. Guarantees output size `<= kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES` (`#74`, `#82`).
pub(crate) fn build_diagnostic_logs_zip_bytes(
    data_dir: &Path,
    extra_env_json: Option<&str>,
    include_crash_reports: bool,
) -> Result<BuiltDiagZip, String> {
    let diag_snap = kuku_proto::get_diagnostic_log_snapshot(2500, false, true);
    let warn_snap = kuku_proto::get_diagnostic_log_snapshot(1000, true, true);
    let diag_text = kuku_proto::scrub_diagnostic_upload_text(&diag_snap.log_text);
    let warn_text = kuku_proto::scrub_diagnostic_upload_text(&warn_snap.log_text);

    let now_ms = kuku_remote::now_epoch_ms();
    let host_version = kuku_proto::native_build_version();
    let host_os = std::env::consts::OS.to_owned();
    let host_arch = std::env::consts::ARCH.to_owned();
    let extra_env_val = extra_env_json
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(kuku_proto::scrub_diagnostic_upload_text)
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
    let env_json = serde_json::to_vec_pretty(&serde_json::json!({
        "product": "kuku-remote",
        "version": host_version,
        "os": host_os,
        "arch": host_arch,
        "exported_at_ms": now_ms,
        "total_lines": diag_snap.total_lines,
        "warn_error_count": diag_snap.warn_error_count,
        "client_env": extra_env_val,
    }))
    .map_err(|e| format!("serialize environment.json failed: {e}"))?;

    let mut owned_entries: Vec<(String, Vec<u8>)> = vec![
        ("diagnostic.log".to_owned(), diag_text.into_bytes()),
        ("warnings-errors.log".to_owned(), warn_text.into_bytes()),
        ("environment.json".to_owned(), env_json),
    ];

    if let Some(disk_tail) = read_diag_disk_tail_scrubbed(data_dir, DIAG_DISK_TAIL_MAX_BYTES) {
        owned_entries.push(("diagnostic-disk-tail.log".to_owned(), disk_tail.into_bytes()));
    }

    #[cfg(target_os = "linux")]
    if !crate::linux_service::is_linux_prelogin_service_mode()
        && let Some(prelogin_tail) = crate::linux::helper_ipc::helper_read_prelogin_diag_tail()
    {
        owned_entries.push(("prelogin-diag-tail.log".to_owned(), prelogin_tail.into_bytes()));
    }

    if include_crash_reports {
        let crash_dir = data_dir.join("crash_reports");
        if crash_dir.is_dir()
            && let Ok(rd) = std::fs::read_dir(&crash_dir)
        {
            let mut files: Vec<(std::time::SystemTime, String, std::path::PathBuf)> = rd
                .flatten()
                .filter_map(|e| {
                    let p = e.path();
                    if !e.file_type().is_ok_and(|ft| ft.is_file()) {
                        return None;
                    }
                    let name = p.file_name()?.to_str()?.to_owned();
                    if name.ends_with(".tmp") || is_forbidden_diag_file_name(&name) {
                        return None;
                    }
                    let mtime = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .unwrap_or(std::time::UNIX_EPOCH);
                    Some((mtime, name, p))
                })
                .collect();
            files.sort_by_key(|a| std::cmp::Reverse(a.0));
            for (_, name, path) in files.into_iter().take(3) {
                use std::io::Read;
                if let Ok(file) = std::fs::File::open(&path) {
                    let mut buf = Vec::with_capacity(16 * 1024);
                    if file.take(256 * 1024).read_to_end(&mut buf).is_ok() {
                        let raw = String::from_utf8_lossy(&buf);
                        let scrubbed = kuku_proto::scrub_diagnostic_upload_text(&raw);
                        let capped: String = scrubbed.chars().take(64_000).collect();
                        owned_entries.push((format!("crash-reports/{name}"), capped.into_bytes()));
                    }
                }
            }
        }
    }

    let mut zip_bytes = build_zip_from_owned_entries(&owned_entries)?;

    // Enforce the 2 MiB KRP wire cap: drop crash reports first, then trim disk tail cleanly.
    if zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
        owned_entries.retain(|(n, _)| !n.starts_with("crash-reports/"));
        zip_bytes = build_zip_from_owned_entries(&owned_entries)?;
    }
    if zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
        while zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
            let Some(pos) = owned_entries
                .iter()
                .position(|(n, _)| n == "diagnostic-disk-tail.log")
            else {
                break;
            };
            if owned_entries[pos].1.len() <= 256 {
                owned_entries.remove(pos);
            } else {
                trim_utf8_tail_to_half(&mut owned_entries[pos].1);
            }
            zip_bytes = build_zip_from_owned_entries(&owned_entries)?;
        }
    }
    if zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
        for entry_name in ["diagnostic.log", "warnings-errors.log"] {
            while zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
                let Some(pos) = owned_entries.iter().position(|(n, _)| n == entry_name) else {
                    break;
                };
                if owned_entries[pos].1.is_empty() {
                    break;
                }
                trim_utf8_tail_to_half(&mut owned_entries[pos].1);
                zip_bytes = build_zip_from_owned_entries(&owned_entries)?;
            }
        }
    }
    if zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
        return Err(format!(
            "diag_export_too_large: archive exceeds {} bytes after trimming",
            kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES
        ));
    }

    let file_name = kuku_proto::sanitize_remote_diag_zip_file_name(&format!(
        "kuku-remote-logs-v{host_version}-{now_ms}.zip"
    ));

    Ok(BuiltDiagZip {
        file_name,
        zip_bytes,
        entries_count: u32::try_from(owned_entries.len()).unwrap_or(u32::MAX),
        total_lines: u32::try_from(diag_snap.total_lines).unwrap_or(u32::MAX),
        warn_error_count: u32::try_from(diag_snap.warn_error_count).unwrap_or(u32::MAX),
        host_version,
        host_os,
        host_arch,
    })
}

fn resolve_unique_diag_zip_path(
    out_dir: &Path,
    safe_file_name: &str,
) -> (std::path::PathBuf, String) {
    let candidate = out_dir.join(safe_file_name);
    if !candidate.exists() {
        return (candidate, safe_file_name.to_owned());
    }
    let stem = safe_file_name.strip_suffix(".zip").unwrap_or(safe_file_name);
    for idx in 1..=999u32 {
        let name = format!("{stem}-{idx}.zip");
        let path = out_dir.join(&name);
        if !path.exists() {
            return (path, name);
        }
    }
    let fallback = format!("{stem}-{}.zip", kuku_remote::now_epoch_ms());
    (out_dir.join(&fallback), fallback)
}

fn write_diag_zip_atomically(
    data_dir: &Path,
    desired_file_name: &str,
    zip_bytes: &[u8],
) -> Result<(std::path::PathBuf, String), String> {
    use std::io::Write;

    let out_dir = resolve_diagnostic_export_dir(data_dir);
    std::fs::create_dir_all(&out_dir)
        .map_err(|e| format!("create export dir failed ({}): {e}", out_dir.display()))?;
    let safe_name = kuku_proto::sanitize_remote_diag_zip_file_name(desired_file_name);
    let (final_path, actual_name) = resolve_unique_diag_zip_path(&out_dir, &safe_name);
    let tmp_path = out_dir.join(format!(
        "{actual_name}.{}.{}.tmp",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));

    let mut open_opts = std::fs::OpenOptions::new();
    open_opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open_opts.mode(0o600);
    }
    let mut file = open_opts
        .open(&tmp_path)
        .map_err(|e| format!("open diagnostic zip tmp failed: {e}"))?;
    if let Err(e) = file.write_all(zip_bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("write diagnostic zip failed: {e}"));
    }
    drop(file);

    if let Err(_first_err) = std::fs::rename(&tmp_path, &final_path) {
        #[cfg(target_os = "windows")]
        let retry_res = {
            let _ = std::fs::remove_file(&final_path);
            std::fs::rename(&tmp_path, &final_path)
        };
        #[cfg(not(target_os = "windows"))]
        let retry_res: std::io::Result<()> = Err(_first_err);
        if let Err(e) = retry_res {
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("finalize diagnostic zip failed: {e}"));
        }
    }
    Ok((final_path, actual_name))
}

/// Builds a standard PKZIP (Deflate, method 8, CRC-32) archive in memory with zero external zip crates.
pub(crate) fn build_deflate_zip_bytes(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, String> {
    use std::io::Write;

    let mut out = Vec::with_capacity(4096);
    struct CentralEntry {
        name: Vec<u8>,
        crc32: u32,
        comp_size: u32,
        uncomp_size: u32,
        local_offset: u32,
    }
    let mut central = Vec::with_capacity(entries.len());

    for &(raw_name, data) in entries {
        let name = raw_name.as_bytes();
        let name_len = u16::try_from(name.len()).map_err(|_| "zip entry name too long")?;
        let uncomp_size = u32::try_from(data.len()).map_err(|_| "zip entry exceeds 4 GiB")?;
        let local_offset = u32::try_from(out.len()).map_err(|_| "zip archive exceeds 4 GiB")?;

        let mut crc = flate2::Crc::new();
        crc.update(data);
        let crc32 = crc.sum();

        let mut encoder = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        encoder
            .write_all(data)
            .map_err(|e| format!("deflate write failed: {e}"))?;
        let compressed = encoder
            .finish()
            .map_err(|e| format!("deflate finish failed: {e}"))?;
        let comp_size = u32::try_from(compressed.len()).map_err(|_| "compressed entry exceeds 4 GiB")?;

        // Local file header (30 bytes + name)
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes()); // signature
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed (2.0)
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&8u16.to_le_bytes()); // method: Deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc32.to_le_bytes());
        out.extend_from_slice(&comp_size.to_le_bytes());
        out.extend_from_slice(&uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name);
        out.extend_from_slice(&compressed);

        central.push(CentralEntry {
            name: name.to_vec(),
            crc32,
            comp_size,
            uncomp_size,
            local_offset,
        });
    }

    let cd_offset = u32::try_from(out.len()).map_err(|_| "zip central dir exceeds 4 GiB")?;
    for entry in &central {
        let name_len = entry.name.len() as u16;
        out.extend_from_slice(&0x0201_4B50u32.to_le_bytes()); // CD signature
        out.extend_from_slice(&20u16.to_le_bytes()); // version made by
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&8u16.to_le_bytes()); // method: Deflate
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&entry.crc32.to_le_bytes());
        out.extend_from_slice(&entry.comp_size.to_le_bytes());
        out.extend_from_slice(&entry.uncomp_size.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(&0u16.to_le_bytes()); // comment len
        out.extend_from_slice(&0u16.to_le_bytes()); // disk number
        out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        out.extend_from_slice(&entry.local_offset.to_le_bytes());
        out.extend_from_slice(&entry.name);
    }
    let cd_size = u32::try_from(out.len() - cd_offset as usize).map_err(|_| "zip CD size overflow")?;
    let total_entries = u16::try_from(central.len()).map_err(|_| "too many zip entries")?;

    // End of Central Directory (22 bytes)
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk #
    out.extend_from_slice(&0u16.to_le_bytes()); // CD start disk
    out.extend_from_slice(&total_entries.to_le_bytes());
    out.extend_from_slice(&total_entries.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    Ok(out)
}

fn resolve_diagnostic_export_dir(data_dir: &Path) -> std::path::PathBuf {
    // Portable edition must remain zero-host-trace (docs/22).
    if kuku_remote::portable::is_portable_mode() {
        return data_dir.join("exports");
    }
    #[cfg(target_os = "windows")]
    if let Ok(profile) = std::env::var("USERPROFILE") {
        let dl = std::path::PathBuf::from(profile).join("Downloads");
        if dl.is_dir() {
            return dl;
        }
    }
    #[cfg(not(target_os = "windows"))]
    if let Ok(home) = std::env::var("HOME") {
        let dl = std::path::PathBuf::from(home).join("Downloads");
        if dl.is_dir() {
            return dl;
        }
    }
    data_dir.join("exports")
}

/// Exports a redacted `.zip` bundle containing recent diagnostic logs, warnings/errors,
/// environment metadata, and up to 3 latest crash reports (Issue `#74`).
pub fn export_diagnostic_logs_zip(
    state: &RemoteAppState,
    extra_env_json: Option<&str>,
) -> Result<ExportedDiagnosticZip, String> {
    let built = build_diagnostic_logs_zip_bytes(&state.data_dir, extra_env_json, true)?;
    let (final_path, file_name) =
        write_diag_zip_atomically(&state.data_dir, &built.file_name, &built.zip_bytes)?;

    Ok(ExportedDiagnosticZip {
        zip_path: final_path.to_string_lossy().into_owned(),
        file_name,
        size_bytes: built.zip_bytes.len() as u64,
        entries_count: built.entries_count as usize,
        host_id: None,
        host_version: None,
        host_os: None,
        host_arch: None,
    })
}

/// Requests the controlled remote host to bundle its redacted diagnostic logs (and optional
/// crash reports) and saves the `.zip` archive into the controller's export directory (`#82`).
pub async fn export_remote_host_diagnostic_logs_zip(
    state: &RemoteAppState,
    host_id: &str,
    include_crash_reports: bool,
) -> Result<ExportedDiagnosticZip, String> {
    let client = crate::get_client(state, host_id)?;
    let bundle = client
        .export_remote_diagnostic_logs(include_crash_reports)
        .await?;
    let safe_name = kuku_proto::sanitize_remote_diag_zip_file_name(&bundle.file_name);
    let data_dir = state.data_dir.clone();
    let zip_bytes = bundle.zip_bytes;
    let size_bytes = zip_bytes.len() as u64;
    let (final_path, actual_name) = tokio::task::spawn_blocking(move || {
        write_diag_zip_atomically(&data_dir, &safe_name, &zip_bytes)
    })
    .await
    .map_err(|e| format!("diagnostic zip write task panicked: {e}"))??;

    Ok(ExportedDiagnosticZip {
        zip_path: final_path.to_string_lossy().into_owned(),
        file_name: actual_name,
        size_bytes,
        entries_count: bundle.entries_count as usize,
        host_id: Some(host_id.to_owned()),
        host_version: Some(bundle.host_version),
        host_os: Some(bundle.host_os),
        host_arch: Some(bundle.host_arch),
    })
}

/// Redacted text summary extracted from a connected remote host's diagnostic log bundle (`#82`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct RemoteHostDiagnosticLogSummary {
    pub host_id: String,
    pub host_version: String,
    pub host_os: String,
    pub host_arch: String,
    pub total_lines: usize,
    pub warn_error_count: usize,
    pub log_text: String,
}

const MAX_REMOTE_DIAG_ZIP_ENTRIES: usize = 32;
const MAX_REMOTE_DIAG_ENTRY_BYTES: u64 = 512 * 1024;
const MAX_REMOTE_DIAG_SUMMARY_CHARS: usize = 32_000;

fn read_le_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_le_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

/// Pure-Rust bounded PKZIP reader that extracts only allowlisted diagnostic text entries.
fn extract_diag_zip_text_entries(
    zip_bytes: &[u8],
) -> Result<std::collections::HashMap<String, String>, String> {
    use std::io::Read;

    if zip_bytes.len() > kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES {
        return Err(format!(
            "diag_export_too_large: archive exceeds {} bytes",
            kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES
        ));
    }
    if zip_bytes.len() < 22 {
        return Err("diag_export_invalid_zip: archive too short".to_owned());
    }

    let search_start = zip_bytes.len().saturating_sub(65_557);
    let mut eocd_pos: Option<usize> = None;
    for i in (search_start..=zip_bytes.len() - 22).rev() {
        if read_le_u32(zip_bytes, i) == Some(0x0605_4B50) {
            eocd_pos = Some(i);
            break;
        }
    }
    let eocd = eocd_pos.ok_or_else(|| "diag_export_invalid_zip: missing EOCD".to_owned())?;
    let total_entries = read_le_u16(zip_bytes, eocd + 10)
        .ok_or_else(|| "diag_export_invalid_zip: truncated EOCD".to_owned())?
        as usize;
    let cd_size = read_le_u32(zip_bytes, eocd + 12)
        .ok_or_else(|| "diag_export_invalid_zip: truncated EOCD".to_owned())?
        as usize;
    let cd_offset = read_le_u32(zip_bytes, eocd + 16)
        .ok_or_else(|| "diag_export_invalid_zip: truncated EOCD".to_owned())?
        as usize;

    if total_entries > MAX_REMOTE_DIAG_ZIP_ENTRIES {
        return Err("diag_export_invalid_zip: too many archive entries".to_owned());
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .filter(|&end| end <= zip_bytes.len())
        .ok_or_else(|| "diag_export_invalid_zip: central directory out of bounds".to_owned())?;

    let mut out = std::collections::HashMap::new();
    let mut cursor = cd_offset;
    for _ in 0..total_entries {
        if cursor + 46 > cd_end || read_le_u32(zip_bytes, cursor) != Some(0x0201_4B50) {
            return Err("diag_export_invalid_zip: invalid central directory header".to_owned());
        }
        let method = read_le_u16(zip_bytes, cursor + 10).unwrap_or(u16::MAX);
        let comp_size = read_le_u32(zip_bytes, cursor + 20).unwrap_or(0) as usize;
        let name_len = read_le_u16(zip_bytes, cursor + 28).unwrap_or(0) as usize;
        let extra_len = read_le_u16(zip_bytes, cursor + 30).unwrap_or(0) as usize;
        let comment_len = read_le_u16(zip_bytes, cursor + 32).unwrap_or(0) as usize;
        let local_offset = read_le_u32(zip_bytes, cursor + 42).unwrap_or(0) as usize;

        let name_start = cursor + 46;
        let name_end = name_start
            .checked_add(name_len)
            .filter(|&e| e <= cd_end)
            .ok_or_else(|| "diag_export_invalid_zip: entry name out of bounds".to_owned())?;
        let next_cursor = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .filter(|&e| e <= cd_end)
            .ok_or_else(|| "diag_export_invalid_zip: central entry out of bounds".to_owned())?;
        let name = std::str::from_utf8(&zip_bytes[name_start..name_end])
            .unwrap_or("")
            .to_owned();
        cursor = next_cursor;

        if !matches!(
            name.as_str(),
            "diagnostic.log"
                | "warnings-errors.log"
                | "environment.json"
                | "diagnostic-disk-tail.log"
                | "prelogin-diag-tail.log"
        ) {
            continue;
        }
        if local_offset + 30 > zip_bytes.len()
            || read_le_u32(zip_bytes, local_offset) != Some(0x0403_4B50)
        {
            return Err("diag_export_invalid_zip: invalid local file header".to_owned());
        }
        let local_name_len = read_le_u16(zip_bytes, local_offset + 26).unwrap_or(0) as usize;
        let local_extra_len = read_le_u16(zip_bytes, local_offset + 28).unwrap_or(0) as usize;
        let data_start = local_offset
            .checked_add(30)
            .and_then(|v| v.checked_add(local_name_len))
            .and_then(|v| v.checked_add(local_extra_len))
            .ok_or_else(|| "diag_export_invalid_zip: local data offset overflow".to_owned())?;
        let data_end = data_start
            .checked_add(comp_size)
            .filter(|&e| e <= zip_bytes.len())
            .ok_or_else(|| "diag_export_invalid_zip: local data out of bounds".to_owned())?;
        let comp_slice = &zip_bytes[data_start..data_end];

        let raw_bytes = match method {
            0 => {
                let take_len = comp_slice.len().min(MAX_REMOTE_DIAG_ENTRY_BYTES as usize);
                comp_slice[..take_len].to_vec()
            }
            8 => {
                let mut decoder = flate2::read::DeflateDecoder::new(comp_slice);
                let mut buf = Vec::new();
                decoder
                    .by_ref()
                    .take(MAX_REMOTE_DIAG_ENTRY_BYTES)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("diag_export_invalid_zip: deflate decode failed: {e}"))?;
                buf
            }
            _ => continue,
        };
        out.insert(name, String::from_utf8_lossy(&raw_bytes).into_owned());
    }
    Ok(out)
}

fn keep_tail_chars(input: &str, max_chars: usize) -> String {
    let char_count = input.chars().count();
    if char_count <= max_chars {
        return input.to_owned();
    }
    let skip = char_count - max_chars;
    input.chars().skip(skip).collect()
}

pub(crate) fn summarize_remote_host_diag_zip(
    host_id: &str,
    bundle: &kuku_remote::server::RemoteDiagLogsBundle,
    max_lines: usize,
) -> Result<RemoteHostDiagnosticLogSummary, String> {
    let entries = extract_diag_zip_text_entries(&bundle.zip_bytes)?;
    let env_json: Option<serde_json::Value> = entries
        .get("environment.json")
        .and_then(|s| serde_json::from_str(s).ok());

    let primary_raw = entries
        .get("diagnostic.log")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            entries
                .get("diagnostic-disk-tail.log")
                .map(String::as_str)
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| entries.get("warnings-errors.log").map(String::as_str))
        .unwrap_or("");

    let line_cap = max_lines.clamp(20, 400);
    let non_empty_lines: Vec<&str> = primary_raw
        .lines()
        .filter(|l| !l.trim().is_empty())
        .collect();
    let tail_start = non_empty_lines.len().saturating_sub(line_cap);
    let joined_tail = non_empty_lines[tail_start..].join("\n");
    let scrubbed = kuku_proto::scrub_diagnostic_upload_text(joined_tail.trim());

    const PRELOGIN_TAIL_HEADER: &str = "\n\n--- prelogin-diag-tail.log ---\n";
    const MAX_PRELOGIN_TAIL_LINES: usize = 60;
    const MAX_PRELOGIN_TAIL_CHARS: usize = 6_000;
    let prelogin_section = entries
        .get("prelogin-diag-tail.log")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .and_then(|raw| {
            let pre_lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
            let pre_start = pre_lines.len().saturating_sub(MAX_PRELOGIN_TAIL_LINES);
            let pre_joined = pre_lines[pre_start..].join("\n");
            let pre_scrubbed = kuku_proto::scrub_diagnostic_upload_text(pre_joined.trim());
            let pre_tail = keep_tail_chars(&pre_scrubbed, MAX_PRELOGIN_TAIL_CHARS);
            (!pre_tail.trim().is_empty()).then(|| format!("{PRELOGIN_TAIL_HEADER}{pre_tail}"))
        });

    let log_text = if let Some(section) = prelogin_section {
        let primary_budget =
            MAX_REMOTE_DIAG_SUMMARY_CHARS.saturating_sub(section.chars().count());
        let primary_tail = keep_tail_chars(&scrubbed, primary_budget);
        if primary_tail.is_empty() {
            keep_tail_chars(section.trim_start(), MAX_REMOTE_DIAG_SUMMARY_CHARS)
        } else {
            format!("{primary_tail}{section}")
        }
    } else {
        keep_tail_chars(&scrubbed, MAX_REMOTE_DIAG_SUMMARY_CHARS)
    };

    let fallback_total = non_empty_lines.len();
    let fallback_alerts = non_empty_lines
        .iter()
        .filter(|l| l.contains("[WARN]") || l.contains("[ERROR]"))
        .count();

    let total_lines = env_json
        .as_ref()
        .and_then(|v| v.get("total_lines").and_then(|n| n.as_u64()))
        .map(|n| n as usize)
        .unwrap_or(fallback_total);
    let warn_error_count = env_json
        .as_ref()
        .and_then(|v| v.get("warn_error_count").and_then(|n| n.as_u64()))
        .map(|n| n as usize)
        .unwrap_or(fallback_alerts);

    let pick_meta = |primary: &str, env_key: &str| -> String {
        let trimmed = primary.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
        env_json
            .as_ref()
            .and_then(|v| v.get(env_key).and_then(|s| s.as_str()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown")
            .to_owned()
    };

    Ok(RemoteHostDiagnosticLogSummary {
        host_id: host_id.to_owned(),
        host_version: pick_meta(&bundle.host_version, "version"),
        host_os: pick_meta(&bundle.host_os, "os"),
        host_arch: pick_meta(&bundle.host_arch, "arch"),
        total_lines,
        warn_error_count,
        log_text,
    })
}

/// Fetches a redacted diagnostic log summary from a currently connected remote host for opt-in
/// attachment inside the feedback / follow-up UI (`#82`, Decision 2B).
pub async fn fetch_remote_host_diagnostic_log_summary(
    state: &RemoteAppState,
    host_id: &str,
    max_lines: Option<usize>,
) -> Result<RemoteHostDiagnosticLogSummary, String> {
    let client = crate::get_client(state, host_id)?;
    let bundle = client.export_remote_diagnostic_logs(false).await?;
    summarize_remote_host_diag_zip(host_id, &bundle, max_lines.unwrap_or(250))
}

pub fn get_ui_preferences(state: &RemoteAppState) -> crate::UiPreferencesView {
    state
        .ui_preferences
        .read()
        .map(|g| g.clone())
        .unwrap_or_else(|_| crate::load_ui_preferences(&state.data_dir))
}

fn sync_ui_patch_to_prefs_v2_ram(
    state: &RemoteAppState,
    patch: &crate::UiPreferencesPatch<'_>,
    saved: &crate::UiPreferencesView,
) {
    if patch.language.is_some()
        && let Some(ref lang) = saved.language
    {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "language",
            serde_json::json!(lang),
        );
    }
    if patch.theme.is_some()
        && let Some(ref th) = saved.theme
    {
        crate::piv_auth::set_sync_pref_field_in_ram(state, "theme", serde_json::json!(th));
    }
    if patch.prefer_official_relay_only.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "prefer_official_relay_only",
            serde_json::json!(saved.prefer_official_relay_only),
        );
    }
    if patch.keep_connection_on_stage_exit.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "keep_connection_on_stage_exit",
            serde_json::json!(saved.keep_connection_on_stage_exit),
        );
    }
    if patch.mobile_auto_pip_on_background.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "mobile_auto_pip_on_background",
            serde_json::json!(saved.mobile_auto_pip_on_background),
        );
    }
    if patch.preferred_self_hosted_relay_id.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "preferred_self_hosted_relay_id",
            serde_json::json!(saved.preferred_self_hosted_relay_id),
        );
    }
    if patch.preferred_official_relay_id.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "preferred_official_relay_id",
            serde_json::json!(saved.preferred_official_relay_id),
        );
    }
    if patch.relay_sync_enabled.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "relay_sync_enabled",
            serde_json::json!(saved.relay_sync_enabled),
        );
    }
    if patch.relay_sync_include_keys.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "relay_sync_include_keys",
            serde_json::json!(saved.relay_sync_include_keys),
        );
    }
    if patch.boss_key_enabled.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "boss_key_enabled",
            serde_json::json!(saved.boss_key_enabled),
        );
    }
    if patch.boss_key_shortcut.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "boss_key_shortcut",
            serde_json::json!(saved.boss_key_shortcut),
        );
    }
    if patch.boss_key_mute_audio.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "boss_key_mute_audio",
            serde_json::json!(saved.boss_key_mute_audio),
        );
    }
    if patch.boss_key_hide_tray.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "boss_key_hide_tray",
            serde_json::json!(saved.boss_key_hide_tray),
        );
    }
    if patch.connection_route_mode.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "connection_route_mode",
            serde_json::json!(saved.connection_route_mode),
        );
    }
    if patch.relay_transport_mode.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "relay_transport_mode",
            serde_json::json!(saved.relay_transport_mode),
        );
    }
    if patch.relay_disable_dscp.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "relay_disable_dscp",
            serde_json::json!(saved.relay_disable_dscp),
        );
    }
    if patch.direct_encryption_mode.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "direct_encryption_mode",
            serde_json::json!(saved.direct_encryption_mode),
        );
    }
    if patch.allow_wan_p2p_unencrypted.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "allow_wan_p2p_unencrypted",
            serde_json::json!(saved.allow_wan_p2p_unencrypted),
        );
    }
    if patch.host_min_direct_encryption_mode.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "host_min_direct_encryption_mode",
            serde_json::json!(saved.host_min_direct_encryption_mode),
        );
    }
    if patch.lite_hide_to_tray.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "lite_hide_to_tray",
            serde_json::json!(saved.lite_hide_to_tray),
        );
    }
    if patch.hide_dock_when_in_tray.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "hide_dock_when_in_tray",
            serde_json::json!(saved.hide_dock_when_in_tray),
        );
    }
    if patch.clipboard_file_sync_enabled.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "clipboard_file_sync_enabled",
            serde_json::json!(saved.clipboard_file_sync_enabled),
        );
    }
    if patch.experimental_hybrid_gfx.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "experimental_hybrid_gfx",
            serde_json::json!(saved.experimental_hybrid_gfx),
        );
    }
    if patch.hybrid_gfx_max_patch_kbps.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "hybrid_gfx_max_patch_kbps",
            serde_json::json!(saved.hybrid_gfx_max_patch_kbps),
        );
    }
    if patch.auto_update_enabled.is_some() {
        crate::piv_auth::set_sync_pref_field_in_ram(
            state,
            "auto_update_enabled",
            serde_json::json!(saved.auto_update_enabled),
        );
    }
}

pub fn sync_ui_preferences_patch(
    patch: crate::UiPreferencesPatch<'_>,
    state: &RemoteAppState,
) -> crate::UiPreferencesView {
    let saved = if let Ok(mut guard) = state.ui_preferences.write() {
        crate::apply_ui_preferences_patch(&mut guard, &patch);
        guard.clone()
    } else {
        crate::save_ui_preferences_patch(&state.data_dir, &patch)
    };
    sync_ui_patch_to_prefs_v2_ram(state, &patch, &saved);
    if kuku_remote::portable::is_portable_mode() {
        if !kuku_remote::portable::is_read_only_portable() {
            crate::persist_portable_public_ui_prefs(&state.data_dir, &saved);
            let _ = crate::piv_auth::persist_portable_vault_if_writable(state);
        }
    } else {
        let _ = crate::save_ui_preferences_patch(&state.data_dir, &patch);
    }
    state.ui_port().emit_json(
        "kuku-ui-preferences-updated",
        serde_json::to_value(&saved).unwrap_or_default(),
    );
    if patch.preferred_self_hosted_relay_id.is_some() {
        reconfigure_private_cloud_standby(state);
    }
    saved
}

#[allow(clippy::too_many_arguments)]
pub fn sync_ui_preferences(
    language: Option<String>,
    theme: Option<String>,
    prefer_official_relay_only: Option<bool>,
    keep_connection_on_stage_exit: Option<bool>,
    mobile_auto_pip_on_background: Option<bool>,
    preferred_self_hosted_relay_id: Option<String>,
    relay_sync_enabled: Option<bool>,
    relay_sync_include_keys: Option<bool>,
    state: &RemoteAppState,
) -> crate::UiPreferencesView {
    sync_ui_preferences_patch(
        crate::UiPreferencesPatch {
            language: language.as_deref(),
            theme: theme.as_deref(),
            prefer_official_relay_only,
            keep_connection_on_stage_exit,
            mobile_auto_pip_on_background,
            preferred_self_hosted_relay_id: preferred_self_hosted_relay_id.as_deref(),
            relay_sync_enabled,
            relay_sync_include_keys,
            ..Default::default()
        },
        state,
    )
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkProxySettingsView {
    pub mode: kuku_remote::system_proxy::NetworkProxyMode,
    pub custom_url: String,
    pub control_plane_only: bool,
    pub bypass_hosts: String,
    pub detected_system_proxy: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkProxyTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub http_status: Option<u16>,
    pub connect_tunnel_ok: Option<bool>,
    pub effective_proxy_display: Option<String>,
    pub error: Option<String>,
}

pub(crate) fn format_detected_proxy_display(
    cfg: &kuku_remote::system_proxy::OsHttpProxyConfig,
) -> Option<String> {
    let raw = cfg.https_proxy.as_deref().or(cfg.http_proxy.as_deref())?;
    let redacted = kuku_remote::system_proxy::redact_proxy_url(raw);
    (!redacted.is_empty()).then_some(redacted)
}

fn sanitize_proxy_error(raw_err: &str, custom_url: &str) -> String {
    let mut out = raw_err.to_owned();
    let trimmed = custom_url.trim();
    if !trimmed.is_empty() {
        let redacted = kuku_remote::system_proxy::redact_proxy_url(trimmed);
        if redacted != trimmed {
            out = out.replace(trimmed, &redacted);
        }
        if let Ok(parsed) = reqwest::Url::parse(trimmed) {
            if let Some(pass) = parsed.password()
                && !pass.is_empty()
            {
                out = out.replace(pass, "***");
            }
            let user = parsed.username();
            if !user.is_empty() {
                let user_prefix = format!("{user}:");
                if out.contains(&user_prefix) {
                    out = out.replace(&user_prefix, "***:");
                }
            }
        }
    }
    out
}

pub fn get_network_proxy_settings(state: &RemoteAppState) -> NetworkProxySettingsView {
    let settings = state
        .network_proxy
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();
    let os_snapshot = kuku_remote::system_proxy::detect_os_http_proxy_snapshot();
    NetworkProxySettingsView {
        mode: settings.mode,
        custom_url: settings.custom_url,
        control_plane_only: settings.control_plane_only,
        bypass_hosts: settings.bypass_hosts,
        detected_system_proxy: format_detected_proxy_display(&os_snapshot),
    }
}

pub fn set_network_proxy_settings(
    mode: kuku_remote::system_proxy::NetworkProxyMode,
    custom_url: String,
    control_plane_only: bool,
    bypass_hosts: String,
    state: &RemoteAppState,
) -> Result<NetworkProxySettingsView, String> {
    let trimmed_custom = custom_url.trim().to_owned();
    let normalized_custom = match mode {
        kuku_remote::system_proxy::NetworkProxyMode::Custom => {
            kuku_remote::system_proxy::validate_custom_proxy_url(&trimmed_custom)?
        }
        kuku_remote::system_proxy::NetworkProxyMode::System
        | kuku_remote::system_proxy::NetworkProxyMode::Direct => {
            if trimmed_custom.is_empty() {
                String::new()
            } else {
                kuku_remote::system_proxy::normalize_http_proxy_url(&trimmed_custom)
                    .unwrap_or(trimmed_custom)
            }
        }
    };
    let settings = kuku_remote::system_proxy::NetworkProxySettings {
        mode,
        custom_url: normalized_custom,
        control_plane_only,
        bypass_hosts: bypass_hosts.trim().to_owned(),
    };

    if let Ok(mut g) = state.network_proxy.write() {
        *g = settings.clone();
    }
    crate::piv_auth::record_network_proxy_updated_now(state);
    if kuku_remote::portable::is_portable_mode() {
        crate::piv_auth::persist_portable_vault_if_writable(state)?;
    } else {
        kuku_remote::vault::save_network_proxy_settings(&state.data_dir, &settings)?;
    }
    kuku_remote::system_proxy::set_user_proxy_override(settings.clone());
    kuku_remote::ws::clear_tun_ws_route_preferences();
    kuku_remote::reset_network_transports();
    state.cloud.reconnect_now();

    let redacted_custom = kuku_remote::system_proxy::redact_proxy_url(&settings.custom_url);
    tracing::info!(
        mode = ?settings.mode,
        custom_proxy = %redacted_custom,
        control_plane_only = settings.control_plane_only,
        bypass_hosts_len = settings.bypass_hosts.len(),
        "updated in-app network proxy settings"
    );

    let os_snapshot = kuku_remote::system_proxy::detect_os_http_proxy_snapshot();
    let view = NetworkProxySettingsView {
        mode: settings.mode,
        custom_url: settings.custom_url,
        control_plane_only: settings.control_plane_only,
        bypass_hosts: settings.bypass_hosts,
        detected_system_proxy: format_detected_proxy_display(&os_snapshot),
    };
    state.ui_port().emit_json(
        "kuku-network-proxy-updated",
        serde_json::to_value(&view).unwrap_or_default(),
    );
    Ok(view)
}

pub async fn test_network_proxy(
    mode: kuku_remote::system_proxy::NetworkProxyMode,
    custom_url: String,
    control_plane_only: bool,
    bypass_hosts: String,
    state: &RemoteAppState,
) -> Result<NetworkProxyTestResult, String> {
    let cloud_base = active_cloud_base_url(state);
    Box::pin(test_network_proxy_inner(
        mode,
        custom_url,
        control_plane_only,
        bypass_hosts,
        cloud_base,
    ))
    .await
}

async fn test_network_proxy_inner(
    mode: kuku_remote::system_proxy::NetworkProxyMode,
    custom_url: String,
    control_plane_only: bool,
    bypass_hosts: String,
    cloud_base: String,
) -> Result<NetworkProxyTestResult, String> {
    let draft = kuku_remote::system_proxy::NetworkProxySettings {
        mode,
        custom_url: custom_url.trim().to_owned(),
        control_plane_only,
        bypass_hosts: bypass_hosts.trim().to_owned(),
    };
    let proxy_cfg = match kuku_remote::system_proxy::build_http_proxy_config_from_settings(&draft) {
        Ok(cfg) => cfg,
        Err(err) => {
            return Ok(NetworkProxyTestResult {
                ok: false,
                latency_ms: 0,
                http_status: None,
                connect_tunnel_ok: None,
                effective_proxy_display: None,
                error: Some(err),
            });
        }
    };

    let effective_proxy_display = format_detected_proxy_display(&proxy_cfg);
    let clean_base = cloud_base.trim().trim_end_matches('/');
    let health_url = format!("{clean_base}/healthz");
    let parsed_health = reqwest::Url::parse(&health_url)
        .map_err(|e| format!("invalid cloud base URL for proxy test: {e}"))?;

    let tls = kuku_remote::rustls_http_client_config()
        .map_err(|e| format!("failed to initialize TLS root certs: {e}"))?;
    let proxy_cfg_for_client = proxy_cfg.clone();
    let mut builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .connect_timeout(std::time::Duration::from_secs(6))
        .timeout(std::time::Duration::from_secs(8))
        .tcp_nodelay(true)
        .user_agent(concat!("KuKuRemote/", env!("CARGO_PKG_VERSION")));
    if proxy_cfg.is_empty() {
        builder = builder.no_proxy();
    } else {
        builder = builder.proxy(reqwest::Proxy::custom(move |url| {
            kuku_remote::system_proxy::resolve_http_proxy_for_url_with_config(
                &proxy_cfg_for_client,
                url,
            )
        }));
    }
    let client = builder
        .build()
        .map_err(|e| format!("failed to build proxy test HTTP client: {e}"))?;

    let started = std::time::Instant::now();
    let http_res = client.get(&health_url).send().await;
    let latency_ms = started.elapsed().as_millis() as u64;

    let (http_status, http_ok, mut err_msg) = match http_res {
        Ok(resp) => {
            let code = resp.status().as_u16();
            if resp.status().is_success() {
                (Some(code), true, None)
            } else {
                (Some(code), false, Some(format!("Cloud /healthz returned HTTP {code}")))
            }
        }
        Err(err) => {
            let formatted = kuku_remote::cloud::format_reqwest_error(&err);
            let sanitized = sanitize_proxy_error(&formatted, &draft.custom_url);
            (None, false, Some(sanitized))
        }
    };

    let mut connect_tunnel_ok: Option<bool> = None;
    if !proxy_cfg.is_empty()
        && let Some(cloud_host) = parsed_health.host_str()
    {
        let is_tls = parsed_health.scheme().eq_ignore_ascii_case("https");
        let cloud_port = parsed_health
            .port_or_known_default()
            .unwrap_or(if is_tls { 443 } else { 80 });
        if let Some((proxy_host, proxy_port, proxy_auth)) =
            kuku_remote::system_proxy::resolve_connect_proxy_for_host_with_config(
                &proxy_cfg,
                cloud_host,
                cloud_port,
                is_tls,
            )
        {
            match kuku_remote::ws::connect_via_http_proxy(
                &proxy_host,
                proxy_port,
                proxy_auth.as_deref(),
                cloud_host,
                cloud_port,
                std::time::Duration::from_secs(6),
            )
            .await
            {
                Ok(_) => {
                    connect_tunnel_ok = Some(true);
                }
                Err(ce) => {
                    connect_tunnel_ok = Some(false);
                    if err_msg.is_none() {
                        err_msg = Some(format!(
                            "HTTP CONNECT tunnel failed: {}",
                            sanitize_proxy_error(&ce.to_string(), &draft.custom_url)
                        ));
                    }
                }
            }
        }
    }

    let ok = http_ok && connect_tunnel_ok.unwrap_or(true);
    Ok(NetworkProxyTestResult {
        ok,
        latency_ms,
        http_status,
        connect_tunnel_ok,
        effective_proxy_display,
        error: err_msg,
    })
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WakeRemoteDeviceResult {
    pub target_device_id: String,
    pub normalized_macs: Vec<String>,
    pub local_packets_sent: usize,
    pub peer_forwarded_count: usize,
    pub dispatched_peer_ids: Vec<String>,
    pub cloud_error: Option<String>,
    #[serde(default)]
    pub tun_active: bool,
}

pub async fn wake_remote_device(
    state: &RemoteAppState,
    device_id: String,
    macs: Option<Vec<String>>,
    broadcast_addrs: Option<Vec<String>>,
) -> Result<WakeRemoteDeviceResult, String> {
    let clean_device_id = device_id.trim().to_owned();
    if clean_device_id.is_empty() {
        return Err("target device_id is required".into());
    }

    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut target_node = live_cloud_mesh_nodes_snapshot(state)
        .and_then(|nodes| nodes.into_iter().find(|n| n.device_id == clean_device_id));
    #[cfg(feature = "cloud")]
    if target_node.is_none()
        && let Some(nodes) = list_cloud_mesh_nodes(state).await.ok()
    {
        target_node = nodes.into_iter().find(|n| n.device_id == clean_device_id);
    }

    let custom_macs = kuku_proto::cloud::normalize_wol_mac_list(&macs.unwrap_or_default());
    let custom_bcasts =
        kuku_proto::cloud::normalize_wol_broadcast_addrs(&broadcast_addrs.unwrap_or_default());

    let mut merged_raw_macs = custom_macs.clone();
    let mut merged_raw_bcasts = custom_bcasts.clone();
    let mut hint_lan_addrs = Vec::new();
    if let Some(node) = target_node {
        if node.wol_enabled {
            merged_raw_macs.extend(node.wol_macs);
            merged_raw_bcasts.extend(node.wol_broadcast_addrs);
        }
        hint_lan_addrs = node.lan_addrs;
    }

    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut normalized_macs = kuku_proto::cloud::normalize_wol_mac_list(&merged_raw_macs);
    let merged_bcasts = kuku_proto::cloud::normalize_wol_broadcast_addrs(&merged_raw_bcasts);

    let (local_packets_sent, local_destinations, tun_active) = if !normalized_macs.is_empty() {
        let macs_for_local = normalized_macs.clone();
        let bcasts_for_local = merged_bcasts.clone();
        let lan_for_local = hint_lan_addrs.clone();
        tokio::task::spawn_blocking(move || {
            let tun_active = kuku_remote::discovery::is_any_tun_adapter_active();
            let report = kuku_remote::discovery::send_wol_magic_packets(
                &macs_for_local,
                &bcasts_for_local,
                &lan_for_local,
            );
            (report.packets_sent, report.destinations, tun_active)
        })
        .await
        .unwrap_or_else(|_| (0, Vec::new(), false))
    } else {
        (
            0,
            Vec::new(),
            kuku_remote::discovery::is_any_tun_adapter_active(),
        )
    };

    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut peer_forwarded_count = 0usize;
    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut dispatched_peer_ids = Vec::new();
    #[cfg_attr(not(feature = "cloud"), allow(unused_mut))]
    let mut cloud_error: Option<String> = None;

    #[cfg(not(feature = "cloud"))]
    {
        let _ = (&custom_macs, &custom_bcasts);
    }
    #[cfg(feature = "cloud")]
    {
        let (acc_url_opt, acc_tok_opt, acc_dev_id) = state
            .account
            .read()
            .map(|a| (a.cloud_url.clone(), a.access_token.clone(), a.device_id.clone()))
            .unwrap_or((None, None, String::new()));
        let cloud_creds = match (
            acc_url_opt.filter(|s| !s.trim().is_empty()),
            acc_tok_opt.filter(|s| !s.trim().is_empty()),
        ) {
            (Some(url), Some(tok)) => {
                let did = if acc_dev_id.trim().is_empty() {
                    state.device_id.clone()
                } else {
                    acc_dev_id
                };
                Some((url, tok, did))
            }
            _ => kuku_remote::load_cloud_session(&state.data_dir)
                .filter(|s| !s.cloud_base_url.trim().is_empty() && !s.access_token.trim().is_empty())
                .map(|s| (s.cloud_base_url, s.access_token, state.device_id.clone())),
        };

        if let Some((cloud_url, access_token, controller_did)) = cloud_creds {
            let req = kuku_proto::cloud::WakeOnLanHttpRequest {
                macs: custom_macs,
                broadcast_addrs: custom_bcasts,
                controller_device_id: Some(controller_did),
            };
            match CloudClient::new(&cloud_url)
                .wake_mesh_node(&access_token, &clean_device_id, &req)
                .await
            {
                Ok(resp) => {
                    peer_forwarded_count = resp.dispatched_peer_count;
                    dispatched_peer_ids = resp.dispatched_peer_ids;
                    if !resp.normalized_macs.is_empty() {
                        let mut combined = normalized_macs;
                        combined.extend(resp.normalized_macs);
                        normalized_macs = kuku_proto::cloud::normalize_wol_mac_list(&combined);
                    }
                }
                Err(err) => {
                    cloud_error = Some(err);
                }
            }
        }
    }

    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "net.wol",
        &format!(
            "wake_remote_device target_host_id={} mac_count={} local_packets_sent={} destinations={:?} peer_forwarded_count={} tun_active={}",
            clean_device_id,
            normalized_macs.len(),
            local_packets_sent,
            local_destinations,
            peer_forwarded_count,
            tun_active,
        ),
    );

    if local_packets_sent == 0
        && peer_forwarded_count == 0
        && normalized_macs.is_empty()
        && let Some(err) = cloud_error
    {
        return Err(err);
    }

    Ok(WakeRemoteDeviceResult {
        target_device_id: clean_device_id,
        normalized_macs,
        local_packets_sent,
        peer_forwarded_count,
        dispatched_peer_ids,
        cloud_error,
        tun_active,
    })
}

pub async fn inspect_local_wol_readiness(
    selected_macs: Option<Vec<String>>,
    state: &RemoteAppState,
) -> Result<kuku_remote::wol::LocalWolReadinessReport, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (selected_macs, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        let effective_selected = match selected_macs {
            Some(v) => v,
            None => state.agent_backend.status_view().wol_selected_macs,
        };
        tokio::task::spawn_blocking(move || {
            kuku_remote::wol::inspect_local_wol_readiness(&effective_selected)
        })
        .await
        .map_err(|e| format!("failed to inspect local WoL readiness: {e}"))
    }
}

pub async fn apply_local_wol_os_setup(
    adapter_ids: Vec<String>,
    disable_fast_startup: bool,
    state: &RemoteAppState,
) -> Result<kuku_remote::wol::LocalWolOsSetupResult, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (adapter_ids, disable_fast_startup, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        let _ = state;
        tokio::task::spawn_blocking(move || {
            kuku_remote::wol::apply_local_wol_os_setup(&adapter_ids, disable_fast_startup)
        })
        .await
        .map_err(|e| format!("failed to apply local WoL OS setup: {e}"))
    }
}

pub async fn verify_local_wol_availability(
    selected_macs: Vec<String>,
    broadcast_addrs: Option<Vec<String>>,
    state: &RemoteAppState,
) -> Result<kuku_remote::wol::LocalWolVerifyResult, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (selected_macs, broadcast_addrs, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        let self_id = state.device_id.clone();
        let online_lan_peer_count = live_cloud_mesh_nodes_snapshot(state)
            .map(|nodes| {
                nodes
                    .into_iter()
                    .filter(|n| {
                        n.online
                            && n.device_id != self_id
                            && !n.lan_addrs.is_empty()
                    })
                    .count()
            })
            .unwrap_or(0);
        let custom_bcasts = broadcast_addrs.unwrap_or_default();
        let res = tokio::task::spawn_blocking(move || {
            kuku_remote::wol::verify_local_wol_availability(
                &selected_macs,
                &custom_bcasts,
                online_lan_peer_count,
            )
        })
        .await
        .map_err(|e| format!("failed to verify local WoL availability: {e}"))?;

        if res.ok {
            state.agent_backend.record_wol_verification(
                res.verified_at_ms,
                res.verified_macs.clone(),
                res.broadcast_addrs.clone(),
                res.readiness.os_ready,
            );
        } else {
            state.agent_backend.record_wol_verification(
                0,
                Vec::new(),
                Vec::new(),
                false,
            );
            sync_cloud_mesh_registration_inner(state);
        }
        Ok(res)
    }
}

/// Rejects outbound control connections targeting a device that is currently
/// controlling this host (preventing A -> B -> A circular control deadlocks).
pub fn ensure_not_circular_control_target(
    state: &RemoteAppState,
    target_id_or_code: &str,
) -> Result<(), String> {
    #[cfg(feature = "role-agent")]
    {
        if let Some(sess) = state
            .agent_backend
            .is_active_controller_device_id(target_id_or_code)
        {
            let name = {
                let trimmed = sess.client_name.trim();
                if trimmed.is_empty() {
                    sess.client_device_id
                        .as_deref()
                        .unwrap_or(target_id_or_code.trim())
                } else {
                    trimmed
                }
            };
            return Err(format!(
                "circular_control_forbidden: 不能反向控制当前正在控制本机的设备（{name}）"
            ));
        }
        Ok(())
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (state, target_id_or_code);
        Ok(())
    }
}

pub async fn set_agent_wol_config(
    enabled: bool,
    selected_macs: Vec<String>,
    broadcast_addrs: Vec<String>,
    bios_confirmed: bool,
    state: &RemoteAppState,
) -> Result<AgentHostStatusView, String> {
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (enabled, selected_macs, broadcast_addrs, bios_confirmed, state);
        Err("agent host role is not enabled in this edition".into())
    }
    #[cfg(feature = "role-agent")]
    {
        state.agent_backend.set_wol_config(
            enabled,
            selected_macs,
            broadcast_addrs,
            bios_confirmed,
        )?;
        sync_cloud_mesh_registration_inner(state);
        Ok(state.agent_backend.status_view())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        LinuxInstallKind, check_lite_inplace_update_supported, detect_linux_install_kind_with,
        is_linux_core_patch_eligible, linux_update_platform_slot_for_arch_and_kind,
        lite_platform_slot_for_base, update_platform_slot_for, update_platform_slot_for_linux_kind,
    };

    #[test]
    fn desktop_update_platform_slots_map_full_and_lite_editions() {
        assert_eq!(update_platform_slot_for("windows", "x86_64", false), "win-x64");
        assert_eq!(update_platform_slot_for("windows", "x86_64", true), "win-x64-lite");

        assert_eq!(update_platform_slot_for("macos", "aarch64", false), "darwin-arm64");
        assert_eq!(update_platform_slot_for("macos", "aarch64", true), "darwin-arm64-lite");
        assert_eq!(update_platform_slot_for("macos", "x86_64", false), "darwin-x64");
        assert_eq!(update_platform_slot_for("macos", "x86_64", true), "darwin-x64-lite");

        assert_eq!(update_platform_slot_for("linux", "x86_64", false), "linux-x64");
        assert_eq!(update_platform_slot_for("linux", "x86_64", true), "linux-x64-lite");
        assert_eq!(update_platform_slot_for("linux", "aarch64", false), "linux-arm64");
        assert_eq!(update_platform_slot_for("linux", "aarch64", true), "linux-arm64-lite");

        assert_eq!(lite_platform_slot_for_base("ios"), "ios");
        assert_eq!(lite_platform_slot_for_base("android-full"), "android-full");

        assert!(check_lite_inplace_update_supported(false).is_ok());
        assert!(check_lite_inplace_update_supported(true).is_err());
    }

    #[test]
    fn linux_install_kind_maps_slots_and_core_patch_eligibility() {
        use std::path::Path;
        assert_eq!(
            detect_linux_install_kind_with(
                Some("/home/u/KuKu.AppImage"),
                Some(Path::new("/usr/bin/kuku-remote-app")),
                |_| true
            ),
            LinuxInstallKind::AppImage
        );
        assert_eq!(
            detect_linux_install_kind_with(
                Some("  "),
                Some(Path::new("/usr/bin/kuku-remote-app")),
                |_| false
            ),
            LinuxInstallKind::DebPackage
        );
        assert_eq!(
            detect_linux_install_kind_with(
                None,
                Some(Path::new("/opt/kuku/kuku-remote-app")),
                |_| true
            ),
            LinuxInstallKind::DebPackage
        );
        assert_eq!(
            detect_linux_install_kind_with(
                None,
                Some(Path::new("/home/u/bin/kuku-remote-app")),
                |_| false
            ),
            LinuxInstallKind::StandaloneBinary
        );

        assert_eq!(
            linux_update_platform_slot_for_arch_and_kind("x86_64", LinuxInstallKind::DebPackage),
            "linux-deb"
        );
        assert_eq!(
            linux_update_platform_slot_for_arch_and_kind("aarch64", LinuxInstallKind::DebPackage),
            "linux-arm64-deb"
        );
        assert_eq!(
            linux_update_platform_slot_for_arch_and_kind("x86_64", LinuxInstallKind::AppImage),
            "linux-x64"
        );
        assert_eq!(
            linux_update_platform_slot_for_arch_and_kind("aarch64", LinuxInstallKind::StandaloneBinary),
            "linux-arm64"
        );
        assert_eq!(
            update_platform_slot_for_linux_kind(
                "linux",
                "x86_64",
                false,
                LinuxInstallKind::DebPackage
            ),
            "linux-deb"
        );
        assert_eq!(
            update_platform_slot_for_linux_kind(
                "linux",
                "aarch64",
                false,
                LinuxInstallKind::DebPackage
            ),
            "linux-arm64-deb"
        );
        assert_eq!(
            update_platform_slot_for_linux_kind(
                "linux",
                "x86_64",
                true,
                LinuxInstallKind::DebPackage
            ),
            "linux-x64-lite"
        );

        assert!(is_linux_core_patch_eligible(LinuxInstallKind::AppImage));
        assert!(is_linux_core_patch_eligible(LinuxInstallKind::StandaloneBinary));
        assert!(!is_linux_core_patch_eligible(LinuxInstallKind::DebPackage));
    }

    #[tokio::test]
    async fn probe_relay_nodes_rtt_handles_dedup_and_unreachable_endpoints() {
        let out = super::probe_relay_nodes_rtt(vec![
            ("dead-1".to_owned(), "ws://127.0.0.1:9".to_owned()),
            ("dead-1".to_owned(), "ws://127.0.0.1:9".to_owned()),
            ("".to_owned(), "ws://127.0.0.1:9".to_owned()),
            ("empty-url".to_owned(), "  ".to_owned()),
        ])
        .await;
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].0, "dead-1");
        assert_eq!(out[0].1, None);
    }

    #[test]
    fn record_connected_host_bookmark_preserves_distinct_hosts_on_dhcp_addr_collision() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-bm-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        super::record_connected_host_bookmark(
            &state,
            "host-alpha",
            "Alpha PC",
            "192.168.1.50:17580",
            Some("111 222 333"),
            Some("pin-alpha"),
            Some("pk-alpha"),
        );
        // Second distinct host happens to get the same DHCP IP 192.168.1.50:17580 later:
        super::record_connected_host_bookmark(
            &state,
            "host-beta",
            "Beta Mac",
            "192.168.1.50:17580",
            None,
            None,
            None,
        );

        let bms = super::list_bookmarks(&state);
        assert_eq!(bms.len(), 2, "DHCP address collision must NEVER evict another host_id");
        let alpha = bms.iter().find(|b| b.host_id == "host-alpha").unwrap();
        assert_eq!(alpha.peer_code.as_deref(), Some("111222333"));
        assert_eq!(alpha.security_pin.as_deref(), Some("pin-alpha"));
        assert_eq!(alpha.host_identity_pubkey_hex.as_deref(), Some("pk-alpha"));
        assert!(alpha.updated_at_ms >= 2);

        // Reconnecting host-alpha without re-passing PIN/pubkey preserves stored credentials:
        super::record_connected_host_bookmark(
            &state,
            "host-alpha",
            "Alpha PC Renamed",
            "peer:111222333",
            None,
            None,
            None,
        );
        let bms2 = super::list_bookmarks(&state);
        assert_eq!(bms2.len(), 2);
        let alpha2 = bms2.iter().find(|b| b.host_id == "host-alpha").unwrap();
        assert_eq!(alpha2.host_name, "Alpha PC Renamed");
        assert_eq!(alpha2.addr, "peer:111222333");
        assert_eq!(alpha2.peer_code.as_deref(), Some("111222333"));
        assert_eq!(alpha2.security_pin.as_deref(), Some("pin-alpha"));
        assert_eq!(alpha2.host_identity_pubkey_hex.as_deref(), Some("pk-alpha"));

        let beta = bms2.iter().find(|b| b.host_id == "host-beta").unwrap();
        assert_eq!(
            beta.peer_code.as_deref(),
            Some(kuku_proto::derive_peer_code("host-beta").as_str())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn wake_remote_device_result_serializes_tun_active() {
        let res = super::WakeRemoteDeviceResult {
            target_device_id: "dev-1".to_owned(),
            normalized_macs: vec!["AA:BB:CC:DD:EE:FF".to_owned()],
            local_packets_sent: 0,
            peer_forwarded_count: 1,
            dispatched_peer_ids: vec!["peer-2".to_owned()],
            cloud_error: None,
            tun_active: true,
        };
        let json = serde_json::to_value(&res).unwrap();
        assert_eq!(json.get("tun_active").and_then(|v| v.as_bool()), Some(true));
    }

    #[test]
    fn update_saved_host_endpoints_upserts_validates_and_dedups() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-endpoints-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        assert!(super::update_saved_host_endpoints_inner(
            "host-cloud-1",
            Some("bad addr"),
            None,
            Some("Cloud PC"),
            &state,
        )
        .is_err());

        // Adding to an unbookmarked cloud device upserts cleanly with default port :17582.
        let list = super::update_saved_host_endpoints_inner(
            "host-cloud-1",
            Some("100.92.14.8"),
            None,
            Some("Cloud PC"),
            &state,
        )
        .unwrap();
        let bm = list.iter().find(|b| b.host_id == "host-cloud-1").unwrap();
        assert_eq!(bm.host_name, "Cloud PC");
        assert_eq!(bm.addr, "100.92.14.8:17582");
        assert!(bm.endpoints.iter().any(|e| e.addr == "100.92.14.8:17582"));

        // Canonical IPv6 dedup + remove by bare IPv4.
        let list2 = super::update_saved_host_endpoints_inner(
            "host-cloud-1",
            Some("fd7a:115c:0000::1"),
            Some("100.92.14.8"),
            None,
            &state,
        )
        .unwrap();
        let bm2 = list2.iter().find(|b| b.host_id == "host-cloud-1").unwrap();
        assert_eq!(bm2.addr, "[fd7a:115c::1]:17582");
        assert_eq!(bm2.endpoints.len(), 1);
        assert_eq!(bm2.endpoints[0].addr, "[fd7a:115c::1]:17582");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mobile_host_antifraud_declaration_is_bilingual_and_over_30_chars_with_punctuation() {
        for os in ["android", "ios", "ohos"] {
            let zh = super::canonical_mobile_antifraud_declaration(os, Some("zh-CN"));
            let zh_default = super::canonical_mobile_antifraud_declaration(os, None);
            let en = super::canonical_mobile_antifraud_declaration(os, Some("en-US"));
            assert_eq!(zh, zh_default);
            assert!(zh.chars().count() > 30, "zh phrase too short for {os}: {zh}");
            assert!(zh.contains('，') && zh.contains('！'));
            assert!(en.chars().count() > 30, "en phrase too short for {os}: {en}");
            assert!(en.is_ascii(), "en phrase must be ASCII for {os}: {en}");
            assert!(en.contains(',') && en.contains('!'));
            assert!(!super::mobile_antifraud_declaration_matches(&zh, &en));
            assert!(!super::mobile_antifraud_declaration_matches(&en, &zh));
            assert!(!super::mobile_antifraud_declaration_matches(
                &zh.replace('，', ",").replace('！', "!"),
                &zh
            ));
        }
        let en_android = super::canonical_mobile_antifraud_declaration("android", Some("en-US"));
        assert!(super::mobile_antifraud_declaration_matches(
            "  i CONFIRM i am enabling android remote control myself, with no caller coaching, and i will never sign into another account! ",
            &en_android
        ));
        assert!(!super::mobile_antifraud_declaration_matches(
            "I confirm I am enabling iPhone remote control myself, with no caller coaching, and I will never sign into another account!",
            &en_android
        ));
        assert!(!super::mobile_antifraud_declaration_matches(
            "",
            "我确认本次开启安卓被控完全由本人独立操作，绝非他人诱导，绝不登录陌生账号，谨防诈骗！"
        ));
    }

    #[test]
    fn mobile_host_antifraud_challenge_enforces_6_steps_84s_quiz_and_one_shot() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-mafc-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        // Without challenge -> rejected
        assert!(super::verify_and_consume_mobile_antifraud_challenge(&state, None, None).is_err());

        // English challenge issued with 6 steps (3 warnings + 3 quizzes)
        let ch = super::begin_mobile_host_antifraud_challenge(Some("en-US".into()), &state)
            .expect("begin challenge");
        assert_eq!(ch.stage_seconds, 15);
        assert_eq!(ch.total_stages, 6);
        assert_eq!(ch.warnings.len(), 3);
        assert_eq!(ch.quizzes.len(), 3);

        // Immediately advancing step 1 fails timer gate
        let err = super::advance_mobile_host_antifraud_step(ch.challenge_id.clone(), 1, &state)
            .unwrap_err();
        assert!(err.contains("MOBILE_ANTIFRAUD_TIMER_INCOMPLETE"));

        // Cancel clears active challenge
        let ch2 = super::begin_mobile_host_antifraud_challenge(Some("zh-CN".into()), &state)
            .expect("begin zh challenge");
        super::cancel_mobile_host_antifraud_challenge(&state);
        assert!(super::verify_and_consume_mobile_antifraud_challenge(
            &state,
            Some(&ch2.challenge_id),
            None,
        )
        .is_err());

        // Wrong quiz answer at step 2 immediately destroys challenge
        let ch3 = super::begin_mobile_host_antifraud_challenge(Some("zh-CN".into()), &state)
            .expect("begin zh challenge 3");
        {
            let mut g = state.mobile_host_antifraud_challenge.lock().unwrap();
            g.as_mut().unwrap().step_started_at =
                std::time::Instant::now() - std::time::Duration::from_secs(16);
        }
        assert_eq!(
            super::advance_mobile_host_antifraud_step(ch3.challenge_id.clone(), 1, &state)
                .unwrap()
                .current_step,
            2
        );
        let wrong_opt = {
            let g = state.mobile_host_antifraud_challenge.lock().unwrap();
            let secret = g.as_ref().unwrap().quizzes[0].correct_option_id.clone();
            ch3.quizzes[0]
                .options
                .iter()
                .find(|o| o.option_id != secret)
                .unwrap()
                .option_id
                .clone()
        };
        let quiz_err =
            super::submit_mobile_host_antifraud_quiz(ch3.challenge_id.clone(), 2, wrong_opt, &state)
                .unwrap_err();
        assert!(quiz_err.contains("MOBILE_ANTIFRAUD_QUIZ_WRONG"));
        assert!(state.mobile_host_antifraud_challenge.lock().unwrap().is_none());

        // Backdated step 6 without passing quiz fails STEP_INVALID AND consumes one-shot slot
        let ch4 = super::begin_mobile_host_antifraud_challenge(Some("en-US".into()), &state)
            .expect("begin en challenge 4");
        {
            let mut g = state.mobile_host_antifraud_challenge.lock().unwrap();
            let st = g.as_mut().unwrap();
            st.current_step = 6;
            st.quiz_passed_step = None;
            st.step_started_at = std::time::Instant::now() - std::time::Duration::from_secs(16);
            st.issued_at = std::time::Instant::now() - std::time::Duration::from_secs(86);
        }
        assert!(super::verify_and_consume_mobile_antifraud_challenge(
            &state,
            Some(&ch4.challenge_id),
            None,
        )
        .unwrap_err()
        .contains("MOBILE_ANTIFRAUD_STEP_INVALID"));
        assert!(state.mobile_host_antifraud_challenge.lock().unwrap().is_none());

        // Backdated step 6 with quiz_passed_step = Some(6) (>= 84s) succeeds once, replay rejected
        let ch5 = super::begin_mobile_host_antifraud_challenge(Some("en-US".into()), &state)
            .expect("begin en challenge 5");
        {
            let mut g = state.mobile_host_antifraud_challenge.lock().unwrap();
            let st = g.as_mut().unwrap();
            st.current_step = 6;
            st.quiz_passed_step = Some(6);
            st.step_started_at = std::time::Instant::now() - std::time::Duration::from_secs(16);
            st.issued_at = std::time::Instant::now() - std::time::Duration::from_secs(86);
        }
        assert!(super::verify_and_consume_mobile_antifraud_challenge(
            &state,
            Some(&ch5.challenge_id),
            None,
        )
        .is_ok());
        assert!(super::verify_and_consume_mobile_antifraud_challenge(
            &state,
            Some(&ch5.challenge_id),
            None,
        )
        .is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_host_status_exposes_observed_country_and_scopes_antifraud_quiz() {
        static GEO_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = GEO_TEST_LOCK.lock().unwrap();
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-mafc-geo-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        kuku_remote::mobile_antifraud::clear_observed_client_country();
        kuku_remote::mobile_antifraud::record_observed_client_country(Some("HK"));
        let st = super::get_agent_host_status_inner(&state);
        assert_eq!(st.observed_client_country.as_deref(), Some("HK"));
        assert_eq!(
            st.mobile_antifraud_required,
            crate::mobile_policy::is_mobile_platform(crate::current_os_label())
        );

        assert!(kuku_remote::mobile_antifraud::requires_mobile_antifraud_quiz_enforced(
            Some("en-US"),
            Some("CN")
        ));
        assert!(kuku_remote::mobile_antifraud::requires_mobile_antifraud_quiz_enforced(
            Some("zh-TW"),
            Some("US")
        ));
        assert!(!kuku_remote::mobile_antifraud::requires_mobile_antifraud_quiz_enforced(
            Some("en-US"),
            Some("US")
        ));

        kuku_remote::mobile_antifraud::clear_observed_client_country();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "role-agent")]
    #[tokio::test]
    async fn lan_only_transition_syncs_bound_user_and_starts_listener_when_unpaused() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-lan-only-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        let init_port = state.agent_backend.start_lan_listener(0);
        assert_ne!(init_port, 0);
        state.agent_backend.stop_lan_listener();
        assert!(!state.agent_backend.is_shield_paused());
        assert_eq!(state.agent_backend.krp_port(), 0);

        if let Ok(mut acc) = state.account.write() {
            acc.signed_in = true;
            acc.cloud_url = Some("https://control-remote.kukuvm.com".to_owned());
            acc.access_token = Some("tok-test".to_owned());
            acc.lease = Some(kuku_proto::DeviceMeshLease {
                lease_id: "lease-lan-sync-1".to_owned(),
                user_id: "usr-lan-sync-1".to_owned(),
                email: "test@kukuvm.com".to_owned(),
                device_id: state.device_id.clone(),
                node_kind: kuku_proto::RemoteNodeKind::MacOsDesktop,
                apk_flavor: None,
                display_name: "TestHost".to_owned(),
                os_platform: "macos".to_owned(),
                public_key_hex: String::new(),
                policy: kuku_proto::EntitlementPolicy::default(),
                issued_at_ms: 1,
                expires_at_ms: u64::MAX,
                signature_hex: String::new(),
            });
        }

        let (prev_lan, next_lan, prev_ov, next_ov) = state
            .agent_backend
            .set_lan_only_and_guard_banner_options_with_overlay(Some(true), None, None);
        super::apply_lan_only_transition_with_overlay(&state, prev_lan, next_lan, prev_ov, next_ov);

        assert!(state.agent_backend.is_lan_only_mode());
        assert_ne!(
            state.agent_backend.krp_port(),
            0,
            "transitioning into lan_only_mode while unpaused must start the LAN KRP listener"
        );
        #[cfg(feature = "cloud")]
        assert_eq!(
            state.agent_backend.status_view().bound_account_user_id.as_deref(),
            Some("usr-lan-sync-1"),
            "sync_cloud_mesh_registration_inner must preserve bound_account_user_id even when lan_only_mode is true"
        );

        state.agent_backend.stop_lan_listener();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(all(feature = "cloud", feature = "role-agent"))]
    #[tokio::test]
    async fn lan_only_mode_allows_outbound_cloud_node_listing_while_skipping_inbound_registration()
    {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-lan-only-list-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        let (prev_lan, next_lan, prev_ov, next_ov) = state
            .agent_backend
            .set_lan_only_and_guard_banner_options_with_overlay(Some(true), None, None);
        super::apply_lan_only_transition_with_overlay(&state, prev_lan, next_lan, prev_ov, next_ov);
        assert!(state.is_lan_only_mode());

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let body = serde_json::to_string(&vec![kuku_proto::MeshNodeSummary {
            device_id: "remote-wan-host-1".to_owned(),
            user_id: "usr-lan-list-1".to_owned(),
            display_name: "Remote WAN PC".to_owned(),
            os_platform: "windows".to_owned(),
            node_kind: kuku_proto::RemoteNodeKind::WindowsDesktop,
            apk_flavor: None,
            public_key_hex: Some("aa".repeat(32)),
            krp_port: 17582,
            lan_addrs: vec![],
            wan_addrs: vec!["203.0.113.10:17582".to_owned()],
            wol_enabled: false,
            wol_macs: vec![],
            wol_broadcast_addrs: vec![],
            requires_pin: false,
            online: true,
            last_seen_ms: 123_456,
            targets: vec![],
            ext: kuku_proto::KrpExtBag::new(),
        }])
        .unwrap();
        let server_task = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = sock.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });

        if let Ok(mut acc) = state.account.write() {
            acc.signed_in = true;
            acc.cloud_url = Some(format!("http://{addr}"));
            acc.access_token = Some("tok-lan-list-test".to_owned());
            acc.lease = Some(kuku_proto::DeviceMeshLease {
                lease_id: "lease-lan-list-1".to_owned(),
                user_id: "usr-lan-list-1".to_owned(),
                email: "test@kukuvm.com".to_owned(),
                device_id: state.device_id.clone(),
                node_kind: kuku_proto::RemoteNodeKind::MacOsDesktop,
                apk_flavor: None,
                display_name: "TestHost".to_owned(),
                os_platform: "macos".to_owned(),
                public_key_hex: String::new(),
                policy: kuku_proto::EntitlementPolicy::default(),
                issued_at_ms: 1,
                expires_at_ms: u64::MAX,
                signature_hex: String::new(),
            });
        }

        // Inbound hosting registration stays skipped under lan_only_mode.
        super::sync_cloud_mesh_registration_inner(&state);
        assert!(
            state.cloud.handle.lock().unwrap().is_none(),
            "inbound cloud mesh host registration must stay disabled in lan_only_mode"
        );

        // Outbound cloud device listing still queries Cloud and preserves online WAN targets.
        let nodes = super::list_cloud_mesh_nodes(&state)
            .await
            .expect("list_cloud_mesh_nodes should succeed even when local lan_only_mode=true");
        assert_eq!(nodes.len(), 1);
        assert_eq!(nodes[0].device_id, "remote-wan-host-1");
        assert!(nodes[0].online);
        assert_eq!(nodes[0].wan_addrs, vec!["203.0.113.10:17582"]);

        let _ = server_task.await;
        state.agent_backend.stop_lan_listener();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parse_stream_quality_preset_arg_supports_1_5k_and_3k() {
        assert_eq!(
            super::parse_stream_quality_preset_arg("p15k", None),
            (kuku_proto::StreamQualityPreset::Balanced, Some(1260))
        );
        assert_eq!(
            super::parse_stream_quality_preset_arg("1.5K", None),
            (kuku_proto::StreamQualityPreset::Balanced, Some(1260))
        );
        assert_eq!(
            super::parse_stream_quality_preset_arg("p3k", None),
            (kuku_proto::StreamQualityPreset::Ultra, Some(1800))
        );
        assert_eq!(
            super::parse_stream_quality_preset_arg("3k", None),
            (kuku_proto::StreamQualityPreset::Ultra, Some(1800))
        );
        assert_eq!(
            super::parse_stream_quality_preset_arg("p2k", None),
            (kuku_proto::StreamQualityPreset::Ultra, Some(1440))
        );
        assert_eq!(
            super::parse_stream_quality_preset_arg("p1080", None),
            (kuku_proto::StreamQualityPreset::Balanced, Some(1080))
        );
    }
    #[cfg(feature = "role-agent")]
    #[tokio::test]
    async fn mobile_antifraud_remember_and_signout_clear_lifecycle() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-antifraud-remember-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        if let Ok(mut acc) = state.account.write() {
            acc.signed_in = true;
            acc.cloud_url = Some("https://control-remote.kukuvm.com".to_owned());
            acc.access_token = Some("tok-af-test".to_owned());
            acc.lease = Some(kuku_proto::DeviceMeshLease {
                lease_id: "lease-af-1".to_owned(),
                user_id: "usr-af-1".to_owned(),
                email: "af@kukuvm.com".to_owned(),
                device_id: state.device_id.clone(),
                node_kind: kuku_proto::RemoteNodeKind::MacOsDesktop,
                apk_flavor: None,
                display_name: "TestHost".to_owned(),
                os_platform: "macos".to_owned(),
                public_key_hex: String::new(),
                policy: kuku_proto::EntitlementPolicy::default(),
                issued_at_ms: 1,
                expires_at_ms: u64::MAX,
                signature_hex: String::new(),
            });
        }

        state
            .agent_backend
            .record_mobile_antifraud_ack(Some("usr-af-1"));
        assert!(
            state
                .agent_backend
                .has_valid_mobile_antifraud_ack(Some("usr-af-1"), true)
        );
        let status_before = super::get_agent_host_status_inner(&state);
        assert!(status_before.mobile_antifraud_acked);

        super::force_sign_out_state(&state, "test_sign_out");
        assert!(
            !state
                .agent_backend
                .has_valid_mobile_antifraud_ack(Some("usr-af-1"), true),
            "signing out must clear remembered mobile anti-fraud confirmation"
        );
        let status_after = super::get_agent_host_status_inner(&state);
        assert!(!status_after.mobile_antifraud_acked);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn force_official_update_check_suppresses_same_or_older_native_version() {
        assert_eq!(
            super::resolve_force_official_update_flags("0.1.9.014", "0.1.9.014", false),
            (false, "none")
        );
        assert_eq!(
            super::resolve_force_official_update_flags("0.1.9.013", "0.1.9.014", false),
            (false, "none")
        );
        assert_eq!(
            super::resolve_force_official_update_flags("0.1.9.015", "0.1.9.014", false),
            (true, "full_installer")
        );
        assert_eq!(
            super::resolve_force_official_update_flags("0.1.9.014", "0.1.9.014", true),
            (true, "full_installer")
        );
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn is_permanent_refresh_rejection_classifies_auth_vs_network_errors() {
        assert!(super::is_permanent_refresh_rejection("invalid refresh token"));
        assert!(super::is_permanent_refresh_rejection("Refresh Token Expired"));
        assert!(super::is_permanent_refresh_rejection("refresh token device mismatch"));
        assert!(super::is_permanent_refresh_rejection("device not registered or revoked"));
        assert!(super::is_permanent_refresh_rejection("HTTP 401 Unauthorized"));
        assert!(super::is_permanent_refresh_rejection("HTTP 403 Forbidden"));
        assert!(!super::is_permanent_refresh_rejection("tls handshake eof"));
        assert!(!super::is_permanent_refresh_rejection("HTTP 502 Bad Gateway"));
        assert!(!super::is_permanent_refresh_rejection("connection timed out"));
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn cloud_session_needs_maintenance_triggers_proactively_within_36h_and_skips_temporary() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-maint-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        let now = kuku_remote::now_epoch_ms();

        // Trusted session with >36h lease remaining -> no maintenance needed.
        if let Ok(mut acc) = state.account.write() {
            acc.signed_in = true;
            acc.trust_mode = "trusted".into();
            acc.cloud_url = Some("https://control-remote.kukuvm.com".into());
            acc.access_token = Some("ku_test".into());
            acc.refresh_token = Some("kur_test".into());
            acc.lease = Some(kuku_proto::DeviceMeshLease {
                lease_id: "lease-maint-1".into(),
                user_id: "usr-maint-1".into(),
                email: "maint@kukuvm.com".into(),
                device_id: state.device_id.clone(),
                node_kind: kuku_proto::RemoteNodeKind::WindowsDesktop,
                apk_flavor: None,
                display_name: "MaintWin".into(),
                os_platform: "windows".into(),
                public_key_hex: String::new(),
                policy: kuku_proto::EntitlementPolicy::default(),
                issued_at_ms: now,
                expires_at_ms: now + super::PROACTIVE_SESSION_REFRESH_LEAD_MS + 3_600_000,
                signature_hex: String::new(),
            });
        }
        assert!(!super::cloud_session_needs_maintenance(&state));

        // Lease expires within 36h -> triggers proactive refresh.
        if let Ok(mut acc) = state.account.write()
            && let Some(ref mut l) = acc.lease
        {
            l.expires_at_ms = now + super::PROACTIVE_SESSION_REFRESH_LEAD_MS - 60_000;
        }
        assert!(super::cloud_session_needs_maintenance(&state));

        // Temporary trust mode never refreshes proactively even if lease is near expiry.
        if let Ok(mut acc) = state.account.write() {
            acc.trust_mode = "temporary".into();
        }
        assert!(!super::cloud_session_needs_maintenance(&state));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookup_saved_bookmark_pin_matches_peer_code_host_id_and_addr_and_skips_empty() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-lookup-pin-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        {
            let mut bms = state.bookmarks.write().unwrap();
            bms.push(crate::SavedHostBookmark {
                host_id: "kcremote-aabbccddeeff".to_owned(),
                host_name: "Alpha".to_owned(),
                addr: "192.168.10.20:17582".to_owned(),
                security_pin: Some("  654321 ".to_owned()),
                host_identity_pubkey_hex: None,
                peer_code: Some("111 222 333".to_owned()),
                updated_at_ms: 10,
                endpoints: vec![crate::SavedHostEndpoint {
                    addr: "udp://10.8.0.5:17582".to_owned(),
                    scope: crate::SavedHostEndpointScope::OverlayMesh,
                    last_ok_ms: 10,
                }],
            });
            bms.push(crate::SavedHostBookmark {
                host_id: "kcremote-000000000000".to_owned(),
                host_name: "EmptyPin".to_owned(),
                addr: "192.168.10.30:17582".to_owned(),
                security_pin: Some("   ".to_owned()),
                host_identity_pubkey_hex: None,
                peer_code: Some("444555666".to_owned()),
                updated_at_ms: 10,
                endpoints: Vec::new(),
            });
        }

        // Match by peer_code
        assert_eq!(
            super::lookup_saved_bookmark_pin(&state, "111 222 333", "111222333", None),
            Some(("kcremote-aabbccddeeff".to_owned(), "654321".to_owned()))
        );
        // Match by derived peer_code even when peer_code field wasn't queried directly
        let derived = kuku_proto::derive_peer_code("kcremote-aabbccddeeff");
        assert_eq!(
            super::lookup_saved_bookmark_pin(&state, &derived, &derived, None),
            Some(("kcremote-aabbccddeeff".to_owned(), "654321".to_owned()))
        );
        // Match by host_id (case-insensitive)
        assert_eq!(
            super::lookup_saved_bookmark_pin(&state, "KCREMOTE-AABBCCDDEEFF", "", None),
            Some(("kcremote-aabbccddeeff".to_owned(), "654321".to_owned()))
        );
        // Match by bare addr and udp:// addr
        assert_eq!(
            super::lookup_saved_bookmark_pin(&state, "udp://192.168.10.20:17582", "", None),
            Some(("kcremote-aabbccddeeff".to_owned(), "654321".to_owned()))
        );
        assert_eq!(
            super::lookup_saved_bookmark_pin(&state, "10.8.0.5:17582", "", None),
            Some(("kcremote-aabbccddeeff".to_owned(), "654321".to_owned()))
        );
        // Empty/whitespace pin is skipped
        assert_eq!(
            super::lookup_saved_bookmark_pin(&state, "192.168.10.30:17582", "444555666", Some("kcremote-000000000000")),
            None
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_stale_bookmark_pin_clears_matching_and_preserves_mismatch() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-clear-pin-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        super::record_connected_host_bookmark(
            &state,
            "kcremote-stale-1",
            "StaleHost",
            "192.168.1.40:17582",
            None,
            Some("998877"),
            None,
        );

        // Wrong failed_pin must preserve the saved PIN
        assert!(!super::clear_stale_bookmark_pin(
            &state,
            "kcremote-stale-1",
            "111111"
        ));
        assert_eq!(
            super::list_bookmarks(&state)[0].security_pin.as_deref(),
            Some("998877")
        );

        // Matching failed_pin clears it and persists None
        assert!(super::clear_stale_bookmark_pin(
            &state,
            "kcremote-stale-1",
            " 998877 "
        ));
        assert_eq!(super::list_bookmarks(&state)[0].security_pin, None);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn discovered_lan_peers_cache_normalizes_addrs_and_caps_at_256() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-lan-cache-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());

        let make_peer = |addr: &str, host_id: &str| kuku_remote::DiscoveredPeer {
            addr: addr.to_owned(),
            beacon: kuku_proto::LanDiscoveryBeacon {
                protocol_version: 1,
                host_id: host_id.to_owned(),
                host_name: "LAN Peer".to_owned(),
                platform: "macos".to_owned(),
                krp_port: 17582,
                requires_pin: false,
                target_count: 1,
                running_count: 1,
                account_id_hint: None,
                candidate_addrs: Vec::new(),
            },
        };

        super::record_discovered_lan_peers(
            &state,
            &[
                make_peer("UDP://192.168.1.99:17582 ", "kcremote-lan-99"),
                make_peer("192.168.1.100:17582", "   "),
            ],
        );
        assert_eq!(
            super::lookup_discovered_lan_host_id(&state, "192.168.1.99:17582").as_deref(),
            Some("kcremote-lan-99")
        );
        assert_eq!(
            super::lookup_discovered_lan_host_id(&state, "udp://192.168.1.99:17582").as_deref(),
            Some("kcremote-lan-99")
        );
        assert_eq!(
            super::lookup_discovered_lan_host_id(&state, "192.168.1.100:17582"),
            None
        );

        let mut many = Vec::with_capacity(280);
        for i in 0..280u16 {
            many.push(make_peer(
                &format!("10.0.{}.{}:17582", i / 250, (i % 250) + 1),
                &format!("kcremote-host-{i}"),
            ));
        }
        super::record_discovered_lan_peers(&state, &many);
        let len = state.discovered_lan_hosts.read().unwrap().len();
        assert!(len <= 256, "discovered_lan_hosts must stay capped at 256, got {len}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nic_hash_ignores_ephemeral_tun_ula_fake_ip_and_slaac_suffix_churn() {
        let base = vec!["192.168.1.20:0".to_owned()];
        let with_clash_ula_and_fake_ip = vec![
            "192.168.1.20:0".to_owned(),
            "[fdeb:9669:1234:5678::1]:0".to_owned(),
            "198.18.0.1:0".to_owned(),
            "198.19.255.2:0".to_owned(),
        ];
        assert_eq!(
            super::hash_normalized_lan_ips(&base),
            super::hash_normalized_lan_ips(&with_clash_ula_and_fake_ip)
        );

        let slaac_a = vec![
            "192.168.1.20:0".to_owned(),
            "[240e:123:456:7890:aaaa:bbbb:cccc:1111]:0".to_owned(),
        ];
        let slaac_b = vec![
            "192.168.1.20:0".to_owned(),
            "[240e:123:456:7890:dddd:eeee:ffff:2222]:0".to_owned(),
        ];
        assert_eq!(
            super::hash_normalized_lan_ips(&slaac_a),
            super::hash_normalized_lan_ips(&slaac_b)
        );

        let hotspot = vec!["172.20.10.2:0".to_owned()];
        let with_tailscale_v4 = vec!["192.168.1.20:0".to_owned(), "100.64.12.34:0".to_owned()];
        let with_tailscale_v6 = vec![
            "192.168.1.20:0".to_owned(),
            "[fd7a:115c:a1e0::1234:5678]:0".to_owned(),
        ];
        assert_ne!(
            super::hash_normalized_lan_ips(&base),
            super::hash_normalized_lan_ips(&hotspot)
        );
        assert_ne!(
            super::hash_normalized_lan_ips(&base),
            super::hash_normalized_lan_ips(&with_tailscale_v4)
        );
        assert_ne!(
            super::hash_normalized_lan_ips(&base),
            super::hash_normalized_lan_ips(&with_tailscale_v6)
        );
    }

    #[test]
    fn build_deflate_zip_bytes_roundtrips_multiple_entries() {
        use std::io::Read;

        let alpha = b"hello kuku diagnostic log line 1\nline 2\n";
        let beta = br#"{"product":"kuku-remote","ok":true}"#;
        let zip = super::build_deflate_zip_bytes(&[
            ("diagnostic.log", alpha.as_slice()),
            ("environment.json", beta.as_slice()),
        ])
        .expect("zip build should succeed");

        assert!(zip.len() > 52);
        assert_eq!(&zip[0..4], &0x0403_4B50u32.to_le_bytes());

        // Walk local file headers and decompress each entry with DeflateDecoder.
        let mut cursor = 0usize;
        let mut decoded = Vec::new();
        while cursor + 30 <= zip.len() && zip[cursor..cursor + 4] == 0x0403_4B50u32.to_le_bytes()
        {
            let comp_len =
                u32::from_le_bytes(zip[cursor + 18..cursor + 22].try_into().unwrap()) as usize;
            let uncomp_len =
                u32::from_le_bytes(zip[cursor + 22..cursor + 26].try_into().unwrap()) as usize;
            let name_len =
                u16::from_le_bytes(zip[cursor + 26..cursor + 28].try_into().unwrap()) as usize;
            let extra_len =
                u16::from_le_bytes(zip[cursor + 28..cursor + 30].try_into().unwrap()) as usize;
            let name_start = cursor + 30;
            let data_start = name_start + name_len + extra_len;
            let name = std::str::from_utf8(&zip[name_start..name_start + name_len])
                .unwrap()
                .to_owned();
            let comp = &zip[data_start..data_start + comp_len];
            let mut dec = flate2::read::DeflateDecoder::new(comp);
            let mut raw = Vec::new();
            dec.read_to_end(&mut raw).expect("deflate decode");
            assert_eq!(raw.len(), uncomp_len);
            decoded.push((name, raw));
            cursor = data_start + comp_len;
        }
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded[0].0, "diagnostic.log");
        assert_eq!(decoded[0].1.as_slice(), alpha.as_slice());
        assert_eq!(decoded[1].0, "environment.json");
        assert_eq!(decoded[1].1.as_slice(), beta.as_slice());

        // Central directory followed by EOCD
        assert_eq!(&zip[cursor..cursor + 4], &0x0201_4B50u32.to_le_bytes());
        assert_eq!(
            &zip[zip.len() - 22..zip.len() - 18],
            &0x0605_4B50u32.to_le_bytes()
        );
        let entry_count = u16::from_le_bytes(zip[zip.len() - 12..zip.len() - 10].try_into().unwrap());
        assert_eq!(entry_count, 2);
    }

    #[test]
    fn build_diagnostic_logs_zip_bytes_scrubs_secrets_respects_crash_flag_and_caps_size() {
        use std::io::Read;

        fn decode_zip_entries(zip: &[u8]) -> Vec<(String, String)> {
            let mut cursor = 0usize;
            let mut out = Vec::new();
            while cursor + 4 <= zip.len() && &zip[cursor..cursor + 4] == b"PK\x03\x04" {
                let comp_len = u32::from_le_bytes(zip[cursor + 18..cursor + 22].try_into().unwrap()) as usize;
                let name_len = u16::from_le_bytes(zip[cursor + 26..cursor + 28].try_into().unwrap()) as usize;
                let extra_len = u16::from_le_bytes(zip[cursor + 28..cursor + 30].try_into().unwrap()) as usize;
                let name_start = cursor + 30;
                let data_start = name_start + name_len + extra_len;
                let name = std::str::from_utf8(&zip[name_start..name_start + name_len])
                    .unwrap()
                    .to_owned();
                let mut dec = flate2::read::DeflateDecoder::new(&zip[data_start..data_start + comp_len]);
                let mut raw = Vec::new();
                dec.read_to_end(&mut raw).expect("deflate decode");
                out.push((name, String::from_utf8_lossy(&raw).into_owned()));
                cursor = data_start + comp_len;
            }
            out
        }

        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-diag-zip-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        let diag_dir = dir.join("diagnostics");
        let crash_dir = dir.join("crash_reports");
        std::fs::create_dir_all(&diag_dir).unwrap();
        std::fs::create_dir_all(&crash_dir).unwrap();

        std::fs::write(
            diag_dir.join("kuku-diag.log"),
            "2026-12-21 [INFO] [net.relay] auth=Bearer super_secret_token email=alice@example.com pin=654321 ip=203.0.113.42:17690\n",
        )
        .unwrap();
        std::fs::write(
            crash_dir.join("crash-20261221.log"),
            "panic token=crash_secret_xyz lan=192.168.10.22:17582\n",
        )
        .unwrap();
        // Forbidden security files must never be bundled even if placed under crash_reports/.
        for forbidden in [
            "host_security.json",
            "trusted_controllers.json",
            "host_totp.enc",
            "security_audit.log",
        ] {
            std::fs::write(crash_dir.join(forbidden), "SENSITIVE_NEVER_EXPORT").unwrap();
        }

        let extra_env = r#"{"note":"auth=Bearer env_secret_abc","email":"bob@example.com"}"#;

        let without_crash =
            super::build_diagnostic_logs_zip_bytes(&dir, Some(extra_env), false).unwrap();
        assert!(without_crash.zip_bytes.starts_with(b"PK\x03\x04"));
        assert!(without_crash.zip_bytes.len() <= kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES);
        let entries_no_crash = decode_zip_entries(&without_crash.zip_bytes);
        assert_eq!(entries_no_crash.len(), without_crash.entries_count as usize);
        assert!(
            !entries_no_crash
                .iter()
                .any(|(n, _)| n.starts_with("crash-reports/"))
        );
        let disk_tail = entries_no_crash
            .iter()
            .find(|(n, _)| n == "diagnostic-disk-tail.log")
            .map(|(_, v)| v.as_str())
            .expect("disk tail must be included when non-empty");
        assert!(!disk_tail.contains("super_secret_token"));
        assert!(!disk_tail.contains("alice@example.com"));
        assert!(!disk_tail.contains("654321"));
        assert!(!disk_tail.contains("113.42"));
        assert!(disk_tail.contains("Bearer <REDACTED>"));
        assert!(disk_tail.contains("203.0.*.*:17690"));
        let env_entry = entries_no_crash
            .iter()
            .find(|(n, _)| n == "environment.json")
            .map(|(_, v)| v.as_str())
            .expect("environment.json must be present");
        assert!(!env_entry.contains("env_secret_abc"));
        assert!(!env_entry.contains("bob@example.com"));

        let with_crash =
            super::build_diagnostic_logs_zip_bytes(&dir, None, true).unwrap();
        assert!(with_crash.zip_bytes.starts_with(b"PK\x03\x04"));
        assert!(with_crash.zip_bytes.len() <= kuku_proto::MAX_REMOTE_DIAG_ZIP_BYTES);
        let entries_with_crash = decode_zip_entries(&with_crash.zip_bytes);
        let crash_entry = entries_with_crash
            .iter()
            .find(|(n, _)| n == "crash-reports/crash-20261221.log")
            .map(|(_, v)| v.as_str())
            .expect("crash report must be included when requested");
        assert!(!crash_entry.contains("crash_secret_xyz"));
        assert!(!crash_entry.contains("10.22"));
        assert!(crash_entry.contains("token=<REDACTED>"));
        for (name, body) in &entries_with_crash {
            assert!(!body.contains("SENSITIVE_NEVER_EXPORT"), "leaked via {name}");
            for forbidden in super::FORBIDDEN_DIAG_FILE_NAMES {
                assert!(!name.contains(forbidden), "forbidden entry {name}");
            }
        }

        // Collision resolution produces a distinct file name in the same directory.
        let export_dir = dir.join("collision_test");
        std::fs::create_dir_all(&export_dir).unwrap();
        let (p1, n1) = super::resolve_unique_diag_zip_path(&export_dir, "host-diag.zip");
        assert_eq!(n1, "host-diag.zip");
        std::fs::write(&p1, b"PK\x03\x04").unwrap();
        let (_, n2) = super::resolve_unique_diag_zip_path(&export_dir, "host-diag.zip");
        assert_eq!(n2, "host-diag-1.zip");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(all(feature = "cloud", feature = "role-agent", not(mobile)))]
    #[tokio::test]
    async fn maybe_auto_restore_hosting_after_login_respects_trust_mode_and_remembered_flag() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-auto-restore-test-{}-{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        state.agent_backend.set_bound_user_id(Some("usr-restore-1".into()));
        // Enable remote terminal so headless/CI macOS passes desktop_terminal_ready without TCC.
        state.agent_backend.set_terminal_and_mcp_options(
            Some(true),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        );
        state
            .agent_backend
            .set_host_preferences(Some(true), None, None);

        // 1) `hosting_remembered == false` -> must NOT restore.
        state.agent_backend.mark_hosting_remembered(false);
        state.agent_backend.emergency_stop("test_pause_unremembered");
        assert!(state.agent_backend.is_shield_paused());
        super::maybe_auto_restore_hosting_after_login(&state, "trusted");
        assert!(state.agent_backend.is_shield_paused());
        assert_eq!(state.agent_backend.krp_port(), 0);

        // 2) `hosting_remembered == true`, but `trust_mode == "temporary"` -> must NOT restore.
        state.agent_backend.mark_hosting_remembered(true);
        assert!(state.agent_backend.should_auto_restore_hosting());
        assert!(state.agent_backend.is_shield_paused());
        super::maybe_auto_restore_hosting_after_login(&state, "temporary");
        assert!(state.agent_backend.is_shield_paused());
        assert_eq!(state.agent_backend.krp_port(), 0);

        // 2b) `trust_mode == "piv_portable"` -> must NOT restore.
        super::maybe_auto_restore_hosting_after_login(&state, "piv_portable");
        assert!(state.agent_backend.is_shield_paused());
        assert_eq!(state.agent_backend.krp_port(), 0);

        // 3) `hosting_remembered == true` and `trust_mode == "trusted"` -> restores hosting,
        // binds KRP port, and preserves `bound_account_user_id` even while `state.account` is signed out.
        use kuku_remote::RemoteHostBackend;
        assert!(!state.account.read().unwrap().signed_in);
        super::maybe_auto_restore_hosting_after_login(&state, "trusted");
        assert!(!state.agent_backend.is_shield_paused());
        assert_ne!(state.agent_backend.krp_port(), 0);
        assert_eq!(
            state.agent_backend.bound_account_user_id().as_deref(),
            Some("usr-restore-1")
        );

        state.agent_backend.emergency_stop("test_cleanup");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(feature = "cloud")]
    #[test]
    fn sync_account_from_cloud_handle_respects_profile_rev_and_never_reverts_local_edit() {
        let dir = std::env::temp_dir().join(format!(
            "kuku_test_prof_rev_{}_{}",
            std::process::id(),
            kuku_remote::now_epoch_ms()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let state = crate::RemoteAppState::with_data_dir(dir.clone());
        let policy = kuku_proto::EntitlementPolicy::default();
        if let Ok(mut g) = state.account.write() {
            g.signed_in = true;
            g.display_name = Some("OldName".to_owned());
            g.avatar = Some("preset:aurora".to_owned());
            g.client_prefs_json = Some("{\"theme\":\"dark\"}".to_owned());
            g.policy = policy.clone();
        }

        // Initial rev=1 applies cleanly from cloud handle snapshot.
        let r1 = super::sync_account_from_cloud_handle_parts(
            &state,
            Some((1, "CloudV1".to_owned(), "preset:ocean".to_owned())),
            Some("{\"theme\":\"light\"}".to_owned()),
            policy.clone(),
        );
        assert!(r1.is_some());
        assert_eq!(
            state.account.read().unwrap().display_name.as_deref(),
            Some("CloudV1")
        );
        assert_eq!(
            state
                .cloud
                .last_synced_profile_rev
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );

        // User edits nickname locally (advances watermark or same stale rev=1 remains).
        if let Ok(mut g) = state.account.write() {
            g.display_name = Some("NewNick".to_owned());
            g.client_prefs_json = Some("{\"theme\":\"light\",\"v\":2}".to_owned());
        }
        // Repeated sync with stale rev=1 must NEVER revert display_name or client_prefs_json.
        let r_stale = super::sync_account_from_cloud_handle_parts(
            &state,
            Some((1, "CloudV1".to_owned(), "preset:ocean".to_owned())),
            Some("{\"theme\":\"light\"}".to_owned()),
            policy.clone(),
        );
        assert!(r_stale.is_none());
        assert_eq!(
            state.account.read().unwrap().display_name.as_deref(),
            Some("NewNick")
        );
        assert_eq!(
            state.account.read().unwrap().client_prefs_json.as_deref(),
            Some("{\"theme\":\"light\",\"v\":2}")
        );

        // A genuinely newer cloud revision (rev=2 from another device) MUST still apply.
        let r2 = super::sync_account_from_cloud_handle_parts(
            &state,
            Some((2, "OtherDeviceNick".to_owned(), "preset:forest".to_owned())),
            Some("{\"theme\":\"dark\",\"v\":3}".to_owned()),
            policy,
        );
        assert!(r2.is_some());
        assert_eq!(
            state.account.read().unwrap().display_name.as_deref(),
            Some("OtherDeviceNick")
        );
        assert_eq!(
            state.account.read().unwrap().avatar.as_deref(),
            Some("preset:forest")
        );
        assert_eq!(
            state.account.read().unwrap().client_prefs_json.as_deref(),
            Some("{\"theme\":\"dark\",\"v\":3}")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_host_diag_summary_extracts_tail_scrubs_and_falls_back() {
        let mut lines = Vec::new();
        for i in 1..=30 {
            lines.push(format!("2026-12-22T10:00:{i:02}Z [INFO] [net] line-{i}"));
        }
        lines.push("2026-12-22T10:01:00Z [WARN] [video] token=secret_abc1234567890".to_owned());
        let diag_log = lines.join("\n");
        let env_json = serde_json::json!({
            "version": "0.1.9.032",
            "os": "linux",
            "arch": "x86_64",
            "total_lines": 31,
            "warn_error_count": 1,
        })
        .to_string();
        let zip_bytes = super::build_deflate_zip_bytes(&[
            ("environment.json", env_json.as_bytes()),
            ("diagnostic.log", diag_log.as_bytes()),
            ("warnings-errors.log", b"2026-12-22T10:01:00Z [WARN] warn-only"),
        ])
        .expect("build zip");
        let bundle = kuku_remote::server::RemoteDiagLogsBundle {
            file_name: "kuku-remote-logs-v0.1.9.032.zip".into(),
            zip_bytes,
            entries_count: 3,
            total_lines: 31,
            warn_error_count: 1,
            host_version: "0.1.9.032".into(),
            host_os: "linux".into(),
            host_arch: "x86_64".into(),
        };
        let summary =
            super::summarize_remote_host_diag_zip("host-1", &bundle, 20).expect("summary");
        assert_eq!(summary.host_id, "host-1");
        assert_eq!(summary.host_version, "0.1.9.032");
        assert_eq!(summary.host_os, "linux");
        assert_eq!(summary.host_arch, "x86_64");
        assert_eq!(summary.total_lines, 31);
        assert_eq!(summary.warn_error_count, 1);
        assert_eq!(summary.log_text.lines().count(), 20);
        assert!(!summary.log_text.contains("line-1\n"));
        assert!(!summary.log_text.contains("secret_abc1234567890"));
        assert!(summary.log_text.contains("line-30"));

        // Fallback to warnings-errors.log when diagnostic.log is empty
        let fallback_zip = super::build_deflate_zip_bytes(&[
            ("diagnostic.log", b"   "),
            ("warnings-errors.log", b"2026-12-22T10:02:00Z [ERROR] [cap] failed"),
        ])
        .expect("build fallback zip");
        let fallback_bundle = kuku_remote::server::RemoteDiagLogsBundle {
            file_name: "fallback.zip".into(),
            zip_bytes: fallback_zip,
            entries_count: 2,
            total_lines: 1,
            warn_error_count: 1,
            host_version: "".into(),
            host_os: "".into(),
            host_arch: "".into(),
        };
        let fb = super::summarize_remote_host_diag_zip("host-2", &fallback_bundle, 50)
            .expect("fallback summary");
        assert_eq!(fb.host_version, "unknown");
        assert!(fb.log_text.contains("[ERROR] [cap] failed"));
        assert_eq!(fb.warn_error_count, 1);
    }

    #[test]
    fn remote_host_diag_summary_rejects_invalid_zip() {
        let bad = kuku_remote::server::RemoteDiagLogsBundle {
            file_name: "bad.zip".into(),
            zip_bytes: b"not a zip".to_vec(),
            entries_count: 0,
            total_lines: 0,
            warn_error_count: 0,
            host_version: "0.1.9.032".into(),
            host_os: "linux".into(),
            host_arch: "x86_64".into(),
        };
        assert!(super::summarize_remote_host_diag_zip("host-bad", &bad, 100).is_err());
    }

    #[test]
    fn remote_host_diag_summary_appends_prelogin_tail_within_char_budget() {
        let pad = "x".repeat(120);
        let primary_lines: Vec<String> = (1..=350)
            .map(|i| format!("2026-12-25T10:00:00Z [INFO] [primary] p-{i} {pad}"))
            .collect();
        let primary_log = primary_lines.join("\n");

        let mut prelogin_lines: Vec<String> = (1..=80)
            .map(|i| format!("2026-12-25T10:01:00Z [WARN] [prelogin] prelogin-line-{i}"))
            .collect();
        prelogin_lines.push(
            "2026-12-25T10:01:01Z [WARN] [prelogin] token=secret_prelogin_tok_1234567890".to_owned(),
        );
        let prelogin_log = prelogin_lines.join("\n");

        let zip_bytes = super::build_deflate_zip_bytes(&[
            ("diagnostic.log", primary_log.as_bytes()),
            ("prelogin-diag-tail.log", prelogin_log.as_bytes()),
        ])
        .expect("build zip");
        let bundle = kuku_remote::server::RemoteDiagLogsBundle {
            file_name: "kuku-remote-logs-prelogin.zip".into(),
            zip_bytes,
            entries_count: 2,
            total_lines: 431,
            warn_error_count: 81,
            host_version: "0.1.9.041".into(),
            host_os: "linux".into(),
            host_arch: "x86_64".into(),
        };

        let summary =
            super::summarize_remote_host_diag_zip("host-prelogin", &bundle, 400).expect("summary");
        assert!(summary.log_text.chars().count() <= super::MAX_REMOTE_DIAG_SUMMARY_CHARS);
        assert!(summary.log_text.contains("\n\n--- prelogin-diag-tail.log ---\n"));
        assert!(summary.log_text.contains("prelogin-line-80"));
        assert!(!summary.log_text.contains("prelogin-line-1\n"));
        assert!(!summary.log_text.contains("prelogin-line-21\n"));
        assert!(summary.log_text.contains("prelogin-line-22"));
        assert!(!summary.log_text.contains("secret_prelogin_tok_1234567890"));
        assert!(summary.log_text.contains("p-350"));
    }

    #[cfg(feature = "role-agent")]
    #[test]
    fn ensure_not_circular_control_target_matches_id_and_peer_code_only_when_real() {
        use kuku_remote::RemoteHostBackend;
        let dir = std::env::temp_dir().join(format!(
            "kuku-ops-circular-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        let peer_id = "kcremote-peer-ctrl-1";
        let peer_code = kuku_proto::derive_peer_code(peer_id);

        state.agent_backend.on_controller_connected(
            "sess-real",
            "MacBook Pro",
            "macos",
            "192.168.1.20:5000",
            false,
        );
        state.agent_backend.update_controller_session_state(
            "sess-real",
            Some(peer_id),
            None,
            None,
            None,
            None,
            None,
            None,
        );
        // Placeholder session where client_id == session_id must NOT be exposed or matched.
        state.agent_backend.on_controller_connected(
            "sess-placeholder",
            "Legacy",
            "windows",
            "192.168.1.21:5000",
            false,
        );
        state.agent_backend.update_controller_session_state(
            "sess-placeholder",
            Some("sess-placeholder"),
            None,
            None,
            None,
            None,
            None,
            None,
        );

        let err_id =
            super::ensure_not_circular_control_target(&state, "KCREMOTE-PEER-CTRL-1").unwrap_err();
        assert!(err_id.starts_with("circular_control_forbidden:"));
        assert!(err_id.contains("MacBook Pro"));
        let err_code = super::ensure_not_circular_control_target(&state, &peer_code).unwrap_err();
        assert!(err_code.starts_with("circular_control_forbidden:"));
        assert!(super::ensure_not_circular_control_target(&state, "sess-placeholder").is_ok());
        assert!(super::ensure_not_circular_control_target(&state, "kcremote-unrelated").is_ok());

        let status = state.agent_backend.status_view();
        let real_view = status
            .active_controllers
            .iter()
            .find(|c| c.session_id == "sess-real")
            .expect("sess-real present");
        assert_eq!(real_view.client_device_id.as_deref(), Some(peer_id));
        let ph_view = status
            .active_controllers
            .iter()
            .find(|c| c.session_id == "sess-placeholder")
            .expect("sess-placeholder present");
        assert!(ph_view.client_device_id.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tc_014_normalize_tcp_probe_addr_rejects_udp_ephemeral_port() {
        assert_eq!(
            super::normalize_tcp_probe_addr("udp://192.168.31.102:59664", 17582),
            None,
            "udp:// ephemeral port must NEVER be stripped and probed as a TCP endpoint"
        );
        assert_eq!(
            super::normalize_tcp_probe_addr("udp://[2409:8a34:1:2::b1]:59664", 17582),
            None,
            "udp:// IPv6 ephemeral port must NEVER enter TCP phys_sock(v6) probe loop"
        );
        assert_eq!(
            super::normalize_tcp_probe_addr("tcp://192.168.31.102:17582", 17582),
            Some(("192.168.31.102:17582".into(), 17582))
        );
    }

    #[cfg(feature = "role-agent")]
    #[test]
    fn tc_023_unprivileged_lite_host_degrades_gracefully_without_admin_and_recovers_cloud_signal() {
        let _lease_guard = crate::TEST_CLOUD_LEASE_LOCK.blocking_lock();
        // S09 / fb_c85c36d7: Unprivileged headless/Lite state initializes cleanly in a user-writable
        // temp dir without requiring admin privileges or system service installation.
        let dir = std::env::temp_dir().join(format!(
            "kuku-tc023-unpriv-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        assert!(!state.device_id.trim().is_empty());
        assert!(!state.is_lan_only_mode());
        let status = state.agent_backend.status_view();
        assert!(!status.host_id.trim().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tc_029_upgrade_config_migration_preserves_lan_only_false_default() {
        let _lease_guard = crate::TEST_CLOUD_LEASE_LOCK.blocking_lock();
        // S13 / fb_87204237: Legacy persisted config JSON lacking `lan_only_mode` MUST deserialize
        // with `lan_only_mode == false` so upgrades never accidentally lock out WAN/relay peers.
        let dir = std::env::temp_dir().join(format!(
            "kuku-tc029-mig-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let legacy_json = r#"{"host_name":"Legacy-PC","krp_port":17582}"#;
        std::fs::write(dir.join("host_settings.json"), legacy_json).expect("write legacy cfg");
        let state = crate::RemoteAppState::with_data_dir_headless_mcp(dir.clone());
        assert!(
            !state.is_lan_only_mode(),
            "legacy config migration without lan_only_mode must default to false"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
