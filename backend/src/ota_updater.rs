//! Split Hot-Update Engine (`UI OTA` + Desktop `Core Silent OTA`, Phase 2 & Phase 3).
//!
//! Architecture & Safety Guarantees:
//! 1. **Store & iOS Isolation**:
//!    - Store Android (`flavor-controller`, i.e. `target_os = "android"` without `feature = "role-agent"`)
//!      and `iOS` (`target_os = "ios"`) compile with [`is_split_ota_allowed`] == `false`: zero custom
//!      protocol registration, zero hot-UI disk reads, and zero dynamic bundle downloads.
//! 2. **Zero-Origin-Drift `UI OTA`**:
//!    - Windows, macOS, Linux, and Website Android (`full` / `agent`) keep `tauri://localhost`
//!      (`http://tauri.localhost`) as the primary window origin (preserving `localStorage` and Tauri
//!      IPC capabilities) while serving verified hot UI ES modules and stylesheets from the local
//!      `kukuota` URI scheme (`<data_dir>/hot_ui/v<ver>/`).
//! 3. **Ed25519 + SHA-256 + `KUKU_REMOTE_IPC_ABI` + 3rd-Segment Baseline Gate + 8s Anti-Brick Watchdog**:
//!    - Every OTA artifact is verified against the Cloud Ed25519 authority public key and SHA-256
//!      digest before extraction.
//!    - Minor 4th-segment updates (`0.1.8.00xx`) with matching `KUKU_REMOTE_IPC_ABI` hot-mount in `<1s`.
//!    - If a hot UI fails to confirm health within 8 seconds (or fails twice consecutively), it is
//!      automatically blacklisted and rolled back to the previous healthy version or factory bundle.
//! 4. **Desktop `Core Silent OTA` (Zero Installer Wizard)**:
//!    - Windows atomically swaps `kuku-remote-app.exe` in-place (renaming running `.exe` to `.old.exe`)
//!      and refreshes `KuKuRemoteService` with zero extra UAC prompts.
//!    - macOS verifies fixed code signature (`Identifier=com.kukuvm.remote`, bound `Info.plist`) and
//!      atomically swaps `/Applications/KuKu Remote.app` without mounting `.dmg` images, preserving
//!      Screen Recording and Accessibility TCC permissions.
//!    - Linux atomically replaces writable `APPIMAGE` / ELF binaries in-place.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
use std::fs;
#[cfg(any(target_os = "windows", target_os = "linux"))]
use std::path::PathBuf;
#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
use std::sync::Mutex;

/// Returns `true` when compiled as an unsigned/third-party community build (`community-build`
/// Cargo feature, `KUKU_COMMUNITY_BUILD=1`, or standalone open-source checkout without
/// `KUKU_OFFICIAL_RELEASE=1`), preventing official Split OTA bundles from overwriting custom code.
pub const fn is_community_build() -> bool {
    if cfg!(feature = "community-build") {
        return true;
    }
    match option_env!("KUKU_IS_COMMUNITY_BUILD") {
        Some(raw) => {
            let b = raw.as_bytes();
            b.len() == 1 && b[0] == b'1'
        }
        None => false,
    }
}

/// Compile-time & runtime gate enforcing User Rule #1 (Store `controller` APK disables hot-update),
/// iOS merged `.ipa` packaging, open-source `community-build`, and no-`cloud` Split OTA isolation.
pub const fn is_split_ota_allowed() -> bool {
    #[cfg(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent")),
        not(feature = "cloud")
    ))]
    {
        false
    }
    #[cfg(not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent")),
        not(feature = "cloud")
    )))]
    {
        !is_community_build()
    }
}

/// Pure helper combining compile-time split-OTA eligibility with the runtime Lite edition flag.
pub const fn split_ota_enabled_for(allowed_by_build: bool, is_lite: bool) -> bool {
    allowed_by_build && !is_lite
}

/// Runtime split-OTA gate combining [`is_split_ota_allowed`] with `!crate::ops::is_lite_edition()`.
pub fn split_ota_enabled() -> bool {
    split_ota_enabled_for(is_split_ota_allowed(), crate::ops::is_lite_edition())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HotUiBootDescriptor {
    pub active: bool,
    pub version: String,
    pub native_version: String,
    pub base_url: String,
    pub entry_js: String,
    pub css_files: Vec<String>,
}

impl HotUiBootDescriptor {
    pub fn inactive() -> Self {
        Self {
            active: false,
            version: kuku_proto::native_build_version(),
            native_version: kuku_proto::native_build_version(),
            base_url: String::new(),
            entry_js: String::new(),
            css_files: Vec::new(),
        }
    }
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HotUiPersistedState {
    #[serde(default)]
    active_version: Option<String>,
    #[serde(default)]
    previous_good_version: Option<String>,
    #[serde(default)]
    pending_boot_attempts: u32,
    #[serde(default)]
    healthy_confirmed: bool,
    #[serde(default)]
    blacklisted_versions: Vec<String>,
}

#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct UiEntryManifestFile {
    entry_js: String,
    #[serde(default)]
    css_files: Vec<String>,
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
#[derive(Debug, Clone, Serialize, Deserialize)]
struct InstalledUiMetaFile {
    version: String,
    baseline_semver: String,
    required_ipc_abi: u32,
    #[serde(default)]
    min_native_version: String,
    installed_at_ms: u64,
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
static HOT_UI_LOCK: Mutex<()> = Mutex::new(());

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// RAII guard for temporary staging / `.part.<uuid>` files. Removes the temporary file on drop
/// unless explicitly disarmed after an atomic commit.
pub(crate) struct TempFileGuard {
    path: Option<std::path::PathBuf>,
}

impl TempFileGuard {
    pub(crate) fn new(path: std::path::PathBuf) -> Self {
        Self { path: Some(path) }
    }

    pub(crate) fn path(&self) -> &Path {
        self.path.as_deref().unwrap_or_else(|| Path::new(""))
    }

    pub(crate) fn disarm(&mut self) -> Option<std::path::PathBuf> {
        self.path.take()
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(p) = self.path.take() {
            let _ = std::fs::remove_file(&p);
        }
    }
}

/// Atomically replaces `dst` with `src` on the same filesystem. On Unix, POSIX `rename(2)`
/// replaces an existing destination without an intermediate unlink gap.
pub(crate) fn atomic_replace_file(src: &Path, dst: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        std::fs::rename(src, dst).map_err(|e| format!("保存更新包失败: {e}"))
    }
    #[cfg(not(unix))]
    {
        if dst.exists() {
            let _ = std::fs::remove_file(dst);
        }
        std::fs::rename(src, dst).map_err(|e| format!("保存更新包失败: {e}"))
    }
}

/// Sweeps leftover `.old.exe`, `.staging`, and `.part.*` files/directories in `exe_dir` and
/// `data_dir` from prior `Core Silent OTA` or interrupted `UI OTA` operations, ignoring errors if
/// an exiting parent process still holds a file lock or the installation directory is read-only.
pub fn sweep_stale_ota_artifacts_in_dirs(exe_dir: Option<&Path>, data_dir: Option<&Path>) {
    if let Some(parent) = exe_dir {
        for exact in [
            "kuku-remote-app.old.exe",
            "kuku-remote-app.staging.exe",
            "kuku-remote-app.staging.tmp",
            "kuku-remote.old.exe",
            "kuku-remote.staging.exe",
            "kuku-remote.staging.tmp",
        ] {
            let p = parent.join(exact);
            if p.is_file() {
                let _ = std::fs::remove_file(&p);
            }
        }
        if let Ok(entries) = std::fs::read_dir(parent) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                let is_stale_exe_or_stage = ((lower.starts_with("kuku-remote")
                    && (lower.ends_with(".old.exe")
                        || lower.ends_with(".staging.exe")
                        || lower.ends_with(".staging.tmp")
                        || lower.ends_with(".staging.bin")
                        || lower.ends_with(".staging")))
                    || name.starts_with(".kuku-remote-stage-"))
                    && path.is_file();
                if is_stale_exe_or_stage {
                    let _ = std::fs::remove_file(&path);
                } else if (name.starts_with(".kuku-remote-ota-stage-")
                    || name == ".KuKu-Remote-backup.app")
                    && path.is_dir()
                {
                    let _ = std::fs::remove_dir_all(&path);
                }
            }
        }
    }

    if let Some(dd) = data_dir {
        let hot_ui = dd.join("hot_ui");
        if let Ok(entries) = std::fs::read_dir(&hot_ui) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if name.starts_with(".staging-") && path.is_dir() {
                    let _ = std::fs::remove_dir_all(&path);
                } else if name == "state.json.tmp" && path.is_file() {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        if let Ok(entries) = std::fs::read_dir(dd) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Some(name) = path.file_name().and_then(|n| n.to_str())
                    && name.starts_with("last_ota_failure.json.tmp.")
                    && path.is_file()
                {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
        let updates = dd.join("updates");
        if let Ok(entries) = std::fs::read_dir(&updates) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let lower = name.to_ascii_lowercase();
                if (lower.contains(".part.")
                    || lower.ends_with(".staging")
                    || lower.ends_with(".staging.exe")
                    || lower.ends_with(".staging.bin")
                    || lower.ends_with(".staging.tmp")
                    || (cfg!(target_os = "android") && lower.ends_with(".apk"))
                    || (lower.starts_with("core-patch-") && lower.ends_with(".pkg"))
                    || (lower.starts_with("ui-bundle-") && lower.ends_with(".tar.gz")))
                    && path.is_file()
                {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// Cleans up stale `.old.exe` / `.staging` files left behind by a previous Windows/Desktop in-place Core OTA swap.
pub fn cleanup_stale_old_executables() {
    if let Ok(cur) = std::env::current_exe()
        && let Some(parent) = cur.parent()
    {
        let parent_buf = parent.to_path_buf();
        sweep_stale_ota_artifacts_in_dirs(Some(&parent_buf), None);
        #[cfg(target_os = "windows")]
        {
            // On Windows, `apply_windows_core_patch_in_place` spawns the new `.exe` right before
            // `app.exit(0)`; retry once after 1.5s once the old process releases its image lock.
            let _ = crate::thread_guard::spawn_guarded_once("kuku-ota-old-sweep", move || {
                std::thread::sleep(std::time::Duration::from_millis(1500));
                sweep_stale_ota_artifacts_in_dirs(Some(&parent_buf), None);
            });
        }
    }
}

/// Initializes local `hot_ui` state on process startup, pruning any superseded hot UI bundles if
/// the native binary itself was upgraded to an equal/newer version or a new `X.Y.Z` baseline.
pub fn init_hot_ui_on_startup(data_dir: &Path) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
        kuku_proto::set_active_ota_ui_version(None);
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !split_ota_enabled() {
            kuku_proto::set_active_ota_ui_version(None);
            return;
        }
        let _guard = HOT_UI_LOCK.lock().ok();
        sweep_stale_ota_artifacts_in_dirs(None, Some(data_dir));
        let root = data_dir.join("hot_ui");
        let state_path = root.join("state.json");
        let Ok(raw) = fs::read_to_string(&state_path) else {
            kuku_proto::set_active_ota_ui_version(None);
            return;
        };
        let Ok(mut st) = serde_json::from_str::<HotUiPersistedState>(&raw) else {
            kuku_proto::set_active_ota_ui_version(None);
            return;
        };
        let native_ver = kuku_proto::native_build_version();
        if let Some(ref act) = st.active_version.clone() {
            let valid = is_installed_ui_dir_compatible(&root, act, &native_ver);
            if !valid {
                st.active_version = None;
                st.previous_good_version = None;
                st.pending_boot_attempts = 0;
                st.healthy_confirmed = false;
                let _ = save_hot_ui_state(&root, &st);
                prune_unused_hot_ui_dirs(&root, None, None);
                kuku_proto::set_active_ota_ui_version(None);
                return;
            }
            kuku_proto::set_active_ota_ui_version(Some(act.clone()));
        } else {
            kuku_proto::set_active_ota_ui_version(None);
        }
    }
}

/// Returns the active `hot_ui` entry descriptor for `boot.ts` (and increments unconfirmed boot
/// attempt counter so two consecutive crashes automatically roll back to factory UI).
pub fn get_hot_ui_boot_descriptor_inner(data_dir: &Path) -> HotUiBootDescriptor {
    #[cfg(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))]
    {
        let _ = data_dir;
        HotUiBootDescriptor::inactive()
    }

    #[cfg(not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    {
        if !split_ota_enabled() {
            return HotUiBootDescriptor::inactive();
        }
        let _guard = HOT_UI_LOCK.lock().ok();
        let root = data_dir.join("hot_ui");
        let state_path = root.join("state.json");
        let Ok(raw) = fs::read_to_string(&state_path) else {
            return HotUiBootDescriptor::inactive();
        };
        let Ok(mut st) = serde_json::from_str::<HotUiPersistedState>(&raw) else {
            return HotUiBootDescriptor::inactive();
        };
        let native_ver = kuku_proto::native_build_version();

        while let Some(act) = st.active_version.clone() {
            if st.blacklisted_versions.iter().any(|b| b == &act)
                || !is_installed_ui_dir_compatible(&root, &act, &native_ver)
            {
                rollback_state_locked(&mut st);
                let _ = save_hot_ui_state(&root, &st);
                continue;
            }
            if !st.healthy_confirmed {
                if st.pending_boot_attempts >= 2 {
                    if !st.blacklisted_versions.iter().any(|b| b == &act) {
                        st.blacklisted_versions.push(act.clone());
                    }
                    rollback_state_locked(&mut st);
                    let _ = save_hot_ui_state(&root, &st);
                    continue;
                }
                st.pending_boot_attempts = st.pending_boot_attempts.saturating_add(1);
                let _ = save_hot_ui_state(&root, &st);
            }
            let ver_dir = root.join(format!("v{act}"));
            let entry_path = ver_dir.join("kuku-ui-entry.json");
            let Ok(entry_raw) = fs::read_to_string(&entry_path) else {
                rollback_state_locked(&mut st);
                let _ = save_hot_ui_state(&root, &st);
                continue;
            };
            let Ok(entry) = serde_json::from_str::<UiEntryManifestFile>(&entry_raw) else {
                rollback_state_locked(&mut st);
                let _ = save_hot_ui_state(&root, &st);
                continue;
            };
            let clean_entry = entry.entry_js.trim().trim_start_matches('/').to_owned();
            if clean_entry.is_empty() || !is_safe_rel_path(&clean_entry) || !ver_dir.join(&clean_entry).is_file() {
                rollback_state_locked(&mut st);
                let _ = save_hot_ui_state(&root, &st);
                continue;
            }
            let css_files: Vec<String> = entry
                .css_files
                .into_iter()
                .map(|c| c.trim().trim_start_matches('/').to_owned())
                .filter(|c| !c.is_empty() && is_safe_rel_path(c) && ver_dir.join(c).is_file())
                .collect();

            kuku_proto::set_active_ota_ui_version(Some(act.clone()));
            let base_url = kukuota_base_url_for_version(&act);
            return HotUiBootDescriptor {
                active: true,
                version: act,
                native_version: native_ver,
                base_url,
                entry_js: clean_entry,
                css_files,
            };
        }

        kuku_proto::set_active_ota_ui_version(None);
        HotUiBootDescriptor::inactive()
    }
}

/// Called by React `<App />` once the hot UI bundle renders cleanly, disarming the anti-brick counter.
pub fn confirm_hot_ui_healthy_inner(data_dir: &Path, version: &str) {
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
        if !split_ota_enabled() {
            return;
        }
        let _guard = HOT_UI_LOCK.lock().ok();
        let root = data_dir.join("hot_ui");
        let state_path = root.join("state.json");
        let Ok(raw) = fs::read_to_string(&state_path) else {
            return;
        };
        let Ok(mut st) = serde_json::from_str::<HotUiPersistedState>(&raw) else {
            return;
        };
        let clean_v = version.trim().trim_start_matches(['v', 'V']);
        if st.active_version.as_deref() == Some(clean_v) {
            st.healthy_confirmed = true;
            st.pending_boot_attempts = 0;
            let _ = save_hot_ui_state(&root, &st);
            prune_unused_hot_ui_dirs(
                &root,
                st.active_version.as_deref(),
                st.previous_good_version.as_deref(),
            );
        }
    }
}

/// Immediately blacklists a broken `hot_ui` version and rolls back to the previous working UI or factory bundle.
pub fn report_hot_ui_boot_failure_inner(data_dir: &Path, version: &str, reason: &str) {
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
        if !split_ota_enabled() {
            return;
        }
        let _guard = HOT_UI_LOCK.lock().ok();
        let root = data_dir.join("hot_ui");
        let state_path = root.join("state.json");
        let mut st = fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str::<HotUiPersistedState>(&s).ok())
            .unwrap_or_default();
        let prev_active_for_notice = st.active_version.clone();
        let clean_v = version.trim().trim_start_matches(['v', 'V']).to_owned();
        let mut rolled_back_to: Option<String> = None;
        if !clean_v.is_empty() && !st.blacklisted_versions.iter().any(|b| b == &clean_v) {
            st.blacklisted_versions.push(clean_v.clone());
        }
        if st.active_version.as_deref() == Some(clean_v.as_str()) {
            rollback_state_locked(&mut st);
            rolled_back_to = Some(
                st.active_version
                    .clone()
                    .unwrap_or_else(kuku_proto::native_build_version),
            );
        }
        let _ = save_hot_ui_state(&root, &st);
        kuku_proto::set_active_ota_ui_version(st.active_version.clone());
        drop(_guard);
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "ota.ui_rollback",
            &format!("rolled back broken hot_ui v{clean_v}: {reason}"),
        );
        if let Some(restored_v) = rolled_back_to
            && prev_active_for_notice.as_deref() == Some(clean_v.as_str())
        {
            crate::ota_rollback::record_auto_ui_rollback_notice(
                data_dir,
                &restored_v,
                &clean_v,
                reason,
            );
        }
    }
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
pub(crate) fn rollback_hot_ui_to_previous_or_factory(
    data_dir: &Path,
    expected_broken_ver: &str,
) -> Result<String, String> {
    let _guard = HOT_UI_LOCK.lock().ok();
    let root = data_dir.join("hot_ui");
    let state_path = root.join("state.json");
    let mut st = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str::<HotUiPersistedState>(&s).ok())
        .unwrap_or_default();
    let clean_broken = expected_broken_ver.trim().trim_start_matches(['v', 'V']).to_owned();
    if !clean_broken.is_empty() && !st.blacklisted_versions.iter().any(|b| b == &clean_broken) {
        st.blacklisted_versions.push(clean_broken.clone());
    }
    if st.active_version.as_deref() == Some(clean_broken.as_str()) {
        rollback_state_locked(&mut st);
    }
    save_hot_ui_state(&root, &st)?;
    let restored = st
        .active_version
        .clone()
        .unwrap_or_else(kuku_proto::native_build_version);
    kuku_proto::set_active_ota_ui_version(st.active_version.clone());
    prune_unused_hot_ui_dirs(
        &root,
        st.active_version.as_deref(),
        st.previous_good_version.as_deref(),
    );
    Ok(restored)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn prune_hot_ui_newer_than(data_dir: &Path, max_ver: &str) {
    let _guard = HOT_UI_LOCK.lock().ok();
    let root = data_dir.join("hot_ui");
    let state_path = root.join("state.json");
    let mut st = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str::<HotUiPersistedState>(&s).ok())
        .unwrap_or_default();
    let mut changed = false;
    if let Some(ref act) = st.active_version
        && kuku_proto::is_newer_semver(act, max_ver)
    {
        st.active_version = None;
        st.healthy_confirmed = false;
        st.pending_boot_attempts = 0;
        changed = true;
    }
    if let Some(ref prev) = st.previous_good_version
        && kuku_proto::is_newer_semver(prev, max_ver)
    {
        st.previous_good_version = None;
        changed = true;
    }
    if changed {
        let _ = save_hot_ui_state(&root, &st);
    }
    if let Ok(entries) = fs::read_dir(&root) {
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_dir() {
                continue;
            }
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(ver) = name.strip_prefix('v')
                && kuku_proto::is_newer_semver(ver, max_ver)
            {
                let _ = fs::remove_dir_all(&p);
            }
        }
    }
    kuku_proto::set_active_ota_ui_version(st.active_version);
}

#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn kukuota_base_url_for_version(ver: &str) -> String {
    #[cfg(any(target_os = "windows", target_os = "android"))]
    {
        format!("http://kukuota.localhost/v{ver}")
    }
    #[cfg(not(any(target_os = "windows", target_os = "android")))]
    {
        format!("kukuota://localhost/v{ver}")
    }
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn rollback_state_locked(st: &mut HotUiPersistedState) {
    let prev = st.previous_good_version.take();
    if let Some(p) = prev
        && !st.blacklisted_versions.iter().any(|b| b == &p)
    {
        st.active_version = Some(p);
        st.healthy_confirmed = true;
        st.pending_boot_attempts = 0;
    } else {
        st.active_version = None;
        st.healthy_confirmed = false;
        st.pending_boot_attempts = 0;
    }
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn save_hot_ui_state(root: &Path, st: &HotUiPersistedState) -> Result<(), String> {
    use std::io::Write as _;

    fs::create_dir_all(root).map_err(|e| format!("failed creating hot_ui dir: {e}"))?;
    let json = serde_json::to_vec_pretty(st).map_err(|e| e.to_string())?;
    let tmp = root.join("state.json.tmp");
    let mut f = fs::File::create(&tmp).map_err(|e| format!("failed writing hot_ui state: {e}"))?;
    f.write_all(&json)
        .and_then(|()| f.flush())
        .and_then(|()| f.sync_data())
        .map_err(|e| format!("failed syncing hot_ui state: {e}"))?;
    drop(f);
    atomic_replace_file(&tmp, &root.join("state.json"))
        .map_err(|e| format!("failed committing hot_ui state: {e}"))
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn is_installed_ui_dir_compatible(root: &Path, ver: &str, native_ver: &str) -> bool {
    if !kuku_proto::is_newer_semver(ver, native_ver) {
        return false;
    }
    if !kuku_proto::is_same_major_minor_patch(ver, native_ver) {
        return false;
    }
    let ver_dir = root.join(format!("v{ver}"));
    let meta_path = ver_dir.join("ota-meta.json");
    let Ok(raw) = fs::read_to_string(&meta_path) else {
        return false;
    };
    let Ok(meta) = serde_json::from_str::<InstalledUiMetaFile>(&raw) else {
        return false;
    };
    meta.required_ipc_abi == kuku_proto::KUKU_REMOTE_IPC_ABI
        && (meta.min_native_version.is_empty()
            || !kuku_proto::is_newer_semver(&meta.min_native_version, native_ver))
        && ver_dir.join("kuku-ui-entry.json").is_file()
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn prune_unused_hot_ui_dirs(root: &Path, keep_a: Option<&str>, keep_b: Option<&str>) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let ka = keep_a.map(|v| format!("v{v}"));
    let kb = keep_b.map(|v| format!("v{v}"));
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_dir() {
            continue;
        }
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with('v') {
            continue;
        }
        if ka.as_deref() == Some(name) || kb.as_deref() == Some(name) {
            continue;
        }
        let _ = fs::remove_dir_all(&p);
    }
}

#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn is_safe_rel_path(rel: &str) -> bool {
    if rel.is_empty() || rel.contains('\\') || rel.contains(':') || rel.contains('\0') {
        return false;
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
    }
    true
}

/// Serves static files from `<data_dir>/hot_ui/v<ver>/<path>` for the `kukuota` URI scheme.
#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
pub fn resolve_kukuota_asset(
    data_dir: &Path,
    method: &str,
    raw_path: &str,
) -> (u16, &'static str, Vec<u8>) {
    if method == "OPTIONS" {
        return (204, "text/plain; charset=utf-8", Vec::new());
    }

    let raw_path = raw_path.trim_start_matches('/');
    let mut parts = raw_path.splitn(2, '/');
    let ver_seg = parts.next().unwrap_or("");
    let file_rel = parts.next().unwrap_or("");
    if !ver_seg.starts_with('v')
        || ver_seg.len() < 4
        || ver_seg.contains("..")
        || !is_safe_rel_path(file_rel)
    {
        return (403, "text/plain; charset=utf-8", b"forbidden path".to_vec());
    }

    let full_path = data_dir.join("hot_ui").join(ver_seg).join(file_rel);
    let Ok(bytes) = fs::read(&full_path) else {
        return (404, "text/plain; charset=utf-8", b"not found".to_vec());
    };

    (200, guess_mime_type(file_rel), bytes)
}

