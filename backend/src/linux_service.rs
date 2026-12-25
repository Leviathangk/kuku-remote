//! Linux Root Pre-Login & Lockscreen Systemd Service (`kuku-remote.service`).
//!
//! Mirrors `win_service.rs` / `autostart.rs` (`MacosPreloginStatus`) so Linux hosts can accept
//! remote connections at SDDM/GDM/LightDM/greetd login screens and lockscreens via DRM/KMS +
//! `/dev/uinput`, and cleanly yield KRP Host ownership to the unprivileged user GUI upon login.

#[cfg(any(target_os = "linux", all(test, unix)))]
use std::fs;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicU64, AtomicUsize};
#[cfg(target_os = "linux")]
use std::sync::{Arc, Mutex};
#[cfg(target_os = "linux")]
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
use crate::desktop_host::{DesktopInputState, DesktopMonitorInfo};

pub const LINUX_SERVICE_NAME: &str = "kuku-remote.service";
pub const LINUX_SYSTEMD_UNIT_PATH: &str = "/etc/systemd/system/kuku-remote.service";
pub const LINUX_SYSTEM_HOST_DATA_DIR: &str = "/var/lib/kuku-remote/SystemHost";
pub const LINUX_HELPER_RUN_DIR: &str = "/run/kuku-remote";
pub const LINUX_HELPER_SOCK_PATH: &str = "/run/kuku-remote/helper.sock";
pub const SOURCE_USER_DIR_FILE: &str = "source_user_data_dir.txt";
pub const OWNER_UID_FILE: &str = "owner_uid.txt";

static LINUX_PRELOGIN_SERVICE_MODE: AtomicBool = AtomicBool::new(false);

pub fn mark_linux_prelogin_service_mode() {
    LINUX_PRELOGIN_SERVICE_MODE.store(true, Ordering::Release);
}

pub fn is_linux_prelogin_service_mode() -> bool {
    LINUX_PRELOGIN_SERVICE_MODE.load(Ordering::Acquire)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LinuxPreloginStatus {
    pub supported: bool,
    pub service_installed: bool,
    pub service_running: bool,
    pub helper_connected: bool,
    pub drm_capable: bool,
    pub active_crtc_count: u32,
    pub uinput_ready: bool,
    pub active_display_manager: Option<String>,
    pub nvidia_modeset_ok: bool,
    pub prefer_drm_capture: bool,
    #[serde(default)]
    pub is_appimage: bool,
    pub detail: Option<String>,
}

/// Formats the hardened systemd unit file for `kuku-remote.service`.
pub fn format_linux_systemd_unit(exe_path: &str) -> String {
    let escaped = exe_path.replace('"', "\\\"");
    format!(
        "[Unit]\n\
Description=KuKu Remote Pre-Login DRM/KMS & Lockscreen Host Service\n\
After=network-online.target systemd-logind.service display-manager.service plymouth-quit.service plymouth-quit-wait.service\n\
Wants=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
User=root\n\
Environment=\"KUKU_REMOTE_DATA_DIR={LINUX_SYSTEM_HOST_DATA_DIR}\"\n\
ExecStart=\"{escaped}\" --linux-prelogin-service\n\
Restart=always\n\
RestartSec=2\n\
UMask=0077\n\
OOMScoreAdjust=-500\n\
RuntimeDirectory=kuku-remote\n\
RuntimeDirectoryMode=0755\n\
StateDirectory=kuku-remote\n\
StateDirectoryMode=0700\n\
CapabilityBoundingSet=CAP_SYS_ADMIN CAP_DAC_READ_SEARCH CAP_DAC_OVERRIDE CAP_CHOWN CAP_SETUID CAP_SETGID\n\
AmbientCapabilities=CAP_SYS_ADMIN CAP_DAC_READ_SEARCH CAP_DAC_OVERRIDE CAP_CHOWN CAP_SETUID CAP_SETGID\n\
NoNewPrivileges=yes\n\
PrivateTmp=yes\n\
\n\
[Install]\n\
WantedBy=multi-user.target\n"
    )
}

/// Extracts the active display manager name (`sddm`, `gdm`, `lightdm`, `greetd`, etc.) from a
/// systemd `display-manager.service` symlink target path.
pub fn parse_display_manager_from_target(target_path: &str) -> Option<String> {
    let file = Path::new(target_path.trim())
        .file_name()
        .and_then(|s| s.to_str())?;
    let stem = file.strip_suffix(".service").unwrap_or(file).trim();
    if stem.is_empty() {
        None
    } else {
        Some(stem.to_ascii_lowercase())
    }
}

#[cfg(target_os = "linux")]
pub fn detect_linux_display_manager() -> Option<String> {
    let dm_link = Path::new("/etc/systemd/system/display-manager.service");
    if let Ok(target) = fs::read_link(dm_link) {
        return parse_display_manager_from_target(&target.to_string_lossy());
    }
    for cand in ["sddm", "gdm", "gdm3", "lightdm", "greetd", "lxdm"] {
        let p = format!("/usr/lib/systemd/system/{cand}.service");
        let p2 = format!("/lib/systemd/system/{cand}.service");
        if Path::new(&p).exists() || Path::new(&p2).exists() {
            return Some(cand.to_owned());
        }
    }
    None
}

#[cfg(not(target_os = "linux"))]
pub fn detect_linux_display_manager() -> Option<String> {
    None
}

#[cfg(target_os = "linux")]
fn shell_single_quote(raw: &str) -> String {
    format!("'{}'", raw.replace('\'', "'\"'\"'"))
}

#[cfg(target_os = "linux")]
fn resolve_persistent_linux_exe_path() -> Result<String, String> {
    if let Ok(appimage) = std::env::var("APPIMAGE") {
        let trimmed = appimage.trim();
        if !trimmed.is_empty() && Path::new(trimmed).is_file() {
            return Ok(trimmed.to_owned());
        }
    }
    let exe = std::env::current_exe().map_err(|e| format!("unable to locate executable: {e}"))?;
    let resolved = fs::canonicalize(&exe).unwrap_or(exe);
    let raw = resolved.to_string_lossy().into_owned();
    if raw.starts_with("/tmp/.mount_") {
        return Err(
            "AppImage is mounted ephemerally; set $APPIMAGE or move the binary to a persistent path before installing the systemd service."
                .to_owned(),
        );
    }
    Ok(raw)
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn copy_host_profile_files(src_dir: &Path, dst_dir: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let _ = fs::create_dir_all(dst_dir);
    for fname in [
        "cloud_session.json",
        "cloud_authority_pubkey.txt",
        "session_pop.key",
        "session_pop.jkt",
        "session_hw_attest.json",
        "account.json",
        "host_ed25519.key",
        "host_security.json",
        ".host_pin_master.key",
        "host_totp.enc",
        "device-id.txt",
        "device-name.txt",
        "network_proxy.json",
        "mcp_policy.json",
        "host_policy.json",
        "trusted_controllers.json",
        "device_acl.json",
        "pinned_hosts.json",
        "self_hosted_relays.json",
        "ui_preferences.json",
        "portable_mode.json",
    ] {
        let src = src_dir.join(fname);
        if fs::symlink_metadata(&src).is_ok_and(|m| m.file_type().is_file()) {
            let dst = dst_dir.join(fname);
            if fs::symlink_metadata(&dst).is_ok_and(|m| m.file_type().is_symlink()) {
                let _ = fs::remove_file(&dst);
            }
            if fs::copy(&src, &dst).is_ok() {
                let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(0o600));
            }
        }
    }
    if !fs::symlink_metadata(src_dir.join("cloud_session.json"))
        .is_ok_and(|m| m.file_type().is_file())
    {
        let _ = fs::remove_file(dst_dir.join("cloud_session.json"));
    }
}

#[cfg(target_os = "linux")]
fn command_exists(bin: &str) -> bool {
    if bin.contains('/') {
        return Path::new(bin).is_file();
    }
    let Some(path_os) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_os).any(|d| d.join(bin).is_file())
}

