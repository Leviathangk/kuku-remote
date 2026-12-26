//! USB Portable Mode resolution, `kuku-portable.toml` policy, zero-host-trace guards,
//! FAT32/exFAT-resilient atomic writes, and `piv-binding.pub.json` persistence (`docs/22` §3).

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};
use std::time::Duration;

use rand::RngCore;
use serde::{Deserialize, Serialize};

pub const PORTABLE_CONFIG_FILE: &str = "kuku-portable.toml";
pub const PORTABLE_MARKER_FILE: &str = ".kuku-portable";
pub const PORTABLE_DATA_SUBDIR: &str = "kuku-data";
pub const PIV_BINDING_META_FILE: &str = "piv-binding.pub.json";
pub const PORTABLE_VAULT_FILE: &str = "vault.enc";
pub const PORTABLE_PREFS_PUBLIC_FILE: &str = "prefs.public.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortableModeStatus {
    Standard,
    PortableWritable,
    PortableReadOnlyRam,
    PortableReadOnlyAbort,
}

impl PortableModeStatus {
    pub fn is_portable(self) -> bool {
        !matches!(self, Self::Standard)
    }

    pub fn is_read_only(self) -> bool {
        matches!(self, Self::PortableReadOnlyRam | Self::PortableReadOnlyAbort)
    }

    pub fn is_read_only_ram(self) -> bool {
        matches!(self, Self::PortableReadOnlyRam)
    }

