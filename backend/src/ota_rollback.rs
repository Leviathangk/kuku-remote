//! Single-Step OTA Rollback (`N -> N-1`), Known-Good Boot Guardian (`--ota-boot-guard`),
//! Stage-0 Boot Gate, Anti-Ping-Pong Suppression & Optional Rollback Feedback
//! (`docs/23-OTA-ROLLBACK-AND-CRASH-RESILIENCE-ARCHITECTURE.md`).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
use std::fs;
#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
use std::sync::Mutex;

pub const ROLLBACK_DIR_NAME: &str = "ota_rollback";
#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
const STATE_FILE_NAME: &str = "state.json";
#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
const AUTO_NOTICE_FILE_NAME: &str = "auto_rollback_notice.json";
#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
const PENDING_FEEDBACK_FILE_NAME: &str = "pending_feedback.json";
#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
const MAX_SUPPRESSED_VERSIONS: usize = 16;
const BOOT_GUARD_GRACE_MS: u64 = 15_000;
const BOOT_GUARD_POLL_MS: u64 = 250;

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
static ROLLBACK_STATE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtaRollbackTx {
    pub track: String,
    pub from_version: String,
    pub from_source: String,
    pub to_version: String,
    pub updated_at_ms: u64,
    #[serde(default)]
    pub healthy_confirmed: bool,
    #[serde(default)]
    pub boot_attempts: u32,
    #[serde(default)]
    pub active_boot_pid: Option<u32>,
    #[serde(default)]
    pub target_install_path: Option<String>,
    #[serde(default)]
    pub backup_rel_path: Option<String>,
    #[serde(default)]
    pub backup_sha256: Option<String>,
    #[serde(default)]
    pub config_snapshot_rel_path: Option<String>,
    #[serde(default = "default_true")]
    pub allow_rollback: bool,
    #[serde(default)]
    pub uses_system_service_backup: bool,
}

fn default_true() -> bool {
    true
}