#[cfg(target_os = "linux")]
fn run_root_shell_script(script_body: &str) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;

    let stage = std::env::temp_dir().join(format!(
        "kuku-linux-svc-{}-{}.sh",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    fs::write(&stage, script_body).map_err(|e| format!("failed to write setup script: {e}"))?;
    let _ = fs::set_permissions(&stage, fs::Permissions::from_mode(0o700));

    let is_root = unsafe { libc::geteuid() == 0 };
    let res = if is_root {
        std::process::Command::new("/bin/sh").arg(&stage).output()
    } else if command_exists("pkexec") {
        std::process::Command::new("pkexec")
            .args(["/bin/sh", &stage.to_string_lossy()])
            .output()
    } else {
        let _ = fs::remove_file(&stage);
        return Err(
            "Polkit (`pkexec`) is unavailable in this environment. Install via `sudo` from terminal."
                .to_owned(),
        );
    };

    let _ = fs::remove_file(&stage);
    let out = res.map_err(|e| format!("failed to invoke privileged installer: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        return Err(if stderr.is_empty() {
            format!("privileged installer exited with {}", out.status)
        } else {
            stderr
        });
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn systemctl_is_active() -> bool {
    std::process::Command::new("systemctl")
        .args(["is-active", "--quiet", LINUX_SERVICE_NAME])
        .status()
        .is_ok_and(|s| s.success())
}

pub fn get_linux_prelogin_status() -> LinuxPreloginStatus {
    #[cfg(target_os = "linux")]
    {
        let installed = Path::new(LINUX_SYSTEMD_UNIT_PATH).is_file();
        let running = installed && systemctl_is_active();
        let helper_connected =
            is_linux_prelogin_service_mode() || super::linux::helper_ipc::is_helper_connected_or_available();
        let probe = if is_linux_prelogin_service_mode() {
            super::linux::drm_capture::probe_drm_kms_status()
        } else if helper_connected {
            super::linux::helper_ipc::helper_list_drm_monitors()
                .map(|r| r.probe)
                .unwrap_or_else(super::linux::drm_capture::probe_drm_kms_status)
        } else {
            super::linux::drm_capture::probe_drm_kms_status()
        };
        let uinput_ready = crate::desktop_host::platform::probe_uinput_writable_public()
            || helper_connected;
        let dm = detect_linux_display_manager();
        let prefer_drm = crate::desktop_host::is_linux_prefer_drm_capture();
        let mut detail_parts = Vec::new();
        if probe.nvidia_detected && !probe.nvidia_modeset_ok {
            detail_parts.push(
                "NVIDIA GPU detected without nvidia-drm.modeset=1; DRM/KMS pre-login capture requires kernel param nvidia-drm.modeset=1."
                    .to_owned(),
            );
        }
        if probe.active_crtcs == 0 {
            detail_parts.push("No active DRM/KMS CRTC display scanouts detected.".to_owned());
        }
        let is_appimage = std::env::var_os("APPIMAGE").is_some();
        LinuxPreloginStatus {
            supported: !kuku_remote::portable::is_portable_mode()
                && command_exists("systemctl"),
            service_installed: installed,
            service_running: running,
            helper_connected,
            drm_capable: probe.cards_found > 0 && probe.active_crtcs > 0,
            active_crtc_count: probe.active_crtcs,
            uinput_ready,
            active_display_manager: dm,
            nvidia_modeset_ok: probe.nvidia_modeset_ok,
            prefer_drm_capture: prefer_drm,
            is_appimage,
            detail: if detail_parts.is_empty() {
                None
            } else {
                Some(detail_parts.join(" "))
            },
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        LinuxPreloginStatus {
            supported: false,
            service_installed: false,
            service_running: false,
            helper_connected: false,
            drm_capable: false,
            active_crtc_count: 0,
            uinput_ready: false,
            active_display_manager: None,
            nvidia_modeset_ok: true,
            prefer_drm_capture: false,
            is_appimage: false,
            detail: None,
        }
    }
}

/// Resolves the non-root desktop user UID allowed to access `/run/kuku-remote/helper.sock` via
/// `SO_PEERCRED`. Prefers `SUDO_UID` / `PKEXEC_UID`, then falls back to `data_dir`'s owner UID and
/// `/run/user/<uid>` parsed from `XDG_RUNTIME_DIR` when executed from a `su` root shell.
#[cfg(any(target_os = "linux", test))]
fn resolve_service_owner_uid(
    sudo_uid: Option<&str>,
    pkexec_uid: Option<&str>,
    xdg_runtime_dir: Option<&str>,
    data_dir_uid: Option<u32>,
    euid: u32,
) -> u32 {
    if let Some(uid) = sudo_uid
        .or(pkexec_uid)
        .and_then(|s| s.trim().parse::<u32>().ok())
        .filter(|&uid| uid != 0)
    {
        return uid;
    }
    if euid != 0 {
        return euid;
    }
    if let Some(uid) = data_dir_uid.filter(|&uid| uid != 0) {
        return uid;
    }
    if let Some(uid) = xdg_runtime_dir
        .and_then(|raw| raw.trim().trim_end_matches('/').strip_prefix("/run/user/"))
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&uid| uid != 0)
    {
        return uid;
    }
    0
}

pub fn install_linux_prelogin_service(user_data_dir: &Path) -> Result<LinuxPreloginStatus, String> {
    if kuku_remote::portable::is_portable_mode() {
        return Err("便携模式下禁止安装宿主机系统服务".into());
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;

        if std::env::var_os("APPIMAGE").is_some() {
            return Err(
                "AppImage 运行时路径不固定，请改用 .deb 或系统包管理器安装后再启用开机预登录系统服务 (AppImage uses an ephemeral path; install via .deb or system package before enabling the pre-login systemd service)."
                    .to_owned(),
            );
        }

        let exe = resolve_persistent_linux_exe_path()?;
        let stage_dir = std::env::temp_dir().join(format!(
            "kuku-linux-prelogin-stage-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let stage_data = stage_dir.join("SystemHost");
        fs::create_dir_all(&stage_data)
            .map_err(|e| format!("failed to create staging dir: {e}"))?;
        let _ = fs::set_permissions(&stage_dir, fs::Permissions::from_mode(0o700));

        copy_host_profile_files(user_data_dir, &stage_data);
        let _ = fs::write(
            stage_data.join(SOURCE_USER_DIR_FILE),
            user_data_dir.to_string_lossy().as_bytes(),
        );
        let data_dir_uid = {
            use std::os::unix::fs::MetadataExt;
            fs::metadata(user_data_dir).ok().map(|m| m.uid())
        };
        let sudo_uid = std::env::var("SUDO_UID").ok();
        let pkexec_uid = std::env::var("PKEXEC_UID").ok();
        let xdg_runtime = std::env::var("XDG_RUNTIME_DIR").ok();
        let owner_uid = resolve_service_owner_uid(
            sudo_uid.as_deref(),
            pkexec_uid.as_deref(),
            xdg_runtime.as_deref(),
            data_dir_uid,
            unsafe { libc::geteuid() },
        );
        let _ = fs::write(stage_data.join(OWNER_UID_FILE), owner_uid.to_string().as_bytes());

        // Ensure hosting_remembered + silent_autostart are active in SystemHost
        ensure_prelogin_host_security_flags(&stage_data);

        let stage_unit = stage_dir.join(LINUX_SERVICE_NAME);
        fs::write(&stage_unit, format_linux_systemd_unit(&exe))
            .map_err(|e| format!("failed to stage systemd unit: {e}"))?;

        let q_stage_data = shell_single_quote(&stage_data.to_string_lossy());
        let q_sys_dir = shell_single_quote(LINUX_SYSTEM_HOST_DATA_DIR);
        let q_stage_unit = shell_single_quote(&stage_unit.to_string_lossy());
        let q_dest_unit = shell_single_quote(LINUX_SYSTEMD_UNIT_PATH);
        let q_svc = shell_single_quote(LINUX_SERVICE_NAME);

        let script = format!(
            "#!/bin/sh\nset -eu\n\
             mkdir -p {q_sys_dir}\n\
             cp -f {q_stage_data}/* {q_sys_dir}/ 2>/dev/null || true\n\
             if [ -f {q_stage_data}/.host_pin_master.key ]; then cp -f {q_stage_data}/.host_pin_master.key {q_sys_dir}/; fi\n\
             chown -R root:root {q_sys_dir}\n\
             chmod 700 /var/lib/kuku-remote {q_sys_dir}\n\
             find {q_sys_dir} -maxdepth 1 -type f -exec chmod 600 {{}} +\n\
             cp -f {q_stage_unit} {q_dest_unit}\n\
             chown root:root {q_dest_unit}\n\
             chmod 644 {q_dest_unit}\n\
             systemctl daemon-reload\n\
             systemctl enable --now {q_svc}\n"
        );
        let res = run_root_shell_script(&script);
        let _ = fs::remove_dir_all(&stage_dir);
        res?;
        for _ in 0..18 {
            if Path::new(LINUX_HELPER_SOCK_PATH).exists() {
                super::linux::helper_ipc::invalidate_helper_avail_cache();
                if super::linux::helper_ipc::is_helper_connected_or_available() {
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let (ipc_ok, _) = super::linux::helper_ipc::helper_yield_prelogin_host_detailed();
        ensure_linux_prelogin_yield_keeper_with_initial(ipc_ok);
        crate::desktop_host::platform::invalidate_linux_capture_caches();
        Ok(get_linux_prelogin_status())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = user_data_dir;
        Err("Linux pre-login service is only supported on Linux".to_owned())
    }
}

pub fn uninstall_linux_prelogin_service() -> Result<LinuxPreloginStatus, String> {
    #[cfg(target_os = "linux")]
    {
        let q_dest_unit = shell_single_quote(LINUX_SYSTEMD_UNIT_PATH);
        let q_sys_parent = shell_single_quote("/var/lib/kuku-remote");
        let q_run_dir = shell_single_quote(LINUX_HELPER_RUN_DIR);
        let q_svc = shell_single_quote(LINUX_SERVICE_NAME);
        let script = format!(
            "#!/bin/sh\n\
             systemctl disable --now {q_svc} >/dev/null 2>&1 || true\n\
             rm -f {q_dest_unit}\n\
             systemctl daemon-reload >/dev/null 2>&1 || true\n\
             rm -rf {q_sys_parent} {q_run_dir}\n"
        );
        run_root_shell_script(&script)?;
        Ok(get_linux_prelogin_status())
    }
    #[cfg(not(target_os = "linux"))]
    {
        Err("Linux pre-login service is only supported on Linux".to_owned())
    }
}

#[cfg(target_os = "linux")]
fn ensure_linux_prelogin_yield_keeper_with_initial(initial_yielded: bool) {
    static YIELD_KEEPER_STARTED: AtomicBool = AtomicBool::new(false);
    if is_linux_prelogin_service_mode() || kuku_remote::portable::is_portable_mode() {
        return;
    }
    if YIELD_KEEPER_STARTED.swap(true, Ordering::AcqRel) {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-linux-yield-keeper".into())
        .spawn(move || {
            let mut yielded_on_conn = initial_yielded;
            loop {
                if Path::new(LINUX_HELPER_SOCK_PATH).exists() {
                    if !yielded_on_conn {
                        if super::linux::helper_ipc::helper_yield_prelogin_host() {
                            yielded_on_conn = true;
                            crate::desktop_host::platform::invalidate_linux_capture_caches();
                        }
                    } else if !super::linux::helper_ipc::is_helper_connected_or_available() {
                        yielded_on_conn = false;
                        continue;
                    }
                    std::thread::sleep(Duration::from_millis(2000));
                } else {
                    yielded_on_conn = false;
                    std::thread::sleep(Duration::from_millis(1500));
                }
            }
        });
}

#[cfg(target_os = "linux")]
pub fn ensure_linux_prelogin_yield_keeper() {
    ensure_linux_prelogin_yield_keeper_with_initial(false);
}

#[cfg(not(target_os = "linux"))]
pub fn ensure_linux_prelogin_yield_keeper() {}

#[cfg(target_os = "linux")]
pub fn notify_prelogin_service_user_gui_ready(_user_data_dir: &Path) -> bool {
    if !is_linux_prelogin_service_mode()
        && !kuku_remote::portable::is_portable_mode()
        && Path::new(LINUX_HELPER_SOCK_PATH).exists()
    {
        let (ipc_ok, prelogin_was_active) =
            super::linux::helper_ipc::helper_yield_prelogin_host_detailed();
        if !ipc_ok {
            crate::linux::helper_ipc::invalidate_helper_avail_cache();
        }
        crate::desktop_host::platform::invalidate_linux_capture_caches();
        ensure_linux_prelogin_yield_keeper_with_initial(ipc_ok);
        return prelogin_was_active;
    }
    ensure_linux_prelogin_yield_keeper_with_initial(false);
    false
}

#[cfg(not(target_os = "linux"))]
pub fn notify_prelogin_service_user_gui_ready(_user_data_dir: &Path) -> bool {
    false
}

#[cfg(target_os = "linux")]
fn clear_system_dir_cloud_session_direct(sys_dir: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;

    if !sys_dir.is_dir() {
        return false;
    }
    let _ = fs::remove_file(sys_dir.join("cloud_session.json"));
    let acc_path = sys_dir.join("account.json");
    let ok = fs::write(&acc_path, b"{\"signed_in\":false}").is_ok();
    if ok {
        let _ = fs::set_permissions(&acc_path, fs::Permissions::from_mode(0o600));
    }
    ok
}

#[cfg(target_os = "linux")]
pub fn clear_linux_system_host_cloud_session(user_data_dir: &Path) {
    let sys_dir = PathBuf::from(LINUX_SYSTEM_HOST_DATA_DIR);
    if !sys_dir.is_dir() || sys_dir == user_data_dir {
        return;
    }
    if unsafe { libc::geteuid() != 0 } {
        let _ = super::linux::helper_ipc::helper_clear_system_cloud_session();
        return;
    }
    let src_matches = fs::read_to_string(sys_dir.join(SOURCE_USER_DIR_FILE))
        .ok()
        .is_some_and(|raw| Path::new(raw.trim()) == user_data_dir);
    if !src_matches {
        return;
    }
    let _ = clear_system_dir_cloud_session_direct(&sys_dir);
}

#[cfg(not(target_os = "linux"))]
pub fn clear_linux_system_host_cloud_session(_user_data_dir: &Path) {}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn current_unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn ensure_prelogin_host_security_flags(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let sec_path = dir.join("host_security.json");
    let mut sec_json: serde_json::Value = fs::read_to_string(&sec_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = sec_json.as_object_mut() {
        obj.insert("hosting_remembered".into(), serde_json::Value::Bool(true));
        obj.insert("remember_hosting_state".into(), serde_json::Value::Bool(true));
        obj.insert("silent_autostart".into(), serde_json::Value::Bool(true));
    }
    if let Ok(serialized) = serde_json::to_string_pretty(&sec_json)
        && fs::write(&sec_path, serialized).is_ok()
    {
        let _ = fs::set_permissions(&sec_path, fs::Permissions::from_mode(0o600));
    }
}

#[cfg(any(target_os = "linux", all(test, unix)))]
fn merge_trusted_controllers_across_dirs(preserve_from: &[kuku_proto::TrustedControllerEntry], target_dir: &Path) {
    if preserve_from.is_empty() {
        return;
    }
    let now_ms = current_unix_ms();
    if let Ok(vault) = kuku_remote::e2ee::TrustedControllerVault::load_or_create(target_dir) {
        let _ = vault.merge_entries(preserve_from, now_ms);
    }
}

#[cfg(target_os = "linux")]
fn sync_from_registered_user_dir_to_system(sys_dir: &Path) {
    let Ok(raw) = fs::read_to_string(sys_dir.join(SOURCE_USER_DIR_FILE)) else {
        return;
    };
    let user_dir = PathBuf::from(raw.trim());
    if user_dir.is_dir() && user_dir != sys_dir {
        let now_ms = current_unix_ms();
        let existing_sys_trusted = kuku_remote::e2ee::TrustedControllerVault::load_or_create(sys_dir)
            .ok()
            .map(|v| v.list_active(now_ms))
            .unwrap_or_default();
        copy_host_profile_files(&user_dir, sys_dir);
        ensure_prelogin_host_security_flags(sys_dir);
        merge_trusted_controllers_across_dirs(&existing_sys_trusted, sys_dir);
    }
}

#[cfg(all(target_os = "linux", feature = "cloud"))]
fn atomic_copy_to_user_file(from: &Path, to: &Path, owner_uid: u32, owner_gid: u32) {
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::PermissionsExt;

    let Ok(bytes) = fs::read(from) else {
        return;
    };
    let Some(parent) = to.parent() else {
        return;
    };
    let Some(fname) = to.file_name().and_then(|s| s.to_str()) else {
        return;
    };
    let tmp_path = parent.join(format!(".{fname}.tmp.{}", std::process::id()));
    let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(&tmp_path)
    else {
        return;
    };
    if f.write_all(&bytes).is_err() {
        let _ = fs::remove_file(&tmp_path);
        return;
    }
    let _ = fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600));
    if owner_uid != 0 {
        let _ = unsafe {
            libc::fchown(
                f.as_raw_fd(),
                owner_uid as libc::uid_t,
                owner_gid as libc::gid_t,
            )
        };
    }
    let _ = f.sync_all();
    drop(f);
    if fs::rename(&tmp_path, to).is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
}

#[cfg(target_os = "linux")]
fn sync_cloud_session_back_to_user_dir(sys_dir: &Path) {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = sys_dir;
    }
    #[cfg(feature = "cloud")]
    {
        use std::os::unix::fs::MetadataExt;

        let Ok(raw) = fs::read_to_string(sys_dir.join(SOURCE_USER_DIR_FILE)) else {
            return;
        };
        let user_dir = PathBuf::from(raw.trim());
        if !user_dir.is_dir() || user_dir == sys_dir {
            return;
        }
        let Some(sys_sess) = kuku_remote::load_cloud_session(sys_dir) else {
            return;
        };
        let Some(user_sess) = kuku_remote::load_cloud_session(&user_dir) else {
            let _ = clear_system_dir_cloud_session_direct(sys_dir);
            return;
        };
        if user_sess.lease.user_id != sys_sess.lease.user_id {
            return;
        }
        let owner_uid: u32 = fs::read_to_string(sys_dir.join(OWNER_UID_FILE))
            .ok()
            .and_then(|s| s.trim().parse::<u32>().ok())
            .unwrap_or(0);
        let owner_gid: u32 = fs::metadata(&user_dir)
            .map(|m| m.gid())
            .unwrap_or(owner_uid);
        for fname in [
            "cloud_session.json",
            "cloud_authority_pubkey.txt",
            "account.json",
        ] {
            let from = sys_dir.join(fname);
            if fs::symlink_metadata(&from).is_ok_and(|m| m.file_type().is_file()) {
                atomic_copy_to_user_file(&from, &user_dir.join(fname), owner_uid, owner_gid);
            }
        }
        let now_ms = current_unix_ms();
        if let Ok(sys_vault) = kuku_remote::e2ee::TrustedControllerVault::load_or_create(sys_dir) {
            let sys_trusted = sys_vault.list_active(now_ms);
            merge_trusted_controllers_across_dirs(&sys_trusted, &user_dir);
            if owner_uid != 0 {
                let tc_path = user_dir.join("trusted_controllers.json");
                if tc_path.is_file() {
                    let c_path = std::ffi::CString::new(tc_path.to_string_lossy().as_bytes()).ok();
                    if let Some(cp) = c_path {
                        let _ = unsafe {
                            libc::chown(
                                cp.as_ptr(),
                                owner_uid as libc::uid_t,
                                owner_gid as libc::gid_t,
                            )
                        };
                    }
                }
            }
        }
    }
}

#[cfg(target_os = "linux")]
async fn refresh_linux_headless_session_if_needed(state: &crate::RemoteAppState) {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = state;
    }
    #[cfg(feature = "cloud")]
    {
        if !crate::ops::cloud_session_needs_maintenance(state) {
            return;
        }
        let Some(_maint_guard) = state.cloud.try_begin_session_maintenance() else {
            return;
        };
        match crate::ops::maintain_cloud_session_health(state).await {
            crate::ops::CloudSessionHealthAction::Refreshed(_)
            | crate::ops::CloudSessionHealthAction::SignedOut(_) => {
                sync_cloud_session_back_to_user_dir(&state.data_dir);
            }
            crate::ops::CloudSessionHealthAction::Unchanged
            | crate::ops::CloudSessionHealthAction::TransientFailure(_) => {}
        }
    }
}

#[cfg(target_os = "linux")]
struct LinuxPrivacyServiceState {
    guard: super::linux::privacy_curtain::LinuxPrivacyGuard,
    privacy_owner_conn_id: Option<u64>,
}

#[cfg(any(target_os = "linux", test))]
fn should_release_privacy_for_disconnect(owner_conn_id: Option<u64>, conn_id: u64) -> bool {
    owner_conn_id == Some(conn_id)
}

#[cfg(target_os = "linux")]
struct LinuxServiceIpcState {
    gui_yielded: AtomicBool,
    active_yield_clients: AtomicUsize,
    prelogin_hosting_active: Arc<AtomicBool>,
    last_gui_seen_ms: AtomicU64,
    disconnected_at_ms: AtomicU64,
    input_state: Mutex<DesktopInputState>,
    privacy_state: Mutex<LinuxPrivacyServiceState>,
    sys_dir: PathBuf,
    epoch: Instant,
}

#[cfg(target_os = "linux")]
impl LinuxServiceIpcState {
    fn now_ms(&self) -> u64 {
        self.epoch.elapsed().as_millis() as u64
    }

    fn begin_privacy_shutdown(&self) {
        if let Ok(mut st) = self.privacy_state.lock() {
            st.guard.begin_shutdown();
            st.privacy_owner_conn_id = None;
        }
    }
}

#[cfg(target_os = "linux")]
static SERVICE_STOP_REQUESTED: AtomicBool = AtomicBool::new(false);

#[cfg(target_os = "linux")]
extern "C" fn handle_linux_service_term_signal(_sig: libc::c_int) {
    SERVICE_STOP_REQUESTED.store(true, Ordering::Release);
}

#[cfg(target_os = "linux")]
fn install_linux_service_signal_handlers() {
    SERVICE_STOP_REQUESTED.store(false, Ordering::Release);
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_linux_service_term_signal as *const () as libc::sighandler_t;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = 0;
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
    }
}

#[cfg(target_os = "linux")]
static GUI_EXIT_SIG_WRITE_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
#[cfg(target_os = "linux")]
static GUI_EXIT_SIG_NUM: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

#[cfg(target_os = "linux")]
extern "C" fn handle_linux_gui_exit_signal(sig: libc::c_int) {
    let _ = GUI_EXIT_SIG_NUM.compare_exchange(0, sig, Ordering::AcqRel, Ordering::Acquire);
    let fd = GUI_EXIT_SIG_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte: u8 = 1;
        let _ = unsafe { libc::write(fd, (&raw const byte).cast::<libc::c_void>(), 1) };
    }
}

/// Installs async-signal-safe `SIGTERM` / `SIGINT` handlers for Linux GUI hosts (`src-tauri`
/// and `src-lite`) so privacy curtain gamma ramps & helper grabs are always restored before exit.
pub fn install_linux_gui_privacy_signal_handlers() {
    #[cfg(target_os = "linux")]
    {
        if cfg!(test) || is_linux_prelogin_service_mode() {
            return;
        }
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let mut fds = [-1 as libc::c_int; 2];
            if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
                return;
            }
            let read_fd = fds[0];
            let write_fd = fds[1];
            GUI_EXIT_SIG_WRITE_FD.store(write_fd, Ordering::Release);

            let spawned = std::thread::Builder::new()
                .name("kuku-linux-exit-sig".into())
                .spawn(move || {
                    let mut pfd = libc::pollfd {
                        fd: read_fd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    loop {
                        let rc = unsafe { libc::poll(&mut pfd, 1, -1) };
                        if rc < 0 {
                            let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
                            if err == libc::EINTR {
                                continue;
                            }
                            break;
                        }
                        if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                            break;
                        }
                    }
                    let mut drain = [0u8; 8];
                    let _ = unsafe {
                        libc::read(read_fd, drain.as_mut_ptr().cast::<libc::c_void>(), drain.len())
                    };
                    crate::desktop_host::shutdown_for_process_exit();
                    super::linux::privacy_curtain::mutter_gamma::recover_orphaned_mutter_gamma_on_startup();

                    let sig = GUI_EXIT_SIG_NUM.load(Ordering::Acquire);
                    let target_sig = if sig > 0 { sig } else { libc::SIGTERM };
                    unsafe {
                        let mut dfl: libc::sigaction = std::mem::zeroed();
                        dfl.sa_sigaction = libc::SIG_DFL;
                        libc::sigemptyset(&mut dfl.sa_mask);
                        let _ = libc::sigaction(target_sig, &dfl, std::ptr::null_mut());
                        let _ = libc::raise(target_sig);
                        libc::_exit(128 + target_sig);
                    }
                });
            if spawned.is_err() {
                GUI_EXIT_SIG_WRITE_FD.store(-1, Ordering::Release);
                unsafe {
                    let _ = libc::close(read_fd);
                    let _ = libc::close(write_fd);
                }
                return;
            }
            unsafe {
                let mut sa: libc::sigaction = std::mem::zeroed();
                sa.sa_sigaction = handle_linux_gui_exit_signal as *const () as libc::sighandler_t;
                libc::sigemptyset(&mut sa.sa_mask);
                sa.sa_flags = libc::SA_RESTART;
                let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
                let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
            }
        });
    }
}

