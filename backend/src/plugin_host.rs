//! Client microkernel plugin host (`<data_dir>/plugins/`), isolated config + AEAD secret store,
//! 2-strike runtime fault quarantine, verified `.kpk` package installation, Kill-Switch CRL
//! enforcement, `kukuplugin://` asset resolver with zero-egress CSP, KRP extension guards,
//! and privileged pre-login service hard-disable locks.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use kuku_apk::zip_reader::{ZipSliceIndex, ZipSource};
use kuku_proto::ext::{MAX_DIRECTORY_EXT_BYTES, is_valid_ext_schema};
use kuku_remote::e2ee::{open_secret_at_rest, seal_secret_at_rest};
use kuku_remote::plugin_pkg::{
    HOST_PLUGIN_API_VERSION, KpkManifest, PluginRevocationItem, SignedPluginRevocationList,
    is_plugin_version_revoked, is_safe_archive_entry_path, is_ssrf_blocked_domain,
    permission_allows_https_host, scan_kpk_archive_bytes, verify_revocation_list_signature,
};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const PLUGINS_SUBDIR: &str = "plugins";
pub const PLUGINS_STATE_FILE: &str = "plugins-state.json";
pub const PLUGINS_CONFIGS_SUBDIR: &str = "configs";
pub const PLUGINS_SECRETS_SUBDIR: &str = "secrets";
pub const PLUGINS_PACKAGES_SUBDIR: &str = "packages";
pub const PLUGINS_CRL_FILE: &str = "revoked_plugins.json";
pub const PLUGINS_MASTER_KEY_FILE: &str = "plugin_vault.key";

pub const PLUGIN_QUARANTINE_WINDOW_MS: u64 = 5 * 60 * 1000;
pub const PLUGIN_QUARANTINE_STRIKE_LIMIT: u32 = 2;
pub const MAX_PLUGIN_CONFIG_BYTES: usize = 256 * 1024;

static PLUGIN_HOST_LOCK: Mutex<()> = Mutex::new(());

/// Returns `true` when compiled for an App Store stable compliance channel (`--features store-channel`).
pub const fn is_store_channel_build() -> bool {
    cfg!(feature = "store-channel")
}

