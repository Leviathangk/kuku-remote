//! Control-Center Unified Browser SSO & OAuth Handoff (`docs/18-CONTROL-CENTER-UNIFIED-APP-SSO-ARCHITECTURE.md`).
//!
//! Generates a PKCE-bound 6-character pairing challenge for `https://control-remote.kukuvm.com/sso?ticket=...`
//! and displays the pairing card directly in-app (launching the system browser only when the user
//! explicitly clicks "Open Auth Page"), allowing 1-click session reuse or OAuth sign-in (GitHub /
//! Linux.do / Google / OIDC) with zero tokens ever exposed in URLs.

use std::path::Path;
#[cfg(not(mobile))]
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
#[cfg(not(mobile))]
use std::time::Duration;

use kuku_proto::{
    CloudAppSsoPollRequest, CloudAppSsoStartRequest, DEFAULT_OFFICIAL_CLOUD_URL, DeviceTrustMode,
    PublicOAuthProviderBrief, hex_encode, percent_encode,
    resolve_control_center_origin_for_product, sha256_hex_str,
};
use kuku_remote::{CloudClient, now_epoch_ms};
use rand::RngCore;
use serde::{Deserialize, Serialize};
#[cfg(not(mobile))]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
#[cfg(not(mobile))]
use tokio::net::TcpListener;
use tokio::sync::watch;

use crate::ui_port::UiPort;
use crate::{AccountSessionView, RemoteAppState, active_apk_flavor, current_os_label};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSsoChallengeView {
    pub ticket_id: String,
    pub verification_code: String,
    pub authorize_url: String,
    pub control_origin: String,
    pub expires_at_ms: u64,
    /// `"pending" | "approved" | "expired" | "cancelled"`
    pub status: String,
    pub approved_email: Option<String>,
    pub approved_name: Option<String>,
    pub trust_mode: String,
    pub idle_timeout_mins: u32,
    pub session: Option<AccountSessionView>,
    pub oauth_providers: Vec<PublicOAuthProviderBrief>,
}

struct ActiveAppSsoFlow {
    ticket_id: String,
    verification_code: String,
    authorize_url: String,
    control_origin: String,
    mesh_cloud_url: String,
    code_verifier: String,
    expires_at_ms: u64,
    oauth_providers: Vec<PublicOAuthProviderBrief>,
    shutdown_tx: watch::Sender<bool>,
}

impl Drop for ActiveAppSsoFlow {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(true);
        kuku_remote::e2ee::zeroize_string(&mut self.code_verifier);
    }
}

enum AppSsoSlotState {
    Pending(ActiveAppSsoFlow),
    Completed(Box<AppSsoChallengeView>),
}

fn sso_slot() -> &'static Mutex<Option<AppSsoSlotState>> {
    static SLOT: OnceLock<Mutex<Option<AppSsoSlotState>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn sso_poll_lock() -> &'static tokio::sync::Mutex<()> {
    static POLL_LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    POLL_LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn resolve_mesh_and_control_urls(
    state: &RemoteAppState,
    explicit_cloud_url: Option<&str>,
    auth_scope_override: Option<&str>,
) -> (String, String) {
    let configured = explicit_cloud_url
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
        });
    let mesh_url = configured
        .clone()
        .unwrap_or_else(|| DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
    let target_scope = auth_scope_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("kuku-remote");
    let control_origin =
        resolve_control_center_origin_for_product(target_scope, configured.as_deref());
    (mesh_url, control_origin)
}

#[cfg(not(mobile))]
async fn spawn_desktop_wakeup_listener(
    ui: Arc<dyn UiPort>,
    mut shutdown_rx: watch::Receiver<bool>,
    expires_at_ms: u64,
) -> Option<u16> {
    let listener = TcpListener::bind("127.0.0.1:0").await.ok()?;
    let port = listener.local_addr().ok()?.port();
    let remain_ms = expires_at_ms.saturating_sub(now_epoch_ms()).max(5_000);
    let deadline = tokio::time::Instant::now() + Duration::from_millis(remain_ms);

    crate::spawn_bg(async move {
        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => break,
                acc = listener.accept() => {
                    let Ok((mut sock, _)) = acc else { continue; };
                    let ui_clone = Arc::clone(&ui);
                    crate::spawn_bg(async move {
                        let mut buf = [0u8; 2048];
                        let _ = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf)).await;
                        let body = r#"{"ok":true}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        let _ = sock.flush().await;
                        ui_clone.show_main_window(None);
                        ui_clone.emit_json("app-sso-wakeup", serde_json::Value::Null);
                    });
                }
            }
        }
    });
    Some(port)
}

