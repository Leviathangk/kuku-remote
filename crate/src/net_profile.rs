//! Live, hot-reloadable `DynamicNetworkProfile` runtime store for `kuku-remote`.
//!
//! - Boots in `0ms` from persisted `dynamic_net_profile.json` (or safe compiled defaults).
//! - Updates atomically in `<50ms` when `KuKu Cloud` pushes `SignalEnvelope::NetworkProfileUpdated`,
//!   returns `Registered`, or responds to `GET /v1/public/network-profile`.
//! - Propagates higher-revision profiles peer-to-peer during KRP `Welcome` handshakes so even
//!   pure offline LAN devices inherit updated network & QoS tuning without rebuilding clients.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
#[cfg(feature = "cloud")]
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

use kuku_proto::{DynamicNetworkProfile, OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX, SignedCloudEndpointDirective};
use serde::{Deserialize, Serialize};

/// User-configured local bitrate ceiling overrides (kbps).
///
/// Applied strictly locally on top of the active Cloud/P2P `DynamicNetworkProfile` so Cloud
/// updates and peer `Welcome` handshakes never overwrite user overrides, while outbound `Welcome`
/// handshakes keep propagating the unmodified cloud profile.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalNetworkProfileOverride {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lan_auto_bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wan_p2p_auto_bitrate_kbps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_auto_bitrate_kbps: Option<u32>,
}

impl LocalNetworkProfileOverride {
    /// Clamps any populated override field to the exact operational bounds enforced by
    /// `DynamicNetworkProfile::sanitized()`.
    pub fn sanitized(&self) -> Self {
        Self {
            lan_auto_bitrate_kbps: self.lan_auto_bitrate_kbps.map(|v| v.clamp(1_500, 100_000)),
            wan_p2p_auto_bitrate_kbps: self
                .wan_p2p_auto_bitrate_kbps
                .map(|v| v.clamp(1_000, 80_000)),
            relay_auto_bitrate_kbps: self.relay_auto_bitrate_kbps.map(|v| v.clamp(800, 50_000)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.lan_auto_bitrate_kbps.is_none()
            && self.wan_p2p_auto_bitrate_kbps.is_none()
            && self.relay_auto_bitrate_kbps.is_none()
    }
}

fn apply_local_override(
    cloud: &DynamicNetworkProfile,
    ov: &LocalNetworkProfileOverride,
) -> DynamicNetworkProfile {
    let ov = ov.sanitized();
    let mut out = cloud.sanitized();
    if let Some(v) = ov.lan_auto_bitrate_kbps {
        out.lan_auto_bitrate_kbps = v.clamp(1_500, 100_000);
    }
    if let Some(v) = ov.wan_p2p_auto_bitrate_kbps {
        out.wan_p2p_auto_bitrate_kbps = v.clamp(1_000, 80_000);
    }
    if let Some(v) = ov.relay_auto_bitrate_kbps {
        out.relay_auto_bitrate_kbps = v.clamp(800, 50_000);
    }
    out
}

struct NetProfileSlot {
    cloud_profile: DynamicNetworkProfile,
    local_override: LocalNetworkProfileOverride,
    cache_path: Option<PathBuf>,
    override_path: Option<PathBuf>,
}

static ACTIVE_NET_PROFILE: OnceLock<RwLock<NetProfileSlot>> = OnceLock::new();

fn slot() -> &'static RwLock<NetProfileSlot> {
    ACTIVE_NET_PROFILE.get_or_init(|| {
        RwLock::new(NetProfileSlot {
            cloud_profile: DynamicNetworkProfile::default(),
            local_override: LocalNetworkProfileOverride::default(),
            cache_path: None,
            override_path: None,
        })
    })
}

/// Returns a snapshot of the currently active `DynamicNetworkProfile` with local overrides applied.
pub fn active_network_profile() -> DynamicNetworkProfile {
    slot()
        .read()
        .map(|g| apply_local_override(&g.cloud_profile, &g.local_override))
        .unwrap_or_default()
}

/// Returns the unmodified Cloud/P2P `DynamicNetworkProfile` (without local overrides) for
/// outbound P2P `Welcome` handshakes so local overrides stay strictly local.
pub fn shared_cloud_network_profile() -> DynamicNetworkProfile {
    slot()
        .read()
        .map(|g| g.cloud_profile.clone())
        .unwrap_or_default()
}

/// Returns the currently active local bitrate ceiling override settings.
pub fn get_local_network_profile_override() -> LocalNetworkProfileOverride {
    slot()
        .read()
        .map(|g| g.local_override.clone())
        .unwrap_or_default()
}

/// Updates and persists `<data_dir>/dynamic_net_profile_override.json` (removing the file when all
/// fields are `None`), returning the resulting effective `DynamicNetworkProfile`.
pub fn set_local_network_profile_override(
    incoming: LocalNetworkProfileOverride,
) -> DynamicNetworkProfile {
    let clean = incoming.sanitized();
    let mut write_target: Option<(PathBuf, Option<String>)> = None;
    let active = if let Ok(mut g) = slot().write() {
        g.local_override = clean.clone();
        if let Some(ref p) = g.override_path {
            if clean.is_empty() {
                write_target = Some((p.clone(), None));
            } else if let Ok(json) = serde_json::to_string_pretty(&clean) {
                write_target = Some((p.clone(), Some(json)));
            }
        }
        apply_local_override(&g.cloud_profile, &g.local_override)
    } else {
        DynamicNetworkProfile::default()
    };

    if let Some((path, maybe_json)) = write_target {
        match maybe_json {
            Some(json) => {
                let _ = crate::vault::atomic_write_string(&path, &json);
            }
            None => {
                let _ = fs::remove_file(path);
            }
        }
    }
    active
}

/// Initializes local disk persistence (`<data_dir>/dynamic_net_profile.json` and
/// `<data_dir>/dynamic_net_profile_override.json`) at app boot in `0ms`.
pub fn init_network_profile_cache(data_dir: &Path) -> DynamicNetworkProfile {
    let path = data_dir.join("dynamic_net_profile.json");
    let override_path = data_dir.join("dynamic_net_profile_override.json");
    let loaded = fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<DynamicNetworkProfile>(&raw).ok())
        .map(|p| p.sanitized());
    let loaded_override = fs::read_to_string(&override_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<LocalNetworkProfileOverride>(&raw).ok())
        .map(|o| o.sanitized());