/// Returns `true` when runtime dynamic `.kpk` download/install is compiled into this binary.
/// Physically disabled on `store-channel`, iOS, and store Android controller builds.
pub const fn is_dynamic_plugins_allowed() -> bool {
    !cfg!(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
}

/// Hard-disable lock for privileged `SYSTEM` / `root` pre-login daemon processes.
/// Prevents `User -> SYSTEM/root` local privilege escalation via user-writable plugin directories.
pub fn are_plugins_hard_disabled_for_dir(data_dir: &Path) -> bool {
    if crate::linux_service::is_linux_prelogin_service_mode()
        || crate::win_service::is_windows_service_mode()
    {
        return true;
    }
    let raw = data_dir.to_string_lossy();
    let lower = raw.to_ascii_lowercase();
    if lower.contains("systemhost")
        || raw == crate::win_service::WINDOWS_SYSTEM_HOST_DATA_DIR
        || raw == crate::linux_service::LINUX_SYSTEM_HOST_DATA_DIR
    {
        return true;
    }
    std::env::args().any(|arg| {
        matches!(
            arg.as_str(),
            "--windows-service"
                | "--linux-prelogin-service"
                | "--loginwindow-agent"
                | "--uac-helper"
        )
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn sanitize_plugin_id(raw: &str) -> Result<String, String> {
    let clean = raw.trim();
    if clean.is_empty()
        || clean.len() > 80
        || !clean
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
        || clean.contains("..")
    {
        return Err(format!("invalid plugin id '{clean}'"));
    }
    Ok(clean.to_owned())
}

fn plugins_root(data_dir: &Path) -> PathBuf {
    data_dir.join(PLUGINS_SUBDIR)
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("create dir failed: {e}"))?;
    }
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut f = File::create(&tmp).map_err(|e| format!("create temp file failed: {e}"))?;
    f.write_all(bytes)
        .and_then(|()| f.flush())
        .and_then(|()| f.sync_data())
        .map_err(|e| format!("write temp file failed: {e}"))?;
    drop(f);
    #[cfg(not(unix))]
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("atomic rename failed: {e}")
    })
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginRuntimeEntry {
    pub installed: bool,
    pub enabled: bool,
    pub version: String,
    #[serde(default = "default_source")]
    pub source: String,
    #[serde(default)]
    pub fault_count: u32,
    #[serde(default)]
    pub first_fault_at_ms: u64,
    #[serde(default)]
    pub quarantined: bool,
    #[serde(default)]
    pub last_error: Option<String>,
}

fn default_source() -> String {
    "bundled".to_owned()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PluginHostStateDoc {
    pub schema_version: u32,
    pub profile: String,
    #[serde(default)]
    pub plugins: BTreeMap<String, PluginRuntimeEntry>,
    #[serde(default)]
    pub migration_dismissed: bool,
}

impl Default for PluginHostStateDoc {
    fn default() -> Self {
        Self {
            schema_version: 1,
            profile: if is_store_channel_build() {
                "store".to_owned()
            } else {
                "minimal".to_owned()
            },
            plugins: BTreeMap::new(),
            migration_dismissed: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginHostSnapshotView {
    pub hard_disabled: bool,
    pub store_channel: bool,
    pub dynamic_plugins_allowed: bool,
    pub host_plugin_api: u32,
    pub state: PluginHostStateDoc,
    pub legacy_migration_candidates: Vec<String>,
    pub revoked_plugin_ids: Vec<String>,
    #[serde(default)]
    pub installed_manifests: BTreeMap<String, KpkManifest>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct PluginIsolatedConfigBundle {
    pub plugin_id: String,
    pub plain: serde_json::Map<String, serde_json::Value>,
    pub secrets: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActivePluginHandshakeItem {
    pub id: String,
    pub version: String,
    pub api: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginAssetHttpResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub csp: Option<String>,
    pub body: Vec<u8>,
}

fn load_state_unlocked(data_dir: &Path) -> PluginHostStateDoc {
    let path = plugins_root(data_dir).join(PLUGINS_STATE_FILE);
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<PluginHostStateDoc>(&raw).ok())
        .unwrap_or_default()
}

fn save_state_unlocked(data_dir: &Path, doc: &PluginHostStateDoc) -> Result<(), String> {
    let path = plugins_root(data_dir).join(PLUGINS_STATE_FILE);
    let json = serde_json::to_vec_pretty(doc).map_err(|e| e.to_string())?;
    atomic_write_bytes(&path, &json)
}

fn load_revocation_items_unlocked(data_dir: &Path) -> Vec<PluginRevocationItem> {
    let path = plugins_root(data_dir).join(PLUGINS_CRL_FILE);
    fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str::<SignedPluginRevocationList>(&raw).ok())
        .map(|crl| crl.items)
        .unwrap_or_default()
}

/// Persists a verified Kill-Switch CRL to `<data_dir>/plugins/revoked_plugins.json` and
/// immediately disables any currently active plugin matching the revocation list.
pub fn apply_signed_revocation_list(
    data_dir: &Path,
    crl: &SignedPluginRevocationList,
    kill_switch_pubkey_hex: &str,
) -> Result<Vec<String>, String> {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Err("plugins are hard-disabled in privileged service mode".to_owned());
    }
    verify_revocation_list_signature(crl, kill_switch_pubkey_hex)?;
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let path = plugins_root(data_dir).join(PLUGINS_CRL_FILE);
    let bytes = serde_json::to_vec_pretty(crl).map_err(|e| e.to_string())?;
    atomic_write_bytes(&path, &bytes)?;

    let mut state = load_state_unlocked(data_dir);
    let mut disabled = Vec::new();
    let mut mutated = false;
    for (id, entry) in &mut state.plugins {
        if let Some(hit) = is_plugin_version_revoked(&crl.items, id, &entry.version) {
            if entry.enabled || !entry.quarantined {
                entry.enabled = false;
                entry.quarantined = true;
                entry.last_error = Some(format!("revoked: {}", hit.reason_code));
                disabled.push(id.clone());
                mutated = true;
            }
        } else if entry.quarantined
            && entry
                .last_error
                .as_deref()
                .is_some_and(|e| e.starts_with("revoked:"))
        {
            entry.quarantined = false;
            entry.last_error = None;
            mutated = true;
        }
    }
    if mutated {
        save_state_unlocked(data_dir, &state)?;
    }
    Ok(disabled)
}

fn load_or_create_vault_key_unlocked(data_dir: &Path) -> Result<[u8; 32], String> {
    let key_path = plugins_root(data_dir).join(PLUGINS_MASTER_KEY_FILE);
    if let Ok(raw) = fs::read(&key_path)
        && raw.len() == 32
    {
        let mut out = [0u8; 32];
        out.copy_from_slice(&raw);
        return Ok(out);
    }
    let mut key = [0u8; 32];
    rand::rng().fill_bytes(&mut key);
    atomic_write_bytes(&key_path, &key)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&key_path, fs::Permissions::from_mode(0o600));
    }
    Ok(key)
}

fn load_installed_manifests_unlocked(
    data_dir: &Path,
    state: &PluginHostStateDoc,
) -> BTreeMap<String, KpkManifest> {
    if is_store_channel_build() {
        return BTreeMap::new();
    }
    let mut out = BTreeMap::new();
    let pkgs_dir = plugins_root(data_dir).join(PLUGINS_PACKAGES_SUBDIR);
    for (id, entry) in &state.plugins {
        if !entry.installed {
            continue;
        }
        let manifest_path = pkgs_dir
            .join(format!("{id}@{}", entry.version))
            .join("manifest.json");
        if let Ok(raw) = fs::read_to_string(&manifest_path)
            && let Ok(parsed) = serde_json::from_str::<KpkManifest>(&raw)
        {
            out.insert(id.clone(), parsed);
        }
    }
    out
}

/// Returns a complete snapshot of the plugin host state, enforcing privileged hard-disable locks.
pub fn get_plugin_host_snapshot(data_dir: &Path) -> PluginHostSnapshotView {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return PluginHostSnapshotView {
            hard_disabled: true,
            store_channel: is_store_channel_build(),
            dynamic_plugins_allowed: false,
            host_plugin_api: HOST_PLUGIN_API_VERSION,
            state: PluginHostStateDoc::default(),
            legacy_migration_candidates: Vec::new(),
            revoked_plugin_ids: Vec::new(),
            installed_manifests: BTreeMap::new(),
        };
    }
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let state = load_state_unlocked(data_dir);
    let revocations = load_revocation_items_unlocked(data_dir);
    let revoked_plugin_ids: Vec<String> = revocations
        .iter()
        .map(|r| r.plugin_id.clone())
        .collect();
    let installed_manifests = load_installed_manifests_unlocked(data_dir, &state);
    PluginHostSnapshotView {
        hard_disabled: false,
        store_channel: is_store_channel_build(),
        dynamic_plugins_allowed: is_dynamic_plugins_allowed(),
        host_plugin_api: HOST_PLUGIN_API_VERSION,
        state,
        legacy_migration_candidates: detect_legacy_disk_migrations(data_dir),
        revoked_plugin_ids,
        installed_manifests,
    }
}

/// Enables, disables, or removes a plugin state entry. Preserves isolated configs unless `purge_config` is `true`.
pub fn set_plugin_state(
    data_dir: &Path,
    plugin_id: &str,
    installed: bool,
    enabled: bool,
    version: &str,
    source: &str,
    purge_config: bool,
) -> Result<PluginHostStateDoc, String> {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Err("plugins are hard-disabled in privileged service mode".to_owned());
    }
    let id = sanitize_plugin_id(plugin_id)?;
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let revocations = load_revocation_items_unlocked(data_dir);
    if enabled && is_plugin_version_revoked(&revocations, &id, version).is_some() {
        return Err(format!("plugin '{id}' version '{version}' has been revoked"));
    }
    let mut state = load_state_unlocked(data_dir);
    if !installed && !is_store_channel_build() {
        // Remove extracted dynamic packages for this plugin id.
        let pkgs_dir = plugins_root(data_dir).join(PLUGINS_PACKAGES_SUBDIR);
        let prefix = format!("{id}@");
        if let Ok(entries) = fs::read_dir(&pkgs_dir) {
            for e in entries.flatten() {
                let p = e.path();
                if p.is_dir()
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.starts_with(&prefix))
                {
                    let _ = fs::remove_dir_all(&p);
                }
            }
        }
        if purge_config {
            let _ = fs::remove_file(
                plugins_root(data_dir)
                    .join(PLUGINS_CONFIGS_SUBDIR)
                    .join(format!("{id}.json")),
            );
            let _ = fs::remove_file(
                plugins_root(data_dir)
                    .join(PLUGINS_SECRETS_SUBDIR)
                    .join(format!("{id}.enc")),
            );
        }
        if !id.starts_with("kuku.") {
            state.plugins.remove(&id);
            save_state_unlocked(data_dir, &state)?;
            return Ok(state);
        }
    }
    let prev = state.plugins.get(&id).cloned();
    let quarantined = prev.as_ref().is_some_and(|p| p.quarantined);
    state.plugins.insert(
        id,
        PluginRuntimeEntry {
            installed,
            enabled: installed && !quarantined && enabled,
            version: if version.trim().is_empty() {
                "1.0.0".to_owned()
            } else {
                version.trim().to_owned()
            },
            source: if source == "market" {
                "market".to_owned()
            } else {
                "bundled".to_owned()
            },
            fault_count: prev.as_ref().map(|p| p.fault_count).unwrap_or(0),
            first_fault_at_ms: prev.as_ref().map(|p| p.first_fault_at_ms).unwrap_or(0),
            quarantined,
            last_error: prev.and_then(|p| p.last_error),
        },
    );
    save_state_unlocked(data_dir, &state)?;
    Ok(state)
}