fn default_schema_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SuppressedVersionEntry {
    pub version: String,
    pub reason: String,
    pub at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtaRollbackState {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub last_tx: Option<OtaRollbackTx>,
    #[serde(default)]
    pub suppressed_versions: Vec<SuppressedVersionEntry>,
}

impl Default for OtaRollbackState {
    fn default() -> Self {
        Self {
            schema_version: 1,
            last_tx: None,
            suppressed_versions: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRollbackNotice {
    pub from_version: String,
    pub to_version: String,
    pub track: String,
    pub trigger: String,
    pub reason_code: String,
    pub crash_summary: String,
    #[serde(default)]
    pub diag_log_excerpt: Option<String>,
    pub occurred_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRollbackFeedback {
    pub from_version: String,
    pub to_version: String,
    pub track: String,
    pub trigger: String,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub user_note: String,
    #[serde(default)]
    pub include_diag_log: bool,
    #[serde(default)]
    pub anonymous: bool,
    #[serde(default)]
    pub diag_log_excerpt: Option<String>,
    #[serde(default)]
    pub crash_summary: Option<String>,
    pub created_at_ms: u64,
    #[serde(default)]
    pub submit_attempts: u32,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RollbackFeedbackInput {
    #[serde(default)]
    pub submit_feedback: bool,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub user_note: String,
    #[serde(default)]
    pub include_diag_log: bool,
    #[serde(default)]
    pub anonymous: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OtaRollbackStatusView {
    pub can_rollback: bool,
    pub track: Option<String>,
    pub from_version: Option<String>,
    pub to_version: Option<String>,
    pub from_source: Option<String>,
    pub updated_at_ms: Option<u64>,
    pub allow_rollback: bool,
    pub suppressed_versions: Vec<String>,
    pub auto_rollback_notice: Option<AutoRollbackNotice>,
    pub has_pending_feedback: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage0BootAction {
    Continue,
    ExitAfterRollback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustedSystemRollbackManifest {
    pub from_version: String,
    pub to_version: String,
    pub target_exe: String,
    pub backup_path: String,
    pub backup_sha256: String,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsRollbackRequest {
    pub from_version: String,
    pub to_version: String,
    pub requested_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsRollbackDone {
    pub ok: bool,
    pub restored_version: String,
    pub detail: String,
    pub at_ms: u64,
}

pub fn rollback_root_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(ROLLBACK_DIR_NAME)
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn clean_ver(v: &str) -> String {
    v.trim().trim_start_matches(['v', 'V']).to_owned()
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn load_state_unlocked(root: &Path) -> OtaRollbackState {
    fs::read_to_string(root.join(STATE_FILE_NAME))
        .ok()
        .and_then(|s| serde_json::from_str::<OtaRollbackState>(&s).ok())
        .unwrap_or_default()
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn save_state_unlocked(root: &Path, st: &OtaRollbackState) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(st).map_err(|e| e.to_string())?;
    kuku_remote::atomic_write_bytes(&root.join(STATE_FILE_NAME), &json)
        .map_err(|e| format!("failed committing ota_rollback state: {e}"))
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn push_suppressed_locked(st: &mut OtaRollbackState, version: &str, reason: &str) {
    let clean = clean_ver(version);
    if clean.is_empty() {
        return;
    }
    st.suppressed_versions.retain(|e| e.version != clean);
    st.suppressed_versions.push(SuppressedVersionEntry {
        version: clean,
        reason: reason.to_owned(),
        at_ms: crate::ota_updater::now_epoch_ms(),
    });
    if st.suppressed_versions.len() > MAX_SUPPRESSED_VERSIONS {
        let drop_n = st.suppressed_versions.len() - MAX_SUPPRESSED_VERSIONS;
        st.suppressed_versions.drain(0..drop_n);
    }
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn write_json_atomic<T: Serialize>(path: &Path, val: &T) -> Result<(), String> {
    let bytes = serde_json::to_vec_pretty(val).map_err(|e| e.to_string())?;
    kuku_remote::atomic_write_bytes(path, &bytes)
        .map_err(|e| format!("failed committing json: {e}"))
}

/// Captures a safe, strictly allowlisted snapshot of small non-credential UI preference JSON files.
/// Never copies auth tokens, `account.json`, `cloud_session.json`, `pin_vault`, PIV keys, or host keys.
pub fn snapshot_non_sensitive_configs(data_dir: &Path) -> Option<String> {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
        None
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        const ALLOWLIST: &[&str] = &["ui_preferences.json", "port_mapping_rules.json"];
        const MAX_CFG_BYTES: u64 = 256 * 1024;
        let snap_dir = rollback_root_dir(data_dir).join("config_snapshot");
        let _ = fs::remove_dir_all(&snap_dir);
        let mut copied_any = false;
        for name in ALLOWLIST {
            let src = data_dir.join(name);
            let Ok(meta) = fs::metadata(&src) else {
                continue;
            };
            if !meta.is_file() || meta.len() > MAX_CFG_BYTES {
                continue;
            }
            if fs::create_dir_all(&snap_dir).is_ok() && fs::copy(&src, snap_dir.join(name)).is_ok() {
                copied_any = true;
            }
        }
        if copied_any {
            Some("config_snapshot".to_owned())
        } else {
            None
        }
    }
}

pub fn is_version_suppressed(data_dir: &Path, version: &str) -> bool {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (data_dir, version);
        false
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !crate::ota_updater::split_ota_enabled() {
            return false;
        }
        let clean = clean_ver(version);
        if clean.is_empty() {
            return false;
        }
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let st = load_state_unlocked(&rollback_root_dir(data_dir));
        st.suppressed_versions.iter().any(|e| e.version == clean)
    }
}

pub fn clear_suppressed_version(data_dir: &Path, version: &str) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (data_dir, version);
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let clean = clean_ver(version);
        if clean.is_empty() {
            return;
        }
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let root = rollback_root_dir(data_dir);
        let mut st = load_state_unlocked(&root);
        let before = st.suppressed_versions.len();
        st.suppressed_versions.retain(|e| e.version != clean);
        if st.suppressed_versions.len() != before {
            let _ = save_state_unlocked(&root, &st);
        }
    }
}

pub fn record_suppressed_version(data_dir: &Path, version: &str, reason: &str) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (data_dir, version, reason);
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let root = rollback_root_dir(data_dir);
        let mut st = load_state_unlocked(&root);
        push_suppressed_locked(&mut st, version, reason);
        let _ = save_state_unlocked(&root, &st);
    }
}

pub fn record_ui_hot_update_tx(
    data_dir: &Path,
    from_version: &str,
    from_source: &str,
    to_version: &str,
    allow_rollback: bool,
) -> Result<(), String> {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (data_dir, from_version, from_source, to_version, allow_rollback);
        Ok(())
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !crate::ota_updater::split_ota_enabled() {
            return Ok(());
        }
        let clean_from = clean_ver(from_version);
        let clean_to = clean_ver(to_version);
        let cfg_rel = snapshot_non_sensitive_configs(data_dir);
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let root = rollback_root_dir(data_dir);
        let mut st = load_state_unlocked(&root);
        st.suppressed_versions.retain(|e| e.version != clean_to);
        st.last_tx = Some(OtaRollbackTx {
            track: "ui_hot".to_owned(),
            from_version: clean_from,
            from_source: from_source.to_owned(),
            to_version: clean_to,
            updated_at_ms: crate::ota_updater::now_epoch_ms(),
            healthy_confirmed: false,
            boot_attempts: 0,
            active_boot_pid: None,
            target_install_path: None,
            backup_rel_path: None,
            backup_sha256: None,
            config_snapshot_rel_path: cfg_rel,
            allow_rollback,
            uses_system_service_backup: false,
        });
        save_state_unlocked(&root, &st)
    }
}

#[cfg(any(target_os = "macos", test))]
const MACOS_CORE_BACKUP_DIR_NAME: &str = "KuKuRemote.app-backup";
#[cfg(any(target_os = "macos", test))]
const MACOS_LEGACY_CORE_BACKUP_APP_NAME: &str = "KuKu Remote.app";

/// Returns the non-`.app` directory name used for archiving a macOS `.app` bundle inside
/// `<data_dir>/ota_rollback/core/v<ver>/` so LaunchServices does not index duplicate
/// `com.kukuvm.remote` bundles.
#[cfg(any(target_os = "macos", test))]
fn macos_core_backup_dir_name(_target_install_path: &Path) -> &'static str {
    MACOS_CORE_BACKUP_DIR_NAME
}

/// Resolves a macOS core backup path with backward compatibility for both the non-`.app`
/// `KuKuRemote.app-backup` layout and legacy `KuKu Remote.app` archives.
#[cfg(any(target_os = "macos", test))]
fn resolve_macos_core_backup_path(root: &Path, backup_rel_path: &str) -> PathBuf {
    let primary = root.join(backup_rel_path);
    if primary.is_dir() {
        return primary;
    }
    if let Some(parent) = primary.parent() {
        let new_backup = parent.join(MACOS_CORE_BACKUP_DIR_NAME);
        if new_backup.is_dir() {
            return new_backup;
        }
        let legacy_app = parent.join(MACOS_LEGACY_CORE_BACKUP_APP_NAME);
        if legacy_app.is_dir() {
            return legacy_app;
        }
    }
    primary
}

/// Archives the currently running Desktop executable (or macOS `.app` bundle via APFS CoW clone)
/// into `<data_dir>/ota_rollback/core/v<from_version>/` before replacing it, removing any older
/// backup slot so strictly one N-1 snapshot is kept on disk.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn archive_core_backup_and_record_tx(
    data_dir: &Path,
    from_version: &str,
    to_version: &str,
    target_install_path: &Path,
    allow_rollback: bool,
) -> Result<PathBuf, String> {
    let clean_from = clean_ver(from_version);
    let clean_to = clean_ver(to_version);
    let root = rollback_root_dir(data_dir);
    let core_root = root.join("core");
    let ver_dir = core_root.join(format!("v{clean_from}"));

    if core_root.is_dir()
        && let Ok(entries) = fs::read_dir(&core_root)
    {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && p != ver_dir {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }
    if ver_dir.exists() {
        let _ = fs::remove_dir_all(&ver_dir);
    }
    fs::create_dir_all(&ver_dir).map_err(|e| format!("无法创建回退备份目录: {e}"))?;

    let (backup_rel_path, backup_sha256, backup_exec_path) = {
        #[cfg(target_os = "macos")]
        {
            let backup_dir_name = macos_core_backup_dir_name(target_install_path);
            let dst_app = ver_dir.join(backup_dir_name);
            let cow_ok = std::process::Command::new("/bin/cp")
                .args(["-cR"])
                .arg(target_install_path)
                .arg(&dst_app)
                .status()
                .is_ok_and(|s| s.success());
            if !cow_ok {
                let _ = fs::remove_dir_all(&dst_app);
                let cp_status = std::process::Command::new("/bin/cp")
                    .args(["-aR"])
                    .arg(target_install_path)
                    .arg(&dst_app)
                    .status()
                    .map_err(|e| format!("备份旧版 .app 失败: {e}"))?;
                if !cp_status.success() {
                    return Err("备份旧版 .app 返回非零退出码".into());
                }
            }
            let exec_path = dst_app
                .join("Contents")
                .join("MacOS")
                .join("kuku-remote-app");
            if !exec_path.is_file() {
                return Err("备份旧版 .app 缺少主可执行文件".into());
            }
            let (sha, _) = crate::ota_updater::compute_file_sha256_streaming(&exec_path)?;
            (
                format!("core/v{clean_from}/{backup_dir_name}"),
                sha,
                exec_path,
            )
        }
        #[cfg(target_os = "windows")]
        {
            let file_name = target_install_path
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("kuku-remote-app.exe");
            let dst_exe = ver_dir.join(file_name);
            fs::copy(target_install_path, &dst_exe)
                .map_err(|e| format!("备份旧版程序失败: {e}"))?;
            let (sha, _) = crate::ota_updater::compute_file_sha256_streaming(&dst_exe)?;
            (format!("core/v{clean_from}/{file_name}"), sha, dst_exe)
        }
        #[cfg(target_os = "linux")]
        {
            let file_name = target_install_path
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("kuku-remote-app");
            let dst_bin = ver_dir.join(file_name);
            fs::copy(target_install_path, &dst_bin)
                .map_err(|e| format!("备份旧版程序失败: {e}"))?;
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(meta) = fs::metadata(&dst_bin) {
                    let mut perms = meta.permissions();
                    perms.set_mode(0o755);
                    let _ = fs::set_permissions(&dst_bin, perms);
                }
            }
            let (sha, _) = crate::ota_updater::compute_file_sha256_streaming(&dst_bin)?;
            (format!("core/v{clean_from}/{file_name}"), sha, dst_bin)
        }
    };

    let cfg_rel = snapshot_non_sensitive_configs(data_dir);
    let _guard = ROLLBACK_STATE_LOCK.lock().ok();
    let mut st = load_state_unlocked(&root);
    st.suppressed_versions.retain(|e| e.version != clean_to);
    st.last_tx = Some(OtaRollbackTx {
        track: "core_silent".to_owned(),
        from_version: clean_from,
        from_source: "core_backup".to_owned(),
        to_version: clean_to,
        updated_at_ms: crate::ota_updater::now_epoch_ms(),
        healthy_confirmed: false,
        boot_attempts: 0,
        active_boot_pid: None,
        target_install_path: Some(target_install_path.to_string_lossy().into_owned()),
        backup_rel_path: Some(backup_rel_path),
        backup_sha256: Some(backup_sha256),
        config_snapshot_rel_path: cfg_rel,
        allow_rollback,
        uses_system_service_backup: false,
    });
    save_state_unlocked(&root, &st)?;
    Ok(backup_exec_path)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn clear_uncommitted_core_tx(data_dir: &Path, expected_to_version: &str) {
    let clean_to = clean_ver(expected_to_version);
    let _guard = ROLLBACK_STATE_LOCK.lock().ok();
    let root = rollback_root_dir(data_dir);
    let mut st = load_state_unlocked(&root);
    if st.last_tx.as_ref().is_some_and(|tx| {
        tx.track == "core_silent" && !tx.healthy_confirmed && tx.to_version == clean_to
    }) {
        st.last_tx = None;
        let _ = save_state_unlocked(&root, &st);
    }
}

#[cfg(target_os = "windows")]
pub fn mark_system_service_backup_ready(data_dir: &Path, expected_to_version: &str) {
    let clean_to = clean_ver(expected_to_version);
    let _guard = ROLLBACK_STATE_LOCK.lock().ok();
    let root = rollback_root_dir(data_dir);
    let mut st = load_state_unlocked(&root);
    if let Some(ref mut tx) = st.last_tx
        && tx.track == "core_silent"
        && tx.to_version == clean_to
    {
        tx.uses_system_service_backup = true;
        let _ = save_state_unlocked(&root, &st);
    }
}

/// Phase-0 pure-`std` OTA boot gate executed at the very top of `main()` before any `set_var`,
/// Tokio runtime, WebView, or GTK initialization.
pub fn run_stage0_ota_boot_gate(data_dir: &Path) -> Stage0BootAction {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = data_dir;
        Stage0BootAction::Continue
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        if !crate::ota_updater::split_ota_enabled() {
            return Stage0BootAction::Continue;
        }
        let native_ver = clean_ver(&kuku_proto::native_build_version());
        let root = rollback_root_dir(data_dir);
        let should_rollback_tx = {
            let _guard = ROLLBACK_STATE_LOCK.lock().ok();
            let mut st = load_state_unlocked(&root);
            let Some(ref mut tx) = st.last_tx else {
                return Stage0BootAction::Continue;
            };
            if tx.track != "core_silent" || tx.healthy_confirmed || tx.to_version != native_ver {
                return Stage0BootAction::Continue;
            }
            if let Some(prev_pid) = tx.active_boot_pid
                && prev_pid != std::process::id()
                && is_pid_alive_pure_std(prev_pid).is_some()
            {
                return Stage0BootAction::Continue;
            }
            tx.boot_attempts = tx.boot_attempts.saturating_add(1);
            tx.active_boot_pid = Some(std::process::id());
            let attempts = tx.boot_attempts;
            let snapshot_tx = tx.clone();
            let _ = save_state_unlocked(&root, &st);
            if attempts > 2 {
                Some(snapshot_tx)
            } else {
                None
            }
        };

        let Some(tx) = should_rollback_tx else {
            return Stage0BootAction::Continue;
        };

        // 2+ failed starts without healthy confirmation: restore N-1 immediately before touching UI!
        let (reason_code, crash_summary, diag_excerpt) =
            collect_boot_failure_digest(data_dir, &tx.to_version, "stage0_2strike");
        if restore_core_backup_for_tx(data_dir, &tx).is_ok() {
            finalize_auto_rollback_state(
                data_dir,
                &tx,
                "auto_boot_guard",
                &reason_code,
                &crash_summary,
                diag_excerpt,
            );
            relaunch_restored_core_binary(&tx, true);
            return Stage0BootAction::ExitAfterRollback;
        }
        Stage0BootAction::Continue
    }
}

/// Marks the currently running version healthy once the UI mounts or background core reaches steady state.
pub fn confirm_app_boot_healthy(data_dir: &Path) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !crate::ota_updater::split_ota_enabled() {
            return;
        }
        let disp_ver = clean_ver(&kuku_proto::app_display_version());
        let native_ver = clean_ver(&kuku_proto::native_build_version());
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let root = rollback_root_dir(data_dir);
        let mut st = load_state_unlocked(&root);
        let Some(ref mut tx) = st.last_tx else {
            return;
        };
        let matches = (tx.track == "ui_hot" && tx.to_version == disp_ver)
            || (tx.track == "core_silent" && tx.to_version == native_ver);
        if matches && (!tx.healthy_confirmed || tx.active_boot_pid.is_some()) {
            tx.healthy_confirmed = true;
            tx.active_boot_pid = None;
            let _ = save_state_unlocked(&root, &st);
        }
    }
}

pub fn get_ota_rollback_status(data_dir: &Path) -> OtaRollbackStatusView {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
        OtaRollbackStatusView::default()
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !crate::ota_updater::split_ota_enabled() {
            return OtaRollbackStatusView::default();
        }
        let root = rollback_root_dir(data_dir);
        let disp_ver = clean_ver(&kuku_proto::app_display_version());
        let native_ver = clean_ver(&kuku_proto::native_build_version());
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let st = load_state_unlocked(&root);
        let auto_notice: Option<AutoRollbackNotice> = fs::read_to_string(root.join(AUTO_NOTICE_FILE_NAME))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok());
        let has_pending_feedback = root.join(PENDING_FEEDBACK_FILE_NAME).is_file();
        let suppressed_versions: Vec<String> = st
            .suppressed_versions
            .iter()
            .map(|e| e.version.clone())
            .collect();

        if let Some(ref tx) = st.last_tx {
            let tx_active_here = match tx.track.as_str() {
                "ui_hot" => tx.to_version == disp_ver && tx.from_version != disp_ver,
                "core_silent" => {
                    tx.to_version == native_ver
                        && tx.from_version != native_ver
                        && tx
                            .backup_rel_path
                            .as_deref()
                            .is_some_and(|rel| {
                                #[cfg(target_os = "macos")]
                                {
                                    resolve_macos_core_backup_path(&root, rel).exists()
                                }
                                #[cfg(not(target_os = "macos"))]
                                {
                                    root.join(rel).exists()
                                }
                            })
                }
                _ => false,
            };
            if tx_active_here {
                return OtaRollbackStatusView {
                    can_rollback: tx.allow_rollback,
                    track: Some(tx.track.clone()),
                    from_version: Some(tx.from_version.clone()),
                    to_version: Some(tx.to_version.clone()),
                    from_source: Some(tx.from_source.clone()),
                    updated_at_ms: Some(tx.updated_at_ms),
                    allow_rollback: tx.allow_rollback,
                    suppressed_versions,
                    auto_rollback_notice: auto_notice,
                    has_pending_feedback,
                };
            }
        }

        OtaRollbackStatusView {
            can_rollback: false,
            track: None,
            from_version: None,
            to_version: None,
            from_source: None,
            updated_at_ms: None,
            allow_rollback: true,
            suppressed_versions,
            auto_rollback_notice: auto_notice,
            has_pending_feedback,
        }
    }
}

/// Captures the new version's scrubbed diagnostic log snapshot and persists a feedback draft to
/// `<data_dir>/ota_rollback/pending_feedback.json` BEFORE performing rollback.
pub fn save_pending_rollback_feedback(
    data_dir: &Path,
    from_version: &str,
    to_version: &str,
    track: &str,
    trigger: &str,
    input: &RollbackFeedbackInput,
    crash_summary: Option<String>,
) -> Result<(), String> {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (
            data_dir,
            from_version,
            to_version,
            track,
            trigger,
            input,
            crash_summary,
        );
        Ok(())
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !input.submit_feedback {
            return Ok(());
        }
        let diag_log_excerpt = if input.include_diag_log {
            let snap = kuku_proto::get_diagnostic_log_snapshot(180, false, true);
            let txt = snap.log_text.trim().to_owned();
            if txt.is_empty() { None } else { Some(txt) }
        } else {
            None
        };
        let draft = PendingRollbackFeedback {
            from_version: clean_ver(from_version),
            to_version: clean_ver(to_version),
            track: track.to_owned(),
            trigger: trigger.to_owned(),
            reasons: input
                .reasons
                .iter()
                .map(|r| r.trim().to_owned())
                .filter(|r| !r.is_empty())
                .take(8)
                .collect(),
            user_note: input.user_note.trim().chars().take(4000).collect(),
            include_diag_log: input.include_diag_log,
            anonymous: input.anonymous,
            diag_log_excerpt,
            crash_summary,
            created_at_ms: crate::ota_updater::now_epoch_ms(),
            submit_attempts: 0,
        };
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let path = rollback_root_dir(data_dir).join(PENDING_FEEDBACK_FILE_NAME);
        write_json_atomic(&path, &draft)
    }
}

