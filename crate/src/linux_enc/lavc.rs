//! Tier 3 Linux In-Process `dlopen` `libavcodec` + `libavutil` Encoder (`M2`).
//!
//! Dynamically loads matched `(libavcodec.so.{62..58}, libavutil.so.{60..56})` pairs at runtime
//! (zero `-dev` headers, zero `DT_NEEDED`, excluded on `target_env = "musl"`), configures all
//! options through `av_opt_set*` reflection, validates `AVFrame`/`AVPacket` layout via a 2-frame
//! startup self-test probe, and encodes in-process with zero OS pipes or child processes.

#[cfg(all(target_os = "linux", not(target_env = "musl")))]
pub(crate) mod imp {
    use std::collections::VecDeque;
    use std::ffi::{CString, c_char, c_int, c_void};
    use std::ptr;
    use std::sync::{Mutex, OnceLock};

    use super::super::dl_loader::sys::DynLib;
    use super::super::ffmpeg_cli::{LinuxNvencProfile, find_annex_b_start_codes};
    use super::super::lavc_abi::{
        AV_OPT_SEARCH_CHILDREN, AV_PICTURE_TYPE_I, AV_PICTURE_TYPE_NONE, AV_PIX_FMT_NV12,
        AV_PKT_FLAG_KEY, AVERROR_EOF, AvRational, FnAvFrameAlloc, FnAvFrameFree,
        FnAvFrameGetBuffer, FnAvFrameMakeWritable, FnAvOptSet, FnAvOptSetImageSize, FnAvOptSetInt,
        FnAvOptSetPixelFmt, FnAvOptSetQ, FnAvPacketAlloc, FnAvPacketFree, FnAvPacketUnref,
        FnAvcodecAllocContext3, FnAvcodecFindEncoderByName, FnAvcodecFreeContext, FnAvcodecOpen2,
        FnAvcodecReceivePacket, FnAvcodecSendFrame, FnAvcodecVersion, FnAvutilVersion,
        LAVC_SONAME_PAIRS, LavcFrameLayout, LavcPacketView, averror_eagain,
    };
    use super::super::{EncodedAccessUnit, LinuxBackendKind, LinuxEncodeParams, LinuxVideoEncoderBackend};

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum LavcCodecKind {
        Av1Nvenc,
        Av1Qsv,
        Libsvtav1,
        HevcNvenc,
        HevcQsv,
        Libx265,
        Vp9Qsv,
        LibvpxVp9,
        H264Nvenc,
        H264Qsv,
        Libx264,
    }

    impl LavcCodecKind {
        const fn ffmpeg_name(self) -> &'static str {
            match self {
                Self::Av1Nvenc => "av1_nvenc",
                Self::Av1Qsv => "av1_qsv",
                Self::Libsvtav1 => "libsvtav1",
                Self::HevcNvenc => "hevc_nvenc",
                Self::HevcQsv => "hevc_qsv",
                Self::Libx265 => "libx265",
                Self::Vp9Qsv => "vp9_qsv",
                Self::LibvpxVp9 => "libvpx-vp9",
                Self::H264Nvenc => "h264_nvenc",
                Self::H264Qsv => "h264_qsv",
                Self::Libx264 => "libx264",
            }
        }