/// Reads a plugin's isolated plain JSON config and AEAD-decrypted secrets.
pub fn get_plugin_isolated_config(
    data_dir: &Path,
    plugin_id: &str,
) -> Result<PluginIsolatedConfigBundle, String> {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Err("plugins are hard-disabled in privileged service mode".to_owned());
    }
    let id = sanitize_plugin_id(plugin_id)?;
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let cfg_path = plugins_root(data_dir)
        .join(PLUGINS_CONFIGS_SUBDIR)
        .join(format!("{id}.json"));
    let plain = fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|raw| serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&raw).ok())
        .unwrap_or_default();

    let sec_path = plugins_root(data_dir)
        .join(PLUGINS_SECRETS_SUBDIR)
        .join(format!("{id}.enc"));
    let mut secrets = BTreeMap::new();
    if let Ok(raw) = fs::read_to_string(&sec_path)
        && let Ok(enc_map) = serde_json::from_str::<BTreeMap<String, String>>(&raw)
        && let Ok(key) = load_or_create_vault_key_unlocked(data_dir)
    {
        for (k, ct) in enc_map {
            if let Ok(pt) = open_secret_at_rest(&key, &ct) {
                secrets.insert(k, pt);
            }
        }
    }

    Ok(PluginIsolatedConfigBundle {
        plugin_id: id,
        plain,
        secrets,
    })
}

/// Saves a plugin's isolated plain config and AEAD-seals its secrets separately.
pub fn save_plugin_isolated_config(
    data_dir: &Path,
    plugin_id: &str,
    plain: serde_json::Map<String, serde_json::Value>,
    secrets: BTreeMap<String, String>,
) -> Result<(), String> {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Err("plugins are hard-disabled in privileged service mode".to_owned());
    }
    let id = sanitize_plugin_id(plugin_id)?;
    let plain_bytes = serde_json::to_vec_pretty(&plain).map_err(|e| e.to_string())?;
    if plain_bytes.len() > MAX_PLUGIN_CONFIG_BYTES {
        return Err(format!(
            "plugin config exceeds {MAX_PLUGIN_CONFIG_BYTES} byte limit"
        ));
    }
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let cfg_path = plugins_root(data_dir)
        .join(PLUGINS_CONFIGS_SUBDIR)
        .join(format!("{id}.json"));
    atomic_write_bytes(&cfg_path, &plain_bytes)?;

    let sec_path = plugins_root(data_dir)
        .join(PLUGINS_SECRETS_SUBDIR)
        .join(format!("{id}.enc"));
    if secrets.is_empty() {
        let _ = fs::remove_file(&sec_path);
    } else {
        let key = load_or_create_vault_key_unlocked(data_dir)?;
        let mut sealed = BTreeMap::new();
        for (k, pt) in secrets {
            if pt.is_empty() {
                continue;
            }
            sealed.insert(k, seal_secret_at_rest(&key, &pt)?);
        }
        if sealed.is_empty() {
            let _ = fs::remove_file(&sec_path);
        } else {
            let bytes = serde_json::to_vec_pretty(&sealed).map_err(|e| e.to_string())?;
            atomic_write_bytes(&sec_path, &bytes)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = fs::set_permissions(&sec_path, fs::Permissions::from_mode(0o600));
            }
        }
    }
    Ok(())
}

/// Records a plugin runtime fault and auto-quarantines on the 2nd strike within 5 minutes.
pub fn record_plugin_fault(
    data_dir: &Path,
    plugin_id: &str,
    message: &str,
) -> Result<PluginRuntimeEntry, String> {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Err("plugins are hard-disabled in privileged service mode".to_owned());
    }
    record_plugin_fault_at(data_dir, plugin_id, message, now_ms())
}

pub fn record_plugin_fault_at(
    data_dir: &Path,
    plugin_id: &str,
    message: &str,
    now_epoch_ms: u64,
) -> Result<PluginRuntimeEntry, String> {
    let id = sanitize_plugin_id(plugin_id)?;
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let mut state = load_state_unlocked(data_dir);
    let cur = state.plugins.get(&id).cloned().unwrap_or(PluginRuntimeEntry {
        installed: true,
        enabled: true,
        version: "1.0.0".to_owned(),
        source: "bundled".to_owned(),
        fault_count: 0,
        first_fault_at_ms: 0,
        quarantined: false,
        last_error: None,
    });
    let within_window = cur.first_fault_at_ms > 0
        && now_epoch_ms.saturating_sub(cur.first_fault_at_ms) <= PLUGIN_QUARANTINE_WINDOW_MS;
    let next_count = if within_window {
        cur.fault_count.saturating_add(1)
    } else {
        1
    };
    let next_first = if within_window {
        cur.first_fault_at_ms
    } else {
        now_epoch_ms
    };
    let quarantine = next_count >= PLUGIN_QUARANTINE_STRIKE_LIMIT;
    let updated = PluginRuntimeEntry {
        fault_count: next_count,
        first_fault_at_ms: next_first,
        quarantined: quarantine || cur.quarantined,
        enabled: if quarantine { false } else { cur.enabled },
        last_error: Some(message.chars().take(400).collect()),
        ..cur
    };
    state.plugins.insert(id, updated.clone());
    save_state_unlocked(data_dir, &state)?;
    Ok(updated)
}

/// Clears a plugin's quarantine & fault counters so the user may re-enable it.
pub fn clear_plugin_quarantine(
    data_dir: &Path,
    plugin_id: &str,
) -> Result<PluginHostStateDoc, String> {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Err("plugins are hard-disabled in privileged service mode".to_owned());
    }
    let id = sanitize_plugin_id(plugin_id)?;
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let mut state = load_state_unlocked(data_dir);
    if let Some(entry) = state.plugins.get_mut(&id) {
        entry.fault_count = 0;
        entry.first_fault_at_ms = 0;
        entry.quarantined = false;
        entry.last_error = None;
        save_state_unlocked(data_dir, &state)?;
    }
    Ok(state)
}

