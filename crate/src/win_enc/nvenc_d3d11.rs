//! Windows Tier-1 In-Process `dlopen` Direct3D 11 NVIDIA NVENC Encoder (`docs/37` W1).
//!
//! Dynamically loads the system `nvEncodeAPI64.dll` at runtime (zero C/SDK build dependencies,
//! zero current-directory DLL hijack risk via `LOAD_LIBRARY_SEARCH_SYSTEM32` with Win7
//! `GetSystemDirectoryW` fallback, and zero missing-DLL dialogs via `SetThreadErrorMode`).
//!
//! Uses `NV_ENC_DEVICE_TYPE_DIRECTX` + `NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX` with a 2-slot
//! `ID3D11Texture2D` NV12 staging/default ring so WDDM GeForce / Quadro / Tesla P4 / VDD GPUs
//! encode H.264/HEVC natively even when Media Foundation NVIDIA MFTs are absent.

use std::collections::HashMap;
use std::ffi::{CStr, c_int, c_void};
use std::mem::ManuallyDrop;
use std::ptr;
use std::sync::{Mutex, OnceLock};

use kuku_proto::VideoFrameCodec;
use windows::core::{Interface, PCSTR, PCWSTR, w};
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_UNKNOWN;
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
    D3D11_CPU_ACCESS_WRITE, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
    D3D11_MAP_WRITE, D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
    D3D11_VIDEO_PROCESSOR_COLOR_SPACE, D3D11_VIDEO_PROCESSOR_CONTENT_DESC,
    D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC, D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0,
    D3D11_VIDEO_PROCESSOR_STREAM, D3D11_TEX2D_VPIV, D3D11_TEX2D_VPOV,
    D3D11_VIDEO_USAGE_OPTIMAL_SPEED, D3D11_VPIV_DIMENSION_TEXTURE2D,
    D3D11_VPOV_DIMENSION_TEXTURE2D, ID3D11Device, ID3D11DeviceContext, ID3D11Multithread,
    ID3D11Texture2D, ID3D11VideoContext, ID3D11VideoDevice, ID3D11VideoProcessor,
    ID3D11VideoProcessorEnumerator, ID3D11VideoProcessorInputView,
    ID3D11VideoProcessorOutputView,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_SAMPLE_DESC};
use windows::Win32::System::Diagnostics::Debug::{
    SEM_FAILCRITICALERRORS, SEM_NOOPENFILEERRORBOX, SetThreadErrorMode, THREAD_ERROR_MODE,
};
use windows::Win32::System::LibraryLoader::{
    GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW, LoadLibraryW,
};
use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

use crate::nvenc_abi::{
    FnNvEncodeApiCreateInstance, FnNvEncodeApiGetMaxSupportedVersion, Guid,
    NV_ENC_BUFFER_FORMAT_NV12, NV_ENC_CAPS_HEIGHT_MAX, NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE,
    NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE, NV_ENC_CAPS_WIDTH_MAX, NV_ENC_CODEC_AV1_GUID,
    NV_ENC_CODEC_H264_GUID, NV_ENC_CODEC_HEVC_GUID, NV_ENC_DEVICE_TYPE_DIRECTX,
    NV_ENC_ERR_INVALID_PARAM, NV_ENC_ERR_NEED_MORE_INPUT, NV_ENC_ERR_UNSUPPORTED_PARAM,
    NV_ENC_INPUT_IMAGE, NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX, NV_ENC_PIC_FLAG_FORCEIDR,
    NV_ENC_PIC_FLAG_OUTPUT_SPSPPS, NV_ENC_PIC_STRUCT_FRAME, NV_ENC_PIC_TYPE_I, NV_ENC_PIC_TYPE_IDR,
    NV_ENC_PRESET_LOW_LATENCY_HP_GUID, NV_ENC_PRESET_P1_GUID, NV_ENC_RECONFIG_FLAG_FORCE_IDR,
    NV_ENC_RECONFIG_FLAG_RESET_ENCODER, NV_ENC_SUCCESS, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
    NV_ENC_TUNING_INFO_UNDEFINED, NvEncCapsParam, NvEncConfig, NvEncCreateBitstreamBuffer,
    NvEncInitializeParams, NvEncLockBitstream, NvEncMapInputResource,
    NvEncOpenEncodeSessionExParams, NvEncPicParams, NvEncPresetConfig, NvEncReconfigureParams,
    NvEncRegisterResource, NvEncodeApiFunctionList, NvencApiProfile,
    apply_nvenc_rc_and_codec_params_ex, is_session_limit_error, nvenc_status_name,
    select_nvenc_realtime_preset_for_effort,
};

use super::dxgi_adapters::{enumerate_hardware_adapters, find_dxgi_adapter_by_luid};
use super::{
    HostVideoEncoderBackendPref, VENDOR_ID_NVIDIA, WinAdapterCandidate,
    active_win_encoder_preference,
};

const NVENC_RING_SLOTS: usize = 2;

#[derive(Clone, Debug)]
pub(crate) enum NvencInitError {
    Permanent(String),
    SessionLimit(String),
}

struct ThreadErrorModeGuard {
    prev: THREAD_ERROR_MODE,
    active: bool,
}

impl ThreadErrorModeGuard {
    fn suppress_dll_dialogs() -> Self {
        let mut prev = THREAD_ERROR_MODE(0);
        let active = unsafe {
            SetThreadErrorMode(
                SEM_FAILCRITICALERRORS | SEM_NOOPENFILEERRORBOX,
                Some(&mut prev),
            )
            .is_ok()
        };
        Self { prev, active }
    }
}

impl Drop for ThreadErrorModeGuard {
    fn drop(&mut self) {
        if self.active {
            unsafe {
                let _ = SetThreadErrorMode(self.prev, None);
            }
        }
    }
}

struct WinNvencModule {
    _module: HMODULE,
    create_instance: FnNvEncodeApiCreateInstance,
    max_ver_raw: u32,
    preferred_profile: NvencApiProfile,
}

// SAFETY: `_module` is kept loaded for process lifetime (`OnceLock`) and `create_instance` is an
// immutable exported DLL entry point serialized by `nvenc_loader_lock()`.
unsafe impl Send for WinNvencModule {}
// SAFETY: Same as `Send`.
unsafe impl Sync for WinNvencModule {}

#[derive(Clone, Copy)]
struct WinNvencLibrary {
    profile: NvencApiProfile,
    fn_list: NvEncodeApiFunctionList,
}

// SAFETY: `fn_list` holds immutable driver function pointers from the process-lifetime DLL.
unsafe impl Send for WinNvencLibrary {}
// SAFETY: Same as `Send`.
unsafe impl Sync for WinNvencLibrary {}

fn nvenc_loader_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn load_system_nvenc_module() -> Result<HMODULE, String> {
    let _err_guard = ThreadErrorModeGuard::suppress_dll_dialogs();
    #[cfg(target_pointer_width = "64")]
    let dll_name_w = w!("nvEncodeAPI64.dll");
    #[cfg(target_pointer_width = "32")]
    let dll_name_w = w!("nvEncodeAPI.dll");
    #[cfg(target_pointer_width = "64")]
    let dll_name_str = "nvEncodeAPI64.dll";
    #[cfg(target_pointer_width = "32")]
    let dll_name_str = "nvEncodeAPI.dll";

    // Primary path: explicit System32 search (immune to working-directory DLL hijacking).
    if let Ok(hmod) = unsafe { LoadLibraryExW(dll_name_w, None, LOAD_LIBRARY_SEARCH_SYSTEM32) }
        && !hmod.is_invalid()
    {
        return Ok(hmod);
    }

    // Fallback for unpatched Windows 7 SP1 lacking `LOAD_LIBRARY_SEARCH_SYSTEM32`:
    // construct absolute `<System32>\nvEncodeAPI64.dll` path (still never searches CWD).
    let mut sys_dir = vec![0u16; 260];
    let len = unsafe { GetSystemDirectoryW(Some(&mut sys_dir)) } as usize;
    if len == 0 || len >= sys_dir.len() {
        return Err(format!("{dll_name_str} not found in System32"));
    }
    sys_dir.truncate(len);
    if !sys_dir.ends_with(&[b'\\' as u16]) {
        sys_dir.push(b'\\' as u16);
    }
    sys_dir.extend(dll_name_str.encode_utf16());
    sys_dir.push(0);
    unsafe { LoadLibraryW(PCWSTR(sys_dir.as_ptr())) }
        .map_err(|e| format!("{dll_name_str} unavailable: {e}"))
}