pub fn load_pending_rollback_feedback(data_dir: &Path) -> Option<PendingRollbackFeedback> {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
        None
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let path = rollback_root_dir(data_dir).join(PENDING_FEEDBACK_FILE_NAME);
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }
}

pub fn increment_or_clear_pending_rollback_feedback(data_dir: &Path, clear: bool) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (data_dir, clear);
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let path = rollback_root_dir(data_dir).join(PENDING_FEEDBACK_FILE_NAME);
        if clear {
            let _ = fs::remove_file(path);
            return;
        }
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(mut draft) = serde_json::from_str::<PendingRollbackFeedback>(&raw)
        {
            draft.submit_attempts = draft.submit_attempts.saturating_add(1);
            if draft.submit_attempts >= 5 {
                let _ = fs::remove_file(path);
            } else {
                let _ = write_json_atomic(&path, &draft);
            }
        }
    }
}

pub fn load_auto_rollback_notice(data_dir: &Path) -> Option<AutoRollbackNotice> {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
        None
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let path = rollback_root_dir(data_dir).join(AUTO_NOTICE_FILE_NAME);
        fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }
}

pub fn dismiss_auto_rollback_notice(data_dir: &Path) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let _ = fs::remove_file(rollback_root_dir(data_dir).join(AUTO_NOTICE_FILE_NAME));
    }
}