    if let Ok(mut g) = slot().write() {
        g.cache_path = Some(path);
        g.override_path = Some(override_path);
        if let Some(p) = loaded
            && p.revision >= g.cloud_profile.revision
        {
            g.cloud_profile = p;
        }
        g.local_override = loaded_override.unwrap_or_default();
        return apply_local_override(&g.cloud_profile, &g.local_override);
    }
    DynamicNetworkProfile::default()
}

/// Applies an incoming unsigned `DynamicNetworkProfile` if `force` is true (direct Cloud pull/push)
/// or if `incoming.revision >= current.revision` (peer-to-peer KRP propagation), persisting to disk.
///
/// Zero Server-Trust Invariant: Unsigned profiles NEVER modify `preferred_cloud_base_url` or
/// `fallback_cloud_base_urls`; only [`apply_verified_endpoint_directive`] (verified against the
/// air-gapped offline `OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX`) may update control-plane endpoints.
pub fn apply_network_profile(incoming: DynamicNetworkProfile, force: bool) -> DynamicNetworkProfile {
    let mut clean = incoming.sanitized_untrusted();
    let mut persist_target: Option<(PathBuf, String)> = None;
    let current = if let Ok(mut g) = slot().write() {
        if force || clean.revision >= g.cloud_profile.revision {
            clean.preferred_cloud_base_url = g.cloud_profile.preferred_cloud_base_url.clone();
            clean.fallback_cloud_base_urls = g.cloud_profile.fallback_cloud_base_urls.clone();
            g.cloud_profile = clean;
            if let Some(ref p) = g.cache_path
                && let Ok(json) = serde_json::to_string_pretty(&g.cloud_profile)
            {
                persist_target = Some((p.clone(), json));
            }
        }
        apply_local_override(&g.cloud_profile, &g.local_override)
    } else {
        clean
    };

    if let Some((path, json)) = persist_target {
        let _ = crate::vault::atomic_write_string(&path, &json);
    }
    current
}