/// Verifies (all 6 static gates + Ed25519 signature) and installs a `.kpk` archive into
/// `<data_dir>/plugins/packages/<id>@<ver>/`. Compiled out on store-channel builds.
pub fn install_verified_kpk_bytes(
    data_dir: &Path,
    kpk_bytes: &[u8],
    authority_pubkey_hex: &str,
    auto_enable: bool,
) -> Result<KpkManifest, String> {
    if !is_dynamic_plugins_allowed() {
        return Err("dynamic plugin installation is disabled in this channel".to_owned());
    }
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Err("plugins are hard-disabled in privileged service mode".to_owned());
    }
    // Pre-scan without signature first to enforce hard-pinned official root key.
    let prescan = scan_kpk_archive_bytes(kpk_bytes, None);
    if !prescan.passed {
        let msgs: Vec<String> = prescan
            .findings
            .iter()
            .map(|f| format!("[{}] {}", f.gate, f.message))
            .collect();
        return Err(format!("kpk verification failed: {}", msgs.join("; ")));
    }
    let pre_manifest = prescan
        .manifest
        .ok_or_else(|| "kpk verification missing manifest".to_owned())?;
    let effective_pubkey = if pre_manifest.trust_tier == "official"
        || pre_manifest.id.starts_with("kuku.")
    {
        kuku_proto::OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX
    } else if pre_manifest.trust_tier == "local_dev" || pre_manifest.trust_tier == "verified" {
        authority_pubkey_hex
    } else {
        return Err(format!(
            "unsupported trust_tier '{}'",
            pre_manifest.trust_tier
        ));
    };
    let audit = scan_kpk_archive_bytes(kpk_bytes, Some(effective_pubkey));
    if !audit.passed {
        let msgs: Vec<String> = audit
            .findings
            .iter()
            .map(|f| format!("[{}] {}", f.gate, f.message))
            .collect();
        return Err(format!("kpk verification failed: {}", msgs.join("; ")));
    }
    let manifest = audit
        .manifest
        .ok_or_else(|| "kpk verification missing manifest".to_owned())?;
    let id = sanitize_plugin_id(&manifest.id)?;

    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let revocations = load_revocation_items_unlocked(data_dir);
    if is_plugin_version_revoked(&revocations, &id, &manifest.version).is_some() {
        return Err(format!(
            "plugin '{}' version '{}' is revoked",
            id, manifest.version
        ));
    }

    let pkgs_root = plugins_root(data_dir).join(PLUGINS_PACKAGES_SUBDIR);
    fs::create_dir_all(&pkgs_root).map_err(|e| format!("create packages dir failed: {e}"))?;
    let final_dir = pkgs_root.join(format!("{id}@{}", manifest.version));
    let stage_dir = pkgs_root.join(format!(".staging-{id}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|e| format!("create stage dir failed: {e}"))?;

    let zip = ZipSliceIndex::parse(kpk_bytes).map_err(|e| format!("invalid zip: {e}"))?;
    for meta in zip.entries() {
        if meta.name.ends_with('/') {
            continue;
        }
        if !is_safe_archive_entry_path(&meta.name) {
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(format!("unsafe path '{}'", meta.name));
        }
        let data = zip
            .read_entry_capped(&meta.name, kuku_remote::plugin_pkg::MAX_KPK_UNCOMPRESSED_BYTES as usize)
            .map_err(|e| format!("extract '{}' failed: {e}", meta.name))?;
        let target = stage_dir.join(&meta.name);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir failed: {e}"))?;
        }
        fs::write(&target, &data).map_err(|e| format!("write '{}' failed: {e}", meta.name))?;
    }

    if final_dir.exists() {
        let _ = fs::remove_dir_all(&final_dir);
    }
    fs::rename(&stage_dir, &final_dir).map_err(|e| {
        let _ = fs::remove_dir_all(&stage_dir);
        format!("commit plugin dir failed: {e}")
    })?;

    let mut state = load_state_unlocked(data_dir);
    let prev = state.plugins.get(&id).cloned();
    state.plugins.insert(
        id,
        PluginRuntimeEntry {
            installed: true,
            enabled: if prev.as_ref().is_some_and(|p| p.quarantined) {
                false
            } else {
                auto_enable
            },
            version: manifest.version.clone(),
            source: "market".to_owned(),
            fault_count: 0,
            first_fault_at_ms: 0,
            quarantined: prev.is_some_and(|p| p.quarantined),
            last_error: None,
        },
    );
    save_state_unlocked(data_dir, &state)?;
    Ok(manifest)
}

/// Generates the strict zero-egress CSP header for sandboxed plugin UI (`docs/38` §3.3).
/// Includes explicit per-plugin scheme sources so subresources (`./styles.css`, `./app.js`)
/// load inside opaque-origin `<iframe sandbox="allow-scripts">` where `'self'` is `"null"`.
pub fn build_plugin_csp_header(declared_domains: &[String]) -> String {
    build_scoped_plugin_csp_header("", declared_domains, &[])
}

pub fn build_scoped_plugin_csp_header(
    plugin_id: &str,
    declared_domains: &[String],
    permissions: &[String],
) -> String {
    let connect_src = if declared_domains.is_empty() || permissions.is_empty() {
        "'none'".to_owned()
    } else {
        let mut allowed = Vec::new();
        for raw in declared_domains {
            let host = raw.trim().to_ascii_lowercase();
            if is_ssrf_blocked_domain(&host) || !permission_allows_https_host(&host, permissions) {
                continue;
            }
            allowed.push(format!("https://{host}"));
            allowed.push(format!("wss://{host}"));
        }
        if allowed.is_empty() {
            "'none'".to_owned()
        } else {
            allowed.join(" ")
        }
    };
    #[cfg(feature = "store-channel")]
    let (own_src, frame_ancestors) = {
        let _ = plugin_id;
        (
            "'self' tauri: http://tauri.localhost https://tauri.localhost".to_owned(),
            "'self' tauri://localhost https://tauri.localhost http://tauri.localhost http://localhost:* http://127.0.0.1:*",
        )
    };
    #[cfg(not(feature = "store-channel"))]
    let (own_src, frame_ancestors) = {
        let clean_id = plugin_id.trim().to_ascii_lowercase();
        let scoped = if !clean_id.is_empty() && sanitize_plugin_id(&clean_id).is_ok() {
            format!(
                "'self' kukuplugin://{clean_id} http://kukuplugin.localhost/{clean_id}/ https://kukuplugin.localhost/{clean_id}/"
            )
        } else {
            "'self' kukuplugin: http://kukuplugin.localhost https://kukuplugin.localhost".to_owned()
        };
        (
            scoped,
            "'self' tauri://localhost https://tauri.localhost http://tauri.localhost kukuota://localhost http://kukuota.localhost http://localhost:* http://127.0.0.1:*",
        )
    };
    format!(
        "default-src 'none'; script-src {own_src} 'wasm-unsafe-eval'; style-src {own_src} 'unsafe-inline'; img-src {own_src} data: blob:; font-src {own_src} data:; media-src {own_src} blob:; connect-src {connect_src}; form-action 'none'; frame-ancestors {frame_ancestors};"
    )
}