#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
fn guess_mime_type(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".js") || lower.ends_with(".mjs") {
        "text/javascript; charset=utf-8"
    } else if lower.ends_with(".css") {
        "text/css; charset=utf-8"
    } else if lower.ends_with(".json") {
        "application/json; charset=utf-8"
    } else if lower.ends_with(".svg") {
        "image/svg+xml"
    } else if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".woff2") {
        "font/woff2"
    } else if lower.ends_with(".wasm") {
        "application/wasm"
    } else if lower.ends_with(".html") {
        "text/html; charset=utf-8"
    } else {
        "application/octet-stream"
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateProgressEvent {
    pub stage: String,
    pub version: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: u8,
    pub speed_bps: u64,
    pub detail: String,
    #[serde(default)]
    pub run_id: u64,
    #[serde(default)]
    pub seq: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PersistedOtaFailure {
    pub version: String,
    pub stage: String,
    pub error: String,
    pub mirror_errors: Vec<String>,
    pub platform_slot: String,
    pub timestamp_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AppUpdateStateView {
    pub in_flight: bool,
    pub run_id: u64,
    pub latest_progress: Option<AppUpdateProgressEvent>,
    pub last_failure: Option<PersistedOtaFailure>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OtaAcquireResult {
    Acquired { run_id: u64 },
    Active(Box<AppUpdateStateView>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OtaProgressUpdate<'a> {
    pub stage: &'a str,
    pub version: &'a str,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub speed_bps: u64,
    pub detail: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtaDownloadError {
    pub message: String,
    pub mirror_errors: Vec<String>,
}

impl std::fmt::Display for OtaDownloadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for OtaDownloadError {}

impl From<OtaDownloadError> for String {
    fn from(value: OtaDownloadError) -> Self {
        value.message
    }
}

#[derive(Debug, Default)]
struct MonotonicProgressState {
    run_id: u64,
    seq: u64,
    high_water_bytes: u64,
    high_water_total_bytes: u64,
    high_water_percent: u8,
    latest: Option<AppUpdateProgressEvent>,
}

impl MonotonicProgressState {
    fn reset_for_run(&mut self, run_id: u64) {
        self.run_id = run_id;
        self.seq = 0;
        self.high_water_bytes = 0;
        self.high_water_total_bytes = 0;
        self.high_water_percent = 0;
        self.latest = None;
    }

    fn record(
        &mut self,
        stage: &str,
        version: &str,
        downloaded_bytes: u64,
        total_bytes: u64,
        speed_bps: u64,
        detail: &str,
    ) -> AppUpdateProgressEvent {
        self.seq = self.seq.saturating_add(1);
        let is_error = matches!(stage, "error" | "failed");
        let is_terminal_ok = matches!(
            stage,
            "verifying" | "staging" | "applying" | "done" | "applied" | "handoff_ready"
        );

        let (dl, tot, percent) = if is_error {
            (downloaded_bytes, total_bytes, 0u8)
        } else if is_terminal_ok {
            let dl = downloaded_bytes.max(self.high_water_bytes);
            let tot = total_bytes.max(self.high_water_total_bytes).max(dl);
            self.high_water_bytes = dl;
            self.high_water_total_bytes = tot;
            self.high_water_percent = 100;
            (dl, tot, 100u8)
        } else {
            let dl = downloaded_bytes.max(self.high_water_bytes);
            let mut tot = total_bytes.max(self.high_water_total_bytes);
            if tot > 0 && dl > tot {
                tot = dl;
            }
            let raw_pct = (dl.saturating_mul(100))
                .checked_div(tot)
                .map(|p| p.min(100) as u8)
                .unwrap_or(0);
            let pct = raw_pct.max(self.high_water_percent);
            self.high_water_bytes = dl;
            self.high_water_total_bytes = tot;
            self.high_water_percent = pct;
            (dl, tot, pct)
        };

        let ev = AppUpdateProgressEvent {
            stage: stage.to_owned(),
            version: version.to_owned(),
            downloaded_bytes: dl,
            total_bytes: tot,
            percent,
            speed_bps,
            detail: detail.to_owned(),
            run_id: self.run_id,
            seq: self.seq,
        };
        self.latest = Some(ev.clone());
        ev
    }
}

/// Thread-safe monotonic progress tracker for a single OTA run (`(run_id, seq)` + high-water
/// byte/percentage clamping across parallel workers and mirror failovers).
pub struct MonotonicProgressTracker {
    state: std::sync::Mutex<MonotonicProgressState>,
}

impl MonotonicProgressTracker {
    pub fn new(run_id: u64) -> Self {
        Self {
            state: std::sync::Mutex::new(MonotonicProgressState {
                run_id,
                ..MonotonicProgressState::default()
            }),
        }
    }

    pub fn run_id(&self) -> u64 {
        self.state.lock().map(|g| g.run_id).unwrap_or(0)
    }

    pub fn record(
        &self,
        stage: &str,
        version: &str,
        downloaded_bytes: u64,
        total_bytes: u64,
        speed_bps: u64,
        detail: &str,
    ) -> AppUpdateProgressEvent {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.record(stage, version, downloaded_bytes, total_bytes, speed_bps, detail)
    }

    pub fn latest(&self) -> Option<AppUpdateProgressEvent> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .latest
            .clone()
    }
}

#[derive(Debug, Default)]
struct OtaCoordinatorInner {
    in_flight: bool,
    current_run_id: u64,
    tracker: MonotonicProgressState,
    fallback_seq: u64,
    last_mirror_errors: Vec<String>,
}

/// Process-wide single-flight coordinator for self-update runs, monotonic progress emission, and
/// shared status inspection (`get_app_update_state`).
pub struct OtaUpdateCoordinator {
    state: std::sync::Mutex<OtaCoordinatorInner>,
    emit_lock: std::sync::Mutex<()>,
}

static GLOBAL_OTA_COORDINATOR: std::sync::OnceLock<OtaUpdateCoordinator> =
    std::sync::OnceLock::new();
static LAST_OTA_FAILURE_FILE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

impl Default for OtaUpdateCoordinator {
    fn default() -> Self {
        Self::new()
    }
}

impl OtaUpdateCoordinator {
    pub fn new() -> Self {
        Self {
            state: std::sync::Mutex::new(OtaCoordinatorInner::default()),
            emit_lock: std::sync::Mutex::new(()),
        }
    }

    pub fn global() -> &'static Self {
        GLOBAL_OTA_COORDINATOR.get_or_init(Self::new)
    }

    pub fn acquire_or_active(&self, app_data_dir: Option<&Path>) -> OtaAcquireResult {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.in_flight {
            let view = AppUpdateStateView {
                in_flight: true,
                run_id: guard.current_run_id,
                latest_progress: guard.tracker.latest.clone(),
                last_failure: app_data_dir.and_then(load_last_ota_failure),
            };
            return OtaAcquireResult::Active(Box::new(view));
        }
        guard.in_flight = true;
        guard.current_run_id = guard.current_run_id.saturating_add(1).max(1);
        let run_id = guard.current_run_id;
        guard.tracker.reset_for_run(run_id);
        guard.last_mirror_errors.clear();
        OtaAcquireResult::Acquired { run_id }
    }

    pub fn is_in_flight(&self) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .in_flight
    }

    pub fn active_run_id(&self) -> Option<u64> {
        let guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.in_flight {
            Some(guard.current_run_id)
        } else {
            None
        }
    }

    pub fn record_mirror_errors(&self, expected_run_id: Option<u64>, errors: Vec<String>) {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(req_id) = expected_run_id
            && guard.current_run_id != req_id
        {
            return;
        }
        guard.last_mirror_errors = errors;
    }

    pub fn last_mirror_errors(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .last_mirror_errors
            .clone()
    }

    pub fn emit_progress(
        &self,
        ui: Option<&dyn crate::ui_port::UiPort>,
        expected_run_id: Option<u64>,
        update: OtaProgressUpdate<'_>,
    ) -> Option<AppUpdateProgressEvent> {
        let _emit_guard = self
            .emit_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let payload = {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(req_id) = expected_run_id {
                if !guard.in_flight || guard.current_run_id != req_id {
                    return None;
                }
                guard.tracker.record(
                    update.stage,
                    update.version,
                    update.downloaded_bytes,
                    update.total_bytes,
                    update.speed_bps,
                    update.detail,
                )
            } else if guard.in_flight {
                guard.tracker.record(
                    update.stage,
                    update.version,
                    update.downloaded_bytes,
                    update.total_bytes,
                    update.speed_bps,
                    update.detail,
                )
            } else {
                guard.fallback_seq = guard.fallback_seq.saturating_add(1);
                let percent = if matches!(
                    update.stage,
                    "verifying" | "staging" | "applying" | "done" | "applied" | "handoff_ready"
                ) {
                    100u8
                } else if matches!(update.stage, "error" | "failed") {
                    0u8
                } else {
                    (update.downloaded_bytes.saturating_mul(100))
                        .checked_div(update.total_bytes)
                        .map(|p| p.min(100) as u8)
                        .unwrap_or(0)
                };
                let ev = AppUpdateProgressEvent {
                    stage: update.stage.to_owned(),
                    version: update.version.to_owned(),
                    downloaded_bytes: update.downloaded_bytes,
                    total_bytes: update.total_bytes,
                    percent,
                    speed_bps: update.speed_bps,
                    detail: update.detail.to_owned(),
                    run_id: 0,
                    seq: guard.fallback_seq,
                };
                if guard.current_run_id == 0 {
                    guard.tracker.latest = Some(ev.clone());
                }
                ev
            }
        };
        if let Some(handle) = ui {
            handle.emit_json(
                "app-update-progress",
                serde_json::to_value(&payload).unwrap_or_default(),
            );
        }
        Some(payload)
    }

    pub fn get_app_update_state(&self, app_data_dir: Option<&Path>) -> AppUpdateStateView {
        let (in_flight, run_id, latest_progress) = {
            let guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                guard.in_flight,
                guard.current_run_id,
                guard.tracker.latest.clone(),
            )
        };
        AppUpdateStateView {
            in_flight,
            run_id,
            latest_progress,
            last_failure: app_data_dir.and_then(load_last_ota_failure),
        }
    }

    pub fn finish_run(
        &self,
        run_id: u64,
        app_data_dir: Option<&Path>,
        failure: Option<&PersistedOtaFailure>,
    ) {
        {
            let mut guard = self
                .state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if !guard.in_flight || guard.current_run_id != run_id {
                return;
            }
            guard.in_flight = false;
        }
        if let Some(dir) = app_data_dir {
            if let Some(f) = failure {
                let _ = persist_last_ota_failure(dir, f);
            } else {
                let _ = clear_last_ota_failure(dir);
            }
        }
    }
}

pub fn ota_update_coordinator() -> &'static OtaUpdateCoordinator {
    OtaUpdateCoordinator::global()
}

pub fn acquire_ota_update_run(app_data_dir: Option<&Path>) -> OtaAcquireResult {
    OtaUpdateCoordinator::global().acquire_or_active(app_data_dir)
}

pub fn get_app_update_state(app_data_dir: Option<&Path>) -> AppUpdateStateView {
    OtaUpdateCoordinator::global().get_app_update_state(app_data_dir)
}

pub fn finish_ota_update_run(
    run_id: u64,
    app_data_dir: Option<&Path>,
    failure: Option<&PersistedOtaFailure>,
) {
    OtaUpdateCoordinator::global().finish_run(run_id, app_data_dir, failure);
}

pub fn last_ota_failure_path(app_data_dir: &Path) -> std::path::PathBuf {
    app_data_dir.join("last_ota_failure.json")
}

pub fn persist_last_ota_failure(
    app_data_dir: &Path,
    failure: &PersistedOtaFailure,
) -> Result<(), String> {
    use std::io::Write as _;

    let _guard = LAST_OTA_FAILURE_FILE_LOCK.lock().ok();
    std::fs::create_dir_all(app_data_dir)
        .map_err(|e| format!("failed creating OTA state directory: {e}"))?;
    let target = last_ota_failure_path(app_data_dir);
    let tmp = app_data_dir.join(format!(
        "last_ota_failure.json.tmp.{}",
        uuid::Uuid::new_v4().simple()
    ));
    let mut tmp_guard = TempFileGuard::new(tmp);
    let json = serde_json::to_vec_pretty(failure)
        .map_err(|e| format!("failed serializing OTA failure payload: {e}"))?;
    {
        let mut f = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(tmp_guard.path())
            .map_err(|e| format!("failed creating temp OTA failure file: {e}"))?;
        f.write_all(&json)
            .and_then(|()| f.flush())
            .and_then(|()| f.sync_data())
            .map_err(|e| format!("failed syncing temp OTA failure file: {e}"))?;
    }
    atomic_replace_file(tmp_guard.path(), &target)?;
    tmp_guard.disarm();
    Ok(())
}

pub fn load_last_ota_failure(app_data_dir: &Path) -> Option<PersistedOtaFailure> {
    let _guard = LAST_OTA_FAILURE_FILE_LOCK.lock().ok();
    let raw = std::fs::read_to_string(last_ota_failure_path(app_data_dir)).ok()?;
    serde_json::from_str::<PersistedOtaFailure>(&raw).ok()
}

pub fn clear_last_ota_failure(app_data_dir: &Path) -> Result<(), String> {
    let _guard = LAST_OTA_FAILURE_FILE_LOCK.lock().ok();
    match std::fs::remove_file(last_ota_failure_path(app_data_dir)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("failed clearing last OTA failure file: {e}")),
    }
}

pub fn emit_app_update_progress(
    ui: Option<&dyn crate::ui_port::UiPort>,
    stage: &str,
    version: &str,
    downloaded_bytes: u64,
    total_bytes: u64,
    speed_bps: u64,
    detail: &str,
) {
    if ui.is_none() {
        return;
    }
    let _ = OtaUpdateCoordinator::global().emit_progress(
        ui,
        None,
        OtaProgressUpdate {
            stage,
            version,
            downloaded_bytes,
            total_bytes,
            speed_bps,
            detail,
        },
    );
}

pub fn emit_app_update_progress_for_run(
    ui: Option<&dyn crate::ui_port::UiPort>,
    run_id: u64,
    update: OtaProgressUpdate<'_>,
) -> Option<AppUpdateProgressEvent> {
    OtaUpdateCoordinator::global().emit_progress(ui, Some(run_id), update)
}

#[cfg(any(
    test,
    not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn html_references_script_src(html: &str, clean_js: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0usize;
    while let Some(rel_start) = lower[search_from..].find("<script") {
        let tag_start = search_from + rel_start;
        let Some(rel_end) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + rel_end;
        let tag_orig = &html[tag_start..=tag_end];
        let tag_lower = &lower[tag_start..=tag_end];
        let mut attr_search = 0usize;
        while let Some(src_rel) = tag_lower[attr_search..].find("src") {
            let src_idx = attr_search + src_rel;
            let prev_ok =
                src_idx == 0 || tag_lower.as_bytes()[src_idx - 1].is_ascii_whitespace();
            let mut cursor = src_idx + 3;
            while cursor < tag_lower.len() && tag_lower.as_bytes()[cursor].is_ascii_whitespace() {
                cursor += 1;
            }
            if prev_ok && tag_lower.as_bytes().get(cursor) == Some(&b'=') {
                cursor += 1;
                while cursor < tag_lower.len()
                    && tag_lower.as_bytes()[cursor].is_ascii_whitespace()
                {
                    cursor += 1;
                }
                if let Some(&quote) = tag_orig.as_bytes().get(cursor)
                    && (quote == b'"' || quote == b'\'')
                {
                    let val_start = cursor + 1;
                    if let Some(val_rel_end) = tag_orig[val_start..].find(quote as char) {
                        let raw_val = &tag_orig[val_start..val_start + val_rel_end];
                        let stripped = raw_val
                            .split(['?', '#'])
                            .next()
                            .unwrap_or("")
                            .trim()
                            .trim_start_matches("./")
                            .trim_start_matches('/');
                        if stripped == clean_js {
                            return true;
                        }
                    }
                }
            }
            attr_search = src_idx + 3;
        }
        search_from = tag_end + 1;
    }
    false
}

#[cfg(any(
    test,
    not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn validate_staged_ui_entry_script(staging_dir: &Path, clean_js: &str) -> Result<(), String> {
    if clean_js.is_empty() {
        return Err("前端热更包入口脚本缺失".into());
    }
    if clean_js.starts_with('/') || clean_js.contains("..") {
        return Err("前端热更包入口脚本路径非法".into());
    }
    let script_path = staging_dir.join(clean_js);
    if !script_path.is_file() {
        return Err("前端热更包入口脚本缺失".into());
    }
    let index_html_path = staging_dir.join("index.html");
    if index_html_path.is_file()
        && let Ok(index_html) = fs::read_to_string(&index_html_path)
        && html_references_script_src(&index_html, clean_js)
    {
        return Err("前端热更包入口清单错指 index.html 引导脚本".into());
    }
    let bytes =
        fs::read(&script_path).map_err(|e| format!("读取前端热更包入口脚本失败: {e}"))?;
    let script_text = String::from_utf8_lossy(&bytes);
    if script_text.contains("get_hot_ui_boot_descriptor") {
        return Err(
            "前端热更包入口脚本包含引导死循环标记 (get_hot_ui_boot_descriptor)".into(),
        );
    }
    Ok(())
}

/// Pure-Rust safe `.tar.gz` extractor for `UI OTA` bundles (zero external `tar` dependency, strict
/// Zip-Slip / symlink / size bounds enforcement, zero whole-archive RAM buffering).
#[cfg(any(
    test,
    not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
pub fn extract_safe_ui_tar_gz(tar_gz_bytes: &[u8], dest_dir: &Path) -> Result<usize, String> {
    extract_safe_ui_tar_gz_reader(std::io::Cursor::new(tar_gz_bytes), dest_dir)
}

#[cfg(any(
    test,
    not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
pub fn extract_safe_ui_tar_gz_file(archive_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    let file = std::fs::File::open(archive_path)
        .map_err(|e| format!("读取前端热更包失败: {e}"))?;
    let buffered = std::io::BufReader::with_capacity(256 * 1024, file);
    extract_safe_ui_tar_gz_reader(buffered, dest_dir)
}

#[cfg(any(
    test,
    not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn extract_safe_ui_tar_gz_reader<R: std::io::Read>(
    reader: R,
    dest_dir: &Path,
) -> Result<usize, String> {
    use std::io::{Read as _, Write as _};

    const MAX_TOTAL_EXTRACTED_BYTES: u64 = 48 * 1024 * 1024;
    const MAX_FILES: usize = 2048;

    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("failed creating extraction dir: {e}"))?;
    let mut gz = flate2::read::GzDecoder::new(reader);

    fn read_header_or_eof<R: std::io::Read>(
        r: &mut R,
        header: &mut [u8; 512],
    ) -> Result<bool, String> {
        let mut filled = 0usize;
        while filled < 512 {
            let n = r
                .read(&mut header[filled..])
                .map_err(|e| format!("corrupt gzip/tar stream: {e}"))?;
            if n == 0 {
                if filled == 0 {
                    return Ok(false);
                }
                return Err("truncated tar header".into());
            }
            filled += n;
        }
        Ok(true)
    }

    fn skip_exact<R: std::io::Read>(r: &mut R, mut count: u64) -> Result<(), String> {
        let mut scratch = [0u8; 4096];
        while count > 0 {
            let step = (count as usize).min(scratch.len());
            let n = r
                .read(&mut scratch[..step])
                .map_err(|e| format!("corrupt tar payload: {e}"))?;
            if n == 0 {
                return Err("truncated tar entry payload".into());
            }
            count -= n as u64;
        }
        Ok(())
    }

    let mut total_extracted = 0u64;
    let mut extracted_files = 0usize;
    let mut gnu_long_name: Option<String> = None;
    let mut header = [0u8; 512];

    while read_header_or_eof(&mut gz, &mut header)? {
        if header.iter().all(|&b| b == 0) {
            break;
        }

        let size = parse_tar_octal(&header[124..136])?;
        let typeflag = header[156];
        let pad_rem = (512 - (size % 512)) % 512;

        total_extracted = total_extracted.saturating_add(size);
        if total_extracted > MAX_TOTAL_EXTRACTED_BYTES {
            return Err("extracted UI archive exceeds 48 MiB safety ceiling".into());
        }

        if typeflag == b'L' {
            if size > 4096 {
                return Err("GNU long name entry exceeds 4 KiB limit".into());
            }
            let mut long_buf = vec![0u8; size as usize];
            gz.read_exact(&mut long_buf)
                .map_err(|_| "truncated tar entry payload".to_owned())?;
            skip_exact(&mut gz, pad_rem)?;
            gnu_long_name = Some(trim_tar_field(&long_buf));
            continue;
        }
        if typeflag == b'x' || typeflag == b'g' {
            // PAX extended header — ignore metadata, next header holds actual entry
            skip_exact(&mut gz, size.saturating_add(pad_rem))?;
            continue;
        }

        let raw_name = if let Some(long) = gnu_long_name.take() {
            long
        } else {
            let name = trim_tar_field(&header[0..100]);
            let prefix = trim_tar_field(&header[345..500]);
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let rel = raw_name
            .trim()
            .trim_start_matches("./")
            .trim_start_matches('/')
            .trim_end_matches('/');
        if rel.is_empty() {
            skip_exact(&mut gz, size.saturating_add(pad_rem))?;
            continue;
        }
        for seg in rel.split('/') {
            if seg.is_empty()
                || seg == "."
                || seg == ".."
                || seg.contains('\\')
                || seg.contains(':')
            {
                return Err(format!("unsafe tar entry path rejected: '{raw_name}'"));
            }
        }

        match typeflag {
            b'5' => {
                std::fs::create_dir_all(dest_dir.join(rel))
                    .map_err(|e| format!("failed creating dir '{rel}': {e}"))?;
                skip_exact(&mut gz, size.saturating_add(pad_rem))?;
            }
            0 | b'0' => {
                extracted_files += 1;
                if extracted_files > MAX_FILES {
                    return Err("UI bundle exceeds maximum allowed file count".into());
                }
                let out_path = dest_dir.join(rel);
                if let Some(parent) = out_path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("failed creating parent for '{rel}': {e}"))?;
                }
                let out_file = std::fs::File::create(&out_path)
                    .map_err(|e| format!("failed creating '{rel}': {e}"))?;
                let mut writer = std::io::BufWriter::with_capacity(64 * 1024, out_file);
                let mut limited = (&mut gz).take(size);
                let copied = std::io::copy(&mut limited, &mut writer)
                    .map_err(|e| format!("failed streaming '{rel}': {e}"))?;
                if copied != size {
                    return Err("truncated tar entry payload".into());
                }
                writer
                    .flush()
                    .map_err(|e| format!("failed flushing '{rel}': {e}"))?;
                skip_exact(&mut gz, pad_rem)?;
            }
            b'1' | b'2' => {
                return Err(format!(
                    "symlinks/hardlinks prohibited in UI bundle: '{raw_name}'"
                ));
            }
            _ => {
                skip_exact(&mut gz, size.saturating_add(pad_rem))?;
            }
        }
    }

    if extracted_files == 0 {
        return Err("UI bundle tar archive contained zero files".into());
    }
    Ok(extracted_files)
}

#[cfg(any(
    test,
    not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn trim_tar_field(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim().to_owned()
}