/// Verifies `directive` strictly against the compiled-in offline [`OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX`]
/// (never trusting any dynamically fetched server key) before updating `preferred_cloud_base_url`.
pub fn apply_verified_endpoint_directive(
    directive: &SignedCloudEndpointDirective,
    allow_loopback: bool,
) -> Result<DynamicNetworkProfile, String> {
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    directive.verify_with_authority_pubkey(
        OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX,
        now_ms,
        allow_loopback,
    )?;
    let mut persist_target: Option<(PathBuf, String)> = None;
    let out = if let Ok(mut g) = slot().write() {
        g.cloud_profile.preferred_cloud_base_url = Some(
            directive
                .primary_cloud_base_url
                .trim()
                .trim_end_matches('/')
                .to_owned(),
        );
        g.cloud_profile.fallback_cloud_base_urls = directive
            .fallback_cloud_base_urls
            .iter()
            .map(|u| u.trim().trim_end_matches('/').to_owned())
            .filter(|u| !u.is_empty())
            .take(6)
            .collect();
        g.cloud_profile.revision = g.cloud_profile.revision.saturating_add(1);
        if let Some(ref p) = g.cache_path
            && let Ok(json) = serde_json::to_string_pretty(&g.cloud_profile)
        {
            persist_target = Some((p.clone(), json));
        }
        apply_local_override(&g.cloud_profile, &g.local_override)
    } else {
        return Err("network profile lock poisoned".into());
    };
    if let Some((path, json)) = persist_target {
        let _ = crate::vault::atomic_write_string(&path, &json);
    }
    Ok(out)
}

