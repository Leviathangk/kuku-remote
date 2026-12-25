//! Windows Pre-Login Service (`KuKuRemoteService`) and headless `Winlogon` host runtime.
//!
//! Mirrors `autostart::MacosPreloginStatus` so Windows hosts can accept remote connections at the
//! boot login screen before any user signs in, and cleanly hand off to the user's tray instance
//! once desktop sign-in completes.

use std::fs;
use std::path::{Path, PathBuf};

pub const WINDOWS_SERVICE_NAME: &str = "KuKuRemoteService";
pub const WINDOWS_SYSTEM_HOST_DATA_DIR: &str = r"C:\ProgramData\KuKuRemote\SystemHost";
pub const SOURCE_USER_DIR_FILE: &str = "source_user_data_dir.txt";

static WINDOWS_SERVICE_MODE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn mark_windows_service_mode() {
    WINDOWS_SERVICE_MODE.store(true, std::sync::atomic::Ordering::Release);
}

pub fn is_windows_service_mode() -> bool {
    WINDOWS_SERVICE_MODE.load(std::sync::atomic::Ordering::Acquire)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct WindowsPreloginStatus {
    pub supported: bool,
    pub service_installed: bool,
    pub service_running: bool,
    pub sas_enabled: bool,
}

fn copy_host_profile_files(src_dir: &Path, dst_dir: &Path) {
    let _ = fs::create_dir_all(dst_dir);
    let Ok(entries) = fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Some(fname) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if fname == SOURCE_USER_DIR_FILE || fname == "wake.signal" || fname == "prelogin_yield.signal" {
            continue;
        }
        if fname.ends_with(".json")
            || fname.ends_with(".txt")
            || fname.ends_with(".key")
            || fname.ends_with(".enc")
        {
            let _ = fs::copy(&p, dst_dir.join(fname));
        }
    }
    if !src_dir.join("cloud_session.json").is_file() {
        let _ = fs::remove_file(dst_dir.join("cloud_session.json"));
    }
    if !src_dir.join("dynamic_net_profile_override.json").is_file() {
        let _ = fs::remove_file(dst_dir.join("dynamic_net_profile_override.json"));
    }
}

pub fn stage_windows_system_host_dir(user_data_dir: &Path) -> Result<PathBuf, String> {
    let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    fs::create_dir_all(&sys_dir)
        .map_err(|e| format!("unable to create SystemHost directory {}: {e}", sys_dir.display()))?;
    copy_host_profile_files(user_data_dir, &sys_dir);
    let _ = fs::write(
        sys_dir.join(SOURCE_USER_DIR_FILE),
        user_data_dir.to_string_lossy().as_bytes(),
    );

    let sec_path = sys_dir.join("host_security.json");
    let mut sec_json: serde_json::Value = fs::read_to_string(&sec_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(obj) = sec_json.as_object_mut() {
        obj.insert("hosting_remembered".into(), serde_json::Value::Bool(true));
        obj.insert("remember_hosting_state".into(), serde_json::Value::Bool(true));
        obj.insert("silent_autostart".into(), serde_json::Value::Bool(true));
    }
    if let Ok(serialized) = serde_json::to_string_pretty(&sec_json) {
        let _ = fs::write(&sec_path, serialized);
    }
    Ok(sys_dir)
}

pub fn sync_from_registered_user_dir_to_system() {
    let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    let src_marker = sys_dir.join(SOURCE_USER_DIR_FILE);
    let Ok(raw) = fs::read_to_string(&src_marker) else {
        return;
    };
    let user_dir = PathBuf::from(raw.trim());
    if user_dir.is_dir() && user_dir != sys_dir {
        let _ = stage_windows_system_host_dir(&user_dir);
    }
}

#[cfg(target_os = "windows")]
pub fn clear_system_host_cloud_session(user_data_dir: &Path) {
    if !crate::desktop_host::is_process_elevated() {
        let _ = request_clear_system_cloud_session_via_service();
        return;
    }
    let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    if !sys_dir.is_dir() || sys_dir == user_data_dir {
        return;
    }
    let src_matches = fs::read_to_string(sys_dir.join(SOURCE_USER_DIR_FILE))
        .ok()
        .is_some_and(|raw| Path::new(raw.trim()) == user_data_dir);
    let dev_matches = match (
        fs::read_to_string(sys_dir.join("device-id.txt")),
        fs::read_to_string(user_data_dir.join("device-id.txt")),
    ) {
        (Ok(a), Ok(b)) => !a.trim().is_empty() && a.trim() == b.trim(),
        _ => false,
    };
    if !src_matches && !dev_matches {
        return;
    }
    let _ = fs::remove_file(sys_dir.join("cloud_session.json"));
    let _ = fs::write(sys_dir.join("account.json"), b"{\"signed_in\":false}");
}

#[cfg(target_os = "windows")]
fn clear_system_host_cloud_session_as_system() {
    let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    if !sys_dir.is_dir() {
        return;
    }
    let _ = fs::remove_file(sys_dir.join("cloud_session.json"));
    let _ = fs::write(sys_dir.join("account.json"), b"{\"signed_in\":false}");
}

pub fn sync_cloud_session_back_to_user_dir(sys_dir: &Path) {
    let src_marker = sys_dir.join(SOURCE_USER_DIR_FILE);
    let Ok(raw) = fs::read_to_string(&src_marker) else {
        return;
    };
    let user_dir = PathBuf::from(raw.trim());
    if !user_dir.is_dir() || user_dir == sys_dir {
        return;
    }
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if let Ok(sys_vault) = kuku_remote::e2ee::TrustedControllerVault::load_or_create(sys_dir) {
        let sys_trusted = sys_vault.list_active(now_ms);
        if !sys_trusted.is_empty()
            && let Ok(user_vault) =
                kuku_remote::e2ee::TrustedControllerVault::load_or_create(&user_dir)
        {
            let _ = user_vault.merge_entries(&sys_trusted, now_ms);
        }
    }
    #[cfg(feature = "cloud")]
    {
        let Some(sys_sess) = kuku_remote::load_cloud_session(sys_dir) else {
            return;
        };
        let Some(user_sess) = kuku_remote::load_cloud_session(&user_dir) else {
            // User signed out while service was running/idle; never resurrect stale SystemHost creds.
            let _ = fs::remove_file(sys_dir.join("cloud_session.json"));
            let _ = fs::write(sys_dir.join("account.json"), b"{\"signed_in\":false}");
            return;
        };
        if user_sess.lease.user_id != sys_sess.lease.user_id {
            return;
        }
        for fname in ["cloud_session.json", "account.json", "cloud_authority_pubkey.txt"] {
            let from = sys_dir.join(fname);
            if from.is_file() {
                let _ = fs::copy(&from, user_dir.join(fname));
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn get_windows_prelogin_status() -> WindowsPreloginStatus {
    WindowsPreloginStatus {
        supported: false,
        service_installed: false,
        service_running: false,
        sas_enabled: false,
    }
}

#[cfg(not(target_os = "windows"))]
pub fn install_windows_prelogin_service(_user_data_dir: &Path) -> Result<WindowsPreloginStatus, String> {
    if kuku_remote::portable::is_portable_mode() {
        return Err("portable_service_install_forbidden".into());
    }
    Err("Windows pre-login service is only supported on Windows".to_owned())
}

#[cfg(not(target_os = "windows"))]
pub fn uninstall_windows_prelogin_service() -> Result<WindowsPreloginStatus, String> {
    Err("Windows pre-login service is only supported on Windows".to_owned())
}

#[cfg(target_os = "windows")]
pub(crate) const HANDOFF_DIR: &str = r"C:\Users\Public\KuKuRemote";

#[cfg(target_os = "windows")]
pub fn notify_prelogin_agent_yield_on_windows() -> bool {
    let dir = PathBuf::from(HANDOFF_DIR);
    let prelogin_flag = dir.join("prelogin_listening.flag");
    if !prelogin_flag.exists() {
        return false;
    }
    let _ = fs::create_dir_all(&dir);
    let yield_flag = dir.join("user_session_yield.flag");
    let _ = fs::write(&yield_flag, b"yield");
    let mut yielded = false;
    for _ in 0..400 {
        if !prelogin_flag.exists() {
            yielded = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    // Only clear `yield_flag` once `--loginwindow-agent` has actually released listeners and
    // removed `prelogin_listening.flag`, avoiding split-brain if teardown took longer than 6s.
    if yielded {
        let _ = fs::remove_file(&yield_flag);
    }
    true
}

#[cfg(target_os = "windows")]
fn query_sas_generation_enabled() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("reg")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
            "/v",
            "SoftwareSASGeneration",
        ])
        .output()
        .ok()
        .is_some_and(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            o.status.success() && (s.contains("0x1") || s.contains("0x3"))
        })
}

#[cfg(target_os = "windows")]
pub fn get_windows_prelogin_status() -> WindowsPreloginStatus {
    if kuku_remote::portable::is_portable_mode() {
        return WindowsPreloginStatus {
            supported: false,
            service_installed: false,
            service_running: false,
            sas_enabled: false,
        };
    }
    use windows::core::PCWSTR;
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
        SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_STATUS,
    };

    let mut installed = false;
    let mut running = false;
    let svc_name: Vec<u16> = WINDOWS_SERVICE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        if let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) {
            if let Ok(svc) = OpenServiceW(scm, PCWSTR(svc_name.as_ptr()), SERVICE_QUERY_STATUS) {
                installed = true;
                let mut status = SERVICE_STATUS::default();
                if QueryServiceStatus(svc, &mut status).is_ok() {
                    running = status.dwCurrentState == SERVICE_RUNNING;
                }
                let _ = CloseServiceHandle(svc);
            }
            let _ = CloseServiceHandle(scm);
        }
    }
    WindowsPreloginStatus {
        supported: true,
        service_installed: installed,
        service_running: running,
        sas_enabled: query_sas_generation_enabled(),
    }
}

#[cfg(target_os = "windows")]
fn lock_down_system_host_dir_acl() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let _ = fs::create_dir_all(WINDOWS_SYSTEM_HOST_DATA_DIR);
    // Restrict SystemHost (containing the 256-bit UAC bridge secret & host credentials) strictly to
    // NT AUTHORITY\SYSTEM (S-1-5-18) and Builtin Administrators (S-1-5-32-544).
    let _ = std::process::Command::new("icacls")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            WINDOWS_SYSTEM_HOST_DATA_DIR,
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(OI)(CI)F",
            "*S-1-5-32-544:(OI)(CI)F",
        ])
        .output();
}

#[cfg(target_os = "windows")]
pub fn apply_windows_prelogin_install_elevated(user_data_dir: &Path) -> Result<(), String> {
    apply_windows_service_install_elevated_opt(Some(user_data_dir))
}

#[cfg(target_os = "windows")]
pub fn stop_and_wait_windows_service_stopped(max_wait_ms: u64) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Services::{
        CloseServiceHandle, ControlService, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
        SC_MANAGER_CONNECT, SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_STATUS,
        SERVICE_STOP, SERVICE_STOPPED,
    };

    let svc_name: Vec<u16> = WINDOWS_SERVICE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(max_wait_ms);
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return false;
        };
        let Ok(svc) = OpenServiceW(
            scm,
            PCWSTR(svc_name.as_ptr()),
            SERVICE_STOP | SERVICE_QUERY_STATUS,
        ) else {
            let _ = CloseServiceHandle(scm);
            return true;
        };
        let mut status = SERVICE_STATUS::default();
        if QueryServiceStatus(svc, &mut status).is_ok() && status.dwCurrentState == SERVICE_STOPPED {
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
            return true;
        }
        let _ = ControlService(svc, SERVICE_CONTROL_STOP, &mut status);
        loop {
            if QueryServiceStatus(svc, &mut status).is_ok()
                && status.dwCurrentState == SERVICE_STOPPED
            {
                let _ = CloseServiceHandle(svc);
                let _ = CloseServiceHandle(scm);
                return true;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
    }
    false
}

#[cfg(target_os = "windows")]
pub fn start_and_wait_windows_service_running(max_wait_ms: u64) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, StartServiceW,
        SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START, SERVICE_STATUS,
        SERVICE_STOP_PENDING,
    };

    let svc_name: Vec<u16> = WINDOWS_SERVICE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(max_wait_ms);
    unsafe {
        let Ok(scm) = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT) else {
            return false;
        };
        let Ok(svc) = OpenServiceW(
            scm,
            PCWSTR(svc_name.as_ptr()),
            SERVICE_START | SERVICE_QUERY_STATUS,
        ) else {
            let _ = CloseServiceHandle(scm);
            return false;
        };
        let mut status = SERVICE_STATUS::default();
        while QueryServiceStatus(svc, &mut status).is_ok()
            && status.dwCurrentState == SERVICE_STOP_PENDING
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        if QueryServiceStatus(svc, &mut status).is_ok() && status.dwCurrentState == SERVICE_RUNNING {
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
            return true;
        }
        let _ = StartServiceW(svc, None);
        loop {
            if QueryServiceStatus(svc, &mut status).is_ok()
                && status.dwCurrentState == SERVICE_RUNNING
            {
                let _ = CloseServiceHandle(svc);
                let _ = CloseServiceHandle(scm);
                return true;
            }
            if std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(80));
        }
        let _ = CloseServiceHandle(svc);
        let _ = CloseServiceHandle(scm);
    }
    false
}

#[cfg(target_os = "windows")]
fn apply_windows_service_install_elevated_opt(user_data_dir: Option<&Path>) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let exe_raw = std::env::current_exe()
        .map_err(|e| format!("unable to locate executable: {e}"))?;
    let exe_resolved = fs::canonicalize(&exe_raw).unwrap_or(exe_raw);
    let exe = crate::autostart::normalize_windows_exe_path(&exe_resolved.to_string_lossy());

    if let Some(dir) = user_data_dir {
        stage_windows_system_host_dir(dir)?;
    } else {
        let _ = fs::create_dir_all(WINDOWS_SYSTEM_HOST_DATA_DIR);
    }
    lock_down_system_host_dir_acl();

    let _ = std::process::Command::new("reg")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "add",
            r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System",
            "/v",
            "SoftwareSASGeneration",
            "/t",
            "REG_DWORD",
            "/d",
            "3",
            "/f",
        ])
        .output();

    let bin_value = format!("\"{exe}\" --windows-service");
    let exists = get_windows_prelogin_status().service_installed;
    if exists {
        let _ = stop_and_wait_windows_service_stopped(5_000);
        let cfg_out = std::process::Command::new("sc")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "config",
                WINDOWS_SERVICE_NAME,
                "binPath=",
                &bin_value,
                "start=",
                "auto",
                "obj=",
                "LocalSystem",
                "DisplayName=",
                "KuKu Remote Pre-Login Service",
            ])
            .output()
            .map_err(|e| format!("failed to invoke sc config: {e}"))?;
        if !cfg_out.status.success() {
            let msg = String::from_utf8_lossy(&cfg_out.stdout);
            return Err(format!(
                "failed to reconfigure Windows service: {}",
                msg.trim()
            ));
        }
    } else {
        let create_out = std::process::Command::new("sc")
            .creation_flags(CREATE_NO_WINDOW)
            .args([
                "create",
                WINDOWS_SERVICE_NAME,
                "binPath=",
                &bin_value,
                "start=",
                "auto",
                "obj=",
                "LocalSystem",
                "DisplayName=",
                "KuKu Remote Pre-Login Service",
            ])
            .output()
            .map_err(|e| format!("failed to invoke sc create: {e}"))?;
        if !create_out.status.success() {
            let msg = String::from_utf8_lossy(&create_out.stdout);
            return Err(format!("failed to register Windows service: {}", msg.trim()));
        }
    }

    let _ = std::process::Command::new("sc")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "description",
            WINDOWS_SERVICE_NAME,
            "Provides KuKu Remote pre-login screen and input access before Windows user sign-in.",
        ])
        .output();
    let _ = std::process::Command::new("sc")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "failure",
            WINDOWS_SERVICE_NAME,
            "reset=",
            "60",
            "actions=",
            "restart/3000/restart/5000/restart/10000",
        ])
        .output();

    let started = start_and_wait_windows_service_running(4_500);
    if started {
        let stamp_path = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR).join("service_stamp.json");
        let stamp = serde_json::json!({
            "version": kuku_proto::native_build_version(),
            "exe": exe,
        });
        if let Ok(bytes) = serde_json::to_vec(&stamp) {
            let _ = fs::write(&stamp_path, bytes);
        }
    }

    Ok(())
}

#[cfg(target_os = "windows")]
pub fn ensure_windows_uac_service_installed_and_running(user_data_dir: Option<&Path>) {
    if kuku_remote::portable::is_portable_mode() {
        return;
    }
    if !crate::desktop_host::is_process_elevated() {
        static LOGGED_BOOT_UAC_NON_ELEV: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        if !LOGGED_BOOT_UAC_NON_ELEV.swap(true, std::sync::atomic::Ordering::Relaxed) {
            let sid = current_process_session_id_win32();
            let pipe_avail = sid.is_some_and(|s| {
                is_uac_worker_pipe_available_fast(s) || is_uac_control_pipe_available_fast(s)
            });
            let tcp_avail = load_uac_bridge_endpoint().is_some();
            let bridge_avail = is_uac_bridge_available_fast();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "host.uac",
                &format!(
                    "UAC bridge status at boot: is_elevated=false sid={sid:?} bridge_avail={bridge_avail} uac_pipe_avail={pipe_avail} uac_tcp_endpoint={tcp_avail}"
                ),
            );
        }
        if let Some(dir) = user_data_dir {
            let _ = request_sync_user_host_profile_via_service(dir);
        }
        return;
    }
    crate::desktop_host::ensure_windows_firewall_rules_if_elevated();
    let Ok(exe_raw) = std::env::current_exe() else {
        return;
    };
    let exe_resolved = fs::canonicalize(&exe_raw).unwrap_or(exe_raw);
    let cur_exe = crate::autostart::normalize_windows_exe_path(&exe_resolved.to_string_lossy());
    let cur_ver = kuku_proto::native_build_version();

    let st = get_windows_prelogin_status();
    let stamp_path = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR).join("service_stamp.json");
    let stamp_matches = fs::read_to_string(&stamp_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .is_some_and(|v| {
            let v_ver = v.get("version").and_then(|x| x.as_str()).unwrap_or("");
            let v_exe_raw = v.get("exe").and_then(|x| x.as_str()).unwrap_or("");
            let v_exe = crate::autostart::normalize_windows_exe_path(v_exe_raw);
            v_ver == cur_ver && v_exe.eq_ignore_ascii_case(&cur_exe)
        });

    if st.service_installed && stamp_matches {
        if let Some(dir) = user_data_dir {
            let src_marker = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR).join(SOURCE_USER_DIR_FILE);
            if !src_marker.is_file() {
                let _ = stage_windows_system_host_dir(dir);
                lock_down_system_host_dir_acl();
            }
        }
        let running = st.service_running || start_and_wait_windows_service_running(3_500);
        if running {
            static LOGGED_BOOT_UAC_OK: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(false);
            if !LOGGED_BOOT_UAC_OK.swap(true, std::sync::atomic::Ordering::Relaxed) {
                let sid = current_process_session_id_win32();
                let pipe_avail = sid.is_some_and(|s| {
                    is_uac_worker_pipe_available_fast(s) || is_uac_control_pipe_available_fast(s)
                });
                let tcp_avail = load_uac_bridge_endpoint().is_some();
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "host.uac",
                    &format!(
                        "UAC service ready at boot: is_elevated=true service_installed=true service_running=true sid={sid:?} uac_pipe_avail={pipe_avail} uac_tcp_endpoint={tcp_avail}"
                    ),
                );
            }
            return;
        }
    }

    if let Err(e) = apply_windows_service_install_elevated_opt(user_data_dir) {
        static LAST_UAC_INSTALL_ERR_DIAG_MS: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let now_ms = uac_monotonic_ms().max(1);
        let prev = LAST_UAC_INSTALL_ERR_DIAG_MS.load(std::sync::atomic::Ordering::Relaxed);
        if (prev == 0 || now_ms.saturating_sub(prev) >= 15_000)
            && LAST_UAC_INSTALL_ERR_DIAG_MS
                .compare_exchange(
                    prev,
                    now_ms,
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::Relaxed,
                )
                .is_ok()
        {
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Warn,
                "host.uac",
                &format!("ensure_windows_uac_service_installed_and_running failed: {e}"),
            );
        }
    }
}

#[cfg(target_os = "windows")]
static LAST_UAC_SERVICE_NUDGE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "windows")]
pub fn nudge_ensure_uac_service_async() {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    let prev = LAST_UAC_SERVICE_NUDGE_MS.load(std::sync::atomic::Ordering::Relaxed);
    if now_ms.saturating_sub(prev) < 5_000 {
        return;
    }
    if LAST_UAC_SERVICE_NUDGE_MS
        .compare_exchange(
            prev,
            now_ms,
            std::sync::atomic::Ordering::SeqCst,
            std::sync::atomic::Ordering::Relaxed,
        )
        .is_ok()
    {
        std::thread::spawn(|| {
            ensure_windows_uac_service_installed_and_running(None);
            notify_uac_helper_active_session_if_needed(true);
        });
    }
}

#[cfg(target_os = "windows")]
pub fn apply_windows_prelogin_uninstall_elevated() -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let _ = std::process::Command::new("sc")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["stop", WINDOWS_SERVICE_NAME])
        .output();
    std::thread::sleep(std::time::Duration::from_millis(400));
    let _ = std::process::Command::new("sc")
        .creation_flags(CREATE_NO_WINDOW)
        .args(["delete", WINDOWS_SERVICE_NAME])
        .output();
    let _ = fs::remove_dir_all(r"C:\ProgramData\KuKuRemote");
    let _ = fs::remove_dir_all(HANDOFF_DIR);
    Ok(())
}

#[cfg(target_os = "windows")]
pub fn install_windows_prelogin_service(user_data_dir: &Path) -> Result<WindowsPreloginStatus, String> {
    if kuku_remote::portable::is_portable_mode() {
        return Err("portable_service_install_forbidden".into());
    }
    let _ = crate::autostart::set_autostart_enabled(true);
    let perm = crate::desktop_host::permission_status();
    if perm.is_elevated {
        apply_windows_prelogin_install_elevated(user_data_dir)?;
        for _ in 0..8 {
            let st = get_windows_prelogin_status();
            if st.service_running {
                return Ok(st);
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
        return Ok(get_windows_prelogin_status());
    }

    let exe_raw = std::env::current_exe()
        .map_err(|e| format!("unable to locate executable: {e}"))?;
    let exe_resolved = fs::canonicalize(&exe_raw).unwrap_or(exe_raw);
    let exe = crate::autostart::normalize_windows_exe_path(&exe_resolved.to_string_lossy());
    let arg_str = format!(
        "--install-windows-prelogin \"{}\"",
        user_data_dir.to_string_lossy().trim_end_matches('\\')
    );
    if !run_elevated_self_command(&exe, &arg_str) {
        return Err("UAC administrator authorization was declined or failed".to_owned());
    }
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let st = get_windows_prelogin_status();
        if st.service_installed && st.service_running {
            return Ok(st);
        }
    }
    let st = get_windows_prelogin_status();
    if st.service_installed {
        Ok(st)
    } else {
        Err("Windows pre-login service did not finish starting in time".to_owned())
    }
}

#[cfg(target_os = "windows")]
pub fn uninstall_windows_prelogin_service() -> Result<WindowsPreloginStatus, String> {
    let perm = crate::desktop_host::permission_status();
    if perm.is_elevated {
        apply_windows_prelogin_uninstall_elevated()?;
        return Ok(get_windows_prelogin_status());
    }
    let exe_raw = std::env::current_exe()
        .map_err(|e| format!("unable to locate executable: {e}"))?;
    let exe_resolved = fs::canonicalize(&exe_raw).unwrap_or(exe_raw);
    let exe = crate::autostart::normalize_windows_exe_path(&exe_resolved.to_string_lossy());
    if !run_elevated_self_command(&exe, "--uninstall-windows-prelogin") {
        return Err("UAC administrator authorization was declined or failed".to_owned());
    }
    for _ in 0..25 {
        std::thread::sleep(std::time::Duration::from_millis(300));
        let st = get_windows_prelogin_status();
        if !st.service_installed {
            return Ok(st);
        }
    }
    Ok(get_windows_prelogin_status())
}

#[cfg(target_os = "windows")]
fn run_elevated_self_command(exe: &str, params: &str) -> bool {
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
    let file: Vec<u16> = exe.encode_utf16().chain(std::iter::once(0)).collect();
    let args: Vec<u16> = params.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            0,
        ) > 32
    }
}

#[cfg(any(target_os = "windows", test))]
pub(crate) const WIN_WTS_CONNECT_STATE_ACTIVE: i32 = 0;
#[cfg(any(target_os = "windows", test))]
pub(crate) const WIN_WTS_CONNECT_STATE_CONNECTED: i32 = 1;
#[cfg(any(target_os = "windows", test))]
pub(crate) const WIN_WTS_CONNECT_STATE_SHADOW: i32 = 3;
#[cfg(any(target_os = "windows", test))]
pub(crate) const WIN_WTS_CONNECT_STATE_DISCONNECTED: i32 = 4;

#[cfg(target_os = "windows")]
fn query_session_connect_state_win32(session_id: u32) -> Option<i32> {
    use windows::Win32::System::RemoteDesktop::{
        WTSConnectState, WTSFreeMemory, WTSQuerySessionInformationW, WTS_CONNECTSTATE_CLASS,
        WTS_CURRENT_SERVER_HANDLE,
    };

    if session_id == 0 || session_id == 0xFFFF_FFFF {
        return None;
    }
    unsafe {
        let mut buf = windows::core::PWSTR::null();
        let mut bytes: u32 = 0;
        let ok = WTSQuerySessionInformationW(
            Some(WTS_CURRENT_SERVER_HANDLE),
            session_id,
            WTSConnectState,
            &mut buf,
            &mut bytes,
        )
        .is_ok();
        if !ok || buf.is_null() {
            return None;
        }
        let state = if bytes as usize >= std::mem::size_of::<WTS_CONNECTSTATE_CLASS>() {
            Some((*(buf.0 as *const WTS_CONNECTSTATE_CLASS)).0)
        } else {
            None
        };
        WTSFreeMemory(buf.0 as *mut _);
        state
    }
}

#[cfg(target_os = "windows")]
fn is_console_session_user_logged_in(session_id: u32) -> bool {
    query_session_connect_state_win32(session_id) == Some(WIN_WTS_CONNECT_STATE_ACTIVE)
}

/// Runs the pure headless KRP + KuKu Cloud Mesh host loop inside the Windows `Winlogon` console
/// session without initializing Edge WebView2 or any Win32 GUI window.
#[cfg(target_os = "windows")]
fn write_win_diag_file_line(sys_dir: &Path, filename: &str, tag: &str, msg: &str) {
    use std::io::Write as _;

    let diag_dir = sys_dir.join("diagnostics");
    let _ = fs::create_dir_all(&diag_dir);
    let log_path = diag_dir.join(filename);
    if let Ok(meta) = fs::metadata(&log_path)
        && meta.len() > 512 * 1024
    {
        let prev = diag_dir.join(format!("{filename}.prev"));
        let _ = fs::remove_file(&prev);
        let _ = fs::rename(&log_path, &prev);
    }
    let ts_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let pid = std::process::id();
        let _ = writeln!(f, "[{ts_ms}] [pid={pid}] [{tag}] {msg}");
    }
}

#[cfg(target_os = "windows")]
fn append_service_supervisor_log(sys_dir: &Path, msg: &str) {
    write_win_diag_file_line(sys_dir, "service-supervisor.log", "win.service", msg);
}

#[cfg(target_os = "windows")]
fn write_prelogin_panic_note(sys_dir: &Path, context: &str, payload: &str) {
    write_win_diag_file_line(sys_dir, "prelogin-panic.log", context, payload);
}

#[cfg(target_os = "windows")]
fn format_win_panic_any(err: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = err.downcast_ref::<&str>() {
        (*s).to_owned()
    } else if let Some(s) = err.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

#[cfg(target_os = "windows")]
fn install_prelogin_panic_hook(sys_dir: PathBuf) {
    static HOOK_ONCE: std::sync::Once = std::sync::Once::new();
    HOOK_ONCE.call_once(|| {
        let prev_hook = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let msg = info.to_string();
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Error,
                "win.prelogin.panic",
                &msg,
            );
            write_prelogin_panic_note(&sys_dir, "panic_hook", &msg);
            prev_hook(info);
        }));
    });
}

