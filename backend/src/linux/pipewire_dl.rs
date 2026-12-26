//! Zero-build-dep dynamic `dlopen("libpipewire-0.3.so.0")` bindings and pure-Rust SPA POD
//! encoder/decoder for Wayland `ScreenCast` PipeWire streams.
//!
//! Avoids `pipewire-rs` / `libclang` / `libpipewire-0.3-dev` so `kuku-remote-backend` and
//! `kuku-remote-lite` compile cleanly in `debian:10` (`GLIBC <= 2.28`) with zero PipeWire
//! `DT_NEEDED` ELF entries.

#[cfg(target_os = "linux")]
use std::ffi::{CStr, c_char, c_int, c_void};
#[cfg(target_os = "linux")]
use std::sync::{Mutex, OnceLock};

// ============================================================================
// Pure-Rust SPA Type & Video Constants (`linux` + `test`)
// ============================================================================

pub const SPA_TYPE_ID: u32 = 3;
pub const SPA_TYPE_INT: u32 = 4;
pub const SPA_TYPE_LONG: u32 = 5;
pub const SPA_TYPE_RECTANGLE: u32 = 10;
pub const SPA_TYPE_FRACTION: u32 = 11;
pub const SPA_TYPE_OBJECT: u32 = 15;
pub const SPA_TYPE_CHOICE: u32 = 19;

pub const SPA_TYPE_OBJECT_FORMAT: u32 = 0x40003;
pub const SPA_TYPE_OBJECT_PARAM_BUFFERS: u32 = 0x40004;
pub const SPA_TYPE_OBJECT_PARAM_META: u32 = 0x40005;

pub const SPA_PARAM_ENUM_FORMAT: u32 = 3;
pub const SPA_PARAM_FORMAT: u32 = 4;
pub const SPA_PARAM_BUFFERS: u32 = 5;
pub const SPA_PARAM_META: u32 = 6;

pub const SPA_FORMAT_MEDIA_TYPE: u32 = 1;
pub const SPA_FORMAT_MEDIA_SUBTYPE: u32 = 2;
pub const SPA_FORMAT_VIDEO_FORMAT: u32 = 0x20001;
pub const SPA_FORMAT_VIDEO_MODIFIER: u32 = 0x20002;
pub const SPA_FORMAT_VIDEO_SIZE: u32 = 0x20003;
pub const SPA_FORMAT_AUDIO_FORMAT: u32 = 0x10001;
pub const SPA_FORMAT_AUDIO_RATE: u32 = 0x10003;
pub const SPA_FORMAT_AUDIO_CHANNELS: u32 = 0x10004;
pub const SPA_FORMAT_VIDEO_FRAMERATE: u32 = 0x20004;

pub const SPA_MEDIA_TYPE_AUDIO: u32 = 1;
pub const SPA_MEDIA_TYPE_VIDEO: u32 = 2;
pub const SPA_AUDIO_FORMAT_UNKNOWN: u32 = 0;
pub const SPA_AUDIO_FORMAT_S16_LE: u32 = 0x103;
pub const SPA_MEDIA_SUBTYPE_RAW: u32 = 1;

pub const SPA_VIDEO_FORMAT_UNKNOWN: u32 = 0;
pub const SPA_VIDEO_FORMAT_RGBX: u32 = 7;
pub const SPA_VIDEO_FORMAT_BGRX: u32 = 8;
#[cfg(target_os = "linux")]
pub const SPA_VIDEO_FORMAT_XRGB: u32 = 9;
#[cfg(target_os = "linux")]
pub const SPA_VIDEO_FORMAT_XBGR: u32 = 10;
pub const SPA_VIDEO_FORMAT_RGBA: u32 = 11;
pub const SPA_VIDEO_FORMAT_BGRA: u32 = 12;
#[cfg(target_os = "linux")]
pub const SPA_VIDEO_FORMAT_ARGB: u32 = 13;
#[cfg(target_os = "linux")]
pub const SPA_VIDEO_FORMAT_ABGR: u32 = 14;

pub const SPA_CHOICE_NONE: u32 = 0;
pub const SPA_CHOICE_RANGE: u32 = 1;
pub const SPA_CHOICE_ENUM: u32 = 3;
pub const SPA_CHOICE_FLAGS: u32 = 4;

pub const SPA_POD_PROP_FLAG_MANDATORY: u32 = 1 << 3;
pub const SPA_POD_PROP_FLAG_DONT_FIXATE: u32 = 1 << 4;

pub const SPA_PARAM_BUFFERS_BUFFERS: u32 = 1;
pub const SPA_PARAM_BUFFERS_DATA_TYPE: u32 = 6;

pub const SPA_PARAM_META_TYPE: u32 = 1;
pub const SPA_PARAM_META_SIZE: u32 = 2;

pub const SPA_DATA_MEMPTR: u32 = 1;
pub const SPA_DATA_MEMFD: u32 = 2;
pub const SPA_DATA_DMABUF: u32 = 3;

pub const SPA_META_HEADER: u32 = 1;
pub const SPA_META_CURSOR: u32 = 5;

#[cfg(target_os = "linux")]
pub const PW_DIRECTION_INPUT: u32 = 0;
#[cfg(target_os = "linux")]
pub const PW_STREAM_FLAG_AUTOCONNECT: u32 = 1 << 0;
#[cfg(target_os = "linux")]
pub const PW_STREAM_FLAG_MAP_BUFFERS: u32 = 1 << 2;

#[cfg(target_os = "linux")]
pub const PW_STREAM_STATE_ERROR: i32 = -1;
#[cfg(target_os = "linux")]
pub const PW_STREAM_STATE_UNCONNECTED: i32 = 0;
#[cfg(target_os = "linux")]
pub const PW_ID_ANY: u32 = 0xffff_ffff;
#[cfg(target_os = "linux")]
pub const PW_STREAM_STATE_PAUSED: i32 = 2;
#[cfg(target_os = "linux")]
pub const PW_STREAM_STATE_STREAMING: i32 = 3;