/// Fetches the latest `DynamicNetworkProfile` from `GET {cloud_base_url}/v1/public/network-profile`
/// and applies it live in RAM + local disk cache.
#[cfg(feature = "cloud")]
pub async fn refresh_network_profile_from_cloud(
    cloud_base_url: &str,
) -> Result<DynamicNetworkProfile, String> {
    let base = cloud_base_url.trim().trim_end_matches('/');
    if base.is_empty() {
        return Err("empty cloud base URL".into());
    }
    let url = format!("{base}/v1/public/network-profile");
    let tls_cfg = crate::ws::rustls_http_client_config().map_err(|e| e.to_string())?;
    let client = reqwest::Client::builder()
        .use_preconfigured_tls(tls_cfg)
        .proxy(reqwest::Proxy::custom(
            crate::system_proxy::resolve_http_proxy_for_url,
        ))
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(&url)
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| format!("network profile fetch failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("network profile HTTP {}", resp.status()));
    }
    if let Some(cc) = resp
        .headers()
        .get(kuku_proto::HEADER_CLIENT_COUNTRY)
        .and_then(|v| v.to_str().ok())
    {
        crate::mobile_antifraud::record_observed_client_country(Some(cc));
    }
    let parsed: DynamicNetworkProfile = resp
        .json()
        .await
        .map_err(|e| format!("invalid network profile JSON: {e}"))?;
    Ok(apply_network_profile(parsed, true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static TEST_MUTEX: Mutex<()> = Mutex::new(());

    struct TempDataDir(PathBuf);

    impl TempDataDir {
        fn new(tag: &str) -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let dir = std::env::temp_dir().join(format!(
                "kuku_net_profile_{tag}_{}_{}",
                std::process::id(),
                nonce
            ));
            let _ = fs::create_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for TempDataDir {
        fn drop(&mut self) {
            if let Ok(mut g) = slot().write() {
                g.cache_path = None;
                g.override_path = None;
                g.local_override = LocalNetworkProfileOverride::default();
            }
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn sanitizes_bounds_and_persists_higher_revisions() {
        let _guard = TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let raw = DynamicNetworkProfile {
            revision: 5,
            stun_servers: vec!["".into(), "stun.qq.com:3478".into()],
            lan_probe_timeout_ms: 10, // clamped -> 150
            wan_max_inflight_kb: 99_999, // clamped -> 8192
            ..Default::default()
        };
        let applied = apply_network_profile(raw, true);
        assert_eq!(applied.revision, 5);
        assert_eq!(applied.lan_probe_timeout_ms, 150);
        assert_eq!(applied.wan_max_inflight_kb, 8192);
        assert_eq!(applied.stun_servers, vec!["stun.qq.com:3478".to_owned()]);

        // Stale lower revision from peer handshake must NOT downgrade active profile
        let stale = DynamicNetworkProfile {
            revision: 2,
            lan_default_fps: 30,
            ..Default::default()
        };
        let after = apply_network_profile(stale, false);
        assert_eq!(after.revision, 5);
        assert_eq!(after.lan_default_fps, 60);
    }

    #[test]
    fn local_override_sanitizes_bounds() {
        let low = LocalNetworkProfileOverride {
            lan_auto_bitrate_kbps: Some(100),
            wan_p2p_auto_bitrate_kbps: Some(100),
            relay_auto_bitrate_kbps: Some(100),
        }
        .sanitized();
        assert_eq!(low.lan_auto_bitrate_kbps, Some(1_500));
        assert_eq!(low.wan_p2p_auto_bitrate_kbps, Some(1_000));
        assert_eq!(low.relay_auto_bitrate_kbps, Some(800));

        let high = LocalNetworkProfileOverride {
            lan_auto_bitrate_kbps: Some(200_000),
            wan_p2p_auto_bitrate_kbps: Some(200_000),
            relay_auto_bitrate_kbps: Some(200_000),
        }
        .sanitized();
        assert_eq!(high.lan_auto_bitrate_kbps, Some(100_000));
        assert_eq!(high.wan_p2p_auto_bitrate_kbps, Some(80_000));
        assert_eq!(high.relay_auto_bitrate_kbps, Some(50_000));
    }

    #[test]
    fn local_override_persists_survives_cloud_updates_keeps_shared_clean_and_resets() {
        let _guard = TEST_MUTEX.lock().unwrap_or_else(|e| e.into_inner());
        let dir = TempDataDir::new("override");

        let _ = init_network_profile_cache(&dir.0);
        let cloud_base = DynamicNetworkProfile {
            revision: 10,
            lan_auto_bitrate_kbps: 20_000,
            wan_p2p_auto_bitrate_kbps: 12_000,
            relay_auto_bitrate_kbps: 6_000,
            ..Default::default()
        };
        let _ = apply_network_profile(cloud_base, true);

        // Set partial local override with out-of-range value to confirm clamping + partial merge
        let active = set_local_network_profile_override(LocalNetworkProfileOverride {
            lan_auto_bitrate_kbps: Some(45_000),
            wan_p2p_auto_bitrate_kbps: None,
            relay_auto_bitrate_kbps: Some(500), // clamped -> 800
        });
        assert_eq!(active.lan_auto_bitrate_kbps, 45_000);
        assert_eq!(active.wan_p2p_auto_bitrate_kbps, 12_000);
        assert_eq!(active.relay_auto_bitrate_kbps, 800);
        assert_eq!(
            get_local_network_profile_override(),
            LocalNetworkProfileOverride {
                lan_auto_bitrate_kbps: Some(45_000),
                wan_p2p_auto_bitrate_kbps: None,
                relay_auto_bitrate_kbps: Some(800),
            }
        );

        // Disk file persisted under data_dir
        let override_file = dir.0.join("dynamic_net_profile_override.json");
        assert!(override_file.exists());

        // Reloading from disk restores both cloud_profile and local_override
        let reloaded = init_network_profile_cache(&dir.0);
        assert_eq!(reloaded.lan_auto_bitrate_kbps, 45_000);
        assert_eq!(reloaded.wan_p2p_auto_bitrate_kbps, 12_000);
        assert_eq!(reloaded.relay_auto_bitrate_kbps, 800);

        // Shared cloud profile for Welcome handshakes MUST remain untouched by local overrides
        let shared = shared_cloud_network_profile();
        assert_eq!(shared.lan_auto_bitrate_kbps, 20_000);
        assert_eq!(shared.wan_p2p_auto_bitrate_kbps, 12_000);
        assert_eq!(shared.relay_auto_bitrate_kbps, 6_000);

        // Subsequent Cloud/P2P update MUST NOT clobber local overrides, while non-overridden fields update
        let updated_cloud = DynamicNetworkProfile {
            revision: 11,
            lan_auto_bitrate_kbps: 25_000,
            wan_p2p_auto_bitrate_kbps: 18_000,
            relay_auto_bitrate_kbps: 9_000,
            ..Default::default()
        };
        let after_cloud = apply_network_profile(updated_cloud, true);
        assert_eq!(after_cloud.lan_auto_bitrate_kbps, 45_000);
        assert_eq!(after_cloud.wan_p2p_auto_bitrate_kbps, 18_000);
        assert_eq!(after_cloud.relay_auto_bitrate_kbps, 800);
        assert_eq!(shared_cloud_network_profile().lan_auto_bitrate_kbps, 25_000);
        assert_eq!(shared_cloud_network_profile().relay_auto_bitrate_kbps, 9_000);

        // Clearing all overrides reverts active profile to cloud_profile values & removes file
        let reverted = set_local_network_profile_override(LocalNetworkProfileOverride::default());
        assert_eq!(reverted.lan_auto_bitrate_kbps, 25_000);
        assert_eq!(reverted.wan_p2p_auto_bitrate_kbps, 18_000);
        assert_eq!(reverted.relay_auto_bitrate_kbps, 9_000);
        assert_eq!(active_network_profile().lan_auto_bitrate_kbps, 25_000);
        assert!(!override_file.exists());
        let _ = apply_network_profile(DynamicNetworkProfile::default(), true);
    }

    #[test]
    fn apply_local_override_preserves_legacy_default_numbers_without_remigrating_user_override() {
        let uncustomized_default = DynamicNetworkProfile::default();
        let ov = LocalNetworkProfileOverride {
            lan_auto_bitrate_kbps: Some(20_000),
            wan_p2p_auto_bitrate_kbps: Some(12_000),
            relay_auto_bitrate_kbps: Some(6_000),
        };
        let with_ov = apply_local_override(&uncustomized_default, &ov);
        assert_eq!(with_ov.lan_auto_bitrate_kbps, 20_000);
        assert_eq!(with_ov.wan_p2p_auto_bitrate_kbps, 12_000);
        assert_eq!(with_ov.relay_auto_bitrate_kbps, 6_000);

        // Uncustomized legacy cloud default WITHOUT local override still migrates via cloud.sanitized().
        let legacy_cloud = DynamicNetworkProfile {
            revision: 1,
            updated_at_ms: 0,
            profile_label: "balanced_default".into(),
            lan_auto_bitrate_kbps: 20_000,
            wan_p2p_auto_bitrate_kbps: 12_000,
            relay_auto_bitrate_kbps: 6_000,
            ..Default::default()
        };
        let without_ov = apply_local_override(&legacy_cloud, &LocalNetworkProfileOverride::default());
        assert_eq!(without_ov.lan_auto_bitrate_kbps, 50_000);
        assert_eq!(without_ov.wan_p2p_auto_bitrate_kbps, 24_000);
        assert_eq!(without_ov.relay_auto_bitrate_kbps, 10_000);
    }
}