#[cfg(any(target_os = "windows", test))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn compute_prelogin_worker_backoff_ms(consecutive_fast_exits: u32) -> u64 {
    match consecutive_fast_exits {
        0 => 0,
        1 => 500,
        2 => 1_000,
        3 => 2_000,
        _ => 5_000,
    }
}

#[cfg(any(target_os = "windows", test))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn update_prelogin_exit_backoff(consecutive_fast_exits: u32, uptime_ms: u64) -> (u32, u64) {
    if uptime_ms >= 10_000 {
        (0, 0)
    } else if uptime_ms < 3_000 {
        let next_streak = consecutive_fast_exits.saturating_add(1);
        (next_streak, compute_prelogin_worker_backoff_ms(next_streak))
    } else {
        (consecutive_fast_exits, 0)
    }
}

#[cfg(any(target_os = "windows", test))]
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn select_prelogin_worker_desktop_order(user_logged_in: bool) -> [&'static str; 2] {
    if user_logged_in {
        ["default", "Winlogon"]
    } else {
        ["Winlogon", "default"]
    }
}

#[cfg(target_os = "windows")]
pub fn run_headless_loginwindow_agent() {
    mark_windows_service_mode();
    let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    let _ = fs::create_dir_all(&sys_dir);
    kuku_proto::init_diagnostic_logger(
        "kuku-remote-prelogin",
        &kuku_proto::native_build_version(),
        &sys_dir,
    );
    install_prelogin_panic_hook(sys_dir.clone());

    crate::desktop_host::mark_system_desktop_worker_mode();
    crate::desktop_host::init_worker_dpi_and_timer();
    let headless_vdd_on = crate::win_vdd::read_headless_vdd_flag();
    crate::desktop_host::init_headless_virtual_display_enabled(headless_vdd_on);
    if headless_vdd_on {
        let sys_dir_vdd = sys_dir.clone();
        std::thread::Builder::new()
            .name("kuku-prelogin-vdd".into())
            .spawn(move || {
                if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _ = crate::desktop_host::ensure_headless_virtual_display_if_needed();
                })) {
                    let msg = format_win_panic_any(err.as_ref());
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Error,
                        "win.prelogin.vdd",
                        &format!("kuku-prelogin-vdd panicked: {msg}"),
                    );
                    write_prelogin_panic_note(&sys_dir_vdd, "vdd_thread", &msg);
                }
            })
            .ok();
    }

    let handoff = PathBuf::from(HANDOFF_DIR);
    let _ = fs::create_dir_all(&handoff);
    let listening_flag = handoff.join("prelogin_listening.flag");
    let yield_flag = handoff.join("user_session_yield.flag");
    let power_susp_flag = handoff.join("power_suspended.flag");
    let _ = fs::write(&listening_flag, b"active");

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .thread_stack_size(8 * 1024 * 1024)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let msg = format!("tokio runtime build failed: {err}");
            kuku_proto::record_diag(kuku_proto::DiagLevel::Error, "win.prelogin", &msg);
            write_prelogin_panic_note(&sys_dir, "tokio_build", &msg);
            let _ = fs::remove_file(&listening_flag);
            return;
        }
    };

    let sys_dir_unwind = sys_dir.clone();
    let listening_flag_unwind = listening_flag.clone();
    if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rt.block_on(async move {
            crate::register_runtime_handle(tokio::runtime::Handle::current());
            let state = std::sync::Arc::new(crate::RemoteAppState::with_data_dir(sys_dir.clone()));
            let boot_cloud_url = state
                .account
                .read()
                .ok()
                .and_then(|a| a.cloud_url.clone())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| kuku_proto::DEFAULT_OFFICIAL_CLOUD_URL.to_owned());

            // Never block KRP LAN listener or Cloud Mesh registration on proxy/WAN HTTP calls
            // (e.g. Clash TUN before user login). Refresh network profile and expired tokens asynchronously.
            tokio::spawn(async move {
                crate::cloud_account::refresh_network_profile_if_enabled(&boot_cloud_url).await;
            });

            crate::ops::force_start_loginwindow_hosting(&state);
            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "win.prelogin",
                "loginwindow-agent initialized; KRP pre-login hosting started",
            );

            let state_refresh = std::sync::Arc::clone(&state);
            tokio::spawn(async move {
                if refresh_headless_session_if_needed(&state_refresh).await {
                    crate::ops::force_start_loginwindow_hosting(&state_refresh);
                }
            });

            #[cfg(feature = "role-agent")]
            let mut last_lan_addrs = state.agent_backend.lan_addrs_if_listening();

            let mut tick: u64 = 0;
            let mut was_power_suspended = false;
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(40)).await;
                tick = tick.wrapping_add(1);

                if yield_flag.exists() {
                    break;
                }

                let now_susp = power_susp_flag.exists();
                if now_susp && !was_power_suspended {
                    was_power_suspended = true;
                    let _ = tokio::task::spawn_blocking(|| {
                        #[cfg(feature = "role-agent")]
                        crate::agent_host::notify_active_host_power_evict(
                            "host_power_suspend",
                            "被控端已进入休眠，远程连接已自动断开",
                        );
                        kuku_remote::cloud::notify_host_power_suspending_and_wait(
                            std::time::Duration::from_millis(400),
                        );
                    })
                    .await;
                } else if !now_susp && was_power_suspended {
                    was_power_suspended = false;
                    kuku_remote::cloud::set_host_power_suspended(false);
                }

                // Re-sync LAN addresses & Cloud Mesh when Ethernet/Wi-Fi finishes DHCP after reboot.
                // Cancel in-flight HTTP refresh immediately if `yield_flag` appears so login handoff
                // never stalls behind a slow token refresh.
                if tick.is_multiple_of(100) {
                    #[cfg(feature = "role-agent")]
                    {
                        let cur_addrs = state.agent_backend.lan_addrs_if_listening();
                        let need_rebind =
                            state.agent_backend.krp_port() == 0 || cur_addrs != last_lan_addrs;
                        if need_rebind {
                            last_lan_addrs = cur_addrs;
                            let yield_watch = yield_flag.clone();
                            let refreshed = tokio::select! {
                                res = refresh_headless_session_if_needed(&state) => Some(res),
                                _ = async move {
                                    while !yield_watch.exists() {
                                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                                    }
                                } => None,
                            };
                            if refreshed.is_none() || yield_flag.exists() {
                                break;
                            }
                            crate::ops::force_start_loginwindow_hosting(&state);
                        }
                    }
                }
                if tick.is_multiple_of(750) {
                    let yield_watch = yield_flag.clone();
                    let refreshed = tokio::select! {
                        res = refresh_headless_session_if_needed(&state) => Some(res),
                        _ = async move {
                            while !yield_watch.exists() {
                                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                            }
                        } => None,
                    };
                    match refreshed {
                        None => break,
                        Some(true) => crate::ops::force_start_loginwindow_hosting(&state),
                        Some(false) => {}
                    }
                }
            }

            let is_os_shutdown = fs::read_to_string(&yield_flag)
                .ok()
                .is_some_and(|s| s.trim() == "service_shutdown");
            #[cfg(feature = "role-agent")]
            if is_os_shutdown && !crate::agent_host::is_host_reboot_in_progress() {
                crate::agent_host::notify_active_host_power_evict(
                    "host_power_shutdown",
                    "被控端正在关机，远程连接已自动断开",
                );
            }
            sync_cloud_session_back_to_user_dir(&sys_dir);
            let _ = crate::desktop_host::set_privacy_blackout(false);
            crate::desktop_host::restore_all_display_resolutions();
            crate::desktop_host::release_all_modifiers();
            if is_os_shutdown {
                let _ = tokio::task::spawn_blocking(|| {
                    kuku_remote::cloud::notify_host_power_suspending_and_wait(
                        std::time::Duration::from_millis(350),
                    );
                })
                .await;
            }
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
            // Give TCP 17582 / WS sockets a brief window to finish releasing before signaling
            // the user-session host that takeover can bind immediately.
            tokio::time::sleep(std::time::Duration::from_millis(120)).await;
            let _ = fs::remove_file(&listening_flag);
            let _ = fs::remove_file(&yield_flag);
        });
    })) {
        let msg = format_win_panic_any(err.as_ref());
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Error,
            "win.prelogin.panic",
            &format!("loginwindow-agent unwound: {msg}"),
        );
        write_prelogin_panic_note(&sys_dir_unwind, "block_on_unwind", &msg);
        let _ = fs::remove_file(&listening_flag_unwind);
    }
}

#[cfg(target_os = "windows")]
async fn refresh_headless_session_if_needed(state: &crate::RemoteAppState) -> bool {
    #[cfg(not(feature = "cloud"))]
    {
        let _ = state;
        false
    }
    #[cfg(feature = "cloud")]
    {
        if !crate::ops::cloud_session_needs_maintenance(state) {
            return false;
        }
        let Some(_maint_guard) = state.cloud.try_begin_session_maintenance() else {
            return false;
        };
        match crate::ops::maintain_cloud_session_health(state).await {
            crate::ops::CloudSessionHealthAction::Refreshed(_) => {
                sync_cloud_session_back_to_user_dir(&state.data_dir);
                true
            }
            crate::ops::CloudSessionHealthAction::SignedOut(_) => {
                sync_cloud_session_back_to_user_dir(&state.data_dir);
                false
            }
            crate::ops::CloudSessionHealthAction::Unchanged
            | crate::ops::CloudSessionHealthAction::TransientFailure(_) => false,
        }
    }
}

#[cfg(target_os = "windows")]
static SERVICE_STOP_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "windows")]
static SERVICE_RESTART_FOR_OTA: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
#[cfg(target_os = "windows")]
static SERVICE_OTA_APPLY_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();
#[cfg(target_os = "windows")]
static SERVICE_STATUS_HANDLE_RAW: std::sync::atomic::AtomicIsize =
    std::sync::atomic::AtomicIsize::new(0);
#[cfg(target_os = "windows")]
static SERVICE_WAKE_PAIR: std::sync::OnceLock<(std::sync::Mutex<bool>, std::sync::Condvar)> =
    std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
fn notify_service_loop_wakeup() {
    let pair = SERVICE_WAKE_PAIR
        .get_or_init(|| (std::sync::Mutex::new(false), std::sync::Condvar::new()));
    if let Ok(mut ready) = pair.0.lock() {
        *ready = true;
        pair.1.notify_all();
    }
}

#[cfg(target_os = "windows")]
pub fn run_windows_service_entry() {
    mark_windows_service_mode();
    use windows::core::PWSTR;
    use windows::Win32::System::Services::{
        StartServiceCtrlDispatcherW, SERVICE_TABLE_ENTRYW,
    };

    let mut name_w: Vec<u16> = WINDOWS_SERVICE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR(name_w.as_mut_ptr()),
            lpServiceProc: Some(kuku_service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: PWSTR::null(),
            lpServiceProc: None,
        },
    ];
    unsafe {
        let _ = StartServiceCtrlDispatcherW(table.as_ptr());
    }
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn kuku_service_ctrl_handler(
    control: u32,
    event_type: u32,
    _event_data: *mut std::ffi::c_void,
    _context: *mut std::ffi::c_void,
) -> u32 {
    use windows::Win32::Foundation::NO_ERROR;
    use windows::Win32::System::Services::{
        SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_POWEREVENT, SERVICE_CONTROL_SESSIONCHANGE,
        SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP,
    };

    const PBT_APMSUSPEND: u32 = 0x0004;
    const PBT_APMRESUMESUSPEND: u32 = 0x0007;
    const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;

    if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
        SERVICE_STOP_REQUESTED.store(true, std::sync::atomic::Ordering::SeqCst);
        let handoff = PathBuf::from(HANDOFF_DIR);
        let _ = fs::create_dir_all(&handoff);
        let reason_bytes: &[u8] = if control == SERVICE_CONTROL_SHUTDOWN {
            b"service_shutdown"
        } else {
            b"service_stop"
        };
        let _ = fs::write(handoff.join("user_session_yield.flag"), reason_bytes);
        notify_service_loop_wakeup();
    } else if control == SERVICE_CONTROL_POWEREVENT {
        let handoff = PathBuf::from(HANDOFF_DIR);
        let susp_flag = handoff.join("power_suspended.flag");
        if event_type == PBT_APMSUSPEND {
            let _ = fs::create_dir_all(&handoff);
            let _ = fs::write(&susp_flag, b"suspended");
            notify_service_loop_wakeup();
        } else if event_type == PBT_APMRESUMESUSPEND || event_type == PBT_APMRESUMEAUTOMATIC {
            let _ = fs::remove_file(&susp_flag);
            notify_service_loop_wakeup();
        }
    } else if control == SERVICE_CONTROL_SESSIONCHANGE {
        notify_service_loop_wakeup();
    } else if control == SERVICE_CONTROL_INTERROGATE {
        return NO_ERROR.0;
    }
    NO_ERROR.0
}

#[cfg(target_os = "windows")]
fn report_scm_state(
    state: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE,
    controls: u32,
) {
    use windows::Win32::Foundation::NO_ERROR;
    use windows::Win32::System::Services::{
        SetServiceStatus, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_WIN32_OWN_PROCESS,
    };

    let raw = SERVICE_STATUS_HANDLE_RAW.load(std::sync::atomic::Ordering::SeqCst);
    if raw == 0 {
        return;
    }
    let handle = SERVICE_STATUS_HANDLE(raw as *mut std::ffi::c_void);
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: controls,
        dwWin32ExitCode: NO_ERROR.0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 2000,
    };
    unsafe {
        let _ = SetServiceStatus(handle, &status);
    }
}

#[cfg(target_os = "windows")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinLuid {
    low_part: u32,
    high_part: i32,
}

#[cfg(target_os = "windows")]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct WinLuidAndAttributes {
    luid: WinLuid,
    attributes: u32,
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct WinTokenPrivileges1 {
    privilege_count: u32,
    privileges: [WinLuidAndAttributes; 1],
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct WinWtsProcessInfoW {
    session_id: u32,
    process_id: u32,
    p_process_name: *mut u16,
    p_user_sid: *mut std::ffi::c_void,
}

#[cfg(target_os = "windows")]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn LookupPrivilegeValueW(
        lp_system_name: *const u16,
        lp_name: *const u16,
        lp_luid: *mut WinLuid,
    ) -> i32;
    fn AdjustTokenPrivileges(
        token_handle: *mut std::ffi::c_void,
        disable_all_privileges: i32,
        new_state: *const WinTokenPrivileges1,
        buffer_length: u32,
        previous_state: *mut std::ffi::c_void,
        return_length: *mut u32,
    ) -> i32;
}

#[cfg(target_os = "windows")]
#[link(name = "wtsapi32")]
unsafe extern "system" {
    fn WTSEnumerateProcessesW(
        h_server: *mut std::ffi::c_void,
        reserved: u32,
        version: u32,
        pp_process_info: *mut *mut WinWtsProcessInfoW,
        p_count: *mut u32,
    ) -> i32;
    fn WTSFreeMemory(p_memory: *mut std::ffi::c_void);
}

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetExitCodeProcess(h_process: *mut std::ffi::c_void, lp_exit_code: *mut u32) -> i32;
    fn ProcessIdToSessionId(dw_process_id: u32, p_session_id: *mut u32) -> i32;
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut std::ffi::c_void;
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut std::ffi::c_void;
    fn GetProcAddress(
        h_module: *mut std::ffi::c_void,
        lp_proc_name: *const std::ffi::c_char,
    ) -> *const std::ffi::c_void;
}

#[cfg(target_os = "windows")]
fn enable_token_privileges(tok: windows::Win32::Foundation::HANDLE) {
    const SE_PRIVILEGE_ENABLED: u32 = 0x0000_0002;
    for priv_name in [
        "SeDebugPrivilege",
        "SeTcbPrivilege",
        "SeAssignPrimaryTokenPrivilege",
        "SeIncreaseQuotaPrivilege",
    ] {
        let wide: Vec<u16> = priv_name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut luid = WinLuid::default();
        unsafe {
            if LookupPrivilegeValueW(std::ptr::null(), wide.as_ptr(), &mut luid) != 0 {
                let tp = WinTokenPrivileges1 {
                    privilege_count: 1,
                    privileges: [WinLuidAndAttributes {
                        luid,
                        attributes: SE_PRIVILEGE_ENABLED,
                    }],
                };
                let _ = AdjustTokenPrivileges(
                    tok.0,
                    0,
                    &tp,
                    std::mem::size_of::<WinTokenPrivileges1>() as u32,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
            }
        }
    }
}

#[cfg(target_os = "windows")]
fn find_session_winlogon_pid(console_sid: u32) -> Option<u32> {
    unsafe {
        let mut p_info: *mut WinWtsProcessInfoW = std::ptr::null_mut();
        let mut count: u32 = 0;
        if WTSEnumerateProcessesW(std::ptr::null_mut(), 0, 1, &mut p_info, &mut count) == 0
            || p_info.is_null()
        {
            return None;
        }
        let mut found_pid = None;
        let entries = std::slice::from_raw_parts(p_info, count as usize);
        for entry in entries {
            if entry.session_id != console_sid || entry.p_process_name.is_null() {
                continue;
            }
            let mut len = 0usize;
            while *entry.p_process_name.add(len) != 0 && len < 260 {
                len += 1;
            }
            let name =
                String::from_utf16_lossy(std::slice::from_raw_parts(entry.p_process_name, len));
            if name.eq_ignore_ascii_case("winlogon.exe") && entry.process_id > 0 {
                found_pid = Some(entry.process_id);
                break;
            }
        }
        WTSFreeMemory(p_info.cast());
        found_pid
    }
}

#[cfg(target_os = "windows")]
fn duplicate_interactive_session_system_token(
    console_sid: u32,
) -> Option<windows::Win32::Foundation::HANDLE> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::Security::{
        DuplicateTokenEx, SecurityImpersonation, SetTokenInformation, TokenPrimary,
        TokenSessionId, TokenUIAccess, TOKEN_ALL_ACCESS, TOKEN_ADJUST_PRIVILEGES, TOKEN_DUPLICATE,
        TOKEN_QUERY,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_INFORMATION,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let mut self_tok = HANDLE::default();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut self_tok,
        )
        .is_ok()
        {
            enable_token_privileges(self_tok);
            let _ = CloseHandle(self_tok);
        }

        // Prefer duplicating the interactive session's `winlogon.exe` primary token so the spawned
        // worker inherits the exact console-session WindowStation / Desktop security context.
        let mut primary_tok = HANDLE::default();
        if let Some(wl_pid) = find_session_winlogon_pid(console_sid) {
            let proc_res = OpenProcess(PROCESS_QUERY_INFORMATION, false, wl_pid)
                .or_else(|_| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, wl_pid));
            if let Ok(wl_proc) = proc_res {
                let mut wl_tok = HANDLE::default();
                let opened = OpenProcessToken(
                    wl_proc,
                    TOKEN_DUPLICATE | TOKEN_QUERY,
                    &mut wl_tok,
                )
                .is_ok();
                let _ = CloseHandle(wl_proc);
                if opened {
                    let mut cand = HANDLE::default();
                    if DuplicateTokenEx(
                        wl_tok,
                        TOKEN_ALL_ACCESS,
                        None,
                        SecurityImpersonation,
                        TokenPrimary,
                        &mut cand,
                    )
                    .is_ok()
                    {
                        primary_tok = cand;
                    }
                    let _ = CloseHandle(wl_tok);
                }
            }
        }

        let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);

        // Fallback: duplicate the current `SYSTEM` token and assign `TokenSessionId = console_sid`.
        if primary_tok.is_invalid() || primary_tok.0.is_null() {
            let mut cur_tok = HANDLE::default();
            if let Err(err) = OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut cur_tok) {
                let last_err = GetLastError();
                append_service_supervisor_log(
                    &sys_dir,
                    &format!(
                        "OpenProcessToken(self) failed for session {console_sid}: {err} (last_err={last_err})"
                    ),
                );
                return None;
            }
            let mut cand = HANDLE::default();
            let dup_res = DuplicateTokenEx(
                cur_tok,
                TOKEN_ALL_ACCESS,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut cand,
            );
            let _ = CloseHandle(cur_tok);
            if let Err(err) = dup_res {
                let last_err = GetLastError();
                append_service_supervisor_log(
                    &sys_dir,
                    &format!(
                        "DuplicateTokenEx(self) failed for session {console_sid}: {err} (last_err={last_err})"
                    ),
                );
                return None;
            }
            let sid_bytes = console_sid;
            if let Err(err) = SetTokenInformation(
                cand,
                TokenSessionId,
                (&sid_bytes as *const u32) as *const std::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            ) {
                let last_err = GetLastError();
                append_service_supervisor_log(
                    &sys_dir,
                    &format!(
                        "SetTokenInformation(TokenSessionId={console_sid}) failed: {err} (last_err={last_err})"
                    ),
                );
                let _ = CloseHandle(cand);
                return None;
            }
            primary_tok = cand;
        }

        let ui_access: u32 = 1;
        if let Err(err) = SetTokenInformation(
            primary_tok,
            TokenUIAccess,
            (&ui_access as *const u32) as *const std::ffi::c_void,
            std::mem::size_of::<u32>() as u32,
        ) {
            let last_err = GetLastError();
            let msg = format!(
                "SetTokenInformation(TokenUIAccess=1) failed for session {console_sid}: {err} (last_err={last_err})"
            );
            kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "win.service", &msg);
            append_service_supervisor_log(&sys_dir, &msg);
        }
        enable_token_privileges(primary_tok);
        Some(primary_tok)
    }
}

#[cfg(any(target_os = "windows", test))]
fn sanitize_desktop_arg(raw: &str) -> String {
    let trimmed = raw.trim();
    let cleaned: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(*c, '_' | '-' | '.'))
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "Winlogon".to_owned()
    } else {
        cleaned
    }
}