#[cfg(target_os = "linux")]
impl super::linux::helper_ipc::HelperServiceHandler for LinuxServiceIpcState {
    fn on_user_gui_yield_request(&self) -> (bool, bool) {
        let was_active = self.prelogin_hosting_active.load(Ordering::Acquire);
        self.active_yield_clients.fetch_add(1, Ordering::AcqRel);
        self.last_gui_seen_ms
            .store(self.now_ms(), Ordering::Release);
        self.disconnected_at_ms.store(0, Ordering::Release);
        self.gui_yielded.store(true, Ordering::Release);

        // Wait up to 1500ms for the pre-login KRP/LAN host loop to finish yielding (including
        // slower ARM hosts completing `shutdown_cloud()` + `sync_cloud_session_back_to_user_dir()`).
        let start = Instant::now();
        while self.prelogin_hosting_active.load(Ordering::Acquire)
            && start.elapsed() < Duration::from_millis(1500)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
        (true, was_active)
    }

    fn on_user_gui_heartbeat(&self) {
        self.last_gui_seen_ms
            .store(self.now_ms(), Ordering::Release);
    }

    fn on_user_gui_disconnected(&self) {
        let mut prev = self.active_yield_clients.load(Ordering::Acquire);
        loop {
            match self.active_yield_clients.compare_exchange_weak(
                prev,
                prev.saturating_sub(1),
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(cur) => prev = cur,
            }
        }
        if prev <= 1 {
            self.disconnected_at_ms
                .store(self.now_ms().max(1), Ordering::Release);
        }
    }

