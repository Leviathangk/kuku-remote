//! Tier 2 Linux In-Process `dlopen` Native VA-API H.264 Hardware Encoder (`M3`).
//!
//! Dynamically loads `libva.so.2` and `libva-drm.so.2` at runtime (zero `-dev` headers,
//! zero `DT_NEEDED`, excluded on `target_env = "musl"`), selects the highest-priority
//! `amdgpu` / `i915` / `xe` DRM render node, runs low-latency `IPPP` 1-slot DPB encoding with
//! pure-Rust Exp-Golomb packed headers, and supports per-frame `VAEncMiscParameter` bitrate/FPS/QP
//! updates and 1-frame instantaneous IDR with zero FFmpeg dependency.

#[cfg(any(all(target_os = "linux", not(target_env = "musl")), test))]
#[inline]
pub(crate) fn compute_vaapi_gop_len(fps: u32) -> u32 {
    fps.clamp(5, 144).saturating_mul(60).clamp(300, 3600)
}

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub(crate) mod imp {
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::unix::io::AsRawFd;
    use std::ptr;
    use std::sync::OnceLock;

    use super::super::dl_loader::sys::DynLib;
    use super::super::ffmpeg_cli::{find_annex_b_start_codes, list_ranked_linux_vaapi_render_nodes};
    use super::super::vaapi_abi::{
        FnVaBeginPicture, FnVaCreateBuffer, FnVaCreateConfig, FnVaCreateContext, FnVaCreateImage,
        FnVaCreateSurfaces, FnVaDeriveImage, FnVaDestroyBuffer, FnVaDestroyConfig,
        FnVaDestroyContext, FnVaDestroyImage, FnVaDestroySurfaces, FnVaEndPicture,
        FnVaGetConfigAttributes, FnVaGetDisplayDrm, FnVaInitialize, FnVaMapBuffer,
        FnVaMaxNumImageFormats, FnVaPutImage, FnVaQueryConfigEntrypoints, FnVaQueryImageFormats,
        FnVaRenderPicture, FnVaSyncSurface, FnVaTerminate, FnVaUnmapBuffer,
        VA_ATTRIB_NOT_SUPPORTED, VA_BUFFER_ENC_CODED, VA_BUFFER_ENC_MISC_PARAM,
        VA_BUFFER_ENC_PACKED_HEADER_DATA, VA_BUFFER_ENC_PACKED_HEADER_PARAM,
        VA_BUFFER_ENC_PICTURE_PARAM, VA_BUFFER_ENC_SEQUENCE_PARAM, VA_BUFFER_ENC_SLICE_PARAM,
        VA_CONFIG_ATTRIB_ENC_PACKED_HEADERS, VA_CONFIG_ATTRIB_RATE_CONTROL,
        VA_CONFIG_ATTRIB_RT_FORMAT, VA_ENC_MISC_TYPE_FRAME_RATE, VA_ENC_MISC_TYPE_HRD,
        VA_ENC_MISC_TYPE_RATE_CONTROL, VA_ENC_PACKED_HEADER_PICTURE,
        VA_ENC_PACKED_HEADER_RAW_DATA, VA_ENC_PACKED_HEADER_SEQUENCE, VA_ENC_PACKED_HEADER_SLICE,
        VA_ENC_PACKED_HEADER_TYPE_PICTURE, VA_ENC_PACKED_HEADER_TYPE_RAW_DATA,
        VA_ENC_PACKED_HEADER_TYPE_SEQUENCE, VA_ENC_PACKED_HEADER_TYPE_SLICE,
        VA_ENTRYPOINT_ENC_SLICE, VA_ENTRYPOINT_ENC_SLICE_LP, VA_FOURCC_NV12,
        VA_GENERIC_VALUE_TYPE_INTEGER, VA_INVALID_ID, VA_PICTURE_H264_SHORT_TERM_REFERENCE,
        VA_RC_CBR, VA_RC_CQP, VA_RC_FLAG_DISABLE_FRAME_SKIP, VA_RC_FLAG_RESET, VA_RC_VBR,
        VA_RT_FORMAT_YUV420, VA_STATUS_SUCCESS, VA_SURFACE_ATTRIB_PIXEL_FORMAT,
        VA_SURFACE_ATTRIB_SETTABLE, VaBufferId, VaCodedBufferSegment, VaConfigAttrib, VaConfigId,
        VaContextId, VaDisplay, VaEncMiscParameterFrameRate, VaEncMiscParameterHrd,
        VaEncMiscParameterRateControl, VaEncPackedHeaderParameterBuffer, VaEncPicParamH264Raw,
        VaEncSeqParamH264Raw, VaEncSliceParamH264Raw, VaGenericValue, VaH264ProfileChoice,
        VaImage, VaImageFormat, VaMiscFrameRateBuf, VaMiscHrdBuf, VaMiscRateControlBuf,
        VaPictureH264, VaSurfaceAttrib, VaSurfaceId, build_h264_aud_nal, build_h264_pps_nal,
        build_h264_slice_header_nal, build_h264_sps_nal, h264_level_idc_for_dims,
    };
    use super::super::{EncodedAccessUnit, LinuxBackendKind, LinuxEncodeParams, LinuxVideoEncoderBackend};
    use super::compute_vaapi_gop_len;

    const LOG2_MAX_FRAME_NUM_MINUS4: u32 = 4; // MaxFrameNum = 256

    struct VaApiFns {
        va_get_display_drm: FnVaGetDisplayDrm,
        va_initialize: FnVaInitialize,
        va_terminate: FnVaTerminate,
        va_query_config_entrypoints: FnVaQueryConfigEntrypoints,
        va_get_config_attributes: FnVaGetConfigAttributes,
        va_create_config: FnVaCreateConfig,
        va_destroy_config: FnVaDestroyConfig,
        va_create_surfaces: FnVaCreateSurfaces,
        va_destroy_surfaces: FnVaDestroySurfaces,
        va_create_context: FnVaCreateContext,
        va_destroy_context: FnVaDestroyContext,
        va_create_buffer: FnVaCreateBuffer,
        va_destroy_buffer: FnVaDestroyBuffer,
        va_map_buffer: FnVaMapBuffer,
        va_unmap_buffer: FnVaUnmapBuffer,
        va_begin_picture: FnVaBeginPicture,
        va_render_picture: FnVaRenderPicture,
        va_end_picture: FnVaEndPicture,
        va_sync_surface: FnVaSyncSurface,
        va_derive_image: Option<FnVaDeriveImage>,
        va_create_image: FnVaCreateImage,
        va_destroy_image: FnVaDestroyImage,
        va_put_image: FnVaPutImage,
        va_query_image_formats: FnVaQueryImageFormats,
        va_max_num_image_formats: FnVaMaxNumImageFormats,
    }

    // SAFETY: `VaApiFns` holds immutable process-lifetime DSO function pointers.
    unsafe impl Send for VaApiFns {}
    // SAFETY: Same as `Send`.
    unsafe impl Sync for VaApiFns {}

    fn load_va_fns() -> Result<VaApiFns, String> {
        let lib_va = DynLib::open_any(&[c"libva.so.2", c"libva.so"])
            .ok_or_else(|| "libva.so.2 not found".to_owned())?;
        let lib_drm = DynLib::open_any(&[c"libva-drm.so.2", c"libva-drm.so"])
            .ok_or_else(|| "libva-drm.so.2 not found".to_owned())?;

        // SAFETY: Every loaded symbol signature matches `va.h` / `va_drm.h`.
        unsafe {
            Ok(VaApiFns {
                va_get_display_drm: lib_drm
                    .load_sym(c"vaGetDisplayDRM")
                    .ok_or_else(|| "missing vaGetDisplayDRM".to_owned())?,
                va_initialize: lib_va
                    .load_sym(c"vaInitialize")
                    .ok_or_else(|| "missing vaInitialize".to_owned())?,
                va_terminate: lib_va
                    .load_sym(c"vaTerminate")
                    .ok_or_else(|| "missing vaTerminate".to_owned())?,
                va_query_config_entrypoints: lib_va
                    .load_sym(c"vaQueryConfigEntrypoints")
                    .ok_or_else(|| "missing vaQueryConfigEntrypoints".to_owned())?,
                va_get_config_attributes: lib_va
                    .load_sym(c"vaGetConfigAttributes")
                    .ok_or_else(|| "missing vaGetConfigAttributes".to_owned())?,
                va_create_config: lib_va
                    .load_sym(c"vaCreateConfig")
                    .ok_or_else(|| "missing vaCreateConfig".to_owned())?,
                va_destroy_config: lib_va
                    .load_sym(c"vaDestroyConfig")
                    .ok_or_else(|| "missing vaDestroyConfig".to_owned())?,
                va_create_surfaces: lib_va
                    .load_sym(c"vaCreateSurfaces")
                    .ok_or_else(|| "missing vaCreateSurfaces".to_owned())?,
                va_destroy_surfaces: lib_va
                    .load_sym(c"vaDestroySurfaces")
                    .ok_or_else(|| "missing vaDestroySurfaces".to_owned())?,
                va_create_context: lib_va
                    .load_sym(c"vaCreateContext")
                    .ok_or_else(|| "missing vaCreateContext".to_owned())?,
                va_destroy_context: lib_va
                    .load_sym(c"vaDestroyContext")
                    .ok_or_else(|| "missing vaDestroyContext".to_owned())?,
                va_create_buffer: lib_va
                    .load_sym(c"vaCreateBuffer")
                    .ok_or_else(|| "missing vaCreateBuffer".to_owned())?,
                va_destroy_buffer: lib_va
                    .load_sym(c"vaDestroyBuffer")
                    .ok_or_else(|| "missing vaDestroyBuffer".to_owned())?,
                va_map_buffer: lib_va
                    .load_sym(c"vaMapBuffer")
                    .ok_or_else(|| "missing vaMapBuffer".to_owned())?,
                va_unmap_buffer: lib_va
                    .load_sym(c"vaUnmapBuffer")
                    .ok_or_else(|| "missing vaUnmapBuffer".to_owned())?,
                va_begin_picture: lib_va
                    .load_sym(c"vaBeginPicture")
                    .ok_or_else(|| "missing vaBeginPicture".to_owned())?,
                va_render_picture: lib_va
                    .load_sym(c"vaRenderPicture")
                    .ok_or_else(|| "missing vaRenderPicture".to_owned())?,
                va_end_picture: lib_va
                    .load_sym(c"vaEndPicture")
                    .ok_or_else(|| "missing vaEndPicture".to_owned())?,
                va_sync_surface: lib_va
                    .load_sym(c"vaSyncSurface")
                    .ok_or_else(|| "missing vaSyncSurface".to_owned())?,
                va_derive_image: lib_va.load_sym(c"vaDeriveImage"),
                va_create_image: lib_va
                    .load_sym(c"vaCreateImage")
                    .ok_or_else(|| "missing vaCreateImage".to_owned())?,
                va_destroy_image: lib_va
                    .load_sym(c"vaDestroyImage")
                    .ok_or_else(|| "missing vaDestroyImage".to_owned())?,
                va_put_image: lib_va
                    .load_sym(c"vaPutImage")
                    .ok_or_else(|| "missing vaPutImage".to_owned())?,
                va_query_image_formats: lib_va
                    .load_sym(c"vaQueryImageFormats")
                    .ok_or_else(|| "missing vaQueryImageFormats".to_owned())?,
                va_max_num_image_formats: lib_va
                    .load_sym(c"vaMaxNumImageFormats")
                    .ok_or_else(|| "missing vaMaxNumImageFormats".to_owned())?,
            })
        }
    }

    fn fns() -> Result<&'static VaApiFns, String> {
        static FNS: OnceLock<Result<VaApiFns, String>> = OnceLock::new();
        FNS.get_or_init(load_va_fns).as_ref().map_err(Clone::clone)
    }

    #[derive(Clone, Debug)]
    struct VaapiProbeMatch {
        render_node: String,
        profile: VaH264ProfileChoice,
        entrypoint: i32,
        rc_mode: u32,
        packed_headers: u32,
        nv12_format: VaImageFormat,
    }

    fn find_nv12_image_format(va: &VaApiFns, dpy: VaDisplay) -> Option<VaImageFormat> {
        // SAFETY: `dpy` is initialized.
        let max_cnt = unsafe { (va.va_max_num_image_formats)(dpy) };
        if max_cnt <= 0 {
            return None;
        }
        let cap = (max_cnt as usize).min(64);
        let mut formats = vec![VaImageFormat::default(); cap];
        let mut actual = 0;
        // SAFETY: `formats` has capacity `cap`.
        let st = unsafe { (va.va_query_image_formats)(dpy, formats.as_mut_ptr(), &mut actual) };
        if st != VA_STATUS_SUCCESS {
            return None;
        }
        formats[..(actual as usize).min(cap)]
            .iter()
            .find(|f| f.fourcc == VA_FOURCC_NV12)
            .copied()
    }

    fn probe_node_for_h264(va: &VaApiFns, node_path: &str) -> Option<VaapiProbeMatch> {
        let drm_file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(node_path)
            .ok()?;
        // SAFETY: `drm_file` is an open DRM render node fd.
        let dpy = unsafe { (va.va_get_display_drm)(drm_file.as_raw_fd()) };
        if dpy.is_null() {
            return None;
        }
        let mut maj = 0;
        let mut min = 0;
        // SAFETY: `dpy` is valid; terminates below via guard.
        if unsafe { (va.va_initialize)(dpy, &mut maj, &mut min) } != VA_STATUS_SUCCESS {
            return None;
        }
        struct DpyGuard<'a>(&'a VaApiFns, VaDisplay);
        impl Drop for DpyGuard<'_> {
            fn drop(&mut self) {
                // SAFETY: `self.1` was initialized.
                unsafe {
                    let _ = (self.0.va_terminate)(self.1);
                }
            }
        }
        let _dpy_guard = DpyGuard(va, dpy);

        let nv12_format = find_nv12_image_format(va, dpy)?;

        let profiles = [
            VaH264ProfileChoice::High,
            VaH264ProfileChoice::Main,
            VaH264ProfileChoice::ConstrainedBaseline,
        ];
        let entrypoints = [VA_ENTRYPOINT_ENC_SLICE_LP, VA_ENTRYPOINT_ENC_SLICE];

        for profile in profiles {
            let mut ep_buf = [0i32; 16];
            let mut num_eps = 0;
            // SAFETY: `ep_buf` holds up to 16 entrypoints.
            if unsafe {
                (va.va_query_config_entrypoints)(
                    dpy,
                    profile.va_profile(),
                    ep_buf.as_mut_ptr(),
                    &mut num_eps,
                )
            } != VA_STATUS_SUCCESS
            {
                continue;
            }
            let supported_eps = &ep_buf[..(num_eps.max(0) as usize).min(ep_buf.len())];
            for ep in entrypoints {
                if !supported_eps.contains(&ep) {
                    continue;
                }
                let mut attribs = [
                    VaConfigAttrib {
                        type_: VA_CONFIG_ATTRIB_RT_FORMAT,
                        value: 0,
                    },
                    VaConfigAttrib {
                        type_: VA_CONFIG_ATTRIB_RATE_CONTROL,
                        value: 0,
                    },
                    VaConfigAttrib {
                        type_: VA_CONFIG_ATTRIB_ENC_PACKED_HEADERS,
                        value: 0,
                    },
                ];
                // SAFETY: Queries RT format, rate-control modes, and packed header requirements.
                if unsafe {
                    (va.va_get_config_attributes)(
                        dpy,
                        profile.va_profile(),
                        ep,
                        attribs.as_mut_ptr(),
                        attribs.len() as i32,
                    )
                } != VA_STATUS_SUCCESS
                {
                    continue;
                }
                let rt_val = attribs[0].value;
                if rt_val == VA_ATTRIB_NOT_SUPPORTED || (rt_val & VA_RT_FORMAT_YUV420) == 0 {
                    continue;
                }
                let rc_avail = attribs[1].value;
                let rc_mode = if rc_avail != VA_ATTRIB_NOT_SUPPORTED {
                    if (rc_avail & VA_RC_CBR) != 0 {
                        VA_RC_CBR
                    } else if (rc_avail & VA_RC_VBR) != 0 {
                        VA_RC_VBR
                    } else if (rc_avail & VA_RC_CQP) != 0 {
                        VA_RC_CQP
                    } else {
                        continue;
                    }
                } else {
                    VA_RC_CBR
                };
                let packed_headers = if attribs[2].value == VA_ATTRIB_NOT_SUPPORTED {
                    0
                } else {
                    attribs[2].value
                };
                return Some(VaapiProbeMatch {
                    render_node: node_path.to_owned(),
                    profile,
                    entrypoint: ep,
                    rc_mode,
                    packed_headers,
                    nv12_format,
                });
            }
        }
        None
    }

    fn probe_vaapi_match_cached() -> Option<&'static VaapiProbeMatch> {
        static PROBE: OnceLock<Option<VaapiProbeMatch>> = OnceLock::new();
        PROBE
            .get_or_init(|| {
                let va = fns().ok()?;
                for node in list_ranked_linux_vaapi_render_nodes() {
                    if let Some(m) = probe_node_for_h264(va, &node) {
                        // Self-test a single 256x144 IDR encode so broken drivers don't pass probe.
                        let test_params = LinuxEncodeParams {
                            width: 256,
                            height: 144,
                            fps: 30,
                            bitrate_bps: 500_000,
                            qp_bounds: None,
                            prefer_hevc: false,
                            target_codec: kuku_proto::VideoFrameCodec::H264AnnexB,
                            stream_tag: "vaapi-probe",
                            high_compression: true,
                        };
                        if let Ok(mut enc) = VaapiEncoder::new_from_match(va, m.clone(), &test_params) {
                            let y_len = 256 * 144;
                            let mut nv12 = vec![0x80u8; y_len * 3 / 2];
                            nv12[..y_len].fill(0x10);
                            if let Ok((au, is_key, _, _)) =
                                enc.encode_nv12_slot(Some(&nv12), 256, 144, true)
                                && !au.is_empty()
                                && is_key
                                && !find_annex_b_start_codes(&au).is_empty()
                            {
                                return Some(m);
                            }
                        }
                    }
                }
                None
            })
            .as_ref()
    }

    pub(crate) fn probe_h264_support() -> bool {
        probe_vaapi_match_cached().is_some()
    }

    pub(crate) struct VaapiEncoder {
        va: &'static VaApiFns,
        _drm_file: File,
        dpy: VaDisplay,
        config_id: VaConfigId,
        context_id: VaContextId,
        input_surface: VaSurfaceId,
        recon_surfaces: [VaSurfaceId; 2],
        recon_idx: usize,
        coded_buf: VaBufferId,
        upload_image: Option<VaImage>,
        profile: VaH264ProfileChoice,
        entrypoint: i32,
        rc_mode: u32,
        packed_headers: u32,
        nv12_format: VaImageFormat,
        stream_tag: &'static str,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        qp_bounds: Option<(u8, u8)>,
        gop_len: u32,
        rc_dirty: bool,
        frame_idx: u64,
        frame_num: u16,
        idr_pic_id: u16,
        prev_ref_pic: Option<VaPictureH264>,
        staging_nv12: Vec<u8>,
    }

    // SAFETY: Each `VaapiEncoder` owns an independent DRM fd + `VADisplay` + `VAContextID`.
    unsafe impl Send for VaapiEncoder {}

    impl Drop for VaapiEncoder {
        fn drop(&mut self) {
            self.release_pipeline_objects();
            if self.config_id != VA_INVALID_ID {
                // SAFETY: `self.config_id` belongs to `self.dpy`.
                unsafe {
                    let _ = (self.va.va_destroy_config)(self.dpy, self.config_id);
                }
                self.config_id = VA_INVALID_ID;
            }
            if !self.dpy.is_null() {
                // SAFETY: `self.dpy` was initialized by `vaInitialize`.
                unsafe {
                    let _ = (self.va.va_terminate)(self.dpy);
                }
                self.dpy = ptr::null_mut();
            }
        }
    }

    impl VaapiEncoder {
        pub(crate) fn new(params: &LinuxEncodeParams) -> Result<Self, String> {
            if params.prefer_hevc {
                return Err("Native VA-API tier serves H.264; HEVC uses NVENC/lavc".into());
            }
            let va = fns()?;
            let matched = probe_vaapi_match_cached()
                .ok_or_else(|| "No working VA-API H.264 render node found".to_owned())?;
            Self::new_from_match(va, matched.clone(), params)
        }

        fn new_from_match(
            va: &'static VaApiFns,
            matched: VaapiProbeMatch,
            params: &LinuxEncodeParams,
        ) -> Result<Self, String> {
            let drm_file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&matched.render_node)
                .map_err(|e| format!("failed to open {}: {e}", matched.render_node))?;
            // SAFETY: `drm_file` is an open DRM render node fd owned by `Self`.
            let dpy = unsafe { (va.va_get_display_drm)(drm_file.as_raw_fd()) };
            if dpy.is_null() {
                return Err("vaGetDisplayDRM returned NULL".to_owned());
            }
            let mut maj = 0;
            let mut min = 0;
            // SAFETY: Initializes `dpy`; `Self::drop` calls `vaTerminate` if `config_id` fails.
            let init_st = unsafe { (va.va_initialize)(dpy, &mut maj, &mut min) };
            if init_st != VA_STATUS_SUCCESS {
                return Err(format!("vaInitialize failed: {init_st}"));
            }

            let mut cfg_attribs = [
                VaConfigAttrib {
                    type_: VA_CONFIG_ATTRIB_RT_FORMAT,
                    value: VA_RT_FORMAT_YUV420,
                },
                VaConfigAttrib {
                    type_: VA_CONFIG_ATTRIB_RATE_CONTROL,
                    value: matched.rc_mode,
                },
            ];
            let mut config_id: VaConfigId = VA_INVALID_ID;
            // SAFETY: Creates VA config on initialized `dpy`.
            let cfg_st = unsafe {
                (va.va_create_config)(
                    dpy,
                    matched.profile.va_profile(),
                    matched.entrypoint,
                    cfg_attribs.as_mut_ptr(),
                    cfg_attribs.len() as i32,
                    &mut config_id,
                )
            };
            if cfg_st != VA_STATUS_SUCCESS || config_id == VA_INVALID_ID {
                // SAFETY: Terminate display on failure before `Self` is constructed.
                unsafe {
                    let _ = (va.va_terminate)(dpy);
                }
                return Err(format!("vaCreateConfig failed: {cfg_st}"));
            }

            let even_w = (params.width & !1).clamp(16, 4096);
            let even_h = (params.height & !1).clamp(16, 4096);
            let eff_fps = params.fps.clamp(5, 144);
            let eff_bps = params.bitrate_bps.clamp(150_000, 100_000_000);
            let gop_len = compute_vaapi_gop_len(eff_fps);
            let nv12_len = (even_w as usize) * (even_h as usize) * 3 / 2;

            let mut enc = Self {
                va,
                _drm_file: drm_file,
                dpy,
                config_id,
                context_id: VA_INVALID_ID,
                input_surface: VA_INVALID_ID,
                recon_surfaces: [VA_INVALID_ID, VA_INVALID_ID],
                recon_idx: 0,
                coded_buf: VA_INVALID_ID,
                upload_image: None,
                profile: matched.profile,
                entrypoint: matched.entrypoint,
                rc_mode: matched.rc_mode,
                packed_headers: matched.packed_headers,
                nv12_format: matched.nv12_format,
                stream_tag: params.stream_tag,
                width: even_w,
                height: even_h,
                fps: eff_fps,
                bitrate_bps: eff_bps,
                qp_bounds: params.qp_bounds,
                gop_len,
                rc_dirty: true,
                frame_idx: 0,
                frame_num: 0,
                idr_pic_id: 0,
                prev_ref_pic: None,
                staging_nv12: vec![0u8; nv12_len],
            };
            enc.allocate_pipeline_objects(even_w, even_h)?;

            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.encoder",
                &format!(
                    "Linux in-process native VA-API initialized: tag={} node={} profile={:?} ep={} rc=0x{:x} size={}x{} fps={} bps={}",
                    enc.stream_tag,
                    matched.render_node,
                    enc.profile,
                    enc.entrypoint,
                    enc.rc_mode,
                    even_w,
                    even_h,
                    eff_fps,
                    eff_bps
                ),
            );
            Ok(enc)
        }

        fn allocate_pipeline_objects(&mut self, w: u32, h: u32) -> Result<(), String> {
            let mut surf_attrib = VaSurfaceAttrib {
                type_: VA_SURFACE_ATTRIB_PIXEL_FORMAT,
                flags: VA_SURFACE_ATTRIB_SETTABLE,
                value: VaGenericValue {
                    value_type: VA_GENERIC_VALUE_TYPE_INTEGER,
                    _pad: 0,
                    value_u64: u64::from(VA_FOURCC_NV12),
                },
            };
            let mut surfaces = [VA_INVALID_ID; 3];
            // SAFETY: Allocates 1 input + 2 ping-pong reconstruction NV12 surfaces.
            let surf_st = unsafe {
                (self.va.va_create_surfaces)(
                    self.dpy,
                    VA_RT_FORMAT_YUV420,
                    w,
                    h,
                    surfaces.as_mut_ptr(),
                    3,
                    &mut surf_attrib,
                    1,
                )
            };
            if surf_st != VA_STATUS_SUCCESS {
                return Err(format!("vaCreateSurfaces({w}x{h}) failed: {surf_st}"));
            }
            self.input_surface = surfaces[0];
            self.recon_surfaces = [surfaces[1], surfaces[2]];

            let mut ctx_id: VaContextId = VA_INVALID_ID;
            // SAFETY: Creates encoder context bound to our 3 surfaces.
            let ctx_st = unsafe {
                (self.va.va_create_context)(
                    self.dpy,
                    self.config_id,
                    w as i32,
                    h as i32,
                    1, // VA_PROGRESSIVE
                    surfaces.as_mut_ptr(),
                    3,
                    &mut ctx_id,
                )
            };
            if ctx_st != VA_STATUS_SUCCESS || ctx_id == VA_INVALID_ID {
                return Err(format!("vaCreateContext({w}x{h}) failed: {ctx_st}"));
            }
            self.context_id = ctx_id;

            let coded_size = (w * h).max(512 * 1024);
            let mut coded_buf: VaBufferId = VA_INVALID_ID;
            // SAFETY: Creates output coded bitstream buffer.
            let cb_st = unsafe {
                (self.va.va_create_buffer)(
                    self.dpy,
                    self.context_id,
                    VA_BUFFER_ENC_CODED,
                    coded_size,
                    1,
                    ptr::null_mut(),
                    &mut coded_buf,
                )
            };
            if cb_st != VA_STATUS_SUCCESS || coded_buf == VA_INVALID_ID {
                return Err(format!("vaCreateBuffer(coded) failed: {cb_st}"));
            }
            self.coded_buf = coded_buf;
            Ok(())
        }

        fn release_pipeline_objects(&mut self) {
            if let Some(img) = self.upload_image.take()
                && img.image_id != VA_INVALID_ID
            {
                // SAFETY: `img` belongs to `self.dpy`.
                unsafe {
                    let _ = (self.va.va_destroy_image)(self.dpy, img.image_id);
                }
            }
            if self.coded_buf != VA_INVALID_ID {
                // SAFETY: `coded_buf` belongs to `self.dpy`.
                unsafe {
                    let _ = (self.va.va_destroy_buffer)(self.dpy, self.coded_buf);
                }
                self.coded_buf = VA_INVALID_ID;
            }
            if self.context_id != VA_INVALID_ID {
                // SAFETY: `context_id` belongs to `self.dpy`.
                unsafe {
                    let _ = (self.va.va_destroy_context)(self.dpy, self.context_id);
                }
                self.context_id = VA_INVALID_ID;
            }
            let mut to_free = Vec::with_capacity(3);
            if self.input_surface != VA_INVALID_ID {
                to_free.push(self.input_surface);
                self.input_surface = VA_INVALID_ID;
            }
            for slot in &mut self.recon_surfaces {
                if *slot != VA_INVALID_ID {
                    to_free.push(*slot);
                    *slot = VA_INVALID_ID;
                }
            }
            if !to_free.is_empty() {
                // SAFETY: All IDs in `to_free` are valid surfaces on `self.dpy`.
                unsafe {
                    let _ = (self.va.va_destroy_surfaces)(
                        self.dpy,
                        to_free.as_mut_ptr(),
                        to_free.len() as i32,
                    );
                }
            }
        }

        fn copy_nv12_into_va_image(&self, img: &VaImage, nv12: &[u8]) -> Result<(), String> {
            let wu = self.width as usize;
            let hu = self.height as usize;
            let y_len = wu * hu;
            if nv12.len() < y_len + y_len / 2 {
                return Err("NV12 slice shorter than expected dimensions".into());
            }
            let mut raw_ptr: *mut c_void = ptr::null_mut();
            // SAFETY: Maps `img.buf` on `self.dpy`.
            let map_st = unsafe { (self.va.va_map_buffer)(self.dpy, img.buf, &mut raw_ptr) };
            if map_st != VA_STATUS_SUCCESS || raw_ptr.is_null() {
                return Err(format!("vaMapBuffer(image) failed: {map_st}"));
            }
            struct UnmapGuard<'a>(&'a VaApiFns, VaDisplay, VaBufferId);
            impl Drop for UnmapGuard<'_> {
                fn drop(&mut self) {
                    // SAFETY: Paired unmap on `self.2`.
                    unsafe {
                        let _ = (self.0.va_unmap_buffer)(self.1, self.2);
                    }
                }
            }
            let _unmap = UnmapGuard(self.va, self.dpy, img.buf);

            let dst_base = raw_ptr.cast::<u8>();
            let y_off = img.offsets[0] as usize;
            let y_pitch = img.pitches[0] as usize;
            let uv_off = img.offsets[1] as usize;
            let uv_pitch = img.pitches[1] as usize;
            if y_pitch < wu || uv_pitch < wu {
                return Err(format!(
                    "unexpected VAImage pitches y={y_pitch} uv={uv_pitch} for width={wu}"
                ));
            }
            if y_off + y_pitch * hu > img.data_size as usize
                || uv_off + uv_pitch * (hu / 2) > img.data_size as usize
            {
                return Err("VAImage data_size smaller than expected planes".into());
            }

            // SAFETY: Bounds checked against `img.data_size` above.
            unsafe {
                if y_pitch == wu {
                    ptr::copy_nonoverlapping(nv12.as_ptr(), dst_base.add(y_off), y_len);
                } else {
                    for row in 0..hu {
                        ptr::copy_nonoverlapping(
                            nv12[row * wu..].as_ptr(),
                            dst_base.add(y_off + row * y_pitch),
                            wu,
                        );
                    }
                }
                let uv_src = &nv12[y_len..];
                let uv_rows = hu / 2;
                if uv_pitch == wu {
                    ptr::copy_nonoverlapping(uv_src.as_ptr(), dst_base.add(uv_off), uv_rows * wu);
                } else {
                    for row in 0..uv_rows {
                        ptr::copy_nonoverlapping(
                            uv_src[row * wu..].as_ptr(),
                            dst_base.add(uv_off + row * uv_pitch),
                            wu,
                        );
                    }
                }
            }
            Ok(())
        }

        fn upload_nv12_to_surface(&mut self, nv12: &[u8]) -> Result<(), String> {
            // Prefer cached staging `VAImage` (`vaCreateImage` once + `vaPutImage` DMA upload)
            // before `vaDeriveImage` + `vaDestroyImage`, avoiding Intel iHD per-frame tiled WC
            // mapping stalls and ioctl churn at 4K60.
            let mut put_err: Option<String> = None;
            if self.upload_image.is_none() {
                let mut img = VaImage::default();
                let mut fmt = self.nv12_format;
                // SAFETY: Creates reusable staging `VAImage` for `vaPutImage`.
                let st = unsafe {
                    (self.va.va_create_image)(
                        self.dpy,
                        &mut fmt,
                        self.width as i32,
                        self.height as i32,
                        &mut img,
                    )
                };
                if st == VA_STATUS_SUCCESS {
                    self.upload_image = Some(img);
                } else {
                    put_err = Some(format!("vaCreateImage(NV12) failed: {st}"));
                }
            }

            if let Some(img) = self.upload_image {
                let copy_res = self.copy_nv12_into_va_image(&img, nv12);
                let upload_res = copy_res.and_then(|()| {
                    // SAFETY: Uploads `VAImage` into `self.input_surface`.
                    let put_st = unsafe {
                        (self.va.va_put_image)(
                            self.dpy,
                            self.input_surface,
                            img.image_id,
                            0,
                            0,
                            self.width,
                            self.height,
                            0,
                            0,
                            self.width,
                            self.height,
                        )
                    };
                    if put_st == VA_STATUS_SUCCESS {
                        Ok(())
                    } else {
                        Err(format!("vaPutImage failed: {put_st}"))
                    }
                });
                match upload_res {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        if let Some(stale) = self.upload_image.take() {
                            // SAFETY: Destroy broken staging `VAImage` before fallback.
                            unsafe {
                                let _ = (self.va.va_destroy_image)(self.dpy, stale.image_id);
                            }
                        }
                        put_err = Some(e);
                    }
                }
            }

            if let Some(derive_fn) = self.va.va_derive_image {
                let mut img = VaImage::default();
                // SAFETY: Fallback direct image mapping onto `input_surface` if `vaPutImage` failed.
                if unsafe { derive_fn(self.dpy, self.input_surface, &mut img) } == VA_STATUS_SUCCESS
                {
                    let res = if img.format.fourcc == VA_FOURCC_NV12 && img.num_planes >= 2 {
                        self.copy_nv12_into_va_image(&img, nv12)
                    } else {
                        Err("derived VAImage not NV12".into())
                    };
                    // SAFETY: Always destroy derived image immediately after writing.
                    unsafe {
                        let _ = (self.va.va_destroy_image)(self.dpy, img.image_id);
                    }
                    if res.is_ok() {
                        return Ok(());
                    }
                }
            }

            Err(put_err.unwrap_or_else(|| "VA upload image unavailable".to_owned()))
        }

        fn create_temp_buffer<T>(
            &self,
            buf_type: i32,
            data: &T,
            render_bufs: &mut Vec<VaBufferId>,
        ) -> Result<(), String> {
            let mut id: VaBufferId = VA_INVALID_ID;
            // SAFETY: `data` is a `#[repr(C)]` POD struct whose bytes are copied by libva.
            let st = unsafe {
                (self.va.va_create_buffer)(
                    self.dpy,
                    self.context_id,
                    buf_type,
                    std::mem::size_of::<T>() as u32,
                    1,
                    (data as *const T).cast::<c_void>().cast_mut(),
                    &mut id,
                )
            };
            if st != VA_STATUS_SUCCESS || id == VA_INVALID_ID {
                return Err(format!("vaCreateBuffer(type={buf_type}) failed: {st}"));
            }
            render_bufs.push(id);
            Ok(())
        }

        fn push_packed_header(
            &self,
            header_type: u32,
            bytes: &[u8],
            bit_length: u32,
            render_bufs: &mut Vec<VaBufferId>,
        ) -> Result<(), String> {
            let param = VaEncPackedHeaderParameterBuffer {
                type_: header_type,
                bit_length,
                has_emulation_bytes: 1,
                ..Default::default()
            };
            self.create_temp_buffer(VA_BUFFER_ENC_PACKED_HEADER_PARAM, &param, render_bufs)?;
            let mut data_id: VaBufferId = VA_INVALID_ID;
            // SAFETY: Copies `bytes.len()` bytes into VA packed header buffer.
            let st = unsafe {
                (self.va.va_create_buffer)(
                    self.dpy,
                    self.context_id,
                    VA_BUFFER_ENC_PACKED_HEADER_DATA,
                    bytes.len() as u32,
                    1,
                    bytes.as_ptr().cast::<c_void>().cast_mut(),
                    &mut data_id,
                )
            };
            if st != VA_STATUS_SUCCESS || data_id == VA_INVALID_ID {
                return Err(format!(
                    "vaCreateBuffer(packed_data={header_type}) failed: {st}"
                ));
            }
            render_bufs.push(data_id);
            Ok(())
        }
    }

    impl LinuxVideoEncoderBackend for VaapiEncoder {
        fn backend_kind(&self) -> LinuxBackendKind {
            LinuxBackendKind::InProcessVaapi
        }

        fn is_hevc(&self) -> bool {
            false
        }

        fn is_hardware_accelerated(&self) -> bool {
            true
        }

        fn supports_zero_restart_reconfig(&self) -> bool {
            true
        }

        fn acquire_nv12_write_slot(&mut self, w: u32, h: u32) -> Option<&mut [u8]> {
            let even_w = (w & !1).clamp(16, 4096);
            let even_h = (h & !1).clamp(16, 4096);
            if (even_w != self.width || even_h != self.height)
                && self.reconfigure_dimensions(even_w, even_h).is_err()
            {
                return None;
            }
            let needed = (self.width as usize) * (self.height as usize) * 3 / 2;
            if self.staging_nv12.len() != needed {
                self.staging_nv12.resize(needed, 0);
            }
            Some(&mut self.staging_nv12)
        }

        fn encode_nv12_slot(
            &mut self,
            nv12: Option<&[u8]>,
            w: u32,
            h: u32,
            force_keyframe: bool,
        ) -> Result<EncodedAccessUnit, String> {
            let even_w = (w & !1).clamp(16, 4096);
            let even_h = (h & !1).clamp(16, 4096);
            if even_w != self.width || even_h != self.height {
                self.reconfigure_dimensions(even_w, even_h)?;
            }
            if let Some(buf) = nv12 {
                self.upload_nv12_to_surface(buf)?;
            } else {
                let tmp = std::mem::take(&mut self.staging_nv12);
                let res = self.upload_nv12_to_surface(&tmp);
                self.staging_nv12 = tmp;
                res?;
            }

            let is_idr =
                force_keyframe || self.frame_idx == 0 || u32::from(self.frame_num) >= self.gop_len;
            if is_idr {
                self.frame_num = 0;
                self.idr_pic_id = self.idr_pic_id.wrapping_add(1) & 0x7fff;
                self.prev_ref_pic = None;
            }

            let level_idc = h264_level_idc_for_dims(self.width, self.height);
            let mb_count = self.width.div_ceil(16) * self.height.div_ceil(16);

            let mut render_bufs: Vec<VaBufferId> = Vec::with_capacity(14);
            struct BufGuard<'a> {
                va: &'a VaApiFns,
                dpy: VaDisplay,
                ids: Vec<VaBufferId>,
            }
            impl Drop for BufGuard<'_> {
                fn drop(&mut self) {
                    for &id in &self.ids {
                        // SAFETY: Each `id` is a temporary parameter buffer on `self.dpy`.
                        unsafe {
                            let _ = (self.va.va_destroy_buffer)(self.dpy, id);
                        }
                    }
                }
            }

            if is_idr {
                let mut seq = VaEncSeqParamH264Raw::default();
                seq.configure(
                    level_idc,
                    self.gop_len,
                    self.bitrate_bps,
                    self.width,
                    self.height,
                    self.fps,
                    LOG2_MAX_FRAME_NUM_MINUS4,
                );
                self.create_temp_buffer(VA_BUFFER_ENC_SEQUENCE_PARAM, &seq, &mut render_bufs)?;

                if (self.packed_headers & VA_ENC_PACKED_HEADER_SEQUENCE) != 0 {
                    let (sps, sps_bits) = build_h264_sps_nal(
                        self.profile,
                        level_idc,
                        self.width,
                        self.height,
                        self.fps,
                        LOG2_MAX_FRAME_NUM_MINUS4,
                    );
                    self.push_packed_header(
                        VA_ENC_PACKED_HEADER_TYPE_SEQUENCE,
                        &sps,
                        sps_bits,
                        &mut render_bufs,
                    )?;
                }
                if (self.packed_headers & VA_ENC_PACKED_HEADER_PICTURE) != 0 {
                    let (pps, pps_bits) = build_h264_pps_nal(self.profile);
                    self.push_packed_header(
                        VA_ENC_PACKED_HEADER_TYPE_PICTURE,
                        &pps,
                        pps_bits,
                        &mut render_bufs,
                    )?;
                }
            }

            if self.rc_dirty || is_idr || self.frame_idx == 0 {
                let _ = VA_RC_FLAG_RESET;
                let (min_qp, max_qp) = self
                    .qp_bounds
                    .map(|(lo, hi)| (u32::from(lo.min(51)), u32::from(hi.max(lo).min(51))))
                    .unwrap_or((16, 46));
                let init_qp = ((min_qp + max_qp) / 2).clamp(14, 34);
                let rc_buf = VaMiscRateControlBuf {
                    hdr_type: VA_ENC_MISC_TYPE_RATE_CONTROL,
                    data: VaEncMiscParameterRateControl {
                        bits_per_second: self.bitrate_bps,
                        target_percentage: 95,
                        window_size: 500,
                        initial_qp: init_qp,
                        min_qp,
                        max_qp,
                        rc_flags: VA_RC_FLAG_DISABLE_FRAME_SKIP,
                        ..Default::default()
                    },
                };
                self.create_temp_buffer(VA_BUFFER_ENC_MISC_PARAM, &rc_buf, &mut render_bufs)?;

                let hrd_size = (self.bitrate_bps / 2).max(150_000);
                let hrd_buf = VaMiscHrdBuf {
                    hdr_type: VA_ENC_MISC_TYPE_HRD,
                    data: VaEncMiscParameterHrd {
                        initial_buffer_fullness: hrd_size / 2,
                        buffer_size: hrd_size,
                        ..Default::default()
                    },
                };
                self.create_temp_buffer(VA_BUFFER_ENC_MISC_PARAM, &hrd_buf, &mut render_bufs)?;

                let fps_buf = VaMiscFrameRateBuf {
                    hdr_type: VA_ENC_MISC_TYPE_FRAME_RATE,
                    data: VaEncMiscParameterFrameRate {
                        framerate: self.fps,
                        ..Default::default()
                    },
                };
                self.create_temp_buffer(VA_BUFFER_ENC_MISC_PARAM, &fps_buf, &mut render_bufs)?;
                self.rc_dirty = false;
            }

            if (self.packed_headers & VA_ENC_PACKED_HEADER_RAW_DATA) != 0 {
                let (aud, aud_bits) = build_h264_aud_nal(is_idr);
                self.push_packed_header(
                    VA_ENC_PACKED_HEADER_TYPE_RAW_DATA,
                    &aud,
                    aud_bits,
                    &mut render_bufs,
                )?;
            }

            let poc = i32::from(self.frame_num) * 2;
            let curr_pic = VaPictureH264 {
                picture_id: self.recon_surfaces[self.recon_idx],
                frame_idx: u32::from(self.frame_num),
                flags: VA_PICTURE_H264_SHORT_TERM_REFERENCE,
                top_field_order_cnt: poc,
                bottom_field_order_cnt: poc,
                va_reserved: [0; 4],
            };
            let mut pic = VaEncPicParamH264Raw::default();
            pic.configure(
                &curr_pic,
                self.prev_ref_pic.as_ref(),
                self.coded_buf,
                self.frame_num,
                is_idr,
                self.profile.use_cabac(),
                self.profile.use_8x8(),
                false,
            );
            self.create_temp_buffer(VA_BUFFER_ENC_PICTURE_PARAM, &pic, &mut render_bufs)?;

            if (self.packed_headers & VA_ENC_PACKED_HEADER_SLICE) != 0 {
                let (slice_hdr, slice_bits) = build_h264_slice_header_nal(
                    self.profile,
                    self.frame_num,
                    LOG2_MAX_FRAME_NUM_MINUS4,
                    is_idr,
                    self.idr_pic_id,
                );
                self.push_packed_header(
                    VA_ENC_PACKED_HEADER_TYPE_SLICE,
                    &slice_hdr,
                    slice_bits,
                    &mut render_bufs,
                )?;
            }

            let mut slice = VaEncSliceParamH264Raw::default();
            slice.configure(mb_count, is_idr, self.idr_pic_id, self.prev_ref_pic.as_ref());
            self.create_temp_buffer(VA_BUFFER_ENC_SLICE_PARAM, &slice, &mut render_bufs)?;

            let mut buf_guard = BufGuard {
                va: self.va,
                dpy: self.dpy,
                ids: render_bufs,
            };

            // SAFETY: Submits picture encoding command buffers for `self.input_surface`.
            let begin_st =
                unsafe { (self.va.va_begin_picture)(self.dpy, self.context_id, self.input_surface) };
            if begin_st != VA_STATUS_SUCCESS {
                return Err(format!("vaBeginPicture failed: {begin_st}"));
            }
            // SAFETY: `buf_guard.ids` holds valid VA buffer IDs on `self.dpy`.
            let render_st = unsafe {
                (self.va.va_render_picture)(
                    self.dpy,
                    self.context_id,
                    buf_guard.ids.as_mut_ptr(),
                    buf_guard.ids.len() as i32,
                )
            };
            if render_st != VA_STATUS_SUCCESS {
                // SAFETY: Close picture state before failing.
                unsafe {
                    let _ = (self.va.va_end_picture)(self.dpy, self.context_id);
                }
                return Err(format!("vaRenderPicture failed: {render_st}"));
            }
            // SAFETY: Completes picture submission.
            let end_st = unsafe { (self.va.va_end_picture)(self.dpy, self.context_id) };
            drop(buf_guard);
            if end_st != VA_STATUS_SUCCESS {
                return Err(format!("vaEndPicture failed: {end_st}"));
            }
            // SAFETY: Waits for surface encoding completion before mapping coded bitstream.
            let sync_st = unsafe { (self.va.va_sync_surface)(self.dpy, self.input_surface) };
            if sync_st != VA_STATUS_SUCCESS {
                return Err(format!("vaSyncSurface failed: {sync_st}"));
            }

            let mut seg_ptr: *mut c_void = ptr::null_mut();
            // SAFETY: Maps `self.coded_buf` containing linked `VaCodedBufferSegment` list.
            let map_st = unsafe { (self.va.va_map_buffer)(self.dpy, self.coded_buf, &mut seg_ptr) };
            if map_st != VA_STATUS_SUCCESS {
                return Err(format!("vaMapBuffer(coded_buf) failed: {map_st}"));
            }
            let mut out = Vec::new();
            let mut cur = seg_ptr.cast::<VaCodedBufferSegment>();
            while !cur.is_null() {
                // SAFETY: `cur` is a valid segment in VA mapped memory until `vaUnmapBuffer`.
                let seg = unsafe { &*cur };
                if seg.size > 0 && !seg.buf.is_null() {
                    let bit_off_bytes = (seg.bit_offset / 8) as usize;
                    // SAFETY: VA coded segment buffer spans at least `bit_off_bytes + seg.size`.
                    let slice = unsafe {
                        std::slice::from_raw_parts(
                            seg.buf.cast::<u8>().add(bit_off_bytes),
                            seg.size as usize,
                        )
                    };
                    out.extend_from_slice(slice);
                }
                cur = seg.next;
            }
            // SAFETY: Unmaps `self.coded_buf`.
            unsafe {
                let _ = (self.va.va_unmap_buffer)(self.dpy, self.coded_buf);
            }

            if is_idr && !out.is_empty() {
                let starts = find_annex_b_start_codes(&out);
                let has_sps = starts
                    .iter()
                    .any(|&(_, n)| n < out.len() && (out[n] & 0x1f) == 7);
                if !has_sps {
                    let (sps, _) = build_h264_sps_nal(
                        self.profile,
                        level_idc,
                        self.width,
                        self.height,
                        self.fps,
                        LOG2_MAX_FRAME_NUM_MINUS4,
                    );
                    let (pps, _) = build_h264_pps_nal(self.profile);
                    let mut prefixed = Vec::with_capacity(sps.len() + pps.len() + out.len());
                    prefixed.extend_from_slice(&sps);
                    prefixed.extend_from_slice(&pps);
                    prefixed.extend_from_slice(&out);
                    out = prefixed;
                }
            }

            self.prev_ref_pic = Some(curr_pic);
            self.recon_idx ^= 1;
            let max_fn = 1u16 << (LOG2_MAX_FRAME_NUM_MINUS4 + 4);
            self.frame_num = (self.frame_num + 1) % max_fn;
            self.frame_idx = self.frame_idx.wrapping_add(1);

            Ok((out, is_idr, self.width, self.height))
        }

        fn set_bitrate_live(&mut self, bitrate_bps: u32) -> Result<(), String> {
            let eff = bitrate_bps.clamp(150_000, 100_000_000);
            if eff.abs_diff(self.bitrate_bps) >= 50_000 {
                self.bitrate_bps = eff;
                self.rc_dirty = true;
            }
            Ok(())
        }

        fn set_fps_live(&mut self, fps: u32) -> Result<(), String> {
            let eff = fps.clamp(5, 144);
            if eff != self.fps {
                self.fps = eff;
                self.gop_len = compute_vaapi_gop_len(eff);
                self.rc_dirty = true;
            }
            Ok(())
        }

        fn set_qp_bounds_live(&mut self, qp_min: u8, qp_max: u8) -> Result<(), String> {
            let next = Some((qp_min, qp_max));
            if self.qp_bounds != next {
                self.qp_bounds = next;
                self.rc_dirty = true;
            }
            Ok(())
        }

        fn reconfigure_dimensions(&mut self, width: u32, height: u32) -> Result<(), String> {
            let even_w = (width & !1).clamp(16, 4096);
            let even_h = (height & !1).clamp(16, 4096);
            if even_w == self.width && even_h == self.height {
                return Ok(());
            }
            self.release_pipeline_objects();
            self.width = even_w;
            self.height = even_h;
            let nv12_len = (even_w as usize) * (even_h as usize) * 3 / 2;
            if self.staging_nv12.len() != nv12_len {
                self.staging_nv12.resize(nv12_len, 0);
            }
            self.frame_idx = 0;
            self.frame_num = 0;
            self.prev_ref_pic = None;
            self.rc_dirty = true;
            self.allocate_pipeline_objects(even_w, even_h)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::vaapi_abi::{
        H264_VUI_FIXED_NUM_UNITS_IN_TICK, H264_VUI_FIXED_TIME_SCALE, VaEncSeqParamH264Raw,
        VaH264ProfileChoice, build_h264_sps_nal, h264_level_idc_for_dims,
    };
    use super::compute_vaapi_gop_len;

    #[test]
    fn vaapi_live_fps_shift_updates_gop_while_keeping_sps_invariant() {
        let level_idc = h264_level_idc_for_dims(1920, 1080);
        let (initial_sps, initial_bits) =
            build_h264_sps_nal(VaH264ProfileChoice::High, level_idc, 1920, 1080, 60, 4);
        let mut initial_seq = VaEncSeqParamH264Raw::default();
        initial_seq.configure(level_idc, compute_vaapi_gop_len(60), 8_000_000, 1920, 1080, 60, 4);

        for fps in [5u32, 15, 30, 60, 120, 144] {
            let gop = compute_vaapi_gop_len(fps);
            assert!((300..=3600).contains(&gop));
            let (sps, bits) =
                build_h264_sps_nal(VaH264ProfileChoice::High, level_idc, 1920, 1080, fps, 4);
            assert_eq!(sps, initial_sps);
            assert_eq!(bits, initial_bits);

            let mut seq = VaEncSeqParamH264Raw::default();
            seq.configure(level_idc, gop, 8_000_000, 1920, 1080, fps, 4);
            assert_eq!(seq.bytes[1088..1116], initial_seq.bytes[1088..1116]);
            assert_eq!(
                u32::from_ne_bytes(seq.bytes[1108..1112].try_into().unwrap()),
                H264_VUI_FIXED_NUM_UNITS_IN_TICK
            );
            assert_eq!(
                u32::from_ne_bytes(seq.bytes[1112..1116].try_into().unwrap()),
                H264_VUI_FIXED_TIME_SCALE
            );
        }
    }
}