#[cfg(target_os = "windows")]
fn spawn_console_system_worker_on_desktop(
    console_sid: u32,
    desktop_short_name: &str,
    cli_args: &str,
) -> Option<(windows::Win32::Foundation::HANDLE, u32)> {
    use windows::core::{PCWSTR, PWSTR};
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        CreateProcessAsUserW, CREATE_NO_WINDOW, PROCESS_INFORMATION, STARTUPINFOW,
    };

    let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    let exe_raw = match std::env::current_exe() {
        Ok(p) => p,
        Err(err) => {
            append_service_supervisor_log(&sys_dir, &format!("current_exe failed: {err}"));
            return None;
        }
    };
    let exe_resolved = fs::canonicalize(&exe_raw).unwrap_or(exe_raw);
    let exe = crate::autostart::normalize_windows_exe_path(&exe_resolved.to_string_lossy());
    let mut cmd_w: Vec<u16> = format!("\"{exe}\" {cli_args}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let clean_desk = sanitize_desktop_arg(desktop_short_name);
    let desktop_full = format!("winsta0\\{clean_desk}");
    let mut desktop_w: Vec<u16> = desktop_full
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    unsafe {
        let dup_tok = duplicate_interactive_session_system_token(console_sid)?;
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            lpDesktop: PWSTR(desktop_w.as_mut_ptr()),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let create_res = CreateProcessAsUserW(
            Some(dup_tok),
            PCWSTR::null(),
            Some(PWSTR(cmd_w.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        );
        let _ = CloseHandle(dup_tok);
        if let Err(err) = create_res {
            let last_err = GetLastError();
            append_service_supervisor_log(
                &sys_dir,
                &format!(
                    "CreateProcessAsUserW failed desktop={desktop_full} session={console_sid} args=\"{cli_args}\": {err} (last_err={last_err})"
                ),
            );
            return None;
        }
        let _ = CloseHandle(pi.hThread);
        Some((pi.hProcess, pi.dwProcessId))
    }
}

#[cfg(target_os = "windows")]
fn spawn_console_system_worker_on_default(
    console_sid: u32,
    cli_args: &str,
) -> Option<(windows::Win32::Foundation::HANDLE, u32)> {
    spawn_console_system_worker_on_desktop(console_sid, "default", cli_args)
}

#[cfg(target_os = "windows")]
fn process_pending_system_ota_rollback_request(handoff: &Path) {
    use std::io::Read as _;

    let req_path = handoff.join("ota_rollback_request.json");
    if !req_path.is_file() {
        return;
    }
    let raw_req = fs::read_to_string(&req_path).ok();
    let _ = fs::remove_file(&req_path);
    let Some(raw_req) = raw_req else {
        return;
    };
    let Ok(req) = serde_json::from_str::<crate::ota_rollback::WindowsRollbackRequest>(&raw_req)
    else {
        return;
    };
    let now_ms = crate::ota_updater::now_epoch_ms();
    if now_ms.saturating_sub(req.requested_at_ms) > 120_000 {
        return;
    }

    let sys_root = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    let sys_rb_root = sys_root.join(crate::ota_rollback::ROLLBACK_DIR_NAME);
    let manifest_path = sys_rb_root.join("trusted_rollback_manifest.json");
    let Ok(raw_manifest) = fs::read_to_string(&manifest_path) else {
        return;
    };
    let Ok(manifest) =
        serde_json::from_str::<crate::ota_rollback::TrustedSystemRollbackManifest>(&raw_manifest)
    else {
        return;
    };
    if manifest.from_version != req.from_version || manifest.to_version != req.to_version {
        return;
    }

    let backup_path = PathBuf::from(&manifest.backup_path);
    let Ok(canon_backup) = fs::canonicalize(&backup_path) else {
        return;
    };
    let Ok(canon_rb_root) = fs::canonicalize(&sys_rb_root) else {
        return;
    };
    if !canon_backup.starts_with(&canon_rb_root) || !canon_backup.is_file() {
        return;
    }

    let cur_exe_norm = std::env::current_exe()
        .ok()
        .map(|p| crate::autostart::normalize_windows_exe_path(&p.to_string_lossy()))
        .unwrap_or_default();
    let target_norm = crate::autostart::normalize_windows_exe_path(&manifest.target_exe);
    if cur_exe_norm.is_empty() || !cur_exe_norm.eq_ignore_ascii_case(&target_norm) {
        return;
    }

    let mut magic = [0u8; 2];
    if fs::File::open(&canon_backup)
        .and_then(|mut f| f.read_exact(&mut magic))
        .is_err()
        || &magic != b"MZ"
    {
        return;
    }
    let Ok((actual_sha, _)) = crate::ota_updater::compute_file_sha256_streaming(&canon_backup)
    else {
        return;
    };
    if actual_sha != manifest.backup_sha256.trim().to_ascii_lowercase() {
        return;
    }

    let target_exe = PathBuf::from(&target_norm);
    let Some(exe_dir) = target_exe.parent() else {
        return;
    };
    let dir_staging = exe_dir.join("kuku-remote-app.staging.tmp");
    let mut old_exe = exe_dir.join("kuku-remote-app.old.exe");
    if fs::copy(&canon_backup, &dir_staging).is_err() {
        return;
    }
    let _ = fs::remove_file(&old_exe);
    if old_exe.exists() {
        old_exe = exe_dir.join(format!("kuku-remote-app.old.{now_ms}.exe"));
    }
    if fs::rename(&target_exe, &old_exe).is_err() {
        let _ = fs::remove_file(&dir_staging);
        return;
    }
    if fs::rename(&dir_staging, &target_exe).is_err() {
        let _ = fs::rename(&old_exe, &target_exe);
        return;
    }

    let stamp_path = sys_root.join("service_stamp.json");
    let stamp = serde_json::json!({
        "version": manifest.from_version,
        "exe": target_norm,
    });
    if let Ok(bytes) = serde_json::to_vec(&stamp) {
        let _ = fs::write(&stamp_path, bytes);
    }
    let _ = fs::remove_file(&manifest_path);

    let done = crate::ota_rollback::WindowsRollbackDone {
        ok: true,
        restored_version: manifest.from_version,
        detail: "restored via KuKuRemoteService".to_owned(),
        at_ms: crate::ota_updater::now_epoch_ms(),
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&done) {
        let tmp = handoff.join("ota_rollback_done.json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, handoff.join("ota_rollback_done.json"));
        }
    }
}

#[cfg(target_os = "windows")]
unsafe extern "system" fn kuku_service_main(_argc: u32, _argv: *mut windows::core::PWSTR) {
    use windows::core::PCWSTR;
    use windows::Win32::System::Services::{
        RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_POWEREVENT, SERVICE_ACCEPT_SESSIONCHANGE,
        SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
        SERVICE_STOPPED,
    };

    // Ultra-early breadcrumb before any SCM registration so `#99` startup faults still leave a trace.
    {
        let early_sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
        let diag_dir = early_sys_dir.join("diagnostics");
        let _ = fs::create_dir_all(&diag_dir);
        let log_path = diag_dir.join("service-supervisor.log");
        let ts_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        if let Ok(mut f) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
        {
            use std::io::Write as _;
            let _ = writeln!(
                f,
                "[{ts_ms}] [pid={}] [win.service] kuku_service_main entry (pre-SCM)",
                std::process::id()
            );
        }
    }

    SERVICE_STOP_REQUESTED.store(false, std::sync::atomic::Ordering::SeqCst);
    let svc_name: Vec<u16> = WINDOWS_SERVICE_NAME
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let Ok(status_handle) = (unsafe {
        RegisterServiceCtrlHandlerExW(
            PCWSTR(svc_name.as_ptr()),
            Some(kuku_service_ctrl_handler),
            None,
        )
    }) else {
        return;
    };
    SERVICE_STATUS_HANDLE_RAW.store(
        status_handle.0 as isize,
        std::sync::atomic::Ordering::SeqCst,
    );
    report_scm_state(SERVICE_START_PENDING, 0);
    report_scm_state(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP
            | SERVICE_ACCEPT_SHUTDOWN
            | SERVICE_ACCEPT_SESSIONCHANGE
            | SERVICE_ACCEPT_POWEREVENT,
    );

    let sys_dir = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    append_service_supervisor_log(&sys_dir, "kuku_service_main entered; SCM state=SERVICE_RUNNING");
    // Run the supervisor loop on a dedicated 8 MiB stack thread so SCM-owned threads never hit
    // `0xc00000fd STATUS_STACK_OVERFLOW` (`#99`), falling back inline only if thread spawn fails.
    let sys_dir_thread = sys_dir.clone();
    match std::thread::Builder::new()
        .name("kuku-svc-supervisor".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || run_windows_service_supervisor_loop(&sys_dir_thread))
    {
        Ok(handle) => {
            let _ = handle.join();
        }
        Err(err) => {
            append_service_supervisor_log(
                &sys_dir,
                &format!("failed to spawn 8MiB supervisor thread ({err}); running inline"),
            );
            run_windows_service_supervisor_loop(&sys_dir);
        }
    }
    if SERVICE_RESTART_FOR_OTA.swap(false, std::sync::atomic::Ordering::SeqCst) {
        append_service_supervisor_log(
            &sys_dir,
            "Exiting non-zero to trigger SCM restart onto newly applied signed Core OTA binary",
        );
        std::process::exit(1);
    }
    report_scm_state(SERVICE_STOPPED, 0);
}

#[cfg(target_os = "windows")]
fn run_windows_service_supervisor_loop(sys_dir: &Path) {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
    use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
    use windows::Win32::System::Services::SERVICE_STOP_PENDING;
    use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};
    // Sweep any leftover files in ota_stage from an interrupted Core OTA update.
    if let Ok(entries) = fs::read_dir(sys_dir.join("ota_stage")) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file()
                && let Some(name) = p.file_name().and_then(|n| n.to_str())
                && {
                    let lower = name.to_ascii_lowercase();
                    lower.starts_with("core-")
                        && (lower.ends_with(".pkg") || lower.ends_with(".bin"))
                }
            {
                let _ = fs::remove_file(&p);
            }
        }
    }

    if let Err(err) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handoff = PathBuf::from(HANDOFF_DIR);
        let _ = fs::create_dir_all(&handoff);
        let listening_flag = handoff.join("prelogin_listening.flag");
        let yield_flag = handoff.join("user_session_yield.flag");
        let _ = fs::remove_file(&yield_flag);
        let _ = fs::remove_file(handoff.join("power_suspended.flag"));
        let uac_ep_path = uac_bridge_endpoint_path();
        spawn_service_control_pipe_server();

        let mut worker_proc: Option<(HANDLE, u32, u32)> = None;
        let mut worker_spawned_at: Option<std::time::Instant> = None;
        let mut worker_fast_exit_streak: u32 = 0;
        let mut worker_next_spawn_at: Option<std::time::Instant> = None;
        let mut uac_helper_proc: Option<(HANDLE, u32, u32)> = None;
        let mut logged_in_since: Option<std::time::Instant> = None;

        while !SERVICE_STOP_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
            process_pending_system_ota_rollback_request(&handoff);
            if let Some((h, sid, pid)) = worker_proc {
                let alive = unsafe { WaitForSingleObject(h, 0) == WAIT_TIMEOUT };
                if !alive {
                    let mut exit_code: u32 = u32::MAX;
                    unsafe {
                        let _ = GetExitCodeProcess(h.0, &mut exit_code);
                        let _ = CloseHandle(h);
                    }
                    let uptime_ms = worker_spawned_at
                        .map(|t| t.elapsed().as_millis().min(u64::MAX as u128) as u64)
                        .unwrap_or(0);
                    let (next_streak, backoff_ms) =
                        update_prelogin_exit_backoff(worker_fast_exit_streak, uptime_ms);
                    worker_fast_exit_streak = next_streak;
                    worker_next_spawn_at = (backoff_ms > 0).then(|| {
                        std::time::Instant::now() + std::time::Duration::from_millis(backoff_ms)
                    });
                    worker_spawned_at = None;
                    worker_proc = None;
                    let _ = fs::remove_file(&listening_flag);
                    append_service_supervisor_log(
                        sys_dir,
                        &format!(
                            "loginwindow-agent exited prematurely pid={pid} session={sid} exit_code={exit_code:#x} ({exit_code}) uptime_ms={uptime_ms} streak={worker_fast_exit_streak} backoff_ms={backoff_ms}"
                        ),
                    );
                }
            }
            if let Some((h, _sid, _pid)) = uac_helper_proc {
                let alive = unsafe { WaitForSingleObject(h, 0) == WAIT_TIMEOUT };
                if !alive {
                    unsafe {
                        let _ = CloseHandle(h);
                    }
                    let _ = fs::remove_file(&uac_ep_path);
                    uac_helper_proc = None;
                }
            }

            let console_sid = unsafe { WTSGetActiveConsoleSessionId() };
            let mut user_logged_in = false;
            if console_sid != 0 && console_sid != 0xFFFF_FFFF {
                user_logged_in = is_console_session_user_logged_in(console_sid);
                if !user_logged_in {
                    logged_in_since = None;
                    if let Some((h, _, _)) = uac_helper_proc.take() {
                        unsafe {
                            let _ = TerminateProcess(h, 0);
                            let _ = CloseHandle(h);
                        }
                        let _ = fs::remove_file(&uac_ep_path);
                    }
                    let mut excluded_pids = Vec::with_capacity(4);
                    excluded_pids.push(std::process::id());
                    if let Some((_, _, wpid)) = worker_proc {
                        excluded_pids.push(wpid);
                    }
                    let active_uac_wpid =
                        ACTIVE_UAC_WORKER_PID.load(std::sync::atomic::Ordering::Acquire);
                    if active_uac_wpid != 0 {
                        excluded_pids.push(active_uac_wpid);
                    }
                    let suppress_loginwindow = should_suppress_loginwindow_agent_for_user_session(
                        console_sid,
                        &excluded_pids,
                    );
                    if suppress_loginwindow {
                        worker_fast_exit_streak = 0;
                        worker_next_spawn_at = None;
                        if let Some((h, _, _)) = worker_proc.take() {
                            worker_spawned_at = None;
                            let _ = fs::write(&yield_flag, b"user_session_present");
                            let is_os_shutdown = fs::read_to_string(&yield_flag)
                .ok()
                .is_some_and(|s| s.trim() == "service_shutdown");
            #[cfg(feature = "role-agent")]
            if is_os_shutdown && !crate::agent_host::is_host_reboot_in_progress() {
                crate::agent_host::notify_active_host_power_evict(
                    "host_power_shutdown",
                    "被控端正在关机，远程连接已自动断开",
                );
            }
            let _ = is_os_shutdown;
            sync_cloud_session_back_to_user_dir(sys_dir);
                            unsafe {
                                if WaitForSingleObject(h, 2500) == WAIT_TIMEOUT {
                                    let _ = TerminateProcess(h, 0);
                                }
                                let _ = CloseHandle(h);
                            }
                            let _ = fs::remove_file(&listening_flag);
                        }
                    } else {
                        let wrong_session =
                            worker_proc.is_some_and(|(_, sid, _)| sid != console_sid);
                        if wrong_session
                            && let Some((h, _, _)) = worker_proc.take()
                        {
                            worker_spawned_at = None;
                            worker_fast_exit_streak = 0;
                            worker_next_spawn_at = None;
                            unsafe {
                                let _ = TerminateProcess(h, 0);
                                let _ = CloseHandle(h);
                            }
                            let _ = fs::remove_file(&listening_flag);
                        }
                        if worker_proc.is_none()
                            && worker_next_spawn_at
                                .is_none_or(|dl| std::time::Instant::now() >= dl)
                        {
                            let _ = fs::remove_file(&yield_flag);
                            let _ = fs::remove_file(&listening_flag);
                            sync_from_registered_user_dir_to_system();
                            let desktop_order = select_prelogin_worker_desktop_order(false);
                            for desktop_name in desktop_order {
                                if let Some((child_h, child_pid)) =
                                    spawn_console_system_worker_on_desktop(
                                        console_sid,
                                        desktop_name,
                                        "--autostart --loginwindow-agent",
                                    )
                                {
                                    append_service_supervisor_log(
                                        sys_dir,
                                        &format!(
                                            "spawned loginwindow-agent pid={child_pid} session={console_sid} desktop=winsta0\\{desktop_name}"
                                        ),
                                    );
                                    worker_proc = Some((child_h, console_sid, child_pid));
                                    worker_spawned_at = Some(std::time::Instant::now());
                                    worker_next_spawn_at = None;
                                    break;
                                }
                            }
                            if worker_proc.is_none() {
                                worker_fast_exit_streak =
                                    worker_fast_exit_streak.saturating_add(1);
                                let backoff_ms =
                                    compute_prelogin_worker_backoff_ms(worker_fast_exit_streak)
                                        .max(500);
                                worker_next_spawn_at = Some(
                                    std::time::Instant::now()
                                        + std::time::Duration::from_millis(backoff_ms),
                                );
                                append_service_supervisor_log(
                                    sys_dir,
                                    &format!(
                                        "all loginwindow-agent spawn attempts failed for session={console_sid}; streak={worker_fast_exit_streak} backoff_ms={backoff_ms}"
                                    ),
                                );
                            }
                        }
                    }
                } else {
                    worker_fast_exit_streak = 0;
                    worker_next_spawn_at = None;
                    if worker_proc.is_some() {
                        // Keep `--loginwindow-agent` streaming seamlessly across Windows 11
                        // "Welcome" (`欢迎`) profile initialization until the user-session host
                        // signals `user_session_yield.flag`. Only force-retire after 60s wall-clock
                        // IF a user-session host process actually exists — never kill pre-login
                        // into permanent offline when autostart is disabled or delayed.
                        let login_elapsed = *logged_in_since.get_or_insert_with(std::time::Instant::now);
                        let mut excluded_pids = Vec::with_capacity(4);
                        excluded_pids.push(std::process::id());
                        if let Some((_, _, wpid)) = worker_proc {
                            excluded_pids.push(wpid);
                        }
                        let active_uac_wpid =
                            ACTIVE_UAC_WORKER_PID.load(std::sync::atomic::Ordering::Acquire);
                        if active_uac_wpid != 0 {
                            excluded_pids.push(active_uac_wpid);
                        }
                        let should_yield = yield_flag.exists()
                            || (login_elapsed.elapsed() >= std::time::Duration::from_secs(60)
                                && should_suppress_loginwindow_agent_for_user_session(
                                    console_sid,
                                    &excluded_pids,
                                ));
                        if should_yield {
                            let _ = fs::write(&yield_flag, b"user_logged_in");
                            let is_os_shutdown = fs::read_to_string(&yield_flag)
                .ok()
                .is_some_and(|s| s.trim() == "service_shutdown");
            #[cfg(feature = "role-agent")]
            if is_os_shutdown && !crate::agent_host::is_host_reboot_in_progress() {
                crate::agent_host::notify_active_host_power_evict(
                    "host_power_shutdown",
                    "被控端正在关机，远程连接已自动断开",
                );
            }
            let _ = is_os_shutdown;
            sync_cloud_session_back_to_user_dir(sys_dir);
                            if let Some((h, _, _)) = worker_proc.take() {
                                worker_spawned_at = None;
                                unsafe {
                                    if WaitForSingleObject(h, 2500) == WAIT_TIMEOUT {
                                        let _ = TerminateProcess(h, 0);
                                    }
                                    let _ = CloseHandle(h);
                                }
                                let _ = fs::remove_file(&listening_flag);
                                let _ = fs::remove_file(&yield_flag);
                            }
                            logged_in_since = None;
                        }
                    }
                    // Keep the zero-GUI, loopback-only SYSTEM `--uac-helper` alive inside the active
                    // console session so the user's KuKu Remote host can view and click Windows UAC
                    // Secure Desktop (`WinSta0\Winlogon`) prompts without disconnecting or freezing!
                    let wrong_uac_sid =
                        uac_helper_proc.is_some_and(|(_, sid, _)| sid != console_sid);
                    if wrong_uac_sid
                        && let Some((h, _, _)) = uac_helper_proc.take()
                    {
                        unsafe {
                            let _ = TerminateProcess(h, 0);
                            let _ = CloseHandle(h);
                        }
                        let _ = fs::remove_file(&uac_ep_path);
                    }
                    if uac_helper_proc.is_none()
                        && let Some((child_h, child_pid)) =
                            spawn_console_system_worker_on_default(console_sid, "--uac-helper")
                    {
                        uac_helper_proc = Some((child_h, console_sid, child_pid));
                    }
                }
            }

            let idle_wait_ms = if user_logged_in && worker_proc.is_none() {
                5_000
            } else {
                450
            };
            let wake_pair = SERVICE_WAKE_PAIR
                .get_or_init(|| (std::sync::Mutex::new(false), std::sync::Condvar::new()));
            let mut g = wake_pair.0.lock().unwrap_or_else(|e| e.into_inner());
            if !*g && !SERVICE_STOP_REQUESTED.load(std::sync::atomic::Ordering::SeqCst) {
                let (ng, _) = wake_pair
                    .1
                    .wait_timeout(g, std::time::Duration::from_millis(idle_wait_ms))
                    .unwrap_or_else(|e| e.into_inner());
                g = ng;
            }
            *g = false;
        }

        if !SERVICE_RESTART_FOR_OTA.load(std::sync::atomic::Ordering::SeqCst) {
            report_scm_state(SERVICE_STOP_PENDING, 0);
        }
        let existing_yield = fs::read_to_string(&yield_flag).ok();
        if should_overwrite_yield_flag_with_stop(existing_yield.as_deref()) {
            let _ = fs::write(&yield_flag, b"stop");
        }
        if let Some((h, _, _)) = worker_proc.take() {
            unsafe {
                if WaitForSingleObject(h, 1500) == WAIT_TIMEOUT {
                    let _ = TerminateProcess(h, 0);
                }
                let _ = CloseHandle(h);
            }
        }
        if let Some((h, _, _)) = uac_helper_proc.take() {
            unsafe {
                let _ = TerminateProcess(h, 0);
                let _ = CloseHandle(h);
            }
        }
        let _ = fs::remove_file(&uac_ep_path);
        let _ = fs::remove_file(handoff.join(PRIVACY_BRIDGE_ENDPOINT_FILE));
        let _ = fs::remove_file(&listening_flag);
        let _ = fs::remove_file(handoff.join("power_suspended.flag"));
        let _ = fs::remove_file(&yield_flag);
    })) {
        let msg = format_win_panic_any(err.as_ref());
        append_service_supervisor_log(sys_dir, &format!("kuku_service_main panicked: {msg}"));
    }
}

// ============================================================================
// Windows SYSTEM Secure-Desktop (`WinSta0\Winlogon`) Bridge (`--uac-helper`)
// ============================================================================

#[cfg(target_os = "windows")]
const UAC_OP_CAPTURE: u8 = 0x01;
#[cfg(target_os = "windows")]
const UAC_OP_INPUT: u8 = 0x02;
#[cfg(target_os = "windows")]
const UAC_OP_COMBO: u8 = 0x03;
#[cfg(target_os = "windows")]
const UAC_OP_VDD_PROVISION: u8 = 0x04;
#[cfg(target_os = "windows")]
const UAC_OP_DESKTOP_UNLOCK: u8 = 0x05;
#[cfg(target_os = "windows")]
const UAC_CTL_SET_ACTIVE_SESSION: u8 = 0x10;
#[cfg(target_os = "windows")]
const UAC_CTL_PING_WORKER: u8 = 0x11;

/// Normalizes a Windows executable or directory path for strict kernel-identity matching.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn normalize_win_image_path_for_match(raw: &str) -> String {
    let mut s = raw.trim().replace('/', "\\");
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        s = rest.to_owned();
    } else if let Some(rest) = s.strip_prefix(r"\??\") {
        s = rest.to_owned();
    }
    let mut lower = s.to_ascii_lowercase();
    while lower.len() > 3 && lower.ends_with('\\') {
        lower.pop();
    }
    lower
}

/// Returns `true` only when `normalized_path` sits strictly inside directory `normalized_root`
/// (`\` boundary enforced so `c:\program files2\...` never matches `c:\program files`).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_path_under_win_root(normalized_path: &str, normalized_root: &str) -> bool {
    if normalized_root.is_empty() || normalized_path.len() <= normalized_root.len() {
        return false;
    }
    if normalized_root.ends_with('\\') {
        normalized_path.starts_with(normalized_root)
    } else {
        normalized_path.starts_with(normalized_root)
            && normalized_path.as_bytes().get(normalized_root.len()) == Some(&b'\\')
    }
}

/// Normalizes a known KuKu Remote Windows executable file name back to its canonical base name
/// when it carries an in-place Core OTA rename suffix (`.old.exe` or `.old.<digits>.exe`).
#[cfg(any(target_os = "windows", test))]
fn canonical_kuku_ota_exe_name(file_name: &str) -> &str {
    for base in ["kuku-remote-app", "kuku-remote-lite"] {
        if let Some(rest) = file_name.strip_prefix(base) {
            if rest == ".exe" || rest == ".old.exe" {
                return match base {
                    "kuku-remote-app" => "kuku-remote-app.exe",
                    _ => "kuku-remote-lite.exe",
                };
            }
            if let Some(mid) = rest.strip_prefix(".old.").and_then(|s| s.strip_suffix(".exe"))
                && !mid.is_empty()
                && mid.bytes().all(|b| b.is_ascii_digit())
            {
                return match base {
                    "kuku-remote-app" => "kuku-remote-app.exe",
                    _ => "kuku-remote-lite.exe",
                };
            }
        }
    }
    file_name
}

/// Returns `true` when two already-normalized lowercase Windows executable paths match verbatim OR
/// sit in the exact same directory as a known KuKu Remote OTA `.old` sibling pair.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_same_exe_or_ota_old_sibling(norm_caller: &str, norm_srv: &str) -> bool {
    if norm_caller.is_empty() || norm_srv.is_empty() {
        return false;
    }
    if norm_caller == norm_srv {
        return true;
    }
    let (Some((caller_dir, caller_name)), Some((srv_dir, srv_name))) =
        (norm_caller.rsplit_once('\\'), norm_srv.rsplit_once('\\'))
    else {
        return false;
    };
    if caller_dir.is_empty() || caller_dir != srv_dir {
        return false;
    }
    canonical_kuku_ota_exe_name(caller_name) == canonical_kuku_ota_exe_name(srv_name)
}

#[cfg(any(target_os = "windows", test))]
fn is_trusted_pipe_exe_and_privilege(
    caller_exe: &str,
    service_exe: &str,
    caller_elevated: bool,
    protected_roots: &[&str],
) -> bool {
    let norm_caller = normalize_win_image_path_for_match(caller_exe);
    let norm_srv = normalize_win_image_path_for_match(service_exe);
    if !is_same_exe_or_ota_old_sibling(&norm_caller, &norm_srv) {
        return false;
    }
    if caller_elevated {
        return true;
    }
    protected_roots.iter().any(|root| {
        let norm_root = normalize_win_image_path_for_match(root);
        is_path_under_win_root(&norm_caller, &norm_root)
            && is_path_under_win_root(&norm_srv, &norm_root)
    })
}

/// Evaluates whether a Named Pipe peer verified by kernel PID/session/image path may access
/// `--uac-helper` / `--uac-desktop-worker`.
///
/// Non-elevated callers are permitted ONLY when the service executable itself resides under an
/// administrator-protected Windows install root (e.g. `C:\Program Files\...`), blocking local UAC
/// bypasses or unprivileged tampering while allowing zero-prompt UAC clicks after install.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_uac_pipe_caller_authorized(
    caller_exe: &str,
    service_exe: &str,
    caller_sid: u32,
    console_sid: u32,
    caller_elevated: bool,
    protected_roots: &[&str],
) -> bool {
    if console_sid == 0 || caller_sid != console_sid {
        return false;
    }
    is_trusted_pipe_exe_and_privilege(caller_exe, service_exe, caller_elevated, protected_roots)
}

#[cfg(target_os = "windows")]
const SERVICE_CTL_PIPE_NAME: &str = r"\\.\pipe\KuKuRemoteServiceCtlV1";
#[cfg(any(target_os = "windows", test))]
const SVC_CTL_MAGIC: [u8; 4] = *b"KKSC";
#[cfg(any(target_os = "windows", test))]
const SVC_OP_REATTACH_SESSION_TO_CONSOLE: u8 = 0x01;
#[cfg(any(target_os = "windows", test))]
const SVC_OP_ENSURE_FIREWALL: u8 = 0x02;
#[cfg(any(target_os = "windows", test))]
const SVC_OP_SYNC_USER_HOST_PROFILE: u8 = 0x03;
#[cfg(any(target_os = "windows", test))]
const SVC_OP_CLEAR_SYSTEM_CLOUD_SESSION: u8 = 0x04;
#[cfg(any(target_os = "windows", test))]
const SVC_OP_APPLY_SIGNED_CORE_OTA: u8 = 0x05;
#[cfg(any(target_os = "windows", test))]
const MAX_SERVICE_CTL_CORE_OTA_REQ_BYTES: usize = 32 * 1024;

