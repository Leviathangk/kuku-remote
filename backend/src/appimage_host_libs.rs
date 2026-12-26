//! Self-contained Linux AppImage host-system library resolver & single-shot in-place re-exec.
//!
//! Ubuntu 22.04-built Tauri `.AppImage` bundles include older core OS shared libraries
//! (`libsystemd.so.0` v249, `libselinux.so.1`, `libudev.so.1`, `libdbus-1.so.3`,
//! `libwayland-server.so.0`, etc.) in `$APPDIR/usr/lib`. On newer distros such as Fedora 40–43,
//! Arch, openSUSE Tumbleweed, and Ubuntu 24.04+, `DT_RUNPATH` loads those older libraries into
//! `LM_ID_BASE` at startup, causing subsequent `dlopen("libpipewire-0.3.so.0")`,
//! `dlopen("libei.so.1")`, and `dlopen("libgbm.so.1")` calls against host `/lib64/*` libraries to
//! fail ELF symbol-version checks (`LIBSYSTEMD_25x`, `LIBSELINUX_3.5`, `WAYLAND_SERVER_1.22`).
//!
//! When running inside an AppImage and a host PipeWire/libei/GBM library exists on disk yet fails
//! `dlopen(..., RTLD_NOW)`, this module re-execs `/proc/self/exe` in-place (preserving PID so the
//! AppImage FUSE mount stays alive) with strictly upward-ABI-compatible host core system libraries
//! prepended via `LD_PRELOAD`, then immediately restores `LD_PRELOAD` on re-entry before any
//! threads or child processes (`WebKitWebProcess`, shells, `pkexec`, `wl-copy`) are spawned.

use std::path::{Path, PathBuf};

/// Dependency-ordered core C system libraries with strict monotonic upward ELF symbol versioning.
/// Deliberately excludes GLib/GIO/GTK/WebKit so bundled AppImage WebKit2GTK stays self-consistent.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub const HOST_OVERRIDE_SONAMES: &[&str] = &[
    "libgcc_s.so.1",
    "libcap.so.2",
    "liblz4.so.1",
    "liblzma.so.5",
    "libzstd.so.1",
    "libgpg-error.so.0",
    "libgcrypt.so.20",
    "libpcre2-8.so.0",
    "libselinux.so.1",
    "libblkid.so.1",
    "libmount.so.1",
    "libsystemd.so.0",
    "libudev.so.1",
    "libdbus-1.so.3",
    "libffi.so.8",
    "libelf.so.1",
    "libdw.so.1",
    "libwayland-client.so.0",
    "libwayland-server.so.0",
    "libwayland-cursor.so.0",
    "libwayland-egl.so.1",
];

pub fn is_path_inside_appdir(path: &Path, appdir: Option<&Path>) -> bool {
    let Some(root) = appdir else {
        return false;
    };
    if root.as_os_str().is_empty() {
        return false;
    }
    path.starts_with(root)
}

pub fn select_host_override_lib_paths(
    appdir: Option<&Path>,
    search_dirs: &[&Path],
    sonames: &[&str],
) -> Vec<PathBuf> {
    let mut selected = Vec::new();
    for &soname in sonames {
        for &dir in search_dirs {
            if is_path_inside_appdir(dir, appdir) {
                continue;
            }
            let candidate = dir.join(soname);
            if candidate.is_file() && !selected.contains(&candidate) {
                selected.push(candidate);
                break;
            }
        }
    }
    selected
}