pub async fn list_oauth_providers(
    state: &RemoteAppState,
    cloud_url: Option<String>,
) -> Result<Vec<PublicOAuthProviderBrief>, String> {
    let (_mesh_url, control_origin) =
        resolve_mesh_and_control_urls(state, cloud_url.as_deref(), None);
    CloudClient::new(&control_origin)
        .fetch_public_oauth_providers("kuku-remote")
        .await
}

pub async fn start_app_sso_flow(
    state: &RemoteAppState,
    provider_hint: Option<String>,
    cloud_url: Option<String>,
    auth_scope: Option<String>,
) -> Result<AppSsoChallengeView, String> {
    if let Ok(mut guard) = sso_slot().lock() {
        let _ = guard.take();
    }

    let clean_auth_scope = auth_scope
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    let (mesh_cloud_url, control_origin) =
        resolve_mesh_and_control_urls(state, cloud_url.as_deref(), clean_auth_scope.as_deref());

    let mut verifier_bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut verifier_bytes);
    let code_verifier = hex_encode(&verifier_bytes);
    let code_challenge_sha256 = sha256_hex_str(&code_verifier);

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let est_expiry = now_epoch_ms() + 300_000;

    let bg_shutdown_rx = shutdown_rx.clone();
    #[cfg(not(mobile))]
    let loopback_port =
        spawn_desktop_wakeup_listener(state.ui_port(), shutdown_rx, est_expiry).await;
    #[cfg(mobile)]
    let loopback_port: Option<u16> = {
        let _ = (shutdown_rx, est_expiry);
        None
    };

    let req = CloudAppSsoStartRequest {
        product: "kuku-remote".to_owned(),
        auth_scope: clean_auth_scope,
        code_challenge_sha256,
        device_id: state.device_id.clone(),
        device_name: crate::resolve_local_device_name(&state.data_dir),
        os_platform: current_os_label().to_owned(),
        node_kind: crate::ops::current_node_kind(),
        apk_flavor: Some(active_apk_flavor()),
        public_key_hex: state.device_pubkey_hex.clone(),
        provider_hint: provider_hint
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty()),
        loopback_port,
    };

    let start_res = CloudClient::new(&control_origin)
        .app_sso_start(&req)
        .await?;

    let view = AppSsoChallengeView {
        ticket_id: start_res.ticket_id.clone(),
        verification_code: start_res.verification_code.clone(),
        authorize_url: start_res.authorize_url.clone(),
        control_origin: start_res.control_origin.clone(),
        expires_at_ms: start_res.expires_at_ms,
        status: "pending".into(),
        approved_email: None,
        approved_name: None,
        trust_mode: "trusted".into(),
        idle_timeout_mins: 30,
        session: None,
        oauth_providers: start_res.oauth_providers.clone(),
    };

    let bg_ticket_id = start_res.ticket_id.clone();
    let bg_expires_at = start_res.expires_at_ms;
    if let Ok(mut guard) = sso_slot().lock() {
        *guard = Some(AppSsoSlotState::Pending(ActiveAppSsoFlow {
            ticket_id: start_res.ticket_id,
            verification_code: start_res.verification_code,
            authorize_url: start_res.authorize_url,
            control_origin: start_res.control_origin,
            mesh_cloud_url,
            code_verifier,
            expires_at_ms: start_res.expires_at_ms,
            oauth_providers: start_res.oauth_providers,
            shutdown_tx,
        }));
    }

    state.ui_port().spawn_app_sso_poller(bg_ticket_id, bg_shutdown_rx, bg_expires_at);

    Ok(view)
}