#[cfg(any(target_os = "windows", test))]
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct WindowsServiceSignedCoreOtaRequest {
    pub artifact: kuku_proto::SignedClientOtaArtifact,
    pub pkg_path: String,
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_service_ctl_apply_core_ota_request(
    req: &WindowsServiceSignedCoreOtaRequest,
) -> Result<Vec<u8>, &'static str> {
    let body = serde_json::to_vec(req).map_err(|_| "encode_core_ota_req_failed")?;
    if body.is_empty() || body.len() > MAX_SERVICE_CTL_CORE_OTA_REQ_BYTES {
        return Err("invalid_core_ota_req_len");
    }
    let mut out = Vec::with_capacity(9 + body.len());
    out.extend_from_slice(&encode_service_ctl_request(SVC_OP_APPLY_SIGNED_CORE_OTA));
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_service_ctl_apply_core_ota_request(
    body: &[u8],
) -> Result<WindowsServiceSignedCoreOtaRequest, &'static str> {
    if body.is_empty() || body.len() > MAX_SERVICE_CTL_CORE_OTA_REQ_BYTES {
        return Err("invalid_core_ota_req_len");
    }
    serde_json::from_slice(body).map_err(|_| "invalid_core_ota_req_json")
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_safe_service_ota_pkg_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.contains('\0') {
        return false;
    }
    let norm = normalize_win_image_path_for_match(trimmed);
    if norm.starts_with(r"\\") || norm.split('\\').any(|seg| seg == "..") {
        return false;
    }
    let bytes = norm.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
    {
        return false;
    }
    norm.contains(r"\appdata\")
        && norm.contains("kuku")
        && norm.contains(r"\updates\")
        && norm.ends_with(".pkg")
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn validate_signed_core_ota_for_service(
    artifact: &kuku_proto::SignedClientOtaArtifact,
    expected_platform: &str,
    current_native_version: &str,
    authority_pubkey_hex: &str,
    now_ms: u64,
) -> Result<String, String> {
    if artifact.kind != kuku_proto::OtaArtifactKind::CorePatch {
        return Err(format!("ota_kind_rejected: {:?}", artifact.kind));
    }
    if !artifact.product.trim().eq_ignore_ascii_case("kuku-remote") {
        return Err(format!("ota_product_rejected: {}", artifact.product.trim()));
    }
    if !artifact
        .platform
        .trim()
        .eq_ignore_ascii_case(expected_platform.trim())
    {
        return Err(format!(
            "ota_platform_mismatch: expected {expected_platform}, got {}",
            artifact.platform.trim()
        ));
    }
    // Strictly enforce HTTPS (allow_loopback = false) and verify offline Ed25519 signature.
    artifact.verify_with_authority_pubkey(authority_pubkey_hex, now_ms, false)?;
    let clean_ver = artifact.version.trim().trim_start_matches(['v', 'V']);
    if clean_ver.is_empty() || !kuku_proto::is_newer_semver(clean_ver, current_native_version) {
        return Err(format!(
            "ota_downgrade_blocked: current={current_native_version} target={clean_ver}"
        ));
    }
    let min_nat = artifact.min_native_version.trim();
    if !min_nat.is_empty() && kuku_proto::is_newer_semver(min_nat, current_native_version) {
        return Err(format!(
            "ota_min_native_version_unmet: current={current_native_version} required={min_nat}"
        ));
    }
    Ok(clean_ver.to_owned())
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn should_fallback_to_uac_after_service_core_ota_error(err: &str) -> bool {
    err.starts_with("service_ctl_pipe_unavailable")
        || err.starts_with("unsupported_op_")
        || err.starts_with("service_exe_not_protected")
        || err.starts_with("service_ctl_caller_unauthorized")
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn verify_windows_pe64_header(hdr: &[u8]) -> Result<(), String> {
    if hdr.len() < 64 || &hdr[0..2] != b"MZ" {
        return Err("ota_mz_header_invalid".to_owned());
    }
    let e_lfanew = u32::from_le_bytes([hdr[60], hdr[61], hdr[62], hdr[63]]) as usize;
    if e_lfanew < 64 || e_lfanew.saturating_add(6) > hdr.len() {
        return Err("ota_pe_header_invalid".to_owned());
    }
    if &hdr[e_lfanew..e_lfanew + 4] != b"PE\0\0" {
        return Err("ota_pe_signature_invalid".to_owned());
    }
    let machine = u16::from_le_bytes([hdr[e_lfanew + 4], hdr[e_lfanew + 5]]);
    if machine != 0x8664 {
        return Err(format!("ota_pe_arch_mismatch: 0x{machine:04x}"));
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn verify_windows_pe64_file(path: &Path) -> Result<(), String> {
    use std::io::Read as _;
    let mut f = fs::File::open(path).map_err(|_| "ota_pe_open_failed".to_owned())?;
    let mut buf = [0u8; 4096];
    let mut filled = 0usize;
    while filled < buf.len() {
        let n = f
            .read(&mut buf[filled..])
            .map_err(|_| "ota_pe_read_failed".to_owned())?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    verify_windows_pe64_header(&buf[..filled])
}

#[cfg(target_os = "windows")]
fn ensure_system_only_dir_native(dir: &Path) -> Result<(), String> {
    const SDDL_REVISION_1: u32 = 1;
    const ERROR_ALREADY_EXISTS: u32 = 183;
    const DACL_SECURITY_INFORMATION: u32 = 0x0000_0004;
    const PROTECTED_DACL_SECURITY_INFORMATION: u32 = 0x8000_0000;

    if let Some(parent) = dir.parent()
        && parent != dir
        && !parent.as_os_str().is_empty()
        && !parent.exists()
    {
        let _ = fs::create_dir_all(parent);
    }

    // Protected DACL granting Full Control strictly to SYSTEM (SY) and Builtin Administrators (BA).
    let sddl_wide: Vec<u16> = "D:P(A;OICI;GA;;;SY)(A;OICI;GA;;;BA)"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let dir_wide: Vec<u16> = dir
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
    let sd_ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_ptr(),
            SDDL_REVISION_1,
            &mut p_sd,
            std::ptr::null_mut(),
        )
    };
    if sd_ok == 0 || p_sd.is_null() {
        return Err("ota_stage_sddl_failed".to_owned());
    }

    let sa = WinSecurityAttributes {
        n_length: std::mem::size_of::<WinSecurityAttributes>() as u32,
        lp_security_descriptor: p_sd,
        b_inherit_handle: 0,
    };
    let created = unsafe { CreateDirectoryW(dir_wide.as_ptr(), &sa) };
    let create_err = if created == 0 {
        unsafe { GetLastError() }
    } else {
        0
    };
    let sec_ok = if created != 0 || create_err == ERROR_ALREADY_EXISTS {
        unsafe {
            SetFileSecurityW(
                dir_wide.as_ptr(),
                DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                p_sd,
            ) != 0
        }
    } else {
        false
    };
    unsafe {
        let _ = LocalFree(p_sd);
    }
    if !sec_ok {
        return Err("ota_stage_acl_failed".to_owned());
    }
    Ok(())
}

#[cfg(target_os = "windows")]
pub(crate) fn archive_windows_system_rollback_backup_and_stamp(
    old_exe: &Path,
    old_version: Option<&str>,
    new_version: &str,
    target_norm: &str,
) {
    let sys_root = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    let clean_new = new_version.trim().trim_start_matches(['v', 'V']);
    if let Some(old_ver) = old_version {
        let clean_old = old_ver.trim().trim_start_matches(['v', 'V']);
        if !clean_old.is_empty() && old_exe.is_file() {
            let sys_rb_root = sys_root.join(crate::ota_rollback::ROLLBACK_DIR_NAME);
            let sys_core_root = sys_rb_root.join("core");
            let sys_ver_dir = sys_core_root.join(format!("v{clean_old}"));
            if sys_core_root.is_dir()
                && let Ok(entries) = fs::read_dir(&sys_core_root)
            {
                for entry in entries.flatten() {
                    let p = entry.path();
                    if p.is_dir() && p != sys_ver_dir {
                        let _ = fs::remove_dir_all(&p);
                    }
                }
            }
            let sys_backup_exe = sys_ver_dir.join("kuku-remote-app.exe");
            if fs::create_dir_all(&sys_ver_dir).is_ok()
                && fs::copy(old_exe, &sys_backup_exe).is_ok()
                && let Ok((bak_sha, _)) =
                    crate::ota_updater::compute_file_sha256_streaming(&sys_backup_exe)
            {
                let manifest = crate::ota_rollback::TrustedSystemRollbackManifest {
                    from_version: clean_old.to_owned(),
                    to_version: clean_new.to_owned(),
                    target_exe: target_norm.to_owned(),
                    backup_path: sys_backup_exe.to_string_lossy().into_owned(),
                    backup_sha256: bak_sha,
                    created_at_ms: crate::ota_updater::now_epoch_ms(),
                };
                if let Ok(bytes) = serde_json::to_vec_pretty(&manifest) {
                    let manifest_tmp = sys_rb_root.join("trusted_rollback_manifest.json.tmp");
                    let manifest_path = sys_rb_root.join("trusted_rollback_manifest.json");
                    if fs::write(&manifest_tmp, bytes).is_ok() {
                        let _ = fs::rename(&manifest_tmp, &manifest_path);
                    }
                }
            }
        }
    }
    let stamp_path = sys_root.join("service_stamp.json");
    let stamp = serde_json::json!({
        "version": clean_new,
        "exe": target_norm,
    });
    if let Ok(bytes) = serde_json::to_vec(&stamp) {
        let _ = fs::write(&stamp_path, bytes);
    }
}

#[cfg(target_os = "windows")]
fn apply_signed_core_ota_as_system(
    req: &WindowsServiceSignedCoreOtaRequest,
) -> Result<(), String> {
    use sha2::Digest as _;
    use std::io::{Read as _, Write as _};
    use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};

    let lock = SERVICE_OTA_APPLY_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    let Ok(_guard) = lock.try_lock() else {
        return Err("ota_already_in_progress".to_owned());
    };

    if !is_safe_service_ota_pkg_path(&req.pkg_path) {
        return Err("ota_pkg_path_rejected".to_owned());
    }
    let cur_ver = kuku_proto::native_build_version();
    let expected_platform = crate::ops::current_update_platform_slot();
    let clean_ver = validate_signed_core_ota_for_service(
        &req.artifact,
        expected_platform,
        &cur_ver,
        kuku_proto::OFFICIAL_OTA_AUTHORITY_PUBKEY_HEX,
        crate::ota_updater::now_epoch_ms(),
    )?;

    // Target executable is strictly locked to the running service's own protected binary.
    let cur_exe_raw = std::env::current_exe().map_err(|_| "service_exe_unavailable".to_owned())?;
    let cur_exe_canon = fs::canonicalize(&cur_exe_raw).unwrap_or(cur_exe_raw);
    let target_norm =
        crate::autostart::normalize_windows_exe_path(&cur_exe_canon.to_string_lossy());
    let target_match = normalize_win_image_path_for_match(&target_norm);
    let roots = win_protected_install_roots();
    let in_protected_root = roots.iter().any(|root| {
        let nr = normalize_win_image_path_for_match(root);
        is_path_under_win_root(&target_match, &nr)
    });
    if !in_protected_root || !cur_exe_canon.is_file() {
        return Err("service_exe_not_protected".to_owned());
    }
    let target_exe = PathBuf::from(&target_norm);
    let exe_dir = target_exe
        .parent()
        .ok_or_else(|| "service_exe_parent_missing".to_owned())?;

    // Reject parent junctions and leaf symlinks/reparse points both via canonical path check
    // and directly on the opened handle (`FILE_FLAG_OPEN_REPARSE_POINT`).
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    let src_pkg = PathBuf::from(req.pkg_path.trim());
    let canon_src = fs::canonicalize(&src_pkg).map_err(|_| "ota_pkg_missing".to_owned())?;
    if !is_safe_service_ota_pkg_path(&canon_src.to_string_lossy()) {
        return Err("ota_reparse_point_rejected".to_owned());
    }
    let src_f = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&src_pkg)
        .map_err(|_| "ota_pkg_open_failed".to_owned())?;
    let src_meta = src_f.metadata().map_err(|_| "ota_pkg_missing".to_owned())?;
    if !src_meta.is_file()
        || src_meta.file_type().is_symlink()
        || (src_meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    {
        return Err("ota_reparse_point_rejected".to_owned());
    }

    // Isolate raw package into SYSTEM/Administrators-only staging directory with native Win32
    // SDDL APIs (zero `icacls.exe` child process spawn, zero TOCTOU against `%APPDATA%`).
    let sys_root = PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR);
    let ota_stage_dir = sys_root.join("ota_stage");
    ensure_system_only_dir_native(&sys_root)?;
    ensure_system_only_dir_native(&ota_stage_dir)?;

    let nonce = uuid::Uuid::new_v4();
    let isolated_pkg = ota_stage_dir.join(format!("core-{clean_ver}-{nonce}.pkg"));
    let dir_staging = exe_dir.join("kuku-remote-app.staging.tmp");
    struct StageCleanup {
        pkg: PathBuf,
        dir_staging: Option<PathBuf>,
    }
    impl Drop for StageCleanup {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.pkg);
            if let Some(ref p) = self.dir_staging {
                let _ = fs::remove_file(p);
            }
        }
    }
    let mut cleanup = StageCleanup {
        pkg: isolated_pkg.clone(),
        dir_staging: Some(dir_staging.clone()),
    };

    // Single-pass bounded copy + SHA-256 verification into isolated SYSTEM-only staging file.
    let expected_size = req.artifact.file_size_bytes;
    let expected_sha = req.artifact.sha256_hex.trim().to_ascii_lowercase();
    {
        let mut limited = src_f.take(expected_size.saturating_add(1));
        let dst_f =
            fs::File::create(&isolated_pkg).map_err(|_| "ota_stage_create_failed".to_owned())?;
        let mut writer = std::io::BufWriter::with_capacity(256 * 1024, dst_f);
        let mut hasher = sha2::Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut copied = 0u64;
        loop {
            let n = limited
                .read(&mut buf)
                .map_err(|_| "ota_stage_copy_failed".to_owned())?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            writer
                .write_all(&buf[..n])
                .map_err(|_| "ota_stage_copy_failed".to_owned())?;
            copied = copied.saturating_add(n as u64);
        }
        writer
            .flush()
            .map_err(|_| "ota_stage_flush_failed".to_owned())?;
        if copied != expected_size {
            return Err(format!(
                "ota_size_mismatch: expected={expected_size} actual={copied}"
            ));
        }
        let digest = hasher.finalize();
        let mut actual_sha = String::with_capacity(64);
        for b in digest {
            use std::fmt::Write as _;
            let _ = write!(&mut actual_sha, "{b:02x}");
        }
        if actual_sha != expected_sha {
            return Err("ota_sha256_mismatch".to_owned());
        }
    }

    // Stream-decompress directly from isolated verified `.pkg` into protected Program Files
    // `kuku-remote-app.staging.tmp` (eliminating redundant 30 MiB write in ProgramData).
    {
        let pkg_f = fs::File::open(&isolated_pkg).map_err(|_| "ota_pkg_reopen_failed".to_owned())?;
        let mut gz = flate2::read::GzDecoder::new(std::io::BufReader::with_capacity(
            256 * 1024,
            pkg_f,
        ))
        .take(128 * 1024 * 1024);
        let out_f =
            fs::File::create(&dir_staging).map_err(|e| format!("ota_install_copy_failed: {e}"))?;
        let mut writer = std::io::BufWriter::with_capacity(256 * 1024, out_f);
        let written = std::io::copy(&mut gz, &mut writer)
            .map_err(|_| "ota_decompress_failed".to_owned())?;
        writer
            .flush()
            .map_err(|_| "ota_bin_flush_failed".to_owned())?;
        if written < 512 * 1024 {
            return Err("ota_bin_too_small".to_owned());
        }
    }

    verify_windows_pe64_file(&dir_staging)?;

    // Atomic in-place swap inside protected Program Files install directory.
    let now_ms = crate::ota_updater::now_epoch_ms();
    let mut old_exe = exe_dir.join("kuku-remote-app.old.exe");
    let _ = fs::remove_file(&old_exe);
    if old_exe.exists() {
        old_exe = exe_dir.join(format!("kuku-remote-app.old.{now_ms}.exe"));
    }
    if let Err(e) = fs::rename(&target_exe, &old_exe) {
        return Err(format!("ota_rename_old_failed: {e}"));
    }
    if let Err(e) = fs::rename(&dir_staging, &target_exe) {
        let _ = fs::rename(&old_exe, &target_exe);
        return Err(format!("ota_rename_new_failed: {e}"));
    }
    // Successfully moved into place; do not remove target_exe in Drop guard.
    cleanup.dir_staging = None;

    // Persist SYSTEM-protected N-1 rollback snapshot so future crash recovery stays LPE-safe & 0-UAC.
    archive_windows_system_rollback_backup_and_stamp(
        &old_exe,
        Some(&cur_ver),
        &clean_ver,
        &target_norm,
    );
    let clean_old = cur_ver.trim().trim_start_matches(['v', 'V']);
    append_service_supervisor_log(
        &sys_root,
        &format!("Applied signed Core OTA {clean_old} -> {clean_ver} via KuKuRemoteService"),
    );
    Ok(())
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_safe_service_sync_user_data_dir(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 1024 || trimmed.contains('\0') {
        return false;
    }
    let norm = normalize_win_image_path_for_match(trimmed);
    // Reject UNC paths and parent-traversal segments.
    if norm.starts_with(r"\\") || norm.split('\\').any(|seg| seg == "..") {
        return false;
    }
    // Must be a drive-qualified absolute path ending in a KuKuRemote data folder.
    let bytes = norm.as_bytes();
    if bytes.len() < 4
        || !bytes[0].is_ascii_alphabetic()
        || bytes[1] != b':'
        || bytes[2] != b'\\'
    {
        return false;
    }
    // Require standard per-user AppData KuKuRemote location or ProgramData\KuKuRemote
    // so arbitrary directories cannot be copied into SystemHost.
    norm.contains(r"\appdata\") && norm.contains("kuku")
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_service_ctl_sync_profile_request(user_data_dir: &str) -> Result<Vec<u8>, &'static str> {
    let raw = user_data_dir.as_bytes();
    if raw.is_empty() || raw.len() > 1024 {
        return Err("invalid_user_data_dir_len");
    }
    let mut out = Vec::with_capacity(7 + raw.len());
    out.extend_from_slice(&encode_service_ctl_request(SVC_OP_SYNC_USER_HOST_PROFILE));
    out.extend_from_slice(&(raw.len() as u16).to_le_bytes());
    out.extend_from_slice(raw);
    Ok(out)
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_service_ctl_request(op: u8) -> [u8; 5] {
    [
        SVC_CTL_MAGIC[0],
        SVC_CTL_MAGIC[1],
        SVC_CTL_MAGIC[2],
        SVC_CTL_MAGIC[3],
        op,
    ]
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_service_ctl_request(buf: &[u8; 5]) -> Result<u8, &'static str> {
    if buf[0..4] != SVC_CTL_MAGIC {
        return Err("invalid_service_ctl_magic");
    }
    Ok(buf[4])
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn encode_service_ctl_response(ok: bool, detail: &str) -> Vec<u8> {
    let raw = detail.as_bytes();
    let capped_len = raw.len().min(1024);
    let mut out = Vec::with_capacity(3 + capped_len);
    out.push(u8::from(ok));
    out.extend_from_slice(&(capped_len as u16).to_le_bytes());
    out.extend_from_slice(&raw[..capped_len]);
    out
}

#[cfg(any(target_os = "windows", test))]
pub(crate) fn decode_service_ctl_response(hdr: &[u8; 3], body: &[u8]) -> Result<(), String> {
    let msg = String::from_utf8_lossy(body).into_owned();
    if hdr[0] != 0 {
        Ok(())
    } else if msg.is_empty() {
        Err("service_ctl_failed".to_owned())
    } else {
        Err(msg)
    }
}

/// Evaluates whether a Session-0 Service Control Named Pipe peer (`\\.\pipe\KuKuRemoteServiceCtlV1`)
/// is authorized without requiring `caller_sid == console_sid` (needed when the caller lives in
/// a disconnected RDP session).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_service_ctl_pipe_caller_authorized(
    caller_exe: &str,
    service_exe: &str,
    caller_sid: u32,
    caller_elevated: bool,
    protected_roots: &[&str],
) -> bool {
    if caller_sid == 0 || caller_sid == 0xFFFF_FFFF {
        return false;
    }
    is_trusted_pipe_exe_and_privilege(caller_exe, service_exe, caller_elevated, protected_roots)
}

/// Security gate for `SVC_OP_REATTACH_SESSION_TO_CONSOLE`: never hijack Session 0, active console,
/// or active RDP sessions — only `WTSDisconnected` (`4`) non-zero user sessions are eligible.
#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_session_eligible_for_console_reattach(
    caller_sid: u32,
    wts_connect_state: Option<i32>,
) -> bool {
    caller_sid != 0
        && caller_sid != 0xFFFF_FFFF
        && wts_connect_state == Some(WIN_WTS_CONNECT_STATE_DISCONNECTED)
}

/// Evaluates whether `--loginwindow-agent` on `console_sid` must be suppressed because a user-session
/// KuKu Remote host (`kuku-remote-app.exe`) is already running in an active or disconnected user
/// session (avoiding duplicate `17582` port / `device_id` split-brain during RDP or console reattach).
#[cfg(any(target_os = "windows", test))]
pub(crate) fn is_wts_user_session_host_blocking_loginwindow(
    console_sid: u32,
    sessions: &[(u32, i32)],
    processes: &[(u32, u32, &str)],
    excluded_pids: &[u32],
    host_exe_names: &[&str],
) -> bool {
    for &(pid, sid, proc_name) in processes {
        if pid == 0 || sid == 0 || sid == 0xFFFF_FFFF || excluded_pids.contains(&pid) {
            continue;
        }
        if !host_exe_names.iter().any(|h| proc_name.eq_ignore_ascii_case(h)) {
            continue;
        }
        let state = sessions
            .iter()
            .find(|&&(s_id, _)| s_id == sid)
            .map(|&(_, st)| st);
        let session_relevant = matches!(
            state,
            Some(
                WIN_WTS_CONNECT_STATE_ACTIVE
                    | WIN_WTS_CONNECT_STATE_CONNECTED
                    | WIN_WTS_CONNECT_STATE_SHADOW
                    | WIN_WTS_CONNECT_STATE_DISCONNECTED
            )
        );
        if session_relevant
            && (sid != console_sid
                || matches!(
                    state,
                    Some(WIN_WTS_CONNECT_STATE_ACTIVE | WIN_WTS_CONNECT_STATE_DISCONNECTED)
                ))
        {
            return true;
        }
    }
    false
}

#[cfg(target_os = "windows")]
fn uac_control_pipe_name(session_id: u32) -> String {
    format!(r"\\.\pipe\KuKuRemoteUacControlV1_s{session_id}")
}

#[cfg(target_os = "windows")]
fn uac_worker_pipe_name(session_id: u32) -> String {
    format!(r"\\.\pipe\KuKuRemoteUacWorkerV1_s{session_id}")
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct WinSecurityAttributes {
    n_length: u32,
    lp_security_descriptor: *mut std::ffi::c_void,
    b_inherit_handle: i32,
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct WinTokenElevation {
    token_is_elevated: u32,
}

#[cfg(target_os = "windows")]
#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_security_descriptor: *const u16,
        string_sd_revision: u32,
        security_descriptor: *mut *mut std::ffi::c_void,
        security_descriptor_size: *mut u32,
    ) -> i32;
    fn SetFileSecurityW(
        lp_file_name: *const u16,
        security_information: u32,
        p_security_descriptor: *mut std::ffi::c_void,
    ) -> i32;
    fn OpenProcessToken(
        process_handle: *mut std::ffi::c_void,
        desired_access: u32,
        token_handle: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn GetTokenInformation(
        token_handle: *mut std::ffi::c_void,
        token_information_class: u32,
        token_information: *mut std::ffi::c_void,
        token_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[cfg(target_os = "windows")]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        lp_name: *const u16,
        dw_open_mode: u32,
        dw_pipe_mode: u32,
        n_max_instances: u32,
        n_out_buffer_size: u32,
        n_in_buffer_size: u32,
        n_default_time_out: u32,
        lp_security_attributes: *const WinSecurityAttributes,
    ) -> *mut std::ffi::c_void;
    fn CreateDirectoryW(
        lp_path_name: *const u16,
        lp_security_attributes: *const WinSecurityAttributes,
    ) -> i32;
    fn ConnectNamedPipe(
        h_named_pipe: *mut std::ffi::c_void,
        lp_overlapped: *mut std::ffi::c_void,
    ) -> i32;
    fn DisconnectNamedPipe(h_named_pipe: *mut std::ffi::c_void) -> i32;
    fn FlushFileBuffers(h_file: *mut std::ffi::c_void) -> i32;
    fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
    fn GetNamedPipeServerProcessId(pipe: *mut std::ffi::c_void, pid: *mut u32) -> i32;
    fn GetNamedPipeClientProcessId(
        pipe: *mut std::ffi::c_void,
        client_process_id: *mut u32,
    ) -> i32;
    fn CreateFileW(
        lp_file_name: *const u16,
        dw_desired_access: u32,
        dw_share_mode: u32,
        lp_security_attributes: *mut std::ffi::c_void,
        dw_creation_disposition: u32,
        dw_flags_and_attributes: u32,
        h_template_file: *mut std::ffi::c_void,
    ) -> *mut std::ffi::c_void;
    fn QueryFullProcessImageNameW(
        h_process: *mut std::ffi::c_void,
        dw_flags: u32,
        lp_exe_name: *mut u16,
        lpdw_size: *mut u32,
    ) -> i32;
    fn LocalFree(h_mem: *mut std::ffi::c_void) -> *mut std::ffi::c_void;
    fn GetLastError() -> u32;
}

#[cfg(target_os = "windows")]
const WIN_INVALID_HANDLE: *mut std::ffi::c_void = (-1isize) as *mut std::ffi::c_void;

#[cfg(target_os = "windows")]
struct ServerNamedPipeStream {
    file: std::fs::File,
}

#[cfg(target_os = "windows")]
impl ServerNamedPipeStream {
    unsafe fn from_raw(raw: *mut std::ffi::c_void) -> Self {
        use std::os::windows::io::FromRawHandle;
        Self {
            file: unsafe { std::fs::File::from_raw_handle(raw) },
        }
    }
}

#[cfg(target_os = "windows")]
impl std::io::Read for ServerNamedPipeStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

#[cfg(target_os = "windows")]
impl std::io::Write for ServerNamedPipeStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

#[cfg(target_os = "windows")]
impl Drop for ServerNamedPipeStream {
    fn drop(&mut self) {
        use std::os::windows::io::AsRawHandle;
        unsafe {
            let h = self.file.as_raw_handle();
            let _ = FlushFileBuffers(h);
            let _ = DisconnectNamedPipe(h);
        }
    }
}

#[cfg(target_os = "windows")]
#[derive(Clone, Copy)]
struct VerifiedUacPipeClient {
    pid: u32,
    elevated: bool,
}

#[cfg(target_os = "windows")]
fn create_uac_named_pipe_instance(pipe_name: &str, max_instances: u32) -> Option<*mut std::ffi::c_void> {
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    const SDDL_REVISION_1: u32 = 1;

    // Allow SYSTEM & Builtin Admins full access, Authenticated Users read/write pipe I/O,
    // and enforce Medium integrity label with No-Write-Up (blocks Low IL / AppContainer).
    let sddl_wide: Vec<u16> = "D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;GRGW;;;AU)S:(ML;;NW;;;ME)"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let name_wide: Vec<u16> = pipe_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    let mut p_sd: *mut std::ffi::c_void = std::ptr::null_mut();
    let sd_ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_wide.as_ptr(),
            SDDL_REVISION_1,
            &mut p_sd,
            std::ptr::null_mut(),
        )
    };
    if sd_ok == 0 || p_sd.is_null() {
        return None;
    }

    let sa = WinSecurityAttributes {
        n_length: std::mem::size_of::<WinSecurityAttributes>() as u32,
        lp_security_descriptor: p_sd,
        b_inherit_handle: 0,
    };
    let h = unsafe {
        CreateNamedPipeW(
            name_wide.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            max_instances,
            65_536,
            65_536,
            200,
            &sa,
        )
    };
    unsafe {
        let _ = LocalFree(p_sd);
    }
    if h.is_null() || h == WIN_INVALID_HANDLE {
        None
    } else {
        Some(h)
    }
}

#[cfg(target_os = "windows")]
fn win_protected_install_roots() -> Vec<String> {
    let mut roots = Vec::new();
    for env_key in ["ProgramFiles", "ProgramFiles(x86)", "SystemRoot"] {
        if let Some(val) = std::env::var_os(env_key) {
            let s = val.to_string_lossy().into_owned();
            if !s.trim().is_empty() {
                roots.push(s);
            }
        }
    }
    if roots.is_empty() {
        roots.push(r"C:\Program Files".to_owned());
        roots.push(r"C:\Program Files (x86)".to_owned());
        roots.push(r"C:\Windows".to_owned());
    }
    roots
}

#[cfg(target_os = "windows")]
struct InspectedPipeClient {
    pid: u32,
    sid: u32,
    exe_path: String,
    elevated: bool,
}

#[cfg(target_os = "windows")]
fn inspect_pipe_client_process_win32(
    pipe_handle: *mut std::ffi::c_void,
) -> Result<InspectedPipeClient, &'static str> {
    let mut client_pid: u32 = 0;
    if unsafe { GetNamedPipeClientProcessId(pipe_handle, &mut client_pid) } == 0 || client_pid == 0 {
        return Err("pipe_client_pid_unavailable");
    }
    inspect_pipe_process_win32(client_pid)
}

#[cfg(target_os = "windows")]
fn inspect_pipe_process_win32(client_pid: u32) -> Result<InspectedPipeClient, &'static str> {
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    const TOKEN_QUERY: u32 = 0x0008;
    const TOKEN_ELEVATION_CLASS: u32 = 20;

    let mut caller_sid: u32 = 0;
    if unsafe { ProcessIdToSessionId(client_pid, &mut caller_sid) } == 0 {
        return Err("pipe_caller_session_unavailable");
    }

    let proc_handle =
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, client_pid) }
            .map_err(|_| "pipe_open_caller_process_failed")?;

    let mut path_buf = vec![0u16; 1024];
    let mut path_len = path_buf.len() as u32;
    let path_ok =
        unsafe { QueryFullProcessImageNameW(proc_handle.0, 0, path_buf.as_mut_ptr(), &mut path_len) };
    let caller_exe = if path_ok != 0 && path_len > 0 {
        String::from_utf16_lossy(&path_buf[..path_len as usize])
    } else {
        unsafe {
            let _ = CloseHandle(proc_handle);
        }
        return Err("pipe_caller_image_path_unavailable");
    };

    let mut caller_elevated = false;
    let mut tok_raw: *mut std::ffi::c_void = std::ptr::null_mut();
    if unsafe { OpenProcessToken(proc_handle.0, TOKEN_QUERY, &mut tok_raw) } != 0
        && !tok_raw.is_null()
    {
        let mut elev = WinTokenElevation {
            token_is_elevated: 0,
        };
        let mut ret_len: u32 = 0;
        if unsafe {
            GetTokenInformation(
                tok_raw,
                TOKEN_ELEVATION_CLASS,
                (&raw mut elev).cast::<std::ffi::c_void>(),
                std::mem::size_of::<WinTokenElevation>() as u32,
                &mut ret_len,
            )
        } != 0
        {
            caller_elevated = elev.token_is_elevated != 0;
        }
        unsafe {
            let _ = CloseHandle(HANDLE(tok_raw));
        }
    }
    unsafe {
        let _ = CloseHandle(proc_handle);
    }

    Ok(InspectedPipeClient {
        pid: client_pid,
        sid: caller_sid,
        exe_path: caller_exe,
        elevated: caller_elevated,
    })
}

#[cfg(target_os = "windows")]
fn verify_uac_pipe_client_win32(
    pipe_handle: *mut std::ffi::c_void,
    console_sid: u32,
) -> Result<VerifiedUacPipeClient, &'static str> {
    let client = inspect_pipe_client_process_win32(pipe_handle)?;
    if console_sid == 0 || client.sid != console_sid {
        return Err("pipe_caller_session_mismatch");
    }

    let service_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| "service_current_exe_unavailable")?;
    let roots = win_protected_install_roots();
    let root_refs: Vec<&str> = roots.iter().map(String::as_str).collect();
    if !is_uac_pipe_caller_authorized(
        &client.exe_path,
        &service_exe,
        client.sid,
        console_sid,
        client.elevated,
        &root_refs,
    ) {
        return Err("pipe_caller_unauthorized");
    }

    Ok(VerifiedUacPipeClient {
        pid: client.pid,
        elevated: client.elevated,
    })
}

#[cfg(target_os = "windows")]
fn verify_service_ctl_pipe_client_win32(
    pipe_handle: *mut std::ffi::c_void,
) -> Result<InspectedPipeClient, &'static str> {
    let client = inspect_pipe_client_process_win32(pipe_handle)?;
    let service_exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .map_err(|_| "service_current_exe_unavailable")?;
    let roots = win_protected_install_roots();
    let root_refs: Vec<&str> = roots.iter().map(String::as_str).collect();
    if !is_service_ctl_pipe_caller_authorized(
        &client.exe_path,
        &service_exe,
        client.sid,
        client.elevated,
        &root_refs,
    ) {
        return Err("service_ctl_caller_unauthorized");
    }
    Ok(client)
}