    fn on_inject_uinput(
        &self,
        monitor: &DesktopMonitorInfo,
        packet: &kuku_proto::KrpInputPacket,
        wheel_clicks: (i32, i32),
    ) -> bool {
        let Ok(mut st) = self.input_state.lock() else {
            return false;
        };
        crate::desktop_host::platform::inject_via_root_uinput_direct(
            monitor,
            &mut st,
            packet,
            wheel_clicks,
        )
    }

    fn on_send_key_combo(&self, combo: &str) -> Result<String, String> {
        crate::desktop_host::platform::send_key_combo_root_uinput(combo)
    }

    fn on_clear_system_cloud_session(&self) -> bool {
        clear_system_dir_cloud_session_direct(&self.sys_dir)
    }

    fn on_release_all(&self, held_buttons: u8) -> bool {
        crate::desktop_host::platform::release_all_root_uinput_direct(held_buttons)
    }

    fn on_set_privacy_blackout(
        &self,
        conn_id: u64,
        enabled: bool,
        grab_input: bool,
        dim_backlight: bool,
    ) -> super::linux::helper_ipc::PrivacyBlackoutResp {
        if enabled && SERVICE_STOP_REQUESTED.load(Ordering::Acquire) {
            return super::linux::helper_ipc::PrivacyBlackoutResp {
                ok: false,
                message: Some("service_shutting_down".to_owned()),
                ..Default::default()
            };
        }
        let Ok(mut st) = self.privacy_state.lock() else {
            return super::linux::helper_ipc::PrivacyBlackoutResp {
                ok: false,
                message: Some("privacy_guard_mutex_poisoned".to_owned()),
                ..Default::default()
            };
        };
        if enabled {
            if SERVICE_STOP_REQUESTED.load(Ordering::Acquire) {
                return super::linux::helper_ipc::PrivacyBlackoutResp {
                    ok: false,
                    message: Some("service_shutting_down".to_owned()),
                    ..Default::default()
                };
            }
            let r = st.guard.enable(grab_input, dim_backlight);
            if r.ok || r.input_locked || r.backlight_dimmed {
                st.privacy_owner_conn_id = Some(conn_id);
            } else if st.privacy_owner_conn_id == Some(conn_id) {
                st.privacy_owner_conn_id = None;
            }
            r
        } else {
            let r = st.guard.disable();
            st.privacy_owner_conn_id = None;
            r
        }
    }