// ============================================================================
// C ABI Struct Layouts (`#[repr(C)]`)
// ============================================================================

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpaRectangle {
    pub width: u32,
    pub height: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpaFraction {
    pub num: u32,
    pub denom: u32,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpaPoint {
    pub x: i32,
    pub y: i32,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpaMetaBitmap {
    pub format: u32,
    pub size: SpaRectangle,
    pub stride: i32,
    pub offset: u32,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpaMetaCursor {
    pub id: u32,
    pub flags: u32,
    pub position: SpaPoint,
    pub hotspot: SpaPoint,
    pub bitmap_offset: u32,
}

#[cfg(target_os = "linux")]
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct SpaPod {
    pub size: u32,
    pub type_id: u32,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct SpaList {
    pub next: *mut SpaList,
    pub prev: *mut SpaList,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct SpaHook {
    pub link: SpaList,
    pub cb: SpaCallbacks,
    pub removed: Option<unsafe extern "C" fn(*mut SpaHook)>,
    pub priv_data: *mut c_void,
}

#[cfg(target_os = "linux")]
impl Default for SpaHook {
    fn default() -> Self {
        Self {
            link: SpaList {
                next: std::ptr::null_mut(),
                prev: std::ptr::null_mut(),
            },
            cb: SpaCallbacks {
                funcs: std::ptr::null(),
                data: std::ptr::null_mut(),
            },
            removed: None,
            priv_data: std::ptr::null_mut(),
        }
    }
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct SpaCallbacks {
    pub funcs: *const c_void,
    pub data: *mut c_void,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct PwStreamEvents {
    pub version: u32,
    pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    pub state_changed: Option<unsafe extern "C" fn(*mut c_void, i32, i32, *const c_char)>,
    pub control_info: Option<unsafe extern "C" fn(*mut c_void, u32, *const c_void)>,
    pub io_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *mut c_void, u32)>,
    pub param_changed: Option<unsafe extern "C" fn(*mut c_void, u32, *const SpaPod)>,
    pub add_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    pub remove_buffer: Option<unsafe extern "C" fn(*mut c_void, *mut PwBuffer)>,
    pub process: Option<unsafe extern "C" fn(*mut c_void)>,
    pub drained: Option<unsafe extern "C" fn(*mut c_void)>,
    pub command: Option<unsafe extern "C" fn(*mut c_void, *const c_void)>,
    pub trigger_done: Option<unsafe extern "C" fn(*mut c_void)>,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct PwBuffer {
    pub buffer: *mut SpaBuffer,
    pub user_data: *mut c_void,
    pub size: u64,
    pub requested: u64,
    pub time: i64,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct SpaBuffer {
    pub n_metas: u32,
    pub n_datas: u32,
    pub metas: *mut SpaMeta,
    pub datas: *mut SpaData,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct SpaMeta {
    pub type_id: u32,
    pub size: u32,
    pub data: *mut c_void,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct SpaChunk {
    pub offset: u32,
    pub size: u32,
    pub stride: i32,
    pub flags: i32,
}

#[cfg(target_os = "linux")]
#[repr(C)]
pub struct SpaData {
    pub type_id: u32,
    pub flags: u32,
    pub fd: i64,
    pub mapoffset: u32,
    pub maxsize: u32,
    pub data: *mut c_void,
    pub chunk: *mut SpaChunk,
}

// ============================================================================
// Pure-Rust 8-byte-Aligned SPA POD Builder & Parser (`linux` + `test`)
// ============================================================================

/// 8-byte aligned buffer builder for `struct spa_pod` payloads (`words: Vec<u64>` guarantees
/// `SPA_IS_ALIGNED(pod, 8)` regardless of byte length).
#[derive(Debug, Default, Clone)]
pub struct SpaPodBuilder {
    words: Vec<u64>,
    byte_len: usize,
}

impl SpaPodBuilder {
    pub fn new() -> Self {
        Self {
            words: Vec::with_capacity(64),
            byte_len: 0,
        }
    }

    #[cfg(test)]
    pub fn as_bytes(&self) -> &[u8] {
        // SAFETY: `self.words` holds `ceil(byte_len / 8)` initialized `u64`s, so `byte_len`
        // consecutive bytes starting at `words.as_ptr()` are initialized and readable.
        unsafe { std::slice::from_raw_parts(self.words.as_ptr().cast::<u8>(), self.byte_len) }
    }

    #[cfg(target_os = "linux")]
    pub fn as_pod_ptr(&self) -> *const SpaPod {
        self.words.as_ptr().cast::<SpaPod>()
    }

    fn write_bytes_at(&mut self, offset: usize, src: &[u8]) {
        let end = offset.saturating_add(src.len());
        let needed_words = end.div_ceil(8);
        if self.words.len() < needed_words {
            self.words.resize(needed_words, 0);
        }
        for (i, &b) in src.iter().enumerate() {
            let p = offset + i;
            let shift = (p & 7) * 8;
            let w = &mut self.words[p >> 3];
            *w = (*w & !(0xffu64 << shift)) | (u64::from(b) << shift);
        }
        if end > self.byte_len {
            self.byte_len = end;
        }
    }

    fn push_bytes(&mut self, src: &[u8]) {
        let off = self.byte_len;
        self.write_bytes_at(off, src);
    }

    fn pad8(&mut self) {
        let padded = align8(self.byte_len);
        let needed_words = padded.div_ceil(8);
        if self.words.len() < needed_words {
            self.words.resize(needed_words, 0);
        }
        self.byte_len = padded;
    }

    fn push_u32(&mut self, v: u32) {
        self.push_bytes(&v.to_ne_bytes());
    }

    fn push_i32(&mut self, v: i32) {
        self.push_bytes(&v.to_ne_bytes());
    }

    fn push_i64(&mut self, v: i64) {
        self.push_bytes(&v.to_ne_bytes());
    }

    /// Writes a `SPA_TYPE_Object` header, runs `f`, and backfills the exact payload `size`.
    pub fn write_object(&mut self, obj_type: u32, obj_id: u32, f: impl FnOnce(&mut Self)) {
        let size_pos = self.byte_len;
        self.push_u32(0); // placeholder size
        self.push_u32(SPA_TYPE_OBJECT);
        let body_start = self.byte_len;
        self.push_u32(obj_type);
        self.push_u32(obj_id);
        f(self);
        let body_len = (self.byte_len - body_start) as u32;
        self.write_bytes_at(size_pos, &body_len.to_ne_bytes());
        self.pad8();
    }

    pub fn add_prop_id(&mut self, key: u32, val: u32) {
        self.push_u32(key);
        self.push_u32(0); // flags
        self.push_u32(4); // pod size
        self.push_u32(SPA_TYPE_ID);
        self.push_u32(val);
        self.pad8();
    }

    pub fn add_prop_choice_ids(&mut self, key: u32, choice_type: u32, vals: &[u32]) {
        self.push_u32(key);
        self.push_u32(0); // flags
        let pod_size = 16 + (vals.len() * 4) as u32;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(choice_type);
        self.push_u32(0); // choice flags
        self.push_u32(4); // child size
        self.push_u32(SPA_TYPE_ID);
        for &v in vals {
            self.push_u32(v);
        }
        self.pad8();
    }

    pub fn add_prop_choice_long_enum(&mut self, key: u32, prop_flags: u32, vals: &[i64]) {
        self.push_u32(key);
        self.push_u32(prop_flags);
        let pod_size = 16 + (vals.len() * 8) as u32;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_ENUM);
        self.push_u32(0);
        self.push_u32(8);
        self.push_u32(SPA_TYPE_LONG);
        for &v in vals {
            self.push_i64(v);
        }
        self.pad8();
    }

    pub fn add_prop_choice_flags_int(&mut self, key: u32, mask: i32) {
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = 16 + 4;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_FLAGS);
        self.push_u32(0);
        self.push_u32(4);
        self.push_u32(SPA_TYPE_INT);
        self.push_i32(mask);
        self.pad8();
    }

    pub fn add_prop_choice_int_range(
        &mut self,
        key: u32,
        default_v: i32,
        min_v: i32,
        max_v: i32,
    ) {
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = 16 + 3 * 4;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_RANGE);
        self.push_u32(0);
        self.push_u32(4);
        self.push_u32(SPA_TYPE_INT);
        self.push_i32(default_v);
        self.push_i32(min_v);
        self.push_i32(max_v);
        self.pad8();
    }

    pub fn add_prop_choice_rect_range(
        &mut self,
        key: u32,
        def: SpaRectangle,
        min: SpaRectangle,
        max: SpaRectangle,
    ) {
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = 16 + 3 * 8;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_RANGE);
        self.push_u32(0);
        self.push_u32(8);
        self.push_u32(SPA_TYPE_RECTANGLE);
        for r in [def, min, max] {
            self.push_u32(r.width);
            self.push_u32(r.height);
        }
        self.pad8();
    }

    pub fn add_prop_choice_fraction_range(
        &mut self,
        key: u32,
        def: SpaFraction,
        min: SpaFraction,
        max: SpaFraction,
    ) {
        self.push_u32(key);
        self.push_u32(0);
        let pod_size = 16 + 3 * 8;
        self.push_u32(pod_size);
        self.push_u32(SPA_TYPE_CHOICE);
        self.push_u32(SPA_CHOICE_RANGE);
        self.push_u32(0);
        self.push_u32(8);
        self.push_u32(SPA_TYPE_FRACTION);
        for fr in [def, min, max] {
            self.push_u32(fr.num);
            self.push_u32(fr.denom);
        }
        self.pad8();
    }

    pub fn add_prop_int(&mut self, key: u32, val: i32) {
        self.push_u32(key);
        self.push_u32(0);
        self.push_u32(4);
        self.push_u32(SPA_TYPE_INT);
        self.push_i32(val);
        self.pad8();
    }
}

/// Builds the initial `SPA_PARAM_EnumFormat` pod offering raw 32-bit RGB/BGR SHM video formats.
pub fn build_enum_video_format_pod(_max_fps: u32) -> SpaPodBuilder {
    let mut b = SpaPodBuilder::new();
    b.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT, |obj| {
        obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        obj.add_prop_choice_ids(
            SPA_FORMAT_VIDEO_FORMAT,
            SPA_CHOICE_ENUM,
            &[
                SPA_VIDEO_FORMAT_BGRX,
                SPA_VIDEO_FORMAT_BGRX,
                SPA_VIDEO_FORMAT_BGRA,
                SPA_VIDEO_FORMAT_RGBX,
                SPA_VIDEO_FORMAT_RGBA,
            ],
        );
        obj.add_prop_choice_rect_range(
            SPA_FORMAT_VIDEO_SIZE,
            SpaRectangle {
                width: 1920,
                height: 1080,
            },
            SpaRectangle {
                width: 1,
                height: 1,
            },
            SpaRectangle {
                width: 8192,
                height: 8192,
            },
        );
        obj.add_prop_choice_fraction_range(
            SPA_FORMAT_VIDEO_FRAMERATE,
            SpaFraction { num: 0, denom: 1 },
            SpaFraction { num: 0, denom: 1 },
            SpaFraction { num: 1000, denom: 1 },
        );
    });
    b
}

/// Builds an `SPA_PARAM_EnumFormat` pod advertising DMA-BUF modifiers (`MANDATORY | DONT_FIXATE`)
/// for KDE KWin / GNOME Mutter two-step modifier negotiation.
#[cfg(test)]
pub fn build_enum_video_format_dmabuf_pod(_max_fps: u32, modifiers: &[i64]) -> SpaPodBuilder {
    let mut b = SpaPodBuilder::new();
    b.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT, |obj| {
        obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        obj.add_prop_choice_ids(
            SPA_FORMAT_VIDEO_FORMAT,
            SPA_CHOICE_ENUM,
            &[
                SPA_VIDEO_FORMAT_BGRX,
                SPA_VIDEO_FORMAT_BGRX,
                SPA_VIDEO_FORMAT_BGRA,
                SPA_VIDEO_FORMAT_RGBX,
                SPA_VIDEO_FORMAT_RGBA,
            ],
        );
        let mods: &[i64] = if modifiers.is_empty() { &[0, 0] } else { modifiers };
        obj.add_prop_choice_long_enum(
            SPA_FORMAT_VIDEO_MODIFIER,
            SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE,
            mods,
        );
        obj.add_prop_choice_rect_range(
            SPA_FORMAT_VIDEO_SIZE,
            SpaRectangle {
                width: 1920,
                height: 1080,
            },
            SpaRectangle {
                width: 1,
                height: 1,
            },
            SpaRectangle {
                width: 8192,
                height: 8192,
            },
        );
        obj.add_prop_choice_fraction_range(
            SPA_FORMAT_VIDEO_FRAMERATE,
            SpaFraction { num: 0, denom: 1 },
            SpaFraction { num: 0, denom: 1 },
            SpaFraction { num: 1000, denom: 1 },
        );
    });
    b
}

/// Builds an `SPA_PARAM_EnumFormat` pod for a single pixel `spa_format` advertising real GPU
/// DMA-BUF modifiers (`MANDATORY | DONT_FIXATE`) for KWin / Mutter modifier negotiation.
#[cfg(any(target_os = "linux", test))]
pub fn build_enum_video_format_dmabuf_pod_single(
    _max_fps: u32,
    spa_format: u32,
    modifiers: &[i64],
) -> SpaPodBuilder {
    let mut b = SpaPodBuilder::new();
    b.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT, |obj| {
        obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
        obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        obj.add_prop_id(SPA_FORMAT_VIDEO_FORMAT, spa_format);
        let mut choice_mods: Vec<i64> = Vec::with_capacity(modifiers.len().saturating_add(1).max(2));
        if let Some(&first) = modifiers.first() {
            choice_mods.push(first);
            choice_mods.extend_from_slice(modifiers);
        } else {
            choice_mods.extend_from_slice(&[0, 0]);
        }
        obj.add_prop_choice_long_enum(
            SPA_FORMAT_VIDEO_MODIFIER,
            SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE,
            &choice_mods,
        );
        obj.add_prop_choice_rect_range(
            SPA_FORMAT_VIDEO_SIZE,
            SpaRectangle {
                width: 1920,
                height: 1080,
            },
            SpaRectangle {
                width: 1,
                height: 1,
            },
            SpaRectangle {
                width: 8192,
                height: 8192,
            },
        );
        obj.add_prop_choice_fraction_range(
            SPA_FORMAT_VIDEO_FRAMERATE,
            SpaFraction { num: 0, denom: 1 },
            SpaFraction { num: 0, denom: 1 },
            SpaFraction { num: 1000, denom: 1 },
        );
    });
    b
}

/// Builds `SPA_PARAM_Buffers` accepting `MemFd`, `MemPtr`, and optionally `DmaBuf` via `SPA_CHOICE_FLAGS`.
pub fn build_param_buffers_pod(allow_dmabuf: bool) -> SpaPodBuilder {
    let mut b = SpaPodBuilder::new();
    b.write_object(SPA_TYPE_OBJECT_PARAM_BUFFERS, SPA_PARAM_BUFFERS, |obj| {
        obj.add_prop_choice_int_range(SPA_PARAM_BUFFERS_BUFFERS, 4, 1, 16);
        let data_mask = (1i32 << SPA_DATA_MEMFD)
            | (1i32 << SPA_DATA_MEMPTR)
            | if allow_dmabuf {
                1i32 << SPA_DATA_DMABUF
            } else {
                0
            };
        obj.add_prop_choice_flags_int(SPA_PARAM_BUFFERS_DATA_TYPE, data_mask);
    });
    b
}

/// Builds `SPA_PARAM_Meta` with a fixed size (e.g. `SPA_META_Header` = 32).
pub fn build_param_meta_pod(meta_type: u32, byte_size: i32) -> SpaPodBuilder {
    let mut b = SpaPodBuilder::new();
    b.write_object(SPA_TYPE_OBJECT_PARAM_META, SPA_PARAM_META, |obj| {
        obj.add_prop_id(SPA_PARAM_META_TYPE, meta_type);
        obj.add_prop_int(SPA_PARAM_META_SIZE, byte_size);
    });
    b
}

/// Builds `SPA_PARAM_Meta` with a `SPA_CHOICE_RANGE` size (required for `SPA_META_Cursor` on KWin/Mutter).
pub fn build_param_meta_range_pod(
    meta_type: u32,
    default_size: i32,
    min_size: i32,
    max_size: i32,
) -> SpaPodBuilder {
    let mut b = SpaPodBuilder::new();
    b.write_object(SPA_TYPE_OBJECT_PARAM_META, SPA_PARAM_META, |obj| {
        obj.add_prop_id(SPA_PARAM_META_TYPE, meta_type);
        obj.add_prop_choice_int_range(SPA_PARAM_META_SIZE, default_size, min_size, max_size);
    });
    b
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedVideoFormat {
    pub spa_format: u32,
    pub width: u32,
    pub height: u32,
    pub modifier: Option<u64>,
    pub modifier_fixated: bool,
    pub candidate_modifiers: Vec<u64>,
}

fn read_u32_ne(bytes: &[u8], off: usize) -> Option<u32> {
    let slice = bytes.get(off..off + 4)?;
    Some(u32::from_ne_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i64_ne(bytes: &[u8], off: usize) -> Option<i64> {
    let slice = bytes.get(off..off + 8)?;
    Some(i64::from_ne_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn align8(n: usize) -> usize {
    (n + 7) & !7
}

/// Parses raw SPA POD bytes from `param_changed(SPA_PARAM_Format, param)` without `libspa` headers.
pub fn parse_negotiated_video_format_bytes(raw: &[u8]) -> Option<NegotiatedVideoFormat> {
    if raw.len() < 16 {
        return None;
    }
    let obj_size = read_u32_ne(raw, 0)? as usize;
    let obj_type = read_u32_ne(raw, 4)?;
    if obj_type != SPA_TYPE_OBJECT {
        return None;
    }
    let body_end = (8 + obj_size).min(raw.len());
    if body_end < 16 {
        return None;
    }
    let spa_obj_type = read_u32_ne(raw, 8)?;
    if spa_obj_type != SPA_TYPE_OBJECT_FORMAT {
        return None;
    }

    let mut fmt = SPA_VIDEO_FORMAT_UNKNOWN;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut modifier: Option<u64> = None;
    let mut modifier_fixated = true;
    let mut candidate_modifiers: Vec<u64> = Vec::new();

    let mut pos = 16usize;
    while pos + 16 <= body_end {
        let prop_key = read_u32_ne(raw, pos)?;
        let prop_flags = read_u32_ne(raw, pos + 4)?;
        let val_size = read_u32_ne(raw, pos + 8)? as usize;
        let val_type = read_u32_ne(raw, pos + 12)?;
        let val_payload_start = pos + 16;
        let val_payload_end = val_payload_start.saturating_add(val_size);
        if val_payload_end > body_end {
            break;
        }
        let val_bytes = &raw[val_payload_start..val_payload_end];

        match prop_key {
            SPA_FORMAT_VIDEO_FORMAT => {
                if val_type == SPA_TYPE_ID && val_bytes.len() >= 4 {
                    fmt = read_u32_ne(val_bytes, 0)?;
                } else if val_type == SPA_TYPE_CHOICE && val_bytes.len() >= 20 {
                    // Choice body: [choice_type(4), flags(4), child_size(4), child_type(4), first_elem...]
                    let child_type = read_u32_ne(val_bytes, 12)?;
                    if child_type == SPA_TYPE_ID {
                        fmt = read_u32_ne(val_bytes, 16)?;
                    }
                }
            }
            SPA_FORMAT_VIDEO_SIZE => {
                if val_type == SPA_TYPE_RECTANGLE && val_bytes.len() >= 8 {
                    width = read_u32_ne(val_bytes, 0)?;
                    height = read_u32_ne(val_bytes, 4)?;
                } else if val_type == SPA_TYPE_CHOICE && val_bytes.len() >= 24 {
                    let child_type = read_u32_ne(val_bytes, 12)?;
                    if child_type == SPA_TYPE_RECTANGLE {
                        width = read_u32_ne(val_bytes, 16)?;
                        height = read_u32_ne(val_bytes, 20)?;
                    }
                }
            }
            SPA_FORMAT_VIDEO_MODIFIER => {
                if val_type == SPA_TYPE_LONG && val_bytes.len() >= 8 {
                    let m = read_i64_ne(val_bytes, 0)? as u64;
                    modifier = Some(m);
                    modifier_fixated = true;
                    candidate_modifiers.push(m);
                } else if val_type == SPA_TYPE_CHOICE && val_bytes.len() >= 24 {
                    let choice_type = read_u32_ne(val_bytes, 0)?;
                    let child_type = read_u32_ne(val_bytes, 12)?;
                    if child_type == SPA_TYPE_LONG {
                        let first = read_i64_ne(val_bytes, 16)? as u64;
                        modifier = Some(first);
                        modifier_fixated = !((prop_flags & SPA_POD_PROP_FLAG_DONT_FIXATE) != 0
                            && choice_type != SPA_CHOICE_NONE);
                        let mut off = 16usize;
                        while off + 8 <= val_bytes.len() {
                            if let Some(v) = read_i64_ne(val_bytes, off) {
                                candidate_modifiers.push(v as u64);
                            }
                            off += 8;
                        }
                    }
                }
            }
            _ => {}
        }

        pos = align8(val_payload_end);
    }

    if fmt == SPA_VIDEO_FORMAT_UNKNOWN || width == 0 || height == 0 {
        return None;
    }
    Some(NegotiatedVideoFormat {
        spa_format: fmt,
        width,
        height,
        modifier,
        modifier_fixated,
        candidate_modifiers,
    })
}

#[cfg(target_os = "linux")]
pub unsafe fn parse_negotiated_video_format_ptr(pod: *const SpaPod) -> Option<NegotiatedVideoFormat> {
    if pod.is_null() {
        return None;
    }
    let header = unsafe { *pod };
    let total_len = 8usize.checked_add(header.size as usize)?;
    if total_len > 65_536 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pod.cast::<u8>(), total_len) };
    parse_negotiated_video_format_bytes(bytes)
}

/// Builds an 8-byte-aligned `SPA_PARAM_EnumFormat` pod requesting interleaved raw `S16_LE` audio.
pub fn build_enum_audio_format_pod(sample_rate_hz: u32, channels: u32) -> SpaPodBuilder {
    let mut b = SpaPodBuilder::new();
    b.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_ENUM_FORMAT, |obj| {
        obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_AUDIO);
        obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
        obj.add_prop_id(SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_S16_LE);
        obj.add_prop_int(SPA_FORMAT_AUDIO_RATE, sample_rate_hz as i32);
        obj.add_prop_int(SPA_FORMAT_AUDIO_CHANNELS, channels as i32);
    });
    b
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NegotiatedAudioFormat {
    pub spa_format: u32,
    pub rate: u32,
    pub channels: u32,
}

/// Parses raw SPA POD bytes from `param_changed(SPA_PARAM_Format, param)` for raw audio streams.
pub fn parse_negotiated_audio_format_bytes(raw: &[u8]) -> Option<NegotiatedAudioFormat> {
    if raw.len() < 16 {
        return None;
    }
    let obj_size = read_u32_ne(raw, 0)? as usize;
    if read_u32_ne(raw, 4)? != SPA_TYPE_OBJECT {
        return None;
    }
    let body_end = (8 + obj_size).min(raw.len());
    if body_end < 16 || read_u32_ne(raw, 8)? != SPA_TYPE_OBJECT_FORMAT {
        return None;
    }

    let mut media_type = 0u32;
    let mut media_subtype: Option<u32> = None;
    let mut spa_format = SPA_AUDIO_FORMAT_UNKNOWN;
    let mut rate = 0u32;
    let mut channels = 0u32;

    let mut pos = 16usize;
    while pos + 16 <= body_end {
        let prop_key = read_u32_ne(raw, pos)?;
        let val_size = read_u32_ne(raw, pos + 8)? as usize;
        let val_type = read_u32_ne(raw, pos + 12)?;
        let val_start = pos + 16;
        let val_end = val_start.saturating_add(val_size);
        if val_end > body_end {
            break;
        }
        let val = &raw[val_start..val_end];
        match prop_key {
            SPA_FORMAT_MEDIA_TYPE if val_type == SPA_TYPE_ID && val.len() >= 4 => {
                media_type = read_u32_ne(val, 0)?;
            }
            SPA_FORMAT_MEDIA_SUBTYPE if val_type == SPA_TYPE_ID && val.len() >= 4 => {
                media_subtype = Some(read_u32_ne(val, 0)?);
            }
            SPA_FORMAT_AUDIO_FORMAT => {
                if val_type == SPA_TYPE_ID && val.len() >= 4 {
                    spa_format = read_u32_ne(val, 0)?;
                } else if val_type == SPA_TYPE_CHOICE
                    && val.len() >= 20
                    && read_u32_ne(val, 12)? == SPA_TYPE_ID
                {
                    spa_format = read_u32_ne(val, 16)?;
                }
            }
            SPA_FORMAT_AUDIO_RATE => {
                if val_type == SPA_TYPE_INT && val.len() >= 4 {
                    rate = read_u32_ne(val, 0)?;
                } else if val_type == SPA_TYPE_CHOICE
                    && val.len() >= 20
                    && read_u32_ne(val, 12)? == SPA_TYPE_INT
                {
                    rate = read_u32_ne(val, 16)?;
                }
            }
            SPA_FORMAT_AUDIO_CHANNELS => {
                if val_type == SPA_TYPE_INT && val.len() >= 4 {
                    channels = read_u32_ne(val, 0)?;
                } else if val_type == SPA_TYPE_CHOICE
                    && val.len() >= 20
                    && read_u32_ne(val, 12)? == SPA_TYPE_INT
                {
                    channels = read_u32_ne(val, 16)?;
                }
            }
            _ => {}
        }
        pos = align8(val_end);
    }

    if media_type != SPA_MEDIA_TYPE_AUDIO
        || media_subtype.is_some_and(|st| st != SPA_MEDIA_SUBTYPE_RAW)
        || spa_format == SPA_AUDIO_FORMAT_UNKNOWN
        || rate == 0
        || channels == 0
    {
        return None;
    }
    Some(NegotiatedAudioFormat {
        spa_format,
        rate,
        channels,
    })
}

#[cfg(target_os = "linux")]
pub unsafe fn parse_negotiated_audio_format_ptr(pod: *const SpaPod) -> Option<NegotiatedAudioFormat> {
    if pod.is_null() {
        return None;
    }
    let header = unsafe { *pod };
    let total_len = 8usize.checked_add(header.size as usize)?;
    if total_len > 65_536 {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(pod.cast::<u8>(), total_len) };
    parse_negotiated_audio_format_bytes(bytes)
}

// ============================================================================
// Dynamic `libpipewire-0.3.so.0` Symbol Table (`#[cfg(target_os = "linux")]`)
// ============================================================================

#[cfg(target_os = "linux")]
pub struct PipeWireLib {
    pub pw_init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char),
    pub pw_thread_loop_new: unsafe extern "C" fn(*const c_char, *const c_void) -> *mut c_void,
    pub pw_thread_loop_start: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub pw_thread_loop_stop: unsafe extern "C" fn(*mut c_void),
    pub pw_thread_loop_destroy: unsafe extern "C" fn(*mut c_void),
    pub pw_thread_loop_lock: unsafe extern "C" fn(*mut c_void),
    pub pw_thread_loop_unlock: unsafe extern "C" fn(*mut c_void),
    pub pw_thread_loop_get_loop: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
    pub pw_context_new:
        unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void,
    pub pw_context_connect:
        Option<unsafe extern "C" fn(*mut c_void, *mut c_void, usize) -> *mut c_void>,
    pub pw_context_connect_fd:
        unsafe extern "C" fn(*mut c_void, c_int, *mut c_void, usize) -> *mut c_void,
    pub pw_context_destroy: unsafe extern "C" fn(*mut c_void),
    pub pw_core_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub pw_properties_new: unsafe extern "C" fn(*const c_char, ...) -> *mut c_void,
    pub pw_stream_new:
        unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_void) -> *mut c_void,
    pub pw_stream_add_listener: unsafe extern "C" fn(
        *mut c_void,
        *mut SpaHook,
        *const PwStreamEvents,
        *mut c_void,
    ),
    pub pw_stream_connect: unsafe extern "C" fn(
        *mut c_void,
        u32,
        u32,
        u32,
        *mut *const SpaPod,
        u32,
    ) -> c_int,
    pub pw_stream_update_params:
        unsafe extern "C" fn(*mut c_void, *mut *const SpaPod, u32) -> c_int,
    pub pw_stream_dequeue_buffer: unsafe extern "C" fn(*mut c_void) -> *mut PwBuffer,
    pub pw_stream_queue_buffer: unsafe extern "C" fn(*mut c_void, *mut PwBuffer) -> c_int,
    pub pw_stream_disconnect: unsafe extern "C" fn(*mut c_void) -> c_int,
    pub pw_stream_destroy: unsafe extern "C" fn(*mut c_void),
    pub pw_stream_set_active: Option<unsafe extern "C" fn(*mut c_void, bool) -> c_int>,
}

#[cfg(target_os = "linux")]
static PIPEWIRE_LIB: OnceLock<PipeWireLib> = OnceLock::new();

#[cfg(target_os = "linux")]
static PIPEWIRE_LOAD_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

#[cfg(target_os = "linux")]
static LAST_PIPEWIRE_LOAD_ERROR: OnceLock<Mutex<Option<String>>> = OnceLock::new();

#[cfg(target_os = "linux")]
static PW_INIT_DONE: OnceLock<()> = OnceLock::new();

#[cfg(target_os = "linux")]
const PIPEWIRE_CANDIDATES: &[&CStr] = &[
    c"libpipewire-0.3.so.0",
    c"libpipewire-0.3.so",
    c"/usr/lib64/libpipewire-0.3.so.0",
    c"/usr/lib/x86_64-linux-gnu/libpipewire-0.3.so.0",
    c"/usr/lib/aarch64-linux-gnu/libpipewire-0.3.so.0",
    c"/lib64/libpipewire-0.3.so.0",
];

#[cfg(target_os = "linux")]
pub(crate) fn last_pipewire_load_error() -> Option<String> {
    LAST_PIPEWIRE_LOAD_ERROR
        .get()
        .and_then(|m| m.lock().ok())
        .and_then(|g| g.clone())
}

#[cfg(target_os = "linux")]
fn set_last_pipewire_load_error(err: Option<String>) -> bool {
    let cell = LAST_PIPEWIRE_LOAD_ERROR.get_or_init(|| Mutex::new(None));
    if let Ok(mut g) = cell.lock() {
        let changed = *g != err;
        *g = err;
        changed
    } else {
        false
    }
}

#[cfg(target_os = "linux")]
impl PipeWireLib {
    fn try_load_uncached() -> Result<Self, String> {
        let lib = unsafe {
            let h = super::sys_dl::open_any_with_errors(PIPEWIRE_CANDIDATES)?;
            let pw_init: unsafe extern "C" fn(*mut c_int, *mut *mut *mut c_char) =
                super::sys_dl::load_sym_with_error(h, c"pw_init")?;
            Self {
                pw_init,
                pw_thread_loop_new: super::sys_dl::load_sym_with_error(h, c"pw_thread_loop_new")?,
                pw_thread_loop_start: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_thread_loop_start",
                )?,
                pw_thread_loop_stop: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_thread_loop_stop",
                )?,
                pw_thread_loop_destroy: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_thread_loop_destroy",
                )?,
                pw_thread_loop_lock: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_thread_loop_lock",
                )?,
                pw_thread_loop_unlock: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_thread_loop_unlock",
                )?,
                pw_thread_loop_get_loop: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_thread_loop_get_loop",
                )?,
                pw_context_new: super::sys_dl::load_sym_with_error(h, c"pw_context_new")?,
                pw_context_connect: super::sys_dl::load_sym(h, c"pw_context_connect"),
                pw_context_connect_fd: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_context_connect_fd",
                )?,
                pw_context_destroy: super::sys_dl::load_sym_with_error(h, c"pw_context_destroy")?,
                pw_core_disconnect: super::sys_dl::load_sym_with_error(h, c"pw_core_disconnect")?,
                pw_properties_new: super::sys_dl::load_sym_with_error(h, c"pw_properties_new")?,
                pw_stream_new: super::sys_dl::load_sym_with_error(h, c"pw_stream_new")?,
                pw_stream_add_listener: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_stream_add_listener",
                )?,
                pw_stream_connect: super::sys_dl::load_sym_with_error(h, c"pw_stream_connect")?,
                pw_stream_update_params: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_stream_update_params",
                )?,
                pw_stream_dequeue_buffer: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_stream_dequeue_buffer",
                )?,
                pw_stream_queue_buffer: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_stream_queue_buffer",
                )?,
                pw_stream_disconnect: super::sys_dl::load_sym_with_error(
                    h,
                    c"pw_stream_disconnect",
                )?,
                pw_stream_destroy: super::sys_dl::load_sym_with_error(h, c"pw_stream_destroy")?,
                pw_stream_set_active: super::sys_dl::load_sym(h, c"pw_stream_set_active"),
            }
        };
        PW_INIT_DONE.get_or_init(|| unsafe {
            (lib.pw_init)(std::ptr::null_mut(), std::ptr::null_mut());
        });
        Ok(lib)
    }

    pub fn load() -> Option<&'static Self> {
        if let Some(lib) = PIPEWIRE_LIB.get() {
            return Some(lib);
        }
        let _guard = PIPEWIRE_LOAD_LOCK
            .get_or_init(|| Mutex::new(()))
            .lock()
            .ok();
        if let Some(lib) = PIPEWIRE_LIB.get() {
            return Some(lib);
        }
        match Self::try_load_uncached() {
            Ok(lib) => {
                set_last_pipewire_load_error(None);
                let _ = PIPEWIRE_LIB.set(lib);
                PIPEWIRE_LIB.get()
            }
            Err(err) => {
                if set_last_pipewire_load_error(Some(err.clone())) {
                    tracing::warn!(error = %err, "Failed to dynamically load libpipewire-0.3");
                    kuku_proto::record_diag(
                        kuku_proto::DiagLevel::Warn,
                        "host.perm",
                        &format!("libpipewire-0.3 load failed: {err}"),
                    );
                }
                None
            }
        }
    }

    pub fn is_available() -> bool {
        Self::load().is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enum_video_format_pod_is_8_byte_aligned_and_roundtrips() {
        let pod = build_enum_video_format_pod(60);
        let bytes = pod.as_bytes();
        assert_eq!(bytes.len() % 8, 0);
        let size = read_u32_ne(bytes, 0).unwrap() as usize;
        let ty = read_u32_ne(bytes, 4).unwrap();
        assert_eq!(ty, SPA_TYPE_OBJECT);
        assert_eq!(align8(8 + size), bytes.len());

        let parsed = parse_negotiated_video_format_bytes(bytes).expect("roundtrip video format");
        assert_eq!(parsed.spa_format, SPA_VIDEO_FORMAT_BGRX);
        assert_eq!((parsed.width, parsed.height), (1920, 1080));
        assert_eq!(parsed.modifier, None);
    }

    #[test]
    fn param_buffers_and_meta_pods_are_valid_8_byte_aligned_objects() {
        let bufs = build_param_buffers_pod(true);
        assert_eq!(bufs.as_bytes().len() % 8, 0);
        assert_eq!(read_u32_ne(bufs.as_bytes(), 4), Some(SPA_TYPE_OBJECT));
        assert_eq!(
            read_u32_ne(bufs.as_bytes(), 8),
            Some(SPA_TYPE_OBJECT_PARAM_BUFFERS)
        );

        let meta = build_param_meta_pod(SPA_META_HEADER, 32);
        assert_eq!(meta.as_bytes().len() % 8, 0);
        assert_eq!(
            read_u32_ne(meta.as_bytes(), 8),
            Some(SPA_TYPE_OBJECT_PARAM_META)
        );
        let cur = build_param_meta_range_pod(SPA_META_CURSOR, 65_584, 28, 262_192);
        assert_eq!(cur.as_bytes().len() % 8, 0);

        let dmabuf_pod = build_enum_video_format_dmabuf_pod(60, &[0, 0, 0x0100_0000_0000_0001]);
        let parsed = parse_negotiated_video_format_bytes(dmabuf_pod.as_bytes()).expect("dmabuf");
        assert!(!parsed.modifier_fixated);
        assert!(parsed.candidate_modifiers.contains(&0x0100_0000_0000_0001));
    }

    #[test]
    fn parse_negotiated_video_format_extracts_explicit_rect_and_modifier() {
        let mut b = SpaPodBuilder::new();
        b.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT, |obj| {
            obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
            obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
            obj.add_prop_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_BGRA);
            // Rectangle property
            obj.push_u32(SPA_FORMAT_VIDEO_SIZE);
            obj.push_u32(0);
            obj.push_u32(8);
            obj.push_u32(SPA_TYPE_RECTANGLE);
            obj.push_u32(2560);
            obj.push_u32(1440);
            // Long modifier property
            obj.push_u32(SPA_FORMAT_VIDEO_MODIFIER);
            obj.push_u32(0);
            obj.push_u32(8);
            obj.push_u32(SPA_TYPE_LONG);
            obj.push_i64(0x0100_0000_0000_0001_i64);
        });

        let parsed = parse_negotiated_video_format_bytes(b.as_bytes()).expect("parsed");
        assert_eq!(parsed.spa_format, SPA_VIDEO_FORMAT_BGRA);
        assert_eq!((parsed.width, parsed.height), (2560, 1440));
        assert_eq!(parsed.modifier, Some(0x0100_0000_0000_0001));
        assert!(parsed.modifier_fixated);
    }

    fn find_pod_prop(raw: &[u8], target_key: u32) -> Option<(u32, u32, &[u8])> {
        let obj_size = read_u32_ne(raw, 0)? as usize;
        let body_end = (8 + obj_size).min(raw.len());
        let mut pos = 16usize;
        while pos + 16 <= body_end {
            let key = read_u32_ne(raw, pos)?;
            let flags = read_u32_ne(raw, pos + 4)?;
            let val_size = read_u32_ne(raw, pos + 8)? as usize;
            let val_type = read_u32_ne(raw, pos + 12)?;
            let end = pos + 16 + val_size;
            if end > body_end {
                break;
            }
            if key == target_key {
                return Some((flags, val_type, &raw[pos + 16..end]));
            }
            pos = align8(end);
        }
        None
    }

    #[test]
    fn choice_none_modifier_without_dont_fixate_is_treated_as_fixated() {
        let mut b = SpaPodBuilder::new();
        b.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT, |obj| {
            obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
            obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
            obj.add_prop_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_BGRX);
            obj.push_u32(SPA_FORMAT_VIDEO_SIZE);
            obj.push_u32(0);
            obj.push_u32(8);
            obj.push_u32(SPA_TYPE_RECTANGLE);
            obj.push_u32(1920);
            obj.push_u32(1080);
            obj.push_u32(SPA_FORMAT_VIDEO_MODIFIER);
            obj.push_u32(0); // no DONT_FIXATE
            obj.push_u32(24);
            obj.push_u32(SPA_TYPE_CHOICE);
            obj.push_u32(SPA_CHOICE_NONE);
            obj.push_u32(0);
            obj.push_u32(8);
            obj.push_u32(SPA_TYPE_LONG);
            obj.push_i64(0x0100_0000_0000_0001_i64);
            obj.pad8();
        });

        let parsed = parse_negotiated_video_format_bytes(b.as_bytes()).expect("parsed");
        assert_eq!(parsed.modifier, Some(0x0100_0000_0000_0001));
        assert!(parsed.modifier_fixated);
    }

    #[test]
    fn choice_enum_modifier_with_dont_fixate_remains_unfixated() {
        let mut b = SpaPodBuilder::new();
        b.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT, |obj| {
            obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_VIDEO);
            obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW);
            obj.add_prop_id(SPA_FORMAT_VIDEO_FORMAT, SPA_VIDEO_FORMAT_BGRX);
            obj.push_u32(SPA_FORMAT_VIDEO_SIZE);
            obj.push_u32(0);
            obj.push_u32(8);
            obj.push_u32(SPA_TYPE_RECTANGLE);
            obj.push_u32(1920);
            obj.push_u32(1080);
            obj.add_prop_choice_long_enum(
                SPA_FORMAT_VIDEO_MODIFIER,
                SPA_POD_PROP_FLAG_MANDATORY | SPA_POD_PROP_FLAG_DONT_FIXATE,
                &[0, 0x0100_0000_0000_0001_i64],
            );
        });

        let parsed = parse_negotiated_video_format_bytes(b.as_bytes()).expect("parsed");
        assert!(!parsed.modifier_fixated);
        assert_eq!(
            parsed.candidate_modifiers,
            vec![0, 0x0100_0000_0000_0001]
        );
    }

    #[test]
    fn param_buffers_data_mask_respects_allow_dmabuf_and_enum_framerate_range() {
        let shm_bufs = build_param_buffers_pod(false);
        let (_, ty_shm, val_shm) =
            find_pod_prop(shm_bufs.as_bytes(), SPA_PARAM_BUFFERS_DATA_TYPE).expect("data_type");
        assert_eq!(ty_shm, SPA_TYPE_CHOICE);
        assert_eq!(read_u32_ne(val_shm, 0), Some(SPA_CHOICE_FLAGS));
        let mask_shm = read_u32_ne(val_shm, 16).unwrap() as i32;
        assert_eq!(mask_shm & (1 << SPA_DATA_DMABUF), 0);
        assert_ne!(mask_shm & (1 << SPA_DATA_MEMFD), 0);
        assert_ne!(mask_shm & (1 << SPA_DATA_MEMPTR), 0);

        let dmabuf_bufs = build_param_buffers_pod(true);
        let (_, ty_dma, val_dma) =
            find_pod_prop(dmabuf_bufs.as_bytes(), SPA_PARAM_BUFFERS_DATA_TYPE).expect("data_type");
        assert_eq!(ty_dma, SPA_TYPE_CHOICE);
        let mask_dma = read_u32_ne(val_dma, 16).unwrap() as i32;
        assert_ne!(mask_dma & (1 << SPA_DATA_DMABUF), 0);
        assert_ne!(mask_dma & (1 << SPA_DATA_MEMFD), 0);
        assert_ne!(mask_dma & (1 << SPA_DATA_MEMPTR), 0);

        let (_, ty_cnt, val_cnt) =
            find_pod_prop(shm_bufs.as_bytes(), SPA_PARAM_BUFFERS_BUFFERS).expect("buffers");
        assert_eq!(ty_cnt, SPA_TYPE_CHOICE);
        assert_eq!(read_u32_ne(val_cnt, 0), Some(SPA_CHOICE_RANGE));
        assert_eq!(read_u32_ne(val_cnt, 16), Some(4)); // default
        assert_eq!(read_u32_ne(val_cnt, 20), Some(1)); // min
        assert_eq!(read_u32_ne(val_cnt, 24), Some(16)); // max

        let enum_pod = build_enum_video_format_pod(60);
        let (_, ty_fps, val_fps) =
            find_pod_prop(enum_pod.as_bytes(), SPA_FORMAT_VIDEO_FRAMERATE).expect("framerate");
        assert_eq!(ty_fps, SPA_TYPE_CHOICE);
        assert_eq!(read_u32_ne(val_fps, 0), Some(SPA_CHOICE_RANGE));
        assert_eq!(read_u32_ne(val_fps, 12), Some(SPA_TYPE_FRACTION));
        assert_eq!((read_u32_ne(val_fps, 16), read_u32_ne(val_fps, 20)), (Some(0), Some(1)));
        assert_eq!((read_u32_ne(val_fps, 24), read_u32_ne(val_fps, 28)), (Some(0), Some(1)));
        assert_eq!((read_u32_ne(val_fps, 32), read_u32_ne(val_fps, 36)), (Some(1000), Some(1)));
    }

    #[test]
    fn dmabuf_single_format_pod_encodes_unfixated_modifier_choices() {
        let mods = [0x0100_0000_0000_0006i64, 0, -1i64];
        let pod = build_enum_video_format_dmabuf_pod_single(60, SPA_VIDEO_FORMAT_BGRX, &mods);
        let parsed =
            parse_negotiated_video_format_bytes(pod.as_bytes()).expect("valid single EnumFormat");
        assert_eq!(parsed.spa_format, SPA_VIDEO_FORMAT_BGRX);
        assert!(!parsed.modifier_fixated);
        assert_eq!(parsed.modifier, Some(0x0100_0000_0000_0006));
        assert!(parsed.candidate_modifiers.contains(&0x0100_0000_0000_0006));
        assert!(parsed.candidate_modifiers.contains(&0));
        assert!(parsed.candidate_modifiers.contains(&(u64::MAX)));
    }

    #[test]
    fn enum_audio_format_pod_is_8_byte_aligned_and_roundtrips() {
        let pod = build_enum_audio_format_pod(24_000, 2);
        let bytes = pod.as_bytes();
        assert_eq!(bytes.len() % 8, 0);
        let parsed = parse_negotiated_audio_format_bytes(bytes).expect("roundtrip audio format");
        assert_eq!(parsed.spa_format, SPA_AUDIO_FORMAT_S16_LE);
        assert_eq!(parsed.rate, 24_000);
        assert_eq!(parsed.channels, 2);

        let video_pod = build_enum_video_format_pod(60);
        assert!(parse_negotiated_audio_format_bytes(video_pod.as_bytes()).is_none());

        let mut non_raw_audio = SpaPodBuilder::new();
        non_raw_audio.write_object(SPA_TYPE_OBJECT_FORMAT, SPA_PARAM_FORMAT, |obj| {
            obj.add_prop_id(SPA_FORMAT_MEDIA_TYPE, SPA_MEDIA_TYPE_AUDIO);
            obj.add_prop_id(SPA_FORMAT_MEDIA_SUBTYPE, SPA_MEDIA_SUBTYPE_RAW + 1);
            obj.add_prop_id(SPA_FORMAT_AUDIO_FORMAT, SPA_AUDIO_FORMAT_S16_LE);
            obj.add_prop_int(SPA_FORMAT_AUDIO_RATE, 24_000);
            obj.add_prop_int(SPA_FORMAT_AUDIO_CHANNELS, 2);
        });
        assert!(parse_negotiated_audio_format_bytes(non_raw_audio.as_bytes()).is_none());
    }
}