#[cfg(not(feature = "store-channel"))]
fn guess_plugin_mime(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "text/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        "text/html; charset=utf-8"
    } else if lower.ends_with(".wasm") {
        "application/wasm"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

/// Resolves read-only verified plugin assets served via `kukuplugin://<plugin-id>/<path>`
/// (or `http://kukuplugin.localhost/<plugin-id>/<path>` on WebView2/Android).
pub fn resolve_kukuplugin_asset(
    data_dir: &Path,
    method: &str,
    host: &str,
    raw_path: &str,
) -> PluginAssetHttpResponse {
    #[cfg(feature = "store-channel")]
    {
        let _ = (data_dir, method, host, raw_path);
        PluginAssetHttpResponse {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"plugins disabled".to_vec(),
        }
    }
    #[cfg(not(feature = "store-channel"))]
    {
        resolve_kukuplugin_asset_inner(data_dir, method, host, raw_path)
    }
}

#[cfg(not(feature = "store-channel"))]
fn resolve_kukuplugin_asset_inner(
    data_dir: &Path,
    method: &str,
    host: &str,
    raw_path: &str,
) -> PluginAssetHttpResponse {
    if !is_dynamic_plugins_allowed() || are_plugins_hard_disabled_for_dir(data_dir) {
        return PluginAssetHttpResponse {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"plugins disabled".to_vec(),
        };
    }
    if method == "OPTIONS" {
        return PluginAssetHttpResponse {
            status: 204,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: Vec::new(),
        };
    }

    let trimmed = raw_path.trim_start_matches('/');
    let host_clean = host.trim().to_ascii_lowercase();
    let (plugin_id_raw, rel_path) = if !host_clean.is_empty() && host_clean != "kukuplugin.localhost"
    {
        (host_clean.as_str(), trimmed)
    } else {
        let mut parts = trimmed.splitn(2, '/');
        (parts.next().unwrap_or(""), parts.next().unwrap_or(""))
    };
    let Ok(plugin_id) = sanitize_plugin_id(plugin_id_raw) else {
        return PluginAssetHttpResponse {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"forbidden plugin id".to_vec(),
        };
    };
    if !is_safe_archive_entry_path(rel_path)
        || rel_path.eq_ignore_ascii_case("SIGNATURE.ed25519")
        || rel_path.eq_ignore_ascii_case("CHECKSUMS.sha256")
    {
        return PluginAssetHttpResponse {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"forbidden path".to_vec(),
        };
    }

    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let state = load_state_unlocked(data_dir);
    let Some(entry) = state.plugins.get(&plugin_id) else {
        return PluginAssetHttpResponse {
            status: 404,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"plugin not installed".to_vec(),
        };
    };
    if !entry.installed || !entry.enabled || entry.quarantined {
        return PluginAssetHttpResponse {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"plugin inactive or quarantined".to_vec(),
        };
    }
    let revocations = load_revocation_items_unlocked(data_dir);
    if is_plugin_version_revoked(&revocations, &plugin_id, &entry.version).is_some() {
        return PluginAssetHttpResponse {
            status: 403,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"plugin revoked".to_vec(),
        };
    }

    let pkg_dir = plugins_root(data_dir)
        .join(PLUGINS_PACKAGES_SUBDIR)
        .join(format!("{plugin_id}@{}", entry.version));
    let (manifest_domains, manifest_permissions) = fs::read_to_string(pkg_dir.join("manifest.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<KpkManifest>(&s).ok())
        .map(|m| (m.declared_domains, m.permissions))
        .unwrap_or_default();

    let file_path = pkg_dir.join(rel_path);
    let Ok(bytes) = fs::read(&file_path) else {
        return PluginAssetHttpResponse {
            status: 404,
            content_type: "text/plain; charset=utf-8",
            csp: None,
            body: b"asset not found".to_vec(),
        };
    };
    PluginAssetHttpResponse {
        status: 200,
        content_type: guess_plugin_mime(rel_path),
        csp: Some(build_scoped_plugin_csp_header(
            &plugin_id,
            &manifest_domains,
            &manifest_permissions,
        )),
        body: bytes,
    }
}

/// Builds the bounded `active_plugins` handshake list constrained by `MAX_DIRECTORY_EXT_BYTES`.
pub fn build_active_plugins_handshake_list(data_dir: &Path) -> Vec<ActivePluginHandshakeItem> {
    if are_plugins_hard_disabled_for_dir(data_dir) {
        return Vec::new();
    }
    let _guard = PLUGIN_HOST_LOCK.lock().ok();
    let state = load_state_unlocked(data_dir);
    let revocations = load_revocation_items_unlocked(data_dir);
    let mut out = Vec::new();
    let mut approx_bytes = 2usize;
    for (id, entry) in state.plugins {
        if !entry.installed || !entry.enabled || entry.quarantined {
            continue;
        }
        if is_plugin_version_revoked(&revocations, &id, &entry.version).is_some() {
            continue;
        }
        let item = ActivePluginHandshakeItem {
            id,
            version: entry.version,
            api: HOST_PLUGIN_API_VERSION,
        };
        let item_len = serde_json::to_vec(&item).map(|v| v.len() + 1).unwrap_or(64);
        if approx_bytes + item_len > MAX_DIRECTORY_EXT_BYTES {
            break;
        }
        approx_bytes += item_len;
        out.push(item);
    }
    out
}

/// Validates a KRP extension envelope route under `ext.plugin.<plugin_id>.<action>`.
pub fn validate_plugin_ext_route(schema: &str, payload_len: usize) -> Result<(), String> {
    if !schema.starts_with("ext.plugin.") || !is_valid_ext_schema(schema) {
        return Err("invalid plugin extension schema identifier".to_owned());
    }
    if payload_len > kuku_proto::ext::MAX_SIGNAL_EXT_BYTES {
        return Err("plugin extension payload exceeds signaling byte budget".to_owned());
    }
    Ok(())
}

/// Enforces `docs/38` Red Line #6: remote plugin provisioning is ONLY allowed for
/// `trust_tier == "official"` over same-account or persisted trusted-controller sessions.
pub fn authorize_remote_plugin_provision(
    plugin_id: &str,
    trust_tier: &str,
    is_same_account: bool,
    is_trusted_controller: bool,
) -> Result<(), &'static str> {
    if trust_tier != "official" || !plugin_id.starts_with("kuku.") {
        return Err("remote provisioning forbidden for non-official plugins");
    }
    if !is_same_account && !is_trusted_controller {
        return Err("remote provisioning requires same-account or trusted controller session");
    }
    Ok(())
}

/// Scans legacy config files on disk to suggest seamless migration for upgrading users.
pub fn detect_legacy_disk_migrations(data_dir: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let non_empty_json_array = |name: &str| {
        fs::read_to_string(data_dir.join(name))
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty()))
    };
    if non_empty_json_array("port_mapping_rules.json") {
        ids.push("kuku.port-mapping".to_owned());
    }
    if data_dir.join("piv-binding.pub.json").is_file() {
        ids.push("kuku.piv-security".to_owned());
    }
    if let Ok(sec_raw) = fs::read_to_string(data_dir.join("host_security.json"))
        && let Ok(sec) = serde_json::from_str::<serde_json::Value>(&sec_raw)
        && sec.get("mcp_allowed").and_then(|v| v.as_bool()) == Some(true)
    {
        ids.push("kuku.mcp-gateway".to_owned());
    }
    ids.sort();
    ids.dedup();
    ids
}