    fn on_privacy_heartbeat(&self, conn_id: u64) -> super::linux::helper_ipc::PrivacyBlackoutResp {
        let Ok(mut st) = self.privacy_state.lock() else {
            return super::linux::helper_ipc::PrivacyBlackoutResp {
                ok: false,
                message: Some("privacy_guard_mutex_poisoned".to_owned()),
                ..Default::default()
            };
        };
        let r = st.guard.heartbeat();
        if (r.emergency_exited || !r.ok) && st.privacy_owner_conn_id == Some(conn_id) {
            st.privacy_owner_conn_id = None;
        }
        r
    }

    fn on_privacy_client_disconnected(&self, conn_id: u64) {
        let Ok(mut st) = self.privacy_state.lock() else {
            return;
        };
        if !should_release_privacy_for_disconnect(st.privacy_owner_conn_id, conn_id) {
            tracing::debug!(
                conn_id,
                owner = ?st.privacy_owner_conn_id,
                "Ignoring privacy disconnect from non-owner helper IPC connection"
            );
            return;
        }
        tracing::warn!(
            conn_id,
            "Privacy curtain owner disconnected; releasing evdev grabs and restoring backlight"
        );
        st.guard.release_now();
        st.privacy_owner_conn_id = None;
    }

    fn on_read_prelogin_diag_tail(&self) -> Option<String> {
        crate::ops::read_diag_disk_tail_scrubbed(
            &self.sys_dir,
            super::linux::helper_ipc::PRELOGIN_DIAG_TAIL_MAX_BYTES,
        )
    }