#[cfg(target_os = "windows")]
fn should_suppress_loginwindow_agent_for_user_session(
    console_sid: u32,
    excluded_pids: &[u32],
) -> bool {
    #[repr(C)]
    struct WinWtsSessionInfoW {
        session_id: u32,
        p_win_station_name: *mut u16,
        state: i32,
    }
    type WtsEnumSessionsWFn = unsafe extern "system" fn(
        *mut std::ffi::c_void,
        u32,
        u32,
        *mut *mut WinWtsSessionInfoW,
        *mut u32,
    ) -> i32;

    static WTS_ENUM_SESSIONS_FN: std::sync::OnceLock<Option<WtsEnumSessionsWFn>> =
        std::sync::OnceLock::new();
    let enum_sessions_fn = *WTS_ENUM_SESSIONS_FN.get_or_init(|| unsafe {
        let dll: Vec<u16> = "wtsapi32.dll\0".encode_utf16().collect();
        let mut hmod = GetModuleHandleW(dll.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(dll.as_ptr());
        }
        if hmod.is_null() {
            return None;
        }
        let p = GetProcAddress(hmod, c"WTSEnumerateSessionsW".as_ptr());
        if p.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*const std::ffi::c_void, WtsEnumSessionsWFn>(p))
        }
    });
    let Some(enum_sessions) = enum_sessions_fn else {
        return false;
    };

    let mut sessions: Vec<(u32, i32)> = Vec::new();
    unsafe {
        let mut p_sess: *mut WinWtsSessionInfoW = std::ptr::null_mut();
        let mut sess_cnt: u32 = 0;
        if enum_sessions(std::ptr::null_mut(), 0, 1, &mut p_sess, &mut sess_cnt) != 0
            && !p_sess.is_null()
        {
            let slice = std::slice::from_raw_parts(p_sess, sess_cnt as usize);
            sessions.extend(slice.iter().map(|s| (s.session_id, s.state)));
            WTSFreeMemory(p_sess.cast());
        }
    }
    if sessions.is_empty() {
        return false;
    }

    let mut procs_owned: Vec<(u32, u32, String)> = Vec::new();
    unsafe {
        let mut p_info: *mut WinWtsProcessInfoW = std::ptr::null_mut();
        let mut proc_cnt: u32 = 0;
        if WTSEnumerateProcessesW(std::ptr::null_mut(), 0, 1, &mut p_info, &mut proc_cnt) != 0
            && !p_info.is_null()
        {
            let entries = std::slice::from_raw_parts(p_info, proc_cnt as usize);
            for entry in entries {
                if entry.session_id == 0 || entry.process_id == 0 || entry.p_process_name.is_null()
                {
                    continue;
                }
                let mut len = 0usize;
                while *entry.p_process_name.add(len) != 0 && len < 260 {
                    len += 1;
                }
                let name = String::from_utf16_lossy(std::slice::from_raw_parts(
                    entry.p_process_name,
                    len,
                ));
                procs_owned.push((entry.process_id, entry.session_id, name));
            }
            WTSFreeMemory(p_info.cast());
        }
    }

    let cur_exe_name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    let mut host_names: Vec<&str> = vec!["kuku-remote-app.exe", "kuku-remote-lite.exe"];
    if let Some(ref cur) = cur_exe_name
        && !host_names.iter().any(|h| h.eq_ignore_ascii_case(cur))
    {
        host_names.push(cur.as_str());
    }
    let proc_refs: Vec<(u32, u32, &str)> = procs_owned
        .iter()
        .map(|(pid, sid, name)| (*pid, *sid, name.as_str()))
        .collect();
    is_wts_user_session_host_blocking_loginwindow(
        console_sid,
        &sessions,
        &proc_refs,
        excluded_pids,
        &host_names,
    )
}

#[cfg(target_os = "windows")]
fn reattach_session_to_console_as_system(caller_sid: u32) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    static REATTACH_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
        std::sync::OnceLock::new();
    let _guard = REATTACH_LOCK
        .get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .map_err(|_| "reattach_lock_poisoned".to_owned())?;

    let cur_state = query_session_connect_state_win32(caller_sid);
    let console_sid = unsafe { WTSGetActiveConsoleSessionId() };
    if cur_state == Some(WIN_WTS_CONNECT_STATE_ACTIVE) && console_sid == caller_sid {
        notify_service_loop_wakeup();
        return Ok(());
    }
    if !is_session_eligible_for_console_reattach(caller_sid, cur_state) {
        return Err(format!(
            "session {caller_sid} not eligible for console reattach (state={cur_state:?})"
        ));
    }

    type WinStationConnectWFn =
        unsafe extern "system" fn(*mut std::ffi::c_void, u32, u32, *const u16, u8) -> u8;
    static WINSTATION_CONNECT_FN: std::sync::OnceLock<Option<WinStationConnectWFn>> =
        std::sync::OnceLock::new();
    let connect_fn = *WINSTATION_CONNECT_FN.get_or_init(|| unsafe {
        let dll: Vec<u16> = "winsta.dll\0".encode_utf16().collect();
        let mut hmod = GetModuleHandleW(dll.as_ptr());
        if hmod.is_null() {
            hmod = LoadLibraryW(dll.as_ptr());
        }
        if hmod.is_null() {
            return None;
        }
        let p = GetProcAddress(hmod, c"WinStationConnectW".as_ptr());
        if p.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*const std::ffi::c_void, WinStationConnectWFn>(p))
        }
    });

    let mut reattached_via = None;
    let mut winsta_err = 0u32;
    if let Some(win_station_connect) = connect_fn
        && console_sid != 0xFFFF_FFFF
        && console_sid != caller_sid
    {
        let empty_pw: [u16; 1] = [0];
        let ok = unsafe {
            win_station_connect(
                std::ptr::null_mut(),
                caller_sid,
                console_sid,
                empty_pw.as_ptr(),
                1,
            )
        };
        if ok != 0 {
            reattached_via = Some("WinStationConnectW");
        } else {
            winsta_err = unsafe { GetLastError() };
        }
    }

    if reattached_via.is_none() {
        let sys_root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_owned());
        let tscon_path = PathBuf::from(sys_root).join("System32").join("tscon.exe");
        let tscon_exe = if tscon_path.is_file() {
            tscon_path
        } else {
            PathBuf::from(r"C:\Windows\System32\tscon.exe")
        };
        let sid_arg = caller_sid.to_string();
        let out = std::process::Command::new(tscon_exe)
            .creation_flags(CREATE_NO_WINDOW)
            .args([sid_arg.as_str(), "/dest:console"])
            .output()
            .map_err(|e| format!("tscon.exe exec failed (winsta_err={winsta_err}): {e}"))?;
        if !out.status.success() {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            return Err(format!(
                "tscon.exe failed (code={:?}, winsta_err={winsta_err}): {} {}",
                out.status.code(),
                stdout.trim(),
                stderr.trim()
            ));
        }
        reattached_via = Some("tscon.exe");
    }

    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "win.service",
        &format!(
            "Reattached disconnected RDP session {caller_sid} to console (prev_console={console_sid}) via {}",
            reattached_via.unwrap_or("unknown")
        ),
    );
    notify_service_loop_wakeup();
    Ok(())
}

#[cfg(target_os = "windows")]
static SERVICE_CTL_PIPE_STARTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "windows")]
fn spawn_service_control_pipe_server() {
    use std::io::{Read, Write};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE};

    if SERVICE_CTL_PIPE_STARTED
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    const ERROR_PIPE_CONNECTED: u32 = 535;
    let active_conns = Arc::new(AtomicUsize::new(0));
    let _ = std::thread::Builder::new()
        .name("kuku-svc-ctl-pipe".into())
        .spawn(move || {
            while !SERVICE_STOP_REQUESTED.load(Ordering::Acquire) {
                if active_conns.load(Ordering::Relaxed) >= 8 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    continue;
                }
                let Some(pipe_h) = create_uac_named_pipe_instance(SERVICE_CTL_PIPE_NAME, 8) else {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    continue;
                };
                let conn_ok = unsafe { ConnectNamedPipe(pipe_h, std::ptr::null_mut()) } != 0
                    || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if !conn_ok {
                    unsafe {
                        let _ = CloseHandle(HANDLE(pipe_h));
                    }
                    continue;
                }
                let verified = match verify_service_ctl_pipe_client_win32(pipe_h) {
                    Ok(c) => c,
                    Err(reason) => {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "win.service",
                            &format!("Rejected service control pipe caller: {reason}"),
                        );
                        unsafe {
                            let _ = DisconnectNamedPipe(pipe_h);
                            let _ = CloseHandle(HANDLE(pipe_h));
                        }
                        continue;
                    }
                };
                active_conns.fetch_add(1, Ordering::SeqCst);
                let conn_cnt = Arc::clone(&active_conns);
                let mut stream = unsafe { ServerNamedPipeStream::from_raw(pipe_h) };
                std::thread::spawn(move || {
                    struct Guard(Arc<AtomicUsize>);
                    impl Drop for Guard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let _g = Guard(conn_cnt);
                    let mut req = [0u8; 5];
                    if stream.read_exact(&mut req).is_err() {
                        return;
                    }
                    let mut schedule_scm_restart = false;
                    let resp = match decode_service_ctl_request(&req) {
                        Ok(SVC_OP_REATTACH_SESSION_TO_CONSOLE) => {
                            match reattach_session_to_console_as_system(verified.sid) {
                                Ok(()) => encode_service_ctl_response(true, ""),
                                Err(err) => encode_service_ctl_response(false, &err),
                            }
                        }
                        Ok(SVC_OP_ENSURE_FIREWALL) => {
                            let exe = crate::autostart::normalize_windows_exe_path(
                                &verified.exe_path,
                            );
                            if exe.is_empty() {
                                encode_service_ctl_response(false, "caller_exe_unavailable")
                            } else {
                                crate::desktop_host::apply_firewall_rules_elevated_direct(&exe);
                                encode_service_ctl_response(true, "")
                            }
                        }
                        Ok(SVC_OP_SYNC_USER_HOST_PROFILE) => {
                            let mut len_buf = [0u8; 2];
                            if stream.read_exact(&mut len_buf).is_err() {
                                return;
                            }
                            let plen = u16::from_le_bytes(len_buf) as usize;
                            if plen == 0 || plen > 1024 {
                                encode_service_ctl_response(false, "invalid_user_data_dir_len")
                            } else {
                                let mut pbuf = vec![0u8; plen];
                                if stream.read_exact(&mut pbuf).is_err() {
                                    return;
                                }
                                match std::str::from_utf8(&pbuf) {
                                    Ok(raw_dir) if is_safe_service_sync_user_data_dir(raw_dir) => {
                                        let dir_path = PathBuf::from(raw_dir.trim());
                                        let norm_sys = normalize_win_image_path_for_match(
                                            WINDOWS_SYSTEM_HOST_DATA_DIR,
                                        );
                                        let norm_dir = normalize_win_image_path_for_match(raw_dir);
                                        if norm_dir == norm_sys || !dir_path.is_dir() {
                                            encode_service_ctl_response(false, "user_data_dir_invalid")
                                        } else {
                                            match stage_windows_system_host_dir(&dir_path) {
                                                Ok(_) => {
                                                    lock_down_system_host_dir_acl();
                                                    encode_service_ctl_response(true, "")
                                                }
                                                Err(err) => encode_service_ctl_response(false, &err),
                                            }
                                        }
                                    }
                                    _ => encode_service_ctl_response(false, "user_data_dir_rejected"),
                                }
                            }
                        }
                        Ok(SVC_OP_CLEAR_SYSTEM_CLOUD_SESSION) => {
                            clear_system_host_cloud_session_as_system();
                            encode_service_ctl_response(true, "")
                        }
                        Ok(SVC_OP_APPLY_SIGNED_CORE_OTA) => {
                            let mut len_buf = [0u8; 4];
                            if stream.read_exact(&mut len_buf).is_err() {
                                return;
                            }
                            let plen = u32::from_le_bytes(len_buf) as usize;
                            if plen == 0 || plen > MAX_SERVICE_CTL_CORE_OTA_REQ_BYTES {
                                encode_service_ctl_response(false, "invalid_core_ota_req_len")
                            } else {
                                let mut pbuf = vec![0u8; plen];
                                if stream.read_exact(&mut pbuf).is_err() {
                                    return;
                                }
                                match decode_service_ctl_apply_core_ota_request(&pbuf) {
                                    Ok(ota_req) => match apply_signed_core_ota_as_system(&ota_req) {
                                        Ok(()) => {
                                            schedule_scm_restart = true;
                                            encode_service_ctl_response(true, "")
                                        }
                                        Err(err) => encode_service_ctl_response(false, &err),
                                    },
                                    Err(err) => encode_service_ctl_response(false, err),
                                }
                            }
                        }
                        Ok(other) => {
                            encode_service_ctl_response(false, &format!("unsupported_op_{other}"))
                        }
                        Err(err) => encode_service_ctl_response(false, err),
                    };
                    let _ = stream.write_all(&resp);
                    let _ = stream.flush();
                    if schedule_scm_restart {
                        std::thread::spawn(|| {
                            std::thread::sleep(std::time::Duration::from_millis(400));
                            SERVICE_RESTART_FOR_OTA.store(true, Ordering::SeqCst);
                            SERVICE_STOP_REQUESTED.store(true, Ordering::SeqCst);
                            notify_service_loop_wakeup();
                        });
                    }
                });
            }
            SERVICE_CTL_PIPE_STARTED.store(false, Ordering::Release);
        });
}

#[cfg(not(target_os = "windows"))]
pub fn request_reattach_disconnected_session_to_console() -> Result<(), String> {
    Err("Windows service console reattach is only supported on Windows".to_owned())
}

#[cfg(not(target_os = "windows"))]
pub fn is_windows_service_privilege_bridge_ready() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn request_ensure_firewall_rules_via_service() -> Result<(), String> {
    Err("Windows service firewall repair is only supported on Windows".to_owned())
}

#[cfg(not(target_os = "windows"))]
pub fn request_sync_user_host_profile_via_service(_user_data_dir: &Path) -> Result<(), String> {
    Err("Windows service profile sync is only supported on Windows".to_owned())
}

#[cfg(not(target_os = "windows"))]
pub fn request_clear_system_cloud_session_via_service() -> Result<(), String> {
    Err("Windows service cloud session clear is only supported on Windows".to_owned())
}

#[cfg(not(target_os = "windows"))]
pub fn request_apply_signed_core_ota_via_service(
    _artifact: &kuku_proto::SignedClientOtaArtifact,
    _pkg_path: &Path,
) -> Result<(), String> {
    Err("Windows service signed Core OTA is only supported on Windows".to_owned())
}

#[cfg(target_os = "windows")]
fn send_service_ctl_raw_with_wait(payload: &[u8], wait_ms: u32) -> Result<(), String> {
    use std::io::{Read, Write};

    let mut pipe = open_uac_client_named_pipe(SERVICE_CTL_PIPE_NAME, wait_ms)
        .map_err(|err| format!("service_ctl_pipe_unavailable (win32_err={err})"))?;
    pipe.write_all(payload)
        .map_err(|e| format!("service_ctl_write_failed: {e}"))?;
    let mut hdr = [0u8; 3];
    pipe.read_exact(&mut hdr)
        .map_err(|e| format!("service_ctl_read_hdr_failed: {e}"))?;
    let len = u16::from_le_bytes([hdr[1], hdr[2]]) as usize;
    if len > 2048 {
        return Err("service_ctl_response_too_large".to_owned());
    }
    let mut body = vec![0u8; len];
    if len > 0 {
        pipe.read_exact(&mut body)
            .map_err(|e| format!("service_ctl_read_body_failed: {e}"))?;
    }
    decode_service_ctl_response(&hdr, &body)
}

#[cfg(target_os = "windows")]
fn send_service_ctl_raw(payload: &[u8]) -> Result<(), String> {
    send_service_ctl_raw_with_wait(payload, 400)
}

#[cfg(target_os = "windows")]
pub fn request_apply_signed_core_ota_via_service(
    artifact: &kuku_proto::SignedClientOtaArtifact,
    pkg_path: &Path,
) -> Result<(), String> {
    let req = WindowsServiceSignedCoreOtaRequest {
        artifact: artifact.clone(),
        pkg_path: pkg_path.to_string_lossy().into_owned(),
    };
    let payload =
        encode_service_ctl_apply_core_ota_request(&req).map_err(|e| e.to_owned())?;
    send_service_ctl_raw_with_wait(&payload, 1_500)
}

#[cfg(target_os = "windows")]
pub fn request_reattach_disconnected_session_to_console() -> Result<(), String> {
    send_service_ctl_raw(&encode_service_ctl_request(SVC_OP_REATTACH_SESSION_TO_CONSOLE))
}

#[cfg(target_os = "windows")]
pub fn request_ensure_firewall_rules_via_service() -> Result<(), String> {
    send_service_ctl_raw(&encode_service_ctl_request(SVC_OP_ENSURE_FIREWALL))
}

#[cfg(target_os = "windows")]
pub fn request_sync_user_host_profile_via_service(user_data_dir: &Path) -> Result<(), String> {
    let dir_str = user_data_dir.to_string_lossy();
    let payload = encode_service_ctl_sync_profile_request(&dir_str)
        .map_err(|e| e.to_owned())?;
    send_service_ctl_raw(&payload)
}

#[cfg(target_os = "windows")]
pub fn request_clear_system_cloud_session_via_service() -> Result<(), String> {
    send_service_ctl_raw(&encode_service_ctl_request(SVC_OP_CLEAR_SYSTEM_CLOUD_SESSION))
}

#[cfg(target_os = "windows")]
fn open_uac_client_named_pipe(pipe_name: &str, wait_ms: u32) -> Result<std::fs::File, u32> {
    use std::os::windows::io::FromRawHandle;
    const GENERIC_READ_WRITE: u32 = 0x8000_0000 | 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const SECURITY_SQOS_IDENTIFICATION: u32 = 0x0010_0000 | 0x0001_0000;
    const ERROR_PIPE_BUSY: u32 = 231;

    let name_wide: Vec<u16> = pipe_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();

    for attempt in 0..2 {
        let h = unsafe {
            CreateFileW(
                name_wide.as_ptr(),
                GENERIC_READ_WRITE,
                0,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                SECURITY_SQOS_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if !h.is_null() && h != WIN_INVALID_HANDLE {
            return Ok(unsafe { std::fs::File::from_raw_handle(h) });
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_PIPE_BUSY && attempt == 0 {
            if unsafe { WaitNamedPipeW(name_wide.as_ptr(), wait_ms) } == 0 {
                return Err(unsafe { GetLastError() });
            }
            continue;
        }
        return Err(err);
    }
    Err(unsafe { GetLastError() })
}

#[cfg(target_os = "windows")]
fn current_process_session_id_win32() -> Option<u32> {
    let mut sid: u32 = 0;
    if unsafe { ProcessIdToSessionId(std::process::id(), &mut sid) } != 0 && sid != 0 {
        Some(sid)
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
fn is_named_pipe_available_fast(pipe_name: &str) -> bool {
    const ERROR_SEM_TIMEOUT: u32 = 121;
    let wide: Vec<u16> = pipe_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let ok = unsafe { WaitNamedPipeW(wide.as_ptr(), 1) } != 0;
    if ok {
        return true;
    }
    unsafe { GetLastError() == ERROR_SEM_TIMEOUT }
}

#[cfg(target_os = "windows")]
fn is_uac_worker_pipe_available_fast(session_id: u32) -> bool {
    is_named_pipe_available_fast(&uac_worker_pipe_name(session_id))
}

#[cfg(target_os = "windows")]
fn is_uac_control_pipe_available_fast(session_id: u32) -> bool {
    is_named_pipe_available_fast(&uac_control_pipe_name(session_id))
}

#[cfg(target_os = "windows")]
fn is_service_ctl_pipe_available_fast() -> bool {
    is_named_pipe_available_fast(SERVICE_CTL_PIPE_NAME)
}

#[cfg(target_os = "windows")]
static SVC_PRIV_BRIDGE_PROBE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "windows")]
static SVC_PRIV_BRIDGE_PROBE_VAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Returns `true` when this non-elevated Windows process resides in a protected install root
/// (`Program Files` / `Program Files (x86)` / `SystemRoot`) and `KuKuRemoteService` /
/// `--uac-helper` Named Pipes are live and ready to execute privileged actions with zero UAC.
#[cfg(target_os = "windows")]
pub fn is_windows_service_privilege_bridge_ready() -> bool {
    use std::sync::atomic::Ordering;
    if kuku_remote::portable::is_portable_mode() {
        return false;
    }
    let now_ms = uac_monotonic_ms().max(1);
    let prev_ms = SVC_PRIV_BRIDGE_PROBE_MS.load(Ordering::Relaxed);
    if prev_ms > 0 && now_ms.saturating_sub(prev_ms) < 500 {
        return SVC_PRIV_BRIDGE_PROBE_VAL.load(Ordering::Relaxed);
    }
    let in_protected_root = std::env::current_exe()
        .ok()
        .map(|p| normalize_win_image_path_for_match(&p.to_string_lossy()))
        .is_some_and(|norm_exe| {
            win_protected_install_roots().iter().any(|root| {
                let norm_root = normalize_win_image_path_for_match(root);
                is_path_under_win_root(&norm_exe, &norm_root)
            })
        });
    let ready = in_protected_root
        && (current_process_session_id_win32().is_some_and(is_uac_control_pipe_available_fast)
            || is_service_ctl_pipe_available_fast());
    SVC_PRIV_BRIDGE_PROBE_VAL.store(ready, Ordering::Relaxed);
    SVC_PRIV_BRIDGE_PROBE_MS.store(now_ms, Ordering::Relaxed);
    ready
}

#[cfg(target_os = "windows")]
fn uac_bridge_endpoint_path() -> PathBuf {
    PathBuf::from(WINDOWS_SYSTEM_HOST_DATA_DIR).join("uac_bridge_endpoint.json")
}

#[cfg(target_os = "windows")]
#[derive(serde::Serialize, serde::Deserialize)]
struct UacBridgeEndpoint {
    port: u16,
    token_hex: String,
    pid: u32,
    #[serde(default)]
    supervisor_pid: u32,
    #[serde(default)]
    desktop: String,
}

#[cfg(target_os = "windows")]
fn is_pid_alive_win32(pid: u32) -> bool {
    use windows::Win32::Foundation::{CloseHandle, E_ACCESSDENIED};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    const STILL_ACTIVE_CODE: u32 = 259;

    if pid == 0 {
        return false;
    }
    unsafe {
        match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => {
                // CRITICAL: `PROCESS_QUERY_LIMITED_INFORMATION` permits `GetExitCodeProcess`
                // (`STILL_ACTIVE == 259`), whereas `WaitForSingleObject` requires `SYNCHRONIZE`
                // and would fail unconditionally with `WAIT_FAILED` on a `SYSTEM` worker handle!
                let mut exit_code: u32 = 0;
                let alive = GetExitCodeProcess(h.0, &mut exit_code) != 0
                    && exit_code == STILL_ACTIVE_CODE;
                let _ = CloseHandle(h);
                alive
            }
            // `ERROR_ACCESS_DENIED` on a `SYSTEM` helper PID proves the kernel process object exists.
            Err(e) => e.code() == E_ACCESSDENIED,
        }
    }
}

#[cfg(target_os = "windows")]
fn read_uac_bridge_endpoint_record() -> Option<UacBridgeEndpoint> {
    let raw = fs::read_to_string(uac_bridge_endpoint_path()).ok()?;
    let ep: UacBridgeEndpoint = serde_json::from_str(&raw).ok()?;
    if ep.port == 0 || !is_pid_alive_win32(ep.pid) {
        return None;
    }
    Some(ep)
}

#[cfg(target_os = "windows")]
fn load_uac_bridge_endpoint() -> Option<(u16, [u8; 32], u32)> {
    let ep = read_uac_bridge_endpoint_record()?;
    let tok_vec = kuku_proto::hex_decode_vec(&ep.token_hex).ok()?;
    let tok: [u8; 32] = tok_vec.try_into().ok()?;
    Some((ep.port, tok, ep.pid))
}

#[cfg(target_os = "windows")]
static LAST_SEEN_UAC_HELPER_PID: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
#[cfg(target_os = "windows")]
static LAST_SEEN_UAC_WORKER_PID: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

#[cfg(target_os = "windows")]
pub fn uac_protected_pids() -> Vec<u32> {
    let mut out = Vec::with_capacity(4);
    if let Some(ep) = read_uac_bridge_endpoint_record() {
        if ep.pid > 0 {
            out.push(ep.pid);
        }
        if ep.supervisor_pid > 0 && ep.supervisor_pid != ep.pid {
            out.push(ep.supervisor_pid);
        }
    }
    for extra in [
        LAST_SEEN_UAC_WORKER_PID.load(std::sync::atomic::Ordering::Relaxed),
        LAST_SEEN_UAC_HELPER_PID.load(std::sync::atomic::Ordering::Relaxed),
    ] {
        if extra > 0 && !out.contains(&extra) && is_pid_alive_win32(extra) {
            out.push(extra);
        }
    }
    out
}

#[cfg(target_os = "windows")]
#[derive(serde::Serialize, serde::Deserialize)]
struct UacVddProvisionReqPayload {
    extracted_dir: String,
    width: u32,
    height: u32,
    refresh_rate: u32,
    desired_count: u32,
}

#[cfg(target_os = "windows")]
#[derive(serde::Serialize, serde::Deserialize)]
struct UacCaptureReqPayload {
    monitor: crate::desktop_host::DesktopMonitorInfo,
    #[serde(default)]
    want_cursor: bool,
    force_full: bool,
}

#[cfg(target_os = "windows")]
enum UacInputJob {
    Dispatch {
        monitor: crate::desktop_host::DesktopMonitorInfo,
        packet: kuku_proto::KrpInputPacket,
        reply: std::sync::mpsc::SyncSender<bool>,
    },
    Combo {
        combo: String,
        reply: std::sync::mpsc::SyncSender<Result<String, String>>,
    },
}

#[cfg(target_os = "windows")]
struct UacCaptureDispatch {
    monitor: crate::desktop_host::DesktopMonitorInfo,
    want_cursor: bool,
    force_full: bool,
    reply: std::sync::mpsc::SyncSender<crate::desktop_host::UacHelperCaptureOutcome>,
}

#[cfg(target_os = "windows")]
struct UacDesktopCaptureManager {
    bound_desktop: String,
    tx: Option<std::sync::mpsc::SyncSender<UacCaptureDispatch>>,
}

#[cfg(target_os = "windows")]
impl UacDesktopCaptureManager {
    fn new() -> Self {
        Self {
            bound_desktop: String::new(),
            tx: None,
        }
    }

    fn capture(
        &mut self,
        monitor: crate::desktop_host::DesktopMonitorInfo,
        want_cursor: bool,
        force_full: bool,
    ) -> crate::desktop_host::UacHelperCaptureOutcome {
        let cur_desk_opt = crate::desktop_host::query_active_input_desktop_name();
        let need_respawn = self.tx.is_none()
            || cur_desk_opt
                .as_deref()
                .is_some_and(|d| !self.bound_desktop.eq_ignore_ascii_case(d));
        if need_respawn {
            self.tx = None;
            self.bound_desktop.clear();
            let (tx, rx) = std::sync::mpsc::sync_channel::<UacCaptureDispatch>(2);
            let (bind_tx, bind_rx) = std::sync::mpsc::sync_channel::<Option<String>>(1);
            std::thread::spawn(move || {
                // Bind brand-new OS thread (0 HWNDs, 0 hooks) BEFORE any GDI/DXGI call!
                let actual_desk = crate::desktop_host::bind_fresh_thread_to_active_input_desktop()
                    .unwrap_or_else(|| "Winlogon".to_owned());
                let _ = bind_tx.send(Some(actual_desk));
                let mut state = crate::desktop_host::UacBoundCaptureState::new();
                while let Ok(req) = rx.recv() {
                    let out = state.capture(&req.monitor, req.want_cursor, req.force_full);
                    let _ = req.reply.send(out);
                }
            });
            if let Ok(Some(bound_name)) =
                bind_rx.recv_timeout(std::time::Duration::from_millis(250))
            {
                self.bound_desktop = bound_name;
                self.tx = Some(tx);
            } else {
                return crate::desktop_host::UacHelperCaptureOutcome::Unavailable;
            }
        }
        let (rtx, rrx) = std::sync::mpsc::sync_channel(1);
        let Some(ref tx) = self.tx else {
            return crate::desktop_host::UacHelperCaptureOutcome::Unavailable;
        };
        if tx
            .send(UacCaptureDispatch {
                monitor,
                want_cursor,
                force_full,
                reply: rtx,
            })
            .is_err()
        {
            self.tx = None;
            self.bound_desktop.clear();
            return crate::desktop_host::UacHelperCaptureOutcome::Unavailable;
        }
        match rrx.recv_timeout(std::time::Duration::from_millis(750)) {
            Ok(out) => out,
            Err(_) => {
                self.tx = None;
                self.bound_desktop.clear();
                crate::desktop_host::UacHelperCaptureOutcome::Unavailable
            }
        }
    }
}

#[cfg(target_os = "windows")]
struct UacDesktopInputManager {
    bound_desktop: String,
    tx: Option<std::sync::mpsc::SyncSender<UacInputJob>>,
}

#[cfg(target_os = "windows")]
impl UacDesktopInputManager {
    fn new() -> Self {
        Self {
            bound_desktop: String::new(),
            tx: None,
        }
    }

    fn ensure_worker(&mut self) -> Option<&std::sync::mpsc::SyncSender<UacInputJob>> {
        let cur_desk_opt = crate::desktop_host::query_active_input_desktop_name();
        let need_respawn = crate::desktop_host::should_respawn_bound_input_worker(
            self.tx.is_some(),
            &self.bound_desktop,
            cur_desk_opt.as_deref(),
        );
        if need_respawn {
            self.tx = None;
            self.bound_desktop.clear();
            let (tx, rx) = std::sync::mpsc::sync_channel::<UacInputJob>(32);
            let (bind_tx, bind_rx) = std::sync::mpsc::sync_channel::<Option<String>>(1);
            let _ = std::thread::Builder::new()
                .name("kuku-win-uac-input".into())
                .spawn(move || {
                    let Some(actual_desk) =
                        crate::desktop_host::bind_fresh_thread_to_active_input_desktop()
                    else {
                        let _ = bind_tx.send(None);
                        return;
                    };
                    let _ = bind_tx.send(Some(actual_desk));
                    let mut input_state = crate::desktop_host::DesktopInputState::default();
                    while let Ok(job) = rx.recv() {
                        match job {
                            UacInputJob::Dispatch {
                                monitor,
                                packet,
                                reply,
                            } => {
                                let ok = match crate::desktop_host::dispatch_input_on_bound_desktop(
                                    &monitor,
                                    &mut input_state,
                                    &packet,
                                ) {
                                    Ok(()) => true,
                                    Err(err) => {
                                        static LAST_UAC_DISPATCH_ERR_MS:
                                            std::sync::atomic::AtomicU64 =
                                            std::sync::atomic::AtomicU64::new(0);
                                        let now_ms = uac_monotonic_ms().max(1);
                                        let prev = LAST_UAC_DISPATCH_ERR_MS
                                            .load(std::sync::atomic::Ordering::Relaxed);
                                        if (prev == 0 || now_ms.saturating_sub(prev) >= 5_000)
                                            && LAST_UAC_DISPATCH_ERR_MS
                                                .compare_exchange(
                                                    prev,
                                                    now_ms,
                                                    std::sync::atomic::Ordering::SeqCst,
                                                    std::sync::atomic::Ordering::Relaxed,
                                                )
                                                .is_ok()
                                        {
                                            kuku_proto::record_diag(
                                                kuku_proto::DiagLevel::Warn,
                                                "host.uac",
                                                &format!(
                                                    "uac-desktop-worker dispatch_input_on_bound_desktop failed: {err}"
                                                ),
                                            );
                                        }
                                        false
                                    }
                                };
                                let _ = reply.send(ok);
                            }
                            UacInputJob::Combo { combo, reply } => {
                                let res =
                                    crate::desktop_host::dispatch_key_combo_on_bound_desktop(&combo);
                                let _ = reply.send(res);
                            }
                        }
                    }
                    crate::desktop_host::release_all_modifiers();
                });
            match bind_rx.recv_timeout(std::time::Duration::from_millis(250)) {
                Ok(Some(bound_name)) => {
                    static LAST_UAC_BOUND_LOG_MS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let now_ms = uac_monotonic_ms().max(1);
                    let prev_ms =
                        LAST_UAC_BOUND_LOG_MS.load(std::sync::atomic::Ordering::Relaxed);
                    let desk_changed = bound_name != self.bound_desktop;
                    if (desk_changed || prev_ms == 0 || now_ms.saturating_sub(prev_ms) >= 5_000)
                        && LAST_UAC_BOUND_LOG_MS
                            .compare_exchange(
                                prev_ms,
                                now_ms,
                                std::sync::atomic::Ordering::SeqCst,
                                std::sync::atomic::Ordering::Relaxed,
                            )
                            .is_ok()
                    {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Info,
                            "host.uac",
                            &format!(
                                "uac-desktop-worker input thread bound: bound_desktop={bound_name} cur_desk={}",
                                cur_desk_opt.as_deref().unwrap_or("<none>")
                            ),
                        );
                    }
                    self.bound_desktop = bound_name;
                    self.tx = Some(tx);
                }
                bind_res => {
                    static LAST_UAC_BIND_FAIL_MS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let now_ms = uac_monotonic_ms().max(1);
                    let prev = LAST_UAC_BIND_FAIL_MS.load(std::sync::atomic::Ordering::Relaxed);
                    if (prev == 0 || now_ms.saturating_sub(prev) >= 5_000)
                        && LAST_UAC_BIND_FAIL_MS
                            .compare_exchange(
                                prev,
                                now_ms,
                                std::sync::atomic::Ordering::SeqCst,
                                std::sync::atomic::Ordering::Relaxed,
                            )
                            .is_ok()
                    {
                        let reason = match bind_res {
                            Ok(None) => "bind_returned_none",
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => "bind_timeout",
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                "bind_disconnected"
                            }
                            Ok(Some(_)) => unreachable!(),
                        };
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "host.uac",
                            &format!(
                                "uac-desktop-worker input thread bind failed: reason={reason} cur_desk={}",
                                cur_desk_opt.as_deref().unwrap_or("<none>")
                            ),
                        );
                    }
                }
            }
        }
        self.tx.as_ref()
    }

    fn dispatch(
        &mut self,
        monitor: crate::desktop_host::DesktopMonitorInfo,
        packet: kuku_proto::KrpInputPacket,
    ) -> bool {
        for attempt in 0..2 {
            let (rtx, rrx) = std::sync::mpsc::sync_channel(1);
            let Some(tx) = self.ensure_worker() else {
                return false;
            };
            if tx
                .send(UacInputJob::Dispatch {
                    monitor: monitor.clone(),
                    packet: packet.clone(),
                    reply: rtx,
                })
                .is_err()
            {
                self.tx = None;
                self.bound_desktop.clear();
                continue;
            }
            let timeout_ms = crate::desktop_host::compute_win_input_dispatch_timeout_ms(&packet);
            match rrx.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
                Ok(true) => return true,
                Ok(false) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    self.tx = None;
                    self.bound_desktop.clear();
                    if attempt == 1 {
                        return false;
                    }
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    let prev_desk = self.bound_desktop.clone();
                    self.tx = None;
                    self.bound_desktop.clear();
                    static LAST_UAC_DISPATCH_TIMEOUT_MS: std::sync::atomic::AtomicU64 =
                        std::sync::atomic::AtomicU64::new(0);
                    let now_ms = uac_monotonic_ms().max(1);
                    let prev =
                        LAST_UAC_DISPATCH_TIMEOUT_MS.load(std::sync::atomic::Ordering::Relaxed);
                    if (prev == 0 || now_ms.saturating_sub(prev) >= 5_000)
                        && LAST_UAC_DISPATCH_TIMEOUT_MS
                            .compare_exchange(
                                prev,
                                now_ms,
                                std::sync::atomic::Ordering::SeqCst,
                                std::sync::atomic::Ordering::Relaxed,
                            )
                            .is_ok()
                    {
                        kuku_proto::record_diag(
                            kuku_proto::DiagLevel::Warn,
                            "host.uac",
                            &format!(
                                "uac-desktop-worker dispatch timeout: bound_desktop={prev_desk} timeout_ms={timeout_ms} attempt={attempt}"
                            ),
                        );
                    }
                    if matches!(packet, kuku_proto::KrpInputPacket::TextCommit(_)) {
                        return false;
                    }
                    if attempt == 1 {
                        return false;
                    }
                }
            }
        }
        false
    }

    fn send_combo(&mut self, combo: String) -> Result<String, String> {
        let (rtx, rrx) = std::sync::mpsc::sync_channel(1);
        let Some(tx) = self.ensure_worker() else {
            return Err("uac_input_worker_unavailable".into());
        };
        if tx
            .send(UacInputJob::Combo { combo, reply: rtx })
            .is_err()
        {
            self.tx = None;
            self.bound_desktop.clear();
            return Err("uac_input_worker_disconnected".into());
        }
        match rrx.recv_timeout(std::time::Duration::from_millis(250)) {
            Ok(res) => res,
            Err(_) => {
                self.tx = None;
                self.bound_desktop.clear();
                Err("uac_combo_timeout".into())
            }
        }
    }
}