    pub fn is_read_only_abort(self) -> bool {
        matches!(self, Self::PortableReadOnlyAbort)
    }
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn is_safe_portable_rel_data_dir(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with('/') || trimmed.starts_with('\\') {
        return false;
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    if trimmed.split(['/', '\\']).any(|seg| seg == "..") {
        return false;
    }
    let p = Path::new(trimmed);
    if p.is_absolute() {
        return false;
    }
    !p.components().any(|c| {
        matches!(
            c,
            std::path::Component::ParentDir
                | std::path::Component::RootDir
                | std::path::Component::Prefix(_)
        )
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortableConfig {
    pub schema_version: u32,
    pub data_dir: String,
    pub read_only_fallback: String,
    pub require_piv_to_unlock: bool,
    pub portable_allow_host_mode: bool,
    pub clear_clipboard_on_lock: bool,
    pub memory_only_logs: bool,
    pub write_coalesce_secs: u64,
    pub preferred_auth_slot: String,
    pub preferred_key_mgmt_slot: String,
    pub touch_policy: String,
    pub removal_policy: String,
    pub pin_retry_guard_threshold: u8,
}

impl Default for PortableConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            data_dir: "./kuku-data".to_owned(),
            read_only_fallback: "ram_only".to_owned(),
            require_piv_to_unlock: true,
            portable_allow_host_mode: false,
            clear_clipboard_on_lock: true,
            memory_only_logs: true,
            write_coalesce_secs: 10,
            preferred_auth_slot: "9A".to_owned(),
            preferred_key_mgmt_slot: "9D".to_owned(),
            touch_policy: "cached_15s".to_owned(),
            removal_policy: "lock_and_disconnect".to_owned(),
            pin_retry_guard_threshold: 2,
        }
    }
}

impl PortableConfig {
    pub fn to_toml_string(&self) -> String {
        format!(
            "schema_version = {}\n\n[portable]\ndata_dir = {:?}\nread_only_fallback = {:?}\nrequire_piv_to_unlock = {}\nportable_allow_host_mode = {}\nclear_clipboard_on_lock = {}\nmemory_only_logs = {}\nwrite_coalesce_secs = {}\n\n[piv]\npreferred_auth_slot = {:?}\npreferred_key_mgmt_slot = {:?}\ntouch_policy = {:?}\nremoval_policy = {:?}\npin_retry_guard_threshold = {}\n",
            self.schema_version,
            self.data_dir,
            self.read_only_fallback,
            self.require_piv_to_unlock,
            self.portable_allow_host_mode,
            self.clear_clipboard_on_lock,
            self.memory_only_logs,
            self.write_coalesce_secs,
            self.preferred_auth_slot,
            self.preferred_key_mgmt_slot,
            self.touch_policy,
            self.removal_policy,
            self.pin_retry_guard_threshold
        )
    }

    pub fn parse_toml_str(raw: &str) -> Self {
        let mut cfg = Self::default();
        for line in raw.lines() {
            let trimmed = strip_toml_comment(line).trim();
            if trimmed.is_empty() || trimmed.starts_with('[') {
                continue;
            }
            let Some((k, v)) = trimmed.split_once('=') else {
                continue;
            };
            let key = k.trim();
            let val = v.trim();
            let unquoted = val
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| val.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(val);
            match key {
                "schema_version" => {
                    if let Ok(n) = unquoted.parse::<u32>() {
                        cfg.schema_version = n;
                    }
                }
                "data_dir" if !unquoted.is_empty() => {
                    if is_safe_portable_rel_data_dir(unquoted) {
                        cfg.data_dir = unquoted.to_owned();
                    } else {
                        tracing::warn!(
                            raw_data_dir = unquoted,
                            "rejected unsafe portable data_dir (absolute or '..' path); keeping default"
                        );
                    }
                }
                "read_only_fallback" if !unquoted.is_empty() => {
                    cfg.read_only_fallback = unquoted.to_owned();
                }
                "require_piv_to_unlock" => {
                    if let Ok(b) = unquoted.parse::<bool>() {
                        cfg.require_piv_to_unlock = b;
                    }
                }
                "portable_allow_host_mode" => {
                    if let Ok(b) = unquoted.parse::<bool>() {
                        cfg.portable_allow_host_mode = b;
                    }
                }
                "clear_clipboard_on_lock" => {
                    if let Ok(b) = unquoted.parse::<bool>() {
                        cfg.clear_clipboard_on_lock = b;
                    }
                }
                "memory_only_logs" => {
                    if let Ok(b) = unquoted.parse::<bool>() {
                        cfg.memory_only_logs = b;
                    }
                }
                "write_coalesce_secs" => {
                    if let Ok(n) = unquoted.parse::<u64>() {
                        cfg.write_coalesce_secs = n.clamp(1, 300);
                    }
                }
                "preferred_auth_slot" if !unquoted.is_empty() => {
                    cfg.preferred_auth_slot = unquoted.to_ascii_uppercase();
                }
                "preferred_key_mgmt_slot" if !unquoted.is_empty() => {
                    cfg.preferred_key_mgmt_slot = unquoted.to_ascii_uppercase();
                }
                "touch_policy" if !unquoted.is_empty() => {
                    cfg.touch_policy = unquoted.to_owned();
                }
                "removal_policy" if !unquoted.is_empty() => {
                    cfg.removal_policy = unquoted.to_owned();
                }
                "pin_retry_guard_threshold" => {
                    if let Ok(n) = unquoted.parse::<u8>() {
                        cfg.pin_retry_guard_threshold = n.clamp(1, 5);
                    }
                }
                _ => {}
            }
        }
        cfg
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct PivBoundKeyMeta {
    pub key_id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub auth_slot: String,
    #[serde(default)]
    pub key_mgmt_slot: String,
    #[serde(default)]
    pub auth_pubkey_fp_hex: String,
    #[serde(default)]
    pub km_pubkey_hex: String,
    #[serde(default)]
    pub cloud_base_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct PivBindingPublicMeta {
    pub schema_version: u32,
    #[serde(default)]
    pub cloud_base_url: String,
    #[serde(default)]
    pub keys: Vec<PivBoundKeyMeta>,
    #[serde(default)]
    pub updated_at_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ResolvedDataDir {
    pub path: PathBuf,
    pub mode: PortableModeStatus,
    pub exe_dir: Option<PathBuf>,
    pub config: Option<PortableConfig>,
    pub fatal_error: Option<String>,
}

fn suppress_os_core_dumps() {
    #[cfg(unix)]
    unsafe {
        let rlim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        let _ = libc::setrlimit(libc::RLIMIT_CORE, &rlim);
    }
    #[cfg(target_os = "windows")]
    unsafe {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn SetErrorMode(u_mode: u32) -> u32;
        }
        // SEM_FAILCRITICALERRORS (0x0001) | SEM_NOGPFAULTERRORBOX (0x0002)
        let _ = SetErrorMode(0x0001 | 0x0002);
    }
}

fn resolve_unwritable_portable_status(
    cfg: Option<&PortableConfig>,
    target_dir: &Path,
) -> (PortableModeStatus, Option<String>) {
    let abort_configured = cfg.is_some_and(|c| {
        c.read_only_fallback
            .trim()
            .eq_ignore_ascii_case("abort")
    });
    if abort_configured {
        let msg = format!(
            "Portable data directory '{}' is read-only and read_only_fallback = \"abort\" is configured; refusing RAM fallback",
            target_dir.display()
        );
        tracing::error!("{msg}");
        (PortableModeStatus::PortableReadOnlyAbort, Some(msg))
    } else {
        (PortableModeStatus::PortableReadOnlyRam, None)
    }
}

static PORTABLE_RUNTIME: OnceLock<RwLock<Option<ResolvedDataDir>>> = OnceLock::new();

/// Resolves the directory beside the running executable (stepping out of `.app/Contents/MacOS`
/// on macOS so `KuKu-Remote-Portable.app` and `kuku-data/` live side-by-side on USB drives).
pub fn resolve_portable_exe_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let parent = exe.parent()?.to_path_buf();
    #[cfg(target_os = "macos")]
    {
        if parent.file_name().and_then(|s| s.to_str()) == Some("MacOS")
            && let Some(contents) = parent.parent()
            && contents.file_name().and_then(|s| s.to_str()) == Some("Contents")
            && let Some(app_bundle) = contents.parent()
            && app_bundle
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
            && let Some(usb_root) = app_bundle.parent()
        {
            return Some(usb_root.to_path_buf());
        }
    }
    Some(parent)
}

fn standard_os_data_dir() -> PathBuf {
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .or_else(|| std::env::var_os("LOCALAPPDATA"))
            .or_else(|| std::env::var_os("USERPROFILE"))
            .or_else(|| std::env::var_os("HOME"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
    } else {
        std::env::var_os("HOME")
            .or_else(|| std::env::var_os("APPDATA"))
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
    };
    let dir = if cfg!(target_os = "macos") {
        base.join("Library/Application Support/com.kukuvm.remote")
    } else if cfg!(target_os = "windows") {
        base.join("KuKuRemote")
    } else {
        base.join(".config/kuku-remote")
    };
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn probe_dir_writable(dir: &Path) -> bool {
    if !dir.exists() && fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe_name = format!(".kuku_rw_probe_{}_{}", std::process::id(), rand::rng().next_u64());
    let probe_path = dir.join(probe_name);
    match OpenOptions::new().write(true).create_new(true).open(&probe_path) {
        Ok(mut f) => {
            let ok = f.write_all(b"1").is_ok();
            drop(f);
            let _ = fs::remove_file(&probe_path);
            ok
        }
        Err(_) => false,
    }
}

/// Deterministic portable discovery (`docs/22` §3.1):
/// 1. Explicit `cli_data_dir` or `KUKU_REMOTE_DATA_DIR`
/// 2. Sibling portable triggers (`--portable`, `compile_portable_default`, `kuku-portable.toml`,
///    `.kuku-portable`, or existing `./kuku-data/`), NEVER falling back to OS `%APPDATA%`!
/// 3. Standard OS user-profile path.
pub fn detect_portable_mode(
    cli_data_dir: Option<&Path>,
    cli_portable_flag: bool,
    compile_portable_default: bool,
    exe_dir: Option<&Path>,
) -> ResolvedDataDir {
    if let Some(explicit) = cli_data_dir.filter(|p| !p.as_os_str().is_empty()) {
        let writable = probe_dir_writable(explicit);
        let toml_path = explicit
            .parent()
            .map(|p| p.join(PORTABLE_CONFIG_FILE))
            .filter(|p| p.is_file());
        let cfg = toml_path
            .and_then(|p| fs::read_to_string(p).ok())
            .map(|raw| PortableConfig::parse_toml_str(&raw));
        let (mode, fatal_error) = if cli_portable_flag || cfg.is_some() {
            if writable {
                (PortableModeStatus::PortableWritable, None)
            } else {
                resolve_unwritable_portable_status(cfg.as_ref(), explicit)
            }
        } else {
            (PortableModeStatus::Standard, None)
        };
        return ResolvedDataDir {
            path: explicit.to_path_buf(),
            mode,
            exe_dir: exe_dir.map(Path::to_path_buf),
            config: cfg,
            fatal_error,
        };
    }

    if let Some(override_dir) = std::env::var_os("KUKU_REMOTE_DATA_DIR") {
        let p = PathBuf::from(override_dir);
        if !p.as_os_str().is_empty() {
            let _ = fs::create_dir_all(&p);
            return ResolvedDataDir {
                path: p,
                mode: if cli_portable_flag {
                    PortableModeStatus::PortableWritable
                } else {
                    PortableModeStatus::Standard
                },
                exe_dir: exe_dir.map(Path::to_path_buf),
                config: None,
                fatal_error: None,
            };
        }
    }

    if let Some(root) = exe_dir {
        let toml_path = root.join(PORTABLE_CONFIG_FILE);
        let marker_path = root.join(PORTABLE_MARKER_FILE);
        let sibling_data = root.join(PORTABLE_DATA_SUBDIR);
        let triggered = cli_portable_flag
            || compile_portable_default
            || toml_path.is_file()
            || marker_path.is_file()
            || sibling_data.is_dir();

        if triggered {
            let cfg = fs::read_to_string(&toml_path)
                .ok()
                .map(|raw| PortableConfig::parse_toml_str(&raw))
                .unwrap_or_default();
            let rel_str = if is_safe_portable_rel_data_dir(&cfg.data_dir) {
                cfg.data_dir.as_str()
            } else {
                PORTABLE_DATA_SUBDIR
            };
            let target_dir = root.join(Path::new(rel_str));
            let writable = probe_dir_writable(&target_dir);
            let (mode, fatal_error) = if writable {
                (PortableModeStatus::PortableWritable, None)
            } else {
                // Hard red line (`docs/22` §3.1): NEVER fall back to host %APPDATA% / $HOME!
                resolve_unwritable_portable_status(Some(&cfg), &target_dir)
            };
            return ResolvedDataDir {
                path: target_dir,
                mode,
                exe_dir: Some(root.to_path_buf()),
                config: Some(cfg),
                fatal_error,
            };
        }
    }

    ResolvedDataDir {
        path: standard_os_data_dir(),
        mode: PortableModeStatus::Standard,
        exe_dir: exe_dir.map(Path::to_path_buf),
        config: None,
        fatal_error: None,
    }
}

fn apply_portable_runtime_guards(resolved: &ResolvedDataDir) {
    if resolved.mode.is_portable() {
        suppress_os_core_dumps();
    }
    if resolved
        .config
        .as_ref()
        .is_some_and(|c| c.memory_only_logs)
        || resolved.mode.is_read_only()
    {
        kuku_proto::set_diag_memory_only(true);
    }
}

/// Initializes the process-wide portable runtime state (intended to be called at the very start
/// of `main()` before `resolve_remote_data_dir()` or `init_diagnostic_logger()`).
pub fn init_portable_runtime(
    cli_data_dir: Option<&Path>,
    cli_portable_flag: bool,
    compile_portable_default: bool,
) -> ResolvedDataDir {
    let exe_dir = resolve_portable_exe_dir();
    let resolved = detect_portable_mode(
        cli_data_dir,
        cli_portable_flag,
        compile_portable_default,
        exe_dir.as_deref(),
    );
    apply_portable_runtime_guards(&resolved);
    let cell = PORTABLE_RUNTIME.get_or_init(|| RwLock::new(None));
    if let Ok(mut g) = cell.write() {
        *g = Some(resolved.clone());
    }
    resolved
}

pub fn portable_runtime_info() -> ResolvedDataDir {
    let cell = PORTABLE_RUNTIME.get_or_init(|| RwLock::new(None));
    if let Ok(g) = cell.read()
        && let Some(ref existing) = *g
    {
        return existing.clone();
    }
    let exe_dir = resolve_portable_exe_dir();
    let resolved = detect_portable_mode(None, false, false, exe_dir.as_deref());
    apply_portable_runtime_guards(&resolved);
    if let Ok(mut g) = cell.write()
        && g.is_none()
    {
        *g = Some(resolved.clone());
    }
    resolved
}

pub fn resolve_remote_data_dir() -> PathBuf {
    portable_runtime_info().path
}

pub fn is_portable_mode() -> bool {
    portable_runtime_info().mode.is_portable()
}

pub fn is_read_only_portable() -> bool {
    portable_runtime_info().mode.is_read_only()
}

pub fn portable_fatal_abort_error() -> Option<String> {
    portable_runtime_info().fatal_error
}

pub fn portable_config() -> PortableConfig {
    portable_runtime_info().config.unwrap_or_default()
}

pub fn portable_allow_host_mode() -> bool {
    let info = portable_runtime_info();
    if !info.mode.is_portable() {
        return true;
    }
    info.config
        .map(|c| c.portable_allow_host_mode)
        .unwrap_or(false)
}

pub fn portable_memory_only_logs() -> bool {
    let info = portable_runtime_info();
    if !info.mode.is_portable() {
        return false;
    }
    info.mode.is_read_only_ram() || info.config.is_none_or(|c| c.memory_only_logs)
}

pub fn load_piv_binding_meta(data_dir: &Path) -> Option<PivBindingPublicMeta> {
    let raw = fs::read_to_string(data_dir.join(PIV_BINDING_META_FILE)).ok()?;
    serde_json::from_str::<PivBindingPublicMeta>(&raw).ok()
}

pub fn save_piv_binding_meta(data_dir: &Path, meta: &PivBindingPublicMeta) -> Result<(), String> {
    if is_read_only_portable() {
        return Ok(());
    }
    let json = serde_json::to_string_pretty(meta)
        .map_err(|e| format!("failed to serialize piv-binding.pub.json: {e}"))?;
    atomic_write_bytes_with_retry(&data_dir.join(PIV_BINDING_META_FILE), json.as_bytes())
}

/// Writes `bytes` atomically with FAT32/exFAT & Windows AV contention retries (`15ms..120ms`).
/// In `PortableReadOnlyRam` mode, silently returns `Ok(())` without touching host disks.
pub fn atomic_write_bytes_with_retry(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if is_read_only_portable() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create directory {}: {e}", parent.display()))?;
    }
    let tmp_name = format!(
        ".{}.tmp.{}.{}",
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("kuku_portable"),
        std::process::id(),
        rand::rng().next_u64()
    );
    let tmp_path = path.with_file_name(tmp_name);
    {
        #[cfg(unix)]
        let mut file = {
            use std::os::unix::fs::OpenOptionsExt;
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp_path)
                .map_err(|e| format!("failed to create temp file {}: {e}", tmp_path.display()))?
        };
        #[cfg(not(unix))]
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|e| format!("failed to create temp file {}: {e}", tmp_path.display()))?;

        if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            let _ = fs::remove_file(&tmp_path);
            return Err(format!("failed to write {}: {e}", tmp_path.display()));
        }
    }

    let backoffs_ms = [15u64, 30, 60, 90, 120];
    let mut last_err = String::new();
    for delay_ms in backoffs_ms {
        match fs::rename(&tmp_path, path) {
            Ok(()) => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
                }
                return Ok(());
            }
            Err(e) => {
                last_err = e.to_string();
                std::thread::sleep(Duration::from_millis(delay_ms));
            }
        }
    }
    let _ = fs::remove_file(&tmp_path);
    Err(format!("failed to replace {}: {last_err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "kuku-portable-test-{tag}-{}-{}",
            std::process::id(),
            rand::rng().next_u64()
        ));
        let _ = fs::create_dir_all(&p);
        p
    }

    #[test]
    fn portable_detection_triggers_on_sibling_toml_and_never_falls_back_to_appdata() {
        let usb = temp_test_dir("toml");
        let cfg = PortableConfig::default();
        fs::write(usb.join(PORTABLE_CONFIG_FILE), cfg.to_toml_string()).unwrap();

        let resolved = detect_portable_mode(None, false, false, Some(&usb));
        assert_eq!(resolved.mode, PortableModeStatus::PortableWritable);
        assert_eq!(resolved.path, usb.join("kuku-data"));
        assert!(resolved.config.is_some());

        let parsed = PortableConfig::parse_toml_str(&cfg.to_toml_string());
        assert_eq!(parsed, cfg);

        let _ = fs::remove_dir_all(&usb);
    }

    #[test]
    fn portable_detection_switches_to_read_only_ram_when_unwritable() {
        let usb = temp_test_dir("ro");
        // Point `data_dir` to an invalid file-blocked path so directory creation fails
        let blocker_file = usb.join("blocked-data");
        fs::write(&blocker_file, b"read-only-blocker").unwrap();
        let cfg = PortableConfig {
            data_dir: "./blocked-data".to_owned(),
            ..PortableConfig::default()
        };
        fs::write(usb.join(PORTABLE_CONFIG_FILE), cfg.to_toml_string()).unwrap();

        let resolved = detect_portable_mode(None, false, false, Some(&usb));
        assert_eq!(resolved.mode, PortableModeStatus::PortableReadOnlyRam);
        assert_eq!(resolved.path, blocker_file);
        assert!(resolved.fatal_error.is_none());

        let _ = fs::remove_dir_all(&usb);
    }

    #[test]
    fn toml_parser_preserves_quoted_hash_and_rejects_unsafe_data_dir() {
        let toml = r#"
schema_version = 1
[portable]
data_dir = "./kuku#data" # trailing comment
read_only_fallback = 'abort' # single quotes with comment
"#;
        let parsed = PortableConfig::parse_toml_str(toml);
        assert_eq!(parsed.data_dir, "./kuku#data");
        assert_eq!(parsed.read_only_fallback, "abort");

        for unsafe_dir in [
            "/etc/kuku",
            "../escape",
            "./sub/../../escape",
            "C:\\Users\\Alice\\kuku",
            "\\\\server\\share\\kuku",
        ] {
            let bad = format!("data_dir = {unsafe_dir:?}\n");
            let cfg = PortableConfig::parse_toml_str(&bad);
            assert_eq!(
                cfg.data_dir, "./kuku-data",
                "unsafe data_dir {unsafe_dir} must be rejected"
            );
        }
    }

    #[test]
    fn portable_read_only_fallback_abort_returns_fatal_status() {
        let usb = temp_test_dir("ro-abort");
        let blocker_file = usb.join("blocked-data");
        fs::write(&blocker_file, b"read-only-blocker").unwrap();
        let cfg = PortableConfig {
            data_dir: "./blocked-data".to_owned(),
            read_only_fallback: "abort".to_owned(),
            ..PortableConfig::default()
        };
        fs::write(usb.join(PORTABLE_CONFIG_FILE), cfg.to_toml_string()).unwrap();

        let resolved = detect_portable_mode(None, false, false, Some(&usb));
        assert_eq!(resolved.mode, PortableModeStatus::PortableReadOnlyAbort);
        assert!(resolved.mode.is_read_only());
        assert!(resolved.mode.is_read_only_abort());
        assert!(!resolved.mode.is_read_only_ram());
        assert!(resolved.fatal_error.is_some());

        let _ = fs::remove_dir_all(&usb);
    }

    #[test]
    fn atomic_write_bytes_with_retry_replaces_without_premature_delete() {
        let dir = temp_test_dir("atomic-retry");
        let target = dir.join("state.bin");
        atomic_write_bytes_with_retry(&target, b"v1").unwrap();
        atomic_write_bytes_with_retry(&target, b"v2-updated").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"v2-updated");

        // Replacing fails when target is an existing directory; temp file must be cleaned up.
        let dir_target = dir.join("subdir_conflict");
        fs::create_dir_all(&dir_target).unwrap();
        assert!(atomic_write_bytes_with_retry(&dir_target, b"fail").is_err());
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(leftovers.is_empty(), "temp files must be cleaned up on failure");

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn piv_binding_public_meta_roundtrips_and_recovers_from_corrupt_json() {
        let dir = temp_test_dir("piv-meta");
        assert!(load_piv_binding_meta(&dir).is_none());

        let meta = PivBindingPublicMeta {
            schema_version: 1,
            cloud_base_url: "https://control-remote.kukuvm.com".to_owned(),
            keys: vec![PivBoundKeyMeta {
                key_id: "piv-key-1".to_owned(),
                label: "YubiKey 5C".to_owned(),
                auth_slot: "9A".to_owned(),
                key_mgmt_slot: "9D".to_owned(),
                auth_pubkey_fp_hex: "aa".repeat(16),
                km_pubkey_hex: "bb".repeat(33),
                cloud_base_url: "https://control-remote.kukuvm.com".to_owned(),
            }],
            updated_at_ms: 1_700_000_123_000,
        };
        save_piv_binding_meta(&dir, &meta).unwrap();
        assert!(dir.join(PIV_BINDING_META_FILE).is_file());
        assert_eq!(load_piv_binding_meta(&dir), Some(meta));

        // Legacy minimal JSON missing optional defaulted fields still loads cleanly.
        fs::write(dir.join(PIV_BINDING_META_FILE), br#"{"schema_version":1}"#).unwrap();
        let minimal = load_piv_binding_meta(&dir).expect("minimal schema_version=1 must load");
        assert_eq!(minimal.schema_version, 1);
        assert!(minimal.keys.is_empty());

        // Corrupted JSON returns None rather than panicking.
        fs::write(dir.join(PIV_BINDING_META_FILE), b"{corrupt").unwrap();
        assert!(load_piv_binding_meta(&dir).is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