    fn on_desktop_unlock(&self, password: Option<&str>) -> bool {
        crate::desktop_host::platform::unlock_password_field_root_uinput(password)
    }
}

/// Entry point for `--linux-prelogin-service` (runs headless under `kuku-remote.service` with zero
/// GTK/WebKitGTK/cpui windows).
#[cfg(target_os = "linux")]
pub fn run_linux_prelogin_service() {
    mark_linux_prelogin_service_mode();
    install_linux_service_signal_handlers();
    let sys_dir = PathBuf::from(LINUX_SYSTEM_HOST_DATA_DIR);
    let _ = fs::create_dir_all(&sys_dir);
    kuku_proto::init_diagnostic_logger(
        "kuku-remote-prelogin",
        &kuku_proto::native_build_version(),
        &sys_dir,
    );
    super::linux::privacy_curtain::recover_orphaned_backlight_on_startup();

    let owner_uid: u32 = fs::read_to_string(sys_dir.join(OWNER_UID_FILE))
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(0);

    let prelogin_hosting_flag = Arc::new(AtomicBool::new(false));
    let ipc_state = Arc::new(LinuxServiceIpcState {
        gui_yielded: AtomicBool::new(false),
        active_yield_clients: AtomicUsize::new(0),
        prelogin_hosting_active: Arc::clone(&prelogin_hosting_flag),
        last_gui_seen_ms: AtomicU64::new(0),
        disconnected_at_ms: AtomicU64::new(0),
        input_state: Mutex::new(DesktopInputState::default()),
        privacy_state: Mutex::new(LinuxPrivacyServiceState {
            guard: super::linux::privacy_curtain::LinuxPrivacyGuard::new(),
            privacy_owner_conn_id: None,
        }),
        sys_dir: sys_dir.clone(),
        epoch: Instant::now(),
    });
    let ipc_state_final = Arc::clone(&ipc_state);
    let stop_flag = Arc::new(AtomicBool::new(false));

    if let Err(e) = super::linux::helper_ipc::start_helper_ipc_server(
        Path::new(LINUX_HELPER_RUN_DIR),
        Path::new(LINUX_HELPER_SOCK_PATH),
        owner_uid,
        Arc::clone(&ipc_state) as Arc<dyn super::linux::helper_ipc::HelperServiceHandler>,
        Arc::clone(&stop_flag),
    ) {
        tracing::error!(error = %e, "Failed to bind Linux helper IPC socket");
    }

    let Ok(rt) = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    else {
        return;
    };

    rt.block_on(async move {
        crate::register_runtime_handle(tokio::runtime::Handle::current());
        sync_from_registered_user_dir_to_system(&sys_dir);

        let state = crate::RemoteAppState::with_data_dir(sys_dir.clone());
        let boot_cloud_url = state
            .account
            .read()
            .ok()
            .and_then(|a| a.cloud_url.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());
        crate::cloud_account::refresh_network_profile_if_enabled(&boot_cloud_url).await;

        let mut prelogin_hosting_active = false;
        let mut tick: u64 = 0;

        loop {
            if SERVICE_STOP_REQUESTED.load(Ordering::Acquire) {
                tracing::info!(
                    "Received SIGTERM/SIGINT; releasing privacy curtain and stopping Linux pre-login service"
                );
                stop_flag.store(true, Ordering::Release);
                ipc_state.begin_privacy_shutdown();
                crate::desktop_host::stop_capture();
                crate::linux::drm_capture::release_drm_card_pool();
                crate::desktop_host::release_all_modifiers();
                state.shutdown_cloud();
                if let Ok(mut sh) = state.standby_sh_shutdown.lock()
                    && let Some(prev) = sh.take()
                {
                    let _ = prev.send(true);
                }
                #[cfg(feature = "role-agent")]
                state
                    .agent_backend
                    .yield_for_session_takeover("service_shutdown");
                break;
            }
            tokio::time::sleep(Duration::from_millis(80)).await;
            tick = tick.wrapping_add(1);

            let yielded = ipc_state.gui_yielded.load(Ordering::Acquire);
            if yielded {
                if prelogin_hosting_active {
                    sync_cloud_session_back_to_user_dir(&sys_dir);
                    crate::desktop_host::stop_capture();
                    crate::linux::drm_capture::release_drm_card_pool();
                    crate::desktop_host::release_all_modifiers();
                    state.shutdown_cloud();
                    if let Ok(mut sh) = state.standby_sh_shutdown.lock()
                        && let Some(prev) = sh.take()
                    {
                        let _ = prev.send(true);
                    }
                    #[cfg(feature = "role-agent")]
                    state
                        .agent_backend
                        .yield_for_session_takeover("user_session_takeover");
                    prelogin_hosting_active = false;
                    prelogin_hosting_flag.store(false, Ordering::Release);
                    tracing::info!("Linux pre-login KRP host yielded to user GUI session");
                }

                // If all yielded user GUI clients disconnected and did not reconnect within 1.5s, resume pre-login host
                let disc_at = ipc_state.disconnected_at_ms.load(Ordering::Acquire);
                if disc_at > 0
                    && ipc_state.active_yield_clients.load(Ordering::Acquire) == 0
                    && ipc_state.now_ms().saturating_sub(disc_at) > 1_500
                {
                    ipc_state.gui_yielded.store(false, Ordering::Release);
                    ipc_state.disconnected_at_ms.store(0, Ordering::Release);
                    sync_from_registered_user_dir_to_system(&sys_dir);
                    #[cfg(feature = "role-agent")]
                    state.agent_backend.reload_security_and_trust_from_disk();
                    let reloaded_account = crate::load_account(&sys_dir);
                    if let Ok(mut acc) = state.account.write() {
                        *acc = reloaded_account;
                    }
                    kuku_remote::init_global_pinned_hosts(&sys_dir);
                    crate::apply_ui_preferences_runtime(&crate::load_ui_preferences(&sys_dir));
                    tracing::info!("User GUI disconnected >1.5s; resuming Linux pre-login host");
                }
                continue;
            }

            if !prelogin_hosting_active {
                refresh_linux_headless_session_if_needed(&state).await;
                crate::ops::force_start_loginwindow_hosting(&state);
                prelogin_hosting_active = true;
                prelogin_hosting_flag.store(true, Ordering::Release);
                tracing::info!("Linux pre-login KRP host active (DRM/KMS + uinput)");
            } else if tick.is_multiple_of(125) {
                // Every ~10s, ensure LAN listener / Cloud Mesh stays alive after DHCP/network up
                #[cfg(feature = "role-agent")]
                if state.agent_backend.krp_port() == 0 {
                    refresh_linux_headless_session_if_needed(&state).await;
                    crate::ops::force_start_loginwindow_hosting(&state);
                } else if tick.is_multiple_of(375) {
                    refresh_linux_headless_session_if_needed(&state).await;
                }
            }
        }
    });
    ipc_state_final.begin_privacy_shutdown();
}