#[cfg(target_os = "windows")]
static ACTIVE_UAC_SESSION_OWNER_PID: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
#[cfg(target_os = "windows")]
static ACTIVE_UAC_WORKER_PID: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
#[cfg(target_os = "windows")]
static UAC_HELPER_WAKE_PAIR: std::sync::OnceLock<(std::sync::Mutex<bool>, std::sync::Condvar)> =
    std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
fn wake_uac_helper_loop() {
    if let Some(pair) = UAC_HELPER_WAKE_PAIR.get() {
        let mut g = pair.0.lock().unwrap_or_else(|e| e.into_inner());
        *g = true;
        pair.1.notify_all();
    }
}

#[cfg(target_os = "windows")]
fn spawn_uac_control_pipe_server(console_sid: u32) {
    use std::io::{Read, Write};
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE};

    const ERROR_PIPE_CONNECTED: u32 = 535;
    let helper_pid = std::process::id();
    let pipe_name = uac_control_pipe_name(console_sid);
    let active_ctl_conns = Arc::new(AtomicUsize::new(0));

    let _ = std::thread::Builder::new()
        .name("kuku-uac-ctl-pipe".into())
        .spawn(move || {
            loop {
                if active_ctl_conns.load(Ordering::Relaxed) >= 8 {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    continue;
                }
                let Some(pipe_h) = create_uac_named_pipe_instance(&pipe_name, 8) else {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                    continue;
                };
                let conn_ok = unsafe { ConnectNamedPipe(pipe_h, std::ptr::null_mut()) } != 0
                    || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                if !conn_ok {
                    unsafe {
                        let _ = CloseHandle(HANDLE(pipe_h));
                    }
                    continue;
                }

                let Ok(verified) = verify_uac_pipe_client_win32(pipe_h, console_sid) else {
                    unsafe {
                        let _ = DisconnectNamedPipe(pipe_h);
                        let _ = CloseHandle(HANDLE(pipe_h));
                    }
                    continue;
                };

                active_ctl_conns.fetch_add(1, Ordering::SeqCst);
                let conn_cnt = Arc::clone(&active_ctl_conns);
                let mut stream = unsafe { ServerNamedPipeStream::from_raw(pipe_h) };
                std::thread::spawn(move || {
                    struct Guard(Arc<AtomicUsize>);
                    impl Drop for Guard {
                        fn drop(&mut self) {
                            self.0.fetch_sub(1, Ordering::SeqCst);
                        }
                    }
                    let _g = Guard(conn_cnt);
                    let mut op = [0u8; 1];
                    if stream.read_exact(&mut op).is_err() {
                        return;
                    }
                    match op[0] {
                        UAC_CTL_SET_ACTIVE_SESSION => {
                            let mut active = [0u8; 1];
                            if stream.read_exact(&mut active).is_err() {
                                return;
                            }
                            if active[0] != 0 {
                                ACTIVE_UAC_SESSION_OWNER_PID.store(verified.pid, Ordering::Release);
                            } else {
                                let cur = ACTIVE_UAC_SESSION_OWNER_PID.load(Ordering::Acquire);
                                if cur == verified.pid || !is_pid_alive_win32(cur) {
                                    ACTIVE_UAC_SESSION_OWNER_PID.store(0, Ordering::Release);
                                }
                            }
                            wake_uac_helper_loop();
                            let wpid = ACTIVE_UAC_WORKER_PID.load(Ordering::Acquire);
                            let mut rep = [0u8; 9];
                            rep[0] = u8::from(wpid != 0 && is_pid_alive_win32(wpid));
                            rep[1..5].copy_from_slice(&helper_pid.to_le_bytes());
                            rep[5..9].copy_from_slice(&wpid.to_le_bytes());
                            let _ = stream.write_all(&rep);
                        }
                        UAC_CTL_PING_WORKER => {
                            let wpid = ACTIVE_UAC_WORKER_PID.load(Ordering::Acquire);
                            let mut rep = [0u8; 9];
                            rep[0] = u8::from(wpid != 0 && is_pid_alive_win32(wpid));
                            rep[1..5].copy_from_slice(&helper_pid.to_le_bytes());
                            rep[5..9].copy_from_slice(&wpid.to_le_bytes());
                            let _ = stream.write_all(&rep);
                        }
                        _ => {}
                    }
                });
            }
        });
}

/// Interactive console-session supervisor (`--uac-helper`): keeps a dedicated child worker process
/// (`--uac-desktop-worker <desktop> <supervisor_pid>`) pre-warmed and bound at process creation
/// (`STARTUPINFOW.lpDesktop = "winsta0\\Winlogon"`) with `winlogon.exe`'s `SYSTEM` token, and
/// recycles the worker cleanly after each Secure Desktop session returns to `Default`.
#[cfg(target_os = "windows")]
pub fn run_windows_uac_helper() {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
    use windows::Win32::System::RemoteDesktop::WTSGetActiveConsoleSessionId;
    use windows::Win32::System::Threading::{TerminateProcess, WaitForSingleObject};

    crate::desktop_host::mark_system_desktop_worker_mode();
    crate::desktop_host::init_worker_dpi_and_timer();
    let _ = fs::create_dir_all(WINDOWS_SYSTEM_HOST_DATA_DIR);
    lock_down_system_host_dir_acl();

    let self_pid = std::process::id();
    let mut own_sid: u32 = 0;
    let resolved_sid = unsafe {
        if ProcessIdToSessionId(self_pid, &mut own_sid) != 0 && own_sid != 0 {
            own_sid
        } else {
            WTSGetActiveConsoleSessionId()
        }
    };
    if resolved_sid == 0 || resolved_sid == 0xFFFF_FFFF {
        return;
    }
    let _ = UAC_HELPER_WAKE_PAIR.get_or_init(|| (std::sync::Mutex::new(false), std::sync::Condvar::new()));
    spawn_privacy_bridge_server(resolved_sid);
    spawn_uac_control_pipe_server(resolved_sid);

    let mut active_worker: Option<(HANDLE, u32, String)> = None;
    let mut worker_used_on_secure_desk = false;
    let mut default_return_ticks: u32 = 0;
    let mut idle_no_session_ticks: u32 = 0;

    loop {
        reconcile_privacy_bridge_owner_liveness();
        if let Some((h, _pid, _)) = active_worker.as_ref() {
            let alive = unsafe { WaitForSingleObject(*h, 0) == WAIT_TIMEOUT };
            if !alive {
                unsafe {
                    let _ = CloseHandle(*h);
                }
                active_worker = None;
                ACTIVE_UAC_WORKER_PID.store(0, std::sync::atomic::Ordering::Release);
                worker_used_on_secure_desk = false;
                default_return_ticks = 0;
            }
        }

        let owner_pid = ACTIVE_UAC_SESSION_OWNER_PID.load(std::sync::atomic::Ordering::Acquire);
        let ipc_session_active = if owner_pid != 0 {
            if is_pid_alive_win32(owner_pid) {
                true
            } else {
                ACTIVE_UAC_SESSION_OWNER_PID.store(0, std::sync::atomic::Ordering::Release);
                false
            }
        } else {
            false
        };
        let session_active =
            crate::desktop_host::has_active_remote_session_flag() || ipc_session_active;
        let cur_desk = crate::desktop_host::query_active_input_desktop_name();
        let is_secure = cur_desk
            .as_deref()
            .is_some_and(|d| !d.is_empty() && !d.eq_ignore_ascii_case("Default"));

        if !session_active && !is_secure {
            idle_no_session_ticks = idle_no_session_ticks.saturating_add(1);
            // When 0 remote controllers are connected on Default desktop for >=15s, release the
            // standby `--uac-desktop-worker` process and wait cleanly on wake condvar (0.0% CPU!).
            if idle_no_session_ticks >= 30
                && let Some((h, _, _)) = active_worker.take()
            {
                ACTIVE_UAC_WORKER_PID.store(0, std::sync::atomic::Ordering::Release);
                unsafe {
                    let _ = TerminateProcess(h, 0);
                    let _ = CloseHandle(h);
                }
                let _ = fs::remove_file(uac_bridge_endpoint_path());
                worker_used_on_secure_desk = false;
                default_return_ticks = 0;
            }
            let sleep_ms = if ACTIVE_PRIVACY_OWNER_PID.load(std::sync::atomic::Ordering::Relaxed) != 0 {
                120
            } else {
                500
            };
            if let Some(pair) = UAC_HELPER_WAKE_PAIR.get() {
                let mut g = pair.0.lock().unwrap_or_else(|e| e.into_inner());
                if !*g {
                    let (ng, _) = pair
                        .1
                        .wait_timeout(g, std::time::Duration::from_millis(sleep_ms))
                        .unwrap_or_else(|e| e.into_inner());
                    g = ng;
                }
                *g = false;
            } else {
                std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
            }
            continue;
        }
        idle_no_session_ticks = 0;

        let desired_desk = if is_secure {
            sanitize_desktop_arg(cur_desk.as_deref().unwrap_or("Winlogon"))
        } else {
            "Winlogon".to_owned()
        };

        if is_secure {
            worker_used_on_secure_desk = true;
            default_return_ticks = 0;
            let mismatch = active_worker
                .as_ref()
                .is_some_and(|(_, _, d)| !d.eq_ignore_ascii_case(&desired_desk));
            if mismatch
                && let Some((h, _, _)) = active_worker.take()
            {
                ACTIVE_UAC_WORKER_PID.store(0, std::sync::atomic::Ordering::Release);
                unsafe {
                    let _ = TerminateProcess(h, 0);
                    let _ = CloseHandle(h);
                }
                let _ = fs::remove_file(uac_bridge_endpoint_path());
            }
        } else if worker_used_on_secure_desk {
            default_return_ticks = default_return_ticks.saturating_add(1);
            // Recycle the used Secure-Desktop worker ~240ms after returning to `Default` so all
            // D3D11/DXGI/DWM/GDI handles from the completed prompt are released and a fresh
            // `winsta0\Winlogon` worker is pre-warmed for the next prompt.
            if default_return_ticks >= 4 {
                if let Some((h, _, _)) = active_worker.take() {
                    ACTIVE_UAC_WORKER_PID.store(0, std::sync::atomic::Ordering::Release);
                    unsafe {
                        let _ = TerminateProcess(h, 0);
                        let _ = CloseHandle(h);
                    }
                    let _ = fs::remove_file(uac_bridge_endpoint_path());
                }
                worker_used_on_secure_desk = false;
                default_return_ticks = 0;
            }
        }

        if active_worker.is_none() {
            let cli = format!("--uac-desktop-worker {desired_desk} {self_pid}");
            if let Some((h, child_pid)) =
                spawn_console_system_worker_on_desktop(resolved_sid, &desired_desk, &cli)
            {
                ACTIVE_UAC_WORKER_PID.store(child_pid, std::sync::atomic::Ordering::Release);
                active_worker = Some((h, child_pid, desired_desk));
            }
        }

        std::thread::sleep(std::time::Duration::from_millis(60));
    }
}

#[cfg(target_os = "windows")]
fn serve_uac_bridge_stream<S: std::io::Read + std::io::Write>(
    stream: &mut S,
    caller_elevated: bool,
    verified_pipe: bool,
    cap_ref: &std::sync::Arc<std::sync::Mutex<UacDesktopCaptureManager>>,
    inp_ref: &std::sync::Arc<std::sync::Mutex<UacDesktopInputManager>>,
) {
    let mut hdr = [0u8; 5];
    let mut payload = Vec::<u8>::with_capacity(1024);
    while stream.read_exact(&mut hdr).is_ok() {
        let op = hdr[0];
        let plen = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
        if plen > 65_536 {
            break;
        }
        payload.resize(plen, 0);
        if plen > 0 && stream.read_exact(&mut payload).is_err() {
            if op == UAC_OP_DESKTOP_UNLOCK {
                kuku_remote::zeroize_bytes(&mut payload);
            }
            break;
        }
        match op {
            UAC_OP_CAPTURE => {
                let Ok(req) = serde_json::from_slice::<UacCaptureReqPayload>(&payload) else {
                    let _ = stream.write_all(&[0x02]);
                    continue;
                };
                let outcome = cap_ref
                    .lock()
                    .map(|mut mgr| mgr.capture(req.monitor, req.want_cursor, req.force_full))
                    .unwrap_or(crate::desktop_host::UacHelperCaptureOutcome::Unavailable);
                match outcome {
                    crate::desktop_host::UacHelperCaptureOutcome::Unchanged => {
                        if stream.write_all(&[0x00]).is_err() {
                            break;
                        }
                    }
                    crate::desktop_host::UacHelperCaptureOutcome::Unavailable => {
                        if stream.write_all(&[0x02]).is_err() {
                            break;
                        }
                    }
                    crate::desktop_host::UacHelperCaptureOutcome::Frame(w, h, rgba) => {
                        let mut resp_hdr = [0u8; 13];
                        resp_hdr[0] = 0x01;
                        resp_hdr[1..5].copy_from_slice(&w.to_le_bytes());
                        resp_hdr[5..9].copy_from_slice(&h.to_le_bytes());
                        resp_hdr[9..13].copy_from_slice(&(rgba.len() as u32).to_le_bytes());
                        if stream.write_all(&resp_hdr).is_err() || stream.write_all(&rgba).is_err()
                        {
                            break;
                        }
                    }
                }
            }
            UAC_OP_INPUT => {
                if payload.len() < 4 {
                    let _ = stream.write_all(&[0x00]);
                    continue;
                }
                let mlen = u32::from_le_bytes([payload[0], payload[1], payload[2], payload[3]])
                    as usize;
                if 4 + mlen > payload.len() {
                    let _ = stream.write_all(&[0x00]);
                    continue;
                }
                let ok = match (
                    serde_json::from_slice::<crate::desktop_host::DesktopMonitorInfo>(
                        &payload[4..4 + mlen],
                    ),
                    kuku_proto::KrpInputPacket::decode(&payload[4 + mlen..]),
                ) {
                    (Ok(mon), Ok(pkt)) => inp_ref
                        .lock()
                        .map(|mut mgr| mgr.dispatch(mon, pkt))
                        .unwrap_or(false),
                    _ => false,
                };
                if stream.write_all(&[u8::from(ok)]).is_err() {
                    break;
                }
            }
            UAC_OP_COMBO => {
                let combo = String::from_utf8_lossy(&payload).into_owned();
                let res = inp_ref
                    .lock()
                    .map(|mut mgr| mgr.send_combo(combo))
                    .unwrap_or_else(|_| Err("uac_input_lock_poisoned".into()));
                let (tag, msg) = match res {
                    Ok(s) => (0x01u8, s),
                    Err(e) => (0x00u8, e),
                };
                let mb = msg.as_bytes();
                let mut rhdr = [0u8; 5];
                rhdr[0] = tag;
                rhdr[1..5].copy_from_slice(&(mb.len() as u32).to_le_bytes());
                if stream.write_all(&rhdr).is_err() || stream.write_all(mb).is_err() {
                    break;
                }
            }
            UAC_OP_DESKTOP_UNLOCK if verified_pipe => {
                let ok = plen <= 1024
                    && std::str::from_utf8(&payload).is_ok_and(|s| {
                        !s.chars().any(char::is_control)
                            && crate::desktop_host::platform::unlock_password_field(
                                (!s.is_empty()).then_some(s),
                            )
                    });
                kuku_remote::zeroize_bytes(&mut payload);
                let _ = stream.write_all(&[u8::from(ok)]);
                break;
            }
            UAC_OP_VDD_PROVISION => {
                let res = serde_json::from_slice::<UacVddProvisionReqPayload>(&payload)
                    .map_err(|e| format!("invalid vdd payload: {e}"))
                    .and_then(|req| {
                        let trimmed = req.extracted_dir.trim();
                        if caller_elevated || trimmed.is_empty() {
                            crate::win_vdd::handle_elevated_vdd_cli_provision(
                                trimmed,
                                req.width,
                                req.height,
                                req.refresh_rate,
                                req.desired_count,
                            )
                        } else {
                            // Standard-user callers inside `Program Files` never supply untrusted
                            // driver directories; SYSTEM re-extracts strictly from the pinned
                            // SHA-256 archive embedded in the trusted service binary.
                            crate::win_vdd::handle_service_bundled_vdd_provision(
                                req.width,
                                req.height,
                                req.refresh_rate,
                                req.desired_count,
                            )
                        }
                    });
                let (tag, msg) = match res {
                    Ok(()) => (0x01u8, String::new()),
                    Err(e) => (0x00u8, e),
                };
                let mb = msg.as_bytes();
                let mut rhdr = [0u8; 5];
                rhdr[0] = tag;
                rhdr[1..5].copy_from_slice(&(mb.len() as u32).to_le_bytes());
                if stream.write_all(&rhdr).is_err() || stream.write_all(mb).is_err() {
                    break;
                }
            }
            _ => break,
        }
    }
}

/// Dedicated Secure-Desktop worker (`--uac-desktop-worker <desktop_name> <supervisor_pid>`):
/// spawned directly onto `winsta0\Winlogon` via `STARTUPINFOW.lpDesktop` with `winlogon.exe`'s
/// `SYSTEM` primary token (`TokenUIAccess = 1`), serving single-hop authenticated loopback and
/// kernel-PID-verified Named Pipe capture/`SendInput` requests from the user-session KuKu host.
#[cfg(target_os = "windows")]
pub fn run_windows_uac_desktop_worker(desktop_name: &str, supervisor_pid: u32) {
    use rand::RngCore;
    use std::io::Read;
    use std::net::TcpListener;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };
    use windows::Win32::Foundation::{CloseHandle, HANDLE};

    crate::desktop_host::mark_system_desktop_worker_mode();
    crate::desktop_host::init_worker_dpi_and_timer();
    let _ = fs::create_dir_all(WINDOWS_SYSTEM_HOST_DATA_DIR);

    if supervisor_pid > 0 {
        let _ = std::thread::Builder::new()
            .name("kuku-uac-parent-watch".into())
            .spawn(move || {
                use windows::Win32::System::Threading::{
                    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
                };
                unsafe {
                    if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, supervisor_pid) {
                        let _ = WaitForSingleObject(h, INFINITE);
                        let _ = CloseHandle(h);
                        std::process::exit(0);
                    }
                }
                loop {
                    std::thread::sleep(std::time::Duration::from_millis(2_000));
                    if !is_pid_alive_win32(supervisor_pid) {
                        std::process::exit(0);
                    }
                }
            });
    }

    let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
        return;
    };
    let Ok(local_addr) = listener.local_addr() else {
        return;
    };
    let mut secret = [0u8; 32];
    rand::rng().fill_bytes(&mut secret);

    let ep = UacBridgeEndpoint {
        port: local_addr.port(),
        token_hex: kuku_proto::hex_encode(&secret),
        pid: std::process::id(),
        supervisor_pid,
        desktop: sanitize_desktop_arg(desktop_name),
    };
    let ep_path = uac_bridge_endpoint_path();
    let tmp_path = ep_path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec(&ep) {
        if fs::write(&tmp_path, &bytes).is_ok() {
            if fs::rename(&tmp_path, &ep_path).is_err() {
                let _ = fs::write(&ep_path, &bytes);
                let _ = fs::remove_file(&tmp_path);
            }
        } else {
            let _ = fs::write(&ep_path, &bytes);
        }
    }

    let cap_mgr = Arc::new(Mutex::new(UacDesktopCaptureManager::new()));
    let inp_mgr = Arc::new(Mutex::new(UacDesktopInputManager::new()));
    let active_conns = Arc::new(AtomicUsize::new(0));

    if let Some(own_sid) = current_process_session_id_win32() {
        let pipe_name = uac_worker_pipe_name(own_sid);
        let pipe_cap = Arc::clone(&cap_mgr);
        let pipe_inp = Arc::clone(&inp_mgr);
        let pipe_conns = Arc::clone(&active_conns);
        let _ = std::thread::Builder::new()
            .name("kuku-uac-worker-pipe".into())
            .spawn(move || {
                const ERROR_PIPE_CONNECTED: u32 = 535;
                loop {
                    if pipe_conns.load(Ordering::Relaxed) >= 6 {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                        continue;
                    }
                    let Some(pipe_h) = create_uac_named_pipe_instance(&pipe_name, 6) else {
                        std::thread::sleep(std::time::Duration::from_millis(80));
                        continue;
                    };
                    let conn_ok = unsafe { ConnectNamedPipe(pipe_h, std::ptr::null_mut()) } != 0
                        || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
                    if !conn_ok {
                        unsafe {
                            let _ = CloseHandle(HANDLE(pipe_h));
                        }
                        continue;
                    }
                    let Ok(verified) = verify_uac_pipe_client_win32(pipe_h, own_sid) else {
                        unsafe {
                            let _ = DisconnectNamedPipe(pipe_h);
                            let _ = CloseHandle(HANDLE(pipe_h));
                        }
                        continue;
                    };

                    pipe_conns.fetch_add(1, Ordering::SeqCst);
                    let c_ref = Arc::clone(&pipe_cap);
                    let i_ref = Arc::clone(&pipe_inp);
                    let n_ref = Arc::clone(&pipe_conns);
                    let mut pipe_stream = unsafe { ServerNamedPipeStream::from_raw(pipe_h) };
                    std::thread::spawn(move || {
                        struct ConnGuard(Arc<AtomicUsize>);
                        impl Drop for ConnGuard {
                            fn drop(&mut self) {
                                self.0.fetch_sub(1, Ordering::SeqCst);
                            }
                        }
                        let _guard = ConnGuard(n_ref);
                        serve_uac_bridge_stream(
                            &mut pipe_stream,
                            verified.elevated,
                            true,
                            &c_ref,
                            &i_ref,
                        );
                    });
                }
            });
    }

    for stream in listener.incoming().flatten() {
        if active_conns.load(Ordering::Relaxed) >= 6 {
            drop(stream);
            continue;
        }
        active_conns.fetch_add(1, Ordering::SeqCst);
        let cap_ref = Arc::clone(&cap_mgr);
        let inp_ref = Arc::clone(&inp_mgr);
        let conn_ref = Arc::clone(&active_conns);
        std::thread::spawn(move || {
            struct ConnGuard(Arc<AtomicUsize>);
            impl Drop for ConnGuard {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::SeqCst);
                }
            }
            let _guard = ConnGuard(conn_ref);
            let mut stream = stream;
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(15)));
            let _ = stream.set_write_timeout(Some(std::time::Duration::from_secs(2)));

            let mut peer_tok = [0u8; 32];
            if stream.read_exact(&mut peer_tok).is_err() {
                return;
            }
            let diff = peer_tok
                .iter()
                .zip(secret.iter())
                .fold(0u8, |acc, (&a, &b)| acc | (a ^ b));
            if diff != 0 {
                return;
            }
            // Reading `SystemHost\uac_bridge_endpoint.json` proves SYSTEM/Administrators ACL access.
            serve_uac_bridge_stream(&mut stream, true, false, &cap_ref, &inp_ref);
        });
    }
}