#[cfg(any(
    test,
    not(any(
        feature = "store-channel",
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn parse_tar_octal(field: &[u8]) -> Result<u64, String> {
    if field.first().copied() == Some(0x80) {
        // Base-256 GNU binary size extension
        let mut val: u64 = 0;
        for &b in &field[1..] {
            val = val.checked_shl(8).ok_or("tar size overflow")? | u64::from(b);
        }
        return Ok(val);
    }
    let s = trim_tar_field(field);
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(&s, 8).map_err(|e| format!("invalid tar octal size '{s}': {e}"))
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn hex_lower_32(digest: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(digest.len() * 2);
    for &b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
pub(crate) fn compute_file_sha256_streaming(path: &Path) -> Result<(String, u64), String> {
    use sha2::{Digest, Sha256};
    use std::io::Read as _;

    let mut file =
        std::fs::File::open(path).map_err(|e| format!("读取更新包文件失败: {e}"))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 512 * 1024];
    let mut total = 0u64;
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("校验更新包读取失败: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total = total.saturating_add(n as u64);
    }
    Ok((hex_lower_32(&hasher.finalize()), total))
}

/// Parses a `Content-Range` header of the form `bytes <start>-<end>/<total|*>`.
/// Returns `(start, Option<total>)` on success, rejecting `bytes */<total>` and malformed headers.
#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn parse_content_range_start(header_val: &str) -> Option<(u64, Option<u64>)> {
    let trimmed = header_val.trim();
    let (unit, tail) = trimmed.split_once(' ')?;
    if !unit.eq_ignore_ascii_case("bytes") {
        return None;
    }
    let (range_part, total_part) = tail.trim().split_once('/')?;
    let range_trimmed = range_part.trim();
    if range_trimmed == "*" {
        return None;
    }
    let (start_s, end_s) = range_trimmed.split_once('-')?;
    let start = start_s.trim().parse::<u64>().ok()?;
    let end = end_s.trim().parse::<u64>().ok()?;
    if end < start {
        return None;
    }
    let total_trimmed = total_part.trim();
    let total = if total_trimmed == "*" {
        None
    } else {
        let t = total_trimmed.parse::<u64>().ok()?;
        if t == 0 || end >= t {
            return None;
        }
        Some(t)
    };
    Some((start, total))
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn response_explicitly_denies_byte_ranges(headers: &reqwest::header::HeaderMap) -> bool {
    for val in headers.get_all(reqwest::header::ACCEPT_RANGES) {
        let Ok(s) = val.to_str() else {
            continue;
        };
        for token in s.split(',').map(str::trim) {
            if token.eq_ignore_ascii_case("none") {
                return true;
            }
        }
    }
    false
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn response_supports_byte_ranges(headers: &reqwest::header::HeaderMap) -> bool {
    let mut saw_bytes = false;
    for val in headers.get_all(reqwest::header::ACCEPT_RANGES) {
        let Ok(s) = val.to_str() else {
            continue;
        };
        for token in s.split(',').map(str::trim) {
            if token.eq_ignore_ascii_case("none") {
                return false;
            }
            if token.eq_ignore_ascii_case("bytes") {
                saw_bytes = true;
            }
        }
    }
    saw_bytes
}

/// Validates a `206 Partial Content` probe response to `Range: bytes=0-0`: returns the total
/// content length when `Content-Range` is `bytes 0-0/<total>` and `Accept-Ranges: none` is absent.
#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn parse_probe_206_total_len(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    if response_explicitly_denies_byte_ranges(headers) {
        return None;
    }
    let cr_raw = headers
        .get(reqwest::header::CONTENT_RANGE)?
        .to_str()
        .ok()?;
    let (start, total_opt) = parse_content_range_start(cr_raw)?;
    let total = total_opt?;
    let (_, tail) = cr_raw.trim().split_once(' ')?;
    let (range_part, _) = tail.trim().split_once('/')?;
    let (_, end_s) = range_part.trim().split_once('-')?;
    let end = end_s.trim().parse::<u64>().ok()?;
    (start == 0 && end == 0 && total > 0).then_some(total)
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn write_slice_at_offset(file: &std::fs::File, offset: u64, data: &[u8]) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        file.write_all_at(data, offset)
            .map_err(|e| format!("写入更新包分片失败: {e}"))
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        let mut cur_off = offset;
        let mut rem = data;
        while !rem.is_empty() {
            let n = file
                .seek_write(rem, cur_off)
                .map_err(|e| format!("写入更新包分片失败: {e}"))?;
            if n == 0 {
                return Err("写入更新包分片返回 0 字节".into());
            }
            cur_off = cur_off.saturating_add(n as u64);
            rem = &rem[n..];
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (file, offset, data);
        Err("当前平台不支持定位写入".into())
    }
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn build_ota_http_client(no_proxy: bool) -> Result<reqwest::Client, String> {
    let tls = kuku_remote::rustls_http_client_config()
        .map_err(|e| format!("初始化内置 TLS 根证书失败: {e}"))?;
    let mut b = reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .connect_timeout(std::time::Duration::from_secs(8))
        .read_timeout(std::time::Duration::from_secs(45))
        .pool_max_idle_per_host(8)
        .pool_idle_timeout(std::time::Duration::from_secs(30))
        .tcp_nodelay(true)
        .user_agent(concat!("KuKuUpdater/", env!("CARGO_PKG_VERSION")));
    if no_proxy {
        b = b.no_proxy();
    } else {
        b = b.proxy(reqwest::Proxy::custom(
            kuku_remote::system_proxy::resolve_http_proxy_for_url,
        ));
    }
    b.build().map_err(|e| format!("初始化 HTTP 下载客户端失败: {e}"))
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
#[derive(Default)]
struct MonotonicDownloadState {
    high_water_bytes: u64,
    high_water_total: u64,
    high_water_pct: u8,
    last_emit_at: Option<std::time::Instant>,
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
struct MonotonicDownloadReporter {
    cb: std::sync::Arc<dyn Fn(u64, u64, u64) + Send + Sync>,
    state: std::sync::Mutex<MonotonicDownloadState>,
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
impl MonotonicDownloadReporter {
    fn new(cb: std::sync::Arc<dyn Fn(u64, u64, u64) + Send + Sync>) -> Self {
        Self {
            cb,
            state: std::sync::Mutex::new(MonotonicDownloadState::default()),
        }
    }

    fn report_initial_or_preserve(&self, total: u64) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        st.high_water_total = st.high_water_total.max(total);
        if st.high_water_bytes == 0 {
            let tot = st.high_water_total;
            st.last_emit_at = Some(std::time::Instant::now());
            (self.cb)(0, tot, 0);
        }
    }

    fn report_throttled(&self, downloaded: u64, total: u64, speed_bps: u64, min_interval_ms: u64) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let now = std::time::Instant::now();
        if min_interval_ms > 0
            && let Some(prev) = st.last_emit_at
            && now.duration_since(prev).as_millis() < u128::from(min_interval_ms)
        {
            return;
        }
        let dl = downloaded.max(st.high_water_bytes);
        let mut tot = total.max(st.high_water_total);
        if tot > 0 && dl > tot {
            tot = dl;
        }
        let raw_pct = (dl.saturating_mul(100))
            .checked_div(tot)
            .map(|p| p.min(100) as u8)
            .unwrap_or(0);
        st.high_water_bytes = dl;
        st.high_water_total = tot;
        st.high_water_pct = raw_pct.max(st.high_water_pct);
        st.last_emit_at = Some(now);
        (self.cb)(dl, tot, speed_bps);
    }

    fn report_final(&self, downloaded: u64, total: u64, speed_bps: u64) {
        self.report_throttled(downloaded, total, speed_bps, 0);
    }
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn summarize_url_for_diag(url: &str) -> &str {
    url.trim().split(['?', '#']).next().unwrap_or("")
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
async fn download_ota_parallel_ranges(
    client: &reqwest::Client,
    url: &str,
    total_bytes: u64,
    tmp_path: &Path,
    fast_failover: bool,
    reporter: std::sync::Arc<MonotonicDownloadReporter>,
) -> Result<(), String> {
    const RANGE_CHUNK_BYTES: u64 = 1_572_864; // 1.5 MiB dynamic work-queue chunks
    const MAX_RANGE_WORKERS: u64 = 6;
    const FLUSH_CHUNK_BYTES: usize = 256 * 1024;
    const FAST_FAILOVER_MIN_BPS: u64 = 48 * 1024;
    let max_chunk_attempts: u32 = if fast_failover { 2 } else { 3 };
    let chunk_req_timeout = if fast_failover {
        std::time::Duration::from_secs(10)
    } else {
        std::time::Duration::from_secs(20)
    };

    let tmp_init = tmp_path.to_path_buf();
    let shared_file =
        tokio::task::spawn_blocking(move || -> Result<std::sync::Arc<std::fs::File>, String> {
            let f = std::fs::OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(&tmp_init)
                .map_err(|e| format!("创建临时更新包失败: {e}"))?;
            f.set_len(total_bytes)
                .map_err(|e| format!("预分配更新包空间失败: {e}"))?;
            Ok(std::sync::Arc::new(f))
        })
        .await
        .map_err(|e| format!("预分配任务异常: {e}"))??;

    reporter.report_initial_or_preserve(total_bytes);
    let chunk_count = total_bytes.div_ceil(RANGE_CHUNK_BYTES).max(1);
    let worker_count = chunk_count.min(MAX_RANGE_WORKERS);
    let next_chunk_idx = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let downloaded = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let direct_client = build_ota_http_client(true).ok();
    let started = std::time::Instant::now();

    let mut workers = tokio::task::JoinSet::new();
    for _ in 0..worker_count {
        let cli = client.clone();
        let direct_cli_opt = direct_client.clone();
        let target_url = url.to_owned();
        let file_ref = std::sync::Arc::clone(&shared_file);
        let next_idx_ref = std::sync::Arc::clone(&next_chunk_idx);
        let dl_ref = std::sync::Arc::clone(&downloaded);
        let rep_ref = std::sync::Arc::clone(&reporter);

        workers.spawn(async move {
            loop {
                let idx = next_idx_ref.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if idx >= chunk_count {
                    break;
                }
                let start = idx.saturating_mul(RANGE_CHUNK_BYTES);
                if start >= total_bytes {
                    break;
                }
                let end = ((idx + 1).saturating_mul(RANGE_CHUNK_BYTES)).min(total_bytes) - 1;
                let expected_part_len = end - start + 1;

                let mut last_err = String::new();
                let mut chunk_ok = false;
                for attempt in 0..max_chunk_attempts {
                    if attempt > 0 {
                        tokio::time::sleep(std::time::Duration::from_millis(
                            250 * u64::from(attempt),
                        ))
                        .await;
                    }
                    let active_cli = if attempt >= 1 {
                        direct_cli_opt.as_ref().unwrap_or(&cli)
                    } else {
                        &cli
                    };
                    let mut attempt_added = 0u64;
                    let attempt_res: Result<(), String> = async {
                        let mut resp = tokio::time::timeout(
                            chunk_req_timeout,
                            active_cli
                                .get(&target_url)
                                .header(reqwest::header::RANGE, format!("bytes={start}-{end}"))
                                .send(),
                        )
                        .await
                        .map_err(|_| format!("并发分片 #{idx} 请求超时"))?
                        .map_err(|e| format!("并发分片 #{idx} 请求失败: {e}"))?;
                        if resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
                            return Err(format!(
                                "并发分片 #{idx} 未返回 206 Partial Content (实际 {})",
                                resp.status()
                            ));
                        }
                        let mut buf: Vec<u8> = Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536);
                        let mut write_offset = start;
                        let mut part_received = 0u64;

                        while let Some(chunk) = resp
                            .chunk()
                            .await
                            .map_err(|e| format!("读取并发分片 #{idx} 数据失败: {e}"))?
                        {
                            if chunk.is_empty() {
                                continue;
                            }
                            let c_len = chunk.len() as u64;
                            part_received = part_received.saturating_add(c_len);
                            if part_received > expected_part_len {
                                return Err(format!("并发分片 #{idx} 超出预期字节边界"));
                            }
                            buf.extend_from_slice(&chunk);
                            attempt_added = attempt_added.saturating_add(c_len);
                            let cur_dl = dl_ref
                                .fetch_add(c_len, std::sync::atomic::Ordering::Relaxed)
                                .saturating_add(c_len)
                                .min(total_bytes);

                            let elapsed_ms = started.elapsed().as_millis() as u64;
                            if fast_failover
                                && elapsed_ms >= 5_000
                                && total_bytes > 256 * 1024
                                && cur_dl < total_bytes
                            {
                                let avg_bps = cur_dl.saturating_mul(1000) / elapsed_ms.max(1);
                                if avg_bps < FAST_FAILOVER_MIN_BPS {
                                    return Err("镜像源吞吐率过低，正在自动切换加速源".into());
                                }
                            }
                            let speed_bps = cur_dl
                                .saturating_mul(1000)
                                .checked_div(elapsed_ms)
                                .unwrap_or(0);
                            rep_ref.report_throttled(cur_dl, total_bytes, speed_bps, 80);

                            if buf.len() >= FLUSH_CHUNK_BYTES {
                                let to_write = std::mem::replace(
                                    &mut buf,
                                    Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536),
                                );
                                let off = write_offset;
                                write_offset += to_write.len() as u64;
                                let f_clone = std::sync::Arc::clone(&file_ref);
                                tokio::task::spawn_blocking(move || {
                                    write_slice_at_offset(&f_clone, off, &to_write)
                                })
                                .await
                                .map_err(|e| format!("分片落盘线程异常: {e}"))??;
                            }
                        }

                        if !buf.is_empty() {
                            let off = write_offset;
                            let f_clone = std::sync::Arc::clone(&file_ref);
                            tokio::task::spawn_blocking(move || {
                                write_slice_at_offset(&f_clone, off, &buf)
                            })
                            .await
                            .map_err(|e| format!("分片尾块落盘线程异常: {e}"))??;
                        }
                        if part_received != expected_part_len {
                            return Err(format!(
                                "并发分片 #{idx} 字节不完整 ({part_received}/{expected_part_len})"
                            ));
                        }
                        Ok(())
                    }
                    .await;

                    match attempt_res {
                        Ok(()) => {
                            chunk_ok = true;
                            break;
                        }
                        Err(err) => {
                            if attempt_added > 0 {
                                dl_ref.fetch_sub(
                                    attempt_added,
                                    std::sync::atomic::Ordering::Relaxed,
                                );
                            }
                            last_err = err;
                        }
                    }
                }

                if !chunk_ok {
                    return Err(last_err);
                }
            }
            Ok::<(), String>(())
        });
    }

    while let Some(res) = workers.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                workers.abort_all();
                while workers.join_next().await.is_some() {}
                for _ in 0..100 {
                    if std::sync::Arc::strong_count(&shared_file) <= 1 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                drop(shared_file);
                return Err(err);
            }
            Err(join_err) => {
                workers.abort_all();
                while workers.join_next().await.is_some() {}
                for _ in 0..100 {
                    if std::sync::Arc::strong_count(&shared_file) <= 1 {
                        break;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                drop(shared_file);
                return Err(format!("并发下载工作协程异常: {join_err}"));
            }
        }
    }

    tokio::task::spawn_blocking(move || {
        shared_file
            .sync_data()
            .map_err(|e| format!("同步更新包磁盘缓存失败: {e}"))
    })
    .await
    .map_err(|e| format!("同步更新包磁盘缓存任务异常: {e}"))??;

    let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
    let final_speed = total_bytes.saturating_mul(1000) / elapsed_ms;
    reporter.report_final(total_bytes, total_bytes, final_speed);
    Ok(())
}

#[cfg(test)]
async fn stream_ota_single_response_to_file(
    resp: reqwest::Response,
    fallback_resume_url: &str,
    tmp_path: &Path,
    expected_sha256: &str,
    fast_failover: bool,
    reporter: std::sync::Arc<MonotonicDownloadReporter>,
) -> Result<(), String> {
    stream_ota_single_response_to_file_at_offset(
        resp,
        fallback_resume_url,
        tmp_path,
        expected_sha256,
        fast_failover,
        0,
        reporter,
    )
    .await
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
async fn stream_ota_single_response_to_file_at_offset(
    mut resp: reqwest::Response,
    fallback_resume_url: &str,
    tmp_path: &Path,
    expected_sha256: &str,
    fast_failover: bool,
    initial_offset: u64,
    reporter: std::sync::Arc<MonotonicDownloadReporter>,
) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    use std::io::Write as _;

    const FLUSH_CHUNK_BYTES: usize = 256 * 1024;
    const FAST_FAILOVER_MIN_BPS: u64 = 48 * 1024;
    const MAX_CONSECUTIVE_RESUME_FAILURES: u8 = 3;
    const MAX_TOTAL_SINGLE_STREAM_RESUMES: u8 = 12;
    const RESUME_PRIMARY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);
    const RESUME_DIRECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(25);

    let mut total_bytes = if initial_offset > 0 {
        resp.headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .and_then(parse_content_range_start)
            .and_then(|(_, t)| t)
            .unwrap_or_else(|| {
                resp.content_length()
                    .map(|len| initial_offset.saturating_add(len))
                    .unwrap_or(0)
            })
    } else {
        resp.content_length().unwrap_or(0)
    };
    let mut accept_ranges = response_supports_byte_ranges(resp.headers())
        || (resp.status() == reqwest::StatusCode::PARTIAL_CONTENT
            && !response_explicitly_denies_byte_ranges(resp.headers()));
    let resume_url = {
        let u = resp.url().as_str();
        if u.is_empty() {
            fallback_resume_url.to_owned()
        } else {
            u.to_owned()
        }
    };
    let tmp_init = tmp_path.to_path_buf();
    let writer = tokio::task::spawn_blocking(
        move || -> Result<std::sync::Arc<std::sync::Mutex<std::fs::File>>, String> {
            let mut opts = std::fs::OpenOptions::new();
            opts.create(true).write(true);
            if initial_offset > 0 {
                opts.append(true);
            } else {
                opts.truncate(true);
            }
            let f = opts
                .open(&tmp_init)
                .map_err(|e| format!("创建临时更新包失败: {e}"))?;
            Ok(std::sync::Arc::new(std::sync::Mutex::new(f)))
        },
    )
    .await
    .map_err(|e| format!("创建文件线程异常: {e}"))??;

    reporter.report_initial_or_preserve(total_bytes);
    let mut sha_ctx = Sha256::new();
    let mut buf: Vec<u8> = Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536);
    let mut downloaded = initial_offset;
    let mut last_progress_at_resume = initial_offset;
    let mut consecutive_resume_failures = 0u8;
    let mut total_resumes = 0u8;
    let started = std::time::Instant::now();

    loop {
        let chunk_res = resp.chunk().await;
        let maybe_resume_reason = match chunk_res {
            Ok(Some(chunk)) => {
                if chunk.is_empty() {
                    continue;
                }
                sha_ctx.update(&chunk);
                downloaded = downloaded.saturating_add(chunk.len() as u64);
                buf.extend_from_slice(&chunk);

                let elapsed_ms = started.elapsed().as_millis() as u64;
                if fast_failover && elapsed_ms >= 5_000 && total_bytes > 256 * 1024 {
                    let avg_bps = downloaded.saturating_mul(1000) / elapsed_ms.max(1);
                    if avg_bps < FAST_FAILOVER_MIN_BPS {
                        return Err("镜像源吞吐率过低，正在自动切换加速源".into());
                    }
                }
                let speed_bps = downloaded
                    .saturating_mul(1000)
                    .checked_div(elapsed_ms)
                    .unwrap_or(0);
                reporter.report_throttled(downloaded, total_bytes.max(downloaded), speed_bps, 80);

                if buf.len() >= FLUSH_CHUNK_BYTES {
                    let to_write =
                        std::mem::replace(&mut buf, Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536));
                    let w_ref = std::sync::Arc::clone(&writer);
                    tokio::task::spawn_blocking(move || -> Result<(), String> {
                        let mut g = w_ref
                            .lock()
                            .map_err(|_| "文件写入互斥锁异常".to_owned())?;
                        g.write_all(&to_write)
                            .map_err(|e| format!("写入更新包失败: {e}"))
                    })
                    .await
                    .map_err(|e| format!("写入线程异常: {e}"))??;
                }
                continue;
            }
            Ok(None) => {
                if total_bytes > 0 && downloaded < total_bytes {
                    Some(format!(
                        "流式读取提前结束 ({downloaded}/{total_bytes} bytes)"
                    ))
                } else {
                    break;
                }
            }
            Err(e) => Some(format!(
                "流式读取更新包中断: {}",
                kuku_remote::cloud::format_reqwest_error(&e)
            )),
        };

        let drop_reason = maybe_resume_reason.unwrap_or_else(|| "流式读取更新包中断".into());
        if downloaded > last_progress_at_resume {
            consecutive_resume_failures = 0;
            last_progress_at_resume = downloaded;
        }
        let can_resume = !fast_failover
            && consecutive_resume_failures < MAX_CONSECUTIVE_RESUME_FAILURES
            && total_resumes < MAX_TOTAL_SINGLE_STREAM_RESUMES
            && downloaded > 0
            && ((total_bytes > 0 && downloaded < total_bytes) || (total_bytes == 0 && accept_ranges));
        if !can_resume {
            return Err(drop_reason);
        }

        // Flush already-received bytes so the partial file, `downloaded`, and `sha_ctx` stay aligned.
        if !buf.is_empty() {
            let to_write =
                std::mem::replace(&mut buf, Vec::with_capacity(FLUSH_CHUNK_BYTES + 65_536));
            let w_ref = std::sync::Arc::clone(&writer);
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                let mut g = w_ref
                    .lock()
                    .map_err(|_| "文件写入互斥锁异常".to_owned())?;
                g.write_all(&to_write)
                    .map_err(|e| format!("断点续传刷新缓冲失败: {e}"))
            })
            .await
            .map_err(|e| format!("断点续传写入线程异常: {e}"))??;
        }

        consecutive_resume_failures = consecutive_resume_failures.saturating_add(1);
        total_resumes = total_resumes.saturating_add(1);
        let backoff_ms = 400u64.saturating_mul(u64::from(consecutive_resume_failures));
        tokio::time::sleep(std::time::Duration::from_millis(backoff_ms)).await;
        let range_hdr = format!("bytes={downloaded}-");
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "ota.single_stream_resume",
            &format!(
                "retry consec={consecutive_resume_failures}/{MAX_CONSECUTIVE_RESUME_FAILURES} total={total_resumes}/{MAX_TOTAL_SINGLE_STREAM_RESUMES} backoff={backoff_ms}ms from {range_hdr} after: {drop_reason} ({})",
                summarize_url_for_diag(&resume_url)
            ),
        );

        let cli = build_ota_http_client(false)?;
        let next_resp = match tokio::time::timeout(
            RESUME_PRIMARY_TIMEOUT,
            cli.get(&resume_url)
                .header(reqwest::header::RANGE, &range_hdr)
                .send(),
        )
        .await
        {
            Ok(Ok(r)) if !r.status().is_server_error() => r,
            _ => {
                let direct = build_ota_http_client(true)?;
                tokio::time::timeout(
                    RESUME_DIRECT_TIMEOUT,
                    direct
                        .get(&resume_url)
                        .header(reqwest::header::RANGE, &range_hdr)
                        .send(),
                )
                .await
                .map_err(|_| format!("{drop_reason}（断点续传请求超时）"))?
                .map_err(|e| {
                    format!(
                        "{drop_reason}（断点续传请求失败: {}）",
                        kuku_remote::cloud::format_reqwest_error(&e)
                    )
                })?
            }
        };

        if next_resp.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(format!(
                "{drop_reason}（断点续传未返回 HTTP 206，实际 {}）",
                next_resp.status()
            ));
        }
        let cr_raw = next_resp
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| format!("{drop_reason}（断点续传缺少有效的 Content-Range 响应头）"))?;
        let (cr_start, cr_total) = parse_content_range_start(cr_raw).ok_or_else(|| {
            format!("{drop_reason}（断点续传 Content-Range 格式非法: {cr_raw}）")
        })?;
        if cr_start != downloaded {
            return Err(format!(
                "{drop_reason}（断点续传偏移不匹配: 期望 {downloaded}, 实际 {cr_start}）"
            ));
        }
        if let Some(t) = cr_total {
            if total_bytes > 0 && t != total_bytes {
                return Err(format!(
                    "{drop_reason}（断点续传文件总长变化: 期望 {total_bytes}, 实际 {t}）"
                ));
            }
            if total_bytes == 0 {
                total_bytes = t;
            }
        }
        accept_ranges = accept_ranges || !response_explicitly_denies_byte_ranges(next_resp.headers());
        resp = next_resp;
    }

    {
        let w_ref = std::sync::Arc::clone(&writer);
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let mut g = w_ref
                .lock()
                .map_err(|_| "文件写入互斥锁异常".to_owned())?;
            if !buf.is_empty() {
                g.write_all(&buf)
                    .map_err(|e| format!("写入更新包尾块失败: {e}"))?;
            }
            g.flush()
                .and_then(|()| g.sync_data())
                .map_err(|e| format!("刷新更新包磁盘缓存失败: {e}"))
        })
        .await
        .map_err(|e| format!("尾块落盘线程异常: {e}"))??;
    }
    drop(writer);

    if downloaded < 128 {
        return Err("下载的更新包体积异常过小".into());
    }
    let actual_hex = if total_resumes > 0 || initial_offset > 0 {
        let verify_path = tmp_path.to_path_buf();
        let (disk_hex, disk_len) =
            tokio::task::spawn_blocking(move || compute_file_sha256_streaming(&verify_path))
                .await
                .map_err(|e| format!("校验线程异常: {e}"))??;
        if disk_len != downloaded {
            return Err(format!(
                "断点续传文件长度不一致 (磁盘 {disk_len}, 累计 {downloaded})"
            ));
        }
        disk_hex
    } else {
        hex_lower_32(&sha_ctx.finalize())
    };
    if expected_sha256.len() == 64 && actual_hex != expected_sha256 {
        return Err(format!(
            "更新包 SHA-256 完整性校验未通过 (期望 {expected_sha256}, 实际 {actual_hex})"
        ));
    }
    let elapsed_ms = started.elapsed().as_millis().max(1) as u64;
    let final_speed = downloaded.saturating_mul(1000) / elapsed_ms;
    reporter.report_final(downloaded, downloaded, final_speed);
    Ok(())
}

/// Downloads and SHA-256-verifies an OTA or installer artifact with dynamic-chunk HTTP `Range`
/// acceleration (`6` workers pulling `1.5 MiB` chunks with up to `3` per-chunk retries & `no_proxy`
/// failover for `>= 2 MiB` when the server confirms both `206 Partial Content` and
/// `Accept-Ranges: bytes`), gracefully falling back to single-stream download whenever a CDN or
/// proxy returns `200 OK`, omits `Accept-Ranges: bytes`, rejects `Range`, or fails all retries.
#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
pub async fn download_verified_ota_artifact_with_progress<F>(
    download_url: &str,
    expected_sha256: &str,
    dest_path: &Path,
    on_progress: F,
) -> Result<std::path::PathBuf, String>
where
    F: Fn(u64, u64, u64) + Send + Sync + 'static,
{
    download_verified_ota_artifact_candidates_with_progress(
        &[],
        download_url,
        expected_sha256,
        dest_path,
        on_progress,
    )
    .await
}

#[cfg_attr(
    not(any(
        test,
        not(any(
            target_os = "ios",
            all(target_os = "android", not(feature = "role-agent"))
        ))
    )),
    allow(dead_code)
)]
pub(crate) fn is_ota_disk_full_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("no space left on device")
        || lower.contains("os error 28")
        || lower.contains("os error 112")
        || lower.contains("storage full")
        || lower.contains("not enough space on the disk")
        || lower.contains("insufficient_storage")
}

#[cfg_attr(
    not(any(
        test,
        not(any(
            target_os = "ios",
            all(target_os = "android", not(feature = "role-agent"))
        ))
    )),
    allow(dead_code)
)]
pub(crate) fn format_ota_disk_full_error() -> String {
    "INSUFFICIENT_STORAGE: 设备可用存储空间不足，无法保存更新包，请清理手机或电脑存储空间（建议保留至少 200 MB）后重试"
        .to_owned()
}

/// Removes superseded OTA installers and partial staging files from `updates_dir` (preserving
/// `keep_file_name` and unrelated non-installer files), returning the total bytes freed.
#[cfg(test)]
pub(crate) fn prune_superseded_ota_installers(
    updates_dir: &Path,
    keep_file_name: Option<&str>,
) -> u64 {
    prune_superseded_ota_installers_keeping_part(updates_dir, keep_file_name, None)
}

#[cfg_attr(
    not(any(
        test,
        not(any(
            target_os = "ios",
            all(target_os = "android", not(feature = "role-agent"))
        ))
    )),
    allow(dead_code)
)]
fn prune_superseded_ota_installers_keeping_part(
    updates_dir: &Path,
    keep_file_name: Option<&str>,
    keep_part_name: Option<&str>,
) -> u64 {
    let Ok(entries) = std::fs::read_dir(updates_dir) else {
        return 0;
    };
    let mut freed = 0u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if keep_file_name.is_some_and(|keep| keep == name)
            || keep_part_name.is_some_and(|keep| keep == name)
        {
            continue;
        }
        let lower = name.to_ascii_lowercase();
        let is_ota_artifact = lower.contains(".part.")
            || lower.contains(".staging")
            || lower.ends_with(".apk")
            || lower.ends_with(".dmg")
            || lower.ends_with(".exe")
            || lower.ends_with(".msi")
            || lower.ends_with(".deb")
            || lower.ends_with(".appimage")
            || lower.ends_with(".pkg")
            || lower.ends_with(".tar.gz")
            || lower.ends_with(".zip");
        if !is_ota_artifact {
            continue;
        }
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if std::fs::remove_file(&path).is_ok() {
            freed = freed.saturating_add(len);
        }
    }
    freed
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn ota_url_host_lower(url: &str) -> String {
    let clean = url.trim();
    let Some(rest) = clean
        .strip_prefix("https://")
        .or_else(|| clean.strip_prefix("http://"))
    else {
        return String::new();
    };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    host_port
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Prefers KuKu CDN mirrors (`downloads.kukuvm.com`, `r2-dl.kukuvm.com`) ahead of `github.com`
/// when `downloads.kukuvm.com` is present so mainland clients avoid double GitHub timeouts.
#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn order_ota_mirror_candidates(mut ordered: Vec<String>) -> Vec<String> {
    let has_kuku_downloads = ordered
        .iter()
        .any(|u| ota_url_host_lower(u) == "downloads.kukuvm.com");
    if !has_kuku_downloads {
        return ordered;
    }
    ordered.sort_by_key(|u| {
        let host = ota_url_host_lower(u);
        if host == "downloads.kukuvm.com" {
            0u8
        } else if host == "r2-dl.kukuvm.com" {
            1u8
        } else if host == "github.com" || host.ends_with(".githubusercontent.com") {
            3u8
        } else {
            2u8
        }
    });
    ordered
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn deterministic_ota_part_path(dest_path: &Path, expected_sha256: &str) -> (std::path::PathBuf, bool) {
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        (dest_path.with_extension(format!("part.{}", &expected[..16])), true)
    } else {
        (
            dest_path.with_extension(format!("part.{}", uuid::Uuid::new_v4().simple())),
            false,
        )
    }
}

/// Multi-mirror failover downloader (`GitHub Releases -> Cloudflare R2 -> Signaling Server`), returning
/// structured per-mirror failure details on exhaustion.
#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
pub async fn download_verified_ota_artifact_candidates_detailed<F>(
    candidate_urls: &[String],
    fallback_url: &str,
    expected_sha256: &str,
    dest_path: &Path,
    on_progress: F,
) -> Result<std::path::PathBuf, OtaDownloadError>
where
    F: Fn(u64, u64, u64) + Send + Sync + 'static,
{
    let reporter = std::sync::Arc::new(MonotonicDownloadReporter::new(std::sync::Arc::new(
        on_progress,
    )));
    let mut ordered: Vec<String> = Vec::new();
    for raw in candidate_urls
        .iter()
        .map(String::as_str)
        .chain(std::iter::once(fallback_url))
    {
        let clean = raw.trim();
        if clean.is_empty() {
            continue;
        }
        if !ordered.iter().any(|u| u == clean) {
            ordered.push(clean.to_owned());
        }
    }
    if ordered.is_empty() {
        let msg = "更新安装包缺少可用的 HTTPS 下载地址".to_owned();
        kuku_proto::record_diag(kuku_proto::DiagLevel::Error, "ota.download_failed", &msg);
        return Err(OtaDownloadError {
            message: msg,
            mirror_errors: vec!["no download URL candidates configured".to_owned()],
        });
    }
    let ordered = order_ota_mirror_candidates(ordered);
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if dest_path.is_file() && expected.len() == 64 {
        let existing_path = dest_path.to_path_buf();
        if let Ok(Ok((hex, size))) =
            tokio::task::spawn_blocking(move || compute_file_sha256_streaming(&existing_path)).await
            && hex == expected
            && size >= 128
        {
            reporter.report_final(size, size, 0);
            return Ok(dest_path.to_path_buf());
        }
    }
    if let Some(parent) = dest_path.parent() {
        let (det_part, has_det_part) = deterministic_ota_part_path(dest_path, &expected);
        let keep_part = has_det_part
            .then(|| det_part.file_name().and_then(|n| n.to_str()))
            .flatten();
        let freed = prune_superseded_ota_installers_keeping_part(
            parent,
            dest_path.file_name().and_then(|n| n.to_str()),
            keep_part,
        );
        if freed > 0 {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "ota.prune_cache",
                &format!("pruned {freed} bytes of superseded OTA artifacts before download"),
            );
        }
    }
    let mut last_err = String::new();
    let mut mirror_errors: Vec<String> = Vec::with_capacity(ordered.len());
    let total_candidates = ordered.len();
    for (idx, url) in ordered.into_iter().enumerate() {
        let fast_failover = idx + 1 < total_candidates;
        match Box::pin(download_verified_ota_artifact_unboxed(
            &url,
            &expected,
            dest_path,
            fast_failover,
            std::sync::Arc::clone(&reporter),
        ))
        .await
        {
            Ok(p) => return Ok(p),
            Err(err) => {
                let url_summary = summarize_url_for_diag(&url);
                mirror_errors.push(format!(
                    "mirror #{}/{} ({url_summary}): {err}",
                    idx + 1,
                    total_candidates
                ));
                if is_ota_disk_full_error(&err) {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "ota.disk_full",
                        &format!("aborted OTA download on disk-full ({url_summary}): {err}"),
                    );
                    return Err(OtaDownloadError {
                        message: format_ota_disk_full_error(),
                        mirror_errors,
                    });
                }
                if fast_failover {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "ota.mirror_failover",
                        &format!(
                            "mirror #{}/{} ({url_summary}) failed ({err}), switching to candidate #{}",
                            idx + 1,
                            total_candidates,
                            idx + 2,
                        ),
                    );
                } else {
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "ota.download_failed",
                        &format!(
                            "final mirror #{}/{} ({url_summary}) failed ({err}); all {} mirror(s) exhausted",
                            idx + 1,
                            total_candidates,
                            total_candidates,
                        ),
                    );
                }
                last_err = err;
            }
        }
    }
    OtaUpdateCoordinator::global().record_mirror_errors(None, mirror_errors.clone());
    Err(OtaDownloadError {
        message: last_err,
        mirror_errors,
    })
}