fn load_nvenc_module() -> Result<&'static WinNvencModule, String> {
    static MOD: OnceLock<Result<WinNvencModule, String>> = OnceLock::new();
    MOD.get_or_init(|| {
        let hmod = load_system_nvenc_module()?;
        let (get_max_ver, create_instance): (
            FnNvEncodeApiGetMaxSupportedVersion,
            FnNvEncodeApiCreateInstance,
        ) = unsafe {
            let p_ver = GetProcAddress(
                hmod,
                PCSTR(c"NvEncodeAPIGetMaxSupportedVersion".as_ptr().cast()),
            )
            .ok_or_else(|| "missing NvEncodeAPIGetMaxSupportedVersion".to_owned())?;
            let p_create = GetProcAddress(
                hmod,
                PCSTR(c"NvEncodeAPICreateInstance".as_ptr().cast()),
            )
            .ok_or_else(|| "missing NvEncodeAPICreateInstance".to_owned())?;
            (
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    FnNvEncodeApiGetMaxSupportedVersion,
                >(p_ver),
                std::mem::transmute::<
                    unsafe extern "system" fn() -> isize,
                    FnNvEncodeApiCreateInstance,
                >(p_create),
            )
        };

        let mut max_ver_raw: u32 = 0;
        let st_ver = unsafe { get_max_ver(&mut max_ver_raw) };
        if st_ver != NV_ENC_SUCCESS {
            return Err(format!(
                "NvEncodeAPIGetMaxSupportedVersion failed: {} ({st_ver})",
                nvenc_status_name(st_ver)
            ));
        }
        let preferred_profile = NvencApiProfile::negotiate(max_ver_raw).ok_or_else(|| {
            format!(
                "installed NVENC driver API {}.{} (0x{max_ver_raw:x}) is older than required 11.1",
                max_ver_raw >> 4,
                max_ver_raw & 0x0f
            )
        })?;

        Ok(WinNvencModule {
            _module: hmod,
            create_instance,
            max_ver_raw,
            preferred_profile,
        })
    })
    .as_ref()
    .map_err(|e| e.clone())
}

fn create_nvenc_fn_list(
    module: &WinNvencModule,
    profile: NvencApiProfile,
) -> Result<WinNvencLibrary, String> {
    let mut fn_list = NvEncodeApiFunctionList {
        version: profile.function_list_ver(),
        ..Default::default()
    };
    let inst_st = unsafe { (module.create_instance)(&mut fn_list) };
    if inst_st != NV_ENC_SUCCESS {
        return Err(format!(
            "NvEncodeAPICreateInstance(v{}, max_ver=v{}.{} [0x{:x}]) failed: {} ({inst_st})",
            profile.label(),
            module.max_ver_raw >> 4,
            module.max_ver_raw & 0x0f,
            module.max_ver_raw,
            nvenc_status_name(inst_st)
        ));
    }

    // Ensure every core entry point used by the D3D11 session is present.
    if fn_list.nv_enc_open_encode_session_ex.is_none()
        || fn_list.nv_enc_get_encode_guid_count.is_none()
        || fn_list.nv_enc_get_encode_guids.is_none()
        || fn_list.nv_enc_initialize_encoder.is_none()
        || fn_list.nv_enc_create_bitstream_buffer.is_none()
        || fn_list.nv_enc_destroy_bitstream_buffer.is_none()
        || fn_list.nv_enc_register_resource.is_none()
        || fn_list.nv_enc_unregister_resource.is_none()
        || fn_list.nv_enc_map_input_resource.is_none()
        || fn_list.nv_enc_unmap_input_resource.is_none()
        || fn_list.nv_enc_encode_picture.is_none()
        || fn_list.nv_enc_lock_bitstream.is_none()
        || fn_list.nv_enc_unlock_bitstream.is_none()
        || fn_list.nv_enc_destroy_encoder.is_none()
    {
        return Err("nvEncodeAPI function list is missing required D3D11 entry points".into());
    }

    Ok(WinNvencLibrary { profile, fn_list })
}

fn create_d3d11_device_for_luid(luid: u64) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    let adapter = find_dxgi_adapter_by_luid(luid)
        .ok_or_else(|| format!("DXGI adapter LUID 0x{luid:x} not found"))?;
    let flags = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let mut dev_opt: Option<ID3D11Device> = None;
    let mut ctx_opt: Option<ID3D11DeviceContext> = None;
    unsafe {
        D3D11CreateDevice(
            Some(&adapter),
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            flags,
            None,
            D3D11_SDK_VERSION,
            Some(&mut dev_opt),
            None,
            Some(&mut ctx_opt),
        )
        .map_err(|e| format!("D3D11CreateDevice(luid=0x{luid:x}) failed: {e}"))?;
    }
    let dev = dev_opt.ok_or_else(|| "D3D11CreateDevice returned null device".to_owned())?;
    let ctx = ctx_opt.ok_or_else(|| "D3D11CreateDevice returned null context".to_owned())?;
    if let Ok(mt) = dev.cast::<ID3D11Multithread>() {
        unsafe {
            let _ = mt.SetMultithreadProtected(true);
        }
    }
    Ok((dev, ctx))
}

fn shared_d3d11_device_pool() -> &'static Mutex<HashMap<u64, (ID3D11Device, ID3D11DeviceContext)>> {
    static POOL: OnceLock<Mutex<HashMap<u64, (ID3D11Device, ID3D11DeviceContext)>>> =
        OnceLock::new();
    POOL.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Acquires a shared thread-safe `ID3D11Device` + `ID3D11DeviceContext` for `luid` so
/// `DualYuv444H264Encoder`, concurrent streams, and DXGI/WGC capture share one GPU device (`docs/37` W3.3).
/// Automatically evicts and recreates the device if a TDR / `DXGI_ERROR_DEVICE_REMOVED` occurred.
pub fn acquire_shared_d3d11_device_for_luid(
    luid: u64,
) -> Result<(ID3D11Device, ID3D11DeviceContext), String> {
    if let Ok(mut pool) = shared_d3d11_device_pool().lock()
        && let Some((dev, ctx)) = pool.get(&luid)
    {
        if unsafe { dev.GetDeviceRemovedReason() }.is_ok() {
            return Ok((dev.clone(), ctx.clone()));
        }
        pool.remove(&luid);
    }
    let created = create_d3d11_device_for_luid(luid)?;
    if let Ok(mut pool) = shared_d3d11_device_pool().lock() {
        pool.insert(luid, created.clone());
    }
    Ok(created)
}

/// Evicts the cached shared `ID3D11Device` for `luid` after a device-removed/TDR failure.
pub fn evict_shared_d3d11_device_for_luid(luid: u64) {
    if let Ok(mut pool) = shared_d3d11_device_pool().lock() {
        pool.remove(&luid);
    }
}

/// Returns the top-ranked NVIDIA hardware adapter `LUID` according to the active Windows
/// encoder preference (`docs/37`), enabling WGC capture to initialize on the exact same shared
/// `ID3D11Device` as NVENC for 0-CPU-readback encoding.
pub fn preferred_nvenc_adapter_luid() -> Option<u64> {
    let pref = active_win_encoder_preference();
    if matches!(
        pref.backend,
        HostVideoEncoderBackendPref::Mft | HostVideoEncoderBackendPref::Software
    ) {
        return None;
    }
    let adapters = enumerate_hardware_adapters();
    let order = super::select_win_nvenc_adapter_order(&adapters, &pref);
    order.first().and_then(|&idx| adapters.get(idx)).map(|a| a.luid)
}

struct RecycledGpuTexEntry {
    texture: ID3D11Texture2D,
    device_ptr: usize,
    width: u32,
    height: u32,
}

fn gpu_bgra_tex_pool() -> &'static Mutex<Vec<RecycledGpuTexEntry>> {
    static POOL: OnceLock<Mutex<Vec<RecycledGpuTexEntry>>> = OnceLock::new();
    POOL.get_or_init(|| Mutex::new(Vec::new()))
}

struct SharedD3d11BgraInner {
    texture: Option<ID3D11Texture2D>,
    device_ptr: usize,
    width: u32,
    height: u32,
}

// SAFETY: D3D11 devices in `shared_d3d11_device_pool` enable `ID3D11Multithread::SetMultithreadProtected(true)`
// and `ID3D11Texture2D` is a COM object with atomic refcounting.
unsafe impl Send for SharedD3d11BgraInner {}
// SAFETY: Same as `Send`.
unsafe impl Sync for SharedD3d11BgraInner {}

impl Drop for SharedD3d11BgraInner {
    fn drop(&mut self) {
        if let Some(tex) = self.texture.take()
            && let Ok(mut pool) = gpu_bgra_tex_pool().lock()
            && pool.len() < 3
        {
            pool.retain(|e| e.device_ptr == self.device_ptr && e.width == self.width && e.height == self.height);
            pool.push(RecycledGpuTexEntry {
                texture: tex,
                device_ptr: self.device_ptr,
                width: self.width,
                height: self.height,
            });
        }
    }
}

/// Ref-counted pooled GPU-resident `DXGI_FORMAT_B8G8R8A8_UNORM` texture (`D3D11_USAGE_DEFAULT`)
/// passed from Windows DXGI/WGC capture directly into `WinD3d11NvencEncoder::encode_d3d11_bgra_texture`
/// with zero CPU staging readback (`docs/37` W3.3 / `#96`).
#[derive(Clone)]
pub struct SharedD3d11BgraTexture {
    inner: std::sync::Arc<SharedD3d11BgraInner>,
}

impl SharedD3d11BgraTexture {
    /// Acquires a pooled default-usage BGRA `ID3D11Texture2D` on `device`, creating a new one
    /// only if the bounded 3-slot pool is empty or dimensions changed.
    pub fn acquire_or_create(
        device: &ID3D11Device,
        width: u32,
        height: u32,
    ) -> Result<Self, String> {
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        let device_ptr = device.as_raw() as usize;
        if let Ok(mut pool) = gpu_bgra_tex_pool().lock()
            && let Some(pos) = pool.iter().position(|e| {
                e.device_ptr == device_ptr && e.width == width && e.height == height
            })
        {
            let entry = pool.swap_remove(pos);
            return Ok(Self {
                inner: std::sync::Arc::new(SharedD3d11BgraInner {
                    texture: Some(entry.texture),
                    device_ptr,
                    width,
                    height,
                }),
            });
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex_opt: Option<ID3D11Texture2D> = None;
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut tex_opt))
                .map_err(|e| format!("CreateTexture2D(shared BGRA {width}x{height}) failed: {e}"))?;
        }
        let texture = tex_opt.ok_or_else(|| "CreateTexture2D(shared BGRA) returned null".to_owned())?;
        Ok(Self {
            inner: std::sync::Arc::new(SharedD3d11BgraInner {
                texture: Some(texture),
                device_ptr,
                width,
                height,
            }),
        })
    }

    #[inline]
    pub fn texture(&self) -> &ID3D11Texture2D {
        self.inner
            .texture
            .as_ref()
            .expect("SharedD3d11BgraTexture live until Drop")
    }

    #[inline]
    pub fn device_ptr(&self) -> usize {
        self.inner.device_ptr
    }

    #[inline]
    pub fn width(&self) -> u32 {
        self.inner.width
    }

    #[inline]
    pub fn height(&self) -> u32 {
        self.inner.height
    }
}