        const fn ffmpeg_cstr(self) -> &'static [u8] {
            match self {
                Self::Av1Nvenc => b"av1_nvenc\0",
                Self::Av1Qsv => b"av1_qsv\0",
                Self::Libsvtav1 => b"libsvtav1\0",
                Self::HevcNvenc => b"hevc_nvenc\0",
                Self::HevcQsv => b"hevc_qsv\0",
                Self::Libx265 => b"libx265\0",
                Self::Vp9Qsv => b"vp9_qsv\0",
                Self::LibvpxVp9 => b"libvpx-vp9\0",
                Self::H264Nvenc => b"h264_nvenc\0",
                Self::H264Qsv => b"h264_qsv\0",
                Self::Libx264 => b"libx264\0",
            }
        }

        pub(crate) const fn wire_codec(self) -> kuku_proto::VideoFrameCodec {
            match self {
                Self::Av1Nvenc | Self::Av1Qsv | Self::Libsvtav1 => {
                    kuku_proto::VideoFrameCodec::Av1
                }
                Self::HevcNvenc | Self::HevcQsv | Self::Libx265 => {
                    kuku_proto::VideoFrameCodec::HevcAnnexB
                }
                Self::Vp9Qsv | Self::LibvpxVp9 => kuku_proto::VideoFrameCodec::Vp9,
                Self::H264Nvenc | Self::H264Qsv | Self::Libx264 => {
                    kuku_proto::VideoFrameCodec::H264AnnexB
                }
            }
        }

        pub(crate) const fn is_hevc(self) -> bool {
            matches!(self, Self::HevcNvenc | Self::HevcQsv | Self::Libx265)
        }

        pub(crate) const fn is_hardware_accelerated(self) -> bool {
            !matches!(
                self,
                Self::Libx264 | Self::Libx265 | Self::Libsvtav1 | Self::LibvpxVp9
            )
        }
    }

    const LAVC_AV1_CANDIDATES: [LavcCodecKind; 3] = [
        LavcCodecKind::Av1Nvenc,
        LavcCodecKind::Av1Qsv,
        LavcCodecKind::Libsvtav1,
    ];
    const LAVC_HEVC_CANDIDATES: [LavcCodecKind; 2] =
        [LavcCodecKind::HevcNvenc, LavcCodecKind::HevcQsv];
    const LAVC_HEVC_ALL_CANDIDATES: [LavcCodecKind; 3] = [
        LavcCodecKind::HevcNvenc,
        LavcCodecKind::HevcQsv,
        LavcCodecKind::Libx265,
    ];
    const LAVC_VP9_CANDIDATES: [LavcCodecKind; 2] =
        [LavcCodecKind::Vp9Qsv, LavcCodecKind::LibvpxVp9];
    const LAVC_H264_CANDIDATES: [LavcCodecKind; 3] = [
        LavcCodecKind::H264Nvenc,
        LavcCodecKind::H264Qsv,
        LavcCodecKind::Libx264,
    ];

    struct LavcRuntime {
        avcodec_major: u32,
        avutil_major: u32,
        frame_layout: LavcFrameLayout,
        avcodec_find_encoder_by_name: FnAvcodecFindEncoderByName,
        avcodec_alloc_context3: FnAvcodecAllocContext3,
        avcodec_free_context: FnAvcodecFreeContext,
        avcodec_open2: FnAvcodecOpen2,
        avcodec_send_frame: FnAvcodecSendFrame,
        avcodec_receive_packet: FnAvcodecReceivePacket,
        av_packet_alloc: FnAvPacketAlloc,
        av_packet_free: FnAvPacketFree,
        av_packet_unref: FnAvPacketUnref,
        av_frame_alloc: FnAvFrameAlloc,
        av_frame_free: FnAvFrameFree,
        av_frame_get_buffer: FnAvFrameGetBuffer,
        av_frame_make_writable: FnAvFrameMakeWritable,
        av_opt_set: FnAvOptSet,
        av_opt_set_int: FnAvOptSetInt,
        av_opt_set_q: FnAvOptSetQ,
        av_opt_set_image_size: FnAvOptSetImageSize,
        av_opt_set_pixel_fmt: FnAvOptSetPixelFmt,
    }

    // SAFETY: `LavcRuntime` holds immutable process-lifetime DSO function pointers.
    unsafe impl Send for LavcRuntime {}
    // SAFETY: Same as `Send`.
    unsafe impl Sync for LavcRuntime {}

    fn init_runtime() -> Result<LavcRuntime, String> {
        for pair in LAVC_SONAME_PAIRS {
            let Some(codec_lib) = DynLib::open_any(&[pair.avcodec_soname]) else {
                continue;
            };
            let Some(util_lib) = DynLib::open_any(&[pair.avutil_soname]) else {
                continue;
            };

            // SAFETY: Loaded SONAMEs match FFmpeg 4–8 ABI symbol signatures.
            let loaded = unsafe {
                let Some(ver_codec) = codec_lib.load_sym::<FnAvcodecVersion>(c"avcodec_version")
                else {
                    continue;
                };
                let Some(ver_util) = util_lib.load_sym::<FnAvutilVersion>(c"avutil_version") else {
                    continue;
                };
                let avcodec_major = ver_codec() >> 16;
                let avutil_major = ver_util() >> 16;
                if avcodec_major != pair.avcodec_major || avutil_major != pair.avutil_major {
                    continue;
                }
                let Some(frame_layout) = LavcFrameLayout::for_avutil_major(avutil_major) else {
                    continue;
                };

                let (
                    Some(avcodec_find_encoder_by_name),
                    Some(avcodec_alloc_context3),
                    Some(avcodec_free_context),
                    Some(avcodec_open2),
                    Some(avcodec_send_frame),
                    Some(avcodec_receive_packet),
                    Some(av_packet_alloc),
                    Some(av_packet_free),
                    Some(av_packet_unref),
                    Some(av_frame_alloc),
                    Some(av_frame_free),
                    Some(av_frame_get_buffer),
                    Some(av_frame_make_writable),
                    Some(av_opt_set),
                    Some(av_opt_set_int),
                    Some(av_opt_set_q),
                    Some(av_opt_set_image_size),
                    Some(av_opt_set_pixel_fmt),
                ) = (
                    codec_lib.load_sym(c"avcodec_find_encoder_by_name"),
                    codec_lib.load_sym(c"avcodec_alloc_context3"),
                    codec_lib.load_sym(c"avcodec_free_context"),
                    codec_lib.load_sym(c"avcodec_open2"),
                    codec_lib.load_sym(c"avcodec_send_frame"),
                    codec_lib.load_sym(c"avcodec_receive_packet"),
                    codec_lib.load_sym(c"av_packet_alloc"),
                    codec_lib.load_sym(c"av_packet_free"),
                    codec_lib.load_sym(c"av_packet_unref"),
                    util_lib.load_sym(c"av_frame_alloc"),
                    util_lib.load_sym(c"av_frame_free"),
                    util_lib.load_sym(c"av_frame_get_buffer"),
                    util_lib.load_sym(c"av_frame_make_writable"),
                    util_lib.load_sym(c"av_opt_set"),
                    util_lib.load_sym(c"av_opt_set_int"),
                    util_lib.load_sym(c"av_opt_set_q"),
                    util_lib.load_sym(c"av_opt_set_image_size"),
                    util_lib.load_sym(c"av_opt_set_pixel_fmt"),
                )
                else {
                    continue;
                };

                LavcRuntime {
                    avcodec_major,
                    avutil_major,
                    frame_layout,
                    avcodec_find_encoder_by_name,
                    avcodec_alloc_context3,
                    avcodec_free_context,
                    avcodec_open2,
                    avcodec_send_frame,
                    avcodec_receive_packet,
                    av_packet_alloc,
                    av_packet_free,
                    av_packet_unref,
                    av_frame_alloc,
                    av_frame_free,
                    av_frame_get_buffer,
                    av_frame_make_writable,
                    av_opt_set,
                    av_opt_set_int,
                    av_opt_set_q,
                    av_opt_set_image_size,
                    av_opt_set_pixel_fmt,
                }
            };
            return Ok(loaded);
        }
        Err("no matching libavcodec.so.{62..58} + libavutil.so.{60..56} pair found".to_owned())
    }

    fn runtime() -> Result<&'static LavcRuntime, String> {
        static RUNTIME: OnceLock<Result<LavcRuntime, String>> = OnceLock::new();
        RUNTIME.get_or_init(init_runtime).as_ref().map_err(Clone::clone)
    }

    struct AvCtxGuard<'a> {
        rt: &'a LavcRuntime,
        ptr: *mut c_void,
    }

    impl Drop for AvCtxGuard<'_> {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by `avcodec_alloc_context3`.
                unsafe {
                    (self.rt.avcodec_free_context)(&mut self.ptr);
                }
            }
        }
    }

    struct AvFrameGuard<'a> {
        rt: &'a LavcRuntime,
        ptr: *mut c_void,
    }

    impl Drop for AvFrameGuard<'_> {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by `av_frame_alloc`.
                unsafe {
                    (self.rt.av_frame_free)(&mut self.ptr);
                }
            }
        }
    }

    struct AvPacketGuard<'a> {
        rt: &'a LavcRuntime,
        ptr: *mut c_void,
    }

    impl Drop for AvPacketGuard<'_> {
        fn drop(&mut self) {
            if !self.ptr.is_null() {
                // SAFETY: `self.ptr` was allocated by `av_packet_alloc`.
                unsafe {
                    (self.rt.av_packet_free)(&mut self.ptr);
                }
            }
        }
    }

    fn opt_set_str(rt: &LavcRuntime, ctx: *mut c_void, key: &str, val: &str, search_children: bool) {
        let Ok(k) = CString::new(key) else { return };
        let Ok(v) = CString::new(val) else { return };
        let flags = if search_children {
            AV_OPT_SEARCH_CHILDREN
        } else {
            0
        };
        // SAFETY: `ctx` is an `AVCodecContext*` whose first field is `AVClass*`.
        unsafe {
            let _ = (rt.av_opt_set)(ctx, k.as_ptr(), v.as_ptr(), flags);
        }
    }

    fn opt_set_int(rt: &LavcRuntime, ctx: *mut c_void, key: &str, val: i64, search_children: bool) {
        let Ok(k) = CString::new(key) else { return };
        let flags = if search_children {
            AV_OPT_SEARCH_CHILDREN
        } else {
            0
        };
        // SAFETY: `ctx` is an `AVCodecContext*` whose first field is `AVClass*`.
        unsafe {
            let _ = (rt.av_opt_set_int)(ctx, k.as_ptr(), val, flags);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn open_avcodec_context(
        rt: &LavcRuntime,
        codec: LavcCodecKind,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        qp_bounds: Option<(u8, u8)>,
        high_compression: bool,
    ) -> Result<(*mut c_void, Option<LinuxNvencProfile>), String> {
        let name_ptr = codec.ffmpeg_cstr().as_ptr().cast::<c_char>();
        // SAFETY: `codec.ffmpeg_cstr()` is NUL-terminated.
        let av_codec = unsafe { (rt.avcodec_find_encoder_by_name)(name_ptr) };
        if av_codec.is_null() {
            return Err(format!(
                "libavcodec encoder '{}' not compiled/available",
                codec.ffmpeg_name()
            ));
        }

        let profiles_to_try: &[Option<LinuxNvencProfile>] = match codec {
            LavcCodecKind::H264Nvenc | LavcCodecKind::HevcNvenc | LavcCodecKind::Av1Nvenc => &[
                Some(LinuxNvencProfile::ModernUll),
                Some(LinuxNvencProfile::LegacyLlhp),
                Some(LinuxNvencProfile::Minimal),
            ],
            _ => &[None],
        };

        let mut last_err = -1;
        for &nv_profile in profiles_to_try {
            // SAFETY: `av_codec` is non-null.
            let raw_ctx = unsafe { (rt.avcodec_alloc_context3)(av_codec) };
            if raw_ctx.is_null() {
                return Err("avcodec_alloc_context3 returned NULL".to_owned());
            }
            let mut ctx_guard = AvCtxGuard { rt, ptr: raw_ctx };

            let eff_fps = fps.clamp(5, 144);
            let eff_bps = i64::from(bitrate_bps.clamp(150_000, 100_000_000));
            // 60s GOP eliminates periodic IDR spikes on 3M–5M relays (`docs/33` §3).
            let gop = i64::from(eff_fps.saturating_mul(60).clamp(300, 3600));
            let bufsize = if eff_bps <= 8_000_000 {
                (eff_bps / 4).max(150_000)
            } else {
                (eff_bps / 2).max(150_000)
            };

            // SAFETY: Standard `av_opt_set*` configuration over `AVCodecContext` (`AVClass*`).
            unsafe {
                let _ = (rt.av_opt_set_image_size)(
                    raw_ctx,
                    c"video_size".as_ptr(),
                    width as c_int,
                    height as c_int,
                    0,
                );
                let _ = (rt.av_opt_set_pixel_fmt)(
                    raw_ctx,
                    c"pixel_format".as_ptr(),
                    AV_PIX_FMT_NV12,
                    0,
                );
                let _ = (rt.av_opt_set_q)(
                    raw_ctx,
                    c"time_base".as_ptr(),
                    AvRational {
                        num: 1,
                        den: eff_fps as c_int,
                    },
                    0,
                );
            }
            opt_set_int(rt, raw_ctx, "b", eff_bps, false);
            opt_set_int(rt, raw_ctx, "maxrate", eff_bps, false);
            opt_set_int(rt, raw_ctx, "bufsize", bufsize, false);
            opt_set_int(rt, raw_ctx, "g", gop, false);
            opt_set_int(rt, raw_ctx, "bf", 0, false);
            opt_set_str(rt, raw_ctx, "flags", "+low_delay", false);
            opt_set_int(rt, raw_ctx, "color_primaries", 1, false); // BT.709
            opt_set_int(rt, raw_ctx, "color_trc", 13, false); // AVCOL_TRC_IEC61966_2_1 (sRGB)
            opt_set_int(rt, raw_ctx, "colorspace", 1, false); // BT.709
            opt_set_int(rt, raw_ctx, "color_range", 1, false); // Video Range (TV)

            if let Some((qmin, qmax)) = qp_bounds {
                let lo = i64::from(qmin.min(51));
                let hi = i64::from(qmax.max(qmin).min(51));
                opt_set_int(rt, raw_ctx, "qmin", lo, false);
                opt_set_int(rt, raw_ctx, "qmax", hi, false);
            }

            match codec {
                LavcCodecKind::H264Nvenc | LavcCodecKind::HevcNvenc | LavcCodecKind::Av1Nvenc => {
                    let is_av1 = matches!(codec, LavcCodecKind::Av1Nvenc);
                    match nv_profile {
                        Some(LinuxNvencProfile::ModernUll) => {
                            if high_compression {
                                let preset = if u64::from(width) * u64::from(height) <= 2560 * 1600
                                    && eff_fps <= 60
                                {
                                    "p4"
                                } else {
                                    "p3"
                                };
                                opt_set_str(rt, raw_ctx, "preset", preset, true);
                                opt_set_str(rt, raw_ctx, "tune", "ull", true);
                                opt_set_str(rt, raw_ctx, "rc", "cbr", true);
                                opt_set_str(rt, raw_ctx, "multipass", "qres", true);
                                opt_set_int(rt, raw_ctx, "spatial-aq", 1, true);
                                opt_set_int(rt, raw_ctx, "refs", 2, true);
                                opt_set_int(rt, raw_ctx, "zerolatency", 1, true);
                                if !is_av1 {
                                    opt_set_int(rt, raw_ctx, "aq-strength", 8, true);
                                    opt_set_int(rt, raw_ctx, "forced-idr", 1, true);
                                    opt_set_int(rt, raw_ctx, "aud", 1, true);
                                }
                            } else {
                                opt_set_str(rt, raw_ctx, "preset", "p1", true);
                                opt_set_str(rt, raw_ctx, "tune", "ull", true);
                                opt_set_str(rt, raw_ctx, "rc", "cbr", true);
                                opt_set_str(rt, raw_ctx, "multipass", "disabled", true);
                                opt_set_int(rt, raw_ctx, "refs", 1, true);
                                opt_set_int(rt, raw_ctx, "zerolatency", 1, true);
                                if !is_av1 {
                                    opt_set_int(rt, raw_ctx, "forced-idr", 1, true);
                                    opt_set_int(rt, raw_ctx, "aud", 1, true);
                                }
                            }
                        }
                        Some(LinuxNvencProfile::LegacyLlhp) => {
                            opt_set_str(rt, raw_ctx, "preset", "llhp", true);
                            opt_set_str(rt, raw_ctx, "rc", "cbr", true);
                            opt_set_int(rt, raw_ctx, "zerolatency", 1, true);
                            if !is_av1 {
                                opt_set_int(rt, raw_ctx, "forced-idr", 1, true);
                                opt_set_int(rt, raw_ctx, "aud", 1, true);
                            }
                        }
                        _ => {
                            opt_set_str(rt, raw_ctx, "preset", "fast", true);
                        }
                    }
                }
                LavcCodecKind::H264Qsv
                | LavcCodecKind::HevcQsv
                | LavcCodecKind::Av1Qsv
                | LavcCodecKind::Vp9Qsv => {
                    opt_set_str(rt, raw_ctx, "preset", "veryfast", true);
                    if matches!(codec, LavcCodecKind::H264Qsv) {
                        opt_set_int(rt, raw_ctx, "look_ahead", 0, true);
                    }
                    opt_set_int(rt, raw_ctx, "async_depth", 1, true);
                    if matches!(codec, LavcCodecKind::H264Qsv | LavcCodecKind::HevcQsv) {
                        opt_set_int(rt, raw_ctx, "aud", 1, true);
                    }
                }
                LavcCodecKind::Libsvtav1 => {
                    opt_set_int(rt, raw_ctx, "preset", 10, true);
                    opt_set_str(
                        rt,
                        raw_ctx,
                        "svtav1-params",
                        "rc=1:low-delay=1:lookahead=0:pred-struct=1",
                        true,
                    );
                }
                LavcCodecKind::LibvpxVp9 => {
                    opt_set_str(rt, raw_ctx, "deadline", "realtime", true);
                    opt_set_int(rt, raw_ctx, "cpu-used", 8, true);
                    opt_set_int(rt, raw_ctx, "lag-in-frames", 0, true);
                    opt_set_int(rt, raw_ctx, "row-mt", 1, true);
                    opt_set_int(rt, raw_ctx, "error-resilient", 1, true);
                }
                LavcCodecKind::Libx265 => {
                    opt_set_str(rt, raw_ctx, "preset", "ultrafast", true);
                    opt_set_str(rt, raw_ctx, "tune", "zerolatency", true);
                    opt_set_str(
                        rt,
                        raw_ctx,
                        "x265-params",
                        "repeat-headers=1:bframes=0:rc-lookahead=0:scenecut=0:aud=1",
                        true,
                    );
                }
                LavcCodecKind::Libx264 => {
                    let (preset, x264_params) = if high_compression {
                        #[cfg(target_arch = "aarch64")]
                        let pair = {
                            let p = if u64::from(width) * u64::from(height) <= 1280 * 720
                                && eff_fps <= 30
                            {
                                "superfast"
                            } else {
                                "ultrafast"
                            };
                            (
                                p,
                                "aud=1:scenecut=0:repeat-headers=1:rc-lookahead=0:sync-lookahead=0:bframes=0:ref=1",
                            )
                        };
                        #[cfg(not(target_arch = "aarch64"))]
                        let pair = {
                            let p = if u64::from(width) * u64::from(height) <= 1920 * 1080
                                && eff_fps <= 60
                            {
                                "veryfast"
                            } else {
                                "superfast"
                            };
                            (
                                p,
                                "aud=1:scenecut=0:repeat-headers=1:rc-lookahead=0:sync-lookahead=0:bframes=0:aq-mode=2:ref=2",
                            )
                        };
                        pair
                    } else {
                        (
                            "ultrafast",
                            "aud=1:scenecut=0:repeat-headers=1:rc-lookahead=0:sync-lookahead=0:bframes=0:ref=1",
                        )
                    };
                    opt_set_str(rt, raw_ctx, "preset", preset, true);
                    opt_set_str(rt, raw_ctx, "tune", "zerolatency", true);
                    opt_set_str(rt, raw_ctx, "x264-params", x264_params, true);
                }
            }

            // SAFETY: `raw_ctx` and `av_codec` are valid and configured.
            let open_rc = unsafe { (rt.avcodec_open2)(raw_ctx, av_codec, ptr::null_mut()) };
            if open_rc == 0 {
                let ctx_ptr = ctx_guard.ptr;
                ctx_guard.ptr = ptr::null_mut();
                return Ok((ctx_ptr, nv_profile));
            }
            last_err = open_rc;
        }

        Err(format!(
            "avcodec_open2({}) failed with AVERROR {last_err}",
            codec.ffmpeg_name()
        ))
    }

    fn alloc_nv12_frame(rt: &LavcRuntime, width: u32, height: u32) -> Result<*mut c_void, String> {
        // SAFETY: Allocates zero-initialized `AVFrame`.
        let frame_ptr = unsafe { (rt.av_frame_alloc)() };
        if frame_ptr.is_null() {
            return Err("av_frame_alloc returned NULL".to_owned());
        }
        let mut guard = AvFrameGuard {
            rt,
            ptr: frame_ptr,
        };
        // SAFETY: `frame_ptr` is valid and matches `rt.frame_layout`.
        unsafe {
            rt.frame_layout
                .set_dims_and_fmt(frame_ptr, width as c_int, height as c_int, AV_PIX_FMT_NV12);
            let rc = (rt.av_frame_get_buffer)(frame_ptr, 32);
            if rc < 0 {
                return Err(format!("av_frame_get_buffer failed: {rc}"));
            }
            let d0 = rt.frame_layout.data_ptr(frame_ptr, 0);
            let d1 = rt.frame_layout.data_ptr(frame_ptr, 1);
            let ls0 = rt.frame_layout.linesize(frame_ptr, 0);
            let ls1 = rt.frame_layout.linesize(frame_ptr, 1);
            if d0.is_null() || d1.is_null() || ls0 < width as c_int || ls1 < width as c_int {
                return Err(format!(
                    "AVFrame layout probe mismatch (avutil={}): d0={:p} d1={:p} ls0={ls0} ls1={ls1}",
                    rt.avutil_major, d0, d1
                ));
            }
        }
        let out = guard.ptr;
        guard.ptr = ptr::null_mut();
        Ok(out)
    }

    fn copy_nv12_to_avframe(
        rt: &LavcRuntime,
        frame: *mut c_void,
        nv12: &[u8],
        w: u32,
        h: u32,
    ) -> Result<(), String> {
        let wu = w as usize;
        let hu = h as usize;
        let y_len = wu * hu;
        let expected = y_len + y_len / 2;
        if nv12.len() < expected {
            return Err("NV12 slice shorter than expected dimensions".into());
        }
        // SAFETY: `frame` is writable and validated for `w x h` NV12.
        unsafe {
            if (rt.av_frame_make_writable)(frame) < 0 {
                return Err("av_frame_make_writable failed".into());
            }
            let d0 = rt.frame_layout.data_ptr(frame, 0);
            let d1 = rt.frame_layout.data_ptr(frame, 1);
            let ls0 = rt.frame_layout.linesize(frame, 0);
            let ls1 = rt.frame_layout.linesize(frame, 1);
            if d0.is_null() || d1.is_null() || ls0 < w as c_int || ls1 < w as c_int {
                return Err("invalid AVFrame plane pointers".into());
            }
            let ls0u = ls0 as usize;
            let ls1u = ls1 as usize;
            if ls0u == wu {
                ptr::copy_nonoverlapping(nv12.as_ptr(), d0, y_len);
            } else {
                for row in 0..hu {
                    ptr::copy_nonoverlapping(nv12[row * wu..].as_ptr(), d0.add(row * ls0u), wu);
                }
            }
            let uv_src = &nv12[y_len..];
            let uv_rows = hu / 2;
            if ls1u == wu {
                ptr::copy_nonoverlapping(uv_src.as_ptr(), d1, uv_rows * wu);
            } else {
                for row in 0..uv_rows {
                    ptr::copy_nonoverlapping(uv_src[row * wu..].as_ptr(), d1.add(row * ls1u), wu);
                }
            }
        }
        Ok(())
    }

    fn probe_single_lavc_codec(rt: &LavcRuntime, codec: LavcCodecKind) -> bool {
        const PROBE_W: u32 = 256;
        const PROBE_H: u32 = 144;

        let Ok((ctx_ptr, _)) =
            open_avcodec_context(rt, codec, PROBE_W, PROBE_H, 30, 500_000, None, false)
        else {
            return false;
        };
        let _ctx_guard = AvCtxGuard { rt, ptr: ctx_ptr };
        let Ok(frame_ptr) = alloc_nv12_frame(rt, PROBE_W, PROBE_H) else {
            return false;
        };
        let _frame_guard = AvFrameGuard { rt, ptr: frame_ptr };
        // SAFETY: Allocates packet for receiving probe AU.
        let pkt_ptr = unsafe { (rt.av_packet_alloc)() };
        if pkt_ptr.is_null() {
            return false;
        }
        let _pkt_guard = AvPacketGuard { rt, ptr: pkt_ptr };

        let y_len = (PROBE_W as usize) * (PROBE_H as usize);
        let mut nv12 = vec![0x80u8; y_len * 3 / 2];
        nv12[..y_len].fill(0x10);

        let eagain = averror_eagain();
        let mut valid_au = false;
        for idx in 0..3 {
            if idx < 2 {
                if copy_nv12_to_avframe(rt, frame_ptr, &nv12, PROBE_W, PROBE_H).is_err() {
                    return false;
                }
                // SAFETY: Valid `AVFrame*`.
                unsafe {
                    rt.frame_layout
                        .set_pict_type(frame_ptr, if idx == 0 { AV_PICTURE_TYPE_I } else { AV_PICTURE_TYPE_NONE });
                    rt.frame_layout.set_pts(frame_ptr, idx);
                    if (rt.avcodec_send_frame)(ctx_ptr, frame_ptr) < 0 {
                        return false;
                    }
                }
            } else {
                // SAFETY: Flush encoder on pass 2 if buffered.
                unsafe {
                    let _ = (rt.avcodec_send_frame)(ctx_ptr, ptr::null());
                }
            }

            loop {
                // SAFETY: `ctx_ptr` and `pkt_ptr` are valid.
                let rc = unsafe { (rt.avcodec_receive_packet)(ctx_ptr, pkt_ptr) };
                if rc == eagain || rc == AVERROR_EOF || rc < 0 {
                    break;
                }
                let is_annex_b = matches!(
                    codec.wire_codec(),
                    kuku_proto::VideoFrameCodec::H264AnnexB
                        | kuku_proto::VideoFrameCodec::HevcAnnexB
                );
                // SAFETY: `pkt_ptr` holds a received `AVPacket`.
                let has_valid_pkt = unsafe {
                    LavcPacketView::read_slice_and_flags(pkt_ptr).is_some_and(|(s, _)| {
                        if is_annex_b {
                            s.len() >= 4 && !find_annex_b_start_codes(s).is_empty()
                        } else {
                            !s.is_empty()
                        }
                    })
                };
                // SAFETY: Always unref received packet before next iteration.
                unsafe {
                    (rt.av_packet_unref)(pkt_ptr);
                }
                if has_valid_pkt {
                    valid_au = true;
                    break;
                }
            }
            if valid_au {
                break;
            }
        }
        valid_au
    }

    pub(crate) fn probe_codec_cached(codec: LavcCodecKind) -> bool {
        static CACHE: OnceLock<Mutex<Vec<(LavcCodecKind, bool)>>> = OnceLock::new();
        let lock = CACHE.get_or_init(|| Mutex::new(Vec::new()));
        if let Ok(guard) = lock.lock()
            && let Some((_, ok)) = guard.iter().find(|(c, _)| *c == codec)
        {
            return *ok;
        }
        let Ok(rt) = runtime() else {
            return false;
        };
        let ok = probe_single_lavc_codec(rt, codec);
        if let Ok(mut guard) = lock.lock()
            && !guard.iter().any(|(c, _)| *c == codec)
        {
            guard.push((codec, ok));
        }
        ok
    }

    pub(crate) fn probe_available_wire_codecs() -> Vec<kuku_proto::VideoFrameCodec> {
        if runtime().is_err() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for codec in [
            kuku_proto::VideoFrameCodec::Av1,
            kuku_proto::VideoFrameCodec::HevcAnnexB,
            kuku_proto::VideoFrameCodec::Vp9,
            kuku_proto::VideoFrameCodec::H264AnnexB,
        ] {
            if select_lavc_codec_for_wire_codec(codec).is_some() {
                out.push(codec);
            }
        }
        out
    }

    pub(crate) fn select_lavc_codec_for_wire_codec(
        target_codec: kuku_proto::VideoFrameCodec,
    ) -> Option<LavcCodecKind> {
        if runtime().is_err() {
            return None;
        }
        let hw_only = target_codec != kuku_proto::VideoFrameCodec::H264AnnexB;
        let candidates: &[LavcCodecKind] = match target_codec {
            kuku_proto::VideoFrameCodec::Av1 => &LAVC_AV1_CANDIDATES,
            kuku_proto::VideoFrameCodec::HevcAnnexB => &LAVC_HEVC_ALL_CANDIDATES,
            kuku_proto::VideoFrameCodec::Vp9 => &LAVC_VP9_CANDIDATES,
            _ => &LAVC_H264_CANDIDATES,
        };
        for &cand in candidates {
            if hw_only && !cand.is_hardware_accelerated() {
                continue;
            }
            if probe_codec_cached(cand) {
                return Some(cand);
            }
        }
        None
    }

    pub(crate) fn select_lavc_codec(prefer_hevc: bool, hevc_only: bool) -> Option<LavcCodecKind> {
        if runtime().is_err() {
            return None;
        }
        if prefer_hevc {
            for &cand in &LAVC_HEVC_CANDIDATES {
                if !super::super::is_backend_demoted(LinuxBackendKind::InProcessLibavcodec, true)
                    && probe_codec_cached(cand)
                {
                    return Some(cand);
                }
            }
        }
        if !hevc_only {
            for &cand in &LAVC_H264_CANDIDATES {
                if (!cand.is_hardware_accelerated()
                    || !super::super::is_backend_demoted(
                        LinuxBackendKind::InProcessLibavcodec,
                        false,
                    ))
                    && probe_codec_cached(cand)
                {
                    return Some(cand);
                }
            }
        }
        None
    }

    #[inline]
    fn lavc_au_has_keyframe(bytes: &[u8], is_hevc: bool) -> bool {
        let starts = find_annex_b_start_codes(bytes);
        for (idx, &(_, nal_start)) in starts.iter().enumerate() {
            let nal_end = starts.get(idx + 1).map_or(bytes.len(), |&(sc, _)| sc);
            if nal_start >= nal_end {
                continue;
            }
            if is_hevc {
                if nal_start + 1 < nal_end {
                    let nt = (bytes[nal_start] >> 1) & 0x3f;
                    if nt == 19 || nt == 20 {
                        return true;
                    }
                }
            } else {
                let nt = bytes[nal_start] & 0x1f;
                if nt == 5 || nt == 7 {
                    return true;
                }
            }
        }
        false
    }

    pub(crate) struct LavcEncoder {
        rt: &'static LavcRuntime,
        codec: LavcCodecKind,
        stream_tag: &'static str,
        width: u32,
        height: u32,
        fps: u32,
        bitrate_bps: u32,
        applied_bitrate_bps: u32,
        qp_bounds: Option<(u8, u8)>,
        high_compression: bool,
        pending_reopen: bool,
        avctx: *mut c_void,
        frame: *mut c_void,
        pkt: *mut c_void,
        staging_nv12: Vec<u8>,
        used_direct_frame_slot: bool,
        frame_pts: i64,
        pending_outputs: VecDeque<EncodedAccessUnit>,
    }

    // SAFETY: `avctx`, `frame`, `pkt` are exclusively owned by this `LavcEncoder` (`&mut self`).
    unsafe impl Send for LavcEncoder {}

    impl Drop for LavcEncoder {
        fn drop(&mut self) {
            if !self.pkt.is_null() {
                // SAFETY: `self.pkt` was allocated by `av_packet_alloc`.
                unsafe {
                    (self.rt.av_packet_free)(&mut self.pkt);
                }
            }
            if !self.frame.is_null() {
                // SAFETY: `self.frame` was allocated by `av_frame_alloc`.
                unsafe {
                    (self.rt.av_frame_free)(&mut self.frame);
                }
            }
            if !self.avctx.is_null() {
                // SAFETY: `self.avctx` was allocated by `avcodec_alloc_context3`.
                unsafe {
                    (self.rt.avcodec_free_context)(&mut self.avctx);
                }
            }
        }
    }

    impl LavcEncoder {
        pub(crate) fn new(params: &LinuxEncodeParams) -> Result<Self, String> {
            let rt = runtime()?;
            let codec = select_lavc_codec(params.prefer_hevc, false)
                .ok_or_else(|| "No working in-process libavcodec encoder found".to_owned())?;
            Self::new_with_codec(rt, codec, params)
        }

        pub(crate) fn new_hevc_only(params: &LinuxEncodeParams) -> Result<Self, String> {
            let rt = runtime()?;
            let codec = select_lavc_codec(true, true)
                .ok_or_else(|| "No working in-process libavcodec HEVC encoder found".to_owned())?;
            Self::new_with_codec(rt, codec, params)
        }

        pub(crate) fn new_for_wire_codec(params: &LinuxEncodeParams) -> Result<Self, String> {
            let rt = runtime()?;
            let codec = select_lavc_codec_for_wire_codec(params.target_codec).ok_or_else(|| {
                format!(
                    "No working in-process libavcodec {:?} encoder found",
                    params.target_codec
                )
            })?;
            Self::new_with_codec(rt, codec, params)
        }

        fn new_with_codec(
            rt: &'static LavcRuntime,
            codec: LavcCodecKind,
            params: &LinuxEncodeParams,
        ) -> Result<Self, String> {
            let even_w = (params.width & !1).clamp(16, 4096);
            let even_h = (params.height & !1).clamp(16, 4096);
            let eff_fps = params.fps.clamp(5, 144);
            let eff_bps = params.bitrate_bps.clamp(150_000, 100_000_000);

            let (avctx, nv_prof) = open_avcodec_context(
                rt,
                codec,
                even_w,
                even_h,
                eff_fps,
                eff_bps,
                params.qp_bounds,
                params.high_compression,
            )?;
            let mut ctx_guard = AvCtxGuard { rt, ptr: avctx };
            let frame = alloc_nv12_frame(rt, even_w, even_h)?;
            let mut frame_guard = AvFrameGuard { rt, ptr: frame };
            // SAFETY: Allocates reusable `AVPacket`.
            let pkt = unsafe { (rt.av_packet_alloc)() };
            if pkt.is_null() {
                return Err("av_packet_alloc returned NULL".to_owned());
            }

            ctx_guard.ptr = ptr::null_mut();
            frame_guard.ptr = ptr::null_mut();

            kuku_proto::record_diag(
                kuku_proto::DiagLevel::Info,
                "video.encoder",
                &format!(
                    "Linux in-process libavcodec initialized: tag={} avcodec={} avutil={} codec={} nv_profile={:?} size={}x{} fps={} bps={}",
                    params.stream_tag,
                    rt.avcodec_major,
                    rt.avutil_major,
                    codec.ffmpeg_name(),
                    nv_prof,
                    even_w,
                    even_h,
                    eff_fps,
                    eff_bps
                ),
            );

            let nv12_len = (even_w as usize) * (even_h as usize) * 3 / 2;
            Ok(Self {
                rt,
                codec,
                stream_tag: params.stream_tag,
                width: even_w,
                height: even_h,
                fps: eff_fps,
                bitrate_bps: eff_bps,
                applied_bitrate_bps: eff_bps,
                qp_bounds: params.qp_bounds,
                high_compression: params.high_compression,
                pending_reopen: false,
                avctx,
                frame,
                pkt,
                staging_nv12: vec![0u8; nv12_len],
                used_direct_frame_slot: false,
                frame_pts: 0,
                pending_outputs: VecDeque::with_capacity(4),
            })
        }

        fn reopen_in_process(&mut self, new_w: u32, new_h: u32) -> Result<(), String> {
            let (new_ctx, _) = open_avcodec_context(
                self.rt,
                self.codec,
                new_w,
                new_h,
                self.fps,
                self.bitrate_bps,
                self.qp_bounds,
                self.high_compression,
            )?;
            let mut ctx_guard = AvCtxGuard {
                rt: self.rt,
                ptr: new_ctx,
            };
            let new_frame = if new_w != self.width || new_h != self.height {
                alloc_nv12_frame(self.rt, new_w, new_h)?
            } else {
                ptr::null_mut()
            };

            if !self.avctx.is_null() {
                // SAFETY: Tears down old `AVCodecContext` in-process (~3ms, 0 child spawn).
                unsafe {
                    (self.rt.avcodec_free_context)(&mut self.avctx);
                }
            }
            self.avctx = ctx_guard.ptr;
            ctx_guard.ptr = ptr::null_mut();

            if !new_frame.is_null() {
                if !self.frame.is_null() {
                    // SAFETY: Frees old `AVFrame`.
                    unsafe {
                        (self.rt.av_frame_free)(&mut self.frame);
                    }
                }
                self.frame = new_frame;
                self.width = new_w;
                self.height = new_h;
                let nv12_len = (new_w as usize) * (new_h as usize) * 3 / 2;
                if self.staging_nv12.len() != nv12_len {
                    self.staging_nv12.resize(nv12_len, 0);
                }
            }

            self.applied_bitrate_bps = self.bitrate_bps;
            self.pending_reopen = false;
            self.used_direct_frame_slot = false;
            self.frame_pts = 0;
            self.pending_outputs.clear();
            Ok(())
        }

        fn try_direct_avframe_slice_parts(
            rt: &'static LavcRuntime,
            frame: *mut c_void,
            w: u32,
            h: u32,
        ) -> Option<(*mut u8, usize)> {
            if frame.is_null() {
                return None;
            }
            // SAFETY: Checks if `AVFrame` holds a tight single contiguous `NV12` allocation.
            unsafe {
                if (rt.av_frame_make_writable)(frame) < 0 {
                    return None;
                }
                let d0 = rt.frame_layout.data_ptr(frame, 0);
                let d1 = rt.frame_layout.data_ptr(frame, 1);
                let ls0 = rt.frame_layout.linesize(frame, 0);
                let ls1 = rt.frame_layout.linesize(frame, 1);
                let wu = w as usize;
                let hu = h as usize;
                let y_len = wu * hu;
                if !d0.is_null()
                    && ls0 == w as c_int
                    && ls1 == w as c_int
                    && d1 == d0.add(y_len)
                {
                    return Some((d0, y_len + y_len / 2));
                }
            }
            None
        }
    }

    impl LinuxVideoEncoderBackend for LavcEncoder {
        fn backend_kind(&self) -> LinuxBackendKind {
            LinuxBackendKind::InProcessLibavcodec
        }

        fn is_hevc(&self) -> bool {
            self.codec.is_hevc()
        }

        fn wire_codec(&self) -> kuku_proto::VideoFrameCodec {
            self.codec.wire_codec()
        }

        fn is_hardware_accelerated(&self) -> bool {
            self.codec.is_hardware_accelerated()
        }

        fn supports_zero_restart_reconfig(&self) -> bool {
            true
        }

        fn acquire_nv12_write_slot(&mut self, w: u32, h: u32) -> Option<&mut [u8]> {
            let even_w = (w & !1).clamp(16, 4096);
            let even_h = (h & !1).clamp(16, 4096);
            if (even_w != self.width || even_h != self.height)
                && self.reopen_in_process(even_w, even_h).is_err()
            {
                return None;
            }
            if let Some((ptr, len)) =
                Self::try_direct_avframe_slice_parts(self.rt, self.frame, self.width, self.height)
            {
                self.used_direct_frame_slot = true;
                // SAFETY: `try_direct_avframe_slice_parts` verified `self.frame` is writable and
                // holds a contiguous `len`-byte NV12 buffer; lifetime is exclusively bound to `&mut self`.
                return Some(unsafe { std::slice::from_raw_parts_mut(ptr, len) });
            }
            self.used_direct_frame_slot = false;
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
            if even_w != self.width || even_h != self.height || self.pending_reopen {
                self.reopen_in_process(even_w, even_h)?;
            }

            let used_direct = std::mem::take(&mut self.used_direct_frame_slot);
            if let Some(buf) = nv12 {
                copy_nv12_to_avframe(self.rt, self.frame, buf, self.width, self.height)?;
            } else if !used_direct {
                copy_nv12_to_avframe(
                    self.rt,
                    self.frame,
                    &self.staging_nv12,
                    self.width,
                    self.height,
                )?;
            }

            let req_idr = force_keyframe || self.frame_pts == 0;
            // SAFETY: `self.avctx` and `self.frame` are valid and configured.
            unsafe {
                self.rt.frame_layout.set_pict_type(
                    self.frame,
                    if req_idr {
                        AV_PICTURE_TYPE_I
                    } else {
                        AV_PICTURE_TYPE_NONE
                    },
                );
                self.rt.frame_layout.set_pts(self.frame, self.frame_pts);
                self.frame_pts = self.frame_pts.wrapping_add(1);
                let send_rc = (self.rt.avcodec_send_frame)(self.avctx, self.frame);
                if send_rc < 0 {
                    return Err(format!(
                        "avcodec_send_frame({}) failed: {send_rc} (tag={})",
                        self.codec.ffmpeg_name(),
                        self.stream_tag
                    ));
                }
            }

            let eagain = averror_eagain();
            let is_annex_b = matches!(
                self.codec.wire_codec(),
                kuku_proto::VideoFrameCodec::H264AnnexB
                    | kuku_proto::VideoFrameCodec::HevcAnnexB
            );
            let is_hevc = self.codec.is_hevc();
            let mut first_au: Option<EncodedAccessUnit> = None;
            loop {
                // SAFETY: `self.avctx` and `self.pkt` are valid.
                let rc = unsafe { (self.rt.avcodec_receive_packet)(self.avctx, self.pkt) };
                if rc == eagain || rc == AVERROR_EOF {
                    break;
                }
                if rc < 0 {
                    return Err(format!(
                        "avcodec_receive_packet({}) failed: {rc}",
                        self.codec.ffmpeg_name()
                    ));
                }
                // SAFETY: `self.pkt` was populated by `avcodec_receive_packet`.
                let au_opt = unsafe {
                    LavcPacketView::read_slice_and_flags(self.pkt).map(|(slice, flags)| {
                        let bytes = slice.to_vec();
                        let is_key = (flags & AV_PKT_FLAG_KEY) != 0
                            || (is_annex_b && lavc_au_has_keyframe(&bytes, is_hevc));
                        (bytes, is_key, self.width, self.height)
                    })
                };
                // SAFETY: Unref packet immediately after copying bytes out.
                unsafe {
                    (self.rt.av_packet_unref)(self.pkt);
                }
                if let Some(au) = au_opt
                    && !au.0.is_empty()
                {
                    if first_au.is_none() {
                        first_au = Some(au);
                    } else {
                        if self.pending_outputs.len() >= 4 {
                            self.pending_outputs.pop_front();
                        }
                        self.pending_outputs.push_back(au);
                    }
                }
            }

            Ok(first_au.unwrap_or_else(|| (Vec::new(), false, self.width, self.height)))
        }

        fn set_bitrate_live(&mut self, bitrate_bps: u32) -> Result<(), String> {
            let eff = bitrate_bps.clamp(150_000, 100_000_000);
            if eff.abs_diff(self.bitrate_bps) < 50_000 {
                return Ok(());
            }
            self.bitrate_bps = eff;
            let eff_i = i64::from(eff);
            let bufsize = (eff_i / 2).max(150_000);
            opt_set_int(self.rt, self.avctx, "b", eff_i, false);
            opt_set_int(self.rt, self.avctx, "maxrate", eff_i, false);
            opt_set_int(self.rt, self.avctx, "bufsize", bufsize, false);
            if super::super::ffmpeg_cli::linux_bitrate_changed_significantly(
                self.applied_bitrate_bps,
                eff,
            ) {
                self.pending_reopen = true;
            }
            Ok(())
        }

        fn set_fps_live(&mut self, fps: u32) -> Result<(), String> {
            let eff = fps.clamp(5, 144);
            if eff == self.fps {
                return Ok(());
            }
            self.fps = eff;
            let gop = i64::from(eff.saturating_mul(60).clamp(300, 3600));
            // SAFETY: `self.avctx` is valid.
            unsafe {
                let _ = (self.rt.av_opt_set_q)(
                    self.avctx,
                    c"time_base".as_ptr(),
                    AvRational {
                        num: 1,
                        den: eff as c_int,
                    },
                    0,
                );
            }
            opt_set_int(self.rt, self.avctx, "g", gop, false);
            Ok(())
        }

        fn set_qp_bounds_live(&mut self, qp_min: u8, qp_max: u8) -> Result<(), String> {
            let next = Some((qp_min, qp_max));
            if self.qp_bounds == next {
                return Ok(());
            }
            self.qp_bounds = next;
            let lo = i64::from(qp_min.min(51));
            let hi = i64::from(qp_max.max(qp_min).min(51));
            opt_set_int(self.rt, self.avctx, "qmin", lo, false);
            opt_set_int(self.rt, self.avctx, "qmax", hi, false);
            Ok(())
        }

        fn reconfigure_dimensions(&mut self, width: u32, height: u32) -> Result<(), String> {
            let even_w = (width & !1).clamp(16, 4096);
            let even_h = (height & !1).clamp(16, 4096);
            if even_w != self.width || even_h != self.height {
                self.reopen_in_process(even_w, even_h)?;
            }
            Ok(())
        }

        fn take_pending_output(&mut self) -> Option<EncodedAccessUnit> {
            self.pending_outputs.pop_front()
        }
    }
}
