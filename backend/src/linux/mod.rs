//! Modular Linux desktop capture, Wayland Portal + PipeWire + EIS input, DRM/KMS + EGL detile,
//! and privileged Root Helper IPC stack (`docs/24`).

pub mod audio_capture;
pub mod drm_capture;
pub mod drm_uapi;
pub mod egl_detile;
pub mod helper_ipc;
pub mod pipewire_capture;
pub mod pipewire_dl;
pub mod portal_dbus;
pub mod portal_input;
pub mod portal_token_store;
pub mod privacy_curtain;

#[cfg(target_os = "linux")]
pub(crate) mod sys_dl {
    use std::ffi::{CStr, c_char, c_int, c_void};

    pub const RTLD_LAZY: c_int = 0x00001;
    pub const RTLD_NOW: c_int = 0x00002;

    #[link(name = "dl")]
    unsafe extern "C" {
        pub fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        pub fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        pub fn dlerror() -> *mut c_char;
    }

    pub unsafe fn last_dlerror() -> Option<String> {
        let ptr = unsafe { dlerror() };
        if ptr.is_null() {
            None
        } else {
            let s = unsafe { CStr::from_ptr(ptr) }
                .to_string_lossy()
                .trim()
                .to_owned();
            if s.is_empty() { None } else { Some(s) }
        }
    }

    pub unsafe fn open_any_with_errors(candidates: &[&CStr]) -> Result<*mut c_void, String> {
        let mut errors: Vec<String> = Vec::new();
        for &cand in candidates {
            let _ = unsafe { dlerror() };
            let h = unsafe { dlopen(cand.as_ptr(), RTLD_NOW) };
            if !h.is_null() {
                return Ok(h);
            }
            let err_now = unsafe { last_dlerror() };
            let _ = unsafe { dlerror() };
            let h_lazy = unsafe { dlopen(cand.as_ptr(), RTLD_LAZY) };
            if !h_lazy.is_null() {
                return Ok(h_lazy);
            }
            let err_lazy = unsafe { last_dlerror() };
            let detail = err_lazy
                .or(err_now)
                .unwrap_or_else(|| "unknown dlopen error".to_owned());
            errors.push(format!("{}: {detail}", cand.to_string_lossy()));
        }
        Err(errors.join("; "))
    }

    pub unsafe fn open_any(candidates: &[&CStr]) -> *mut c_void {
        unsafe { open_any_with_errors(candidates) }.unwrap_or(std::ptr::null_mut())
    }

    pub unsafe fn load_sym_with_error<T: Copy>(
        handle: *mut c_void,
        sym: &CStr,
    ) -> Result<T, String> {
        if handle.is_null() {
            return Err(format!("null dlopen handle for {}", sym.to_string_lossy()));
        }
        let _ = unsafe { dlerror() };
        let raw = unsafe { dlsym(handle, sym.as_ptr()) };
        if raw.is_null() {
            let detail =
                unsafe { last_dlerror() }.unwrap_or_else(|| "symbol not found".to_owned());
            Err(format!("dlsym({}): {detail}", sym.to_string_lossy()))
        } else {
            Ok(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&raw) })
        }
    }

    pub unsafe fn load_sym<T: Copy>(handle: *mut c_void, sym: &CStr) -> Option<T> {
        if handle.is_null() {
            return None;
        }
        let raw = unsafe { dlsym(handle, sym.as_ptr()) };
        if raw.is_null() {
            None
        } else {
            Some(unsafe { std::mem::transmute_copy::<*mut c_void, T>(&raw) })
        }
    }
}