/// Multi-mirror failover downloader (`GitHub Releases -> Cloudflare R2 -> Signaling Server`).
/// Non-final mirrors use fast failover timeouts (`2.8s` probe, `8s` GET, `< 48 KB/s` early abort)
/// and silently fall through to the next verified mirror on timeout, HTTP error, or checksum mismatch.
#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
pub async fn download_verified_ota_artifact_candidates_with_progress<F>(
    candidate_urls: &[String],
    fallback_url: &str,
    expected_sha256: &str,
    dest_path: &Path,
    on_progress: F,
) -> Result<std::path::PathBuf, String>
where
    F: Fn(u64, u64, u64) + Send + Sync + 'static,
{
    download_verified_ota_artifact_candidates_detailed(
        candidate_urls,
        fallback_url,
        expected_sha256,
        dest_path,
        on_progress,
    )
    .await
    .map_err(|e| e.message)
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
fn prefer_single_stream_full_get_for_cdn(url: &str) -> bool {
    let clean = url.trim();
    let Some(rest) = clean.strip_prefix("https://") else {
        return false;
    };
    let host_port = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = host_port
        .split(':')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    !(host.is_empty()
        || host == "downloads.kukuvm.com"
        || host == "github.com"
        || host.ends_with(".githubusercontent.com"))
}

#[cfg(any(
    test,
    not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    ))
))]
async fn download_verified_ota_artifact_unboxed(
    download_url: &str,
    expected_sha256: &str,
    dest_path: &Path,
    fast_failover: bool,
    reporter: std::sync::Arc<MonotonicDownloadReporter>,
) -> Result<std::path::PathBuf, String> {
    const PARALLEL_RANGE_MIN_BYTES: u64 = 2 * 1024 * 1024;

    let clean_url = download_url.trim();
    if !clean_url.starts_with("https://")
        && !clean_url.starts_with("http://127.0.0.1")
        && !clean_url.starts_with("http://localhost")
    {
        return Err("更新安装包必须使用受信任的 HTTPS 地址".into());
    }
    if let Some(parent) = dest_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("无法创建更新缓存目录: {e}"))?;
    }
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if dest_path.is_file() && expected.len() == 64 {
        let existing_path = dest_path.to_path_buf();
        if let Ok(Ok((hex, size))) =
            tokio::task::spawn_blocking(move || compute_file_sha256_streaming(&existing_path)).await
            && hex == expected
            && size >= 128
        {
            reporter.report_final(size, size, 0);
            return Ok(dest_path.to_path_buf());
        }
    }

    let (tmp_path, is_deterministic_part) = deterministic_ota_part_path(dest_path, &expected);
    let mut tmp_guard = TempFileGuard::new(tmp_path.clone());
    reporter.report_initial_or_preserve(0);
    let primary_client = build_ota_http_client(false)?;
    let probe_proxy_timeout = if fast_failover {
        std::time::Duration::from_millis(2_800)
    } else {
        std::time::Duration::from_millis(4_500)
    };
    let probe_direct_timeout = if fast_failover {
        std::time::Duration::from_millis(2_800)
    } else {
        std::time::Duration::from_millis(6_000)
    };
    let single_primary_timeout = if fast_failover {
        std::time::Duration::from_secs(8)
    } else {
        std::time::Duration::from_secs(20)
    };
    let single_direct_timeout = if fast_failover {
        std::time::Duration::from_secs(8)
    } else {
        std::time::Duration::from_secs(25)
    };

    let mut resolved_url = clean_url.to_owned();
    let mut reusable_full_200: Option<reqwest::Response> = None;
    let mut parallel_total_opt: Option<u64> = None;

    if prefer_single_stream_full_get_for_cdn(clean_url) {
        // Custom CDN / R2 edges cache full objects on free plans and charge per Class B op;
        // use 1 single full-stream GET instead of 1 + 25 Range requests.
        let single_resp = match tokio::time::timeout(
            probe_proxy_timeout,
            primary_client.get(clean_url).send(),
        )
        .await
        {
            Ok(Ok(r)) if !r.status().is_server_error() => Some(r),
            _ => {
                let direct = build_ota_http_client(true)?;
                match tokio::time::timeout(probe_direct_timeout, direct.get(clean_url).send()).await {
                    Ok(Ok(r)) => Some(r),
                    _ => None,
                }
            }
        };
        if let Some(resp) = single_resp {
            resolved_url = resp.url().as_str().to_owned();
            let st = resp.status();
            if st.is_success() {
                reusable_full_200 = Some(resp);
            } else if st == reqwest::StatusCode::NOT_FOUND
                || st == reqwest::StatusCode::FORBIDDEN
                || st == reqwest::StatusCode::UNAUTHORIZED
            {
                let msg = format!("下载更新包返回 HTTP {st}");
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "ota.http_rejected",
                    &format!("{} -> {msg}", summarize_url_for_diag(clean_url)),
                );
                return Err(msg);
            }
        }
    } else {
        // Probe 1-byte Range (`bytes=0-0`); if system proxy hangs, fails, or returns 5xx (`500/502/503`),
        // transparently retry `no_proxy()` (`direct`).
        let (dl_client, probe_resp_opt) = match tokio::time::timeout(
            probe_proxy_timeout,
            primary_client
                .get(clean_url)
                .header(reqwest::header::RANGE, "bytes=0-0")
                .send(),
        )
        .await
        {
            Ok(Ok(r)) if !r.status().is_server_error() => (primary_client, Some(r)),
            _ => {
                let direct = build_ota_http_client(true)?;
                match tokio::time::timeout(
                    probe_direct_timeout,
                    direct
                        .get(clean_url)
                        .header(reqwest::header::RANGE, "bytes=0-0")
                        .send(),
                )
                .await
                {
                    Ok(Ok(r)) => (direct, Some(r)),
                    _ => (direct, None),
                }
            }
        };

        if let Some(probe_resp) = probe_resp_opt {
            resolved_url = probe_resp.url().as_str().to_owned();
            let has_cf_ray = probe_resp.headers().contains_key("cf-ray");
            let status = probe_resp.status();
            if status == reqwest::StatusCode::PARTIAL_CONTENT {
                let total_opt = parse_probe_206_total_len(probe_resp.headers());
                if !has_cf_ray || resolved_url.contains("downloads.kukuvm.com") {
                    parallel_total_opt = total_opt.filter(|&t| t >= PARALLEL_RANGE_MIN_BYTES);
                }
                // Drop the 1-byte `206` probe body before either parallel Range or full single-stream GET
                drop(probe_resp);
            } else if status == reqwest::StatusCode::OK {
                // CDN/proxy ignored `Range: bytes=0-0` and returned `200 OK` with full body: stream it directly!
                reusable_full_200 = Some(probe_resp);
            } else if status == reqwest::StatusCode::NOT_FOUND
                || status == reqwest::StatusCode::FORBIDDEN
                || status == reqwest::StatusCode::UNAUTHORIZED
            {
                let msg = format!("下载更新包返回 HTTP {status}");
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "ota.http_rejected",
                    &format!("{} -> {msg}", summarize_url_for_diag(clean_url)),
                );
                return Err(msg);
            }
            // Any other status (e.g. 400 / 416 / 501 from a proxy rejecting `Range`) falls back to clean single-stream GET!
        }

        if let Some(total_bytes) = parallel_total_opt {
            match download_ota_parallel_ranges(
                &dl_client,
                &resolved_url,
                total_bytes,
                tmp_guard.path(),
                fast_failover,
                std::sync::Arc::clone(&reporter),
            )
            .await
            {
                Ok(()) => {
                    let verify_path = tmp_guard.path().to_path_buf();
                    let (actual_hex, written_len) =
                        tokio::task::spawn_blocking(move || compute_file_sha256_streaming(&verify_path))
                            .await
                            .map_err(|e| format!("校验线程异常: {e}"))??;
                    if written_len >= 128 && (expected.len() != 64 || actual_hex == expected) {
                        atomic_replace_file(tmp_guard.path(), dest_path).inspect_err(|e| {
                            kuku_proto::record_diag(
                                kuku_proto::DiagLevel::Error,
                                "ota.commit_failed",
                                e,
                            );
                        })?;
                        tmp_guard.disarm();
                        return Ok(dest_path.to_path_buf());
                    }
                    let _ = std::fs::remove_file(tmp_guard.path());
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "ota.sha256_mismatch",
                        &format!(
                            "parallel range checksum/size mismatch on {} (len={written_len}, actual={actual_hex})",
                            summarize_url_for_diag(&resolved_url)
                        ),
                    );
                    if fast_failover {
                        return Err("分片下载校验失败".into());
                    }
                }
                Err(err) => {
                    let _ = std::fs::remove_file(tmp_guard.path());
                    if is_ota_disk_full_error(&err) {
                        return Err(err);
                    }
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "ota.parallel_range_failed",
                        &format!(
                            "parallel range download failed on {}: {err}",
                            summarize_url_for_diag(&resolved_url)
                        ),
                    );
                    if fast_failover {
                        return Err(err);
                    }
                    // Gracefully fall back to single-stream download on final fallback mirror
                }
            }
        }
    }

    let mut initial_offset = 0u64;
    let single_resp = match reusable_full_200 {
        Some(r) => r,
        None => {
            let persisted_part_len = if is_deterministic_part {
                std::fs::metadata(tmp_guard.path())
                    .map(|m| m.len())
                    .unwrap_or(0)
            } else {
                0
            };
            let mut resumed_resp: Option<reqwest::Response> = None;
            if persisted_part_len >= 128 {
                let range_hdr = format!("bytes={persisted_part_len}-");
                let cli = build_ota_http_client(false)?;
                let maybe_r = match tokio::time::timeout(
                    single_primary_timeout,
                    cli.get(&resolved_url)
                        .header(reqwest::header::RANGE, &range_hdr)
                        .send(),
                )
                .await
                {
                    Ok(Ok(r)) if !r.status().is_server_error() => Some(r),
                    _ => {
                        let direct = build_ota_http_client(true)?;
                        tokio::time::timeout(
                            single_direct_timeout,
                            direct
                                .get(clean_url)
                                .header(reqwest::header::RANGE, &range_hdr)
                                .send(),
                        )
                        .await
                        .ok()
                        .and_then(Result::ok)
                    }
                };
                if let Some(r) = maybe_r {
                    if r.status() == reqwest::StatusCode::PARTIAL_CONTENT
                        && let Some(cr_raw) = r
                            .headers()
                            .get(reqwest::header::CONTENT_RANGE)
                            .and_then(|v| v.to_str().ok())
                        && let Some((cr_start, _)) = parse_content_range_start(cr_raw)
                        && cr_start == persisted_part_len
                    {
                        initial_offset = persisted_part_len;
                        resumed_resp = Some(r);
                    } else if r.status() == reqwest::StatusCode::OK {
                        initial_offset = 0;
                        resumed_resp = Some(r);
                    } else {
                        let _ = std::fs::remove_file(tmp_guard.path());
                    }
                }
            }
            match resumed_resp {
                Some(r) => r,
                None => {
                    let cli = build_ota_http_client(false)?;
                    match tokio::time::timeout(
                        single_primary_timeout,
                        cli.get(&resolved_url).send(),
                    )
                    .await
                    {
                        Ok(Ok(r)) if r.status().is_success() => r,
                        _ => {
                            let direct = build_ota_http_client(true)?;
                            let r2 = tokio::time::timeout(
                                single_direct_timeout,
                                direct.get(clean_url).send(),
                            )
                            .await
                            .map_err(|_| {
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "ota.single_stream_timeout",
                                    &format!(
                                        "single-stream GET timed out for {}",
                                        summarize_url_for_diag(clean_url)
                                    ),
                                );
                                "下载更新包请求超时".to_owned()
                            })?
                            .map_err(|e| {
                                let msg = format!(
                                    "下载更新包失败: {}",
                                    kuku_remote::cloud::format_reqwest_error(&e)
                                );
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "ota.single_stream_failed",
                                    &format!("{} -> {msg}", summarize_url_for_diag(clean_url)),
                                );
                                msg
                            })?;
                            if !r2.status().is_success() {
                                let msg = format!("下载更新包返回 HTTP {}", r2.status());
                                kuku_proto::record_diag(
                                    kuku_proto::DiagLevel::Warn,
                                    "ota.http_rejected",
                                    &format!("{} -> {msg}", summarize_url_for_diag(clean_url)),
                                );
                                return Err(msg);
                            }
                            r2
                        }
                    }
                }
            }
        }
    };

    let part_path = tmp_guard.path().to_path_buf();
    let stream_res = stream_ota_single_response_to_file_at_offset(
        single_resp,
        &resolved_url,
        &part_path,
        &expected,
        fast_failover,
        initial_offset,
        std::sync::Arc::clone(&reporter),
    )
    .await;
    if let Err(err) = stream_res {
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "ota.single_stream_failed",
            &format!("{} -> {err}", summarize_url_for_diag(clean_url)),
        );
        // Preserve deterministic SHA-keyed `.part` files across transient stream drops;
        // always discard on checksum, offset, size mismatch, or disk-full errors.
        let discard = err.contains("SHA-256")
            || err.contains("断点续传文件长度不一致")
            || err.contains("断点续传偏移不匹配")
            || err.contains("断点续传文件总长变化")
            || err.contains("下载的更新包体积异常过小")
            || is_ota_disk_full_error(&err)
            || !is_deterministic_part;
        if discard {
            let _ = std::fs::remove_file(&part_path);
        } else {
            tmp_guard.disarm();
        }
        return Err(err);
    }
    atomic_replace_file(tmp_guard.path(), dest_path).inspect_err(|e| {
        kuku_proto::record_diag(kuku_proto::DiagLevel::Error, "ota.commit_failed", e);
    })?;
    tmp_guard.disarm();
    Ok(dest_path.to_path_buf())
}

#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
pub async fn resolve_trusted_authority_pubkey(
    cloud_base_url: &str,
    manifest_pubkey_hex: &str,
) -> Result<String, String> {
    let clean_url = cloud_base_url.trim().to_ascii_lowercase();
    let is_loopback =
        clean_url.starts_with("http://127.0.0.1") || clean_url.starts_with("http://localhost");
    if is_loopback && cfg!(test) {
        #[cfg(feature = "cloud")]
        if let Ok(fetched) = kuku_remote::CloudClient::new(cloud_base_url)
            .fetch_authority_pubkey()
            .await
        {
            let clean = fetched.trim().to_ascii_lowercase();
            if clean.len() == 64 && clean.chars().all(|c| c.is_ascii_hexdigit()) {
                return Ok(clean);
            }
        }
        let fallback = manifest_pubkey_hex.trim().to_ascii_lowercase();
        if fallback.len() == 64 && fallback.chars().all(|c| c.is_ascii_hexdigit()) {
            return Ok(fallback);
        }
        return Err("本地测试环境未返回有效的 Ed25519 签名公钥".into());
    }
    let _ = manifest_pubkey_hex;
    Ok(kuku_proto::OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX.to_owned())
}

/// Downloads, verifies (Ed25519 + SHA-256 + `KUKU_REMOTE_IPC_ABI` + `kuku-ui-entry.json`),
/// atomically installs, and activates a `UI OTA` bundle.
#[cfg(not(any(
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
pub async fn download_and_stage_ui_bundle(
    ui: Option<&std::sync::Arc<dyn crate::ui_port::UiPort>>,
    data_dir: &Path,
    cloud_base_url: &str,
    artifact: &kuku_proto::SignedClientOtaArtifact,
    manifest_pubkey_hex: &str,
) -> Result<String, String> {
    #[cfg(feature = "store-channel")]
    {
        let _ = (ui, data_dir, cloud_base_url, artifact, manifest_pubkey_hex);
        Err("store channel disables dynamic UI OTA".into())
    }
    #[cfg(not(feature = "store-channel"))]
    {
        Box::pin(download_and_stage_ui_bundle_unboxed(
            ui,
            data_dir,
            cloud_base_url,
            artifact,
            manifest_pubkey_hex,
        ))
        .await
    }
}

#[cfg(not(any(
    feature = "store-channel",
    target_os = "ios",
    all(target_os = "android", not(feature = "role-agent"))
)))]
async fn download_and_stage_ui_bundle_unboxed(
    ui: Option<&std::sync::Arc<dyn crate::ui_port::UiPort>>,
    data_dir: &Path,
    cloud_base_url: &str,
    artifact: &kuku_proto::SignedClientOtaArtifact,
    manifest_pubkey_hex: &str,
) -> Result<String, String> {
    let ui_ref = ui.map(|u| u.as_ref());
    let clean_ver = artifact
        .version
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    if is_hot_ui_version_blacklisted(data_dir, &clean_ver) {
        let msg = format!(
            "UI_HOT_BLACKLISTED: 版本 {clean_ver} 此前热更启动异常已被跳过，将回退至完整或核心更新"
        );
        emit_app_update_progress(ui_ref, "error", &clean_ver, 0, 0, 0, &msg);
        return Err(msg);
    }
    let allow_loop = cloud_base_url.contains("127.0.0.1") || cloud_base_url.contains("localhost");
    let pubkey_hex = resolve_trusted_authority_pubkey(cloud_base_url, manifest_pubkey_hex).await?;
    artifact
        .verify_with_authority_pubkey(&pubkey_hex, now_epoch_ms(), allow_loop)
        .inspect_err(|e| {
            emit_app_update_progress(ui_ref, "error", &clean_ver, 0, 0, 0, e);
        })?;

    let native_ver = kuku_proto::native_build_version();
    if !artifact.is_ui_compatible_with_client(&native_ver, kuku_proto::KUKU_REMOTE_IPC_ABI) {
        let msg = "当前前端热更新包与本地宿主版本或 IPC 接口不兼容，请执行完整版本更新";
        emit_app_update_progress(ui_ref, "error", &clean_ver, 0, 0, 0, msg);
        return Err(msg.into());
    }

    let current_disp_ver = kuku_proto::app_display_version();
    if !kuku_proto::is_newer_semver(&clean_ver, &current_disp_ver) {
        let msg = format!(
            "OTA_DOWNGRADE_BLOCKED: 拒绝安装旧版或同版本前端热更包（当前 {current_disp_ver}，目标 {clean_ver}）"
        );
        emit_app_update_progress(ui_ref, "error", &clean_ver, 0, 0, 0, &msg);
        return Err(msg);
    }
    let archive_dest = data_dir
        .join("updates")
        .join(format!("ui-bundle-{clean_ver}.tar.gz"));
    let candidates = artifact.effective_download_candidates(allow_loop);
    let ui_for_prog = ui.cloned();
    let ver_for_prog = clean_ver.clone();
    let saved_archive = download_verified_ota_artifact_candidates_with_progress(
        &candidates,
        &artifact.download_url,
        &artifact.sha256_hex,
        &archive_dest,
        move |dl, tot, bps| {
            emit_app_update_progress(
                ui_for_prog.as_deref(),
                "downloading",
                &ver_for_prog,
                dl,
                tot,
                bps,
                "正在高速下载热更新资源包...",
            );
        },
    )
    .await
    .inspect_err(|e| {
        emit_app_update_progress(ui_ref, "error", &clean_ver, 0, 0, 0, e);
    })?;

    let archive_len = fs::metadata(&saved_archive).map(|m| m.len()).unwrap_or(0);
    emit_app_update_progress(
        ui_ref,
        "verifying",
        &clean_ver,
        archive_len,
        archive_len,
        0,
        "已完成 SHA-256 与 Ed25519 签名校验",
    );
    emit_app_update_progress(
        ui_ref,
        "applying",
        &clean_ver,
        archive_len,
        archive_len,
        0,
        "正在流式解压并切换新版界面...",
    );

    let root = data_dir.join("hot_ui");
    let ver_bg = clean_ver.clone();
    let baseline_bg = artifact.baseline_semver.clone();
    let abi_bg = artifact.required_ipc_abi;
    let min_native_bg = artifact.min_native_version.clone();
    let allow_rb_bg = artifact.allow_rollback;
    let saved_bg = saved_archive.clone();
    let data_dir_bg = data_dir.to_path_buf();
    let apply_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        let staging_dir = root.join(format!(".staging-v{ver_bg}-{}", uuid::Uuid::new_v4()));
        if staging_dir.exists() {
            let _ = fs::remove_dir_all(&staging_dir);
        }
        if let Err(e) = extract_safe_ui_tar_gz_file(&saved_bg, &staging_dir) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(format!("解压前端热更包失败: {e}"));
        }

        // Validate `kuku-ui-entry.json` and referenced assets before committing
        let entry_raw = fs::read_to_string(staging_dir.join("kuku-ui-entry.json")).map_err(|_| {
            let _ = fs::remove_dir_all(&staging_dir);
            "前端热更包缺少 kuku-ui-entry.json 入口清单".to_owned()
        })?;
        let entry: UiEntryManifestFile = serde_json::from_str(&entry_raw).map_err(|e| {
            let _ = fs::remove_dir_all(&staging_dir);
            format!("解析 kuku-ui-entry.json 失败: {e}")
        })?;
        let clean_js = entry.entry_js.trim().trim_start_matches('/');
        if let Err(err) = validate_staged_ui_entry_script(&staging_dir, clean_js) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(err);
        }

        let meta = InstalledUiMetaFile {
            version: ver_bg.clone(),
            baseline_semver: baseline_bg,
            required_ipc_abi: abi_bg,
            min_native_version: min_native_bg,
            installed_at_ms: now_epoch_ms(),
        };
        let meta_bytes = serde_json::to_vec_pretty(&meta).map_err(|e| e.to_string())?;
        if let Err(e) = fs::write(staging_dir.join("ota-meta.json"), meta_bytes) {
            let _ = fs::remove_dir_all(&staging_dir);
            return Err(format!("写入热更元数据失败: {e}"));
        }

        let final_dir = root.join(format!("v{ver_bg}"));
        let (prev_source_ver, prev_source_kind) = {
            let _guard = HOT_UI_LOCK.lock().ok();
            if final_dir.exists() {
                let _ = fs::remove_dir_all(&final_dir);
            }
            fs::rename(&staging_dir, &final_dir)
                .map_err(|e| format!("原子切换热更目录失败: {e}"))?;

            let mut st = fs::read_to_string(root.join("state.json"))
                .ok()
                .and_then(|s| serde_json::from_str::<HotUiPersistedState>(&s).ok())
                .unwrap_or_default();
            st.blacklisted_versions.retain(|b| b != &ver_bg);
            let mut from_ver = kuku_proto::native_build_version();
            let mut from_kind = "factory_builtin".to_owned();
            if st.healthy_confirmed
                && let Some(prev_act) = st.active_version.take()
                && prev_act != ver_bg
            {
                from_ver = prev_act.clone();
                from_kind = "hot_ui".to_owned();
                st.previous_good_version = Some(prev_act);
            } else if let Some(ref good_prev) = st.previous_good_version
                && good_prev != &ver_bg
            {
                from_ver = good_prev.clone();
                from_kind = "hot_ui".to_owned();
            }
            st.active_version = Some(ver_bg.clone());
            st.pending_boot_attempts = 0;
            st.healthy_confirmed = false;
            save_hot_ui_state(&root, &st)?;
            (from_ver, from_kind)
        };

        let _ = crate::ota_rollback::record_ui_hot_update_tx(
            &data_dir_bg,
            &prev_source_ver,
            &prev_source_kind,
            &ver_bg,
            allow_rb_bg,
        );
        let _ = fs::remove_file(&saved_bg);
        Ok(())
    })
    .await
    .map_err(|e| format!("热更落盘线程异常: {e}"))?;

    if let Err(err) = apply_res {
        let _ = fs::remove_file(&saved_archive);
        emit_app_update_progress(ui_ref, "error", &clean_ver, 0, 0, 0, &err);
        return Err(err);
    }

    // Only reflect the staged hot UI version in `app_display_version()` for interactive updates
    // ready for immediate reload, NOT during silent background prefetch (`ui == None`).
    if ui.is_some() {
        kuku_proto::set_active_ota_ui_version(Some(clean_ver.clone()));
    }
    emit_app_update_progress(
        ui_ref,
        "done",
        &clean_ver,
        archive_len,
        archive_len,
        0,
        "热更包已就绪，正在重载验证…",
    );
    Ok(clean_ver)
}

/// Downloads, verifies Ed25519 + SHA-256, and silently replaces the Desktop core binary / `.app`
/// bundle in-place (~2s) without launching an external NSIS/MSI/DMG installer wizard.
#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub async fn download_and_apply_desktop_core_patch(
    ui: &std::sync::Arc<dyn crate::ui_port::UiPort>,
    data_dir: &Path,
    cloud_base_url: &str,
    artifact: &kuku_proto::SignedClientOtaArtifact,
    manifest_pubkey_hex: &str,
) -> Result<String, String> {
    Box::pin(download_and_apply_desktop_core_patch_unboxed(
        ui,
        data_dir,
        cloud_base_url,
        artifact,
        manifest_pubkey_hex,
    ))
    .await
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
async fn download_and_apply_desktop_core_patch_unboxed(
    ui: &std::sync::Arc<dyn crate::ui_port::UiPort>,
    data_dir: &Path,
    cloud_base_url: &str,
    artifact: &kuku_proto::SignedClientOtaArtifact,
    manifest_pubkey_hex: &str,
) -> Result<String, String> {
    let clean_ver = artifact
        .version
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_owned();
    #[cfg(target_os = "linux")]
    if !crate::ops::is_linux_core_patch_eligible(crate::ops::detect_linux_install_kind()) {
        let msg = "Linux .deb 软件包安装不支持核心静默补丁，请通过 .deb 安装包升级".to_owned();
        emit_app_update_progress(Some(ui.as_ref()), "error", &clean_ver, 0, 0, 0, &msg);
        return Err(msg);
    }
    let allow_loop = cloud_base_url.contains("127.0.0.1") || cloud_base_url.contains("localhost");
    let pubkey_hex = resolve_trusted_authority_pubkey(cloud_base_url, manifest_pubkey_hex).await?;
    artifact
        .verify_with_authority_pubkey(&pubkey_hex, now_epoch_ms(), allow_loop)
        .inspect_err(|e| {
            emit_app_update_progress(Some(ui.as_ref()), "error", &clean_ver, 0, 0, 0, e);
        })?;

    let native_ver = kuku_proto::native_build_version();
    if !kuku_proto::is_newer_semver(&clean_ver, &native_ver) {
        let msg = format!(
            "OTA_DOWNGRADE_BLOCKED: 拒绝安装旧版或同版本核心补丁（当前 {native_ver}，目标 {clean_ver}）"
        );
        emit_app_update_progress(Some(ui.as_ref()), "error", &clean_ver, 0, 0, 0, &msg);
        return Err(msg);
    }
    let patch_dest = data_dir
        .join("updates")
        .join(format!("core-patch-{}-{clean_ver}.pkg", artifact.platform));
    let candidates = artifact.effective_download_candidates(allow_loop);
    let ui_for_prog = std::sync::Arc::clone(ui);
    let ver_for_prog = clean_ver.clone();
    let saved_patch = download_verified_ota_artifact_candidates_with_progress(
        &candidates,
        &artifact.download_url,
        &artifact.sha256_hex,
        &patch_dest,
        move |dl, tot, bps| {
            emit_app_update_progress(
                Some(ui_for_prog.as_ref()),
                "downloading",
                &ver_for_prog,
                dl,
                tot,
                bps,
                "正在高速下载核心更新包...",
            );
        },
    )
    .await
    .inspect_err(|e| {
        emit_app_update_progress(Some(ui.as_ref()), "error", &clean_ver, 0, 0, 0, e);
    })?;

    let patch_len = fs::metadata(&saved_patch).map(|m| m.len()).unwrap_or(0);
    emit_app_update_progress(
        Some(ui.as_ref()),
        "verifying",
        &clean_ver,
        patch_len,
        patch_len,
        0,
        "已完成 SHA-256 与 Ed25519 签名校验",
    );
    emit_app_update_progress(
        Some(ui.as_ref()),
        "applying",
        &clean_ver,
        patch_len,
        patch_len,
        0,
        "正在解压并应用新版核心程序...",
    );

    let ui_bg = std::sync::Arc::clone(ui);
    let dir_bg = data_dir.to_path_buf();
    let patch_bg = saved_patch.clone();
    let ver_bg = clean_ver.clone();
    let allow_rb = artifact.allow_rollback;
    #[cfg(target_os = "windows")]
    let artifact_bg = artifact.clone();

    let apply_res = tokio::task::spawn_blocking(move || -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            apply_windows_core_patch_in_place(
                ui_bg.as_ref(),
                &dir_bg,
                &patch_bg,
                &ver_bg,
                allow_rb,
                &artifact_bg,
            )
        }
        #[cfg(target_os = "macos")]
        {
            apply_macos_core_patch_in_place(
                ui_bg.as_ref(),
                &dir_bg,
                &patch_bg,
                &ver_bg,
                allow_rb,
            )
        }
        #[cfg(target_os = "linux")]
        {
            apply_linux_core_patch_in_place(
                ui_bg.as_ref(),
                &dir_bg,
                &patch_bg,
                &ver_bg,
                allow_rb,
            )
        }
    })
    .await
    .map_err(|e| format!("应用核心更新线程异常: {e}"))?;

    if let Err(err) = apply_res {
        emit_app_update_progress(Some(ui.as_ref()), "error", &clean_ver, 0, 0, 0, &err);
        return Err(err);
    }

    Ok(format!("core_restarting:{clean_ver}"))
}

#[cfg(target_os = "windows")]
pub fn launch_windows_installer_elevated_or_direct(
    installer_path: &Path,
    params: &str,
) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if crate::desktop_host::is_process_elevated() {
        let mut cmd = std::process::Command::new(installer_path);
        cmd.creation_flags(CREATE_NO_WINDOW);
        for tok in params.split_whitespace() {
            cmd.arg(tok);
        }
        return cmd.spawn().is_ok();
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteW(
            hwnd: *mut std::ffi::c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = installer_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let args: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            if params.is_empty() {
                std::ptr::null()
            } else {
                args.as_ptr()
            },
            std::ptr::null(),
            0,
        ) > 32
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn run_elevated_windows_helper_and_wait(
    exe_path: &Path,
    params: &str,
) -> Result<(), String> {
    run_elevated_windows_helper_and_wait_with_timeout(exe_path, params, 25_000)
}

#[cfg(target_os = "windows")]
pub fn run_elevated_windows_helper_and_wait_with_timeout(
    exe_path: &Path,
    params: &str,
    timeout_ms: u32,
) -> Result<(), String> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};

    #[repr(C)]
    #[allow(non_snake_case)]
    struct ShellExecuteInfoW {
        cbSize: u32,
        fMask: u32,
        hwnd: *mut std::ffi::c_void,
        lpVerb: *const u16,
        lpFile: *const u16,
        lpParameters: *const u16,
        lpDirectory: *const u16,
        nShow: i32,
        hInstApp: *mut std::ffi::c_void,
        lpIDList: *mut std::ffi::c_void,
        lpClass: *const u16,
        hkeyClass: *mut std::ffi::c_void,
        dwHotKey: u32,
        hIcon: *mut std::ffi::c_void,
        hProcess: *mut std::ffi::c_void,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn ShellExecuteExW(p_exec_info: *mut ShellExecuteInfoW) -> i32;
    }

    const SEE_MASK_NOCLOSEPROCESS: u32 = 0x0000_0040;
    const SEE_MASK_NOASYNC: u32 = 0x0000_0100;

    let verb: Vec<u16> = "runas\0".encode_utf16().collect();
    let file: Vec<u16> = exe_path
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let args: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();

    let mut sei = ShellExecuteInfoW {
        cbSize: std::mem::size_of::<ShellExecuteInfoW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: std::ptr::null_mut(),
        lpVerb: verb.as_ptr(),
        lpFile: file.as_ptr(),
        lpParameters: args.as_ptr(),
        lpDirectory: std::ptr::null(),
        nShow: 1, // SW_SHOWNORMAL (windows_subsystem = "windows", no visible flash)
        hInstApp: std::ptr::null_mut(),
        lpIDList: std::ptr::null_mut(),
        lpClass: std::ptr::null(),
        hkeyClass: std::ptr::null_mut(),
        dwHotKey: 0,
        hIcon: std::ptr::null_mut(),
        hProcess: std::ptr::null_mut(),
    };

    let launched = unsafe { ShellExecuteExW(&mut sei) };
    if launched == 0 || sei.hProcess.is_null() {
        return Err("需要管理员权限以完成程序替换（UAC 授权被取消或失败）".into());
    }
    let proc_handle = HANDLE(sei.hProcess);
    let wait_rc = unsafe { WaitForSingleObject(proc_handle, timeout_ms) };
    let mut exit_code: u32 = 1;
    unsafe {
        if wait_rc == WAIT_OBJECT_0 {
            let _ = GetExitCodeProcess(proc_handle, &mut exit_code);
        }
        let _ = CloseHandle(proc_handle);
    }
    if wait_rc != WAIT_OBJECT_0 || exit_code != 0 {
        return Err(format!("提权应用核心补丁失败 (exit={exit_code})"));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn swap_windows_core_exe_with_service_refresh(
    staged_source_exe: &Path,
    target_exe: &Path,
    new_version: &str,
    old_version_for_system_backup: Option<&str>,
) -> Result<(), std::io::Error> {
    let clean_target_str =
        crate::autostart::normalize_windows_exe_path(&target_exe.to_string_lossy());
    let clean_target_exe = PathBuf::from(&clean_target_str);
    let clean_staged_str =
        crate::autostart::normalize_windows_exe_path(&staged_source_exe.to_string_lossy());
    let clean_staged_exe = PathBuf::from(&clean_staged_str);

    let exe_dir = clean_target_exe.parent().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing exe parent dir")
    })?;
    let dir_staging = exe_dir.join("kuku-remote-app.staging.tmp");
    let old_exe = exe_dir.join("kuku-remote-app.old.exe");

    // Copy into target_dir so the new binary cleanly inherits Program Files NTFS ACLs!
    fs::copy(&clean_staged_exe, &dir_staging)?;

    let svc_status = crate::win_service::get_windows_prelogin_status();
    if svc_status.service_running {
        let _ = crate::win_service::stop_and_wait_windows_service_stopped(2_500);
    }

    let _ = fs::remove_file(&old_exe);
    if let Err(e) = fs::rename(&clean_target_exe, &old_exe) {
        let _ = fs::remove_file(&dir_staging);
        if svc_status.service_running {
            let _ = crate::win_service::start_and_wait_windows_service_running(0);
        }
        return Err(e);
    }
    if let Err(e) = fs::rename(&dir_staging, &clean_target_exe) {
        let _ = fs::rename(&old_exe, &clean_target_exe);
        if svc_status.service_running {
            let _ = crate::win_service::start_and_wait_windows_service_running(0);
        }
        return Err(e);
    }

    if svc_status.service_installed {
        crate::win_service::archive_windows_system_rollback_backup_and_stamp(
            &old_exe,
            old_version_for_system_backup,
            new_version,
            &clean_target_str,
        );
        // Trigger StartServiceW without blocking the offline relaunch critical path for 3.5s.
        let _ = crate::win_service::start_and_wait_windows_service_running(0);
    }
    Ok(())
}