/// Clears any pooled GPU BGRA textures (called when idle or on device reset).
pub fn clear_gpu_bgra_tex_pool() {
    if let Ok(mut pool) = gpu_bgra_tex_pool().lock() {
        pool.clear();
    }
}

/// Opens a D3D11 NVENC session while holding `nvenc_loader_lock()`, automatically retrying with
/// a fresh `NvEncodeAPICreateInstance` and downgrading `V12_0 -> V11_1` if the adapter's UMD
/// rejects v12.0 with `NV_ENC_ERR_INVALID_VERSION (15)` (e.g. older Pascal TITAN X drivers or
/// in-process DLL version clobber).
fn open_nvenc_dx11_session_with_fallback(
    module: &WinNvencModule,
    device: &ID3D11Device,
    required_codec: Option<VideoFrameCodec>,
) -> Result<(WinNvencLibrary, *mut c_void), NvencInitError> {
    let _guard = nvenc_loader_lock()
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut candidates = Vec::with_capacity(3);
    candidates.push(module.preferred_profile);
    if module.preferred_profile == NvencApiProfile::V12_0 {
        candidates.push(NvencApiProfile::V12_0);
        candidates.push(NvencApiProfile::V11_1);
    }

    let mut last_err = NvencInitError::Permanent("no NVENC API profile candidates".to_owned());
    let mut saw_invalid_version = false;
    for (attempt_idx, profile) in candidates.into_iter().enumerate() {
        if let Some(codec) = required_codec
            && codec_to_nvenc_guid(codec, profile).is_none()
        {
            if !saw_invalid_version {
                last_err = NvencInitError::Permanent(format!(
                    "Windows D3D11 NVENC v{} does not support codec {codec:?} (max_ver=v{}.{} [0x{:x}])",
                    profile.label(),
                    module.max_ver_raw >> 4,
                    module.max_ver_raw & 0x0f,
                    module.max_ver_raw
                ));
            }
            continue;
        }
        let lib = match create_nvenc_fn_list(module, profile) {
            Ok(l) => l,
            Err(e) => {
                last_err = NvencInitError::Permanent(e);
                continue;
            }
        };
        let open_ex = match lib.fn_list.nv_enc_open_encode_session_ex {
            Some(f) => f,
            None => {
                last_err = NvencInitError::Permanent("missing nvEncOpenEncodeSessionEx".to_owned());
                continue;
            }
        };
        let mut params = NvEncOpenEncodeSessionExParams {
            version: lib.profile.open_session_ex_ver(),
            device_type: NV_ENC_DEVICE_TYPE_DIRECTX,
            device: device.as_raw(),
            api_version: lib.profile.api_version(),
            ..Default::default()
        };
        let mut encoder: *mut c_void = ptr::null_mut();
        let st = unsafe { open_ex(&mut params, &mut encoder) };
        if st == NV_ENC_SUCCESS && !encoder.is_null() {
            if attempt_idx > 0 {
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Info,
                    "video.encoder",
                    &format!(
                        "windows NVENC session opened via fallback profile=v{} (max_ver=v{}.{} [0x{:x}])",
                        profile.label(),
                        module.max_ver_raw >> 4,
                        module.max_ver_raw & 0x0f,
                        module.max_ver_raw
                    ),
                );
            }
            return Ok((lib, encoder));
        }
        let msg = format!(
            "nvEncOpenEncodeSessionEx(DIRECTX, v{}, max_ver=v{}.{} [0x{:x}]) failed: {} ({st})",
            lib.profile.label(),
            module.max_ver_raw >> 4,
            module.max_ver_raw & 0x0f,
            module.max_ver_raw,
            nvenc_status_name(st)
        );
        if st == crate::nvenc_abi::NV_ENC_ERR_INVALID_VERSION {
            saw_invalid_version = true;
            last_err = NvencInitError::Permanent(msg);
            continue;
        }
        return Err(if is_session_limit_error(st) {
            NvencInitError::SessionLimit(msg)
        } else {
            NvencInitError::Permanent(msg)
        });
    }
    Err(last_err)
}

fn nvenc_last_error(lib: &WinNvencLibrary, encoder: *mut c_void) -> String {
    if encoder.is_null() {
        return String::new();
    }
    let Some(get_err) = lib.fn_list.nv_enc_get_last_error_string else {
        return String::new();
    };
    let ptr = unsafe { get_err(encoder) };
    if ptr.is_null() {
        return String::new();
    }
    let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
    let trimmed = s.trim();
    if trimmed.is_empty() {
        String::new()
    } else {
        format!("driver=\"{trimmed}\"")
    }
}

fn destroy_nvenc_session(lib: &WinNvencLibrary, encoder: *mut c_void) {
    if !encoder.is_null()
        && let Some(destroy_fn) = lib.fn_list.nv_enc_destroy_encoder
    {
        unsafe {
            let _ = destroy_fn(encoder);
        }
    }
}

fn query_supported_encode_guids(lib: &WinNvencLibrary, encoder: *mut c_void) -> Vec<Guid> {
    let (Some(get_cnt), Some(get_guids)) = (
        lib.fn_list.nv_enc_get_encode_guid_count,
        lib.fn_list.nv_enc_get_encode_guids,
    ) else {
        return Vec::new();
    };
    let mut count: u32 = 0;
    if unsafe { get_cnt(encoder, &mut count) } != NV_ENC_SUCCESS || count == 0 {
        return Vec::new();
    }
    let cap = (count as usize).min(32);
    let mut guids = vec![
        Guid {
            data1: 0,
            data2: 0,
            data3: 0,
            data4: [0; 8],
        };
        cap
    ];
    let mut actual: u32 = 0;
    if unsafe { get_guids(encoder, guids.as_mut_ptr(), cap as u32, &mut actual) } != NV_ENC_SUCCESS
    {
        return Vec::new();
    }
    guids.truncate((actual as usize).min(cap));
    guids
}

fn query_cap(
    lib: &WinNvencLibrary,
    encoder: *mut c_void,
    codec_guid: Guid,
    cap_id: u32,
) -> Option<c_int> {
    let get_caps = lib.fn_list.nv_enc_get_encode_caps?;
    let mut param = NvEncCapsParam {
        version: lib.profile.caps_param_ver(),
        caps_to_query: cap_id,
        ..Default::default()
    };
    let mut val: c_int = 0;
    let st = unsafe { get_caps(encoder, codec_guid, &mut param, &mut val) };
    (st == NV_ENC_SUCCESS).then_some(val)
}

fn codec_to_nvenc_guid(codec: VideoFrameCodec, profile: NvencApiProfile) -> Option<Guid> {
    match codec {
        VideoFrameCodec::H264AnnexB => Some(NV_ENC_CODEC_H264_GUID),
        VideoFrameCodec::HevcAnnexB => Some(NV_ENC_CODEC_HEVC_GUID),
        VideoFrameCodec::Av1 if profile == NvencApiProfile::V12_0 => Some(NV_ENC_CODEC_AV1_GUID),
        _ => None,
    }
}

fn codec_label(codec: VideoFrameCodec) -> &'static str {
    match codec {
        VideoFrameCodec::H264AnnexB => "h264",
        VideoFrameCodec::HevcAnnexB => "hevc",
        VideoFrameCodec::Av1 => "av1",
        VideoFrameCodec::Vp9 => "vp9",
        _ => "unknown",
    }
}

fn probe_cache_store() -> &'static Mutex<HashMap<u64, Vec<VideoFrameCodec>>> {
    static CACHE: OnceLock<Mutex<HashMap<u64, Vec<VideoFrameCodec>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Probes H.264/HEVC NVENC support on a single NVIDIA DXGI adapter on an isolated worker thread
/// so the caller thread's COM apartment is never touched.
pub(crate) fn probe_nvenc_codecs_for_adapter(luid: u64) -> Vec<VideoFrameCodec> {
    if let Ok(cache) = probe_cache_store().lock()
        && let Some(cached) = cache.get(&luid)
    {
        return cached.clone();
    }

    let codecs = std::thread::Builder::new()
        .name("kuku-nvenc-probe".into())
        .spawn(move || {
            let Ok(module) = load_nvenc_module() else {
                return Vec::new();
            };
            let Ok((dev, _ctx)) = create_d3d11_device_for_luid(luid) else {
                return Vec::new();
            };
            let Ok((lib, enc)) = open_nvenc_dx11_session_with_fallback(module, &dev, None) else {
                return Vec::new();
            };
            let guids = query_supported_encode_guids(&lib, enc);
            destroy_nvenc_session(&lib, enc);
            // `_ctx` and `dev` drop only after `destroy_nvenc_session`.
            let mut out = Vec::with_capacity(3);
            if lib.profile == NvencApiProfile::V12_0 && guids.contains(&NV_ENC_CODEC_AV1_GUID) {
                out.push(VideoFrameCodec::Av1);
            }
            if guids.contains(&NV_ENC_CODEC_HEVC_GUID) {
                out.push(VideoFrameCodec::HevcAnnexB);
            }
            if guids.contains(&NV_ENC_CODEC_H264_GUID) {
                out.push(VideoFrameCodec::H264AnnexB);
            }
            out
        })
        .ok()
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if let Ok(mut cache) = probe_cache_store().lock() {
        cache.insert(luid, codecs.clone());
    }
    codecs
}