#[cfg(target_os = "windows")]
enum UacBridgeStream {
    Tcp(std::net::TcpStream),
    Pipe(std::fs::File),
}

#[cfg(target_os = "windows")]
impl UacBridgeStream {
    fn set_read_timeout(&self, timeout: Option<std::time::Duration>) -> std::io::Result<()> {
        match self {
            Self::Tcp(s) => s.set_read_timeout(timeout),
            Self::Pipe(_) => Ok(()),
        }
    }
}

#[cfg(target_os = "windows")]
impl std::io::Read for UacBridgeStream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.read(buf),
            Self::Pipe(f) => f.read(buf),
        }
    }
}

#[cfg(target_os = "windows")]
impl std::io::Write for UacBridgeStream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Tcp(s) => s.write(buf),
            Self::Pipe(f) => f.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Tcp(s) => s.flush(),
            Self::Pipe(f) => f.flush(),
        }
    }
}

#[cfg(target_os = "windows")]
struct UacClientSlot {
    stream: UacBridgeStream,
}

#[cfg(target_os = "windows")]
static LAST_UAC_HELPER_POKE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

#[cfg(target_os = "windows")]
fn send_uac_helper_control_op(active: Option<bool>) {
    use std::io::{Read, Write};
    use std::sync::atomic::Ordering;

    let Some(sid) = current_process_session_id_win32() else {
        return;
    };
    let Ok(mut pipe) = open_uac_client_named_pipe(&uac_control_pipe_name(sid), 40) else {
        return;
    };
    let req: &[u8] = match active {
        Some(v) => &[UAC_CTL_SET_ACTIVE_SESSION, u8::from(v)],
        None => &[UAC_CTL_PING_WORKER],
    };
    if pipe.write_all(req).is_err() {
        return;
    }
    let mut rep = [0u8; 9];
    if pipe.read_exact(&mut rep).is_ok() {
        let hpid = u32::from_le_bytes([rep[1], rep[2], rep[3], rep[4]]);
        let wpid = u32::from_le_bytes([rep[5], rep[6], rep[7], rep[8]]);
        LAST_SEEN_UAC_HELPER_PID.store(hpid, Ordering::Relaxed);
        LAST_SEEN_UAC_WORKER_PID.store(wpid, Ordering::Relaxed);
    }
}

#[cfg(target_os = "windows")]
pub fn notify_uac_helper_active_session(active: bool) {
    if kuku_remote::portable::is_portable_mode() {
        return;
    }
    let _ = std::thread::Builder::new()
        .name("kuku-uac-ctl-notify".into())
        .spawn(move || {
            send_uac_helper_control_op(Some(active));
        });
}

#[cfg(target_os = "windows")]
pub(crate) fn notify_uac_helper_active_session_if_needed(active: bool) {
    use std::sync::atomic::Ordering;
    if kuku_remote::portable::is_portable_mode() {
        return;
    }
    let now_ms = uac_monotonic_ms().max(1);
    let prev = LAST_UAC_HELPER_POKE_MS.load(Ordering::Relaxed);
    if prev > 0 && now_ms.saturating_sub(prev) < 2_000 {
        return;
    }
    if LAST_UAC_HELPER_POKE_MS
        .compare_exchange(prev, now_ms, Ordering::SeqCst, Ordering::Relaxed)
        .is_ok()
    {
        send_uac_helper_control_op(Some(active));
    }
}

#[cfg(target_os = "windows")]
static UAC_CAPTURE_CLIENT_CONN: std::sync::OnceLock<std::sync::Mutex<Option<UacClientSlot>>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
static UAC_INPUT_CLIENT_CONN: std::sync::OnceLock<std::sync::Mutex<Option<UacClientSlot>>> =
    std::sync::OnceLock::new();

#[cfg(target_os = "windows")]
static UAC_LAST_CONNECT_FAIL_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "windows")]
static UAC_AVAIL_PROBE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
#[cfg(target_os = "windows")]
static UAC_AVAIL_PROBE_VAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(target_os = "windows")]
fn uac_monotonic_ms() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_millis() as u64
}

/// Fast non-blocking check returning whether the Secure-Desktop worker is currently reachable via
/// either the `SystemHost` loopback token or the kernel-authenticated Named Pipe (`0` disk I/O
/// when already connected or within the 200ms negative-cache TTL).
#[cfg(target_os = "windows")]
pub fn is_uac_bridge_available_fast() -> bool {
    use std::sync::atomic::Ordering;
    if let Some(lk) = UAC_CAPTURE_CLIENT_CONN.get()
        && let Ok(g) = lk.try_lock()
        && g.is_some()
    {
        return true;
    }
    let now_ms = uac_monotonic_ms().max(1);
    let prev_ms = UAC_AVAIL_PROBE_MS.load(Ordering::Relaxed);
    if prev_ms > 0 && now_ms.saturating_sub(prev_ms) < 200 {
        return UAC_AVAIL_PROBE_VAL.load(Ordering::Relaxed);
    }
    let avail = load_uac_bridge_endpoint().is_some()
        || current_process_session_id_win32().is_some_and(|sid| {
            is_uac_worker_pipe_available_fast(sid) || is_uac_control_pipe_available_fast(sid)
        });
    UAC_AVAIL_PROBE_VAL.store(avail, Ordering::Relaxed);
    UAC_AVAIL_PROBE_MS.store(now_ms, Ordering::Relaxed);
    avail
}

#[cfg(target_os = "windows")]
fn try_connect_uac_bridge_stream_once(
    sid: u32,
    read_timeout_ms: u64,
    connect_timeout_ms: u64,
) -> Result<UacBridgeStream, u32> {
    use std::io::Write;
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};

    if let Some((port, token, _)) = load_uac_bridge_endpoint() {
        let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        if let Ok(mut stream) =
            TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(connect_timeout_ms))
        {
            let _ = stream.set_nodelay(true);
            let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(read_timeout_ms)));
            let _ =
                stream.set_write_timeout(Some(std::time::Duration::from_millis(connect_timeout_ms)));
            if stream.write_all(&token).is_ok() {
                return Ok(UacBridgeStream::Tcp(stream));
            }
        }
    }

    open_uac_client_named_pipe(&uac_worker_pipe_name(sid), connect_timeout_ms as u32)
        .map(UacBridgeStream::Pipe)
}

#[cfg(target_os = "windows")]
fn open_uac_bridge_stream(read_timeout_ms: u64) -> Option<UacBridgeStream> {
    const ERROR_FILE_NOT_FOUND: u32 = 2;

    let sid = current_process_session_id_win32()?;
    match try_connect_uac_bridge_stream_once(sid, read_timeout_ms, 80) {
        Ok(stream) => Some(stream),
        Err(ERROR_FILE_NOT_FOUND) => {
            // Only wake/retry for standby `--uac-desktop-worker` when `--uac-helper` control pipe
            // is reachable; trigger wake asynchronously so we never block on pipe read under mutex.
            if kuku_remote::portable::is_portable_mode() || !is_uac_control_pipe_available_fast(sid)
            {
                return None;
            }
            notify_uac_helper_active_session(true);
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(25));
                if let Ok(stream) = try_connect_uac_bridge_stream_once(sid, read_timeout_ms, 30) {
                    return Some(stream);
                }
            }
            None
        }
        Err(_) => None,
    }
}

#[cfg(target_os = "windows")]
fn with_uac_bridge_stream<T, F>(
    slot_cell: &'static std::sync::OnceLock<std::sync::Mutex<Option<UacClientSlot>>>,
    read_timeout_ms: u64,
    op_fn: F,
) -> Option<T>
where
    F: FnMut(&mut UacBridgeStream) -> std::io::Result<T>,
{
    with_uac_bridge_stream_opts(slot_cell, read_timeout_ms, true, op_fn)
}

#[cfg(target_os = "windows")]
fn with_uac_bridge_stream_opts<T, F>(
    slot_cell: &'static std::sync::OnceLock<std::sync::Mutex<Option<UacClientSlot>>>,
    read_timeout_ms: u64,
    retry_on_timeout: bool,
    mut op_fn: F,
) -> Option<T>
where
    F: FnMut(&mut UacBridgeStream) -> std::io::Result<T>,
{
    use std::sync::atomic::Ordering;

    let lock = slot_cell.get_or_init(|| std::sync::Mutex::new(None));
    let mut guard = lock.lock().ok()?;
    let mut had_stale_cached_conn = false;

    // Fast path: reuse live authenticated socket/pipe with 0 disk I/O!
    if let Some(slot) = guard.as_mut() {
        let _ = slot
            .stream
            .set_read_timeout(Some(std::time::Duration::from_millis(read_timeout_ms)));
        match op_fn(&mut slot.stream) {
            Ok(val) => return Some(val),
            Err(err) => {
                *guard = None;
                if !retry_on_timeout
                    && matches!(
                        err.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    )
                {
                    return None;
                }
                had_stale_cached_conn = true;
            }
        }
    }

    // Bounded negative-cache backoff (1000ms) so VBlank & Input threads NEVER stall when
    // `--uac-desktop-worker` is absent or crashing, while bypassing backoff when rolling over
    // from a freshly recycled worker channel.
    let now_ms = uac_monotonic_ms().max(1);
    if !had_stale_cached_conn {
        let last_fail = UAC_LAST_CONNECT_FAIL_MS.load(Ordering::Relaxed);
        if last_fail > 0 && now_ms.saturating_sub(last_fail) < 1_000 {
            return None;
        }
    }

    let Some(mut stream) = open_uac_bridge_stream(read_timeout_ms) else {
        let fail_ms = uac_monotonic_ms().max(1);
        UAC_LAST_CONNECT_FAIL_MS.store(fail_ms, Ordering::Relaxed);
        UAC_AVAIL_PROBE_VAL.store(false, Ordering::Relaxed);
        UAC_AVAIL_PROBE_MS.store(fail_ms, Ordering::Relaxed);
        return None;
    };
    let ok_ms = uac_monotonic_ms().max(1);
    UAC_LAST_CONNECT_FAIL_MS.store(0, Ordering::Relaxed);
    UAC_AVAIL_PROBE_VAL.store(true, Ordering::Relaxed);
    UAC_AVAIL_PROBE_MS.store(ok_ms, Ordering::Relaxed);

    match op_fn(&mut stream) {
        Ok(val) => {
            *guard = Some(UacClientSlot { stream });
            Some(val)
        }
        Err(_) => {
            UAC_LAST_CONNECT_FAIL_MS.store(uac_monotonic_ms().max(1), Ordering::Relaxed);
            None
        }
    }
}

#[cfg(target_os = "windows")]
pub fn uac_bridge_capture_monitor(
    monitor: &crate::desktop_host::DesktopMonitorInfo,
    want_cursor: bool,
    force_full: bool,
) -> Option<crate::desktop_host::UacHelperCaptureOutcome> {
    use std::io::{Read, Write};

    let payload = serde_json::to_vec(&UacCaptureReqPayload {
        monitor: monitor.clone(),
        want_cursor,
        force_full,
    })
    .ok()?;
    let mut req_hdr = [0u8; 5];
    req_hdr[0] = UAC_OP_CAPTURE;
    req_hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());

    with_uac_bridge_stream(&UAC_CAPTURE_CLIENT_CONN, 850, |stream| {
        stream.write_all(&req_hdr)?;
        stream.write_all(&payload)?;
        let mut tag = [0u8; 1];
        stream.read_exact(&mut tag)?;
        match tag[0] {
            0x00 => Ok(crate::desktop_host::UacHelperCaptureOutcome::Unchanged),
            0x01 => {
                let mut meta = [0u8; 12];
                stream.read_exact(&mut meta)?;
                let w = u32::from_le_bytes([meta[0], meta[1], meta[2], meta[3]]);
                let h = u32::from_le_bytes([meta[4], meta[5], meta[6], meta[7]]);
                let rlen = u32::from_le_bytes([meta[8], meta[9], meta[10], meta[11]]) as usize;
                if rlen == 0 || rlen > 48 * 1024 * 1024 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "invalid uac frame size",
                    ));
                }
                let mut rgba = vec![0u8; rlen];
                stream.read_exact(&mut rgba)?;
                Ok(crate::desktop_host::UacHelperCaptureOutcome::Frame(
                    w, h, rgba,
                ))
            }
            _ => Ok(crate::desktop_host::UacHelperCaptureOutcome::Unavailable),
        }
    })
}

#[cfg(target_os = "windows")]
pub fn uac_bridge_dispatch_input(
    monitor: &crate::desktop_host::DesktopMonitorInfo,
    packet: &kuku_proto::KrpInputPacket,
) -> bool {
    use std::io::{Read, Write};

    let Ok(mon_bytes) = serde_json::to_vec(monitor) else {
        return false;
    };
    let pkt_bytes = packet.encode();
    let total_len = 4 + mon_bytes.len() + pkt_bytes.len();
    let mut req_hdr = [0u8; 5];
    req_hdr[0] = UAC_OP_INPUT;
    req_hdr[1..5].copy_from_slice(&(total_len as u32).to_le_bytes());
    let mlen_le = (mon_bytes.len() as u32).to_le_bytes();

    let is_text_commit = matches!(packet, kuku_proto::KrpInputPacket::TextCommit(_));
    let timeout_ms = if is_text_commit {
        crate::desktop_host::compute_win_input_dispatch_timeout_ms(packet).saturating_add(300)
    } else {
        350
    };

    with_uac_bridge_stream_opts(&UAC_INPUT_CLIENT_CONN, timeout_ms, !is_text_commit, |stream| {
        stream.write_all(&req_hdr)?;
        stream.write_all(&mlen_le)?;
        stream.write_all(&mon_bytes)?;
        stream.write_all(&pkt_bytes)?;
        let mut ack = [0u8; 1];
        stream.read_exact(&mut ack)?;
        Ok(ack[0] == 0x01)
    })
    .unwrap_or(false)
}

/// Unlock is restricted to a fresh verified worker pipe (or in-process when running as the
/// elevated `--loginwindow-agent` on `winsta0\Winlogon`). The ordinary input connection
/// may reconnect and replay a request, which is never appropriate for a password.
#[cfg(target_os = "windows")]
pub(crate) fn try_desktop_unlock(password: Option<&str>) -> Option<bool> {
    use std::io::{Read, Write};
    use std::os::windows::io::AsRawHandle;

    if password.is_some_and(|p| p.len() > 1024) {
        return Some(false);
    }
    if std::env::args().any(|a| a == "--loginwindow-agent") {
        return Some(crate::desktop_host::platform::unlock_password_field(
            password,
        ));
    }

    const ERROR_FILE_NOT_FOUND: u32 = 2;
    let sid = current_process_session_id_win32()?;
    let pipe_name = uac_worker_pipe_name(sid);
    let mut pipe = match open_uac_client_named_pipe(&pipe_name, 120) {
        Ok(p) => p,
        Err(ERROR_FILE_NOT_FOUND)
            if !kuku_remote::portable::is_portable_mode()
                && is_uac_control_pipe_available_fast(sid) =>
        {
            notify_uac_helper_active_session(true);
            let mut opened = None;
            for _ in 0..6 {
                std::thread::sleep(std::time::Duration::from_millis(40));
                if let Ok(p) = open_uac_client_named_pipe(&pipe_name, 80) {
                    opened = Some(p);
                    break;
                }
            }
            opened?
        }
        Err(_) => return None,
    };
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 || pid == 0 {
        return None;
    }
    let worker = inspect_pipe_process_win32(pid).ok()?;
    let exe = std::env::current_exe().ok()?;
    let roots = win_protected_install_roots();
    let root_refs: Vec<&str> = roots.iter().map(String::as_str).collect();
    if !is_uac_pipe_caller_authorized(
        &worker.exe_path,
        &exe.to_string_lossy(),
        worker.sid,
        sid,
        worker.elevated,
        &root_refs,
    ) {
        return None;
    }
    let data = password.unwrap_or_default().as_bytes();
    let mut hdr = [UAC_OP_DESKTOP_UNLOCK, 0, 0, 0, 0];
    hdr[1..].copy_from_slice(&(data.len() as u32).to_le_bytes());
    pipe.write_all(&hdr).ok()?;
    pipe.write_all(data).ok()?;
    let mut result = [0];
    pipe.read_exact(&mut result).ok()?;
    Some(result[0] == 1)
}

#[cfg(target_os = "windows")]
pub fn uac_bridge_send_key_combo(combo: &str) -> Option<Result<String, String>> {
    use std::io::{Read, Write};

    let cb = combo.as_bytes();
    let mut req_hdr = [0u8; 5];
    req_hdr[0] = UAC_OP_COMBO;
    req_hdr[1..5].copy_from_slice(&(cb.len() as u32).to_le_bytes());

    with_uac_bridge_stream(&UAC_INPUT_CLIENT_CONN, 260, |stream| {
        stream.write_all(&req_hdr)?;
        stream.write_all(cb)?;
        let mut rhdr = [0u8; 5];
        stream.read_exact(&mut rhdr)?;
        let mlen = u32::from_le_bytes([rhdr[1], rhdr[2], rhdr[3], rhdr[4]]) as usize;
        if mlen > 16_384 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid combo reply",
            ));
        }
        let mut msg = vec![0u8; mlen];
        if mlen > 0 {
            stream.read_exact(&mut msg)?;
        }
        let s = String::from_utf8_lossy(&msg).into_owned();
        if rhdr[0] == 0x01 {
            Ok(Ok(s))
        } else {
            Ok(Err(s))
        }
    })
}

#[cfg(target_os = "windows")]
pub fn uac_bridge_provision_vdd(
    extracted_dir: &str,
    width: u32,
    height: u32,
    refresh_rate: u32,
    desired_count: u32,
) -> Option<Result<(), String>> {
    use std::io::{Read, Write};

    let payload = serde_json::to_vec(&UacVddProvisionReqPayload {
        extracted_dir: extracted_dir.to_owned(),
        width,
        height,
        refresh_rate,
        desired_count,
    })
    .ok()?;

    let mut stream = open_uac_bridge_stream(30_000)?;
    let mut req_hdr = [0u8; 5];
    req_hdr[0] = UAC_OP_VDD_PROVISION;
    req_hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());

    stream.write_all(&req_hdr).ok()?;
    stream.write_all(&payload).ok()?;

    let mut rhdr = [0u8; 5];
    if let Err(e) = stream.read_exact(&mut rhdr) {
        return Some(Err(format!("VIRTUAL_DISPLAY_BRIDGE_TIMEOUT: {e}")));
    }
    let mlen = u32::from_le_bytes([rhdr[1], rhdr[2], rhdr[3], rhdr[4]]) as usize;
    if mlen > 16_384 {
        return Some(Err("VIRTUAL_DISPLAY_BRIDGE_PROTOCOL_ERROR".into()));
    }
    let mut msg = vec![0u8; mlen];
    if mlen > 0
        && let Err(e) = stream.read_exact(&mut msg)
    {
        return Some(Err(format!("VIRTUAL_DISPLAY_BRIDGE_TIMEOUT: {e}")));
    }
    if rhdr[0] == 0x01 {
        Some(Ok(()))
    } else {
        Some(Err(String::from_utf8_lossy(&msg).into_owned()))
    }
}

#[cfg(target_os = "windows")]
const PRIVACY_BRIDGE_ENDPOINT_FILE: &str = "privacy_bridge_endpoint.json";
#[cfg(target_os = "windows")]
const PRIVACY_OP_SET: u8 = 0x01;
#[cfg(target_os = "windows")]
const PRIVACY_OP_QUERY: u8 = 0x02;
#[cfg(target_os = "windows")]
static ACTIVE_PRIVACY_OWNER_PID: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

#[cfg(target_os = "windows")]
#[derive(serde::Serialize, serde::Deserialize)]
struct PrivacyBridgeEndpoint {
    port: u16,
    token_hex: String,
    pid: u32,
    session_id: u32,
}

#[cfg(target_os = "windows")]
fn privacy_bridge_endpoint_path() -> PathBuf {
    PathBuf::from(HANDOFF_DIR).join(PRIVACY_BRIDGE_ENDPOINT_FILE)
}

#[cfg(target_os = "windows")]
fn read_privacy_bridge_endpoint() -> Option<(u16, [u8; 32], u32)> {
    let raw = fs::read_to_string(privacy_bridge_endpoint_path()).ok()?;
    let ep: PrivacyBridgeEndpoint = serde_json::from_str(&raw).ok()?;
    if ep.port == 0 || !is_pid_alive_win32(ep.pid) {
        return None;
    }
    let tok_vec = kuku_proto::hex_decode_vec(&ep.token_hex).ok()?;
    let tok: [u8; 32] = tok_vec.try_into().ok()?;
    Some((ep.port, tok, ep.session_id))
}

#[cfg(target_os = "windows")]
fn reconcile_privacy_bridge_owner_liveness() {
    let owner_pid = ACTIVE_PRIVACY_OWNER_PID.load(std::sync::atomic::Ordering::Acquire);
    if owner_pid == 0 {
        return;
    }
    if !is_pid_alive_win32(owner_pid) {
        ACTIVE_PRIVACY_OWNER_PID.store(0, std::sync::atomic::Ordering::Release);
        let _ = crate::desktop_host::platform::set_privacy_blackout_local_sync(false);
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.privacy",
            &format!("UIAccess privacy blackout auto-cleared after host pid={owner_pid} exited"),
        );
    } else if !crate::desktop_host::platform::is_privacy_blackout_local_active() {
        ACTIVE_PRIVACY_OWNER_PID.store(0, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(target_os = "windows")]
fn spawn_privacy_bridge_server(console_sid: u32) {
    use rand::RngCore;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::Ordering;

    let Ok(listener) = TcpListener::bind("127.0.0.1:0") else {
        return;
    };
    let Ok(local_addr) = listener.local_addr() else {
        return;
    };
    let mut secret = [0u8; 32];
    rand::rng().fill_bytes(&mut secret);

    let ep = PrivacyBridgeEndpoint {
        port: local_addr.port(),
        token_hex: kuku_proto::hex_encode(&secret),
        pid: std::process::id(),
        session_id: console_sid,
    };
    let ep_path = privacy_bridge_endpoint_path();
    if let Some(parent) = ep_path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let tmp_path = ep_path.with_extension("json.tmp");
    if let Ok(bytes) = serde_json::to_vec(&ep) {
        if fs::write(&tmp_path, &bytes).is_ok() {
            if fs::rename(&tmp_path, &ep_path).is_err() {
                let _ = fs::write(&ep_path, &bytes);
                let _ = fs::remove_file(&tmp_path);
            }
        } else {
            let _ = fs::write(&ep_path, &bytes);
        }
    }

    let _ = std::thread::Builder::new()
        .name("kuku-privacy-ipc".into())
        .spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let _ = stream.set_nodelay(true);
                let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(400)));
                let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(400)));

                let mut peer_tok = [0u8; 32];
                if stream.read_exact(&mut peer_tok).is_err() {
                    continue;
                }
                let diff = peer_tok
                    .iter()
                    .zip(secret.iter())
                    .fold(0u8, |acc, (&a, &b)| acc | (a ^ b));
                if diff != 0 {
                    continue;
                }

                let mut hdr = [0u8; 5];
                if stream.read_exact(&mut hdr).is_err() {
                    continue;
                }
                let op = hdr[0];
                let plen = u32::from_le_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
                if plen > 256 {
                    continue;
                }
                let mut payload = vec![0u8; plen];
                if plen > 0 && stream.read_exact(&mut payload).is_err() {
                    continue;
                }

                match op {
                    PRIVACY_OP_SET => {
                        if payload.len() < 5 {
                            let _ = stream.write_all(&[0x00, 0, 0, 0, 0]);
                            continue;
                        }
                        let enabled = payload[0] != 0;
                        let owner_pid = u32::from_le_bytes([
                            payload[1], payload[2], payload[3], payload[4],
                        ]);
                        let mut owner_sid: u32 = 0;
                        let same_session = owner_pid != 0
                            && unsafe { ProcessIdToSessionId(owner_pid, &mut owner_sid) != 0 }
                            && owner_sid == console_sid
                            && is_pid_alive_win32(owner_pid);

                        let res = if enabled && !same_session {
                            Err("privacy blackout caller session mismatch or dead pid".to_owned())
                        } else if enabled {
                            ACTIVE_PRIVACY_OWNER_PID.store(owner_pid, Ordering::Release);
                            let out =
                                crate::desktop_host::platform::set_privacy_blackout_local_sync(
                                    true,
                                );
                            if out.is_err() {
                                ACTIVE_PRIVACY_OWNER_PID.store(0, Ordering::Release);
                            }
                            out
                        } else {
                            ACTIVE_PRIVACY_OWNER_PID.store(0, Ordering::Release);
                            crate::desktop_host::platform::set_privacy_blackout_local_sync(false)
                        };
                        let (tag, msg) = match res {
                            Ok(()) => (0x01u8, String::new()),
                            Err(e) => (0x00u8, e),
                        };
                        let mb = msg.as_bytes();
                        let mut rhdr = [0u8; 5];
                        rhdr[0] = tag;
                        rhdr[1..5].copy_from_slice(&(mb.len() as u32).to_le_bytes());
                        let _ = stream.write_all(&rhdr);
                        if !mb.is_empty() {
                            let _ = stream.write_all(mb);
                        }
                    }
                    PRIVACY_OP_QUERY => {
                        let active =
                            crate::desktop_host::platform::is_privacy_blackout_local_active();
                        let _ = stream.write_all(&[u8::from(active)]);
                    }
                    _ => {}
                }
            }
        });
}

#[cfg(target_os = "windows")]
pub fn try_set_privacy_blackout_via_uac_helper(enabled: bool) -> Option<Result<bool, String>> {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};

    let (port, token, _) = read_privacy_bridge_endpoint()?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut stream =
        TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(120)).ok()?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(850)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(120)));

    let mut payload = [0u8; 5];
    payload[0] = u8::from(enabled);
    payload[1..5].copy_from_slice(&std::process::id().to_le_bytes());

    let mut req_hdr = [0u8; 5];
    req_hdr[0] = PRIVACY_OP_SET;
    req_hdr[1..5].copy_from_slice(&(payload.len() as u32).to_le_bytes());

    stream.write_all(&token).ok()?;
    stream.write_all(&req_hdr).ok()?;
    stream.write_all(&payload).ok()?;

    let mut rhdr = [0u8; 5];
    stream.read_exact(&mut rhdr).ok()?;
    let mlen = u32::from_le_bytes([rhdr[1], rhdr[2], rhdr[3], rhdr[4]]) as usize;
    if mlen > 4096 {
        return None;
    }
    let mut msg = vec![0u8; mlen];
    if mlen > 0 {
        stream.read_exact(&mut msg).ok()?;
    }
    if rhdr[0] == 0x01 {
        Some(Ok(true))
    } else {
        Some(Err(String::from_utf8_lossy(&msg).into_owned()))
    }
}