pub fn record_auto_ui_rollback_notice(
    data_dir: &Path,
    from_version: &str,
    to_version: &str,
    reason: &str,
) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = (data_dir, from_version, to_version, reason);
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        let clean_from = clean_ver(from_version);
        let clean_to = clean_ver(to_version);
        let snap = kuku_proto::get_diagnostic_log_snapshot(120, false, true);
        let excerpt = if snap.log_text.trim().is_empty() {
            None
        } else {
            Some(snap.log_text)
        };
        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
        let root = rollback_root_dir(data_dir);
        let mut st = load_state_unlocked(&root);
        push_suppressed_locked(&mut st, &clean_to, "auto_ui_watchdog");
        if st
            .last_tx
            .as_ref()
            .is_some_and(|tx| tx.track == "ui_hot" && tx.to_version == clean_to)
        {
            st.last_tx = None;
        }
        let _ = save_state_unlocked(&root, &st);
        let notice = AutoRollbackNotice {
            from_version: clean_from,
            to_version: clean_to,
            track: "ui_hot".to_owned(),
            trigger: "auto_ui_watchdog".to_owned(),
            reason_code: "ui_boot_failure".to_owned(),
            crash_summary: kuku_proto::scrub_crash_text(reason),
            diag_log_excerpt: excerpt,
            occurred_at_ms: crate::ota_updater::now_epoch_ms(),
        };
        let _ = write_json_atomic(&root.join(AUTO_NOTICE_FILE_NAME), &notice);
    }
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
pub fn consume_ui_rollback_tx(data_dir: &Path, suppress_reason: &str) -> Option<OtaRollbackTx> {
    let _guard = ROLLBACK_STATE_LOCK.lock().ok();
    let root = rollback_root_dir(data_dir);
    let mut st = load_state_unlocked(&root);
    let tx = st.last_tx.take()?;
    if tx.track != "ui_hot" {
        st.last_tx = Some(tx);
        return None;
    }
    push_suppressed_locked(&mut st, &tx.to_version, suppress_reason);
    let _ = save_state_unlocked(&root, &st);
    Some(tx)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn consume_core_rollback_tx(data_dir: &Path, suppress_reason: &str) -> Option<OtaRollbackTx> {
    let _guard = ROLLBACK_STATE_LOCK.lock().ok();
    let root = rollback_root_dir(data_dir);
    let mut st = load_state_unlocked(&root);
    let tx = st.last_tx.take()?;
    if tx.track != "core_silent" {
        st.last_tx = Some(tx);
        return None;
    }
    push_suppressed_locked(&mut st, &tx.to_version, suppress_reason);
    let _ = save_state_unlocked(&root, &st);
    Some(tx)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn read_active_core_tx(data_dir: &Path) -> Option<OtaRollbackTx> {
    let _guard = ROLLBACK_STATE_LOCK.lock().ok();
    let st = load_state_unlocked(&rollback_root_dir(data_dir));
    st.last_tx.filter(|tx| tx.track == "core_silent")
}

/// Spawns the Known-Good Boot Guardian from the archived N-1 executable in pure `std` mode.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn spawn_known_good_boot_guardian(backup_exec: &Path, child_pid: u32, data_dir: &Path) {
    let mut cmd = std::process::Command::new(backup_exec);
    cmd.arg("--ota-boot-guard")
        .arg(child_pid.to_string())
        .arg(data_dir.as_os_str())
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    }
    let _ = cmd.spawn();
}

#[cfg(any(target_os = "windows", test))]
fn select_windows_rollback_elevated_helper_exe(
    current_exe: Option<&Path>,
    backup_path: &Path,
) -> PathBuf {
    if let Some(cur) = current_exe {
        let norm = cur.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
        let in_user_ota_dir = norm.contains("\\ota_rollback\\") || norm.contains("\\updates\\");
        if !in_user_ota_dir && cur.is_file() {
            return cur.to_path_buf();
        }
    }
    backup_path.to_path_buf()
}