pub fn merge_ld_preload_value(override_paths: &[PathBuf], existing_ld_preload: Option<&str>) -> String {
    let mut parts: Vec<String> = override_paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .collect();
    if let Some(existing) = existing_ld_preload {
        let trimmed = existing.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_owned());
        }
    }
    parts.join(":")
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{HOST_OVERRIDE_SONAMES, is_path_inside_appdir, merge_ld_preload_value, select_host_override_lib_paths};
    use std::ffi::{CStr, CString, c_char, c_int, c_void};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Path;

    const RTLD_NOW: c_int = 0x00002;
    const ENV_REEXEC_MARKER: &str = "KUKU_APPIMAGE_REEXEC";
    const ENV_ORIG_LD_PRELOAD: &str = "KUKU_ORIG_LD_PRELOAD";

    #[link(name = "dl")]
    unsafe extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlclose(handle: *mut c_void) -> c_int;
    }

    fn host_system_lib_dirs() -> &'static [&'static str] {
        #[cfg(target_arch = "x86_64")]
        {
            &[
                "/lib64",
                "/usr/lib64",
                "/lib/x86_64-linux-gnu",
                "/usr/lib/x86_64-linux-gnu",
                "/lib",
                "/usr/lib",
            ]
        }
        #[cfg(target_arch = "aarch64")]
        {
            &[
                "/lib/aarch64-linux-gnu",
                "/usr/lib/aarch64-linux-gnu",
                "/lib64",
                "/usr/lib64",
                "/lib",
                "/usr/lib",
            ]
        }
        #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
        {
            &["/lib64", "/usr/lib64", "/lib", "/usr/lib"]
        }
    }

    fn host_lib_exists(soname: &str, appdir: Option<&Path>, dirs: &[&Path]) -> bool {
        dirs.iter()
            .filter(|dir| !is_path_inside_appdir(dir, appdir))
            .any(|dir| dir.join(soname).is_file())
    }

    fn probe_needs_host_override_reexec(appdir: Option<&Path>, dirs: &[&Path]) -> bool {
        const PROBE_TARGETS: &[(&str, &CStr)] = &[
            ("libpipewire-0.3.so.0", c"libpipewire-0.3.so.0"),
            ("libei.so.1", c"libei.so.1"),
            ("libgbm.so.1", c"libgbm.so.1"),
        ];
        for &(soname, c_soname) in PROBE_TARGETS {
            if !host_lib_exists(soname, appdir, dirs) {
                continue;
            }
            let h = unsafe { dlopen(c_soname.as_ptr(), RTLD_NOW) };
            if h.is_null() {
                return true;
            }
            unsafe {
                let _ = dlclose(h);
            }
        }
        false
    }

    pub fn maybe_reexec_appimage_with_host_system_libs() {
        // Phase A: Post-reexec cleanup before any threads or child processes spawn.
        if std::env::var_os(ENV_REEXEC_MARKER).is_some() {
            let orig_preload = std::env::var(ENV_ORIG_LD_PRELOAD).ok();
            // SAFETY: Called once at the very start of single-threaded `main()`.
            unsafe {
                if let Some(orig) = orig_preload.filter(|s| !s.trim().is_empty()) {
                    std::env::set_var("LD_PRELOAD", orig);
                } else {
                    std::env::remove_var("LD_PRELOAD");
                }
                std::env::remove_var(ENV_ORIG_LD_PRELOAD);
                for key in ["SPA_PLUGIN_DIR", "PIPEWIRE_MODULE_DIR"] {
                    if let Some(val) = std::env::var_os(key)
                        && !Path::new(&val).is_dir()
                    {
                        std::env::remove_var(key);
                    }
                }
            }
            return;
        }

        // Phase B: Only run inside an AppImage runtime.
        let appdir_str = std::env::var("APPDIR")
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        if appdir_str.is_none() && std::env::var_os("APPIMAGE").is_none() {
            return;
        }
        let appdir_path = appdir_str.as_deref().map(Path::new);
        let dir_refs: Vec<&Path> = host_system_lib_dirs().iter().map(Path::new).collect();

        if !probe_needs_host_override_reexec(appdir_path, &dir_refs) {
            return;
        }

        let overrides =
            select_host_override_lib_paths(appdir_path, &dir_refs, HOST_OVERRIDE_SONAMES);
        if overrides.is_empty() {
            return;
        }

        let mut c_args = Vec::new();
        for arg in std::env::args_os() {
            let Ok(cstr) = CString::new(arg.as_bytes()) else {
                return;
            };
            c_args.push(cstr);
        }
        if c_args.is_empty() {
            return;
        }
        let mut argv_ptrs: Vec<*const c_char> = c_args.iter().map(|s| s.as_ptr()).collect();
        argv_ptrs.push(std::ptr::null());

        let orig_preload = std::env::var("LD_PRELOAD").ok();
        let merged = merge_ld_preload_value(&overrides, orig_preload.as_deref());
        if merged.is_empty() {
            return;
        }

        // SAFETY: Called once at the very start of single-threaded `main()`. `execv` replaces
        // the process image in-place without changing PID so AppImage FUSE stays mounted.
        unsafe {
            std::env::set_var(ENV_REEXEC_MARKER, "1");
            if let Some(ref orig) = orig_preload
                && !orig.trim().is_empty()
            {
                std::env::set_var(ENV_ORIG_LD_PRELOAD, orig);
            }
            std::env::set_var("LD_PRELOAD", &merged);
            let _ = libc::execv(c"/proc/self/exe".as_ptr(), argv_ptrs.as_ptr());

            // Fallback if `execv` unexpectedly fails: restore environment and continue.
            if let Some(ref orig) = orig_preload
                && !orig.trim().is_empty()
            {
                std::env::set_var("LD_PRELOAD", orig);
            } else {
                std::env::remove_var("LD_PRELOAD");
            }
            std::env::remove_var(ENV_ORIG_LD_PRELOAD);
            std::env::remove_var(ENV_REEXEC_MARKER);
        }
    }
}