pub async fn poll_app_sso_flow(
    state: &RemoteAppState,
    ticket_id: &str,
) -> Result<AppSsoChallengeView, String> {
    let _poll_guard = sso_poll_lock().lock().await;
    let clean_ticket = ticket_id.trim();
    let now = now_epoch_ms();
    let snapshot = {
        let Ok(mut guard) = sso_slot().lock() else {
            return Err("sso lock poisoned".into());
        };
        match guard.as_ref() {
            Some(AppSsoSlotState::Completed(done)) if done.ticket_id == clean_ticket => {
                return Ok((**done).clone());
            }
            None | Some(AppSsoSlotState::Completed(_)) => {
                return Ok(AppSsoChallengeView {
                    ticket_id: ticket_id.to_owned(),
                    verification_code: String::new(),
                    authorize_url: String::new(),
                    control_origin: String::new(),
                    expires_at_ms: 0,
                    status: "cancelled".into(),
                    approved_email: None,
                    approved_name: None,
                    trust_mode: "trusted".into(),
                    idle_timeout_mins: 30,
                    session: None,
                    oauth_providers: Vec::new(),
                });
            }
            Some(AppSsoSlotState::Pending(flow)) => {
                if flow.ticket_id != clean_ticket || flow.expires_at_ms <= now {
                    let expired_view = AppSsoChallengeView {
                        ticket_id: ticket_id.to_owned(),
                        verification_code: flow.verification_code.clone(),
                        authorize_url: flow.authorize_url.clone(),
                        control_origin: flow.control_origin.clone(),
                        expires_at_ms: flow.expires_at_ms,
                        status: "expired".into(),
                        approved_email: None,
                        approved_name: None,
                        trust_mode: "trusted".into(),
                        idle_timeout_mins: 30,
                        session: None,
                        oauth_providers: Vec::new(),
                    };
                    if flow.ticket_id == clean_ticket && flow.expires_at_ms <= now {
                        *guard = Some(AppSsoSlotState::Completed(Box::new(expired_view.clone())));
                    }
                    return Ok(expired_view);
                }
                (
                    flow.verification_code.clone(),
                    flow.authorize_url.clone(),
                    flow.control_origin.clone(),
                    flow.mesh_cloud_url.clone(),
                    flow.code_verifier.clone(),
                    flow.expires_at_ms,
                    flow.oauth_providers.clone(),
                )
            }
        }
    };

    let (
        verification_code,
        authorize_url,
        control_origin,
        mesh_cloud_url,
        mut verifier_copy,
        expires_at_ms,
        oauth_providers,
    ) = snapshot;

    let poll_req = CloudAppSsoPollRequest {
        code_verifier: verifier_copy.clone(),
        device_id: state.device_id.clone(),
    };
    kuku_remote::e2ee::zeroize_string(&mut verifier_copy);

    let poll_res = CloudClient::new(&control_origin)
        .app_sso_poll(clean_ticket, &poll_req)
        .await?;

    let tm_str = match poll_res.trust_mode {
        DeviceTrustMode::Temporary => "temporary",
        DeviceTrustMode::Trusted => "trusted",
        DeviceTrustMode::PivPortable => "piv_portable",
    }
    .to_owned();

    if poll_res.status == "approved"
        && let Some(login_resp) = poll_res.login
    {
        let session = crate::ops::activate_logged_in_session(
            state,
            login_resp,
            Some(mesh_cloud_url),
            poll_res.trust_mode,
            poll_res.idle_timeout_mins.clamp(5, 720),
        );
        let approved_view = AppSsoChallengeView {
            ticket_id: clean_ticket.to_owned(),
            verification_code,
            authorize_url,
            control_origin,
            expires_at_ms,
            status: "approved".into(),
            approved_email: poll_res.approved_email,
            approved_name: poll_res.approved_name,
            trust_mode: tm_str,
            idle_timeout_mins: poll_res.idle_timeout_mins,
            session: Some(session),
            oauth_providers,
        };
        if let Ok(mut guard) = sso_slot().lock()
            && matches!(
                guard.as_ref(),
                Some(AppSsoSlotState::Pending(f)) if f.ticket_id == clean_ticket
            )
        {
            *guard = Some(AppSsoSlotState::Completed(Box::new(approved_view.clone())));
        }
        let ui = state.ui_port();
        ui.show_main_window(None);
        ui.emit_json(
            "account-sso-approved",
            serde_json::to_value(&approved_view).unwrap_or_default(),
        );
        return Ok(approved_view);
    }

    let next_view = AppSsoChallengeView {
        ticket_id: clean_ticket.to_owned(),
        verification_code,
        authorize_url,
        control_origin,
        expires_at_ms,
        status: poll_res.status.clone(),
        approved_email: poll_res.approved_email,
        approved_name: poll_res.approved_name,
        trust_mode: tm_str,
        idle_timeout_mins: poll_res.idle_timeout_mins,
        session: None,
        oauth_providers,
    };

    if (poll_res.status == "expired" || poll_res.status == "cancelled")
        && let Ok(mut guard) = sso_slot().lock()
        && matches!(
            guard.as_ref(),
            Some(AppSsoSlotState::Pending(f)) if f.ticket_id == clean_ticket
        )
    {
        *guard = Some(AppSsoSlotState::Completed(Box::new(next_view.clone())));
    }

    Ok(next_view)
}