/// Verifies integrity (SHA-256 + executable header + macOS codesign) and atomically restores
/// the archived N-1 core binary/app bundle.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn restore_core_backup_for_tx(data_dir: &Path, tx: &OtaRollbackTx) -> Result<PathBuf, String> {
    let root = rollback_root_dir(data_dir);
    let rel = tx
        .backup_rel_path
        .as_deref()
        .ok_or_else(|| "缺少核心版本回退备份路径".to_owned())?;
    let expected_sha = tx
        .backup_sha256
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() == 64)
        .ok_or_else(|| "回退备份缺少 SHA-256 完整性校验值".to_owned())?;
    let target_str = tx
        .target_install_path
        .as_deref()
        .ok_or_else(|| "缺少目标安装路径".to_owned())?;
    let target_path = PathBuf::from(target_str);
    #[cfg(target_os = "macos")]
    let backup_path = resolve_macos_core_backup_path(&root, rel);
    #[cfg(not(target_os = "macos"))]
    let backup_path = root.join(rel);

    #[cfg(target_os = "macos")]
    {
        if !backup_path.is_dir() {
            return Err("未找到可回退的 macOS 旧版应用快照".into());
        }
        let backup_bin = backup_path
            .join("Contents")
            .join("MacOS")
            .join("kuku-remote-app");
        if !backup_bin.is_file() {
            return Err("macOS 旧版快照缺少主程序".into());
        }
        let (actual_sha, _) = crate::ota_updater::compute_file_sha256_streaming(&backup_bin)?;
        if actual_sha != expected_sha {
            return Err("macOS 旧版快照 SHA-256 校验未通过，已拒绝回退".into());
        }
        crate::ota_updater::verify_macho_file_matches_current_arch(&backup_bin)?;
        crate::ota_updater::verify_macos_app_codesign(&backup_path, &backup_bin)?;

        let apps_parent = target_path
            .parent()
            .ok_or_else(|| "无法定位 .app 父目录".to_owned())?;
        let stage_dir =
            apps_parent.join(format!(".kuku-remote-rollback-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&stage_dir)
            .map_err(|e| format!("无法创建回退暂存目录: {e}"))?;
        let app_name = target_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("KuKu Remote.app");
        let staged_app = stage_dir.join(app_name);
        let cp_ok = std::process::Command::new("/bin/cp")
            .args(["-cR"])
            .arg(&backup_path)
            .arg(&staged_app)
            .status()
            .is_ok_and(|s| s.success());
        if !cp_ok {
            let _ = fs::remove_dir_all(&staged_app);
            let cp2 = std::process::Command::new("/bin/cp")
                .args(["-aR"])
                .arg(&backup_path)
                .arg(&staged_app)
                .status()
                .map_err(|e| {
                    let _ = fs::remove_dir_all(&stage_dir);
                    format!("准备回退快照失败: {e}")
                })?;
            if !cp2.success() {
                let _ = fs::remove_dir_all(&stage_dir);
                return Err("准备 macOS 回退快照失败".into());
            }
        }
        let prev_broken = apps_parent.join(".KuKu-Remote-broken.app");
        let _ = fs::remove_dir_all(&prev_broken);
        if target_path.exists() {
            fs::rename(&target_path, &prev_broken).map_err(|e| {
                let _ = fs::remove_dir_all(&stage_dir);
                format!("备份异常新版 .app 失败: {e}")
            })?;
        }
        if let Err(e) = fs::rename(&staged_app, &target_path) {
            if prev_broken.exists() {
                let _ = fs::rename(&prev_broken, &target_path);
            }
            let _ = fs::remove_dir_all(&stage_dir);
            return Err(format!("恢复旧版 KuKu Remote.app 失败: {e}"));
        }
        let _ = fs::remove_dir_all(&prev_broken);
        let _ = fs::remove_dir_all(&stage_dir);
    }

    #[cfg(target_os = "windows")]
    {
        use std::io::{ErrorKind, Read as _};
        if !backup_path.is_file() {
            return Err("未找到可回退的 Windows 旧版核心文件".into());
        }
        let (actual_sha, _) = crate::ota_updater::compute_file_sha256_streaming(&backup_path)?;
        if actual_sha != expected_sha {
            return Err("Windows 旧版快照 SHA-256 校验未通过，已拒绝回退".into());
        }
        let mut magic = [0u8; 2];
        let ok_mz = fs::File::open(&backup_path)
            .and_then(|mut f| f.read_exact(&mut magic))
            .is_ok()
            && &magic == b"MZ";
        if !ok_mz {
            return Err("Windows 旧版快照可执行文件头校验失败".into());
        }
        match crate::ota_updater::swap_windows_core_exe_with_service_refresh(
            &backup_path,
            &target_path,
            &tx.from_version,
            None,
        ) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                // First try unattended LPE-safe SYSTEM service rollback if available.
                if tx.uses_system_service_backup
                    && try_windows_service_unattended_rollback(&tx.from_version, &tx.to_version)
                {
                    // Restored via KuKuRemoteService without UAC prompt.
                } else {
                    let params = format!(
                        "--apply-windows-core-ota \"{}\" \"{}\" \"{}\"",
                        backup_path.display(),
                        target_path.display(),
                        tx.from_version
                    );
                    let cur_exe = std::env::current_exe().ok();
                    let helper_exe =
                        select_windows_rollback_elevated_helper_exe(cur_exe.as_deref(), &backup_path);
                    crate::ota_updater::run_elevated_windows_helper_and_wait(&helper_exe, &params)?;
                }
            }
            Err(err) => return Err(format!("恢复 Windows 旧版核心失败: {err}")),
        }
    }

    #[cfg(target_os = "linux")]
    {
        use std::io::Read as _;
        if !backup_path.is_file() {
            return Err("未找到可回退的 Linux 旧版核心文件".into());
        }
        let (actual_sha, _) = crate::ota_updater::compute_file_sha256_streaming(&backup_path)?;
        if actual_sha != expected_sha {
            return Err("Linux 旧版快照 SHA-256 校验未通过，已拒绝回退".into());
        }
        let mut hdr = [0u8; 20];
        let mut f = fs::File::open(&backup_path)
            .map_err(|e| format!("读取 Linux 旧版快照失败: {e}"))?;
        f.read_exact(&mut hdr)
            .map_err(|_| "Linux 旧版快照 ELF 文件头不完整".to_owned())?;
        crate::ota_updater::verify_elf_header(&hdr, std::env::consts::ARCH)?;
        crate::ota_updater::install_linux_staged_binary_with_pkexec_fallback(
            &backup_path,
            &target_path,
        )?;
    }

    // Prune any hot_ui bundles strictly newer than `from_version` so restored core never mounts
    // a broken UI from the failed version.
    crate::ota_updater::prune_hot_ui_newer_than(data_dir, &tx.from_version);
    Ok(target_path)
}