/// Helper computing SHA-256 fingerprint for quick telemetry / logging.
pub fn short_sha256_prefix(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let hex = kuku_proto::hex_encode(&h.finalize());
    hex.chars().take(12).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use kuku_remote::plugin_pkg::{
        build_checksums_sha256_text, build_deterministic_zip_bytes, canonical_revocation_payload,
    };

    fn tmp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "kuku-plugin-host-{tag}-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::create_dir_all(&dir);
        dir
    }

    #[test]
    fn hard_disables_plugins_for_system_host_dirs() {
        assert!(are_plugins_hard_disabled_for_dir(Path::new(
            crate::win_service::WINDOWS_SYSTEM_HOST_DATA_DIR
        )));
        assert!(are_plugins_hard_disabled_for_dir(Path::new(
            crate::linux_service::LINUX_SYSTEM_HOST_DATA_DIR
        )));
        let user_dir = tmp_dir("user");
        assert!(!are_plugins_hard_disabled_for_dir(&user_dir));
        let _ = fs::remove_dir_all(&user_dir);
    }

    #[test]
    fn isolated_config_and_aead_secrets_roundtrip_and_purge() {
        let dir = tmp_dir("cfg");
        let mut plain = serde_json::Map::new();
        plain.insert("font_size".to_owned(), serde_json::json!(15));
        let mut secrets = BTreeMap::new();
        secrets.insert("webhook_secret".to_owned(), "super-secret-value".to_owned());

        save_plugin_isolated_config(&dir, "kuku.power-control", plain, secrets).unwrap();

        // Raw secret file must NEVER contain plaintext secret.
        let raw_enc = fs::read_to_string(
            dir.join("plugins/secrets/kuku.power-control.enc"),
        )
        .unwrap();
        assert!(!raw_enc.contains("super-secret-value"));
        assert!(raw_enc.contains("enc:v1:"));

        let loaded = get_plugin_isolated_config(&dir, "kuku.power-control").unwrap();
        assert_eq!(loaded.plain.get("font_size"), Some(&serde_json::json!(15)));
        assert_eq!(
            loaded.secrets.get("webhook_secret").map(String::as_str),
            Some("super-secret-value")
        );

        // Uninstall keeping config preserves files.
        set_plugin_state(&dir, "kuku.power-control", false, false, "1.0.0", "market", false)
            .unwrap();
        assert!(dir.join("plugins/configs/kuku.power-control.json").is_file());
        assert!(dir.join("plugins/secrets/kuku.power-control.enc").is_file());

        // Uninstall with purge deletes both config and secret files.
        set_plugin_state(&dir, "kuku.power-control", false, false, "1.0.0", "market", true)
            .unwrap();
        assert!(!dir.join("plugins/configs/kuku.power-control.json").exists());
        assert!(!dir.join("plugins/secrets/kuku.power-control.enc").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_strike_quarantine_and_crl_disable_active_plugin() {
        let dir = tmp_dir("quarantine");
        set_plugin_state(&dir, "dev.alice.demo", true, true, "1.0.0", "market", false).unwrap();
        let e1 = record_plugin_fault_at(&dir, "dev.alice.demo", "err-1", 10_000).unwrap();
        assert!(!e1.quarantined);
        assert!(e1.enabled);
        let e2 = record_plugin_fault_at(&dir, "dev.alice.demo", "err-2", 20_000).unwrap();
        assert!(e2.quarantined);
        assert!(!e2.enabled);
        clear_plugin_quarantine(&dir, "dev.alice.demo").unwrap();
        set_plugin_state(&dir, "dev.alice.demo", true, true, "1.0.0", "market", false).unwrap();

        // Apply Kill-Switch CRL
        let sk = SigningKey::from_bytes(&[5u8; 32]);
        let pk_hex = kuku_proto::hex_encode(sk.verifying_key().as_bytes());
        let items = vec![PluginRevocationItem {
            plugin_id: "dev.alice.demo".to_owned(),
            version_range: "<=1.0.0".to_owned(),
            reason_code: "malware".to_owned(),
            public_note_zh: "bad".to_owned(),
            public_note_en: "bad".to_owned(),
            issued_at_ms: 50_000,
        }];
        let sig = kuku_proto::hex_encode(&sk.sign(&canonical_revocation_payload(1, 50_000, &items)).to_bytes());
        let crl = SignedPluginRevocationList {
            version: 1,
            issued_at_ms: 50_000,
            items,
            signature_hex: sig,
        };
        let disabled = apply_signed_revocation_list(&dir, &crl, &pk_hex).unwrap();
        assert_eq!(disabled, vec!["dev.alice.demo"]);
        let snap = get_plugin_host_snapshot(&dir);
        assert!(!snap.state.plugins["dev.alice.demo"].enabled);
        assert!(snap.state.plugins["dev.alice.demo"].quarantined);

        // Lifting the revocation via a newer signed empty CRL clears the "revoked:" quarantine
        // while keeping `enabled = false` so the user opts in explicitly.
        let empty_items: Vec<PluginRevocationItem> = Vec::new();
        let lift_sig = kuku_proto::hex_encode(
            &sk.sign(&canonical_revocation_payload(2, 60_000, &empty_items))
                .to_bytes(),
        );
        let lifted_crl = SignedPluginRevocationList {
            version: 2,
            issued_at_ms: 60_000,
            items: empty_items,
            signature_hex: lift_sig,
        };
        apply_signed_revocation_list(&dir, &lifted_crl, &pk_hex).unwrap();
        let after_lift = get_plugin_host_snapshot(&dir);
        assert!(!after_lift.state.plugins["dev.alice.demo"].quarantined);
        assert!(!after_lift.state.plugins["dev.alice.demo"].enabled);
        assert!(after_lift.state.plugins["dev.alice.demo"].last_error.is_none());

        // Non-revocation (crash) quarantine MUST NOT be cleared by an empty CRL.
        let _ = record_plugin_fault_at(&dir, "dev.alice.demo", "crash-1", 70_000).unwrap();
        let _ = record_plugin_fault_at(&dir, "dev.alice.demo", "crash-2", 75_000).unwrap();
        apply_signed_revocation_list(&dir, &lifted_crl, &pk_hex).unwrap();
        let after_crash = get_plugin_host_snapshot(&dir);
        assert!(after_crash.state.plugins["dev.alice.demo"].quarantined);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_provision_guard_enforces_red_line_six() {
        assert!(authorize_remote_plugin_provision("kuku.terminal", "official", true, false).is_ok());
        assert!(authorize_remote_plugin_provision("kuku.terminal", "official", false, true).is_ok());
        assert!(authorize_remote_plugin_provision("kuku.terminal", "official", false, false).is_err());
        assert!(authorize_remote_plugin_provision("dev.alice.foo", "verified", true, true).is_err());
        assert!(authorize_remote_plugin_provision("kuku.fake", "verified", true, true).is_err());
    }

    #[test]
    fn install_kpk_and_resolve_kukuplugin_asset_with_strict_csp() {
        if !is_dynamic_plugins_allowed() {
            return;
        }
        let dir = tmp_dir("install");
        let sk = SigningKey::from_bytes(&[3u8; 32]);
        let pk_hex = kuku_proto::hex_encode(sk.verifying_key().as_bytes());
        let manifest = serde_json::json!({
            "schema_version": 1,
            "id": "dev.alice.widget",
            "version": "1.0.0",
            "publisher": "alice",
            "trust_tier": "verified",
            "runtime_tier": 2,
            "topology": "controller_only",
            "min_app_semver": "0.1.9",
            "host_plugin_api": 1,
            "supported_platforms": ["windows", "macos", "linux"],
            "category": "ops",
            "license": "AGPL-3.0-only",
            "permissions": ["storage.local", "ui.settings", "net.https:cdn.example.com"],
            "declared_domains": ["cdn.example.com"],
            "slots": [],
            "settings_schema": [],
            "display_name": { "en": "Widget" },
            "description": { "en": "Widget" },
            "guide": {
                "summary": { "en": "Widget usage guide." },
                "sections": [{ "id": "usage", "title": { "en": "Usage" }, "body": { "en": "Enable widget." } }]
            },
            "changelog": [{
                "version": "1.0.0",
                "date": "2026-12-24",
                "changes": [{ "type": "feat", "text": { "en": "Initial release." } }]
            }],
            "search_keywords": ["widget"]
        })
        .to_string();
        let js = b"export default 42;";
        let payload = [
            ("manifest.json", manifest.as_bytes()),
            ("ui/index.js", js),
        ];
        let cs = build_checksums_sha256_text(&payload);
        let sig = kuku_proto::hex_encode(&sk.sign(cs.as_bytes()).to_bytes());
        let zip = build_deterministic_zip_bytes(&[
            ("manifest.json", manifest.as_bytes()),
            ("ui/index.js", js),
            ("CHECKSUMS.sha256", cs.as_bytes()),
            ("SIGNATURE.ed25519", sig.as_bytes()),
        ]);

        let installed = install_verified_kpk_bytes(&dir, &zip, &pk_hex, true).unwrap();
        assert_eq!(installed.id, "dev.alice.widget");

        let snap = get_plugin_host_snapshot(&dir);
        let snap_manifest = snap
            .installed_manifests
            .get("dev.alice.widget")
            .expect("installed_manifests must expose verified manifest");
        assert_eq!(snap_manifest.version, "1.0.0");
        assert_eq!(
            snap_manifest.permissions,
            vec![
                "storage.local".to_owned(),
                "ui.settings".to_owned(),
                "net.https:cdn.example.com".to_owned(),
            ]
        );

        let resp = resolve_kukuplugin_asset(&dir, "GET", "dev.alice.widget", "/ui/index.js");
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, js);
        let csp = resp.csp.unwrap();
        assert!(csp.contains("default-src 'none'"));
        assert!(csp.contains("connect-src https://cdn.example.com wss://cdn.example.com"));
        assert!(csp.contains("form-action 'none'"));
        assert!(csp.contains("frame-ancestors 'self' tauri://localhost https://tauri.localhost http://tauri.localhost"));
        assert!(!csp.contains("frame-ancestors *"));

        // SIGNATURE.ed25519 and traversal must be blocked.
        assert_eq!(
            resolve_kukuplugin_asset(&dir, "GET", "dev.alice.widget", "/SIGNATURE.ed25519").status,
            403
        );
        assert_eq!(
            resolve_kukuplugin_asset(&dir, "GET", "dev.alice.widget", "/../secret").status,
            403
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn official_plugin_pins_ota_authority_and_csp_requires_net_https_permission() {
        let dir = tmp_dir("pinning");
        let attacker_sk = SigningKey::from_bytes(&[42u8; 32]);
        let attacker_pk = kuku_proto::hex_encode(attacker_sk.verifying_key().as_bytes());
        let official_manifest = serde_json::json!({
            "schema_version": 1,
            "id": "kuku.terminal",
            "version": "1.0.0",
            "publisher": "kuku",
            "trust_tier": "official",
            "runtime_tier": 2,
            "topology": "controller_only",
            "min_app_semver": "0.1.9",
            "host_plugin_api": 1,
            "supported_platforms": ["macos", "windows", "linux"],
            "category": "ops",
            "license": "MIT",
            "permissions": ["storage.local"],
            "declared_domains": [],
            "slots": [],
            "settings_schema": [],
            "display_name": { "en": "Terminal" },
            "description": { "en": "Terminal" },
            "guide": {
                "summary": { "en": "Guide." },
                "sections": [{ "id": "start", "title": { "en": "Start" }, "body": { "en": "Run." } }]
            },
            "changelog": [{
                "version": "1.0.0",
                "date": "2026-12-24",
                "changes": [{ "type": "feat", "text": { "en": "Init." } }]
            }],
            "search_keywords": ["term"]
        })
        .to_string();
        let cs = build_checksums_sha256_text(&[("manifest.json", official_manifest.as_bytes())]);
        let sig = kuku_proto::hex_encode(&attacker_sk.sign(cs.as_bytes()).to_bytes());
        let zip = build_deterministic_zip_bytes(&[
            ("manifest.json", official_manifest.as_bytes()),
            ("CHECKSUMS.sha256", cs.as_bytes()),
            ("SIGNATURE.ed25519", sig.as_bytes()),
        ]);

        if is_dynamic_plugins_allowed() {
            // Even when caller passes attacker's valid pubkey, official packages MUST pin OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX.
            assert!(install_verified_kpk_bytes(&dir, &zip, &attacker_pk, true).is_err());
        }

        // CSP must stay 'none' if declared_domains lacks matching net.https:<domain> permission or is SSRF-blocked.
        let csp_no_perm =
            build_scoped_plugin_csp_header("dev.alice.w", &["api.example.com".to_owned()], &[]);
        assert!(csp_no_perm.contains("connect-src 'none'"), "got {csp_no_perm}");

        let csp_ssrf = build_scoped_plugin_csp_header(
            "dev.alice.w",
            &["127.0.0.1".to_owned(), "localhost".to_owned(), "foo.local".to_owned()],
            &["net.https:127.0.0.1".to_owned(), "net.https:localhost".to_owned()],
        );
        assert!(csp_ssrf.contains("connect-src 'none'"), "got {csp_ssrf}");

        let csp_ok = build_scoped_plugin_csp_header(
            "dev.alice.w",
            &["api.example.com".to_owned()],
            &["net.https:*.example.com".to_owned()],
        );
        assert!(
            csp_ok.contains("connect-src https://api.example.com wss://api.example.com"),
            "got {csp_ok}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn uninstall_custom_kpk_removes_disk_package_and_state_entry() {
        let dir = std::env::temp_dir().join(format!("kuku-plg-rm-{}", uuid::Uuid::new_v4()));
        let pkg_dir = plugins_root(&dir)
            .join(PLUGINS_PACKAGES_SUBDIR)
            .join("dev.bob.tool@1.0.0");
        fs::create_dir_all(&pkg_dir).unwrap();
        fs::write(pkg_dir.join("manifest.json"), b"{}").unwrap();

        let mut plain = serde_json::Map::new();
        plain.insert("k".to_owned(), serde_json::json!("v"));
        let mut secrets = BTreeMap::new();
        secrets.insert("tok".to_owned(), "secret-val".to_owned());
        save_plugin_isolated_config(&dir, "dev.bob.tool", plain, secrets).unwrap();
        set_plugin_state(&dir, "dev.bob.tool", true, true, "1.0.0", "market", false).unwrap();

        let after = set_plugin_state(&dir, "dev.bob.tool", false, false, "1.0.0", "market", true)
            .unwrap();
        assert!(!after.plugins.contains_key("dev.bob.tool"));
        assert!(!pkg_dir.exists());
        assert!(
            !plugins_root(&dir)
                .join(PLUGINS_CONFIGS_SUBDIR)
                .join("dev.bob.tool.json")
                .exists()
        );
        assert!(
            !plugins_root(&dir)
                .join(PLUGINS_SECRETS_SUBDIR)
                .join("dev.bob.tool.enc")
                .exists()
        );

        // Official kuku.* uninstall preserves tombstone { installed: false } so minimal builds stay uninstalled.
        set_plugin_state(&dir, "kuku.terminal", true, true, "1.0.0", "market", false).unwrap();
        let after_off =
            set_plugin_state(&dir, "kuku.terminal", false, false, "1.0.0", "market", false)
                .unwrap();
        assert_eq!(after_off.plugins.get("kuku.terminal").map(|e| e.installed), Some(false));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn privileged_system_host_lock_blocks_every_plugin_api() {
        let sys_dir = tmp_dir("SystemHost-svc");
        assert!(are_plugins_hard_disabled_for_dir(&sys_dir));

        // Pre-seed a fake plugins-state.json on disk to ensure privileged mode still ignores it.
        let seeded_dir = plugins_root(&sys_dir);
        fs::create_dir_all(&seeded_dir).unwrap();
        fs::write(
            seeded_dir.join(PLUGINS_STATE_FILE),
            r#"{"schemaVersion":1,"profile":"minimal","plugins":{"kuku.terminal":{"installed":true,"enabled":true,"version":"1.1.0"}}}"#,
        )
        .unwrap();

        let snap = get_plugin_host_snapshot(&sys_dir);
        assert!(snap.hard_disabled);
        assert!(!snap.dynamic_plugins_allowed);
        assert!(snap.state.plugins.is_empty());
        assert!(snap.legacy_migration_candidates.is_empty());
        assert!(snap.installed_manifests.is_empty());

        assert!(set_plugin_state(&sys_dir, "kuku.terminal", true, true, "1.1.0", "bundled", false).is_err());
        assert!(get_plugin_isolated_config(&sys_dir, "kuku.terminal").is_err());
        assert!(
            save_plugin_isolated_config(
                &sys_dir,
                "kuku.terminal",
                serde_json::Map::new(),
                BTreeMap::new(),
            )
            .is_err()
        );
        assert!(record_plugin_fault(&sys_dir, "kuku.terminal", "boom").is_err());
        assert!(clear_plugin_quarantine(&sys_dir, "kuku.terminal").is_err());

        let sk = SigningKey::from_bytes(&[11u8; 32]);
        let pk_hex = kuku_proto::hex_encode(sk.verifying_key().as_bytes());
        let empty_items: Vec<PluginRevocationItem> = Vec::new();
        let sig = kuku_proto::hex_encode(
            &sk.sign(&canonical_revocation_payload(1, 1_000, &empty_items))
                .to_bytes(),
        );
        let crl = SignedPluginRevocationList {
            version: 1,
            issued_at_ms: 1_000,
            items: empty_items,
            signature_hex: sig,
        };
        assert!(apply_signed_revocation_list(&sys_dir, &crl, &pk_hex).is_err());
        assert!(install_verified_kpk_bytes(&sys_dir, b"not-a-zip", &pk_hex, true).is_err());
        assert_eq!(
            resolve_kukuplugin_asset(&sys_dir, "GET", "kuku.terminal", "/ui/index.html").status,
            403
        );
        assert!(build_active_plugins_handshake_list(&sys_dir).is_empty());

        let _ = fs::remove_dir_all(&sys_dir);
    }

    #[test]
    fn corrupted_state_recovery_config_quotas_fault_window_expiry_and_ext_handshake_bounds() {
        let dir = tmp_dir("quotas-and-bounds");
        let p_root = plugins_root(&dir);
        fs::create_dir_all(&p_root).unwrap();
        fs::write(p_root.join(PLUGINS_STATE_FILE), b"{corrupted-json").unwrap();

        let snap = get_plugin_host_snapshot(&dir);
        assert!(!snap.hard_disabled);
        assert_eq!(snap.state.schema_version, 1);
        assert!(snap.state.plugins.is_empty());

        // Invalid & traversal plugin IDs are rejected.
        for bad_id in ["", "../escape", "BadUpper", &"a".repeat(81)] {
            assert!(
                set_plugin_state(&dir, bad_id, true, true, "1.0.0", "market", false).is_err(),
                "expected invalid plugin id '{bad_id}' to fail"
            );
        }

        // Oversized plain config (> 256 KiB) is rejected without writing to disk.
        let mut huge = serde_json::Map::new();
        huge.insert(
            "blob".to_owned(),
            serde_json::Value::String("x".repeat(MAX_PLUGIN_CONFIG_BYTES + 128)),
        );
        assert!(save_plugin_isolated_config(&dir, "kuku.terminal", huge, BTreeMap::new()).is_err());
        assert!(
            !p_root
                .join(PLUGINS_CONFIGS_SUBDIR)
                .join("kuku.terminal.json")
                .exists()
        );

        // 2-strike fault window expiry: a 2nd fault after > 5 minutes resets strike count to 1.
        set_plugin_state(&dir, "dev.alice.expiry", true, true, "1.0.0", "market", false).unwrap();
        let f1 = record_plugin_fault_at(&dir, "dev.alice.expiry", "err-1", 10_000).unwrap();
        assert_eq!(f1.fault_count, 1);
        assert!(!f1.quarantined);
        let f2 = record_plugin_fault_at(
            &dir,
            "dev.alice.expiry",
            "err-after-window",
            10_000 + PLUGIN_QUARANTINE_WINDOW_MS + 1,
        )
        .unwrap();
        assert_eq!(f2.fault_count, 1);
        assert!(!f2.quarantined);
        assert!(f2.enabled);

        // KRP extension route & signaling byte budget validation.
        assert!(validate_plugin_ext_route("ext.plugin.kuku.terminal.resize", 512).is_ok());
        assert!(validate_plugin_ext_route("krp.nonplugin.v1", 64).is_err());
        assert!(validate_plugin_ext_route("ext.plugin.bad space", 64).is_err());
        assert!(
            validate_plugin_ext_route(
                "ext.plugin.kuku.terminal.resize",
                kuku_proto::ext::MAX_SIGNAL_EXT_BYTES + 1,
            )
            .is_err()
        );

        // Handshake list caps output strictly within MAX_DIRECTORY_EXT_BYTES and skips disabled/quarantined items.
        set_plugin_state(&dir, "dev.alice.disabled", true, false, "1.0.0", "market", false)
            .unwrap();
        for idx in 0..120 {
            let pid = format!("dev.bulk.plugin-{idx:03}");
            set_plugin_state(&dir, &pid, true, true, "1.0.0", "market", false).unwrap();
        }
        let hs = build_active_plugins_handshake_list(&dir);
        assert!(!hs.is_empty());
        assert!(hs.len() < 120, "handshake list must cap before 120 items");
        assert!(hs.iter().all(|item| item.id != "dev.alice.disabled" && item.api == HOST_PLUGIN_API_VERSION));
        let wire_len = serde_json::to_vec(&hs).unwrap().len();
        assert!(
            wire_len <= MAX_DIRECTORY_EXT_BYTES,
            "handshake JSON {wire_len} exceeded {MAX_DIRECTORY_EXT_BYTES}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn detect_legacy_disk_migrations_only_emits_retained_marketplace_plugins() {
        let dir = tmp_dir("disk-migrations");
        fs::write(dir.join("port_mapping_rules.json"), r#"[{"id":"r1"}]"#).unwrap();
        fs::write(dir.join("piv-binding.pub.json"), r#"{"slot":"9a"}"#).unwrap();
        fs::write(dir.join("host_totp.enc"), b"KHTP\x01dummy").unwrap();
        fs::write(
            dir.join("host_security.json"),
            r#"{"wol_enabled":true,"mcp_allowed":true}"#,
        )
        .unwrap();

        let ids = detect_legacy_disk_migrations(&dir);
        assert_eq!(
            ids,
            vec![
                "kuku.mcp-gateway".to_owned(),
                "kuku.piv-security".to_owned(),
                "kuku.port-mapping".to_owned(),
            ]
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