/// Entry point for elevated `--apply-windows-core-ota <staged_exe> <target_exe> <version> [old_version]`.
#[cfg(target_os = "windows")]
pub fn run_elevated_windows_core_ota_helper(
    staged_exe: &Path,
    target_exe: &Path,
    new_version: &str,
    old_version: Option<&str>,
) -> i32 {
    if crate::win_service::verify_windows_pe64_file(staged_exe).is_err() {
        return 2;
    }
    match swap_windows_core_exe_with_service_refresh(
        staged_exe,
        target_exe,
        new_version,
        old_version,
    ) {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn broadcast_agent_handoff(
    state: &crate::RemoteAppState,
    new_version: &str,
    estimated_ms: u32,
) -> bool {
    #[cfg(feature = "role-agent")]
    {
        if !state.agent_backend.has_active_controller_sessions() {
            return false;
        }
        let mut preferred_endpoints = state.agent_backend.lan_addrs_if_listening();
        if preferred_endpoints.is_empty() {
            let bound_port = state.agent_backend.krp_port();
            let port = if bound_port > 0 {
                bound_port
            } else {
                kuku_proto::DEFAULT_KRP_PORT
            };
            preferred_endpoints = kuku_remote::detect_local_lan_ips(port);
        }
        let clean_ver = new_version.trim().trim_start_matches(['v', 'V']);
        matches!(
            state.agent_backend.prepare_and_broadcast_handoff(
                clean_ver,
                estimated_ms,
                preferred_endpoints,
            ),
            Ok(notified) if notified > 0
        )
    }
    #[cfg(not(feature = "role-agent"))]
    {
        let _ = (state, new_version, estimated_ms);
        false
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub fn stop_state_network_handles(state: &crate::RemoteAppState) {
    #[cfg(feature = "role-agent")]
    state.agent_backend.stop_lan_listener();
    state.shutdown_cloud();
    if let Ok(mut sh) = state.standby_sh_shutdown.lock()
        && let Some(prev) = sh.take()
    {
        let _ = prev.send(true);
    }
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn prepare_core_patch_handoff_before_spawn(
    ui: &dyn crate::ui_port::UiPort,
    new_version: &str,
    estimated_ms: u32,
) -> bool {
    let handoff_broadcast = ui.broadcast_ota_handoff(new_version, estimated_ms);
    if handoff_broadcast {
        std::thread::sleep(std::time::Duration::from_millis(120));
    }
    ui.stop_host_network_handles();
    handoff_broadcast
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
pub async fn prepare_pre_installer_handoff(
    ui: &dyn crate::ui_port::UiPort,
    new_version: &str,
    estimated_ms: u32,
) {
    let handoff_broadcast = ui.broadcast_ota_handoff(new_version, estimated_ms);
    if handoff_broadcast {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
    }
    ui.stop_host_network_handles();
}

#[cfg(any(target_os = "windows", test))]
fn windows_core_ota_staged_payload_path(data_dir: &Path, new_version: &str) -> std::path::PathBuf {
    data_dir
        .join("updates")
        .join(format!("kuku-remote-app-core-{new_version}.staging.bin"))
}

#[cfg(any(target_os = "windows", test))]
fn select_windows_core_ota_elevated_helper_exe(
    current_exe: &Path,
    target_exe: &Path,
) -> std::path::PathBuf {
    if !current_exe.as_os_str().is_empty() {
        current_exe.to_path_buf()
    } else {
        target_exe.to_path_buf()
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_core_patch_in_place(
    ui: &dyn crate::ui_port::UiPort,
    data_dir: &Path,
    saved_gz_path: &Path,
    new_version: &str,
    allow_rollback: bool,
    artifact: &kuku_proto::SignedClientOtaArtifact,
) -> Result<(), String> {
    use std::io::{ErrorKind, Write as _};

    let cur_exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序路径: {e}"))?;
    let old_ver = kuku_proto::native_build_version();
    let backup_exec = crate::ota_rollback::archive_core_backup_and_record_tx(
        data_dir,
        &old_ver,
        new_version,
        &cur_exe,
        allow_rollback,
    )?;

    // Plan B fast path: when running as a non-admin user with `KuKuRemoteService` available,
    // send the signed `.pkg` descriptor to Session-0 SYSTEM service so it performs TOCTOU-isolated
    // Ed25519 + SHA-256 verification and atomic replacement with 0 UAC prompts and 0 `%APPDATA%`
    // executable launches. Only fall back to UAC if the service is absent/older/unauthorized;
    // NEVER fall back on cryptographic, downgrade, hash, or reparse-point failures.
    let mut applied_via_service = false;
    if !crate::desktop_host::is_process_elevated()
        && crate::win_service::is_windows_service_privilege_bridge_ready()
    {
        match crate::win_service::request_apply_signed_core_ota_via_service(artifact, saved_gz_path)
        {
            Ok(()) => {
                applied_via_service = true;
            }
            Err(err)
                if crate::win_service::should_fallback_to_uac_after_service_core_ota_error(
                    &err,
                ) =>
            {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "ota.core",
                    &format!(
                        "KuKuRemoteService unattended core OTA unavailable ({err}); falling back to UAC"
                    ),
                );
            }
            Err(err) => {
                crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
                return Err(format!("系统服务校验或应用核心更新失败: {err}"));
            }
        }
    }

    if !applied_via_service {
        let user_staged_payload = windows_core_ota_staged_payload_path(data_dir, new_version);
        if let Some(parent) = user_staged_payload.parent() {
            let _ = fs::create_dir_all(parent);
        }

        {
            use std::io::Read as _;
            let gz_file =
                fs::File::open(saved_gz_path).map_err(|e| format!("读取核心补丁失败: {e}"))?;
            let mut gz = flate2::read::GzDecoder::new(std::io::BufReader::with_capacity(
                256 * 1024,
                gz_file,
            ))
            .take(128 * 1024 * 1024);
            let out_file = fs::File::create(&user_staged_payload)
                .map_err(|e| format!("创建更新暂存文件失败: {e}"))?;
            let mut writer = std::io::BufWriter::with_capacity(256 * 1024, out_file);
            let written = std::io::copy(&mut gz, &mut writer).map_err(|e| {
                let _ = fs::remove_file(&user_staged_payload);
                crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
                format!("解压 Windows 核心补丁失败: {e}")
            })?;
            writer.flush().map_err(|e| {
                let _ = fs::remove_file(&user_staged_payload);
                crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
                format!("刷新 Windows 核心补丁文件失败: {e}")
            })?;
            if written < 512 * 1024 {
                let _ = fs::remove_file(&user_staged_payload);
                crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
                return Err("Windows 核心补丁体积异常过小".into());
            }
        }
        if let Err(err) = crate::win_service::verify_windows_pe64_file(&user_staged_payload) {
            let _ = fs::remove_file(&user_staged_payload);
            crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
            return Err(format!("Windows 核心补丁 PE64 可执行文件头校验失败: {err}"));
        }

        match swap_windows_core_exe_with_service_refresh(
            &user_staged_payload,
            &cur_exe,
            new_version,
            Some(&old_ver),
        ) {
            Ok(()) => {}
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                let params = format!(
                    "--apply-windows-core-ota \"{}\" \"{}\" \"{}\" \"{}\"",
                    user_staged_payload.display(),
                    cur_exe.display(),
                    new_version,
                    old_ver
                );
                let helper_exe = select_windows_core_ota_elevated_helper_exe(&cur_exe, &cur_exe);
                if let Err(uac_err) = run_elevated_windows_helper_and_wait(&helper_exe, &params) {
                    crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
                    let _ = fs::remove_file(&user_staged_payload);
                    return Err(uac_err);
                }
            }
            Err(err) => {
                crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
                let _ = fs::remove_file(&user_staged_payload);
                return Err(format!("替换新版核心程序失败: {err}"));
            }
        }
        let _ = fs::remove_file(&user_staged_payload);
    }

    if applied_via_service || crate::win_service::get_windows_prelogin_status().service_installed {
        crate::ota_rollback::mark_system_service_backup_ready(data_dir, new_version);
    }

    let _ = fs::remove_file(saved_gz_path);
    emit_app_update_progress(
        Some(ui),
        "done",
        new_version,
        100,
        100,
        0,
        "更新完成，正在自动重启...",
    );
    let handoff_active = prepare_core_patch_handoff_before_spawn(ui, new_version, 1200);
    crate::thread_guard::execute_global_ordered_shutdown(400);
    ui.mark_quitting();
    kuku_proto::mark_clean_process_exit(data_dir);
    crate::desktop_host::restore_all_display_resolutions();
    crate::desktop_host::release_single_instance_mutex();
    ui.close_or_destroy_all_windows();
    // Relaunch directly from the current user-session process so the new version opens immediately
    // with the user's normal desktop token (zero extra icon clicks or elevated-session quirks).
    let mut cmd = std::process::Command::new(&cur_exe);
    cmd.arg("--ota-relaunch");
    if handoff_active {
        cmd.arg("--handoff");
    }
    let child_pid = cmd.spawn().map(|c| c.id()).unwrap_or(0);
    crate::ota_rollback::spawn_known_good_boot_guardian(&backup_exec, child_pid, data_dir);
    ui.request_exit(0);
    Ok(())
}

/// Validates that a macOS Mach-O executable header (`MH_MAGIC_64` or Universal `FAT_MAGIC` / `FAT_MAGIC_64`)
/// contains a slice runnable on `expected_arch` (`"x86_64"` or `"aarch64"`), preventing cross-architecture
/// CorePatch packages from ever overwriting `/Applications/KuKu Remote.app`.
#[cfg(any(target_os = "macos", test))]
fn verify_macho_header_for_arch(hdr: &[u8], expected_arch: &str) -> Result<(), String> {
    const CPU_TYPE_X86_64: u32 = 0x0100_0007;
    const CPU_TYPE_ARM64: u32 = 0x0100_000C;

    let want_cpu = match expected_arch {
        "x86_64" => CPU_TYPE_X86_64,
        "aarch64" | "arm64" => CPU_TYPE_ARM64,
        other => return Err(format!("不支持的 macOS 目标架构校验: {other}")),
    };
    if hdr.len() < 8 {
        return Err("macOS 更新包主程序文件头不完整".into());
    }
    let magic_be = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);
    let magic_le = u32::from_le_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]);

    // Thin 64-bit Mach-O (`MH_MAGIC_64` little-endian `0xFEEDFACF`)
    if magic_le == 0xFEED_FACF {
        let cpu = u32::from_le_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]);
        if cpu == want_cpu {
            return Ok(());
        }
        return Err(format!(
            "macOS 更新包 CPU 架构不匹配（当前需要 {expected_arch}，包内 cputype=0x{cpu:08x}），已拦截替换"
        ));
    }

    // Universal Fat Mach-O (`FAT_MAGIC = 0xCAFEBABE`, 20-byte `fat_arch`; `FAT_MAGIC_64 = 0xCAFEBABF`, 32-byte `fat_arch_64`)
    if magic_be == 0xCAFE_BABE || magic_be == 0xCAFE_BABF {
        let nfat = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
        let stride = if magic_be == 0xCAFE_BABF { 32usize } else { 20usize };
        if nfat == 0 || nfat > 16 || hdr.len() < 8 + nfat * stride {
            return Err("macOS Universal 二进制架构表无效或不完整".into());
        }
        for idx in 0..nfat {
            let off = 8 + idx * stride;
            let cpu = u32::from_be_bytes([hdr[off], hdr[off + 1], hdr[off + 2], hdr[off + 3]]);
            if cpu == want_cpu {
                return Ok(());
            }
        }
        return Err(format!(
            "macOS Universal 更新包未包含当前 {expected_arch} 架构切片，已拦截替换"
        ));
    }

    Err("macOS 更新包主程序不是有效的 64 位 Mach-O 可执行文件".into())
}

#[cfg(target_os = "macos")]
pub(crate) fn verify_macho_file_matches_current_arch(bin_path: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut f = fs::File::open(bin_path)
        .map_err(|e| format!("读取新版 macOS 主程序架构头失败: {e}"))?;
    let mut buf = [0u8; 520];
    let n = f
        .read(&mut buf)
        .map_err(|e| format!("读取新版 macOS 主程序头部字节失败: {e}"))?;
    verify_macho_header_for_arch(&buf[..n], std::env::consts::ARCH)
}

#[cfg(target_os = "macos")]
pub(crate) fn verify_macos_app_codesign(app_path: &Path, bin_path: &Path) -> Result<(), String> {
    // Fast offline Mach-O CodeDirectory verification (`<30ms`, 0 `ocsp.apple.com` network stall!):
    // `.app.tar.gz` has ALREADY passed air-gapped Ed25519 (`OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX`) +
    // SHA-256 verification; `--verify --no-strict` checks the signed binary locally before swap.
    let verify_out = std::process::Command::new("/usr/bin/codesign")
        .args(["--verify", "--no-strict"])
        .arg(bin_path)
        .output()
        .map_err(|e| format!("执行 codesign 签名校验失败: {e}"))?;
    if !verify_out.status.success() {
        return Err(
            "KuKu Remote.app 代码签名校验未通过，已拒绝替换以保护录屏与辅助功能权限".into(),
        );
    }
    let info_out = std::process::Command::new("/usr/bin/codesign")
        .args(["-dvvv"])
        .arg(app_path)
        .output()
        .map_err(|e| format!("读取应用签名标识失败: {e}"))?;
    let cs_meta = format!(
        "{}\n{}",
        String::from_utf8_lossy(&info_out.stdout),
        String::from_utf8_lossy(&info_out.stderr)
    );
    if cs_meta.contains("Signature=adhoc") {
        return Err(
            "KuKu Remote.app 为临时签名 (ad-hoc)，已拦截替换以保护录屏与辅助功能权限".into(),
        );
    }
    if !cs_meta.contains("Identifier=com.kukuvm.remote")
        || cs_meta.contains("Info.plist=not bound")
        || cs_meta.contains("linker-signed")
    {
        return Err("KuKu Remote.app 签名 Identifier 不匹配，已拦截替换".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn apply_macos_core_patch_in_place(
    ui: &dyn crate::ui_port::UiPort,
    data_dir: &Path,
    saved_tar_gz: &Path,
    new_version: &str,
    allow_rollback: bool,
) -> Result<(), String> {
    let cur_exe = std::env::current_exe().map_err(|e| format!("无法定位当前程序路径: {e}"))?;
    // Expected layout: `/Applications/KuKu Remote.app/Contents/MacOS/kuku-remote-app`
    let app_bundle = cur_exe
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .filter(|b| b.extension().and_then(|e| e.to_str()) == Some("app"))
        .ok_or_else(|| "当前未从标准 macOS .app 包启动，请使用完整安装包升级".to_owned())?
        .to_path_buf();
    let apps_parent = app_bundle
        .parent()
        .ok_or_else(|| "无法定位 .app 父目录".to_owned())?;

    let stage_dir = apps_parent.join(format!(".kuku-remote-ota-stage-{}", uuid::Uuid::new_v4()));
    fs::create_dir_all(&stage_dir)
        .map_err(|e| format!("无法在应用程序目录创建更新暂存区: {e}"))?;

    let tar_status = std::process::Command::new("/usr/bin/tar")
        .args(["-xzf"])
        .arg(saved_tar_gz)
        .arg("-C")
        .arg(&stage_dir)
        .status()
        .map_err(|e| {
            let _ = fs::remove_dir_all(&stage_dir);
            format!("解压 macOS 更新包失败: {e}")
        })?;
    if !tar_status.success() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("macOS 更新包 tar 解压校验失败".into());
    }

    let staged_app = stage_dir.join("KuKu Remote.app");
    let staged_bin = staged_app
        .join("Contents")
        .join("MacOS")
        .join("kuku-remote-app");
    if !staged_app.is_dir() || !staged_bin.is_file() {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err("macOS 更新包内未找到有效的 KuKu Remote.app".into());
    }
    if let Err(arch_err) = verify_macho_file_matches_current_arch(&staged_bin) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(arch_err);
    }
    if let Err(cs_err) = verify_macos_app_codesign(&staged_app, &staged_bin) {
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(cs_err);
    }

    let old_ver = kuku_proto::native_build_version();
    let backup_exec = crate::ota_rollback::archive_core_backup_and_record_tx(
        data_dir,
        &old_ver,
        new_version,
        &app_bundle,
        allow_rollback,
    )
    .inspect_err(|_| {
        let _ = fs::remove_dir_all(&stage_dir);
    })?;

    let backup_app = apps_parent.join(".KuKu-Remote-backup.app");
    let _ = fs::remove_dir_all(&backup_app);
    fs::rename(&app_bundle, &backup_app).map_err(|e| {
        crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
        let _ = fs::remove_dir_all(&stage_dir);
        format!("备份旧版 KuKu Remote.app 失败: {e}")
    })?;
    if let Err(e) = fs::rename(&staged_app, &app_bundle) {
        let _ = fs::rename(&backup_app, &app_bundle);
        crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
        let _ = fs::remove_dir_all(&stage_dir);
        return Err(format!("替换新版 KuKu Remote.app 失败: {e}"));
    }
    let _ = fs::remove_dir_all(&backup_app);
    let _ = fs::remove_dir_all(&stage_dir);
    let _ = fs::remove_file(saved_tar_gz);

    emit_app_update_progress(
        Some(ui),
        "done",
        new_version,
        100,
        100,
        0,
        "更新完成，正在自动重启...",
    );
    let handoff_active = prepare_core_patch_handoff_before_spawn(ui, new_version, 1200);
    crate::thread_guard::execute_global_ordered_shutdown(400);
    ui.mark_quitting();
    kuku_proto::mark_clean_process_exit(data_dir);
    crate::desktop_host::restore_all_display_resolutions();
    crate::desktop_host::release_single_instance_mutex();
    let mut cmd = std::process::Command::new("/usr/bin/open");
    cmd.args(["-n"])
        .arg(&app_bundle)
        .args(["--args", "--ota-relaunch"]);
    if handoff_active {
        cmd.arg("--handoff");
    }
    let _ = cmd.spawn();
    // On macOS, `/usr/bin/open` exits immediately with 0 after handing off to LaunchServices;
    // pass `0` so Known-Good Boot Guardian tracks `state.active_boot_pid` written in Phase 0.
    crate::ota_rollback::spawn_known_good_boot_guardian(&backup_exec, 0, data_dir);
    ui.request_exit(0);
    Ok(())
}

/// Validates that a Linux 64-bit little-endian ELF executable header (`\x7fELF`, `ELFCLASS64`,
/// `ELFDATA2LSB`) matches `expected_arch` (`e_machine = 62` for `x86_64`, `183` for `aarch64`),
/// preventing cross-architecture CorePatch packages from overwriting the running binary.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn verify_elf_header(hdr: &[u8], expected_arch: &str) -> Result<(), String> {
    const ELFCLASS64: u8 = 2;
    const ELFDATA2LSB: u8 = 1;
    const EM_X86_64: u16 = 62;
    const EM_AARCH64: u16 = 183;

    let want_machine = match expected_arch {
        "x86_64" => EM_X86_64,
        "aarch64" | "arm64" => EM_AARCH64,
        other => return Err(format!("不支持的 Linux 目标架构校验: {other}")),
    };
    if hdr.len() < 20 {
        return Err("Linux 核心补丁 ELF 文件头不完整".into());
    }
    if &hdr[0..4] != b"\x7fELF" {
        return Err("Linux 核心补丁不是有效的 ELF 可执行文件".into());
    }
    if hdr[4] != ELFCLASS64 {
        return Err(format!(
            "Linux 核心补丁不是 64 位 ELF 可执行文件 (EI_CLASS={})",
            hdr[4]
        ));
    }
    if hdr[5] != ELFDATA2LSB {
        return Err(format!(
            "Linux 核心补丁不是小端序 ELF 可执行文件 (EI_DATA={})",
            hdr[5]
        ));
    }
    let e_machine = u16::from_le_bytes([hdr[18], hdr[19]]);
    if e_machine != want_machine {
        return Err(format!(
            "Linux 更新包 CPU 架构不匹配（当前需要 {expected_arch}，e_machine={e_machine}），已拦截替换"
        ));
    }
    Ok(())
}

#[cfg(any(all(target_os = "linux", feature = "cloud"), test))]
pub(crate) fn build_linux_deb_pkexec_args(deb_path: &Path) -> Vec<std::ffi::OsString> {
    vec![
        "/bin/sh".into(),
        "-e".into(),
        "-c".into(),
        r#"dpkg -i -- "$1" || { apt-get install -f -y && dpkg -i -- "$1"; }"#.into(),
        "_".into(),
        deb_path.as_os_str().to_os_string(),
    ]
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn build_linux_binary_install_pkexec_args(
    staged_bin: &Path,
    target_bin: &Path,
) -> Vec<std::ffi::OsString> {
    vec![
        "/bin/sh".into(),
        "-e".into(),
        "-c".into(),
        r#"tmp="${2}.kuku-stage.$$"; cleanup() { rm -f -- "$tmp"; }; trap cleanup EXIT INT TERM HUP; install -m 0755 -- "$1" "$tmp" && mv -f -- "$tmp" "$2""#.into(),
        "_".into(),
        staged_bin.as_os_str().to_os_string(),
        target_bin.as_os_str().to_os_string(),
    ]
}

#[cfg(target_os = "linux")]
fn run_pkexec_and_capture_err(
    args: &[std::ffi::OsString],
    cancel_msg: &str,
    fail_prefix: &str,
) -> Result<(), String> {
    let out = std::process::Command::new("pkexec")
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!("{fail_prefix}: 未找到 pkexec 提权工具，请使用管理员权限手动完成安装")
            } else {
                format!("{fail_prefix}: 无法启动 pkexec ({e})")
            }
        })?;
    if out.status.success() {
        return Ok(());
    }
    let code = out.status.code().unwrap_or(-1);
    if code == 126 || code == 127 {
        return Err(cancel_msg.to_owned());
    }
    let stderr_tail = String::from_utf8_lossy(&out.stderr);
    let stderr_trimmed = stderr_tail.trim();
    let detail = if stderr_trimmed.is_empty() {
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    } else {
        stderr_trimmed.to_owned()
    };
    let tail: String = detail
        .chars()
        .rev()
        .take(360)
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if tail.is_empty() {
        Err(format!("{fail_prefix} (exit={code})"))
    } else {
        Err(format!("{fail_prefix} (exit={code}): {tail}"))
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn install_linux_staged_binary_with_pkexec_fallback(
    source_bin: &Path,
    target_bin: &Path,
) -> Result<(), String> {
    use std::io::ErrorKind;
    use std::os::unix::fs::PermissionsExt;

    let bin_dir = target_bin
        .parent()
        .ok_or_else(|| "无法解析目标可执行文件所在目录".to_owned())?;
    let dir_staging = bin_dir.join(format!(".kuku-remote-stage-{}", uuid::Uuid::new_v4()));
    let mut stage_guard = TempFileGuard::new(dir_staging.clone());
    let direct_res: Result<(), std::io::Error> = (|| {
        let mut src_f = fs::File::open(source_bin)?;
        let mut dst_f = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&dir_staging)?;
        std::io::copy(&mut src_f, &mut dst_f)?;
        dst_f.sync_data()?;
        let mut perms = dst_f.metadata()?.permissions();
        perms.set_mode(0o755);
        dst_f.set_permissions(perms)?;
        drop(dst_f);
        fs::rename(&dir_staging, target_bin)?;
        Ok(())
    })();

    let direct_err = match direct_res {
        Ok(()) => {
            stage_guard.disarm();
            return Ok(());
        }
        Err(e) => {
            drop(stage_guard);
            e
        }
    };

    if direct_err.kind() != ErrorKind::PermissionDenied {
        return Err(format!("原子替换 Linux 二进制失败: {direct_err}"));
    }

    let args = build_linux_binary_install_pkexec_args(source_bin, target_bin);
    run_pkexec_and_capture_err(
        &args,
        "已取消系统管理员授权（polkit），无法替换只读目录中的程序文件",
        "提权替换 Linux 程序文件失败",
    )
}

#[cfg(all(target_os = "linux", feature = "cloud"))]
fn resolve_linux_relaunch_exe() -> Option<PathBuf> {
    if let Ok(appimage) = std::env::var("APPIMAGE") {
        let p = PathBuf::from(appimage);
        if p.is_file() {
            return Some(p);
        }
    }
    std::env::current_exe().ok().map(|p| {
        let s = p.to_string_lossy();
        if let Some(stripped) = s.strip_suffix(" (deleted)") {
            PathBuf::from(stripped)
        } else {
            p
        }
    })
}

#[cfg(all(target_os = "linux", feature = "cloud"))]
fn relaunch_linux_user_session_and_exit(
    ui: &dyn crate::ui_port::UiPort,
    data_dir: &Path,
    relaunch_exe: Option<&Path>,
    handoff_active: bool,
) {
    crate::thread_guard::execute_global_ordered_shutdown(400);
    ui.mark_quitting();
    kuku_proto::mark_clean_process_exit(data_dir);
    crate::desktop_host::restore_all_display_resolutions();
    crate::desktop_host::release_single_instance_mutex();
    if let Some(exe) = relaunch_exe {
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--ota-relaunch");
        if handoff_active {
            cmd.arg("--handoff");
        }
        let _ = cmd.spawn();
    }
    ui.request_exit(0);
}

#[cfg(all(target_os = "linux", feature = "cloud"))]
pub(crate) async fn install_linux_tier3_package(
    ui: &dyn crate::ui_port::UiPort,
    data_dir: &Path,
    saved: &Path,
    latest_version: &str,
) -> Result<String, String> {
    use std::os::unix::fs::PermissionsExt;

    let lower_name = saved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let relaunch_exe = resolve_linux_relaunch_exe();

    if lower_name.ends_with(".deb") {
        if !saved.is_file() {
            return Err(format!("下载的 .deb 更新包不存在: {}", saved.display()));
        }
        let saved_len = fs::metadata(saved).map(|m| m.len()).unwrap_or(0);
        emit_app_update_progress(
            Some(ui),
            "applying",
            latest_version,
            saved_len,
            saved_len,
            0,
            "正在请求系统授权安装 .deb 更新包...",
        );
        let deb_path = saved.to_path_buf();
        let install_res = tokio::task::spawn_blocking(move || {
            let args = build_linux_deb_pkexec_args(&deb_path);
            run_pkexec_and_capture_err(
                &args,
                "已取消系统管理员授权（polkit），无法安装 .deb 更新包",
                "安装 .deb 更新包失败",
            )
        })
        .await
        .map_err(|e| format!("安装 .deb 更新包任务异常: {e}"))?;
        if let Err(msg) = install_res {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "ota.linux_deb_install_failed",
                &msg,
            );
            emit_app_update_progress(Some(ui), "error", latest_version, 0, 0, 0, &msg);
            return Err(msg);
        }
        // Only handoff and tear down host networking AFTER pkexec authorization & dpkg succeed,
        // so cancelling polkit keeps the host daemon and remote connections alive.
        prepare_pre_installer_handoff(ui, latest_version, 4_500).await;
        emit_app_update_progress(
            Some(ui),
            "handoff_ready",
            latest_version,
            saved_len.max(100),
            saved_len.max(100),
            0,
            "更新安装完成，正在自动重启...",
        );
        relaunch_linux_user_session_and_exit(ui, data_dir, relaunch_exe.as_deref(), true);
        return Ok(format!("installer_deb:{}", saved.to_string_lossy()));
    }

    if lower_name.ends_with(".appimage") {
        if !saved.is_file() {
            return Err(format!("下载的 AppImage 更新包不存在: {}", saved.display()));
        }
        if let Ok(meta) = fs::metadata(saved) {
            let mut perms = meta.permissions();
            perms.set_mode(0o755);
            let _ = fs::set_permissions(saved, perms);
        }
        let target_appimage = std::env::var("APPIMAGE")
            .ok()
            .map(PathBuf::from)
            .filter(|p| p.is_file());
        if let Some(target_bin) = target_appimage {
            let saved_len = fs::metadata(saved).map(|m| m.len()).unwrap_or(0);
            emit_app_update_progress(
                Some(ui),
                "applying",
                latest_version,
                saved_len,
                saved_len,
                0,
                "正在替换 AppImage 更新包...",
            );
            let src = saved.to_path_buf();
            let dst = target_bin.clone();
            let swap_res = tokio::task::spawn_blocking(move || {
                install_linux_staged_binary_with_pkexec_fallback(&src, &dst)
            })
            .await
            .map_err(|e| format!("替换 AppImage 任务异常: {e}"))?;
            if let Err(msg) = swap_res {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "ota.linux_appimage_swap_failed",
                    &msg,
                );
                emit_app_update_progress(Some(ui), "error", latest_version, 0, 0, 0, &msg);
                return Err(msg);
            }
            let _ = fs::remove_file(saved);
            prepare_pre_installer_handoff(ui, latest_version, 4_500).await;
            emit_app_update_progress(
                Some(ui),
                "handoff_ready",
                latest_version,
                saved_len.max(100),
                saved_len.max(100),
                0,
                "更新完成，正在自动重启...",
            );
            relaunch_linux_user_session_and_exit(ui, data_dir, Some(&target_bin), true);
            return Ok(format!("installer_appimage:{}", target_bin.to_string_lossy()));
        }
        prepare_pre_installer_handoff(ui, latest_version, 4_500).await;
        emit_app_update_progress(
            Some(ui),
            "handoff_ready",
            latest_version,
            100,
            100,
            0,
            "新版 AppImage 已就绪，正在启动新版本...",
        );
        relaunch_linux_user_session_and_exit(ui, data_dir, Some(saved), true);
        return Ok(format!("installer_appimage:{}", saved.to_string_lossy()));
    }

    let msg = format!(
        "不支持自动安装的 Linux 更新包格式（请手动安装）: {}",
        saved.display()
    );
    emit_app_update_progress(Some(ui), "error", latest_version, 0, 0, 0, &msg);
    Err(msg)
}