pub(crate) fn probe_nvenc_codec_labels_for_adapter(luid: u64) -> Vec<String> {
    probe_nvenc_codecs_for_adapter(luid)
        .into_iter()
        .map(|c| codec_label(c).to_owned())
        .collect()
}

/// Returns the union of NVENC-supported wire codecs (`HevcAnnexB`, `H264AnnexB`) across all
/// NVIDIA DXGI adapters (empty if preference forces `Software` or `Mft`).
pub(crate) fn probe_nvenc_supported_wire_codecs() -> Vec<VideoFrameCodec> {
    let pref = active_win_encoder_preference();
    if matches!(
        pref.backend,
        HostVideoEncoderBackendPref::Software | HostVideoEncoderBackendPref::Mft
    ) {
        return Vec::new();
    }
    let adapters = enumerate_hardware_adapters();
    let mut has_av1 = false;
    let mut has_hevc = false;
    let mut has_h264 = false;
    for ad in adapters {
        if ad.fingerprint.vendor_id != VENDOR_ID_NVIDIA {
            continue;
        }
        let supported = probe_nvenc_codecs_for_adapter(ad.luid);
        has_av1 |= supported.contains(&VideoFrameCodec::Av1);
        has_hevc |= supported.contains(&VideoFrameCodec::HevcAnnexB);
        has_h264 |= supported.contains(&VideoFrameCodec::H264AnnexB);
    }
    let mut out = Vec::with_capacity(3);
    if has_av1 {
        out.push(VideoFrameCodec::Av1);
    }
    if has_hevc {
        out.push(VideoFrameCodec::HevcAnnexB);
    }
    if has_h264 {
        out.push(VideoFrameCodec::H264AnnexB);
    }
    out
}

struct InitSessionGuard {
    lib: Option<WinNvencLibrary>,
    encoder: *mut c_void,
    armed: bool,
}

impl Drop for InitSessionGuard {
    fn drop(&mut self) {
        if self.armed
            && !self.encoder.is_null()
            && let Some(ref lib) = self.lib
        {
            destroy_nvenc_session(lib, self.encoder);
        }
    }
}

struct StagingMapGuard<'a> {
    ctx: &'a ID3D11DeviceContext,
    tex: &'a ID3D11Texture2D,
    mapped: bool,
}

impl Drop for StagingMapGuard<'_> {
    fn drop(&mut self) {
        if self.mapped {
            unsafe {
                self.ctx.Unmap(self.tex, 0);
            }
        }
    }
}

struct MappedInputGuard<'a> {
    lib: &'a WinNvencLibrary,
    encoder: *mut c_void,
    mapped: *mut c_void,
}

impl Drop for MappedInputGuard<'_> {
    fn drop(&mut self) {
        if !self.mapped.is_null()
            && let Some(unmap) = self.lib.fn_list.nv_enc_unmap_input_resource
        {
            unsafe {
                let _ = unmap(self.encoder, self.mapped);
            }
        }
    }
}

struct LockedBitstreamGuard<'a> {
    lib: &'a WinNvencLibrary,
    encoder: *mut c_void,
    bitstream_buf: *mut c_void,
    locked: bool,
}

impl Drop for LockedBitstreamGuard<'_> {
    fn drop(&mut self) {
        if self.locked
            && let Some(unlock) = self.lib.fn_list.nv_enc_unlock_bitstream
        {
            unsafe {
                let _ = unlock(self.encoder, self.bitstream_buf);
            }
        }
    }
}

struct D3d11NvencSlot {
    staging_tex: ID3D11Texture2D,
    gpu_tex: ID3D11Texture2D,
    registered_resource: *mut c_void,
}