#[cfg(target_os = "linux")]
pub use imp::maybe_reexec_appimage_with_host_system_libs;

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn select_host_override_lib_paths_skips_appdir_and_preserves_dependency_order() {
        let root = std::env::temp_dir().join(format!(
            "kuku-appimage-host-libs-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        let appdir = root.join("mount_appimage");
        let app_lib = appdir.join("usr/lib");
        let host_lib64 = root.join("lib64");
        let host_usr_lib64 = root.join("usr/lib64");
        fs::create_dir_all(&app_lib).unwrap();
        fs::create_dir_all(&host_lib64).unwrap();
        fs::create_dir_all(&host_usr_lib64).unwrap();

        fs::write(app_lib.join("libsystemd.so.0"), b"old-appimage").unwrap();
        fs::write(host_lib64.join("libsystemd.so.0"), b"host-new").unwrap();
        fs::write(host_usr_lib64.join("libsystemd.so.0"), b"host-dup").unwrap();
        fs::write(host_usr_lib64.join("libselinux.so.1"), b"host-selinux").unwrap();
        fs::write(host_lib64.join("libwayland-server.so.0"), b"host-wl").unwrap();

        let search = [app_lib.as_path(), host_lib64.as_path(), host_usr_lib64.as_path()];
        let picked = select_host_override_lib_paths(
            Some(appdir.as_path()),
            &search,
            &["libselinux.so.1", "libsystemd.so.0", "libmissing.so.0", "libwayland-server.so.0"],
        );
        assert_eq!(
            picked,
            vec![
                host_usr_lib64.join("libselinux.so.1"),
                host_lib64.join("libsystemd.so.0"),
                host_lib64.join("libwayland-server.so.0"),
            ]
        );
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn merge_ld_preload_value_joins_overrides_and_preserves_existing() {
        let paths = vec![
            PathBuf::from("/lib64/libselinux.so.1"),
            PathBuf::from("/lib64/libsystemd.so.0"),
        ];
        assert_eq!(
            merge_ld_preload_value(&paths, None),
            "/lib64/libselinux.so.1:/lib64/libsystemd.so.0"
        );
        assert_eq!(
            merge_ld_preload_value(&paths, Some("   ")),
            "/lib64/libselinux.so.1:/lib64/libsystemd.so.0"
        );
        assert_eq!(
            merge_ld_preload_value(&paths, Some("/opt/custom/preload.so")),
            "/lib64/libselinux.so.1:/lib64/libsystemd.so.0:/opt/custom/preload.so"
        );
    }
}