#[cfg(target_os = "linux")]
fn apply_linux_core_patch_in_place(
    ui: &dyn crate::ui_port::UiPort,
    data_dir: &Path,
    saved_gz_path: &Path,
    new_version: &str,
    allow_rollback: bool,
) -> Result<(), String> {
    use std::io::{Read as _, Write as _};
    use std::os::unix::fs::PermissionsExt;

    if !crate::ops::is_linux_core_patch_eligible(crate::ops::detect_linux_install_kind()) {
        return Err("Linux .deb 软件包安装不支持核心静默补丁，请通过 .deb 安装包升级".into());
    }

    let target_bin = std::env::var("APPIMAGE")
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_file())
        .or_else(|| std::env::current_exe().ok())
        .ok_or_else(|| "无法定位当前 Linux 可执行文件".to_owned())?;

    let updates_dir = data_dir.join("updates");
    fs::create_dir_all(&updates_dir)
        .map_err(|e| format!("无法创建用户更新暂存目录: {e}"))?;
    let staging = updates_dir.join(format!(".kuku-remote-stage-{}", uuid::Uuid::new_v4()));
    let _staging_guard = TempFileGuard::new(staging.clone());
    {
        let gz_file =
            fs::File::open(saved_gz_path).map_err(|e| format!("读取 Linux 核心补丁失败: {e}"))?;
        let mut gz = flate2::read::GzDecoder::new(std::io::BufReader::with_capacity(
            256 * 1024,
            gz_file,
        ))
        .take(128 * 1024 * 1024);
        let out_file = fs::File::create(&staging)
            .map_err(|e| format!("创建 Linux 更新暂存文件失败: {e}"))?;
        let mut writer = std::io::BufWriter::with_capacity(256 * 1024, out_file);
        let written = std::io::copy(&mut gz, &mut writer)
            .map_err(|e| format!("解压 Linux 核心补丁失败: {e}"))?;
        writer
            .flush()
            .and_then(|()| writer.get_ref().sync_data())
            .map_err(|e| format!("刷新 Linux 核心补丁文件失败: {e}"))?;
        if written < 64 * 1024 {
            return Err("Linux 核心补丁体积异常过小".into());
        }
    }
    {
        let mut hdr = [0u8; 20];
        let mut verify_f =
            fs::File::open(&staging).map_err(|e| format!("校验 Linux 暂存文件失败: {e}"))?;
        if verify_f.read_exact(&mut hdr).is_err() {
            return Err("Linux 核心补丁 ELF 文件头校验失败".into());
        }
        verify_elf_header(&hdr, std::env::consts::ARCH)?;
    }

    let old_ver = kuku_proto::native_build_version();
    let backup_exec = crate::ota_rollback::archive_core_backup_and_record_tx(
        data_dir,
        &old_ver,
        new_version,
        &target_bin,
        allow_rollback,
    )?;

    if let Ok(meta) = fs::metadata(&staging) {
        let mut perms = meta.permissions();
        perms.set_mode(0o755);
        let _ = fs::set_permissions(&staging, perms);
    }
    if let Err(e) = install_linux_staged_binary_with_pkexec_fallback(&staging, &target_bin) {
        crate::ota_rollback::clear_uncommitted_core_tx(data_dir, new_version);
        return Err(e);
    }
    drop(_staging_guard);
    let _ = fs::remove_file(saved_gz_path);

    emit_app_update_progress(
        Some(ui),
        "done",
        new_version,
        100,
        100,
        0,
        "更新完成，正在自动重启...",
    );
    let handoff_active = prepare_core_patch_handoff_before_spawn(ui, new_version, 1200);
    crate::thread_guard::execute_global_ordered_shutdown(400);
    ui.mark_quitting();
    kuku_proto::mark_clean_process_exit(data_dir);
    crate::desktop_host::restore_all_display_resolutions();
    crate::desktop_host::release_single_instance_mutex();
    let mut cmd = std::process::Command::new(&target_bin);
    cmd.arg("--ota-relaunch");
    if handoff_active {
        cmd.arg("--handoff");
    }
    let child_pid = cmd.spawn().map(|c| c.id()).unwrap_or(0);
    crate::ota_rollback::spawn_known_good_boot_guardian(&backup_exec, child_pid, data_dir);
    ui.request_exit(0);
    Ok(())
}

/// Resolves the active update channel (`"stable"` or `"dev"`) for OTA checks on this device.
/// Store / non-split-OTA builds stay locked to `"stable"` per `docs/38` & `docs/39`.
#[cfg(any(feature = "cloud", test))]
pub(crate) fn resolve_host_update_channel(data_dir: &Path) -> String {
    if !split_ota_enabled() {
        return "stable".to_owned();
    }
    crate::sanitize_update_channel(&crate::load_ui_preferences(data_dir).update_channel)
}

/// Quietly checks for a compatible minor `UI OTA` bundle shortly after launch and pre-stages it
/// on disk so subsequent opens (or an idle user reload) apply in `<100ms` without blocking startup.
pub fn spawn_background_ui_ota_prefetch(
    data_dir: std::path::PathBuf,
    cloud_base_url: String,
    platform_slot: &'static str,
) {
    #[cfg(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent")),
        not(feature = "cloud")
    ))]
    {
        let _ = (data_dir, cloud_base_url, platform_slot);
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent")),
        not(feature = "cloud")
    )))]
    {
        if !split_ota_enabled() {
            return;
        }
        crate::spawn_bg(async move {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let native_ver = kuku_proto::native_build_version();
            let effective_ver = kuku_proto::app_display_version();
            let update_channel = resolve_host_update_channel(&data_dir);
            let Ok(info) = kuku_remote::CloudClient::new(&cloud_base_url)
                .check_smart_app_update_with_channel(
                    "kuku-remote",
                    platform_slot,
                    &native_ver,
                    &effective_ver,
                    kuku_proto::KUKU_REMOTE_IPC_ABI,
                    split_ota_enabled(),
                    &update_channel,
                )
                .await
            else {
                return;
            };
            if info.update_mode == "ui_hot"
                && let Some(ref bundle) = info.ota_ui_bundle
                && !is_hot_ui_version_blacklisted(&data_dir, &bundle.version)
            {
                let _ = download_and_stage_ui_bundle(
                    None,
                    &data_dir,
                    &cloud_base_url,
                    bundle,
                    &info.authority_pubkey_hex,
                )
                .await;
            }
        });
    }
}

#[cfg(all(feature = "role-agent", feature = "cloud"))]
fn resolve_official_update_cloud_base_url(raw: &str) -> String {
    let clean = raw.trim().trim_end_matches('/').to_ascii_lowercase();
    if matches!(
        clean.as_str(),
        "https://api.kukuvm.com"
            | "https://cloud.kukuvm.com"
            | "https://control-remote.kukuvm.com"
    ) {
        return raw.trim().trim_end_matches('/').to_owned();
    }
    if cfg!(any(test, debug_assertions))
        && (clean.starts_with("http://127.0.0.1") || clean.starts_with("http://localhost"))
    {
        return raw.trim().trim_end_matches('/').to_owned();
    }
    kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned()
}

#[cfg(all(feature = "role-agent", feature = "cloud"))]
fn format_remote_update_changelog(
    entry: Option<&kuku_proto::PublicChangelogEntry>,
) -> Option<String> {
    let c = entry?;
    let title = if !c.title_zh.trim().is_empty() {
        c.title_zh.trim()
    } else {
        c.title_en.trim()
    };
    let items = if !c.items_zh.is_empty() {
        &c.items_zh
    } else {
        &c.items_en
    };
    let mut out = String::new();
    if !title.is_empty() {
        out.push_str(title);
    }
    for item in items.iter().take(6) {
        let line = item.trim();
        if line.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("• ");
        out.push_str(line);
    }
    if out.is_empty() { None } else { Some(out) }
}

/// Returns `true` when a `hot_ui` version was previously blacklisted by boot-guard / rollback
/// (either in `hot_ui/state.json` or in `ota_rollback` suppression state).
pub fn is_hot_ui_version_blacklisted(data_dir: &Path, version: &str) -> bool {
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
        let clean_v = version.trim().trim_start_matches(['v', 'V']);
        if clean_v.is_empty() {
            return false;
        }
        if crate::ota_rollback::is_version_suppressed(data_dir, clean_v) {
            return true;
        }
        let _guard = HOT_UI_LOCK.lock().ok();
        let state_path = data_dir.join("hot_ui").join("state.json");
        fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str::<HotUiPersistedState>(&s).ok())
            .is_some_and(|st| st.blacklisted_versions.iter().any(|b| b == clean_v))
    }
}

/// Security/authenticity OTA errors MUST fail closed and never silently downgrade to Tier 2/3.
pub fn is_non_recoverable_ota_security_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    err.contains("OTA_DOWNGRADE_BLOCKED")
        || lower.contains("invalid client ota ed25519 signature")
        || lower.contains("ed25519")
        || lower.contains("sha-256")
        || lower.contains("sha256")
        || lower.contains("codesign")
        || err.contains("代码签名")
        || err.contains("签名 Identifier")
}

/// Checks whether a newer OTA or installer release is available for this controlled host (`docs/18`).
#[cfg(feature = "role-agent")]
pub async fn remote_check_host_self_update(
    data_dir: &Path,
    cloud_base_url: &str,
) -> Result<kuku_proto::KrpRpcMessage, (String, String)> {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = (data_dir, cloud_base_url);
        Err((
            "remote_ota_unsupported".into(),
            crate::cloud_account::CLOUD_DISABLED_ERR.into(),
        ))
    }
    #[cfg(feature = "cloud")]
    {
        if !split_ota_enabled() || is_community_build() {
            let _ = (data_dir, cloud_base_url);
            return Err((
                "remote_ota_unsupported".into(),
                "当前设备或构建不支持远程检查主机更新".into(),
            ));
        }
        let official_base = resolve_official_update_cloud_base_url(cloud_base_url);
        let slot = crate::ops::current_update_platform_slot();
        let native_ver = kuku_proto::native_build_version();
        let effective_ver = kuku_proto::app_display_version();
        let update_channel = resolve_host_update_channel(data_dir);
        let mut view = kuku_remote::CloudClient::new(&official_base)
            .check_smart_app_update_with_channel(
                "kuku-remote",
                slot,
                &native_ver,
                &effective_ver,
                kuku_proto::KUKU_REMOTE_IPC_ABI,
                split_ota_enabled(),
                &update_channel,
            )
            .await
            .map_err(|e| ("ota_check_failed".to_owned(), e))?;
        crate::ops::downgrade_ui_hot_view_fallback(
            data_dir,
            &official_base,
            slot,
            &native_ver,
            &update_channel,
            &mut view,
            false,
        )
        .await;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "ota.remote_host_check",
            &format!(
                "channel={update_channel} slot={slot} current={effective_ver} latest={} has_update={} mode={}",
                view.latest_version, view.has_update, view.update_mode
            ),
        );
        if !view.has_update {
            return Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: effective_ver,
                latest_version: Some(view.latest_version).filter(|s| !s.is_empty()),
                update_mode: "none".into(),
                stage: "idle".into(),
                percent: 100,
                file_size_bytes: 0,
                changelog: None,
                detail: "当前已是最新版本".into(),
            });
        }
        let core_patch_allowed = !cfg!(target_os = "linux")
            || crate::ops::is_linux_core_patch_eligible(crate::ops::detect_linux_install_kind());
        let update_mode = if view.update_mode.trim().is_empty()
            || (view.update_mode == "core_silent" && !core_patch_allowed)
        {
            "full_installer".to_owned()
        } else {
            view.update_mode.clone()
        };
        let file_size_bytes = match update_mode.as_str() {
            "ui_hot" => view
                .ota_ui_bundle
                .as_ref()
                .map(|b| b.file_size_bytes)
                .unwrap_or(view.file_size_bytes),
            "core_silent" => view
                .ota_core_patch
                .as_ref()
                .map(|p| p.file_size_bytes)
                .unwrap_or(view.file_size_bytes),
            _ => view.file_size_bytes,
        };
        let clean_latest = view
            .latest_version
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_owned();
        let already_staged_ui =
            update_mode == "ui_hot" && data_dir.join("hot_ui").join(format!("v{clean_latest}")).is_dir();
        let changelog = format_remote_update_changelog(view.target_changelog.as_ref());
        Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
            current_version: effective_ver,
            latest_version: Some(clean_latest),
            update_mode,
            stage: "available".into(),
            percent: if already_staged_ui { 100 } else { 0 },
            file_size_bytes,
            changelog,
            detail: if already_staged_ui {
                "新版前端热更新包已就绪".into()
            } else {
                String::new()
            },
        })
    }
}

#[cfg(all(feature = "role-agent", feature = "cloud", not(target_os = "ios")))]
#[derive(Debug, Clone, Default)]
struct RemoteOtaProgressMeta {
    current_version: String,
    latest_version: Option<String>,
    update_mode: String,
    file_size_bytes: u64,
}

#[cfg(all(feature = "role-agent", feature = "cloud", not(target_os = "ios")))]
struct RemoteOtaForwardingUiPort {
    inner: Option<std::sync::Arc<dyn crate::ui_port::UiPort>>,
    meta: std::sync::Arc<std::sync::RwLock<RemoteOtaProgressMeta>>,
    progress_tx: tokio::sync::mpsc::UnboundedSender<kuku_proto::KrpRpcMessage>,
    last_sent: Mutex<(String, u8, std::time::Instant)>,
}

#[cfg(all(feature = "role-agent", feature = "cloud", not(target_os = "ios")))]
impl RemoteOtaForwardingUiPort {
    fn new(
        inner: Option<std::sync::Arc<dyn crate::ui_port::UiPort>>,
        meta: std::sync::Arc<std::sync::RwLock<RemoteOtaProgressMeta>>,
        progress_tx: tokio::sync::mpsc::UnboundedSender<kuku_proto::KrpRpcMessage>,
    ) -> Self {
        let past = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(10))
            .unwrap_or_else(std::time::Instant::now);
        Self {
            inner,
            meta,
            progress_tx,
            last_sent: Mutex::new((String::new(), 255, past)),
        }
    }

    fn emit_remote_stage(&self, stage: &str, percent: u8, detail: String) {
        let meta = self
            .meta
            .read()
            .map(|g| g.clone())
            .unwrap_or_default();
        let _ = self
            .progress_tx
            .send(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: meta.current_version,
                latest_version: meta.latest_version,
                update_mode: meta.update_mode,
                stage: stage.to_owned(),
                percent,
                file_size_bytes: meta.file_size_bytes,
                changelog: None,
                detail,
            });
    }
}

#[cfg(all(feature = "role-agent", feature = "cloud", not(target_os = "ios")))]
impl crate::ui_port::UiPort for RemoteOtaForwardingUiPort {
    fn emit_json(&self, event: &str, payload: serde_json::Value) {
        if let Some(ref inner) = self.inner {
            inner.emit_json(event, payload.clone());
        }
        if event != "app-update-progress" {
            return;
        }
        let stage = payload
            .get("stage")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_owned();
        if stage.is_empty() {
            return;
        }
        let raw_pct = payload
            .get("percent")
            .and_then(|v| v.as_u64())
            .unwrap_or(0)
            .min(100) as u8;
        let downloaded = payload
            .get("downloaded_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let total = payload
            .get("total_bytes")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        let mut detail = payload
            .get("detail")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_owned();

        let mapped_pct: u8 = match stage.as_str() {
            "checking" => 3,
            "downloading" => 2u8.saturating_add(((u16::from(raw_pct) * 88) / 100) as u8),
            "verifying" => 93,
            "staging" | "applying" => 97,
            "done" | "applied" | "handoff_ready" => 100,
            "error" | "failed" => 0,
            _ => raw_pct,
        };
        if stage == "downloading" && total > 0 {
            let dl_mb = (downloaded as f64) / (1024.0 * 1024.0);
            let tot_mb = (total as f64) / (1024.0 * 1024.0);
            if detail.is_empty() {
                detail = format!("正在下载更新包 ({dl_mb:.1} / {tot_mb:.1} MB)");
            } else {
                detail = format!("{detail} ({dl_mb:.1} / {tot_mb:.1} MB)");
            }
        }

        let force = matches!(
            stage.as_str(),
            "verifying" | "staging" | "applying" | "done" | "applied" | "handoff_ready" | "error" | "failed"
        );
        let should_send = if let Ok(mut guard) = self.last_sent.lock() {
            let now = std::time::Instant::now();
            let stage_changed = guard.0 != stage;
            let pct_changed = guard.1 != mapped_pct;
            let elapsed_ok = now.duration_since(guard.2).as_millis() >= 200;
            if force || stage_changed || (pct_changed && elapsed_ok) {
                *guard = (stage.clone(), mapped_pct, now);
                true
            } else {
                false
            }
        } else {
            true
        };
        if should_send {
            self.emit_remote_stage(&stage, mapped_pct, detail);
        }
    }

    fn request_exit(&self, code: i32) {
        if let Some(ref inner) = self.inner {
            inner.request_exit(code);
        }
    }

    fn mark_quitting(&self) {
        if let Some(ref inner) = self.inner {
            inner.mark_quitting();
        }
    }

    fn refresh_tray_and_guard(&self) {
        if let Some(ref inner) = self.inner {
            inner.refresh_tray_and_guard();
        }
    }

    fn show_main_window(&self, section: Option<&str>) {
        if let Some(ref inner) = self.inner {
            inner.show_main_window(section);
        }
    }

    fn has_window(&self, label: &str) -> bool {
        self.inner.as_ref().is_some_and(|u| u.has_window(label))
    }

    fn is_window_visible(&self, label: &str) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|u| u.is_window_visible(label))
    }

    fn close_or_destroy_all_windows(&self) {
        if let Some(ref inner) = self.inner {
            inner.close_or_destroy_all_windows();
        }
    }

    fn on_data_dir_ready(&self, data_dir: &Path) {
        if let Some(ref inner) = self.inner {
            inner.on_data_dir_ready(data_dir);
        }
    }

    fn spawn_app_sso_poller(
        &self,
        ticket_id: String,
        shutdown_rx: tokio::sync::watch::Receiver<bool>,
        expires_at_ms: u64,
    ) {
        if let Some(ref inner) = self.inner {
            inner.spawn_app_sso_poller(ticket_id, shutdown_rx, expires_at_ms);
        }
    }

    fn stop_agent_sessions(&self, stop_all: bool, reason: &str) {
        if let Some(ref inner) = self.inner {
            inner.stop_agent_sessions(stop_all, reason);
        }
    }

    fn force_sign_out_state(&self, reason: &str) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|u| u.force_sign_out_state(reason))
    }

    fn broadcast_ota_handoff(&self, new_version: &str, estimated_ms: u32) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|u| u.broadcast_ota_handoff(new_version, estimated_ms))
    }

    fn stop_host_network_handles(&self) {
        if let Some(ref inner) = self.inner {
            inner.stop_host_network_handles();
        }
    }

    fn is_lite_shell(&self) -> bool {
        self.inner.as_ref().is_some_and(|u| u.is_lite_shell())
    }

    #[cfg(target_os = "android")]
    fn android_agent_call(
        &self,
        method: &str,
        payload: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        match self.inner {
            Some(ref inner) => inner.android_agent_call(method, payload),
            None => Err("Android agent plugin bridge is not registered in this shell".to_owned()),
        }
    }

    #[cfg(target_os = "android")]
    fn android_install_apk(&self, apk_path: &str) -> Result<(), String> {
        match self.inner {
            Some(ref inner) => inner.android_install_apk(apk_path),
            None => Err("Android APK installer bridge is not registered in this shell".to_owned()),
        }
    }

    #[cfg(target_os = "android")]
    fn android_open_external_url(&self, url: &str) -> Result<(), String> {
        match self.inner {
            Some(ref inner) => inner.android_open_external_url(url),
            None => Err("无法调用安卓系统浏览器组件".to_owned()),
        }
    }
}

#[cfg(any(test, feature = "cloud"))]
pub(crate) fn extract_artifact_basename_from_url(download_url: &str) -> Option<String> {
    let no_frag = download_url.trim().split('#').next().unwrap_or("");
    let no_query = no_frag.split('?').next().unwrap_or("");
    let base = no_query.rsplit('/').next().unwrap_or("").trim();
    if base.is_empty() {
        None
    } else {
        Some(base.to_owned())
    }
}

#[cfg(any(
    test,
    all(
        feature = "cloud",
        not(target_os = "ios"),
        any(feature = "role-agent", not(target_os = "android"))
    )
))]
pub(crate) fn resolve_ota_artifact_safe_name(
    file_name: &str,
    download_url: &str,
    version: &str,
) -> String {
    let candidate = if !file_name.trim().is_empty() {
        Some(file_name.trim().to_owned())
    } else {
        extract_artifact_basename_from_url(download_url)
    };
    if let Some(raw) = candidate
        && let Some(base) = Path::new(&raw).file_name().and_then(|n| n.to_str())
        && !base.trim().is_empty()
    {
        return base.trim().to_owned();
    }
    #[cfg(target_os = "android")]
    {
        format!("kuku-remote-update-{version}.apk")
    }
    #[cfg(not(target_os = "android"))]
    {
        format!("kuku-remote-update-{version}")
    }
}