#[cfg(target_os = "windows")]
fn try_windows_service_unattended_rollback(from_version: &str, to_version: &str) -> bool {
    let handoff = PathBuf::from(crate::win_service::HANDOFF_DIR);
    let req_path = handoff.join("ota_rollback_request.json");
    let done_path = handoff.join("ota_rollback_done.json");
    let _ = fs::remove_file(&done_path);
    let req = WindowsRollbackRequest {
        from_version: clean_ver(from_version),
        to_version: clean_ver(to_version),
        requested_at_ms: crate::ota_updater::now_epoch_ms(),
    };
    if write_json_atomic(&req_path, &req).is_err() {
        return false;
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
    while std::time::Instant::now() < deadline {
        if let Ok(raw) = fs::read_to_string(&done_path)
            && let Ok(done) = serde_json::from_str::<WindowsRollbackDone>(&raw)
            && done.ok
            && done.restored_version == req.from_version
        {
            let _ = fs::remove_file(&done_path);
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    let _ = fs::remove_file(&req_path);
    false
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn finalize_auto_rollback_state(
    data_dir: &Path,
    tx: &OtaRollbackTx,
    trigger: &str,
    reason_code: &str,
    crash_summary: &str,
    diag_log_excerpt: Option<String>,
) {
    let _guard = ROLLBACK_STATE_LOCK.lock().ok();
    let root = rollback_root_dir(data_dir);
    let mut st = load_state_unlocked(&root);
    push_suppressed_locked(&mut st, &tx.to_version, reason_code);
    st.last_tx = None;
    let _ = save_state_unlocked(&root, &st);
    let notice = AutoRollbackNotice {
        from_version: tx.from_version.clone(),
        to_version: tx.to_version.clone(),
        track: tx.track.clone(),
        trigger: trigger.to_owned(),
        reason_code: reason_code.to_owned(),
        crash_summary: kuku_proto::scrub_crash_text(crash_summary),
        diag_log_excerpt,
        occurred_at_ms: crate::ota_updater::now_epoch_ms(),
    };
    let _ = write_json_atomic(&root.join(AUTO_NOTICE_FILE_NAME), &notice);
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn collect_boot_failure_digest(
    data_dir: &Path,
    broken_version: &str,
    fallback_code: &str,
) -> (String, String, Option<String>) {
    let crash_dir = data_dir.join("crash_guard");
    let mut best_summary: Option<(u64, String, String)> = None;
    if let Ok(entries) = fs::read_dir(&crash_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with("pending_")
                && name.ends_with(".json")
                && let Ok(raw) = fs::read_to_string(&p)
                && let Ok(rep) = serde_json::from_str::<kuku_proto::LocalCrashPendingReport>(&raw)
                && clean_ver(&rep.app_version) == clean_ver(broken_version)
            {
                let code = rep
                    .signal_or_code
                    .clone()
                    .unwrap_or_else(|| rep.crash_kind.clone());
                if best_summary
                    .as_ref()
                    .is_none_or(|(ts, _, _)| rep.occurred_at_ms >= *ts)
                {
                    best_summary = Some((rep.occurred_at_ms, code, rep.error_summary));
                }
            }
        }
    }

    let diag_tail = read_recent_diag_tail(data_dir, 60);
    if let Some((_, code, summary)) = best_summary {
        (code, summary, diag_tail)
    } else {
        (
            fallback_code.to_owned(),
            format!("v{broken_version} failed to start cleanly within boot grace window"),
            diag_tail,
        )
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn read_recent_diag_tail(data_dir: &Path, max_lines: usize) -> Option<String> {
    let candidates = [
        data_dir.join("diagnostics").join("kuku-diag.log"),
        data_dir.join("diagnostics").join("kuku-diag.1.log"),
    ];
    for p in candidates {
        if let Ok(raw) = fs::read_to_string(&p) {
            let lines: Vec<&str> = raw.lines().collect();
            let start = lines.len().saturating_sub(max_lines);
            let tail = lines[start..].join("\n");
            let clean = kuku_proto::scrub_crash_text(tail.trim());
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn relaunch_restored_core_binary(tx: &OtaRollbackTx, rolled_back_flag: bool) {
    let Some(ref target_str) = tx.target_install_path else {
        return;
    };
    let target = PathBuf::from(target_str);
    #[cfg(target_os = "macos")]
    {
        let mut cmd = std::process::Command::new("/usr/bin/open");
        cmd.args(["-n"]).arg(&target).args(["--args", "--ota-relaunch"]);
        if rolled_back_flag {
            cmd.arg("--rolled-back");
        }
        let _ = cmd.spawn();
    }
    #[cfg(not(target_os = "macos"))]
    {
        let mut cmd = std::process::Command::new(&target);
        cmd.arg("--ota-relaunch");
        if rolled_back_flag {
            cmd.arg("--rolled-back");
        }
        let _ = cmd.spawn();
    }
}

#[cfg(all(unix, not(any(target_os = "android", target_os = "ios"))))]
unsafe extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn is_pid_alive_pure_std(pid: u32) -> Option<Option<i32>> {
    if pid == 0 {
        return None;
    }
    #[cfg(unix)]
    {
        const ESRCH: i32 = 3;
        let Ok(raw_pid) = i32::try_from(pid) else {
            return None;
        };
        let rc = unsafe { kill(raw_pid, 0) };
        if rc == 0 {
            Some(None)
        } else {
            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err == ESRCH {
                None
            } else {
                Some(None)
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> *mut std::ffi::c_void;
            fn WaitForSingleObject(h_handle: *mut std::ffi::c_void, dw_milliseconds: u32) -> u32;
            fn GetExitCodeProcess(
                h_process: *mut std::ffi::c_void,
                lp_exit_code: *mut u32,
            ) -> i32;
            fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
        }
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x0000_1000;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        unsafe {
            let h = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return None;
            }
            let wait = WaitForSingleObject(h, 0);
            if wait == WAIT_TIMEOUT {
                let _ = CloseHandle(h);
                return Some(None);
            }
            let mut code = 0u32;
            let ok = GetExitCodeProcess(h, &mut code);
            let _ = CloseHandle(h);
            if ok != 0 {
                Some(Some(code as i32))
            } else {
                None
            }
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn terminate_pid_best_effort(pid: u32) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        const SIGKILL: i32 = 9;
        if let Ok(raw_pid) = i32::try_from(pid) {
            unsafe {
                let _ = kill(raw_pid, SIGKILL);
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(
                dw_desired_access: u32,
                b_inherit_handle: i32,
                dw_process_id: u32,
            ) -> *mut std::ffi::c_void;
            fn TerminateProcess(h_process: *mut std::ffi::c_void, u_exit_code: u32) -> i32;
            fn CloseHandle(h_object: *mut std::ffi::c_void) -> i32;
        }
        const PROCESS_TERMINATE: u32 = 0x0001;
        unsafe {
            let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !h.is_null() {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn watch_boot_attempt_until_healthy_or_failed(
    initial_pid: u32,
    data_dir: &Path,
    expected_to_version: &str,
    grace_ms: u64,
    poll_ms: u64,
) -> Result<(), (String, Option<u32>)> {
    let root = rollback_root_dir(data_dir);
    let started = std::time::Instant::now();
    let deadline = started + std::time::Duration::from_millis(grace_ms);
    let mut tracked_pid = initial_pid;

    loop {
        let st = {
            let _guard = ROLLBACK_STATE_LOCK.lock().ok();
            load_state_unlocked(&root)
        };
        if let Some(ref tx) = st.last_tx {
            if tx.to_version == expected_to_version && tx.healthy_confirmed {
                return Ok(());
            }
            if tracked_pid == 0
                && let Some(p) = tx.active_boot_pid
                && p != 0
            {
                tracked_pid = p;
            }
        } else {
            // Transaction already resolved cleanly or rolled back by Stage-0
            return Ok(());
        }

        if tracked_pid != 0 {
            match is_pid_alive_pure_std(tracked_pid) {
                None => {
                    // Wait 120ms for any final state flush before deciding failure
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    let st_after = {
                        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
                        load_state_unlocked(&root)
                    };
                    if st_after
                        .last_tx
                        .as_ref()
                        .is_none_or(|tx| tx.healthy_confirmed)
                    {
                        return Ok(());
                    }
                    return Err(("process_exited_before_healthy".into(), None));
                }
                Some(Some(exit_code)) => {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    let st_after = {
                        let _guard = ROLLBACK_STATE_LOCK.lock().ok();
                        load_state_unlocked(&root)
                    };
                    if st_after
                        .last_tx
                        .as_ref()
                        .is_none_or(|tx| tx.healthy_confirmed)
                    {
                        return Ok(());
                    }
                    return Err((format!("exit_code_{exit_code}"), None));
                }
                Some(None) => {}
            }
        }

        if std::time::Instant::now() >= deadline {
            return Err((
                "boot_health_timeout_15s".into(),
                if tracked_pid != 0 {
                    Some(tracked_pid)
                } else {
                    None
                },
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(poll_ms));
    }
}

/// Entrypoint for `--ota-boot-guard <child_pid> <data_dir>`, executed by the archived Known-Good
/// N-1 binary in pure `std` mode (zero Tokio/WebView/GTK) to protect `Core Silent OTA` relaunches
/// with automatic 1x retry + Strike-2 auto-rollback.
pub fn run_ota_boot_guard_blocking(initial_child_pid: u32, data_dir: &Path) -> i32 {
    run_ota_boot_guard_with_timeouts(
        initial_child_pid,
        data_dir,
        BOOT_GUARD_GRACE_MS,
        BOOT_GUARD_POLL_MS,
    )
}

pub fn run_ota_boot_guard_with_timeouts(
    initial_child_pid: u32,
    data_dir: &Path,
    grace_ms: u64,
    poll_ms: u64,
) -> i32 {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = (initial_child_pid, data_dir, grace_ms, poll_ms);
        0
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let root = rollback_root_dir(data_dir);
        let Some(initial_tx) = read_active_core_tx(data_dir) else {
            return 0;
        };
        if initial_tx.healthy_confirmed {
            return 0;
        }

        // Strike 1
        let strike1 = watch_boot_attempt_until_healthy_or_failed(
            initial_child_pid,
            data_dir,
            &initial_tx.to_version,
            grace_ms,
            poll_ms,
        );
        if strike1.is_ok() {
            return 0;
        }
        let (s1_reason, s1_hung_pid) = strike1.unwrap_err();
        if let Some(pid) = s1_hung_pid {
            terminate_pid_best_effort(pid);
        }

        // Ensure `boot_attempts >= 1` before relaunching for Strike 2, and clear stale `active_boot_pid`
        let target_path_opt = {
            let _guard = ROLLBACK_STATE_LOCK.lock().ok();
            let mut st = load_state_unlocked(&root);
            let Some(ref mut tx) = st.last_tx else {
                return 0;
            };
            if tx.healthy_confirmed || tx.to_version != initial_tx.to_version {
                return 0;
            }
            if tx.boot_attempts < 1 {
                tx.boot_attempts = 1;
            }
            tx.active_boot_pid = None;
            let tp = tx.target_install_path.clone();
            let _ = save_state_unlocked(&root, &st);
            tp
        };

        let strike2_pid = if let Some(target_str) = target_path_opt {
            let target = PathBuf::from(target_str);
            #[cfg(target_os = "macos")]
            {
                let _ = std::process::Command::new("/usr/bin/open")
                    .args(["-n"])
                    .arg(&target)
                    .args(["--args", "--ota-relaunch"])
                    .spawn();
                0u32
            }
            #[cfg(not(target_os = "macos"))]
            {
                std::process::Command::new(&target)
                    .arg("--ota-relaunch")
                    .spawn()
                    .map(|c| c.id())
                    .unwrap_or(0)
            }
        } else {
            0u32
        };

        // Strike 2
        let strike2 = watch_boot_attempt_until_healthy_or_failed(
            strike2_pid,
            data_dir,
            &initial_tx.to_version,
            grace_ms,
            poll_ms,
        );
        if strike2.is_ok() {
            return 0;
        }
        let (s2_reason, s2_hung_pid) = strike2.unwrap_err();
        if let Some(pid) = s2_hung_pid {
            terminate_pid_best_effort(pid);
        }

        let latest_tx = {
            let _guard = ROLLBACK_STATE_LOCK.lock().ok();
            load_state_unlocked(&root).last_tx
        };
        let Some(tx) = latest_tx else {
            return 0;
        };
        if tx.healthy_confirmed {
            return 0;
        }

        let fallback_code = if s2_reason.is_empty() {
            s1_reason
        } else {
            s2_reason
        };
        let (reason_code, crash_summary, diag_excerpt) =
            collect_boot_failure_digest(data_dir, &tx.to_version, &fallback_code);
        if restore_core_backup_for_tx(data_dir, &tx).is_ok() {
            finalize_auto_rollback_state(
                data_dir,
                &tx,
                "auto_boot_guard",
                &reason_code,
                &crash_summary,
                diag_excerpt,
            );
            relaunch_restored_core_binary(&tx, true);
        }
        0
    }
}

#[cfg(all(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
mod tests {
    use super::*;

    #[test]
    fn config_snapshot_copies_only_non_sensitive_allowlist() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-cfg-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("ui_preferences.json"), br#"{"theme":"dark"}"#).unwrap();
        fs::write(dir.join("account.json"), br#"{"access_token":"secret"}"#).unwrap();
        fs::write(dir.join("host_security.json"), br#"{"security_pin":"enc:v1:abc"}"#).unwrap();
        fs::write(dir.join("cloud_session.json"), br#"{"refresh_token":"tok"}"#).unwrap();

        let rel = snapshot_non_sensitive_configs(&dir).expect("should snapshot ui_preferences");
        let snap_dir = rollback_root_dir(&dir).join(rel);
        assert!(snap_dir.join("ui_preferences.json").is_file());
        assert!(!snap_dir.join("account.json").exists());
        assert!(!snap_dir.join("host_security.json").exists());
        assert!(!snap_dir.join("cloud_session.json").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn suppression_list_skips_rolled_back_version_until_cleared_or_superseded() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-sup-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        assert!(!is_version_suppressed(&dir, "0.1.9.012"));
        record_suppressed_version(&dir, "v0.1.9.012", "manual_rollback");
        let root = rollback_root_dir(&dir);
        assert!(
            load_state_unlocked(&root)
                .suppressed_versions
                .iter()
                .any(|e| e.version == "0.1.9.012")
        );
        if crate::ota_updater::split_ota_enabled() {
            assert!(is_version_suppressed(&dir, "0.1.9.012"));
            assert!(!is_version_suppressed(&dir, "0.1.9.013"));
        } else {
            assert!(!is_version_suppressed(&dir, "0.1.9.012"));
        }

        clear_suppressed_version(&dir, "0.1.9.012");
        assert!(!is_version_suppressed(&dir, "0.1.9.012"));
        assert!(load_state_unlocked(&root).suppressed_versions.is_empty());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn pending_feedback_draft_roundtrips_and_respects_diag_consent() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-fb-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();

        let no_submit = RollbackFeedbackInput {
            submit_feedback: false,
            reasons: vec!["crash".into()],
            user_note: "should not persist".into(),
            include_diag_log: true,
            anonymous: false,
        };
        save_pending_rollback_feedback(
            &dir,
            "0.1.9.010",
            "0.1.9.012",
            "ui_hot",
            "manual",
            &no_submit,
            None,
        )
        .unwrap();
        assert!(load_pending_rollback_feedback(&dir).is_none());

        let with_submit = RollbackFeedbackInput {
            submit_feedback: true,
            reasons: vec!["display_glitch".into(), "crash".into()],
            user_note: "screen flickers after update".into(),
            include_diag_log: false,
            anonymous: true,
        };
        save_pending_rollback_feedback(
            &dir,
            "0.1.9.010",
            "0.1.9.012",
            "core_silent",
            "manual",
            &with_submit,
            None,
        )
        .unwrap();
        let loaded = load_pending_rollback_feedback(&dir).expect("draft must exist");
        assert_eq!(loaded.from_version, "0.1.9.010");
        assert_eq!(loaded.to_version, "0.1.9.012");
        assert!(loaded.anonymous);
        assert!(loaded.diag_log_excerpt.is_none());

        increment_or_clear_pending_rollback_feedback(&dir, true);
        assert!(load_pending_rollback_feedback(&dir).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn macos_core_backup_name_avoids_app_suffix_and_resolves_legacy_fallback() {
        let install = Path::new("/Applications/KuKu Remote.app");
        let name = macos_core_backup_dir_name(install);
        assert_eq!(name, "KuKuRemote.app-backup");
        assert!(!name.ends_with(".app"));

        let root = std::env::temp_dir().join(format!("kuku-rb-mac-name-{}", uuid::Uuid::new_v4()));
        let ver_dir = root.join("core").join("v0.1.9.010");
        fs::create_dir_all(&ver_dir).unwrap();

        let new_rel = "core/v0.1.9.010/KuKuRemote.app-backup";
        let legacy_rel = "core/v0.1.9.010/KuKu Remote.app";
        let new_dir = ver_dir.join(MACOS_CORE_BACKUP_DIR_NAME);
        let legacy_dir = ver_dir.join(MACOS_LEGACY_CORE_BACKUP_APP_NAME);

        // Neither exists -> returns primary path verbatim
        assert_eq!(resolve_macos_core_backup_path(&root, new_rel), new_dir);

        // Only legacy `.app` exists -> new rel falls back to legacy `.app`
        fs::create_dir_all(&legacy_dir).unwrap();
        assert_eq!(resolve_macos_core_backup_path(&root, new_rel), legacy_dir);
        assert_eq!(
            resolve_macos_core_backup_path(&root, legacy_rel),
            legacy_dir
        );

        // Both exist -> exact requested path wins
        fs::create_dir_all(&new_dir).unwrap();
        assert_eq!(resolve_macos_core_backup_path(&root, new_rel), new_dir);
        assert_eq!(
            resolve_macos_core_backup_path(&root, legacy_rel),
            legacy_dir
        );

        // Only new non-`.app` backup exists -> legacy rel falls back to new backup
        fs::remove_dir_all(&legacy_dir).unwrap();
        assert_eq!(resolve_macos_core_backup_path(&root, new_rel), new_dir);
        assert_eq!(resolve_macos_core_backup_path(&root, legacy_rel), new_dir);

        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn restore_core_backup_rejects_tampered_sha256() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-sha-{}", uuid::Uuid::new_v4()));
        let install_dir = dir.join("install");
        let data_dir = dir.join("data");
        fs::create_dir_all(&install_dir).unwrap();
        fs::create_dir_all(&data_dir).unwrap();

        #[cfg(target_os = "macos")]
        let target_path = {
            let app = install_dir.join("KuKu Remote.app");
            let macos = app.join("Contents/MacOS");
            fs::create_dir_all(&macos).unwrap();
            fs::write(macos.join("kuku-remote-app"), b"dummy-macho").unwrap();
            app
        };
        #[cfg(not(target_os = "macos"))]
        let target_path = {
            let bin = install_dir.join("kuku-remote-app");
            fs::write(&bin, b"dummy-bin").unwrap();
            bin
        };

        let _backup_exec = archive_core_backup_and_record_tx(
            &data_dir,
            "0.1.9.010",
            "0.1.9.012",
            &target_path,
            true,
        )
        .unwrap();

        let mut tx = read_active_core_tx(&data_dir).expect("tx must exist");
        #[cfg(target_os = "macos")]
        {
            let rel = tx.backup_rel_path.as_deref().expect("backup_rel_path");
            assert!(
                rel.ends_with(MACOS_CORE_BACKUP_DIR_NAME) && !rel.ends_with(".app"),
                "macOS backup must avoid .app suffix to prevent LaunchServices pollution: {rel}"
            );
        }
        tx.backup_sha256 = Some("0".repeat(64));
        let err = restore_core_backup_for_tx(&data_dir, &tx).unwrap_err();
        assert!(
            err.contains("SHA-256"),
            "unexpected error for tampered backup sha256: {err}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn boot_guardian_auto_recovers_after_2_strike_timeout_or_exit() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-guard-{}", uuid::Uuid::new_v4()));
        let data_dir = dir.join("data");
        let root = rollback_root_dir(&data_dir);
        fs::create_dir_all(&root).unwrap();

        let tx = OtaRollbackTx {
            track: "core_silent".into(),
            from_version: "0.1.9.010".into(),
            from_source: "core_backup".into(),
            to_version: "0.1.9.012".into(),
            updated_at_ms: 1000,
            healthy_confirmed: false,
            boot_attempts: 0,
            active_boot_pid: None,
            target_install_path: Some(dir.join("missing-install-path").to_string_lossy().into_owned()),
            backup_rel_path: Some("core/v0.1.9.010/missing".into()),
            backup_sha256: Some("a".repeat(64)),
            config_snapshot_rel_path: None,
            allow_rollback: true,
            uses_system_service_backup: false,
        };
        save_state_unlocked(
            &root,
            &OtaRollbackState {
                schema_version: 1,
                last_tx: Some(tx),
                suppressed_versions: Vec::new(),
            },
        )
        .unwrap();

        // Confirming healthy short-circuits immediately
        {
            let mut st = load_state_unlocked(&root);
            st.last_tx.as_mut().unwrap().healthy_confirmed = true;
            save_state_unlocked(&root, &st).unwrap();
        }
        assert_eq!(run_ota_boot_guard_with_timeouts(0, &data_dir, 50, 10), 0);

        // Unhealthy state with 0 PID times out cleanly on both strikes without panicking
        {
            let mut st = load_state_unlocked(&root);
            st.last_tx.as_mut().unwrap().healthy_confirmed = false;
            save_state_unlocked(&root, &st).unwrap();
        }
        assert_eq!(run_ota_boot_guard_with_timeouts(0, &data_dir, 60, 15), 0);

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn clear_uncommitted_core_tx_only_clears_matching_unconfirmed_core_tx() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-clr-{}", uuid::Uuid::new_v4()));
        let data_dir = dir.join("data");
        let root = rollback_root_dir(&data_dir);
        fs::create_dir_all(&root).unwrap();

        let tx = OtaRollbackTx {
            track: "core_silent".into(),
            from_version: "0.1.9.010".into(),
            from_source: "core_backup".into(),
            to_version: "0.1.9.012".into(),
            updated_at_ms: 1000,
            healthy_confirmed: false,
            boot_attempts: 0,
            active_boot_pid: None,
            target_install_path: None,
            backup_rel_path: None,
            backup_sha256: None,
            config_snapshot_rel_path: None,
            allow_rollback: true,
            uses_system_service_backup: false,
        };
        save_state_unlocked(
            &root,
            &OtaRollbackState {
                schema_version: 1,
                last_tx: Some(tx),
                suppressed_versions: Vec::new(),
            },
        )
        .unwrap();

        // Mismatched version leaves tx intact
        clear_uncommitted_core_tx(&data_dir, "0.1.9.999");
        assert!(read_active_core_tx(&data_dir).is_some());

        // Confirmed tx stays intact
        {
            let mut st = load_state_unlocked(&root);
            st.last_tx.as_mut().unwrap().healthy_confirmed = true;
            save_state_unlocked(&root, &st).unwrap();
        }
        clear_uncommitted_core_tx(&data_dir, "0.1.9.012");
        assert!(read_active_core_tx(&data_dir).is_some());

        // Matching unconfirmed tx is cleared cleanly
        {
            let mut st = load_state_unlocked(&root);
            st.last_tx.as_mut().unwrap().healthy_confirmed = false;
            save_state_unlocked(&root, &st).unwrap();
        }
        clear_uncommitted_core_tx(&data_dir, "0.1.9.012");
        assert!(read_active_core_tx(&data_dir).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn stage0_boot_gate_handles_live_vs_dead_active_boot_pid() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-s0-{}", uuid::Uuid::new_v4()));
        let data_dir = dir.join("data");
        let root = rollback_root_dir(&data_dir);
        fs::create_dir_all(&root).unwrap();

        let native_ver = clean_ver(&kuku_proto::native_build_version());
        let tx = OtaRollbackTx {
            track: "core_silent".into(),
            from_version: "0.0.1.000".into(),
            from_source: "core_backup".into(),
            to_version: native_ver.clone(),
            updated_at_ms: 1000,
            healthy_confirmed: false,
            boot_attempts: 1,
            active_boot_pid: Some(999_999_999),
            target_install_path: None,
            backup_rel_path: None,
            backup_sha256: None,
            config_snapshot_rel_path: None,
            allow_rollback: true,
            uses_system_service_backup: false,
        };
        save_state_unlocked(
            &root,
            &OtaRollbackState {
                schema_version: 1,
                last_tx: Some(tx),
                suppressed_versions: Vec::new(),
            },
        )
        .unwrap();

        // Dead active_boot_pid advances boot_attempts when split OTA is enabled (no-op in community build)
        assert_eq!(run_stage0_ota_boot_gate(&data_dir), Stage0BootAction::Continue);
        let st_after = load_state_unlocked(&root);
        let tx_after = st_after.last_tx.unwrap();
        if crate::ota_updater::split_ota_enabled() {
            assert_eq!(tx_after.boot_attempts, 2);
            assert_eq!(tx_after.active_boot_pid, Some(std::process::id()));

            #[cfg(unix)]
            {
                if let Ok(mut child) = std::process::Command::new("/bin/sleep").arg("2").spawn() {
                    let mut st = load_state_unlocked(&root);
                    st.last_tx.as_mut().unwrap().active_boot_pid = Some(child.id());
                    save_state_unlocked(&root, &st).unwrap();

                    assert_eq!(run_stage0_ota_boot_gate(&data_dir), Stage0BootAction::Continue);
                    let st_live = load_state_unlocked(&root);
                    assert_eq!(st_live.last_tx.unwrap().boot_attempts, 2);

                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
        } else {
            assert_eq!(tx_after.boot_attempts, 1);
        }

        let _ = fs::remove_dir_all(&dir);
    }

    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    #[test]
    fn read_recent_diag_tail_reads_diagnostics_kuku_diag_log() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-diag-{}", uuid::Uuid::new_v4()));
        let diag_dir = dir.join("diagnostics");
        fs::create_dir_all(&diag_dir).unwrap();
        fs::write(
            diag_dir.join("kuku-diag.log"),
            "line1 boot\nline2 error something broke\n",
        )
        .unwrap();

        let tail = read_recent_diag_tail(&dir, 10).expect("must read diagnostics/kuku-diag.log");
        assert!(tail.contains("error something broke"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ui_hot_tx_lifecycle_confirm_and_consume_suppresses_version() {
        let dir = std::env::temp_dir().join(format!("kuku-rb-ui-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let disp_ver = clean_ver(&kuku_proto::app_display_version());

        record_ui_hot_update_tx(&dir, "0.0.1.000", "hot_ui", &disp_ver, true).unwrap();
        let status = get_ota_rollback_status(&dir);
        if !crate::ota_updater::split_ota_enabled() {
            assert!(!status.can_rollback);
            let _ = fs::remove_dir_all(&dir);
            return;
        }
        assert!(status.can_rollback);
        assert_eq!(status.track.as_deref(), Some("ui_hot"));
        assert_eq!(status.from_version.as_deref(), Some("0.0.1.000"));
        assert_eq!(status.to_version.as_deref(), Some(disp_ver.as_str()));

        confirm_app_boot_healthy(&dir);
        let root = rollback_root_dir(&dir);
        let st = load_state_unlocked(&root);
        assert!(st.last_tx.as_ref().unwrap().healthy_confirmed);

        let consumed = consume_ui_rollback_tx(&dir, "manual_rollback").expect("tx must be consumed");
        assert_eq!(consumed.to_version, disp_ver);
        assert!(is_version_suppressed(&dir, &disp_ver));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_rollback_elevated_helper_prefers_installed_exe_over_appdata_backup() {
        let base = std::env::temp_dir().join(format!("kuku-rb-helper-{}", uuid::Uuid::new_v4()));
        let installed_dir = base.join("program_files");
        let rb_dir = base.join("ota_rollback").join("core").join("v0.1.9.031");
        fs::create_dir_all(&installed_dir).unwrap();
        fs::create_dir_all(&rb_dir).unwrap();

        let installed_exe = installed_dir.join("kuku-remote-app.exe");
        let backup_exe = rb_dir.join("kuku-remote-app.exe");
        fs::write(&installed_exe, b"MZ-installed").unwrap();
        fs::write(&backup_exe, b"MZ-backup").unwrap();

        assert_eq!(
            select_windows_rollback_elevated_helper_exe(Some(&installed_exe), &backup_exe),
            installed_exe
        );
        assert_eq!(
            select_windows_rollback_elevated_helper_exe(Some(&backup_exe), &backup_exe),
            backup_exe
        );
        assert_eq!(
            select_windows_rollback_elevated_helper_exe(None, &backup_exe),
            backup_exe
        );

        let _ = fs::remove_dir_all(&base);
    }
}