#[cfg(target_os = "windows")]
pub fn is_uac_privacy_blackout_active() -> Option<bool> {
    use std::io::{Read, Write};
    use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};

    let (port, token, _) = read_privacy_bridge_endpoint()?;
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut stream =
        TcpStream::connect_timeout(&addr, std::time::Duration::from_millis(100)).ok()?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_millis(200)));
    let _ = stream.set_write_timeout(Some(std::time::Duration::from_millis(100)));

    let req_hdr = [PRIVACY_OP_QUERY, 0, 0, 0, 0];
    stream.write_all(&token).ok()?;
    stream.write_all(&req_hdr).ok()?;

    let mut reply = [0u8; 1];
    stream.read_exact(&mut reply).ok()?;
    Some(reply[0] != 0)
}

#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn should_overwrite_yield_flag_with_stop(existing_content: Option<&str>) -> bool {
    existing_content.is_none_or(|s| s.trim() != "service_shutdown")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_desktop_arg_preserves_winlogon_and_strips_separators() {
        assert_eq!(sanitize_desktop_arg("Winlogon"), "Winlogon");
        assert_eq!(sanitize_desktop_arg("default"), "default");
        assert_eq!(sanitize_desktop_arg("  Custom_Desk-1.0  "), "Custom_Desk-1.0");
        assert_eq!(sanitize_desktop_arg("winsta0\\Winlogon\" --bad"), "winsta0Winlogon--bad");
        assert_eq!(sanitize_desktop_arg("   "), "Winlogon");
    }

    #[test]
    fn uac_pipe_caller_authorization_enforces_install_root_session_and_elevation_boundaries() {
        let roots = [r"C:\Program Files", r"C:\Program Files (x86)", r"C:\Windows"];
        let srv_installed = r"C:\Program Files\KuKu Remote\kuku-remote-app.exe";
        let srv_desktop = r"C:\Users\alice\Desktop\kuku-remote-app.exe";

        // 1. Installed under Program Files + same exe + same console session + non-elevated => ALLOW
        assert!(is_uac_pipe_caller_authorized(
            r"\\?\C:\program files\KuKu Remote\kuku-remote-app.exe",
            srv_installed,
            1,
            1,
            false,
            &roots,
        ));

        // 2. User-writable Desktop/Temp copy + non-elevated => REJECT (blocks UAC bypass / LPE)
        assert!(!is_uac_pipe_caller_authorized(
            srv_desktop,
            srv_desktop,
            1,
            1,
            false,
            &roots,
        ));

        // 3. Elevated dev/custom binary + matching path & session => ALLOW
        assert!(is_uac_pipe_caller_authorized(
            srv_desktop,
            srv_desktop,
            1,
            1,
            true,
            &roots,
        ));

        // 4. Different caller binary (even inside Program Files or elevated) => REJECT
        assert!(!is_uac_pipe_caller_authorized(
            r"C:\Program Files\OtherApp\evil.exe",
            srv_installed,
            1,
            1,
            true,
            &roots,
        ));

        // 5. Cross-session or session 0 caller => REJECT
        assert!(!is_uac_pipe_caller_authorized(
            srv_installed,
            srv_installed,
            2,
            1,
            true,
            &roots,
        ));
        assert!(!is_uac_pipe_caller_authorized(
            srv_installed,
            srv_installed,
            0,
            0,
            true,
            &roots,
        ));

        // 6. Directory boundary bypass attempt (`C:\Program Files2\...`) => REJECT
        assert!(!is_uac_pipe_caller_authorized(
            r"C:\Program Files2\KuKu Remote\kuku-remote-app.exe",
            r"C:\Program Files2\KuKu Remote\kuku-remote-app.exe",
            1,
            1,
            false,
            &roots,
        ));
    }

    #[test]
    fn service_ctl_request_and_response_framing_roundtrip() {
        let req = encode_service_ctl_request(SVC_OP_REATTACH_SESSION_TO_CONSOLE);
        assert_eq!(&req[0..4], b"KKSC");
        assert_eq!(decode_service_ctl_request(&req), Ok(SVC_OP_REATTACH_SESSION_TO_CONSOLE));
        assert_eq!(
            decode_service_ctl_request(b"BAD!1"),
            Err("invalid_service_ctl_magic")
        );

        let ok_pkt = encode_service_ctl_response(true, "");
        assert_eq!(ok_pkt, vec![1, 0, 0]);
        assert_eq!(
            decode_service_ctl_response(&[ok_pkt[0], ok_pkt[1], ok_pkt[2]], &ok_pkt[3..]),
            Ok(())
        );

        let err_pkt = encode_service_ctl_response(false, "session_not_disconnected");
        let err_len = u16::from_le_bytes([err_pkt[1], err_pkt[2]]) as usize;
        assert_eq!(err_len, "session_not_disconnected".len());
        assert_eq!(
            decode_service_ctl_response(&[err_pkt[0], err_pkt[1], err_pkt[2]], &err_pkt[3..]),
            Err("session_not_disconnected".to_owned())
        );
    }

    #[test]
    fn service_ctl_pipe_authorization_allows_cross_session_and_rejects_untrusted() {
        let roots = [r"C:\Program Files", r"C:\Program Files (x86)", r"C:\Windows"];
        let srv_installed = r"C:\Program Files\KuKu Remote\kuku-remote-app.exe";
        let srv_desktop = r"C:\Users\alice\Desktop\kuku-remote-app.exe";

        // Disconnected RDP session (sid=2 != console_sid=1) with installed image => ALLOW
        assert!(is_service_ctl_pipe_caller_authorized(
            srv_installed,
            srv_installed,
            2,
            false,
            &roots,
        ));
        // Session 0 or invalid session => REJECT
        assert!(!is_service_ctl_pipe_caller_authorized(
            srv_installed,
            srv_installed,
            0,
            true,
            &roots,
        ));
        assert!(!is_service_ctl_pipe_caller_authorized(
            srv_installed,
            srv_installed,
            0xFFFF_FFFF,
            true,
            &roots,
        ));
        // Different executable => REJECT
        assert!(!is_service_ctl_pipe_caller_authorized(
            r"C:\Program Files\Other\evil.exe",
            srv_installed,
            2,
            true,
            &roots,
        ));
        // Non-elevated outside protected install root => REJECT
        assert!(!is_service_ctl_pipe_caller_authorized(
            srv_desktop,
            srv_desktop,
            2,
            false,
            &roots,
        ));
    }

    #[test]
    fn console_reattach_eligibility_requires_nonzero_wts_disconnected_session() {
        // Only non-zero session with WTSDisconnected (4) may reattach to Console.
        assert!(is_session_eligible_for_console_reattach(
            1,
            Some(WIN_WTS_CONNECT_STATE_DISCONNECTED),
        ));
        assert!(is_session_eligible_for_console_reattach(
            2,
            Some(WIN_WTS_CONNECT_STATE_DISCONNECTED),
        ));

        // Never hijack Session 0 or invalid session.
        assert!(!is_session_eligible_for_console_reattach(
            0,
            Some(WIN_WTS_CONNECT_STATE_DISCONNECTED),
        ));
        assert!(!is_session_eligible_for_console_reattach(
            0xFFFF_FFFF,
            Some(WIN_WTS_CONNECT_STATE_DISCONNECTED),
        ));

        // Never hijack active console / active RDP / connected / shadow / unknown sessions.
        for state in [
            Some(WIN_WTS_CONNECT_STATE_ACTIVE),
            Some(WIN_WTS_CONNECT_STATE_CONNECTED),
            Some(WIN_WTS_CONNECT_STATE_SHADOW),
            Some(5),
            None,
        ] {
            assert!(!is_session_eligible_for_console_reattach(1, state));
        }
    }

    #[test]
    fn loginwindow_agent_suppressed_when_user_session_host_active_or_reattaching() {
        let host_names = ["kuku-remote-app.exe", "kuku-remote-lite.exe"];
        // Fresh boot / user signed out: console session 2 is Connected (1), only winlogon exists.
        let sessions = [(0, 4), (1, 4), (2, WIN_WTS_CONNECT_STATE_CONNECTED)];
        let procs_boot = [(100, 0, "services.exe"), (420, 2, "winlogon.exe")];
        assert!(!is_wts_user_session_host_blocking_loginwindow(
            2,
            &sessions,
            &procs_boot,
            &[100],
            &host_names,
        ));

        // User host running in disconnected RDP session 1 while console is session 2 => SUPPRESS.
        let procs_rdp_disc = [
            (100, 0, "services.exe"),
            (420, 2, "winlogon.exe"),
            (900, 1, "kuku-remote-app.exe"),
        ];
        assert!(is_wts_user_session_host_blocking_loginwindow(
            2,
            &sessions,
            &procs_rdp_disc,
            &[100],
            &host_names,
        ));

        // Service's own --loginwindow-agent PID in console_sid 2 is excluded => DO NOT SUPPRESS.
        let procs_self_worker = [
            (100, 0, "services.exe"),
            (420, 2, "winlogon.exe"),
            (777, 2, "kuku-remote-app.exe"),
        ];
        assert!(!is_wts_user_session_host_blocking_loginwindow(
            2,
            &sessions,
            &procs_self_worker,
            &[100, 777],
            &host_names,
        ));
    }

    #[test]
    fn prelogin_worker_backoff_scales_and_resets_after_healthy_uptime() {
        assert_eq!(compute_prelogin_worker_backoff_ms(0), 0);
        assert_eq!(compute_prelogin_worker_backoff_ms(1), 500);
        assert_eq!(compute_prelogin_worker_backoff_ms(2), 1_000);
        assert_eq!(compute_prelogin_worker_backoff_ms(3), 2_000);
        assert_eq!(compute_prelogin_worker_backoff_ms(4), 5_000);
        assert_eq!(compute_prelogin_worker_backoff_ms(99), 5_000);

        let (s1, b1) = update_prelogin_exit_backoff(0, 460);
        assert_eq!((s1, b1), (1, 500));
        let (s2, b2) = update_prelogin_exit_backoff(s1, 120);
        assert_eq!((s2, b2), (2, 1_000));
        let (s3, b3) = update_prelogin_exit_backoff(s2, 50);
        assert_eq!((s3, b3), (3, 2_000));
        let (s4, b4) = update_prelogin_exit_backoff(s3, 10);
        assert_eq!((s4, b4), (4, 5_000));
        let (s5, b5) = update_prelogin_exit_backoff(s4, 10);
        assert_eq!((s5, b5), (5, 5_000));

        // Intermediate exits (3s..10s) wait 0ms but preserve streak until >= 10s uptime.
        let (sm, bm) = update_prelogin_exit_backoff(s5, 5_000);
        assert_eq!((sm, bm), (5, 0));

        // Healthy uptime >= 10s resets streak back to 0.
        let (sr, br) = update_prelogin_exit_backoff(sm, 10_000);
        assert_eq!((sr, br), (0, 0));
    }

    #[test]
    fn prelogin_worker_desktop_order_prefers_winlogon_before_login() {
        assert_eq!(
            select_prelogin_worker_desktop_order(false),
            ["Winlogon", "default"]
        );
        assert_eq!(
            select_prelogin_worker_desktop_order(true),
            ["default", "Winlogon"]
        );
    }

    #[test]
    fn uac_pipe_auth_allows_ota_old_sibling_and_rejects_untrusted_names() {
        let roots = [r"C:\Program Files", r"C:\Program Files (x86)", r"C:\Windows"];
        let cur = r"C:\Program Files\KuKu Remote\kuku-remote-app.exe";
        let old = r"C:\Program Files\KuKu Remote\kuku-remote-app.old.exe";
        let old_ts = r"C:\Program Files\KuKu Remote\kuku-remote-app.old.1797000000.exe";
        let evil = r"C:\Program Files\KuKu Remote\evil.exe";
        let bad_old = r"C:\Program Files\KuKu Remote\kuku-remote-app.old.foo.exe";
        let other_dir = r"C:\Program Files\Other\kuku-remote-app.old.exe";
        let desktop_cur = r"C:\Users\alice\Desktop\kuku-remote-app.exe";
        let desktop_old = r"C:\Users\alice\Desktop\kuku-remote-app.old.exe";

        assert!(is_same_exe_or_ota_old_sibling(
            &normalize_win_image_path_for_match(cur),
            &normalize_win_image_path_for_match(old),
        ));
        assert!(is_same_exe_or_ota_old_sibling(
            &normalize_win_image_path_for_match(cur),
            &normalize_win_image_path_for_match(old_ts),
        ));
        assert!(!is_same_exe_or_ota_old_sibling(
            &normalize_win_image_path_for_match(cur),
            &normalize_win_image_path_for_match(evil),
        ));
        assert!(!is_same_exe_or_ota_old_sibling(
            &normalize_win_image_path_for_match(cur),
            &normalize_win_image_path_for_match(bad_old),
        ));
        assert!(!is_same_exe_or_ota_old_sibling(
            &normalize_win_image_path_for_match(cur),
            &normalize_win_image_path_for_match(other_dir),
        ));

        assert!(is_uac_pipe_caller_authorized(cur, old, 1, 1, false, &roots));
        assert!(is_uac_pipe_caller_authorized(cur, old_ts, 1, 1, false, &roots));
        assert!(!is_uac_pipe_caller_authorized(evil, old, 1, 1, true, &roots));
        assert!(!is_uac_pipe_caller_authorized(bad_old, cur, 1, 1, true, &roots));
        assert!(!is_uac_pipe_caller_authorized(other_dir, cur, 1, 1, true, &roots));
        assert!(!is_uac_pipe_caller_authorized(desktop_cur, desktop_old, 1, 1, false, &roots));
    }

    #[test]
    fn service_ctl_sync_profile_path_validation_and_framing() {
        assert!(is_safe_service_sync_user_data_dir(
            r"C:\Users\alice\AppData\Roaming\KuKuRemote"
        ));
        assert!(is_safe_service_sync_user_data_dir(
            r"C:\Users\bob\AppData\Local\com.kukuvm.remote"
        ));
        assert!(!is_safe_service_sync_user_data_dir(
            r"C:\Users\alice\Desktop\evil"
        ));
        assert!(!is_safe_service_sync_user_data_dir(
            r"C:\Users\alice\AppData\Roaming\..\Desktop\KuKuRemote"
        ));
        assert!(!is_safe_service_sync_user_data_dir(
            r"\\server\share\AppData\KuKuRemote"
        ));
        assert!(!is_safe_service_sync_user_data_dir(""));

        let pkt = encode_service_ctl_sync_profile_request(
            r"C:\Users\alice\AppData\Roaming\KuKuRemote",
        )
        .expect("encode sync req");
        assert_eq!(
            decode_service_ctl_request(&pkt[0..5].try_into().unwrap()),
            Ok(SVC_OP_SYNC_USER_HOST_PROFILE)
        );
        let len = u16::from_le_bytes([pkt[5], pkt[6]]) as usize;
        assert_eq!(
            std::str::from_utf8(&pkt[7..7 + len]).unwrap(),
            r"C:\Users\alice\AppData\Roaming\KuKuRemote"
        );
        assert_eq!(
            decode_service_ctl_request(&encode_service_ctl_request(SVC_OP_ENSURE_FIREWALL)),
            Ok(SVC_OP_ENSURE_FIREWALL)
        );
        assert_eq!(
            decode_service_ctl_request(&encode_service_ctl_request(
                SVC_OP_CLEAR_SYSTEM_CLOUD_SESSION
            )),
            Ok(SVC_OP_CLEAR_SYSTEM_CLOUD_SESSION)
        );
    }

    #[test]
    fn yield_flag_stop_preserves_service_shutdown_marker() {
        assert!(!should_overwrite_yield_flag_with_stop(Some("service_shutdown")));
        assert!(!should_overwrite_yield_flag_with_stop(Some("service_shutdown\n")));
        assert!(should_overwrite_yield_flag_with_stop(Some("service_stop")));
        assert!(should_overwrite_yield_flag_with_stop(Some("user_logged_in")));
        assert!(should_overwrite_yield_flag_with_stop(Some("")));
        assert!(should_overwrite_yield_flag_with_stop(None));
    }

    fn make_signed_test_core_ota(
        secret_bytes: [u8; 32],
        kind: kuku_proto::OtaArtifactKind,
        platform: &str,
        version: &str,
        url: &str,
        issued_at_ms: u64,
        expires_at_ms: u64,
    ) -> (kuku_proto::SignedClientOtaArtifact, String) {
        let mut secret_hex = String::with_capacity(64);
        for b in secret_bytes {
            secret_hex.push_str(&format!("{b:02x}"));
        }
        let signing = ed25519_dalek::SigningKey::from_bytes(&secret_bytes);
        let mut pub_hex = String::with_capacity(64);
        for b in signing.verifying_key().to_bytes() {
            pub_hex.push_str(&format!("{b:02x}"));
        }
        let mut art = kuku_proto::SignedClientOtaArtifact {
            id: "ota-test-1".to_owned(),
            product: "kuku-remote".to_owned(),
            kind,
            platform: platform.to_owned(),
            channel: "stable".to_owned(),
            version: version.to_owned(),
            baseline_semver: "0.1.9".to_owned(),
            required_ipc_abi: 19,
            min_native_version: String::new(),
            download_url: url.to_owned(),
            mirror_urls: Vec::new(),
            sha256_hex: "a".repeat(64),
            file_size_bytes: 1_024 * 1024,
            enabled: true,
            allow_rollback: true,
            issued_at_ms,
            expires_at_ms,
            signature_hex: String::new(),
        };
        art.sign_with_secret_hex(&secret_hex)
            .expect("sign test core ota");
        (art, pub_hex)
    }

    #[test]
    fn service_ctl_apply_core_ota_request_roundtrip_and_size_bounds() {
        let (art, _pub_hex) = make_signed_test_core_ota(
            [7u8; 32],
            kuku_proto::OtaArtifactKind::CorePatch,
            "win-x64",
            "0.1.9.035",
            "https://downloads.kukuvm.com/core-patch-win-x64-0.1.9.035.pkg",
            1_000,
            60_000,
        );
        let req = WindowsServiceSignedCoreOtaRequest {
            artifact: art,
            pkg_path: r"C:\Users\zhang\AppData\Roaming\KuKuRemote\updates\core-patch-win-x64-0.1.9.035.pkg".to_owned(),
        };
        let pkt = encode_service_ctl_apply_core_ota_request(&req).expect("encode core ota req");
        assert_eq!(
            decode_service_ctl_request(&pkt[0..5].try_into().unwrap()),
            Ok(SVC_OP_APPLY_SIGNED_CORE_OTA)
        );
        let body_len = u32::from_le_bytes(pkt[5..9].try_into().unwrap()) as usize;
        assert_eq!(body_len, pkt.len() - 9);
        let decoded = decode_service_ctl_apply_core_ota_request(&pkt[9..]).expect("decode");
        assert_eq!(decoded.artifact.version, "0.1.9.035");
        assert_eq!(decoded.pkg_path, req.pkg_path);

        assert!(decode_service_ctl_apply_core_ota_request(&[]).is_err());
        let oversized = vec![b'x'; MAX_SERVICE_CTL_CORE_OTA_REQ_BYTES + 1];
        assert!(decode_service_ctl_apply_core_ota_request(&oversized).is_err());
    }

    #[test]
    fn service_ota_pkg_path_validation_enforces_appdata_updates_pkg() {
        assert!(is_safe_service_ota_pkg_path(
            r"C:\Users\zhang\AppData\Roaming\KuKuRemote\updates\core-patch-win-x64-0.1.9.035.pkg"
        ));
        assert!(is_safe_service_ota_pkg_path(
            r"D:\Users\alice\AppData\Local\com.kukuvm.remote\updates\core-patch-win-x64-lite-0.1.9.035.pkg"
        ));
        assert!(!is_safe_service_ota_pkg_path(
            r"\\server\share\AppData\KuKuRemote\updates\patch.pkg"
        ));
        assert!(!is_safe_service_ota_pkg_path(
            r"C:\Users\zhang\AppData\Roaming\KuKuRemote\updates\..\evil.pkg"
        ));
        assert!(!is_safe_service_ota_pkg_path(
            r"C:\Users\zhang\AppData\Roaming\KuKuRemote\updates\patch.staging.exe"
        ));
        assert!(!is_safe_service_ota_pkg_path(r"C:\Temp\patch.pkg"));
        assert!(!is_safe_service_ota_pkg_path(
            r"C:\Program Files\KuKu Remote\updates\patch.pkg"
        ));
        assert!(!is_safe_service_ota_pkg_path(
            "C:\\Users\\zhang\\AppData\\Roaming\\KuKuRemote\\updates\\patch.pkg\0"
        ));
    }

    #[test]
    fn service_signed_core_ota_validator_enforces_ed25519_anti_downgrade_and_platform() {
        let seed = [42u8; 32];
        let (valid, pub_hex) = make_signed_test_core_ota(
            seed,
            kuku_proto::OtaArtifactKind::CorePatch,
            "win-x64",
            "v0.1.9.035",
            "https://downloads.kukuvm.com/core-patch-win-x64-0.1.9.035.pkg",
            1_000,
            60_000,
        );
        assert_eq!(
            validate_signed_core_ota_for_service(&valid, "win-x64", "0.1.9.034", &pub_hex, 20_000),
            Ok("0.1.9.035".to_owned())
        );

        // Tampered signature / wrong pubkey rejected
        let mut tampered = valid.clone();
        tampered.version = "0.1.9.099".to_owned();
        assert!(
            validate_signed_core_ota_for_service(&tampered, "win-x64", "0.1.9.034", &pub_hex, 20_000)
                .is_err()
        );
        let (_, wrong_pub) = make_signed_test_core_ota(
            [9u8; 32],
            kuku_proto::OtaArtifactKind::CorePatch,
            "win-x64",
            "0.1.9.035",
            "https://downloads.kukuvm.com/core-patch-win-x64-0.1.9.035.pkg",
            1_000,
            60_000,
        );
        assert!(
            validate_signed_core_ota_for_service(&valid, "win-x64", "0.1.9.034", &wrong_pub, 20_000)
                .is_err()
        );

        // Same-version and downgrade rejected
        assert!(
            validate_signed_core_ota_for_service(&valid, "win-x64", "0.1.9.035", &pub_hex, 20_000)
                .unwrap_err()
                .starts_with("ota_downgrade_blocked")
        );
        assert!(
            validate_signed_core_ota_for_service(&valid, "win-x64", "0.1.9.040", &pub_hex, 20_000)
                .unwrap_err()
                .starts_with("ota_downgrade_blocked")
        );

        // Wrong kind, platform, product, expired TTL, and loopback HTTP rejected
        let (ui_art, ui_pub) = make_signed_test_core_ota(
            seed,
            kuku_proto::OtaArtifactKind::UiBundle,
            "win-x64",
            "0.1.9.035",
            "https://downloads.kukuvm.com/ui.tar.gz",
            1_000,
            60_000,
        );
        assert!(
            validate_signed_core_ota_for_service(&ui_art, "win-x64", "0.1.9.034", &ui_pub, 20_000)
                .unwrap_err()
                .starts_with("ota_kind_rejected")
        );
        assert!(
            validate_signed_core_ota_for_service(&valid, "darwin-arm64", "0.1.9.034", &pub_hex, 20_000)
                .unwrap_err()
                .starts_with("ota_platform_mismatch")
        );
        let mut wrong_prod = valid.clone();
        wrong_prod.product = "kukuvm".to_owned();
        assert!(
            validate_signed_core_ota_for_service(&wrong_prod, "win-x64", "0.1.9.034", &pub_hex, 20_000)
                .unwrap_err()
                .starts_with("ota_product_rejected")
        );
        assert!(
            validate_signed_core_ota_for_service(&valid, "win-x64", "0.1.9.034", &pub_hex, 90_000)
                .is_err()
        );
        let (http_art, http_pub) = make_signed_test_core_ota(
            seed,
            kuku_proto::OtaArtifactKind::CorePatch,
            "win-x64",
            "0.1.9.035",
            "http://127.0.0.1:8080/core.pkg",
            1_000,
            60_000,
        );
        assert!(
            validate_signed_core_ota_for_service(&http_art, "win-x64", "0.1.9.034", &http_pub, 20_000)
                .is_err()
        );
    }

    #[test]
    fn service_core_ota_uac_fallback_blocks_security_errors_and_allows_legacy_unavailable() {
        assert!(should_fallback_to_uac_after_service_core_ota_error(
            "service_ctl_pipe_unavailable (win32_err=2)"
        ));
        assert!(should_fallback_to_uac_after_service_core_ota_error("unsupported_op_5"));
        assert!(should_fallback_to_uac_after_service_core_ota_error(
            "service_exe_not_protected"
        ));
        assert!(should_fallback_to_uac_after_service_core_ota_error(
            "service_ctl_caller_unauthorized"
        ));

        for sec_err in [
            "invalid client ota ed25519 signature: Verification equation was not satisfied",
            "ota_downgrade_blocked: current=0.1.9.035 target=0.1.9.034",
            "ota_sha256_mismatch",
            "ota_size_mismatch: expected=100 actual=101",
            "ota_reparse_point_rejected",
            "ota_kind_rejected: UiBundle",
            "ota_product_rejected: other",
            "ota_platform_mismatch: expected win-x64, got darwin-arm64",
            "ota_pkg_path_rejected",
            "ota_mz_header_invalid",
            "ota_decompress_failed",
        ] {
            assert!(
                !should_fallback_to_uac_after_service_core_ota_error(sec_err),
                "must NOT fall back to UAC on security/integrity error: {sec_err}"
            );
        }
    }

    #[test]
    fn windows_pe64_header_validation_accepts_x64_and_rejects_corrupt_or_wrong_arch() {
        let mut pe = vec![0u8; 256];
        pe[0..2].copy_from_slice(b"MZ");
        pe[60..64].copy_from_slice(&0x80u32.to_le_bytes());
        pe[0x80..0x84].copy_from_slice(b"PE\0\0");
        pe[0x84..0x86].copy_from_slice(&0x8664u16.to_le_bytes());
        assert!(verify_windows_pe64_header(&pe).is_ok());

        // Truncated / non-MZ / invalid e_lfanew / bad PE signature
        assert!(verify_windows_pe64_header(&pe[..16]).is_err());
        let mut bad_mz = pe.clone();
        bad_mz[0] = b'X';
        assert!(verify_windows_pe64_header(&bad_mz).is_err());

        let mut bad_off = pe.clone();
        bad_off[60..64].copy_from_slice(&0x10u32.to_le_bytes());
        assert!(verify_windows_pe64_header(&bad_off).is_err());

        let mut oob_off = pe.clone();
        oob_off[60..64].copy_from_slice(&0x1000u32.to_le_bytes());
        assert!(verify_windows_pe64_header(&oob_off).is_err());

        let mut bad_pe = pe.clone();
        bad_pe[0x80..0x84].copy_from_slice(b"NE\0\0");
        assert!(verify_windows_pe64_header(&bad_pe).is_err());

        // Wrong architectures (x86 0x014c, ARM64 0xaa64)
        let mut x86 = pe.clone();
        x86[0x84..0x86].copy_from_slice(&0x014cu16.to_le_bytes());
        assert!(verify_windows_pe64_header(&x86).is_err());

        let mut arm64 = pe;
        arm64[0x84..0x86].copy_from_slice(&0xaa64u16.to_le_bytes());
        assert!(verify_windows_pe64_header(&arm64).is_err());
    }

    #[test]
    fn copy_host_profile_files_never_copies_plugins_subdir() {
        let base = std::env::temp_dir().join(format!(
            "kuku-win-svc-plugin-iso-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let src = base.join("src");
        let dst = base.join("dst");
        let _ = fs::create_dir_all(src.join("plugins/packages/evil@1.0.0"));
        let _ = fs::write(src.join("plugins/plugins-state.json"), b"{}");
        let _ = fs::write(src.join("plugins/packages/evil@1.0.0/payload.js"), b"bad");
        let _ = fs::write(src.join("host_security.json"), b"{\"ok\":true}");

        copy_host_profile_files(&src, &dst);

        assert!(dst.join("host_security.json").is_file());
        assert!(!dst.join("plugins").exists());
        let _ = fs::remove_dir_all(&base);
    }
}