#[cfg(any(test, feature = "cloud"))]
pub(crate) fn is_native_full_installer_artifact_for_os(
    file_name: &str,
    download_url: &str,
    target_os: &str,
) -> bool {
    let url_base = extract_artifact_basename_from_url(download_url)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let fn_lower = Path::new(file_name.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let effective = if !fn_lower.is_empty() {
        fn_lower.as_str()
    } else {
        url_base.as_str()
    };
    if effective.is_empty() {
        return false;
    }
    if effective.starts_with("ui-bundle-")
        || effective.starts_with("kuku-remote-core-")
        || url_base.starts_with("ui-bundle-")
        || url_base.starts_with("kuku-remote-core-")
    {
        return false;
    }
    match target_os {
        "linux" => effective.ends_with(".deb") || effective.ends_with(".appimage"),
        "windows" => effective.ends_with(".exe") || effective.ends_with(".msi"),
        "macos" => effective.ends_with(".dmg") || effective.ends_with(".pkg"),
        "android" => effective.ends_with(".apk"),
        "ios" => effective.ends_with(".ipa"),
        _ => false,
    }
}

#[cfg(any(test, feature = "cloud"))]
pub(crate) fn is_native_full_installer_artifact(file_name: &str, download_url: &str) -> bool {
    is_native_full_installer_artifact_for_os(file_name, download_url, std::env::consts::OS)
}

/// Triggers an in-session remote host self-update (`ui_hot` 0ms / `core_silent` <=1.5s handoff /
/// Tier 3 installer handoff) from a connected controller (`docs/18`).
#[cfg(feature = "role-agent")]
pub async fn remote_trigger_host_self_update(
    ui: Option<std::sync::Arc<dyn crate::ui_port::UiPort>>,
    agent_backend: std::sync::Arc<crate::agent_host::LocalAgentHostBackend>,
    data_dir: std::path::PathBuf,
    cloud_base_url: String,
    target_version: Option<String>,
    allow_restart: bool,
    progress_tx: Option<tokio::sync::mpsc::UnboundedSender<kuku_proto::KrpRpcMessage>>,
) -> Result<kuku_proto::KrpRpcMessage, (String, String)> {
    if !split_ota_enabled() || is_community_build() {
        let _ = (
            ui,
            agent_backend,
            data_dir,
            cloud_base_url,
            target_version,
            allow_restart,
            progress_tx,
        );
        return Err((
            "remote_ota_unsupported".into(),
            "当前设备或构建不支持远程触发主机自更新".into(),
        ));
    }
    if agent_backend.is_shield_paused() {
        let _ = progress_tx;
        return Err((
            "agent_shield_paused".into(),
            "被控端当前处于隐私暂停状态，拒绝远程自更新".into(),
        ));
    }

    #[cfg(any(target_os = "ios", not(feature = "cloud")))]
    {
        let _ = (
            ui,
            data_dir,
            cloud_base_url,
            target_version,
            allow_restart,
            progress_tx,
        );
        Err((
            "remote_ota_unsupported".into(),
            if cfg!(not(feature = "cloud")) {
                crate::cloud_account::CLOUD_DISABLED_ERR.into()
            } else {
                "iOS 客户端需通过 App Store / TestFlight 更新".into()
            },
        ))
    }

    #[cfg(all(not(target_os = "ios"), feature = "cloud"))]
    {
        let has_real_ui = ui.is_some();
        let official_base = resolve_official_update_cloud_base_url(&cloud_base_url);
        let slot = crate::ops::current_update_platform_slot();
        let native_ver = kuku_proto::native_build_version();
        let effective_ver = kuku_proto::app_display_version();

        let progress_meta = std::sync::Arc::new(std::sync::RwLock::new(RemoteOtaProgressMeta {
            current_version: effective_ver.clone(),
            latest_version: target_version
                .as_deref()
                .map(|s| s.trim().trim_start_matches(['v', 'V']).to_owned())
                .filter(|s| !s.is_empty()),
            update_mode: "full_installer".to_owned(),
            file_size_bytes: 0,
        }));
        let forwarding_port = progress_tx.map(|ptx| {
            std::sync::Arc::new(RemoteOtaForwardingUiPort::new(
                ui.clone(),
                std::sync::Arc::clone(&progress_meta),
                ptx,
            ))
        });
        if let Some(ref fwd) = forwarding_port {
            fwd.emit_remote_stage("checking", 2, "正在检查被控端可用更新...".to_owned());
        }
        let forwarded_ui: Option<std::sync::Arc<dyn crate::ui_port::UiPort>> =
            match forwarding_port {
                Some(ref fwd) => {
                    Some(std::sync::Arc::clone(fwd)
                        as std::sync::Arc<dyn crate::ui_port::UiPort>)
                }
                None => ui,
            };

        let update_channel = resolve_host_update_channel(&data_dir);
        let mut info = kuku_remote::CloudClient::new(&official_base)
            .check_smart_app_update_with_channel(
                "kuku-remote",
                slot,
                &native_ver,
                &effective_ver,
                kuku_proto::KUKU_REMOTE_IPC_ABI,
                split_ota_enabled(),
                &update_channel,
            )
            .await
            .map_err(|e| ("ota_check_failed".to_owned(), e))?;
        crate::ops::downgrade_ui_hot_view_fallback(
            &data_dir,
            &official_base,
            slot,
            &native_ver,
            &update_channel,
            &mut info,
            false,
        )
        .await;

        if !info.has_update {
            return Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: effective_ver,
                latest_version: Some(info.latest_version).filter(|s| !s.is_empty()),
                update_mode: "none".into(),
                stage: "idle".into(),
                percent: 100,
                file_size_bytes: 0,
                changelog: None,
                detail: "当前已是最新版本".into(),
            });
        }

        let clean_latest = info
            .latest_version
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_owned();
        if let Some(req_ver) = target_version
            .as_deref()
            .map(|s| s.trim().trim_start_matches(['v', 'V']))
            .filter(|s| !s.is_empty())
            && req_ver != clean_latest
        {
            return Err((
                "ota_version_mismatch".into(),
                format!("目标版本已变更为 {clean_latest}（请求 {req_ver}）"),
            ));
        }

        let detected_file_size = match info.update_mode.as_str() {
            "ui_hot" => info
                .ota_ui_bundle
                .as_ref()
                .map(|b| b.file_size_bytes)
                .unwrap_or(info.file_size_bytes),
            "core_silent" => info
                .ota_core_patch
                .as_ref()
                .map(|p| p.file_size_bytes)
                .unwrap_or(info.file_size_bytes),
            _ => info.file_size_bytes,
        };
        if let Ok(mut meta) = progress_meta.write() {
            meta.latest_version = Some(clean_latest.clone());
            meta.update_mode = if info.update_mode.trim().is_empty() {
                "full_installer".to_owned()
            } else {
                info.update_mode.clone()
            };
            meta.file_size_bytes = detected_file_size;
        }
        if let Some(ref fwd) = forwarding_port {
            fwd.emit_remote_stage("downloading", 3, "正在准备下载被控端更新...".to_owned());
        }

        let changelog = format_remote_update_changelog(info.target_changelog.as_ref());

        // 1. Tier 1: Zero-disconnect `UI OTA`
        if info.update_mode == "ui_hot"
            && let Some(ref bundle) = info.ota_ui_bundle
        {
            let applied_ver = download_and_stage_ui_bundle(
                forwarded_ui.as_ref(),
                &data_dir,
                &official_base,
                bundle,
                &info.authority_pubkey_hex,
            )
            .await
            .map_err(|e| ("ota_apply_failed".to_owned(), e))?;
            return Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: effective_ver,
                latest_version: Some(applied_ver),
                update_mode: "ui_hot".into(),
                stage: "applied".into(),
                percent: 100,
                file_size_bytes: bundle.file_size_bytes,
                changelog,
                detail: "前端界面热更新已完成（远程控制会话零中断）".into(),
            });
        }

        // 2. Tier 2: Desktop `Core Silent OTA` with <=1.5s seamless session handoff
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let info = if info.update_mode == "core_silent"
            && let Some(ref patch) = info.ota_core_patch
        {
            let core_patch_allowed = !cfg!(target_os = "linux")
                || crate::ops::is_linux_core_patch_eligible(crate::ops::detect_linux_install_kind());
            if !core_patch_allowed {
                if !info.download_url.trim().is_empty()
                    && is_native_full_installer_artifact(&info.file_name, &info.download_url)
                {
                    if let Ok(mut meta) = progress_meta.write() {
                        meta.update_mode = "full_installer".to_owned();
                        meta.file_size_bytes = info.file_size_bytes;
                    }
                    info
                } else if let Ok(full_fallback) = kuku_remote::CloudClient::new(&official_base)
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
                    if let Ok(mut meta) = progress_meta.write() {
                        meta.update_mode = "full_installer".to_owned();
                        meta.file_size_bytes = full_fallback.file_size_bytes;
                    }
                    full_fallback
                } else {
                    return Err((
                        "ota_download_unavailable".into(),
                        "Linux .deb 安装版本不支持核心热补丁，且未获取到完整 .deb 下载地址".into(),
                    ));
                }
            } else {
                if !allow_restart {
                    return Err((
                        "restart_not_allowed".into(),
                        "核心补丁需要平滑重启被控端进程，当前请求未允许重启".into(),
                    ));
                }
                if !has_real_ui {
                    return Err((
                        "headless_restart_unsupported".into(),
                        "无界面宿主模式暂不支持触发重启类自更新".into(),
                    ));
                }
                let Some(ref ui_port) = forwarded_ui else {
                    return Err((
                        "headless_restart_unsupported".into(),
                        "无界面宿主模式暂不支持触发重启类自更新".into(),
                    ));
                };
                match download_and_apply_desktop_core_patch(
                    ui_port,
                    &data_dir,
                    &official_base,
                    patch,
                    &info.authority_pubkey_hex,
                )
                .await
                {
                    Ok(_) => {
                        return Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                            current_version: effective_ver,
                            latest_version: Some(clean_latest),
                            update_mode: "core_silent".into(),
                            stage: "handoff_ready".into(),
                            percent: 100,
                            file_size_bytes: patch.file_size_bytes,
                            changelog,
                            detail: "核心补丁已就绪，正在执行无感会话交接重启".into(),
                        });
                    }
                    Err(core_err) => {
                        if is_non_recoverable_ota_security_error(&core_err) {
                            return Err(("ota_security_rejected".to_owned(), core_err));
                        }
                        if let Ok(full_fallback) = kuku_remote::CloudClient::new(&official_base)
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
                            if let Ok(mut meta) = progress_meta.write() {
                                meta.update_mode = "full_installer".to_owned();
                                meta.file_size_bytes = full_fallback.file_size_bytes;
                            }
                            full_fallback
                        } else {
                            return Err(("ota_apply_failed".to_owned(), core_err));
                        }
                    }
                }
            }
        } else {
            info
        };

        // 3. Tier 3: Full Baseline Installer
        if info.download_url.trim().is_empty() {
            return Err((
                "ota_download_unavailable".into(),
                "暂无当前平台的更新包下载地址".into(),
            ));
        }
        let allow_loop =
            official_base.contains("127.0.0.1") || official_base.contains("localhost");
        let sha_clean = info.sha256.trim();
        if !allow_loop && (sha_clean.len() != 64 || !sha_clean.chars().all(|c| c.is_ascii_hexdigit())) {
            return Err((
                "ota_security_rejected".into(),
                "安装包缺少有效 SHA-256 校验摘要，出于安全原因拒绝远程安装".into(),
            ));
        }

        let safe_name =
            resolve_ota_artifact_safe_name(&info.file_name, &info.download_url, &clean_latest);
        let dest = data_dir.join("updates").join(&safe_name);
        let ver_for_prog = clean_latest.clone();
        let ui_for_prog = forwarded_ui.clone();
        let saved = download_verified_ota_artifact_candidates_with_progress(
            &info.download_mirrors,
            &info.download_url,
            &info.sha256,
            &dest,
            move |dl, tot, bps| {
                emit_app_update_progress(
                    ui_for_prog.as_deref(),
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
        .map_err(|e| ("ota_download_failed".to_owned(), e))?;

        let saved_len = fs::metadata(&saved).map(|m| m.len()).unwrap_or(0);
        emit_app_update_progress(
            forwarded_ui.as_deref(),
            "verifying",
            &clean_latest,
            saved_len,
            saved_len,
            0,
            "已完成安装包完整性校验",
        );

        #[cfg(target_os = "windows")]
        {
            if !allow_restart {
                return Err((
                    "restart_not_allowed".into(),
                    "完整安装包升级需要重启被控端进程，当前请求未允许重启".into(),
                ));
            }
            if !has_real_ui {
                return Err((
                    "headless_restart_unsupported".into(),
                    "无界面宿主模式暂不支持静默安装重启".into(),
                ));
            }
            let Some(ref ui_port) = forwarded_ui else {
                return Err((
                    "headless_restart_unsupported".into(),
                    "无界面宿主模式暂不支持静默安装重启".into(),
                ));
            };
            let lower_name = saved.to_string_lossy().to_ascii_lowercase();
            if lower_name.ends_with(".exe") {
                prepare_pre_installer_handoff(ui_port.as_ref(), &clean_latest, 4_500).await;
                crate::desktop_host::restore_all_display_resolutions();
                if launch_windows_installer_elevated_or_direct(&saved, "/S") {
                    ui_port.mark_quitting();
                    kuku_proto::mark_clean_process_exit(&data_dir);
                    crate::desktop_host::release_single_instance_mutex();
                    ui_port.request_exit(0);
                    return Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                        current_version: effective_ver,
                        latest_version: Some(clean_latest),
                        update_mode: "full_installer".into(),
                        stage: "handoff_ready".into(),
                        percent: 100,
                        file_size_bytes: info.file_size_bytes,
                        changelog,
                        detail: "已启动静默安装程序，等待更新后自动重连".into(),
                    });
                }
            } else if lower_name.ends_with(".msi") {
                let msi_quoted = saved.to_string_lossy().replace('"', "");
                let relaunch_exe = std::env::current_exe()
                    .ok()
                    .map(|p| crate::autostart::normalize_windows_exe_path(&p.to_string_lossy()))
                    .unwrap_or_else(|| r"%ProgramFiles%\KuKu Remote\kuku-remote-app.exe".to_owned());
                let relaunch_quoted = relaunch_exe.replace('"', "");
                let chain = format!(
                    "/C msiexec.exe /i \"{msi_quoted}\" /passive /norestart && \"%WINDIR%\\explorer.exe\" \"{relaunch_quoted}\" --ota-relaunch --handoff"
                );
                prepare_pre_installer_handoff(ui_port.as_ref(), &clean_latest, 5_000).await;
                crate::desktop_host::restore_all_display_resolutions();
                if launch_windows_installer_elevated_or_direct(Path::new("cmd.exe"), &chain) {
                    ui_port.mark_quitting();
                    kuku_proto::mark_clean_process_exit(&data_dir);
                    crate::desktop_host::release_single_instance_mutex();
                    ui_port.request_exit(0);
                    return Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                        current_version: effective_ver,
                        latest_version: Some(clean_latest),
                        update_mode: "full_installer".into(),
                        stage: "handoff_ready".into(),
                        percent: 100,
                        file_size_bytes: info.file_size_bytes,
                        changelog,
                        detail: "已启动 MSI 静默安装程序，等待更新后自动重连".into(),
                    });
                }
            }
            Err((
                "ota_installer_launch_failed".into(),
                "无法拉起 Windows 安装程序（用户取消 UAC 或文件不可执行）".into(),
            ))
        }

        #[cfg(target_os = "macos")]
        {
            let _ = allow_restart;
            if has_real_ui {
                let _ = std::process::Command::new("/usr/bin/open")
                    .arg(&saved)
                    .spawn();
            }
            Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: effective_ver,
                latest_version: Some(clean_latest),
                update_mode: "full_installer".into(),
                stage: "available".into(),
                percent: 100,
                file_size_bytes: info.file_size_bytes,
                changelog,
                detail: "macOS 完整安装包已下载完成，请在被控端窗口确认替换安装".into(),
            })
        }

        #[cfg(target_os = "linux")]
        {
            if !allow_restart {
                return Err((
                    "restart_not_allowed".into(),
                    "完整安装包升级需要重启被控端进程，当前请求未允许重启".into(),
                ));
            }
            if !has_real_ui {
                return Err((
                    "headless_restart_unsupported".into(),
                    "无界面宿主模式暂不支持拉起桌面安装器".into(),
                ));
            }
            let Some(ref ui_port) = forwarded_ui else {
                return Err((
                    "headless_restart_unsupported".into(),
                    "无界面宿主模式暂不支持拉起桌面安装器".into(),
                ));
            };
            install_linux_tier3_package(ui_port.as_ref(), &data_dir, &saved, &clean_latest)
                .await
                .map_err(|msg| ("ota_installer_launch_failed".to_owned(), msg))?;
            Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: effective_ver,
                latest_version: Some(clean_latest),
                update_mode: "full_installer".into(),
                stage: "handoff_ready".into(),
                percent: 100,
                file_size_bytes: info.file_size_bytes,
                changelog,
                detail: "已启动 Linux 安装包升级并准备自动重连".into(),
            })
        }

        #[cfg(target_os = "android")]
        {
            let _ = allow_restart;
            if has_real_ui
                && let Some(ref ui_port) = forwarded_ui
            {
                let _ = ui_port.android_install_apk(&saved.to_string_lossy());
            }
            Ok(kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                current_version: effective_ver,
                latest_version: Some(clean_latest),
                update_mode: "full_installer".into(),
                stage: "applying".into(),
                percent: 100,
                file_size_bytes: info.file_size_bytes,
                changelog,
                detail: "Android 安装包已校验并拉起系统安装界面".into(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn build_minimal_tar_gz(entries: &[(&str, u8, &[u8])]) -> Vec<u8> {
        let mut raw_tar = Vec::new();
        for &(name, typeflag, data) in entries {
            let mut hdr = [0u8; 512];
            let nb = name.as_bytes();
            hdr[..nb.len()].copy_from_slice(nb);
            hdr[100..107].copy_from_slice(b"0000644");
            let size_oct = format!("{:011o}", data.len());
            hdr[124..135].copy_from_slice(size_oct.as_bytes());
            hdr[148..156].fill(b' ');
            hdr[156] = typeflag;
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            let csum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
            let csum_oct = format!("{csum:06o}\0 ");
            hdr[148..156].copy_from_slice(csum_oct.as_bytes());
            raw_tar.extend_from_slice(&hdr);
            raw_tar.extend_from_slice(data);
            let rem = data.len() % 512;
            if rem != 0 {
                raw_tar.resize(raw_tar.len() + (512 - rem), 0);
            }
        }
        raw_tar.resize(raw_tar.len() + 1024, 0);
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&raw_tar).unwrap();
        enc.finish().unwrap()
    }

    #[test]
    fn safe_ui_tar_gz_extracts_valid_files_and_blocks_traversal_or_symlinks() {
        let tmp = std::env::temp_dir().join(format!("kuku-ui-tar-test-{}", uuid::Uuid::new_v4()));
        let good = build_minimal_tar_gz(&[
            (
                "kuku-ui-entry.json",
                b'0',
                br#"{"entryJs":"assets/main.js","cssFiles":["assets/main.css"]}"#,
            ),
            ("assets/main.js", b'0', b"console.log('ok');"),
            ("assets/main.css", b'0', b"body{margin:0}"),
        ]);
        let count = extract_safe_ui_tar_gz(&good, &tmp).expect("valid UI bundle should extract");
        assert_eq!(count, 3);
        assert!(tmp.join("kuku-ui-entry.json").is_file());
        assert!(tmp.join("assets/main.js").is_file());

        let traversal = build_minimal_tar_gz(&[("../escape.js", b'0', b"bad")]);
        assert!(extract_safe_ui_tar_gz(&traversal, &tmp).is_err());

        let symlink = build_minimal_tar_gz(&[("assets/link.js", b'2', b"")]);
        assert!(extract_safe_ui_tar_gz(&symlink, &tmp).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn split_ota_gate_matches_store_and_platform_rules() {
        if is_community_build()
            || !crate::cloud_account::CLOUD_ENABLED
            || cfg!(target_os = "ios")
            || cfg!(all(target_os = "android", not(feature = "role-agent")))
        {
            assert!(!is_split_ota_allowed());
        } else {
            assert!(is_split_ota_allowed());
        }
        let pinned = kuku_proto::OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX;
        assert_eq!(pinned.len(), 64);
        assert!(pinned.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert!(!split_ota_enabled_for(true, true));
        assert!(!split_ota_enabled_for(false, true));
        assert!(!split_ota_enabled_for(false, false));
        assert!(split_ota_enabled_for(true, false));
    }

    #[test]
    fn startup_sweep_removes_stale_old_exe_staging_and_partial_files_safely() {
        let base = std::env::temp_dir().join(format!("kuku-ota-sweep-{}", uuid::Uuid::new_v4()));
        let exe_dir = base.join("bin");
        let data_dir = base.join("data");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::create_dir_all(data_dir.join("hot_ui/.staging-v0.1.8.0099-abc")).unwrap();
        std::fs::create_dir_all(data_dir.join("hot_ui/v0.1.8.0098")).unwrap();
        std::fs::create_dir_all(data_dir.join("updates")).unwrap();

        let live_exe = exe_dir.join("kuku-remote-app.exe");
        let old_exe = exe_dir.join("kuku-remote-app.old.exe");
        let staging_exe = exe_dir.join("kuku-remote-app.staging.exe");
        let staging_tmp = exe_dir.join("kuku-remote-app.staging.tmp");
        let linux_stage = exe_dir.join(".kuku-remote-stage-123");
        let mac_backup = exe_dir.join(".KuKu-Remote-backup.app");
        std::fs::write(&live_exe, b"MZ-live").unwrap();
        std::fs::write(&old_exe, b"MZ-old").unwrap();
        std::fs::write(&staging_exe, b"MZ-staging").unwrap();
        std::fs::write(&staging_tmp, b"MZ-staging-tmp").unwrap();
        std::fs::write(&linux_stage, b"\x7fELF").unwrap();
        std::fs::create_dir_all(&mac_backup).unwrap();

        let tmp_state = data_dir.join("hot_ui/state.json.tmp");
        let live_state = data_dir.join("hot_ui/state.json");
        let part_pkg = data_dir.join("updates/core-patch.pkg.part.deadbeef");
        let stale_win_stage = data_dir.join("updates/kuku-remote-app-core-0.1.8.0070.staging.exe");
        let stale_win_stage_bin =
            data_dir.join("updates/kuku-remote-app-core-0.1.9.032.staging.bin");
        let stale_core_pkg = data_dir.join("updates/core-patch-win-x64-0.1.8.0070.pkg");
        let stale_ui_tgz = data_dir.join("updates/ui-bundle-0.1.8.0070.tar.gz");
        std::fs::write(&tmp_state, b"{}").unwrap();
        std::fs::write(&live_state, b"{\"healthy_confirmed\":true}").unwrap();
        std::fs::write(&part_pkg, b"partial").unwrap();
        std::fs::write(&stale_win_stage, b"MZ-stale").unwrap();
        std::fs::write(&stale_win_stage_bin, b"MZ-stale-bin").unwrap();
        std::fs::write(&stale_core_pkg, b"pkg-stale").unwrap();
        std::fs::write(&stale_ui_tgz, b"tgz-stale").unwrap();

        sweep_stale_ota_artifacts_in_dirs(Some(&exe_dir), Some(&data_dir));

        assert!(live_exe.is_file(), "live binary must remain untouched");
        assert!(!old_exe.exists(), ".old.exe must be swept");
        assert!(!staging_exe.exists(), ".staging.exe must be swept");
        assert!(!staging_tmp.exists(), ".staging.tmp must be swept");
        assert!(!linux_stage.exists(), "Linux stage artifact must be swept");
        assert!(!mac_backup.exists(), "macOS backup bundle must be swept");
        assert!(
            !data_dir.join("hot_ui/.staging-v0.1.8.0099-abc").exists(),
            "hot_ui .staging-* dir must be swept"
        );
        assert!(
            data_dir.join("hot_ui/v0.1.8.0098").is_dir(),
            "installed hot_ui version dir must remain untouched"
        );
        assert!(!tmp_state.exists(), "state.json.tmp must be swept");
        assert!(live_state.is_file(), "state.json must remain untouched");
        assert!(!part_pkg.exists(), ".part.* download temp file must be swept");
        assert!(!stale_win_stage.exists(), "updates/*.staging.exe must be swept");
        assert!(
            !stale_win_stage_bin.exists(),
            "updates/*.staging.bin must be swept"
        );
        assert!(!stale_core_pkg.exists(), "updates/core-patch-*.pkg must be swept");
        assert!(!stale_ui_tgz.exists(), "updates/ui-bundle-*.tar.gz must be swept");

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn windows_core_ota_stages_non_exe_payload_and_elevates_installed_binary() {
        let data_dir = Path::new(r"C:\Users\zhang\AppData\Roaming\KuKuRemote");
        let staged = windows_core_ota_staged_payload_path(data_dir, "0.1.9.033");
        let staged_str = staged.to_string_lossy().to_ascii_lowercase();
        assert!(
            staged_str.ends_with(".staging.bin"),
            "staged OTA payload must not use .exe extension: {staged_str}"
        );
        assert!(!staged_str.ends_with(".exe"));

        let installed = Path::new(r"C:\Program Files\KuKu Remote\kuku-remote-app.exe");
        assert_eq!(
            select_windows_core_ota_elevated_helper_exe(installed, &staged),
            installed
        );
        assert_eq!(
            select_windows_core_ota_elevated_helper_exe(Path::new(""), installed),
            installed
        );
    }

    #[tokio::test]
    async fn ota_range_download_handles_206_and_gracefully_falls_back_on_200_or_missing_accept_ranges()
    {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[derive(Clone, Copy)]
        enum MockCdnMode {
            FullRange206,
            TransientTruncateFirstSubRange,
            IgnoreRangeReturn200,
            OmitAcceptRangesHeader,
            SubRangeWorkerReturns200,
        }

        async fn spawn_mock_cdn(payload: std::sync::Arc<Vec<u8>>, mode: MockCdnMode) -> u16 {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let dropped_once = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            tokio::spawn(async move {
                while let Ok((mut sock, _)) = listener.accept().await {
                    let data = std::sync::Arc::clone(&payload);
                    let drop_flag = std::sync::Arc::clone(&dropped_once);
                    tokio::spawn(async move {
                        let mut req_buf = Vec::new();
                        let mut b = [0u8; 1024];
                        loop {
                            let Ok(n) = sock.read(&mut b).await else {
                                return;
                            };
                            if n == 0 {
                                return;
                            };
                            req_buf.extend_from_slice(&b[..n]);
                            if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                                break;
                            }
                        }
                        let req_text = String::from_utf8_lossy(&req_buf);
                        let range_hdr = req_text.lines().find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            if k.trim().eq_ignore_ascii_case("range") {
                                Some(v.trim().to_owned())
                            } else {
                                None
                            }
                        });

                        let total = data.len();
                        match (mode, range_hdr.as_deref()) {
                            (MockCdnMode::IgnoreRangeReturn200, _) | (_, None) => {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(&data).await;
                            }
                            (MockCdnMode::SubRangeWorkerReturns200, Some(r)) if r != "bytes=0-0" => {
                                let hdr = format!(
                                    "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(&data).await;
                            }
                            (m, Some(r)) => {
                                let spec = r.strip_prefix("bytes=").unwrap_or("0-0");
                                let (s_str, e_str) = spec.split_once('-').unwrap_or(("0", "0"));
                                let start = s_str.parse::<usize>().unwrap_or(0).min(total - 1);
                                let end = e_str.parse::<usize>().unwrap_or(total - 1).min(total - 1);
                                let slice = &data[start..=end];
                                if matches!(m, MockCdnMode::TransientTruncateFirstSubRange)
                                    && r != "bytes=0-0"
                                    && !drop_flag.swap(true, std::sync::atomic::Ordering::SeqCst)
                                {
                                    let hdr = format!(
                                        "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                        slice.len()
                                    );
                                    let _ = sock.write_all(hdr.as_bytes()).await;
                                    let _ = sock.write_all(&slice[..slice.len() / 3]).await;
                                    return;
                                }
                                let accept_hdr = if matches!(m, MockCdnMode::OmitAcceptRangesHeader) {
                                    ""
                                } else {
                                    "Accept-Ranges: bytes\r\n"
                                };
                                let hdr = format!(
                                    "HTTP/1.1 206 Partial Content\r\n{accept_hdr}Content-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    slice.len()
                                );
                                let _ = sock.write_all(hdr.as_bytes()).await;
                                let _ = sock.write_all(slice).await;
                            }
                        }
                    });
                }
            });
            port
        }

        // 2.25 MiB deterministic payload (> 2 MiB parallel Range threshold)
        let payload: Vec<u8> = (0..2_359_296usize)
            .map(|i| ((i.wrapping_mul(131) ^ (i >> 7)) & 0xff) as u8)
            .collect();
        let expected_sha = hex_lower_32(&Sha256::digest(&payload));
        let shared_payload = std::sync::Arc::new(payload);
        let dir = std::env::temp_dir().join(format!("kuku-ota-dl-{}", uuid::Uuid::new_v4()));

        for (idx, mode) in [
            MockCdnMode::FullRange206,
            MockCdnMode::TransientTruncateFirstSubRange,
            MockCdnMode::IgnoreRangeReturn200,
            MockCdnMode::OmitAcceptRangesHeader,
            MockCdnMode::SubRangeWorkerReturns200,
        ]
        .into_iter()
        .enumerate()
        {
            let port = spawn_mock_cdn(std::sync::Arc::clone(&shared_payload), mode).await;
            let dest = dir.join(format!("artifact-{idx}.bin"));
            let url = format!("http://127.0.0.1:{port}/ota.bin");
            let saved = download_verified_ota_artifact_with_progress(
                &url,
                &expected_sha,
                &dest,
                |_, _, _| {},
            )
            .await
            .unwrap_or_else(|e| panic!("mode #{idx} failed: {e}"));
            let got = std::fs::read(&saved).unwrap();
            assert_eq!(got.len(), shared_payload.len(), "mode #{idx} size mismatch");
            assert_eq!(
                hex_lower_32(&Sha256::digest(&got)),
                expected_sha,
                "mode #{idx} sha256 mismatch"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn multi_mirror_failover_skips_unreachable_and_corrupted_primary_to_healthy_secondary() {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let good_payload: Vec<u8> = (0..16_384usize)
            .map(|i| ((i.wrapping_mul(73) ^ (i >> 3)) & 0xff) as u8)
            .collect();
        let expected_sha = hex_lower_32(&Sha256::digest(&good_payload));
        let bad_payload = vec![0x55u8; 4096];

        // 1. Unreachable local port (immediate connection refused)
        let dead_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = dead_listener.local_addr().unwrap().port();
        drop(dead_listener);

        // 2. Corrupted mirror returning wrong bytes (triggers SHA-256 mismatch)
        let bad_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let bad_port = bad_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = bad_listener.accept().await else {
                    break;
                };
                let body = bad_payload.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                });
            }
        });

        // 3. Healthy fallback mirror returning verified bytes
        let good_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let good_port = good_listener.local_addr().unwrap().port();
        let good_shared = std::sync::Arc::new(good_payload.clone());
        tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = good_listener.accept().await else {
                    break;
                };
                let body = std::sync::Arc::clone(&good_shared);
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = sock.write_all(hdr.as_bytes()).await;
                    let _ = sock.write_all(&body).await;
                });
            }
        });

        let dir = std::env::temp_dir().join(format!("kuku-ota-failover-{}", uuid::Uuid::new_v4()));
        let dest = dir.join("bundle.tar.gz");
        let candidates = vec![
            format!("http://127.0.0.1:{dead_port}/dead.tar.gz"),
            format!("http://127.0.0.1:{bad_port}/corrupted.tar.gz"),
        ];
        let fallback = format!("http://127.0.0.1:{good_port}/healthy.tar.gz");
        let saved = download_verified_ota_artifact_candidates_with_progress(
            &candidates,
            &fallback,
            &expected_sha,
            &dest,
            |_, _, _| {},
        )
        .await
        .expect("failover to healthy tertiary mirror must succeed");
        let got = std::fs::read(&saved).unwrap();
        assert_eq!(got, good_payload);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ota_http_client_builds_with_pure_rust_webpki_tls_without_platform_verifier() {
        let _c_default = build_ota_http_client(false)
            .expect("OTA HTTP client (proxy-aware) must build with preconfigured webpki-roots TLS");
        let _c_direct = build_ota_http_client(true)
            .expect("OTA HTTP client (direct) must build with preconfigured webpki-roots TLS");
    }

    #[test]
    fn verify_macho_header_enforces_exact_intel_x64_and_arm64_architecture_safety() {
        // Thin x86_64 (`MH_MAGIC_64` LE + `CPU_TYPE_X86_64 = 0x01000007` LE)
        let mut thin_x64 = [0u8; 32];
        thin_x64[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
        thin_x64[4..8].copy_from_slice(&0x0100_0007u32.to_le_bytes());
        assert!(verify_macho_header_for_arch(&thin_x64, "x86_64").is_ok());
        assert!(verify_macho_header_for_arch(&thin_x64, "aarch64").is_err());

        // Thin arm64 (`MH_MAGIC_64` LE + `CPU_TYPE_ARM64 = 0x0100000C` LE)
        let mut thin_arm64 = [0u8; 32];
        thin_arm64[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
        thin_arm64[4..8].copy_from_slice(&0x0100_000Cu32.to_le_bytes());
        assert!(verify_macho_header_for_arch(&thin_arm64, "aarch64").is_ok());
        assert!(verify_macho_header_for_arch(&thin_arm64, "x86_64").is_err());

        // Universal Fat binary (`FAT_MAGIC = 0xCAFEBABE` BE + 2 slices: x86_64 & arm64)
        let mut fat_univ = [0u8; 64];
        fat_univ[0..4].copy_from_slice(&0xCAFE_BABEu32.to_be_bytes());
        fat_univ[4..8].copy_from_slice(&2u32.to_be_bytes());
        fat_univ[8..12].copy_from_slice(&0x0100_0007u32.to_be_bytes());
        fat_univ[28..32].copy_from_slice(&0x0100_000Cu32.to_be_bytes());
        assert!(verify_macho_header_for_arch(&fat_univ, "x86_64").is_ok());
        assert!(verify_macho_header_for_arch(&fat_univ, "aarch64").is_ok());
    }

    #[test]
    fn verify_elf_header_enforces_x64_and_arm64_architecture_safety() {
        let make_elf_hdr = |class: u8, data: u8, machine: u16| -> [u8; 20] {
            let mut h = [0u8; 20];
            h[0..4].copy_from_slice(b"\x7fELF");
            h[4] = class;
            h[5] = data;
            h[18..20].copy_from_slice(&machine.to_le_bytes());
            h
        };

        let x64_hdr = make_elf_hdr(2, 1, 62);
        assert!(verify_elf_header(&x64_hdr, "x86_64").is_ok());
        assert!(verify_elf_header(&x64_hdr, "aarch64").is_err());

        let arm64_hdr = make_elf_hdr(2, 1, 183);
        assert!(verify_elf_header(&arm64_hdr, "aarch64").is_ok());
        assert!(verify_elf_header(&arm64_hdr, "x86_64").is_err());

        // Reject 32-bit, big-endian, non-ELF magic, and truncated headers
        assert!(verify_elf_header(&make_elf_hdr(1, 1, 62), "x86_64").is_err());
        assert!(verify_elf_header(&make_elf_hdr(2, 2, 183), "aarch64").is_err());
        assert!(verify_elf_header(b"MZ\x00\x00\x02\x01\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x3e\x00", "x86_64").is_err());
        assert!(verify_elf_header(b"\x7fELF\x02\x01", "x86_64").is_err());
    }

    #[test]
    fn linux_pkexec_positional_args_prevent_shell_interpolation() {
        let tricky_deb = Path::new("/tmp/kuku $(touch /tmp/pwn) `id`.deb");
        let deb_args = build_linux_deb_pkexec_args(tricky_deb);
        assert_eq!(deb_args[0], "/bin/sh");
        assert_eq!(deb_args[1], "-e");
        assert_eq!(deb_args[2], "-c");
        assert!(deb_args[3].to_string_lossy().contains("\"$1\""));
        assert!(!deb_args[3].to_string_lossy().contains("touch"));
        assert_eq!(deb_args[4], "_");
        assert_eq!(deb_args[5], tricky_deb.as_os_str());

        let staged = Path::new("/home/u/.local/share/kuku/updates/.stage $(id)");
        let target = Path::new("/opt/KuKu Remote.AppImage");
        let bin_args = build_linux_binary_install_pkexec_args(staged, target);
        assert_eq!(bin_args[0], "/bin/sh");
        assert_eq!(bin_args[1], "-e");
        assert_eq!(bin_args[2], "-c");
        let script = bin_args[3].to_string_lossy();
        assert!(script.contains("install -m 0755 -- \"$1\""));
        assert!(script.contains("\"$2\""));
        assert!(!script.contains(".stage"));
        assert_eq!(bin_args[4], "_");
        assert_eq!(bin_args[5], staged.as_os_str());
        assert_eq!(bin_args[6], target.as_os_str());
    }

    #[test]
    fn validate_staged_ui_entry_script_blocks_boot_loop_and_index_script() {
        let tmp =
            std::env::temp_dir().join(format!("kuku-ui-entry-validate-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(tmp.join("assets")).unwrap();
        std::fs::write(
            tmp.join("index.html"),
            r#"<!doctype html><html><head><script type="module" crossorigin src="./assets/index-123.js"></script></head><body><div id="root"></div></body></html>"#,
        )
        .unwrap();
        std::fs::write(
            tmp.join("assets/index-123.js"),
            "console.log('boot entry');",
        )
        .unwrap();
        std::fs::write(
            tmp.join("assets/boot-loop.js"),
            "export async function x(){ return invoke('get_hot_ui_boot_descriptor'); }",
        )
        .unwrap();
        std::fs::write(
            tmp.join("assets/main-abc.js"),
            "import React from 'react'; invoke('confirm_hot_ui_healthy');",
        )
        .unwrap();

        let err_boot = validate_staged_ui_entry_script(&tmp, "assets/boot-loop.js")
            .expect_err("must reject script containing get_hot_ui_boot_descriptor");
        assert!(err_boot.contains("get_hot_ui_boot_descriptor"));

        let err_index = validate_staged_ui_entry_script(&tmp, "assets/index-123.js")
            .expect_err("must reject script matching index.html module script");
        assert!(err_index.contains("index.html"));

        assert!(validate_staged_ui_entry_script(&tmp, "").is_err());
        assert!(validate_staged_ui_entry_script(&tmp, "/assets/main-abc.js").is_err());
        assert!(validate_staged_ui_entry_script(&tmp, "../assets/main-abc.js").is_err());

        validate_staged_ui_entry_script(&tmp, "assets/main-abc.js")
            .expect("valid React main-abc.js must pass");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn r2_custom_cdn_prefers_single_stream_while_github_and_origin_keep_parallel_ranges() {
        assert!(prefer_single_stream_full_get_for_cdn(
            "https://r2-dl.kukuvm.com/remote/v0.1.9.008/KuKu-Remote-windows-x64-setup.exe"
        ));
        assert!(!prefer_single_stream_full_get_for_cdn(
            "https://github.com/kukuvm/kuku-remote/releases/download/v0.1.9.008/app.exe"
        ));
        assert!(!prefer_single_stream_full_get_for_cdn(
            "https://objects.githubusercontent.com/github-production-release-asset-123/app.exe"
        ));
        assert!(!prefer_single_stream_full_get_for_cdn(
            "https://downloads.kukuvm.com/remote/v0.1.9.008/KuKu-Remote-windows-x64-setup.exe"
        ));
        assert!(!prefer_single_stream_full_get_for_cdn(
            "http://127.0.0.1:9999/test.bin"
        ));
    }

    #[cfg(not(any(
        target_os = "ios",
        all(target_os = "android", not(feature = "role-agent"))
    )))]
    #[test]
    fn is_hot_ui_version_blacklisted_detects_state_and_rollback_suppression() {
        let dir =
            std::env::temp_dir().join(format!("kuku-ui-blacklist-{}", uuid::Uuid::new_v4()));
        assert!(!is_hot_ui_version_blacklisted(&dir, "0.1.9.123"));
        assert!(!is_hot_ui_version_blacklisted(&dir, ""));

        let root = dir.join("hot_ui");
        let mut st = HotUiPersistedState {
            active_version: Some("0.1.9.123".into()),
            previous_good_version: None,
            pending_boot_attempts: 1,
            healthy_confirmed: false,
            blacklisted_versions: Vec::new(),
        };
        save_hot_ui_state(&root, &st).unwrap();
        assert!(!is_hot_ui_version_blacklisted(&dir, "0.1.9.123"));

        if split_ota_enabled() {
            // Official non-Lite builds: report boot failure blacklists `0.1.9.123` in state.json
            report_hot_ui_boot_failure_inner(&dir, "v0.1.9.123", "watchdog_8s_timeout");
        } else {
            // Community / Lite builds: `report_hot_ui_boot_failure_inner` is intentionally a no-op;
            // verify `is_hot_ui_version_blacklisted` still detects persisted `state.json` blacklist entries.
            report_hot_ui_boot_failure_inner(&dir, "v0.1.9.123", "watchdog_8s_timeout");
            assert!(!is_hot_ui_version_blacklisted(&dir, "0.1.9.123"));
            st.blacklisted_versions.push("0.1.9.123".into());
            save_hot_ui_state(&root, &st).unwrap();
        }
        assert!(is_hot_ui_version_blacklisted(&dir, "0.1.9.123"));
        assert!(is_hot_ui_version_blacklisted(&dir, "v0.1.9.123"));
        assert!(!is_hot_ui_version_blacklisted(&dir, "0.1.9.124"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn monotonic_progress_tracker_clamps_out_of_order_workers_and_mirror_fallback() {
        let tracker = std::sync::Arc::new(MonotonicProgressTracker::new(7));
        let e1 = tracker.record("checking", "0.1.9.010", 0, 0, 0, "checking");
        assert_eq!(e1.run_id, 7);
        assert_eq!(e1.seq, 1);
        assert_eq!(e1.percent, 0);

        let e2 = tracker.record("downloading", "0.1.9.010", 400, 1000, 100, "dl");
        assert_eq!(e2.seq, 2);
        assert_eq!(e2.downloaded_bytes, 400);
        assert_eq!(e2.percent, 40);

        // Out-of-order worker reporting smaller byte count must not regress
        let e3 = tracker.record("downloading", "0.1.9.010", 250, 1000, 90, "dl");
        assert_eq!(e3.seq, 3);
        assert_eq!(e3.downloaded_bytes, 400);
        assert_eq!(e3.percent, 40);

        // Mirror failover resetting to (0, 0) must preserve high-water mark
        let e4 = tracker.record("downloading", "0.1.9.010", 0, 0, 0, "failover");
        assert_eq!(e4.seq, 4);
        assert_eq!(e4.downloaded_bytes, 400);
        assert_eq!(e4.total_bytes, 1000);
        assert_eq!(e4.percent, 40);

        // Multi-threaded stress check for strict monotonicity of (seq, downloaded_bytes, percent)
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::<AppUpdateProgressEvent>::new()));
        let mut handles = Vec::new();
        for tid in 0..6u64 {
            let t = std::sync::Arc::clone(&tracker);
            let evs = std::sync::Arc::clone(&events);
            handles.push(std::thread::spawn(move || {
                for step in 0..20u64 {
                    let bytes = if step % 3 == 0 {
                        100 + tid * 10
                    } else {
                        400 + step * 30 + tid * 5
                    };
                    let ev = t.record("downloading", "0.1.9.010", bytes.min(1000), 1000, 500, "dl");
                    evs.lock().unwrap().push(ev);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let mut collected = events.lock().unwrap().clone();
        collected.sort_by_key(|e| e.seq);
        for w in collected.windows(2) {
            assert_eq!(w[1].seq, w[0].seq + 1);
            assert!(w[1].downloaded_bytes >= w[0].downloaded_bytes);
            assert!(w[1].percent >= w[0].percent);
        }

        let e_ver = tracker.record("verifying", "0.1.9.010", 1000, 1000, 0, "verifying");
        assert_eq!(e_ver.percent, 100);
        let e_done = tracker.record("done", "0.1.9.010", 1000, 1000, 0, "done");
        assert_eq!(e_done.seq, e_ver.seq + 1);
        assert_eq!(e_done.percent, 100);

        // MonotonicDownloadReporter must not emit 0 on failover after partial progress
        let recorded = std::sync::Arc::new(std::sync::Mutex::new(Vec::<(u64, u64, u64)>::new()));
        let rec_clone = std::sync::Arc::clone(&recorded);
        let reporter = MonotonicDownloadReporter::new(std::sync::Arc::new(move |dl, tot, bps| {
            rec_clone.lock().unwrap().push((dl, tot, bps));
        }));
        reporter.report_initial_or_preserve(1000);
        reporter.report_throttled(600, 1000, 120, 0);
        reporter.report_initial_or_preserve(0);
        reporter.report_throttled(200, 1000, 80, 0);
        let got = recorded.lock().unwrap();
        assert_eq!(got[0], (0, 1000, 0));
        assert_eq!(got[1], (600, 1000, 120));
        assert_eq!(got.len(), 3, "failover report_initial_or_preserve must not emit 0");
        assert_eq!(got[2], (600, 1000, 80));
    }

    #[test]
    fn ota_coordinator_single_flight_and_persisted_failure_roundtrip() {
        let dir =
            std::env::temp_dir().join(format!("kuku-ota-coord-{}", uuid::Uuid::new_v4()));
        let coord = OtaUpdateCoordinator::new();

        let run_id = match coord.acquire_or_active(Some(&dir)) {
            OtaAcquireResult::Acquired { run_id } => run_id,
            OtaAcquireResult::Active(v) => panic!("expected Acquired, got {v:?}"),
        };
        assert_eq!(run_id, 1);
        assert!(coord.is_in_flight());

        let ev = coord
            .emit_progress(
                None,
                Some(run_id),
                OtaProgressUpdate {
                    stage: "downloading",
                    version: "0.1.9.020",
                    downloaded_bytes: 512,
                    total_bytes: 1024,
                    speed_bps: 256,
                    detail: "downloading",
                },
            )
            .expect("active run emission must succeed");
        assert_eq!(ev.run_id, 1);
        assert_eq!(ev.seq, 1);
        assert_eq!(ev.percent, 50);

        // Stale run_id must be ignored
        assert!(
            coord
                .emit_progress(
                    None,
                    Some(999),
                    OtaProgressUpdate {
                        stage: "downloading",
                        version: "0.1.9.020",
                        downloaded_bytes: 10,
                        total_bytes: 100,
                        speed_bps: 0,
                        detail: "stale",
                    },
                )
                .is_none()
        );

        // Concurrent acquire must return Active with latest_progress
        match coord.acquire_or_active(Some(&dir)) {
            OtaAcquireResult::Active(view) => {
                assert!(view.in_flight);
                assert_eq!(view.run_id, 1);
                assert_eq!(view.latest_progress, Some(ev.clone()));
                assert!(view.last_failure.is_none());
            }
            OtaAcquireResult::Acquired { run_id } => {
                panic!("must not acquire second run while in flight: {run_id}");
            }
        }

        let failure = PersistedOtaFailure {
            version: "0.1.9.020".to_owned(),
            stage: "downloading".to_owned(),
            error: "all mirrors failed".to_owned(),
            mirror_errors: vec![
                "mirror #1/2 (https://m1.example): timeout".to_owned(),
                "mirror #2/2 (https://m2.example): HTTP 404".to_owned(),
            ],
            platform_slot: "linux-x86_64".to_owned(),
            timestamp_ms: 1_700_000_000_000,
        };
        coord.finish_run(run_id, Some(&dir), Some(&failure));
        assert!(!coord.is_in_flight());
        assert!(last_ota_failure_path(&dir).is_file());

        let state_after_fail = coord.get_app_update_state(Some(&dir));
        assert!(!state_after_fail.in_flight);
        assert_eq!(state_after_fail.run_id, 1);
        assert_eq!(state_after_fail.latest_progress, Some(ev));
        assert_eq!(state_after_fail.last_failure, Some(failure.clone()));

        // Serde roundtrip + #[serde(default)] compatibility for legacy AppUpdateProgressEvent
        let state_json = serde_json::to_string(&state_after_fail).unwrap();
        let decoded_state: AppUpdateStateView = serde_json::from_str(&state_json).unwrap();
        assert_eq!(decoded_state, state_after_fail);

        let legacy_ev_json = r#"{"stage":"downloading","version":"0.1.9.001","downloaded_bytes":10,"total_bytes":20,"percent":50,"speed_bps":5,"detail":"ok"}"#;
        let legacy_ev: AppUpdateProgressEvent = serde_json::from_str(legacy_ev_json).unwrap();
        assert_eq!(legacy_ev.run_id, 0);
        assert_eq!(legacy_ev.seq, 0);

        // Second run succeeds -> clears persisted failure
        let run2 = match coord.acquire_or_active(Some(&dir)) {
            OtaAcquireResult::Acquired { run_id } => run_id,
            OtaAcquireResult::Active(v) => panic!("expected Acquired run 2, got {v:?}"),
        };
        assert_eq!(run2, 2);
        coord.finish_run(run2, Some(&dir), None);
        assert!(!last_ota_failure_path(&dir).exists());
        assert!(coord.get_app_update_state(Some(&dir)).last_failure.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn mirror_error_collection_includes_final_mirror_error() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let dead_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_port = dead_listener.local_addr().unwrap().port();
        drop(dead_listener);

        let not_found_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let not_found_port = not_found_listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            for _ in 0..4 {
                let Ok((mut sock, _)) = not_found_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    let _ = sock.read(&mut buf).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .await;
                });
            }
        });

        let dir =
            std::env::temp_dir().join(format!("kuku-ota-mirror-errs-{}", uuid::Uuid::new_v4()));
        let dest = dir.join("missing.bin");
        let candidates = vec![format!("http://127.0.0.1:{dead_port}/m1.bin")];
        let fallback = format!("http://127.0.0.1:{not_found_port}/m2.bin");

        let err = download_verified_ota_artifact_candidates_detailed(
            &candidates,
            &fallback,
            "",
            &dest,
            |_, _, _| {},
        )
        .await
        .expect_err("all mirrors failing must return OtaDownloadError");

        assert_eq!(err.mirror_errors.len(), 2);
        assert!(err.mirror_errors[0].contains("mirror #1/2"));
        assert!(err.mirror_errors[1].contains("mirror #2/2"));
        assert!(err.mirror_errors[1].contains("404"));
        assert!(err.message.contains("404"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn temp_file_guard_atomic_replace_and_pkexec_trap_cleanup() {
        let dir =
            std::env::temp_dir().join(format!("kuku-ota-guard-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();

        // 1. TempFileGuard removes temp file when dropped without disarm()
        let dropped_tmp = dir.join("aborted.part.1");
        std::fs::write(&dropped_tmp, b"partial").unwrap();
        {
            let _guard = TempFileGuard::new(dropped_tmp.clone());
        }
        assert!(!dropped_tmp.exists(), "TempFileGuard must delete undisarmed file on drop");

        // 2. TempFileGuard preserves file after disarm() and atomic_replace_file swaps cleanly
        let staged_tmp = dir.join("good.part.2");
        let target_file = dir.join("installed.bin");
        std::fs::write(&target_file, b"old-binary").unwrap();
        std::fs::write(&staged_tmp, b"new-binary").unwrap();
        {
            let mut guard = TempFileGuard::new(staged_tmp.clone());
            atomic_replace_file(guard.path(), &target_file).unwrap();
            guard.disarm();
        }
        assert!(!staged_tmp.exists());
        assert_eq!(std::fs::read(&target_file).unwrap(), b"new-binary");

        // 3. build_linux_binary_install_pkexec_args includes POSIX trap cleanup
        let staged = dir.join("missing-src");
        let target = dir.join("pkexec-target");
        let args = build_linux_binary_install_pkexec_args(&staged, &target);
        let script = args[3].to_string_lossy();
        assert!(script.contains("trap cleanup EXIT INT TERM HUP"));
        assert!(script.contains("rm -f -- \"$tmp\""));

        #[cfg(unix)]
        {
            let status = std::process::Command::new(&args[0])
                .args(&args[1..])
                .status()
                .unwrap();
            assert!(!status.success(), "missing staged source must fail");
            let leftover_stage = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().contains(".kuku-stage."));
            assert!(!leftover_stage, "POSIX trap must clean up .kuku-stage.$$ on failure");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn native_full_installer_artifact_rejects_ui_and_core_bundles_and_preserves_url_ext() {
        for os in ["linux", "windows", "macos", "android", "ios"] {
            assert!(!is_native_full_installer_artifact_for_os(
                "ui-bundle-0.1.9.014.tar.gz",
                "https://downloads.kukuvm.com/ota/ui-bundle-0.1.9.014.tar.gz",
                os,
            ));
            assert!(!is_native_full_installer_artifact_for_os(
                "kuku-remote-core-linux-x64-0.1.9.014.gz",
                "https://downloads.kukuvm.com/ota/kuku-remote-core-linux-x64-0.1.9.014.gz?v=1",
                os,
            ));
            assert!(!is_native_full_installer_artifact_for_os("", "", os));
        }

        assert!(is_native_full_installer_artifact_for_os(
            "kuku-remote_0.1.9.014_amd64.deb",
            "https://downloads.kukuvm.com/dl/kuku-remote_0.1.9.014_amd64.deb?sig=abc",
            "linux",
        ));
        assert!(is_native_full_installer_artifact_for_os(
            "",
            "https://downloads.kukuvm.com/dl/kuku-remote_0.1.9.014_amd64.AppImage?sig=abc#top",
            "linux",
        ));
        assert!(!is_native_full_installer_artifact_for_os(
            "kuku-remote_0.1.9.014_amd64.tar.gz",
            "https://downloads.kukuvm.com/dl/kuku-remote_0.1.9.014_amd64.tar.gz",
            "linux",
        ));
        assert_eq!(
            resolve_ota_artifact_safe_name(
                "",
                "https://downloads.kukuvm.com/releases/kuku-remote_0.1.9.014_amd64.deb?token=xyz#frag",
                "0.1.9.014",
            ),
            "kuku-remote_0.1.9.014_amd64.deb"
        );
    }

    #[test]
    fn parse_content_range_start_validates_strict_range_headers() {
        assert_eq!(
            parse_content_range_start("bytes 100-199/200"),
            Some((100, Some(200)))
        );
        assert_eq!(
            parse_content_range_start("  Bytes 0-0/1  "),
            Some((0, Some(1)))
        );
        assert_eq!(
            parse_content_range_start("bytes 512-1023/*"),
            Some((512, None))
        );
        // Unsatisfied range (`*/total`), inverted bounds, overflow, zero total, malformed.
        assert_eq!(parse_content_range_start("bytes */200"), None);
        assert_eq!(parse_content_range_start("bytes 200-100/300"), None);
        assert_eq!(parse_content_range_start("bytes 100-200/200"), None);
        assert_eq!(parse_content_range_start("bytes 0-0/0"), None);
        assert_eq!(parse_content_range_start("items 0-10/20"), None);
        assert_eq!(parse_content_range_start("bytes 0-10"), None);
        assert_eq!(parse_content_range_start(""), None);
        assert_eq!(parse_content_range_start("bytes abc-def/100"), None);
    }

    #[tokio::test]
    async fn single_stream_ota_resumes_on_valid_206_and_aborts_on_bad_resume_responses() {
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        #[derive(Clone, Copy)]
        enum ResumeMode {
            Valid206,
            Returns200,
            Returns416,
            MismatchedOffset,
        }

        let payload: Vec<u8> = (0..16_384usize)
            .map(|i| ((i.wrapping_mul(73) ^ (i >> 5)) & 0xff) as u8)
            .collect();
        let expected_sha = hex_lower_32(&Sha256::digest(&payload));
        let split_at = 4_096usize;
        let dir = std::env::temp_dir().join(format!("kuku-ota-resume-{}", uuid::Uuid::new_v4()));
        let _ = std::fs::create_dir_all(&dir);

        for (idx, mode) in [
            ResumeMode::Valid206,
            ResumeMode::Returns200,
            ResumeMode::Returns416,
            ResumeMode::MismatchedOffset,
        ]
        .into_iter()
        .enumerate()
        {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = listener.local_addr().unwrap().port();
            let data = payload.clone();
            let srv = tokio::spawn(async move {
                let mut req_num = 0usize;
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        break;
                    };
                    let mut req_buf = vec![0u8; 4096];
                    let n = match sock.read(&mut req_buf).await {
                        Ok(n) if n > 0 => n,
                        _ => continue,
                    };
                    let req = String::from_utf8_lossy(&req_buf[..n]).into_owned();
                    let range_hdr = req.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.eq_ignore_ascii_case("range").then(|| v.trim().to_owned())
                    });
                    req_num += 1;
                    let total = data.len();
                    if req_num == 1 && range_hdr.is_none() {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&data[..split_at]).await;
                        let _ = sock.shutdown().await;
                        continue;
                    }
                    assert_eq!(range_hdr.as_deref(), Some("bytes=4096-"));
                    match mode {
                        ResumeMode::Valid206 => {
                            let rest = &data[split_at..];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {split_at}-{}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                total - 1,
                                rest.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(rest).await;
                        }
                        ResumeMode::Returns200 => {
                            let hdr = format!(
                                "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(&data).await;
                        }
                        ResumeMode::Returns416 => {
                            let hdr = format!(
                                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                        }
                        ResumeMode::MismatchedOffset => {
                            let rest = &data[split_at + 128..];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {}-{}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                split_at + 128,
                                total - 1,
                                rest.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(rest).await;
                        }
                    }
                    let _ = sock.shutdown().await;
                    break;
                }
            });

            let url = format!("http://127.0.0.1:{port}/ota.bin");
            let cli = build_ota_http_client(true).unwrap();
            let resp = cli.get(&url).send().await.unwrap();
            let tmp_path = dir.join(format!("resume-{idx}.part"));
            let reporter = std::sync::Arc::new(MonotonicDownloadReporter::new(std::sync::Arc::new(
                |_, _, _| {},
            )));
            let res = stream_ota_single_response_to_file(
                resp,
                &url,
                &tmp_path,
                &expected_sha,
                false,
                reporter,
            )
            .await;

            match mode {
                ResumeMode::Valid206 => {
                    assert!(res.is_ok(), "expected valid 206 resume to succeed: {res:?}");
                    assert_eq!(std::fs::read(&tmp_path).unwrap(), payload);
                }
                ResumeMode::Returns200 => {
                    let err = res.unwrap_err();
                    assert!(err.contains("206"), "unexpected error: {err}");
                    assert_eq!(std::fs::metadata(&tmp_path).unwrap().len(), split_at as u64);
                }
                ResumeMode::Returns416 => {
                    let err = res.unwrap_err();
                    assert!(err.contains("416"), "unexpected error: {err}");
                    assert_eq!(std::fs::metadata(&tmp_path).unwrap().len(), split_at as u64);
                }
                ResumeMode::MismatchedOffset => {
                    let err = res.unwrap_err();
                    assert!(err.contains("偏移不匹配"), "unexpected error: {err}");
                    assert_eq!(std::fs::metadata(&tmp_path).unwrap().len(), split_at as u64);
                }
            }
            let _ = srv.await;
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ota_disk_full_detection_and_superseded_installer_pruning() {
        assert!(is_ota_disk_full_error(
            "创建临时更新包失败: No space left on device (os error 28)"
        ));
        assert!(is_ota_disk_full_error("write failed: os error 112"));
        assert!(is_ota_disk_full_error("INSUFFICIENT_STORAGE: disk full"));
        assert!(!is_ota_disk_full_error("connection reset by peer"));
        assert!(format_ota_disk_full_error().starts_with("INSUFFICIENT_STORAGE:"));

        let dir = std::env::temp_dir().join(format!(
            "kuku-ota-prune-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let stale_apk = dir.join("old.apk");
        let stale_part = dir.join("new.apk.part.123");
        let stale_dmg = dir.join("old.dmg");
        let keep_apk = dir.join("kuku-remote-full-android-arm64.apk");
        let unrelated = dir.join("notes.txt");
        std::fs::write(&stale_apk, vec![1u8; 2048]).unwrap();
        std::fs::write(&stale_part, vec![2u8; 1024]).unwrap();
        std::fs::write(&stale_dmg, vec![3u8; 512]).unwrap();
        std::fs::write(&keep_apk, vec![4u8; 4096]).unwrap();
        std::fs::write(&unrelated, vec![5u8; 64]).unwrap();

        let freed = prune_superseded_ota_installers(
            &dir,
            Some("kuku-remote-full-android-arm64.apk"),
        );
        assert_eq!(freed, 2048 + 1024 + 512);
        assert!(!stale_apk.exists());
        assert!(!stale_part.exists());
        assert!(!stale_dmg.exists());
        assert!(keep_apk.exists());
        assert!(unrelated.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn response_206_without_accept_ranges_activates_parallel_unless_explicitly_none() {
        use reqwest::header::{ACCEPT_RANGES, CONTENT_RANGE, HeaderMap, HeaderValue};
        use sha2::{Digest, Sha256};
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let mut hdr_missing = HeaderMap::new();
        hdr_missing.insert(
            CONTENT_RANGE,
            HeaderValue::from_static("bytes 0-0/10485760"),
        );
        assert_eq!(parse_probe_206_total_len(&hdr_missing), Some(10_485_760));

        let mut hdr_none = hdr_missing.clone();
        hdr_none.insert(ACCEPT_RANGES, HeaderValue::from_static("none"));
        assert_eq!(parse_probe_206_total_len(&hdr_none), None);

        let mut hdr_bytes = hdr_missing.clone();
        hdr_bytes.insert(ACCEPT_RANGES, HeaderValue::from_static("bytes"));
        assert_eq!(parse_probe_206_total_len(&hdr_bytes), Some(10_485_760));

        // End-to-end mock server omitting Accept-Ranges on 206 must receive sub-range requests.
        let payload: Vec<u8> = (0..2_359_296usize)
            .map(|i| ((i.wrapping_mul(97) ^ (i >> 6)) & 0xff) as u8)
            .collect();
        let expected_sha = hex_lower_32(&Sha256::digest(&payload));
        let shared_payload = std::sync::Arc::new(payload);
        let sub_range_hits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits_srv = std::sync::Arc::clone(&sub_range_hits);
        tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let data = std::sync::Arc::clone(&shared_payload);
                let hits = std::sync::Arc::clone(&hits_srv);
                tokio::spawn(async move {
                    let mut req_buf = Vec::new();
                    let mut b = [0u8; 1024];
                    loop {
                        let Ok(n) = sock.read(&mut b).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        req_buf.extend_from_slice(&b[..n]);
                        if req_buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let req_text = String::from_utf8_lossy(&req_buf);
                    let range_hdr = req_text.lines().find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("range")
                            .then(|| v.trim().to_owned())
                    });
                    let total = data.len();
                    if let Some(r) = range_hdr {
                        if r != "bytes=0-0" {
                            hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        }
                        let spec = r.strip_prefix("bytes=").unwrap_or("0-0");
                        let (s_str, e_str) = spec.split_once('-').unwrap_or(("0", "0"));
                        let start = s_str.parse::<usize>().unwrap_or(0).min(total - 1);
                        let end = e_str.parse::<usize>().unwrap_or(total - 1).min(total - 1);
                        let slice = &data[start..=end];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(slice).await;
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n"
                        );
                        let _ = sock.write_all(hdr.as_bytes()).await;
                        let _ = sock.write_all(&data).await;
                    }
                });
            }
        });

        let dir = std::env::temp_dir().join(format!("kuku-ota-206-{}", uuid::Uuid::new_v4()));
        let dest = dir.join("artifact.bin");
        let url = format!("http://127.0.0.1:{port}/ota.bin");
        let saved =
            download_verified_ota_artifact_with_progress(&url, &expected_sha, &dest, |_, _, _| {})
                .await
                .expect("206 without Accept-Ranges must succeed via parallel range download");
        assert!(
            sub_range_hits.load(std::sync::atomic::Ordering::SeqCst) > 1,
            "expected parallel sub-range requests when 206 omits Accept-Ranges"
        );
        assert_eq!(
            hex_lower_32(&Sha256::digest(std::fs::read(&saved).unwrap())),
            expected_sha
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn order_ota_mirror_candidates_prefers_kuku_cdn_ahead_of_github() {
        let with_downloads = vec![
            "https://github.com/kukuvm/kuku-remote/releases/download/v1/app.exe".to_owned(),
            "https://r2-dl.kukuvm.com/remote/v1/app.exe".to_owned(),
            "https://downloads.kukuvm.com/remote/v1/app.exe".to_owned(),
        ];
        assert_eq!(
            order_ota_mirror_candidates(with_downloads),
            vec![
                "https://downloads.kukuvm.com/remote/v1/app.exe",
                "https://r2-dl.kukuvm.com/remote/v1/app.exe",
                "https://github.com/kukuvm/kuku-remote/releases/download/v1/app.exe",
            ]
        );

        let without_downloads = vec![
            "https://github.com/kukuvm/kuku-remote/releases/download/v1/app.exe".to_owned(),
            "https://mirror.example.com/app.exe".to_owned(),
        ];
        assert_eq!(
            order_ota_mirror_candidates(without_downloads.clone()),
            without_downloads
        );

        let sha = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
        let (det, is_det) = deterministic_ota_part_path(Path::new("/tmp/app.exe"), sha);
        assert!(is_det);
        assert!(det.to_string_lossy().ends_with("app.part.0123456789abcdef"));
    }

    #[test]
    fn resolve_host_update_channel_reads_ui_preferences_and_sanitizes() {
        let dir = std::env::temp_dir().join(format!(
            "kuku-ota-channel-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();

        assert_eq!(resolve_host_update_channel(&dir), "stable");

        let expected_dev = if split_ota_enabled() { "dev" } else { "stable" };

        std::fs::write(
            dir.join("ui_preferences.json"),
            r#"{"update_channel":"dev"}"#,
        )
        .unwrap();
        assert_eq!(resolve_host_update_channel(&dir), expected_dev);

        std::fs::write(
            dir.join("ui_preferences.json"),
            r#"{"update_channel":"CANARY"}"#,
        )
        .unwrap();
        assert_eq!(resolve_host_update_channel(&dir), expected_dev);

        std::fs::write(
            dir.join("ui_preferences.json"),
            r#"{"update_channel":"unexpected-branch"}"#,
        )
        .unwrap();
        assert_eq!(resolve_host_update_channel(&dir), "stable");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(all(feature = "role-agent", feature = "cloud"))]
    #[tokio::test]
    async fn remote_check_host_self_update_respects_persisted_dev_channel() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        if !split_ota_enabled() || is_community_build() {
            return;
        }

        let dir = std::env::temp_dir().join(format!(
            "kuku-remote-ota-dev-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("ui_preferences.json"),
            r#"{"update_channel":"dev"}"#,
        )
        .unwrap();

        let recorded_paths = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let rec_srv = std::sync::Arc::clone(&recorded_paths);
        let srv = tokio::spawn(async move {
            while let Ok((mut sock, _)) = listener.accept().await {
                let rec = std::sync::Arc::clone(&rec_srv);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        let Ok(n) = sock.read(&mut chunk).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        if buf.windows(4).any(|w| w == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let req = String::from_utf8_lossy(&buf);
                    let path = req
                        .lines()
                        .next()
                        .and_then(|l| l.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_owned();
                    if path.starts_with("/v1/releases/")
                        && let Ok(mut g) = rec.lock()
                    {
                        g.push(path.clone());
                    }
                    let (status, body) = if path.starts_with("/v1/releases/latest") {
                        (
                            "200 OK",
                            format!(
                                r#"{{"version":"9.9.9.999","fileName":"kuku.dmg","fileSizeBytes":4096,"sha256":"","downloadUrl":"http://127.0.0.1:{port}/kuku.dmg","mirrors":[]}}"#
                            ),
                        )
                    } else if path.starts_with("/v1/releases/ota-manifest") {
                        ("404 Not Found", r#"{"error":"not found"}"#.to_owned())
                    } else {
                        ("200 OK", r#"{"items":[]}"#.to_owned())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });

        let msg = remote_check_host_self_update(&dir, &format!("http://127.0.0.1:{port}"))
            .await
            .expect("remote_check_host_self_update should succeed");
        match msg {
            kuku_proto::KrpRpcMessage::RemoteSelfUpdateStatus {
                latest_version,
                stage,
                ..
            } => {
                assert_eq!(latest_version.as_deref(), Some("9.9.9.999"));
                assert_eq!(stage, "available");
            }
            other => panic!("unexpected RPC message: {other:?}"),
        }

        let paths = recorded_paths.lock().unwrap().clone();
        assert_eq!(paths.len(), 2, "expected manifest + latest fallback, got: {paths:?}");
        assert!(
            paths[0].starts_with("/v1/releases/ota-manifest?") && paths[0].contains("channel=dev"),
            "ota-manifest request did not send channel=dev: {}",
            paths[0]
        );
        assert!(
            paths[1].starts_with("/v1/releases/latest?") && paths[1].contains("channel=dev"),
            "latest fallback request did not send channel=dev: {}",
            paths[1]
        );

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