pub fn cancel_app_sso_flow() {
    if let Ok(mut guard) = sso_slot().lock()
        && matches!(*guard, Some(AppSsoSlotState::Pending(_)))
    {
        let _ = guard.take();
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthIdentityBinding {
    #[serde(alias = "providerCode")]
    pub provider_code: String,
    #[serde(default, alias = "providerName", skip_serializing_if = "Option::is_none")]
    pub provider_name: Option<String>,
    #[serde(alias = "providerSubject")]
    pub provider_subject: String,
    #[serde(default, alias = "providerEmail")]
    pub provider_email: Option<String>,
    #[serde(default, alias = "providerUsername")]
    pub provider_username: Option<String>,
    #[serde(
        default,
        alias = "providerAvatarUrl",
        alias = "providerAvatar",
        alias = "provider_avatar"
    )]
    pub provider_avatar_url: Option<String>,
    #[serde(alias = "boundAtMs")]
    pub bound_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthIdentitiesSnapshot {
    pub providers: Vec<PublicOAuthProviderBrief>,
    pub bindings: Vec<OAuthIdentityBinding>,
    #[serde(alias = "hasPassword")]
    pub has_password: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthBindStartResult {
    #[serde(alias = "authorizeUrl")]
    pub authorize_url: String,
    pub state: String,
    #[serde(alias = "expiresInSecs")]
    pub expires_in_secs: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthBindStatusResult {
    pub status: String,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

fn bind_wakeup_slot() -> &'static Mutex<Option<watch::Sender<bool>>> {
    static SLOT: OnceLock<Mutex<Option<watch::Sender<bool>>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

fn clear_bind_wakeup_listener() {
    if let Ok(mut guard) = bind_wakeup_slot().lock()
        && let Some(tx) = guard.take()
    {
        let _ = tx.send(true);
    }
}

fn build_oauth_http_client(no_proxy: bool) -> Result<reqwest::Client, String> {
    static PROXIED_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    static DIRECT_CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    let slot = if no_proxy { &DIRECT_CLIENT } else { &PROXIED_CLIENT };
    if let Some(client) = slot.get() {
        return Ok(client.clone());
    }
    let tls = kuku_remote::rustls_http_client_config()
        .map_err(|e| format!("failed to initialize TLS root certs: {e}"))?;
    let mut b = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .connect_timeout(std::time::Duration::from_millis(4500))
        .timeout(std::time::Duration::from_secs(12))
        .tcp_nodelay(true)
        .user_agent(concat!("KuKuRemote/", env!("CARGO_PKG_VERSION")));
    if no_proxy {
        b = b.no_proxy();
    } else {
        b = b.proxy(reqwest::Proxy::custom(
            kuku_remote::system_proxy::resolve_http_proxy_for_url,
        ));
    }
    let built = b
        .build()
        .map_err(|e| format!("failed to build OAuth HTTP client: {e}"))?;
    let _ = slot.set(built.clone());
    Ok(built)
}

fn extract_oauth_http_error(status: reqwest::StatusCode, text: &str) -> String {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(text) {
        if let Some(msg) = v
            .get("error")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return msg.trim().to_owned();
        }
        if let Some(msg) = v
            .get("message")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            return msg.trim().to_owned();
        }
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        format!("HTTP {}", status.as_u16())
    } else {
        trimmed.to_owned()
    }
}

async fn send_oauth_control_request<F>(
    control_origin: &str,
    build_req: F,
) -> Result<reqwest::Response, String>
where
    F: Fn(&reqwest::Client, &str) -> reqwest::RequestBuilder,
{
    let (eff_base, fallback_bases) =
        kuku_remote::cloud::resolve_effective_cloud_base_url(control_origin);
    let proxy_mode = kuku_remote::system_proxy::current_user_proxy_settings().mode;
    let direct_only = proxy_mode == kuku_remote::system_proxy::NetworkProxyMode::Direct;
    let is_custom_proxy = proxy_mode == kuku_remote::system_proxy::NetworkProxyMode::Custom;

    let mut bases = Vec::with_capacity(1 + fallback_bases.len());
    bases.push(eff_base);
    for fb in fallback_bases {
        if !bases.iter().any(|b| b == &fb) {
            bases.push(fb);
        }
    }

    let primary_client = build_oauth_http_client(direct_only)?;
    let mut last_err: Option<String> = None;

    for base in &bases {
        let res = build_req(&primary_client, base).send().await;
        match res {
            Ok(resp)
                if matches!(
                    resp.status(),
                    reqwest::StatusCode::BAD_GATEWAY
                        | reqwest::StatusCode::SERVICE_UNAVAILABLE
                        | reqwest::StatusCode::GATEWAY_TIMEOUT
                ) && bases.len() > 1 =>
            {
                last_err = Some(format!("HTTP {}", resp.status().as_u16()));
                continue;
            }
            Ok(resp) => return Ok(resp),
            Err(err) => {
                if !direct_only
                    && !is_custom_proxy
                    && (err.is_connect() || err.is_timeout())
                    && let Ok(direct_client) = build_oauth_http_client(true)
                    && let Ok(resp) = build_req(&direct_client, base).send().await
                {
                    return Ok(resp);
                }
                last_err = Some(kuku_remote::cloud::format_reqwest_error(&err));
            }
        }
    }

    Err(last_err.unwrap_or_else(|| "OAuth control request failed".into()))
}

fn resolve_oauth_control_and_token(
    data_dir: Option<&Path>,
    cloud_base_url: Option<&str>,
    access_token: Option<&str>,
) -> Result<(String, String), String> {
    let mut resolved_url = cloud_base_url
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let mut resolved_tok = access_token
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    if (resolved_url.is_none() || resolved_tok.is_none())
        && let Some(dir) = data_dir
        && !kuku_remote::portable::is_portable_mode()
        && let Some(persisted) = kuku_remote::load_cloud_session(dir)
    {
        if resolved_url.is_none() && !persisted.cloud_base_url.trim().is_empty() {
            resolved_url = Some(persisted.cloud_base_url.trim().to_owned());
        }
        if resolved_tok.is_none() && !persisted.access_token.trim().is_empty() {
            resolved_tok = Some(persisted.access_token.trim().to_owned());
        }
    }

    let token = resolved_tok.ok_or_else(|| "unauthorized: please sign in first".to_owned())?;
    let control_origin =
        resolve_control_center_origin_for_product("kuku-remote", resolved_url.as_deref());
    Ok((control_origin, token))
}

pub async fn list_my_oauth_identities(
    data_dir: &Path,
    cloud_base_url: Option<&str>,
    access_token: Option<&str>,
) -> Result<OAuthIdentitiesSnapshot, String> {
    let (control_origin, token) =
        resolve_oauth_control_and_token(Some(data_dir), cloud_base_url, access_token)?;
    let resp = send_oauth_control_request(&control_origin, |client, base| {
        client
            .get(format!("{base}/v1/auth/oauth/identities?product=kuku-remote"))
            .bearer_auth(&token)
    })
    .await?;

    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(extract_oauth_http_error(status, &text));
    }

    let mut snap = resp
        .json::<OAuthIdentitiesSnapshot>()
        .await
        .map_err(|e| format!("invalid OAuth identities JSON: {e}"))?;

    for binding in &mut snap.bindings {
        if binding
            .provider_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
            && let Some(p) = snap
                .providers
                .iter()
                .find(|p| p.provider_code == binding.provider_code)
        {
            binding.provider_name = Some(p.display_name.clone());
        }
        binding.provider_email = binding
            .provider_email
            .take()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        binding.provider_username = binding
            .provider_username
            .take()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        binding.provider_avatar_url = binding
            .provider_avatar_url
            .take()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
    }

    Ok(snap)
}

pub async fn start_oauth_bind_flow(
    ui: std::sync::Arc<dyn UiPort>,
    data_dir: &Path,
    cloud_base_url: Option<&str>,
    access_token: Option<&str>,
    provider_code: &str,
) -> Result<OAuthBindStartResult, String> {
    let clean_provider = provider_code.trim().to_ascii_lowercase();
    if clean_provider.is_empty() {
        return Err("provider_code is required".into());
    }
    let (control_origin, token) =
        resolve_oauth_control_and_token(Some(data_dir), cloud_base_url, access_token)?;

    clear_bind_wakeup_listener();
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let est_expiry = now_epoch_ms() + 300_000;

    #[cfg(not(mobile))]
    let loopback_port = spawn_desktop_wakeup_listener(ui, shutdown_rx, est_expiry).await;
    #[cfg(mobile)]
    let loopback_port: Option<u16> = {
        let _ = (ui, shutdown_rx, est_expiry);
        None
    };

    if let Ok(mut guard) = bind_wakeup_slot().lock() {
        *guard = Some(shutdown_tx);
    }

    let encoded_provider = percent_encode(&clean_provider);
    let body = serde_json::json!({
        "loopback_port": loopback_port,
        "product": "kuku-remote",
    });

    let resp = send_oauth_control_request(&control_origin, |client, base| {
        client
            .post(format!("{base}/v1/auth/oauth/{encoded_provider}/bind/start"))
            .bearer_auth(&token)
            .json(&body)
    })
    .await;

    let resp = match resp {
        Ok(r) => r,
        Err(err) => {
            clear_bind_wakeup_listener();
            return Err(err);
        }
    };

    let status = resp.status();
    if !status.is_success() {
        clear_bind_wakeup_listener();
        let text = resp.text().await.unwrap_or_default();
        return Err(extract_oauth_http_error(status, &text));
    }

    match resp.json::<OAuthBindStartResult>().await {
        Ok(res) => Ok(res),
        Err(err) => {
            clear_bind_wakeup_listener();
            Err(format!("invalid OAuth bind start JSON: {err}"))
        }
    }
}

pub async fn poll_oauth_bind_status(
    cloud_base_url: Option<&str>,
    access_token: Option<&str>,
    state_id: &str,
) -> Result<OAuthBindStatusResult, String> {
    let clean_state = state_id.trim();
    if clean_state.is_empty() {
        return Err("OAuth bind state is required".into());
    }
    let (control_origin, token) =
        resolve_oauth_control_and_token(None, cloud_base_url, access_token)?;
    let encoded_state = percent_encode(clean_state);
    let resp = send_oauth_control_request(&control_origin, |client, base| {
        client
            .get(format!("{base}/v1/auth/oauth/bind/{encoded_state}/status"))
            .bearer_auth(&token)
    })
    .await?;

    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(extract_oauth_http_error(status, &text));
    }

    let res = resp
        .json::<OAuthBindStatusResult>()
        .await
        .map_err(|e| format!("invalid OAuth bind status JSON: {e}"))?;
    if res.status == "success" || res.status == "error" {
        clear_bind_wakeup_listener();
    }
    Ok(res)
}

pub async fn unbind_oauth_provider(
    cloud_base_url: Option<&str>,
    access_token: Option<&str>,
    provider_code: &str,
) -> Result<(), String> {
    let clean_provider = provider_code.trim().to_ascii_lowercase();
    if clean_provider.is_empty() {
        return Err("provider_code is required".into());
    }
    let (control_origin, token) =
        resolve_oauth_control_and_token(None, cloud_base_url, access_token)?;
    let encoded_provider = percent_encode(&clean_provider);
    let resp = send_oauth_control_request(&control_origin, |client, base| {
        client
            .delete(format!("{base}/v1/auth/oauth/{encoded_provider}"))
            .bearer_auth(&token)
    })
    .await?;

    let status = resp.status();
    if !status.is_success() {
        let text = resp.text().await.unwrap_or_default();
        return Err(extract_oauth_http_error(status, &text));
    }
    Ok(())
}