/// Cached GPU hardware color-space converter (`BGRA -> BT.709 studio NV12`) via D3D11
/// `ID3D11VideoProcessor` for same-device zero-copy capture-to-NVENC encoding (`docs/37` W3.3).
struct D3d11VideoCscState {
    video_device: ID3D11VideoDevice,
    video_context: ID3D11VideoContext,
    enumerator: ID3D11VideoProcessorEnumerator,
    processor: ID3D11VideoProcessor,
    out_views: Vec<ID3D11VideoProcessorOutputView>,
    in_views: Vec<(usize, ID3D11VideoProcessorInputView)>,
    src_dims: (u32, u32),
    dst_dims: (u32, u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ReconfigKey {
    bitrate_bps: u32,
    fps: u32,
    qp_bounds: Option<(u8, u8)>,
}

/// Windows Direct3D 11 in-process `dlopen` NVIDIA NVENC H.264/HEVC/AV1 encoder.
pub(crate) struct WinD3d11NvencEncoder {
    lib: WinNvencLibrary,
    // Declared before `d3d11_*` AND explicitly torn down in `Drop` so NVENC releases all
    // D3D11 resources before `ID3D11Device` / `ID3D11DeviceContext` drop.
    encoder: *mut c_void,
    bitstream_buffer: *mut c_void,
    video_csc: Option<D3d11VideoCscState>,
    slots: Vec<D3d11NvencSlot>,
    gpu_tex_supports_video_out: bool,
    slot_cursor: usize,
    nv12_scratch: Vec<u8>,
    cached_av1_seq_header: Vec<u8>,
    d3d11_context: ID3D11DeviceContext,
    d3d11_device: ID3D11Device,
    adapter_luid: u64,
    adapter_key: String,
    adapter_name: String,
    codec: VideoFrameCodec,
    width: u32,
    height: u32,
    max_encode_w: u32,
    max_encode_h: u32,
    supports_dyn_res_change: bool,
    supports_dyn_bitrate_change: bool,
    fps: u32,
    applied_fps: u32,
    bitrate_bps: u32,
    applied_bitrate_bps: u32,
    explicit_qp_bounds: Option<(u32, u32)>,
    applied_qp_bounds: Option<(u8, u8)>,
    enhanced_rc: bool,
    static_refinement_active: bool,
    pending_reconfig: bool,
    last_rejected_reconfig: Option<ReconfigKey>,
    encode_config: Box<NvEncConfig>,
    init_params: Box<NvEncInitializeParams>,
    frame_idx: u64,
    has_emitted_any_frame: bool,
}

// SAFETY: Exclusively owned behind `&mut self` on `spawn_blocking` workers, and
// `ID3D11Multithread::SetMultithreadProtected(true)` is enabled on the D3D11 device.
unsafe impl Send for WinD3d11NvencEncoder {}

impl Drop for WinD3d11NvencEncoder {
    fn drop(&mut self) {
        self.video_csc = None;
        self.unregister_all_slots();
        if !self.bitstream_buffer.is_null()
            && !self.encoder.is_null()
            && let Some(destroy_bs) = self.lib.fn_list.nv_enc_destroy_bitstream_buffer
        {
            unsafe {
                let _ = destroy_bs(self.encoder, self.bitstream_buffer);
            }
            self.bitstream_buffer = ptr::null_mut();
        }
        destroy_nvenc_session(&self.lib, self.encoder);
        self.encoder = ptr::null_mut();
        self.slots.clear();
    }
}

impl WinD3d11NvencEncoder {
    #[allow(dead_code)]
    pub(crate) fn new(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        target_codec: VideoFrameCodec,
        explicit_qp: Option<(u8, u8)>,
        adapter: &WinAdapterCandidate,
    ) -> Result<Self, NvencInitError> {
        Self::new_with_effort(
            width,
            height,
            fps,
            bitrate_bps,
            target_codec,
            explicit_qp,
            adapter,
            true,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_with_effort(
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        target_codec: VideoFrameCodec,
        explicit_qp: Option<(u8, u8)>,
        adapter: &WinAdapterCandidate,
        high_compression: bool,
    ) -> Result<Self, NvencInitError> {
        let even_w = (width & !1).max(16);
        let even_h = (height & !1).max(16);
        let eff_fps = fps.clamp(1, 240);
        let eff_bps = bitrate_bps.clamp(150_000, 100_000_000);

        let module = load_nvenc_module().map_err(NvencInitError::Permanent)?;
        let (d3d11_device, d3d11_context) =
            acquire_shared_d3d11_device_for_luid(adapter.luid).map_err(NvencInitError::Permanent)?;
        let (lib_owned, encoder) =
            open_nvenc_dx11_session_with_fallback(module, &d3d11_device, Some(target_codec))?;
        let codec_guid = codec_to_nvenc_guid(target_codec, lib_owned.profile).ok_or_else(|| {
            NvencInitError::Permanent(format!(
                "Windows D3D11 NVENC v{} does not support codec {target_codec:?}",
                lib_owned.profile.label()
            ))
        })?;
        let mut init_guard = InitSessionGuard {
            lib: Some(lib_owned),
            encoder,
            armed: true,
        };
        let lib = init_guard.lib.as_ref().expect("init_guard lib");

        let guids = query_supported_encode_guids(lib, encoder);
        if !guids.contains(&codec_guid) {
            return Err(NvencInitError::Permanent(format!(
                "adapter \"{}\" NVENC does not support {target_codec:?}",
                adapter.fingerprint.adapter_name
            )));
        }

        let caps_max_w = query_cap(lib, encoder, codec_guid, NV_ENC_CAPS_WIDTH_MAX)
            .filter(|&v| v > 0)
            .map(|v| v as u32)
            .unwrap_or(4096);
        let caps_max_h = query_cap(lib, encoder, codec_guid, NV_ENC_CAPS_HEIGHT_MAX)
            .filter(|&v| v > 0)
            .map(|v| v as u32)
            .unwrap_or(4096);
        if even_w > caps_max_w || even_h > caps_max_h {
            return Err(NvencInitError::Permanent(format!(
                "requested {even_w}x{even_h} exceeds NVENC max {caps_max_w}x{caps_max_h}"
            )));
        }
        let supports_dyn_res_change =
            query_cap(lib, encoder, codec_guid, NV_ENC_CAPS_SUPPORT_DYN_RES_CHANGE).unwrap_or(1)
                != 0;
        let supports_dyn_bitrate_change = query_cap(
            lib,
            encoder,
            codec_guid,
            NV_ENC_CAPS_SUPPORT_DYN_BITRATE_CHANGE,
        )
        .unwrap_or(1)
            != 0;

        let max_encode_w = even_w.max(2560).min(caps_max_w);
        let max_encode_h = even_h.max(1440).min(caps_max_h);

        let mut preset_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
        let mut ex_err: Option<String> = None;
        let preferred_preset_guid =
            select_nvenc_realtime_preset_for_effort(even_w, even_h, eff_fps, high_compression);
        let mut enhanced_rc = high_compression;
        let (chosen_preset_guid, chosen_tuning_info) =
            if let Some(get_ex) = lib.fn_list.nv_enc_get_encode_preset_config_ex {
                let mut picked = None;
                let preset_candidates: &[Guid] = if !high_compression
                    || preferred_preset_guid == NV_ENC_PRESET_P1_GUID
                {
                    &[NV_ENC_PRESET_P1_GUID]
                } else {
                    &[preferred_preset_guid, NV_ENC_PRESET_P1_GUID]
                };
                for &cand in preset_candidates {
                    preset_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
                    let st = unsafe {
                        get_ex(
                            encoder,
                            codec_guid,
                            cand,
                            NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                            &mut preset_cfg,
                        )
                    };
                    if st == NV_ENC_SUCCESS {
                        picked = Some((cand, NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY));
                        break;
                    }
                    let err_tail = nvenc_last_error(lib, encoder);
                    ex_err = Some(format!(
                        "nvEncGetEncodePresetConfigEx(v{}, ULL) failed: {} ({st}) {err_tail}",
                        lib.profile.label(),
                        nvenc_status_name(st)
                    ));
                }
                picked.unwrap_or((
                    NV_ENC_PRESET_LOW_LATENCY_HP_GUID,
                    NV_ENC_TUNING_INFO_UNDEFINED,
                ))
            } else {
                (
                    NV_ENC_PRESET_LOW_LATENCY_HP_GUID,
                    NV_ENC_TUNING_INFO_UNDEFINED,
                )
            };

        if chosen_tuning_info == NV_ENC_TUNING_INFO_UNDEFINED {
            let get_legacy = lib.fn_list.nv_enc_get_encode_preset_config.ok_or_else(|| {
                NvencInitError::Permanent(ex_err.clone().unwrap_or_else(|| {
                    "missing nvEncGetEncodePresetConfig in NVENC function list".into()
                }))
            })?;
            preset_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
            let st = unsafe {
                get_legacy(encoder, codec_guid, chosen_preset_guid, &mut preset_cfg)
            };
            if st != NV_ENC_SUCCESS {
                let err_tail = nvenc_last_error(lib, encoder);
                let legacy_msg = format!(
                    "nvEncGetEncodePresetConfig(LOW_LATENCY_HP) failed: {} ({st}) {err_tail}",
                    nvenc_status_name(st)
                );
                let combined = match ex_err {
                    Some(ex) => format!("{ex}; {legacy_msg}"),
                    None => legacy_msg,
                };
                return Err(NvencInitError::Permanent(combined));
            }
        }

        let explicit_qp_u32 = explicit_qp.map(|(lo, hi)| {
            let qmin = u32::from(lo).clamp(10, 36);
            let qmax = u32::from(hi).clamp(qmin + 4, 48);
            (qmin, qmax)
        });
        let eff_qp = Self::compute_effective_qp(even_w, even_h, eff_bps, explicit_qp_u32, false);

        let mut encode_config = Box::new(preset_cfg.preset_cfg);
        apply_nvenc_rc_and_codec_params_ex(
            lib.profile,
            target_codec,
            eff_fps,
            eff_bps,
            eff_qp,
            enhanced_rc,
            &mut encode_config,
        );

        let mut init_params = Box::new(NvEncInitializeParams::new_directx(
            lib.profile,
            codec_guid,
            chosen_preset_guid,
            chosen_tuning_info,
            even_w,
            even_h,
            eff_fps,
            max_encode_w,
            max_encode_h,
            &raw mut *encode_config,
        ));

        let init_fn = lib.fn_list.nv_enc_initialize_encoder.ok_or_else(|| {
            NvencInitError::Permanent("missing nvEncInitializeEncoder".to_owned())
        })?;
        let mut init_st = unsafe { init_fn(encoder, &mut *init_params) };
        if (init_st == NV_ENC_ERR_UNSUPPORTED_PARAM || init_st == NV_ENC_ERR_INVALID_PARAM)
            && enhanced_rc
        {
            enhanced_rc = false;
            if chosen_tuning_info == NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY
                && chosen_preset_guid != NV_ENC_PRESET_P1_GUID
                && let Some(get_ex) = lib.fn_list.nv_enc_get_encode_preset_config_ex
            {
                let mut fb_cfg = NvEncPresetConfig::new_for_profile(lib.profile);
                if unsafe {
                    get_ex(
                        encoder,
                        codec_guid,
                        NV_ENC_PRESET_P1_GUID,
                        NV_ENC_TUNING_INFO_ULTRA_LOW_LATENCY,
                        &mut fb_cfg,
                    )
                } == NV_ENC_SUCCESS
                {
                    *encode_config = fb_cfg.preset_cfg;
                    init_params.preset_guid = NV_ENC_PRESET_P1_GUID;
                }
            }
            apply_nvenc_rc_and_codec_params_ex(
                lib.profile,
                target_codec,
                eff_fps,
                eff_bps,
                eff_qp,
                false,
                &mut encode_config,
            );
            init_params.encode_config = &raw mut *encode_config;
            init_st = unsafe { init_fn(encoder, &mut *init_params) };
        }
        if init_st != NV_ENC_SUCCESS {
            let err_tail = nvenc_last_error(lib, encoder);
            let msg = format!(
                "nvEncInitializeEncoder(DIRECTX {even_w}x{even_h}, {target_codec:?}) failed: {} ({init_st}) {err_tail}",
                nvenc_status_name(init_st)
            );
            return Err(if is_session_limit_error(init_st) {
                NvencInitError::SessionLimit(msg)
            } else {
                NvencInitError::Permanent(msg)
            });
        }

        // Create output bitstream buffer.
        let create_bs = lib.fn_list.nv_enc_create_bitstream_buffer.ok_or_else(|| {
            NvencInitError::Permanent("missing nvEncCreateBitstreamBuffer".to_owned())
        })?;
        let mut bs_param = NvEncCreateBitstreamBuffer {
            version: lib.profile.create_bitstream_buffer_ver(),
            ..Default::default()
        };
        let bs_st = unsafe { create_bs(encoder, &mut bs_param) };
        if bs_st != NV_ENC_SUCCESS || bs_param.bitstream_buffer.is_null() {
            let err_tail = nvenc_last_error(lib, encoder);
            let msg = format!(
                "nvEncCreateBitstreamBuffer failed: {} ({bs_st}) {err_tail}",
                nvenc_status_name(bs_st)
            );
            return Err(if is_session_limit_error(bs_st) {
                NvencInitError::SessionLimit(msg)
            } else {
                NvencInitError::Permanent(msg)
            });
        }

        let adapter_key = adapter.fingerprint.adapter_key();
        let adapter_name = adapter.fingerprint.adapter_name.clone();

        init_guard.armed = false;
        let lib = init_guard.lib.take().expect("init_guard lib");
        let mut inst = Self {
            lib,
            encoder,
            bitstream_buffer: bs_param.bitstream_buffer,
            video_csc: None,
            slots: Vec::with_capacity(NVENC_RING_SLOTS),
            gpu_tex_supports_video_out: false,
            slot_cursor: 0,
            nv12_scratch: Vec::new(),
            cached_av1_seq_header: Vec::new(),
            d3d11_context,
            d3d11_device,
            adapter_luid: adapter.luid,
            adapter_key,
            adapter_name,
            codec: target_codec,
            width: even_w,
            height: even_h,
            max_encode_w,
            max_encode_h,
            supports_dyn_res_change,
            supports_dyn_bitrate_change,
            fps: eff_fps,
            applied_fps: eff_fps,
            bitrate_bps: eff_bps,
            applied_bitrate_bps: eff_bps,
            explicit_qp_bounds: explicit_qp_u32,
            applied_qp_bounds: eff_qp,
            enhanced_rc,
            static_refinement_active: false,
            pending_reconfig: false,
            last_rejected_reconfig: None,
            encode_config,
            init_params,
            frame_idx: 0,
            has_emitted_any_frame: false,
        };

        if let Err(err) = inst.allocate_slots(even_w, even_h) {
            return Err(NvencInitError::Permanent(err));
        }

        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.encoder",
            &format!(
                "windows NVENC ready codec={target_codec:?} adapter=\"{}\" key={} display_out={} api=v{} {even_w}x{even_h}@{eff_fps}fps bps={eff_bps} max={max_encode_w}x{max_encode_h}",
                inst.adapter_name,
                inst.adapter_key,
                adapter.has_display_output,
                lib.profile.label()
            ),
        );
        Ok(inst)
    }

    fn compute_effective_qp(
        w: u32,
        h: u32,
        bps: u32,
        explicit_qp: Option<(u32, u32)>,
        is_static_refinement: bool,
    ) -> Option<(u8, u8)> {
        let (raw_qmin, raw_qmax) = explicit_qp?;
        let (_, auto_qmax, _) = crate::h264_vt::calc_h264_q_values(w, h, bps);
        let qmax = crate::h264_vt::effective_win_hw_qp_max_for_step(
            raw_qmax,
            auto_qmax,
            true,
            raw_qmin,
            bps,
            is_static_refinement,
        );
        Some((raw_qmin.min(51) as u8, qmax.max(raw_qmin).min(51) as u8))
    }

    fn unregister_all_slots(&mut self) {
        self.video_csc = None;
        if let Some(unreg) = self.lib.fn_list.nv_enc_unregister_resource
            && !self.encoder.is_null()
        {
            for slot in &mut self.slots {
                if !slot.registered_resource.is_null() {
                    unsafe {
                        let _ = unreg(self.encoder, slot.registered_resource);
                    }
                    slot.registered_resource = ptr::null_mut();
                }
            }
        }
        self.slots.clear();
        self.slot_cursor = 0;
    }

    fn allocate_slots(&mut self, even_w: u32, even_h: u32) -> Result<(), String> {
        self.unregister_all_slots();
        let reg_fn = self
            .lib
            .fn_list
            .nv_enc_register_resource
            .ok_or_else(|| "missing nvEncRegisterResource".to_owned())?;

        let sample_desc = DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        };
        let staging_desc = D3D11_TEXTURE2D_DESC {
            Width: even_w,
            Height: even_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: sample_desc,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_WRITE.0 as u32,
            MiscFlags: 0,
        };
        let gpu_desc_rt = D3D11_TEXTURE2D_DESC {
            Width: even_w,
            Height: even_h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_NV12,
            SampleDesc: sample_desc,
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let gpu_desc_sr = D3D11_TEXTURE2D_DESC {
            BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
            ..gpu_desc_rt
        };
        let mut supports_video_out = true;

        for idx in 0..NVENC_RING_SLOTS {
            let mut staging_opt: Option<ID3D11Texture2D> = None;
            let mut gpu_opt: Option<ID3D11Texture2D> = None;
            unsafe {
                self.d3d11_device
                    .CreateTexture2D(&staging_desc, None, Some(&mut staging_opt))
                    .map_err(|e| format!("CreateTexture2D staging[{idx}] ({even_w}x{even_h}) failed: {e}"))?;
                if self
                    .d3d11_device
                    .CreateTexture2D(&gpu_desc_rt, None, Some(&mut gpu_opt))
                    .is_err()
                {
                    supports_video_out = false;
                    self.d3d11_device
                        .CreateTexture2D(&gpu_desc_sr, None, Some(&mut gpu_opt))
                        .map_err(|e| {
                            format!("CreateTexture2D gpu[{idx}] ({even_w}x{even_h}) failed: {e}")
                        })?;
                }
            }
            let staging_tex = staging_opt
                .ok_or_else(|| format!("CreateTexture2D staging[{idx}] returned null"))?;
            let gpu_tex =
                gpu_opt.ok_or_else(|| format!("CreateTexture2D gpu[{idx}] returned null"))?;

            let mut reg_params = NvEncRegisterResource {
                version: self.lib.profile.register_resource_ver(),
                resource_type: NV_ENC_INPUT_RESOURCE_TYPE_DIRECTX,
                width: even_w,
                height: even_h,
                pitch: 0,
                sub_resource_index: 0,
                resource_to_register: gpu_tex.as_raw(),
                buffer_format: NV_ENC_BUFFER_FORMAT_NV12,
                buffer_usage: NV_ENC_INPUT_IMAGE,
                ..Default::default()
            };
            let st = unsafe { reg_fn(self.encoder, &mut reg_params) };
            if st != NV_ENC_SUCCESS || reg_params.registered_resource.is_null() {
                let err_tail = nvenc_last_error(&self.lib, self.encoder);
                return Err(format!(
                    "nvEncRegisterResource(DIRECTX slot={idx} {even_w}x{even_h}) failed: {} ({st}) {err_tail}",
                    nvenc_status_name(st)
                ));
            }
            self.slots.push(D3d11NvencSlot {
                staging_tex,
                gpu_tex,
                registered_resource: reg_params.registered_resource,
            });
        }
        self.gpu_tex_supports_video_out = supports_video_out;
        Ok(())
    }

    pub(crate) fn d3d11_device(&self) -> &ID3D11Device {
        &self.d3d11_device
    }

    pub(crate) fn is_device_removed(&self) -> bool {
        unsafe { self.d3d11_device.GetDeviceRemovedReason() }.is_err()
    }

    pub(crate) fn adapter_luid(&self) -> u64 {
        self.adapter_luid
    }

    pub(crate) fn adapter_key(&self) -> &str {
        &self.adapter_key
    }

    pub(crate) fn adapter_name(&self) -> &str {
        &self.adapter_name
    }

    pub(crate) fn wire_codec(&self) -> VideoFrameCodec {
        self.codec
    }

    pub(crate) fn is_hevc(&self) -> bool {
        self.codec == VideoFrameCodec::HevcAnnexB
    }

    pub(crate) fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub(crate) fn bitrate_bps(&self) -> u32 {
        self.bitrate_bps
    }

    pub(crate) fn fps(&self) -> u32 {
        self.fps
    }

    pub(crate) fn explicit_qp_u8(&self) -> Option<(u8, u8)> {
        self.explicit_qp_bounds
            .map(|(lo, hi)| (lo.min(51) as u8, hi.min(51) as u8))
    }

    pub(crate) fn is_warming_up(&self) -> bool {
        !self.has_emitted_any_frame
    }

    pub(crate) fn supports_dimensions_reconfig(&self, w: u32, h: u32) -> bool {
        self.supports_dyn_res_change && w <= self.max_encode_w && h <= self.max_encode_h
    }

    pub(crate) fn max_encode_dims(&self) -> (u32, u32) {
        (self.max_encode_w, self.max_encode_h)
    }

    pub(crate) fn set_bitrate(&mut self, bitrate_bps: u32) {
        let clamped = bitrate_bps.clamp(150_000, 100_000_000);
        let min_delta = if self.is_hevc() {
            (self.bitrate_bps / 12).clamp(120_000, 600_000)
        } else {
            (self.bitrate_bps / 16).clamp(80_000, 500_000)
        };
        if !self.static_refinement_active && clamped.abs_diff(self.bitrate_bps) < min_delta {
            return;
        }
        self.bitrate_bps = clamped;
        self.pending_reconfig = true;
    }

    pub(crate) fn set_fps(&mut self, fps: u32) {
        let clamped = fps.clamp(1, 240);
        if clamped == self.fps {
            return;
        }
        self.fps = clamped;
        self.pending_reconfig = true;
    }

    pub(crate) fn set_quality_bounds_for_step(
        &mut self,
        qp_min: u8,
        qp_max: u8,
        is_static_refinement: bool,
    ) {
        let raw_qmin = u32::from(qp_min).clamp(10, 36);
        let raw_qmax = u32::from(qp_max).clamp(raw_qmin + 4, 48);
        let changed = self.explicit_qp_bounds != Some((raw_qmin, raw_qmax))
            || self.static_refinement_active != is_static_refinement;
        self.explicit_qp_bounds = Some((raw_qmin, raw_qmax));
        self.static_refinement_active = is_static_refinement;
        if changed {
            self.pending_reconfig = true;
        }
    }

    fn apply_live_reconfigure(&mut self, force_reset_with_idr: bool) -> Result<(), String> {
        let desired_qp = Self::compute_effective_qp(
            self.width,
            self.height,
            self.bitrate_bps,
            self.explicit_qp_bounds,
            self.static_refinement_active,
        );
        let key = ReconfigKey {
            bitrate_bps: self.bitrate_bps,
            fps: self.fps,
            qp_bounds: desired_qp,
        };
        if !force_reset_with_idr {
            if !self.supports_dyn_bitrate_change {
                return Ok(());
            }
            if self.applied_bitrate_bps == key.bitrate_bps
                && self.applied_fps == key.fps
                && self.applied_qp_bounds == key.qp_bounds
            {
                return Ok(());
            }
            if self.last_rejected_reconfig == Some(key) {
                return Ok(());
            }
        }
        let Some(reconfig_fn) = self.lib.fn_list.nv_enc_reconfigure_encoder else {
            return Err("missing nvEncReconfigureEncoder".to_owned());
        };

        let prev_cfg = *self.encode_config;
        let prev_init = *self.init_params;
        apply_nvenc_rc_and_codec_params_ex(
            self.lib.profile,
            self.codec,
            self.fps,
            self.bitrate_bps,
            desired_qp,
            self.enhanced_rc,
            &mut self.encode_config,
        );
        self.init_params.encode_width = self.width;
        self.init_params.encode_height = self.height;
        self.init_params.dar_width = self.width;
        self.init_params.dar_height = self.height;
        self.init_params.frame_rate_num = self.fps;
        self.init_params.frame_rate_den = 1;
        self.init_params.encode_config = &raw mut *self.encode_config;

        let mut reconf = NvEncReconfigureParams {
            version: self.lib.profile.reconfig_params_ver(),
            re_init_encode_params: *self.init_params,
            flags: if force_reset_with_idr {
                NV_ENC_RECONFIG_FLAG_RESET_ENCODER | NV_ENC_RECONFIG_FLAG_FORCE_IDR
            } else {
                0
            },
            ..Default::default()
        };
        let st = unsafe { reconfig_fn(self.encoder, &mut reconf) };
        if st != NV_ENC_SUCCESS {
            *self.encode_config = prev_cfg;
            *self.init_params = prev_init;
            self.init_params.encode_config = &raw mut *self.encode_config;
            if !force_reset_with_idr {
                self.last_rejected_reconfig = Some(key);
            }
            let err_tail = nvenc_last_error(&self.lib, self.encoder);
            return Err(format!(
                "nvEncReconfigureEncoder(DIRECTX {}x{} bps={} fps={}) failed: {} ({st}) {err_tail}",
                self.width,
                self.height,
                self.bitrate_bps,
                self.fps,
                nvenc_status_name(st)
            ));
        }

        self.applied_bitrate_bps = self.bitrate_bps;
        self.applied_fps = self.fps;
        self.applied_qp_bounds = desired_qp;
        self.last_rejected_reconfig = None;
        Ok(())
    }

    pub(crate) fn reconfigure_dimensions(&mut self, width: u32, height: u32) -> Result<(), String> {
        let even_w = (width & !1).max(16);
        let even_h = (height & !1).max(16);
        if even_w == self.width && even_h == self.height {
            return Ok(());
        }
        if !self.supports_dimensions_reconfig(even_w, even_h) {
            return Err(format!(
                "NVENC session max {}x{} cannot dynamically resize to {even_w}x{even_h}",
                self.max_encode_w, self.max_encode_h
            ));
        }
        let prev_w = self.width;
        let prev_h = self.height;
        self.width = even_w;
        self.height = even_h;
        if let Err(err) = self.apply_live_reconfigure(true) {
            self.width = prev_w;
            self.height = prev_h;
            return Err(err);
        }
        if let Err(err) = self.allocate_slots(even_w, even_h) {
            self.width = prev_w;
            self.height = prev_h;
            return Err(err);
        }
        self.frame_idx = 0;
        Ok(())
    }

    fn encode_current_slot(&mut self, slot_idx: usize, force_keyframe: bool) -> Result<(Vec<u8>, bool, u32, u32), String> {
        let slot = &self.slots[slot_idx];
        // Copy CPU-updated staging texture to GPU default texture.
        unsafe {
            self.d3d11_context
                .CopyResource(&slot.gpu_tex, &slot.staging_tex);
        }
        self.encode_current_slot_gpu_ready(slot_idx, force_keyframe)
    }

    fn encode_current_slot_gpu_ready(&mut self, slot_idx: usize, force_keyframe: bool) -> Result<(Vec<u8>, bool, u32, u32), String> {
        if self.pending_reconfig {
            self.pending_reconfig = false;
            let _ = self.apply_live_reconfigure(false);
        }
        let slot = &self.slots[slot_idx];
        let map_fn = self
            .lib
            .fn_list
            .nv_enc_map_input_resource
            .ok_or_else(|| "missing nvEncMapInputResource".to_owned())?;
        let encode_fn = self
            .lib
            .fn_list
            .nv_enc_encode_picture
            .ok_or_else(|| "missing nvEncEncodePicture".to_owned())?;
        let lock_fn = self
            .lib
            .fn_list
            .nv_enc_lock_bitstream
            .ok_or_else(|| "missing nvEncLockBitstream".to_owned())?;

        let mut map_params = NvEncMapInputResource {
            version: self.lib.profile.map_input_resource_ver(),
            registered_resource: slot.registered_resource,
            ..Default::default()
        };
        let map_st = unsafe { map_fn(self.encoder, &mut map_params) };
        if map_st != NV_ENC_SUCCESS || map_params.mapped_resource.is_null() {
            let err_tail = nvenc_last_error(&self.lib, self.encoder);
            return Err(format!(
                "nvEncMapInputResource(DIRECTX) failed: {} ({map_st}) {err_tail}",
                nvenc_status_name(map_st)
            ));
        }
        let _map_guard = MappedInputGuard {
            lib: &self.lib,
            encoder: self.encoder,
            mapped: map_params.mapped_resource,
        };

        let force_idr = force_keyframe || self.frame_idx == 0;
        let encode_pic_flags = if force_idr {
            NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS
        } else {
            0
        };
        let frame_idx_u32 = self.frame_idx as u32;
        let frame_dur = (1_000_000u64 / u64::from(self.fps.max(1))).max(1);
        let mut pic = NvEncPicParams {
            version: self.lib.profile.pic_params_ver(),
            input_width: self.width,
            input_height: self.height,
            input_pitch: 0,
            encode_pic_flags,
            frame_idx: frame_idx_u32,
            input_time_stamp: self.frame_idx.saturating_mul(frame_dur),
            input_duration: frame_dur,
            input_buffer: map_params.mapped_resource,
            output_bitstream: self.bitstream_buffer,
            completion_event: ptr::null_mut(),
            buffer_fmt: map_params.mapped_buffer_fmt,
            picture_struct: NV_ENC_PIC_STRUCT_FRAME,
            picture_type: if force_idr { NV_ENC_PIC_TYPE_IDR } else { 0 },
            ..Default::default()
        };

        let enc_st = unsafe { encode_fn(self.encoder, &mut pic) };
        if enc_st == NV_ENC_ERR_NEED_MORE_INPUT {
            self.frame_idx = self.frame_idx.wrapping_add(1);
            return Ok((Vec::new(), false, self.width, self.height));
        }
        if enc_st != NV_ENC_SUCCESS {
            let err_tail = nvenc_last_error(&self.lib, self.encoder);
            return Err(format!(
                "nvEncEncodePicture(DIRECTX {codec:?}) failed: {} ({enc_st}) {err_tail}",
                nvenc_status_name(enc_st),
                codec = self.codec
            ));
        }

        let mut lock = NvEncLockBitstream {
            version: self.lib.profile.lock_bitstream_ver(),
            output_bitstream: self.bitstream_buffer,
            ..Default::default()
        };
        let lock_st = unsafe { lock_fn(self.encoder, &mut lock) };
        if lock_st != NV_ENC_SUCCESS {
            let err_tail = nvenc_last_error(&self.lib, self.encoder);
            return Err(format!(
                "nvEncLockBitstream(DIRECTX) failed: {} ({lock_st}) {err_tail}",
                nvenc_status_name(lock_st)
            ));
        }
        let _lock_guard = LockedBitstreamGuard {
            lib: &self.lib,
            encoder: self.encoder,
            bitstream_buf: self.bitstream_buffer,
            locked: true,
        };

        let byte_len = lock.bitstream_size_in_bytes as usize;
        let raw_out = if byte_len > 0 && !lock.bitstream_buffer_ptr.is_null() {
            unsafe {
                std::slice::from_raw_parts(lock.bitstream_buffer_ptr.cast::<u8>(), byte_len)
                    .to_vec()
            }
        } else {
            Vec::new()
        };
        let mut is_keyframe = force_idr
            || lock.picture_type == NV_ENC_PIC_TYPE_IDR
            || lock.picture_type == NV_ENC_PIC_TYPE_I;
        let out = if self.codec == VideoFrameCodec::Av1 && !raw_out.is_empty() {
            match crate::h264_vt::normalize_mf_av1_with_clean_point(
                &raw_out,
                &mut self.cached_av1_seq_header,
                is_keyframe,
            ) {
                Some((norm, norm_kf)) => {
                    is_keyframe = norm_kf;
                    norm
                }
                None => raw_out,
            }
        } else {
            raw_out
        };
        self.frame_idx = self.frame_idx.wrapping_add(1);
        if !out.is_empty() {
            self.has_emitted_any_frame = true;
        }
        Ok((out, is_keyframe, self.width, self.height))
    }

    pub(crate) fn encode_nv12(
        &mut self,
        nv12: &[u8],
        w: u32,
        h: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        if w < 16 || h < 16 || (w & 1) != 0 || (h & 1) != 0 || w > 4096 || h > 4096 {
            return Err(format!("invalid even NV12 dimensions {w}x{h}"));
        }
        let needed = (w as usize)
            .checked_mul(h as usize)
            .and_then(|y| y.checked_add(y / 2))
            .ok_or_else(|| "NV12 size overflow".to_owned())?;
        if nv12.len() < needed {
            return Err("NV12 frame shorter than expected dimensions".into());
        }
        if w != self.width || h != self.height {
            self.reconfigure_dimensions(w, h)?;
        }

        let slot_idx = self.slot_cursor % self.slots.len();
        self.slot_cursor = self.slot_cursor.wrapping_add(1);
        let dw = self.width as usize;
        let dh = self.height as usize;

        {
            let staging_tex = &self.slots[slot_idx].staging_tex;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.d3d11_context
                    .Map(staging_tex, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                    .map_err(|e| format!("ID3D11DeviceContext::Map(NV12) failed: {e}"))?;
            }
            let _map_guard = StagingMapGuard {
                ctx: &self.d3d11_context,
                tex: staging_tex,
                mapped: true,
            };
            let pitch = mapped.RowPitch as usize;
            if pitch < dw || mapped.pData.is_null() {
                return Err(format!("invalid D3D11 NV12 RowPitch={pitch} for width={dw}"));
            }
            let total_rows = dh + dh / 2;
            let dst = unsafe {
                std::slice::from_raw_parts_mut(mapped.pData.cast::<u8>(), pitch * total_rows)
            };
            let y_bytes = dw * dh;
            for row in 0..dh {
                let d_off = row * pitch;
                let s_off = row * dw;
                dst[d_off..d_off + dw].copy_from_slice(&nv12[s_off..s_off + dw]);
                if pitch > dw {
                    dst[d_off + dw..d_off + pitch].fill(0x10);
                }
            }
            for row in 0..(dh / 2) {
                let d_off = (dh + row) * pitch;
                let s_off = y_bytes + row * dw;
                dst[d_off..d_off + dw].copy_from_slice(&nv12[s_off..s_off + dw]);
                if pitch > dw {
                    dst[d_off + dw..d_off + pitch].fill(0x80);
                }
            }
        }
        self.encode_current_slot(slot_idx, force_keyframe)
    }

    pub(crate) fn encode_rgba_scaled(
        &mut self,
        rgba: &[u8],
        src_w: u32,
        src_h: u32,
        max_short_edge_px: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        let (even_w, even_h) =
            crate::h264_vt::compute_scaled_even_dims(src_w, src_h, max_short_edge_px);
        if even_w != self.width || even_h != self.height {
            self.reconfigure_dimensions(even_w, even_h)?;
        }

        let slot_idx = self.slot_cursor % self.slots.len();
        self.slot_cursor = self.slot_cursor.wrapping_add(1);
        let dw = self.width as usize;
        let dh = self.height as usize;

        {
            let staging_tex = &self.slots[slot_idx].staging_tex;
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.d3d11_context
                    .Map(staging_tex, 0, D3D11_MAP_WRITE, 0, Some(&mut mapped))
                    .map_err(|e| format!("ID3D11DeviceContext::Map(RGBA) failed: {e}"))?;
            }
            let _map_guard = StagingMapGuard {
                ctx: &self.d3d11_context,
                tex: staging_tex,
                mapped: true,
            };
            let pitch = mapped.RowPitch as usize;
            if pitch < dw || mapped.pData.is_null() {
                return Err(format!("invalid D3D11 NV12 RowPitch={pitch} for width={dw}"));
            }
            let total_rows = dh + dh / 2;
            let dst = unsafe {
                std::slice::from_raw_parts_mut(mapped.pData.cast::<u8>(), pitch * total_rows)
            };
            crate::h264_vt::rgba_to_nv12_scaled_strided_into_slice(
                rgba,
                (src_w, src_h),
                (self.width, self.height),
                pitch,
                dst,
                &mut self.nv12_scratch,
            )?;
        }
        self.encode_current_slot(slot_idx, force_keyframe)
    }

    fn ensure_video_csc(&mut self, src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Result<(), String> {
        if !self.gpu_tex_supports_video_out {
            return Err("D3D11 NV12 gpu_tex does not support VideoProcessor output".into());
        }
        if let Some(ref csc) = self.video_csc
            && csc.src_dims == (src_w, src_h)
            && csc.dst_dims == (dst_w, dst_h)
            && csc.out_views.len() == self.slots.len()
        {
            return Ok(());
        }
        self.video_csc = None;
        let video_device: ID3D11VideoDevice = self
            .d3d11_device
            .cast()
            .map_err(|e| format!("ID3D11VideoDevice unavailable: {e}"))?;
        let video_context: ID3D11VideoContext = self
            .d3d11_context
            .cast()
            .map_err(|e| format!("ID3D11VideoContext unavailable: {e}"))?;
        let content_desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputWidth: src_w,
            InputHeight: src_h,
            OutputWidth: dst_w,
            OutputHeight: dst_h,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            ..Default::default()
        };
        let enumerator = unsafe { video_device.CreateVideoProcessorEnumerator(&content_desc) }
            .map_err(|e| format!("CreateVideoProcessorEnumerator failed: {e}"))?;
        let processor = unsafe { video_device.CreateVideoProcessor(&enumerator, 0) }
            .map_err(|e| format!("CreateVideoProcessor failed: {e}"))?;

        let mut out_views = Vec::with_capacity(self.slots.len());
        let vp_out_desc = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
            ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
            Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
            },
        };
        for slot in &self.slots {
            let mut out_opt: Option<ID3D11VideoProcessorOutputView> = None;
            unsafe {
                video_device
                    .CreateVideoProcessorOutputView(
                        &slot.gpu_tex,
                        &enumerator,
                        &vp_out_desc,
                        Some(&mut out_opt),
                    )
                    .map_err(|e| format!("CreateVideoProcessorOutputView failed: {e}"))?;
            }
            out_views.push(
                out_opt.ok_or_else(|| "CreateVideoProcessorOutputView returned null".to_owned())?,
            );
        }

        // Full-range RGB input -> BT.709 studio-swing YCbCr output (`YCbCr_Matrix=1 | Nominal_Range=1`).
        unsafe {
            let in_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE { _bitfield: 0 };
            let out_cs = D3D11_VIDEO_PROCESSOR_COLOR_SPACE {
                _bitfield: (1 << 2) | (1 << 4),
            };
            video_context.VideoProcessorSetStreamColorSpace(&processor, 0, &in_cs);
            video_context.VideoProcessorSetOutputColorSpace(&processor, &out_cs);
        }

        self.video_csc = Some(D3d11VideoCscState {
            video_device,
            video_context,
            enumerator,
            processor,
            out_views,
            in_views: Vec::with_capacity(4),
            src_dims: (src_w, src_h),
            dst_dims: (dst_w, dst_h),
        });
        Ok(())
    }