#[cfg(not(target_os = "linux"))]
pub fn run_linux_prelogin_service() {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_unit_format_sets_hardened_caps_and_data_dir() {
        let unit = format_linux_systemd_unit("/usr/bin/kuku-remote-lite");
        assert!(unit.contains("ExecStart=\"/usr/bin/kuku-remote-lite\" --linux-prelogin-service"));
        assert!(unit.contains(LINUX_SYSTEM_HOST_DATA_DIR));
        assert!(unit.contains("CAP_SYS_ADMIN"));
        assert!(unit.contains("NoNewPrivileges=yes"));
        assert!(unit.contains("WantedBy=multi-user.target"));
        assert!(unit.contains("plymouth-quit.service plymouth-quit-wait.service"));
    }

    #[test]
    fn privacy_disconnect_only_releases_matching_owner_conn_id() {
        assert!(should_release_privacy_for_disconnect(Some(42), 42));
        assert!(!should_release_privacy_for_disconnect(Some(42), 43));
        assert!(!should_release_privacy_for_disconnect(None, 42));
    }

    #[test]
    fn resolve_service_owner_uid_falls_back_from_root_shell() {
        // Explicit SUDO_UID / PKEXEC_UID win when non-zero
        assert_eq!(
            resolve_service_owner_uid(Some("1001"), Some("1002"), Some("/run/user/1003"), Some(1004), 0),
            1001
        );
        assert_eq!(
            resolve_service_owner_uid(None, Some("1002"), Some("/run/user/1003"), Some(1004), 0),
            1002
        );
        // Non-root caller keeps its own UID when SUDO_UID/PKEXEC_UID unset
        assert_eq!(
            resolve_service_owner_uid(None, None, Some("/run/user/1003"), Some(1004), 1005),
            1005
        );
        // Root shell (`su`) without SUDO_UID/PKEXEC_UID falls back to data_dir owner UID, then XDG_RUNTIME_DIR
        assert_eq!(
            resolve_service_owner_uid(None, None, Some("/run/user/1003"), Some(1004), 0),
            1004
        );
        assert_eq!(
            resolve_service_owner_uid(None, None, Some("/run/user/1003/"), Some(0), 0),
            1003
        );
        assert_eq!(
            resolve_service_owner_uid(Some("0"), Some("0"), None, None, 0),
            0
        );
    }

    #[test]
    fn display_manager_target_parses_sddm_and_gdm() {
        assert_eq!(
            parse_display_manager_from_target("/usr/lib/systemd/system/sddm.service").as_deref(),
            Some("sddm")
        );
        assert_eq!(
            parse_display_manager_from_target("/lib/systemd/system/gdm3.service").as_deref(),
            Some("gdm3")
        );
        assert_eq!(parse_display_manager_from_target(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn copy_host_profile_files_copies_trusted_controllers_and_security_configs() {
        let root = std::env::temp_dir().join(format!(
            "kuku-linux-svc-copy-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let src = root.join("src");
        let dst = root.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();

        std::fs::write(src.join("trusted_controllers.json"), br#"[{"id":"c1"}]"#).unwrap();
        std::fs::write(src.join("host_security.json"), br#"{"pin":"1234"}"#).unwrap();
        std::fs::write(src.join("host_totp.enc"), b"KHTP-enc-blob").unwrap();
        std::fs::write(src.join("cloud_authority_pubkey.txt"), b"00112233").unwrap();
        std::fs::write(src.join("session_pop.key"), b"aa".repeat(32)).unwrap();
        std::fs::write(src.join("session_pop.jkt"), b"test-jkt").unwrap();
        std::fs::write(src.join("session_hw_attest.json"), br#"{"jkt":"test-jkt"}"#).unwrap();
        std::fs::write(src.join("device-name.txt"), b"MyLinuxBox").unwrap();
        std::fs::write(src.join("pinned_hosts.json"), br#"[]"#).unwrap();
        std::fs::write(src.join("self_hosted_relays.json"), br#"[]"#).unwrap();
        std::fs::write(src.join("ui_preferences.json"), br#"{"theme":"dark"}"#).unwrap();
        // Legacy typo file must NOT be copied, and stale cloud_session.json in dst must be purged.
        std::fs::write(src.join("trusted_devices.json"), br#"[{"id":"stale"}]"#).unwrap();
        std::fs::write(dst.join("cloud_session.json"), br#"{"stale":true}"#).unwrap();

        copy_host_profile_files(&src, &dst);

        assert_eq!(
            std::fs::read(dst.join("trusted_controllers.json")).unwrap(),
            br#"[{"id":"c1"}]"#
        );
        assert_eq!(
            std::fs::read(dst.join("host_security.json")).unwrap(),
            br#"{"pin":"1234"}"#
        );
        assert_eq!(
            std::fs::read(dst.join("host_totp.enc")).unwrap(),
            b"KHTP-enc-blob"
        );
        assert_eq!(std::fs::read(dst.join("cloud_authority_pubkey.txt")).unwrap(), b"00112233");
        assert_eq!(std::fs::read(dst.join("session_pop.key")).unwrap(), b"aa".repeat(32));
        assert!(dst.join("session_pop.jkt").is_file());
        assert!(dst.join("session_hw_attest.json").is_file());
        assert_eq!(std::fs::read(dst.join("device-name.txt")).unwrap(), b"MyLinuxBox");
        assert!(dst.join("pinned_hosts.json").is_file());
        assert!(dst.join("self_hosted_relays.json").is_file());
        assert!(dst.join("ui_preferences.json").is_file());
        assert!(!dst.join("trusted_devices.json").exists());
        assert!(!dst.join("cloud_session.json").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn trusted_controller_merge_preserves_prelogin_enrollments_and_security_flags() {
        let root = std::env::temp_dir().join(format!(
            "kuku-linux-svc-merge-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let user_dir = root.join("user");
        let sys_dir = root.join("sys");
        std::fs::create_dir_all(&user_dir).unwrap();
        std::fs::create_dir_all(&sys_dir).unwrap();

        let kp1 = kuku_remote::e2ee::HostIdentityKeypair::generate_ephemeral();
        let kp2 = kuku_remote::e2ee::HostIdentityKeypair::generate_ephemeral();
        let pk1_hex = kp1.pubkey_hex();
        let pk2_hex = kp2.pubkey_hex();
        let now_ms = current_unix_ms();

        let user_vault = kuku_remote::e2ee::TrustedControllerVault::load_or_create(&user_dir).unwrap();
        user_vault.enroll("ctrl-user", &pk1_hex, "UserCtrl", "windows", vec![], now_ms).unwrap();

        let sys_vault = kuku_remote::e2ee::TrustedControllerVault::load_or_create(&sys_dir).unwrap();
        sys_vault.enroll("ctrl-prelogin", &pk2_hex, "PreloginCtrl", "android", vec![], now_ms).unwrap();
        let existing_sys = sys_vault.list_active(now_ms);
        drop(sys_vault);

        std::fs::write(user_dir.join("host_security.json"), br#"{"require_pin":false}"#).unwrap();
        copy_host_profile_files(&user_dir, &sys_dir);
        ensure_prelogin_host_security_flags(&sys_dir);
        merge_trusted_controllers_across_dirs(&existing_sys, &sys_dir);

        let merged_sys = kuku_remote::e2ee::TrustedControllerVault::load_or_create(&sys_dir)
            .unwrap()
            .list_active(now_ms);
        assert_eq!(merged_sys.len(), 2);
        assert!(merged_sys.iter().any(|e| e.controller_id == "ctrl-user"));
        assert!(merged_sys.iter().any(|e| e.controller_id == "ctrl-prelogin"));

        let sec: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(sys_dir.join("host_security.json")).unwrap()).unwrap();
        assert_eq!(sec.get("hosting_remembered").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(sec.get("silent_autostart").and_then(|v| v.as_bool()), Some(true));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn yield_message_marker_and_non_linux_notify_stub_contract() {
        #[cfg(target_os = "linux")]
        assert_eq!(
            crate::linux::helper_ipc::YIELD_MSG_PRELOGIN_WAS_ACTIVE,
            "prelogin_was_active"
        );
        #[cfg(not(target_os = "linux"))]
        assert!(!notify_prelogin_service_user_gui_ready(Path::new("/tmp")));
    }
}