    /// Zero-copy same-GPU encode path (`docs/37` W3.3): converts a BGRA `ID3D11Texture2D` on the
    /// exact same `ID3D11Device` directly into the registered NV12 `gpu_tex` via hardware
    /// `ID3D11VideoProcessor::VideoProcessorBlt` (zero CPU readback / upload).
    pub(crate) fn encode_d3d11_bgra_texture(
        &mut self,
        src_tex: &ID3D11Texture2D,
        src_w: u32,
        src_h: u32,
        dst_w: u32,
        dst_h: u32,
        force_keyframe: bool,
    ) -> Result<(Vec<u8>, bool, u32, u32), String> {
        let src_dev = unsafe { src_tex.GetDevice() }
            .map_err(|e| format!("src_tex GetDevice failed: {e}"))?;
        if src_dev.as_raw() != self.d3d11_device.as_raw() {
            return Err("src_tex belongs to a different ID3D11Device".into());
        }
        let even_w = (dst_w & !1).max(16);
        let even_h = (dst_h & !1).max(16);
        if even_w != self.width || even_h != self.height {
            self.reconfigure_dimensions(even_w, even_h)?;
        }
        self.ensure_video_csc(src_w, src_h, even_w, even_h)?;
        let slot_idx = self.slot_cursor % self.slots.len();
        self.slot_cursor = self.slot_cursor.wrapping_add(1);

        {
            let csc = self
                .video_csc
                .as_mut()
                .ok_or_else(|| "video_csc unavailable".to_owned())?;
            let tex_ptr = src_tex.as_raw() as usize;
            let in_view = if let Some((_, cached)) =
                csc.in_views.iter().find(|(ptr, _)| *ptr == tex_ptr)
            {
                cached.clone()
            } else {
                let in_desc = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV {
                            MipSlice: 0,
                            ArraySlice: 0,
                        },
                    },
                };
                let mut in_view_opt = None;
                unsafe {
                    csc.video_device
                        .CreateVideoProcessorInputView(
                            src_tex,
                            &csc.enumerator,
                            &in_desc,
                            Some(&mut in_view_opt),
                        )
                        .map_err(|e| format!("CreateVideoProcessorInputView failed: {e}"))?;
                }
                let created = in_view_opt
                    .ok_or_else(|| "CreateVideoProcessorInputView returned null".to_owned())?;
                if csc.in_views.len() >= 4 {
                    csc.in_views.remove(0);
                }
                csc.in_views.push((tex_ptr, created.clone()));
                created
            };
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                OutputIndex: 0,
                InputFrameOrField: 0,
                PastFrames: 0,
                FutureFrames: 0,
                ppPastSurfaces: ptr::null_mut(),
                pInputSurface: ManuallyDrop::new(Some(in_view)),
                ppFutureSurfaces: ptr::null_mut(),
                ppPastSurfacesRight: ptr::null_mut(),
                pInputSurfaceRight: ManuallyDrop::new(None),
                ppFutureSurfacesRight: ptr::null_mut(),
            };
            let blt_res = unsafe {
                csc.video_context.VideoProcessorBlt(
                    &csc.processor,
                    &csc.out_views[slot_idx],
                    0,
                    std::slice::from_ref(&stream),
                )
            };
            unsafe {
                ManuallyDrop::drop(&mut stream.pInputSurface);
            }
            blt_res.map_err(|e| format!("VideoProcessorBlt(BGRA->NV12) failed: {e}"))?;
        }
        self.encode_current_slot_gpu_ready(slot_idx, force_keyframe)
    }
}
