// macOS Desktop Host Implementation (`ScreenCaptureKit` + `CoreGraphics`)
use super::*;
use std::ffi::c_void;
use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::ptr;

fn spawn_reaped_macos_child(mut cmd: Command) {
    if let Ok(mut child) = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

const K_CG_HID_EVENT_TAP: u32 = 0;
const K_CG_SESSION_EVENT_TAP: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_DOWN: u32 = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: u32 = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: u32 = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: u32 = 4;
const K_CG_EVENT_MOUSE_MOVED: u32 = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: u32 = 6;
const K_CG_EVENT_RIGHT_MOUSE_DRAGGED: u32 = 7;
const K_CG_EVENT_OTHER_MOUSE_DOWN: u32 = 25;
const K_CG_EVENT_OTHER_MOUSE_UP: u32 = 26;
const K_CG_EVENT_OTHER_MOUSE_DRAGGED: u32 = 27;

const K_CG_MOUSE_BUTTON_LEFT: u32 = 0;
const K_CG_MOUSE_BUTTON_RIGHT: u32 = 1;
const K_CG_MOUSE_BUTTON_CENTER: u32 = 2;
const K_CG_MOUSE_BUTTON_X1: u32 = 3;
const K_CG_MOUSE_BUTTON_X2: u32 = 4;

const K_CG_MOUSE_EVENT_NUMBER: u32 = 0;
const K_CG_MOUSE_EVENT_CLICK_STATE: u32 = 1;
const K_CG_MOUSE_EVENT_BUTTON_NUMBER: u32 = 3;
const K_CG_MOUSE_EVENT_DELTA_X: u32 = 4;
const K_CG_MOUSE_EVENT_DELTA_Y: u32 = 5;

const K_CG_SCROLL_UNIT_PIXEL: u32 = 0;
const K_CG_SCROLL_UNIT_LINE: u32 = 1;
const K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_1: u32 = 11;
const K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_2: u32 = 12;
const K_CG_EVENT_SOURCE_USER_DATA: u32 = 42;
const K_CG_SCROLL_WHEEL_EVENT_IS_CONTINUOUS: u32 = 88;
const K_CG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS_1: u32 = 93;
const K_CG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS_2: u32 = 94;
const K_CG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_1: u32 = 96;
const K_CG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_2: u32 = 97;
const K_CG_SCROLL_WHEEL_EVENT_SCROLL_PHASE: u32 = 99;
const K_CG_SCROLL_WHEEL_EVENT_MOMENTUM_PHASE: u32 = 123;

const K_CG_EVENT_SOURCE_PRIVATE: i32 = -1;
const K_CG_EVENT_FLAG_ALPHA_SHIFT: u64 = 0x0001_0000;
const K_CG_EVENT_FLAG_SHIFT: u64 = 0x0002_0000;
const K_CG_EVENT_FLAG_CONTROL: u64 = 0x0004_0000;
const K_CG_EVENT_FLAG_ALTERNATE: u64 = 0x0008_0000;
const K_CG_EVENT_FLAG_COMMAND: u64 = 0x0010_0000;
const K_CG_EVENT_FLAG_SECONDARY_FN: u64 = 0x0080_0000;
/// Lower-16-bit device-dependent modifier masks (`IOLLEvent.h`):
/// `NX_DEVICELCTLKEYMASK` (0x01) | `NX_DEVICELSHIFTKEYMASK` (0x02) | `NX_DEVICERSHIFTKEYMASK` (0x04)
/// | `NX_DEVICELCMDKEYMASK` (0x08) | `NX_DEVICERCMDKEYMASK` (0x10)
/// | `NX_DEVICELALTKEYMASK` (0x20) | `NX_DEVICERALTKEYMASK` (0x40) | `NX_DEVICERCTLKEYMASK` (0x2000).
const K_CG_NX_DEVICE_LCTRL: u64 = 0x0000_0001;
const K_CG_NX_DEVICE_LSHIFT: u64 = 0x0000_0002;
const K_CG_NX_DEVICE_RSHIFT: u64 = 0x0000_0004;
const K_CG_NX_DEVICE_LCMD: u64 = 0x0000_0008;
const K_CG_NX_DEVICE_RCMD: u64 = 0x0000_0010;
const K_CG_NX_DEVICE_LALT: u64 = 0x0000_0020;
const K_CG_NX_DEVICE_RALT: u64 = 0x0000_0040;
const K_CG_NX_DEVICE_RCTRL: u64 = 0x0000_2000;
const K_CG_DEVICE_DEPENDENT_MODIFIER_MASK: u64 = K_CG_NX_DEVICE_LCTRL
    | K_CG_NX_DEVICE_LSHIFT
    | K_CG_NX_DEVICE_RSHIFT
    | K_CG_NX_DEVICE_LCMD
    | K_CG_NX_DEVICE_RCMD
    | K_CG_NX_DEVICE_LALT
    | K_CG_NX_DEVICE_RALT
    | K_CG_NX_DEVICE_RCTRL;
/// Explicit modifier bits controlled by `modifiers_to_cg_flags` (both device-independent and
/// lower-16-bit device-dependent bits); intrinsic non-modifier key bits
/// (`kCGEventFlagMaskNumericPad = 0x0020_0000`, `kCGEventFlagMaskSecondaryFn = 0x0080_0000`)
/// initialized by `CGEventCreateKeyboardEvent` on Arrow / Function / Navigation keys MUST be preserved
/// so WindowServer Symbolic HotKeys (`⌃+←/→/↑/↓` Space switch & Mission Control) match physical Magic Keyboards.
const K_CG_EXPLICIT_MODIFIER_CLEAR_MASK: u64 = K_CG_EVENT_FLAG_ALPHA_SHIFT
    | K_CG_EVENT_FLAG_SHIFT
    | K_CG_EVENT_FLAG_CONTROL
    | K_CG_EVENT_FLAG_ALTERNATE
    | K_CG_EVENT_FLAG_COMMAND
    | K_CG_DEVICE_DEPENDENT_MODIFIER_MASK;
const K_CG_EVENT_FLAGS_CHANGED: u32 = 12;
const KUKU_SYNTHETIC_EVENT_MAGIC: i64 = 0x4B55_4B55_524D_5431;
const RTLD_LAZY: i32 = 0x1;

static LAST_CAPTURE_SPEC: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_CAPTURE_DIMS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static LAST_CAPTURE_DIMS_DID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

#[repr(C)]
#[derive(Clone, Copy)]
struct MacAudioDiagSnapshot {
    stage: u32,
    code: i32,
    callbacks_rx: u64,
    frames_pushed: u64,
    early_drops: u64,
    sample_rate: u32,
    channels: u32,
    bits: u32,
    flags: u32,
    route_rebinds: u32,
    stall_rebinds: u32,
    bound_display_id: u32,
    last_drop_status: i32,
    last_drop_reason: u32,
    domain: [u8; 64],
}

impl Default for MacAudioDiagSnapshot {
    fn default() -> Self {
        Self {
            stage: 0,
            code: 0,
            callbacks_rx: 0,
            frames_pushed: 0,
            early_drops: 0,
            sample_rate: 0,
            channels: 0,
            bits: 0,
            flags: 0,
            route_rebinds: 0,
            stall_rebinds: 0,
            bound_display_id: 0,
            last_drop_status: 0,
            last_drop_reason: 0,
            domain: [0; 64],
        }
    }
}

unsafe extern "C" {
    // From `src/macos_capture.m` (`ScreenCaptureKit` + TCC helpers)
    fn kuku_macos_preflight_screen_capture() -> i32;
    fn kuku_macos_probe_screen_capture_live() -> i32;
    fn kuku_macos_reset_permission_probe_state();
    fn kuku_macos_copy_bundle_identifier(buf: *mut std::ffi::c_char, cap: usize) -> i32;
    fn kuku_macos_request_screen_capture() -> i32;
    fn kuku_macos_is_accessibility_trusted() -> i32;
    fn kuku_macos_prompt_accessibility() -> i32;
    fn kuku_macos_capture_start_ex(
        display_id: u32,
        max_w: u32,
        max_h: u32,
        fps: u32,
        mark_primary: i32,
    ) -> i32;
    fn kuku_macos_capture_stop();
    fn kuku_macos_capture_is_active() -> i32;
    fn kuku_macos_capture_take_user_stopped() -> i32;
    fn kuku_macos_capture_has_any_stream() -> i32;
    fn kuku_macos_capture_is_active_for_display(display_id: u32) -> i32;
    fn kuku_macos_capture_set_h264_mode(enabled: i32);
    fn kuku_macos_capture_set_hevc_mode(enabled: i32);
    fn kuku_macos_capture_set_h264_bitrate(bitrate_bps: u32);
    fn kuku_macos_capture_set_quality_bounds(ratio: f32, qp_min: u8, qp_max: u8);
    fn kuku_macos_capture_set_max_height(max_h: u32);
    fn kuku_macos_capture_set_fps(fps: u32);
    fn kuku_macos_set_shows_cursor(show: bool);
    fn kuku_macos_capture_request_h264_keyframe();
    fn kuku_macos_capture_request_h264_keyframe_for_display(display_id: u32);
    fn kuku_macos_capture_wake(wake_fps: u32);
    fn kuku_macos_capture_take_video_into_for_display(
        display_id: u32,
        after_seq: u32,
        dst_ptr: *mut u8,
        dst_cap: usize,
        out_w: *mut u32,
        out_h: *mut u32,
        out_seq: *mut u32,
        out_is_key: *mut u8,
        out_is_hevc: *mut u8,
        out_len: *mut usize,
        out_dirty_cols: *mut u8,
        out_dirty_mask: *mut u8,
        dirty_mask_cap: usize,
        out_dirty_mask_len: *mut usize,
    ) -> i32;
    fn kuku_macos_capture_take_audio_pcm24k(
        after_seq: u32,
        out_seq: *mut u32,
        out_pcm960: *mut i16,
    ) -> i32;
    fn kuku_macos_capture_get_audio_diag(out_diag: *mut MacAudioDiagSnapshot);
    fn kuku_macos_capture_latest_seq_for_display(display_id: u32) -> u32;
    fn kuku_macos_capture_latest_h264_seq_for_display(display_id: u32) -> u32;
    fn kuku_macos_capture_take_rgba_for_display(
        display_id: u32,
        since_seq: u32,
        out_w: *mut u32,
        out_h: *mut u32,
        out_seq: *mut u32,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> i32;
    fn kuku_macos_capture_peek_lazy_rgba_for_display(
        display_id: u32,
        since_h264_seq: u32,
        out_w: *mut u32,
        out_h: *mut u32,
        out_h264_seq: *mut u32,
        out_ptr: *mut *mut u8,
        out_len: *mut usize,
    ) -> i32;
    fn kuku_macos_capture_copy_lazy_rgba_into_for_display(
        display_id: u32,
        since_h264_seq: u32,
        out_w: *mut u32,
        out_h: *mut u32,
        out_h264_seq: *mut u32,
        dst_ptr: *mut u8,
        dst_cap: usize,
        out_needed_len: *mut usize,
    ) -> i32;
    fn kuku_macos_free_buffer(ptr: *mut u8);
    fn kuku_macos_query_cursor_state(
        out_kind: *mut u8,
        out_hot_x: *mut u16,
        out_hot_y: *mut u16,
        out_mask32: *mut u8,
        out_mask_hx: *mut i32,
        out_mask_hy: *mut i32,
    ) -> i32;
    fn kuku_macos_cache_custom_cursor_kind(classified_kind: u8);
    fn kuku_macos_sync_power_assertion(listening: i32, active_controllers: i32);
    fn kuku_macos_install_power_sleep_observer(
        on_suspend: extern "C" fn(),
        on_resume: extern "C" fn(),
        on_poweroff: extern "C" fn(),
    );
    fn kuku_macos_wake_display() -> i32;
    fn kuku_macos_set_controller_app_nap_disabled(active: i32);
    fn kuku_macos_dodge_host_guard_for_remote_point(gx: f64, gy: f64);
    fn kuku_macos_clear_host_guard_dodge_state();
    fn kuku_macos_trigger_dock_action(kind: i32) -> i32;
    fn kuku_macos_post_media_key(nx_key_type: i32, is_down: i32);
    fn kuku_macos_post_trackpad_gesture(
        kind: u8,
        phase: u8,
        val: f32,
        aux: f32,
        qx: f64,
        qy: f64,
        cg_flags: u64,
    );
    fn kuku_macos_set_privacy_blackout(enabled: i32);
    fn kuku_macos_capture_notify_display_resized(display_id: u32);
    fn kuku_macos_copy_all_display_modes(display_id: u32) -> *const c_void;
    fn kuku_macos_is_virtual_display(display_id: u32) -> i32;
    fn kuku_macos_get_virtual_display_max_bounds(
        display_id: u32,
        out_max_w: *mut u32,
        out_max_h: *mut u32,
    ) -> i32;
    fn kuku_macos_update_virtual_display_hidpi(
        display_id: u32,
        width: u32,
        height: u32,
        refresh_rate: u32,
        hi_dpi: i32,
    ) -> i32;
    fn kuku_macos_force_virtual_display_mode(
        display_id: u32,
        width: u32,
        height: u32,
        refresh_rate: u32,
        hi_dpi: i32,
    ) -> i32;
    fn kuku_macos_cgs_get_current_display_mode(
        display_id: u32,
        out_info: *mut KukuMacDisplayModeInfo,
    ) -> i32;
    fn kuku_macos_cgs_list_display_modes(
        display_id: u32,
        out_modes: *mut KukuMacDisplayModeInfo,
        max_modes: i32,
    ) -> i32;
    fn kuku_macos_cgs_set_display_mode(
        display_id: u32,
        mode_number: i32,
        configure_option: u32,
    ) -> i32;
    fn kuku_macos_create_virtual_display(
        width: u32,
        height: u32,
        refresh_rate: u32,
        hi_dpi: i32,
        custom_name: *const i8,
        out_display_id: *mut u32,
    ) -> i32;
    fn kuku_macos_remove_virtual_display(display_id: u32) -> i32;
    fn kuku_macos_query_session_lock_state(
        out_logged_in: *mut i32,
        out_screen_locked: *mut i32,
    ) -> i32;
    fn kuku_macos_probe_lockscreen_owner(
        out_is_loginwindow_top: *mut i32,
        out_has_non_loginwindow_ax_focus: *mut i32,
    ) -> i32;
    fn kuku_macos_inspect_ui_tree_json(
        mon_origin_x: i32,
        mon_origin_y: i32,
        mon_w: u32,
        mon_h: u32,
        max_depth: u8,
        max_nodes: u16,
        clickable_only: u8,
    ) -> *mut u8;
    fn kuku_macos_set_host_cursor_hidden(hidden: i32) -> i32;
    fn kuku_macos_clipboard_change_count() -> u64;
    fn kuku_macos_read_clipboard_bundle_json(include_files: i32) -> *mut u8;
    fn kuku_macos_open_files_and_folders_privacy_settings() -> i32;
    fn kuku_macos_write_clipboard_files(
        paths: *const *const std::ffi::c_char,
        count: usize,
        out_seq: *mut u64,
    ) -> i32;
    fn kuku_macos_write_clipboard_image(
        png_bytes: *const u8,
        len: usize,
        out_seq: *mut u64,
    ) -> i32;
    fn kuku_macos_notify_left_button_state(pressed: i32);
    fn kuku_macos_read_active_drag_bundle_json() -> *mut u8;
    fn kuku_macos_resolve_drop_target_json(qx: f64, qy: f64) -> *mut u8;
    fn kuku_macos_start_outbound_file_drag(
        ns_window_ptr: *mut c_void,
        paths: *const *const std::ffi::c_char,
        count: usize,
    ) -> i32;
    fn kuku_macos_activate_app();
    fn kuku_macos_clear_local_event_suppression();
    fn kuku_macos_start_relative_mouse_monitor(cb: extern "C" fn(f64, f64, u8, u8)) -> i32;
    fn kuku_macos_stop_relative_mouse_monitor();
    fn kuku_macos_register_disconnect_hotkey(
        keycode: u32,
        mods: u32,
        cb: extern "C" fn(),
    ) -> i32;
    fn kuku_macos_unregister_disconnect_hotkey();
    fn kuku_macos_install_display_reconfig_observer(cb: extern "C" fn(u32, u32));
    #[cfg(test)]
    fn kuku_macos_selftest_audio_planar_f32_decode(
        out_frames_pushed: *mut u32,
        out_early_drops: *mut u32,
        out_last_status: *mut i32,
    ) -> i32;

    // From CoreGraphics & CoreFoundation
    fn CGGetActiveDisplayList(
        max_displays: u32,
        active_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    fn CGGetOnlineDisplayList(
        max_displays: u32,
        online_displays: *mut u32,
        display_count: *mut u32,
    ) -> i32;
    fn CGDisplayIsAsleep(display: u32) -> u32;
    fn CGDisplayIsOnline(display: u32) -> u32;
    fn CGDisplayIsActive(display: u32) -> u32;
    fn CGDisplayIsBuiltin(display: u32) -> u32;
    fn CGDisplayVendorNumber(display: u32) -> u32;
    fn CGDisplayScreenSize(display: u32) -> CGSize;
    fn CGMainDisplayID() -> u32;
    fn CGDisplayBounds(display: u32) -> CGRect;
    fn CGDisplayCopyDisplayMode(display: u32) -> *const c_void;
    fn CGDisplayModeGetWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetHeight(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelWidth(mode: *const c_void) -> usize;
    fn CGDisplayModeGetPixelHeight(mode: *const c_void) -> usize;
    fn CGDisplayModeGetRefreshRate(mode: *const c_void) -> f64;
    fn CGDisplayModeGetIOFlags(mode: *const c_void) -> u32;
    fn CGDisplayModeIsUsableForDesktopGUI(mode: *const c_void) -> bool;
    fn CGDisplayModeRetain(mode: *const c_void) -> *const c_void;
    fn CGDisplayModeRelease(mode: *const c_void);
    fn CGBeginDisplayConfiguration(config: *mut *mut c_void) -> i32;
    fn CGConfigureDisplayWithDisplayMode(
        config: *mut c_void,
        display: u32,
        mode: *const c_void,
        options: *const c_void,
    ) -> i32;
    fn CGCompleteDisplayConfiguration(config: *mut c_void, option: u32) -> i32;
    fn CGCancelDisplayConfiguration(config: *mut c_void) -> i32;
    fn CGRestorePermanentDisplayConfiguration();
    fn CFArrayGetCount(the_array: *const c_void) -> isize;
    fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
    fn CGEventCreateMouseEvent(
        source: *const c_void,
        mouse_type: u32,
        mouse_cursor_position: CGPoint,
        mouse_button: u32,
    ) -> *mut c_void;
    fn CGEventCreateScrollWheelEvent2(
        source: *const c_void,
        units: u32,
        wheel_count: u32,
        wheel1: i32,
        wheel2: i32,
        wheel3: i32,
    ) -> *mut c_void;
    fn CGEventSourceCreate(state_id: i32) -> *mut c_void;
    fn CGEventSourceSetLocalEventsSuppressionInterval(source: *mut c_void, seconds: f64);
    fn CGEventCreate(source: *const c_void) -> *mut c_void;
    fn CGEventGetLocation(event: *const c_void) -> CGPoint;
    fn CGEventSetLocation(event: *mut c_void, location: CGPoint);
    fn CGEventSetType(event: *mut c_void, event_type: u32);
    fn CGEventCreateKeyboardEvent(
        source: *const c_void,
        virtual_key: u16,
        key_down: bool,
    ) -> *mut c_void;
    fn CGEventKeyboardSetUnicodeString(
        event: *mut c_void,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventGetFlags(event: *const c_void) -> u64;
    fn CGEventSetFlags(event: *mut c_void, flags: u64);
    fn CGEventSetIntegerValueField(event: *mut c_void, field: u32, value: i64);
    fn CGEventSetDoubleValueField(event: *mut c_void, field: u32, value: f64);
    fn CGEventPost(tap: u32, event: *mut c_void);
    fn CFRelease(cf: *const c_void);
    fn dlopen(filename: *const std::ffi::c_char, flags: i32) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const std::ffi::c_char) -> *mut c_void;
}

static MAC_AUTO_HEADLESS_DISPLAY_ID: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);
static MAC_AUTO_HEADLESS_LOCK: std::sync::OnceLock<std::sync::Mutex<()>> =
    std::sync::OnceLock::new();
static MAC_HAS_REMOTE_CONTROLLER: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static MAC_HAD_PHYSICAL_DISPLAY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static MAC_RECLAIM_DEBOUNCE_PENDING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

const K_MAC_VENDOR_UNKNOWN: u32 = 0x756e_6b6e; // 'unkn'
const K_MAC_VENDOR_APPLE: u32 = 0x0610;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MacDisplayHealthProbe {
    display_id: u32,
    is_kuku_virtual: bool,
    is_builtin: bool,
    is_asleep: bool,
    vendor_id: u32,
    screen_mm_w: u32,
    screen_mm_h: u32,
    cur_width: u32,
    cur_height: u32,
    cur_is_hidpi: bool,
    usable_unique_res_count: usize,
}

fn is_macos_synthetic_headless_fallback(p: MacDisplayHealthProbe) -> bool {
    if p.is_kuku_virtual || p.is_builtin {
        return false;
    }
    if p.usable_unique_res_count > 1 {
        return false;
    }
    p.usable_unique_res_count == 0
        || p.vendor_id == 0
        || p.vendor_id == K_MAC_VENDOR_UNKNOWN
        || p.vendor_id == K_MAC_VENDOR_APPLE
        || p.screen_mm_w <= 1
        || p.screen_mm_h <= 1
        || (p.cur_width == 1920 && p.cur_height == 1080 && !p.cur_is_hidpi)
}

fn is_macos_real_physical_display(p: MacDisplayHealthProbe) -> bool {
    !p.is_kuku_virtual && !is_macos_synthetic_headless_fallback(p)
}

fn should_reclaim_macos_auto_headless_display(
    probes: &[MacDisplayHealthProbe],
    auto_headless_did: u32,
) -> bool {
    auto_headless_did != 0
        && probes
            .iter()
            .any(|&p| is_macos_real_physical_display(p) && !p.is_asleep)
}

fn should_skip_idle_headless_spawn_on_mac(
    had_physical_display: bool,
    has_remote_controller: bool,
    allow_when_online_asleep: bool,
) -> bool {
    had_physical_display && !has_remote_controller && !allow_when_online_asleep
}

fn is_macos_unusable_for_resolution_control(p: MacDisplayHealthProbe) -> bool {
    !p.is_kuku_virtual && !p.is_builtin && (p.is_asleep || is_macos_synthetic_headless_fallback(p))
}

fn should_wake_before_headless_fallback(p: MacDisplayHealthProbe) -> bool {
    is_macos_unusable_for_resolution_control(p)
        && p.is_asleep
        && !is_macos_synthetic_headless_fallback(p)
}

fn should_spawn_macos_headless_display(
    probes: &[MacDisplayHealthProbe],
    allow_when_online_asleep: bool,
) -> bool {
    if probes.iter().any(|p| p.is_kuku_virtual) {
        return false;
    }
    let has_usable_physical = probes.iter().any(|&p| {
        !is_macos_synthetic_headless_fallback(p) && (!p.is_asleep || !allow_when_online_asleep)
    });
    !has_usable_physical
}

fn filter_displays_during_headless_takeover(
    probes: &[MacDisplayHealthProbe],
    auto_headless_did: u32,
) -> Vec<u32> {
    if auto_headless_did != 0 && probes.iter().any(|p| p.display_id == auto_headless_did) {
        return probes
            .iter()
            .filter(|&&p| {
                p.display_id == auto_headless_did || !is_macos_unusable_for_resolution_control(p)
            })
            .map(|p| p.display_id)
            .collect();
    }
    probes.iter().map(|p| p.display_id).collect()
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct KukuMacDisplayModeInfo {
    mode_number: i32,
    width: u32,
    height: u32,
    pixel_width: u32,
    pixel_height: u32,
    refresh_rate_milli: u32,
    io_flags: u32,
}

impl KukuMacDisplayModeInfo {
    fn to_spec(self) -> MacDisplayModeSpec {
        MacDisplayModeSpec {
            width: self.width,
            height: self.height,
            pixel_width: self.pixel_width.max(self.width),
            pixel_height: self.pixel_height.max(self.height),
            refresh_rate_milli: if self.refresh_rate_milli >= 10_000 {
                self.refresh_rate_milli
            } else {
                60_000
            },
            io_flags: self.io_flags,
        }
    }
}

fn read_live_macos_display_mode(did: u32) -> Option<MacDisplayModeSpec> {
    unsafe {
        let cur_mode = CGDisplayCopyDisplayMode(did);
        if !cur_mode.is_null() {
            let sp = read_cg_mode_spec(cur_mode);
            CGDisplayModeRelease(cur_mode);
            if sp.is_some() {
                return sp;
            }
        }
        let mut info = KukuMacDisplayModeInfo::default();
        if kuku_macos_cgs_get_current_display_mode(did, &mut info) == 0
            && info.width > 0
            && info.height > 0
        {
            return Some(info.to_spec());
        }
    }
    None
}

fn enumerate_cgs_display_modes(did: u32) -> Vec<(i32, MacDisplayModeSpec)> {
    let mut buf = [KukuMacDisplayModeInfo::default(); 256];
    let cnt =
        unsafe { kuku_macos_cgs_list_display_modes(did, buf.as_mut_ptr(), buf.len() as i32) };
    if cnt <= 0 {
        return Vec::new();
    }
    buf.iter()
        .take(cnt as usize)
        .filter(|m| m.mode_number >= 0 && m.width > 0 && m.height > 0)
        .map(|m| (m.mode_number, m.to_spec()))
        .collect()
}

fn probe_macos_display_health(did: u32) -> MacDisplayHealthProbe {
    let is_kuku_virtual = unsafe { kuku_macos_is_virtual_display(did) != 0 };
    let is_builtin = unsafe { CGDisplayIsBuiltin(did) != 0 };
    let is_asleep = unsafe { CGDisplayIsAsleep(did) != 0 };
    let vendor_id = unsafe { CGDisplayVendorNumber(did) };
    let mm = unsafe { CGDisplayScreenSize(did) };
    let screen_mm_w = if mm.width.is_finite() && mm.width > 0.0 {
        mm.width.round() as u32
    } else {
        0
    };
    let screen_mm_h = if mm.height.is_finite() && mm.height > 0.0 {
        mm.height.round() as u32
    } else {
        0
    };
    let bounds = unsafe { CGDisplayBounds(did) };
    let mut cur_width = if bounds.size.width.is_finite() && bounds.size.width > 0.0 {
        bounds.size.width.round() as u32
    } else {
        0
    };
    let mut cur_height = if bounds.size.height.is_finite() && bounds.size.height > 0.0 {
        bounds.size.height.round() as u32
    } else {
        0
    };
    let mut cur_is_hidpi = false;
    if let Some(sp) = read_live_macos_display_mode(did) {
        cur_width = sp.width;
        cur_height = sp.height;
        cur_is_hidpi = sp.is_hidpi();
    }
    let mut uniq_res = std::collections::HashSet::new();
    unsafe {
        let arr = kuku_macos_copy_all_display_modes(did);
        if !arr.is_null() {
            let n = CFArrayGetCount(arr);
            for i in 0..n {
                let m = CFArrayGetValueAtIndex(arr, i);
                if m.is_null() || !CGDisplayModeIsUsableForDesktopGUI(m) {
                    continue;
                }
                if let Some(sp) = read_cg_mode_spec(m)
                    && is_usable_macos_mode_dimensions(&sp)
                {
                    uniq_res.insert((sp.width, sp.height));
                }
            }
            CFRelease(arr);
        }
    }
    if uniq_res.is_empty() {
        for (_, sp) in enumerate_cgs_display_modes(did) {
            if is_usable_macos_mode_dimensions(&sp) {
                uniq_res.insert((sp.width, sp.height));
            }
        }
    }
    MacDisplayHealthProbe {
        display_id: did,
        is_kuku_virtual,
        is_builtin,
        is_asleep,
        vendor_id,
        screen_mm_w,
        screen_mm_h,
        cur_width,
        cur_height,
        cur_is_hidpi,
        usable_unique_res_count: uniq_res.len(),
    }
}

fn wake_sleeping_macos_physical_displays_if_any() {
    if cfg!(test) {
        return;
    }
    let mut online_ids = [0u32; 16];
    let mut online_count = 0u32;
    let st = unsafe {
        CGGetOnlineDisplayList(
            online_ids.len() as u32,
            online_ids.as_mut_ptr(),
            &mut online_count,
        )
    };
    if st != 0 || online_count == 0 {
        return;
    }
    let has_asleep_physical = online_ids.iter().take(online_count as usize).any(|&d| {
        let probe = probe_macos_display_health(d);
        is_macos_real_physical_display(probe) && unsafe { CGDisplayIsAsleep(d) != 0 }
    });
    if has_asleep_physical {
        unsafe {
            let _ = kuku_macos_wake_display();
        }
    }
}

fn reclaim_auto_headless_virtual_display_if_physical_online(reason: &str) -> bool {
    if cfg!(test) || MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire) == 0 {
        return false;
    }
    let lock = MAC_AUTO_HEADLESS_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    let Ok(guard) = lock.try_lock() else {
        return false;
    };
    let auto_did = MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
    if auto_did == 0 {
        return false;
    }
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    let mut st =
        unsafe { CGGetOnlineDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if st != 0 || count == 0 {
        st = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    }
    if st != 0 || count == 0 {
        return false;
    }
    let probes: Vec<MacDisplayHealthProbe> = ids
        .iter()
        .take(count as usize)
        .map(|&d| probe_macos_display_health(d))
        .collect();
    if probes.iter().any(|&p| is_macos_real_physical_display(p)) {
        MAC_HAD_PHYSICAL_DISPLAY.store(true, std::sync::atomic::Ordering::Release);
    }
    if !should_reclaim_macos_auto_headless_display(&probes, auto_did) {
        return false;
    }
    MAC_AUTO_HEADLESS_DISPLAY_ID.store(0, std::sync::atomic::Ordering::Release);
    if let Some(vbase_lock) = MAC_VIRTUAL_BASE_SIZES.get()
        && let Ok(mut g) = vbase_lock.lock()
    {
        g.remove(&auto_did);
    }
    let _ = unsafe { kuku_macos_remove_virtual_display(auto_did) };
    drop(guard);
    invalidate_monitor_topology_cache();
    wake_sleeping_macos_physical_displays_if_any();
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "video.virtual_display",
        &format!(
            "macOS auto virtual display reclaimed after physical display returned (CGDirectDisplayID={auto_did}, reason={reason})"
        ),
    );
    true
}

extern "C" fn macos_display_reconfig_cb(display_id: u32, flags: u32) {
    invalidate_monitor_topology_cache();
    if MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire) == 0 {
        return;
    }
    if display_id != 0
        && unsafe { kuku_macos_is_virtual_display(display_id) == 0 && CGDisplayIsAsleep(display_id) != 0 }
    {
        unsafe {
            let _ = kuku_macos_wake_display();
        }
    }
    if MAC_RECLAIM_DEBOUNCE_PENDING
        .compare_exchange(
            false,
            true,
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    std::thread::Builder::new()
        .name("kuku-mac-vdreclaim".into())
        .spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(250));
            MAC_RECLAIM_DEBOUNCE_PENDING.store(false, std::sync::atomic::Ordering::Release);
            let _ = reclaim_auto_headless_virtual_display_if_physical_online(&format!(
                "cg_reconfig:0x{flags:x}"
            ));
        })
        .ok();
}

fn ensure_headless_virtual_display_inner(allow_when_online_asleep: bool) -> bool {
    if cfg!(test) || !super::is_headless_virtual_display_enabled() {
        return false;
    }
    unsafe {
        kuku_macos_install_display_reconfig_observer(macos_display_reconfig_cb);
    }
    let auto_did = MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
    if auto_did != 0 && unsafe { kuku_macos_is_virtual_display(auto_did) != 0 } {
        return false;
    }
    let check_needs_spawn = || -> bool {
        let mut ids = [0u32; 16];
        let mut count = 0u32;
        let st = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        if st == 0 && count > 0 {
            let active_probes: Vec<MacDisplayHealthProbe> = ids
                .iter()
                .take(count as usize)
                .map(|&d| probe_macos_display_health(d))
                .collect();
            if active_probes
                .iter()
                .any(|&p| is_macos_real_physical_display(p))
            {
                MAC_HAD_PHYSICAL_DISPLAY.store(true, std::sync::atomic::Ordering::Release);
            }
            if should_skip_idle_headless_spawn_on_mac(
                MAC_HAD_PHYSICAL_DISPLAY.load(std::sync::atomic::Ordering::Acquire),
                MAC_HAS_REMOTE_CONTROLLER.load(std::sync::atomic::Ordering::Acquire),
                allow_when_online_asleep,
            ) {
                return false;
            }
            return should_spawn_macos_headless_display(&active_probes, allow_when_online_asleep);
        }
        if !allow_when_online_asleep {
            let mut online_ids = [0u32; 16];
            let mut online_count = 0u32;
            if unsafe {
                CGGetOnlineDisplayList(
                    online_ids.len() as u32,
                    online_ids.as_mut_ptr(),
                    &mut online_count,
                )
            } == 0
                && online_count > 0
            {
                let online_probes: Vec<MacDisplayHealthProbe> = online_ids
                    .iter()
                    .take(online_count as usize)
                    .map(|&d| probe_macos_display_health(d))
                    .collect();
                if online_probes
                    .iter()
                    .any(|&p| is_macos_real_physical_display(p))
                {
                    MAC_HAD_PHYSICAL_DISPLAY.store(true, std::sync::atomic::Ordering::Release);
                }
                if should_skip_idle_headless_spawn_on_mac(
                    MAC_HAD_PHYSICAL_DISPLAY.load(std::sync::atomic::Ordering::Acquire),
                    MAC_HAS_REMOTE_CONTROLLER.load(std::sync::atomic::Ordering::Acquire),
                    false,
                ) {
                    return false;
                }
                return should_spawn_macos_headless_display(&online_probes, false);
            }
        }
        !should_skip_idle_headless_spawn_on_mac(
            MAC_HAD_PHYSICAL_DISPLAY.load(std::sync::atomic::Ordering::Acquire),
            MAC_HAS_REMOTE_CONTROLLER.load(std::sync::atomic::Ordering::Acquire),
            allow_when_online_asleep,
        )
    };
    if !check_needs_spawn() {
        return false;
    }
    let lock = MAC_AUTO_HEADLESS_LOCK.get_or_init(|| std::sync::Mutex::new(()));
    let Ok(guard) = (if allow_when_online_asleep {
        lock.lock().map_err(|_| ())
    } else {
        lock.try_lock().map_err(|_| ())
    }) else {
        return false;
    };
    let auto_did_recheck =
        MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
    if auto_did_recheck != 0 && unsafe { kuku_macos_is_virtual_display(auto_did_recheck) != 0 } {
        return false;
    }
    if !check_needs_spawn() {
        return false;
    }
    let cname = std::ffi::CString::new("KuKu Headless Display").ok();
    let name_ptr = cname.as_ref().map_or(ptr::null(), |c| c.as_ptr());
    let mut out_did = 0u32;
    let rc = unsafe { kuku_macos_create_virtual_display(1920, 1080, 60, 0, name_ptr, &mut out_did) };
    if rc == 0 && out_did != 0 {
        MAC_AUTO_HEADLESS_DISPLAY_ID.store(out_did, std::sync::atomic::Ordering::Release);
        let vbase_lock = MAC_VIRTUAL_BASE_SIZES
            .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
        if let Ok(mut g) = vbase_lock.lock() {
            g.insert(out_did, (1920, 1080));
        }
        drop(guard);
        invalidate_monitor_topology_cache();
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "video.virtual_display",
            &format!("macOS headless auto virtual display created (CGDirectDisplayID={out_did})"),
        );
        true
    } else {
        false
    }
}

pub fn ensure_headless_virtual_display_if_needed() -> bool {
    ensure_headless_virtual_display_inner(false)
}

pub fn on_headless_virtual_display_pref_changed(enabled: bool) {
    if cfg!(test) {
        return;
    }
    if enabled {
        let _ = ensure_headless_virtual_display_if_needed();
    } else {
        let lock = MAC_AUTO_HEADLESS_LOCK.get_or_init(|| std::sync::Mutex::new(()));
        let Ok(guard) = lock.lock() else {
            return;
        };
        let auto_did = MAC_AUTO_HEADLESS_DISPLAY_ID.swap(0, std::sync::atomic::Ordering::AcqRel);
        if auto_did != 0 {
            let _ = unsafe { kuku_macos_remove_virtual_display(auto_did) };
            drop(guard);
            invalidate_monitor_topology_cache();
        }
    }
}

/// Resolves native Retina backing pixel dimensions mirroring `macos_capture.m`.
/// Normalizes orientation for rotated 90°/270° displays before validating `>= logical`
/// and `<= 16_384`; otherwise falls back to `(logical_w, logical_h)`.
pub(crate) fn resolve_macos_monitor_pixel_dims(
    logical_w: u32,
    logical_h: u32,
    live_mode: Option<MacDisplayModeSpec>,
) -> (u32, u32) {
    if let Some(sp) = live_mode {
        let mut px_w = sp.pixel_width;
        let mut px_h = sp.pixel_height;
        let should_swap = (logical_w != logical_h
            && px_w != px_h
            && (logical_w < logical_h) != (px_w < px_h))
            || (logical_w != logical_h && sp.width == logical_h && sp.height == logical_w);
        if should_swap {
            std::mem::swap(&mut px_w, &mut px_h);
        }
        if px_w >= logical_w && px_h >= logical_h && px_w <= 16_384 && px_h <= 16_384 {
            return (px_w, px_h);
        }
    }
    (logical_w, logical_h)
}

pub fn list_monitors() -> Vec<DesktopMonitorInfo> {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    let mut st = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if st == 0 && count > 0 {
        let active_probes: Vec<MacDisplayHealthProbe> = ids
            .iter()
            .take(count as usize)
            .map(|&d| probe_macos_display_health(d))
            .collect();
        if active_probes
            .iter()
            .any(|&p| is_macos_real_physical_display(p))
        {
            MAC_HAD_PHYSICAL_DISPLAY.store(true, std::sync::atomic::Ordering::Release);
        }
        let auto_did = MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
        let reclaimed = should_reclaim_macos_auto_headless_display(&active_probes, auto_did)
            && reclaim_auto_headless_virtual_display_if_physical_online("list_monitors");
        let spawned = !reclaimed
            && should_spawn_macos_headless_display(&active_probes, false)
            && ensure_headless_virtual_display_if_needed();
        if reclaimed || spawned {
            st = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        }
    } else {
        // Passive beacon / enumeration path: if physical display(s) are connected and merely asleep
        // with real EDID modes (`!should_spawn_macos_headless_display`), return their metadata
        // WITHOUT waking the display and WITHOUT spawning a headless virtual display.
        let mut online_ids = [0u32; 16];
        let mut online_count = 0u32;
        let online_st = unsafe {
            CGGetOnlineDisplayList(
                online_ids.len() as u32,
                online_ids.as_mut_ptr(),
                &mut online_count,
            )
        };
        if online_st == 0 && online_count > 0 {
            let online_probes: Vec<MacDisplayHealthProbe> = online_ids
                .iter()
                .take(online_count as usize)
                .map(|&d| probe_macos_display_health(d))
                .collect();
            if online_probes
                .iter()
                .any(|&p| is_macos_real_physical_display(p))
            {
                MAC_HAD_PHYSICAL_DISPLAY.store(true, std::sync::atomic::Ordering::Release);
            }
            if should_spawn_macos_headless_display(&online_probes, false)
                && ensure_headless_virtual_display_if_needed()
            {
                st = unsafe {
                    CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count)
                };
            } else {
                ids = online_ids;
                count = online_count;
                st = 0;
            }
        } else if ensure_headless_virtual_display_if_needed() {
            st = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        }
    }
    if st != 0 || count == 0 {
        return vec![DesktopMonitorInfo {
            id: "display-0".into(),
            name: "macOS Display 1".into(),
            width: 1440,
            height: 900,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: true,
            is_virtual: false,
            native_id: unsafe { CGMainDisplayID() } as u64,
        }];
    }
    let final_probes: Vec<MacDisplayHealthProbe> = ids
        .iter()
        .take(count as usize)
        .map(|&d| probe_macos_display_health(d))
        .collect();
    let auto_headless_did =
        MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
    let filtered_ids = filter_displays_during_headless_takeover(&final_probes, auto_headless_did);
    let main_id = unsafe { CGMainDisplayID() };
    let mut out = Vec::with_capacity(filtered_ids.len());
    for (idx, did) in filtered_ids.into_iter().enumerate() {
        let bounds = unsafe { CGDisplayBounds(did) };
        let live_mode = read_live_macos_display_mode(did);
        let hz = live_mode
            .map(|sp| (sp.refresh_rate_milli as f64 / 1000.0).round() as u32)
            .filter(|&r| r >= 30)
            .map_or(60, |r| r.clamp(30, 144));
        let logical_w = (bounds.size.width.round().max(320.0)) as u32;
        let logical_h = (bounds.size.height.round().max(240.0)) as u32;
        let (pixel_width, pixel_height) =
            resolve_macos_monitor_pixel_dims(logical_w, logical_h, live_mode);
        let is_primary = if main_id != 0 {
            did == main_id
        } else {
            idx == 0
        };
        let is_virtual = unsafe { kuku_macos_is_virtual_display(did) != 0 };
        out.push(DesktopMonitorInfo {
            id: format!("display-{idx}"),
            name: if is_virtual {
                format!("Display {} (Virtual)", idx + 1)
            } else if is_primary {
                format!("Display {} (Primary)", idx + 1)
            } else {
                format!("Display {}", idx + 1)
            },
            width: logical_w,
            height: logical_h,
            pixel_width,
            pixel_height,
            origin_x: bounds.origin.x.round() as i32,
            origin_y: bounds.origin.y.round() as i32,
            refresh_rate: hz,
            is_primary,
            is_virtual,
            native_id: did as u64,
        });
    }
    out
}

fn compute_virtual_display_initial_dims(
    width: u32,
    height: u32,
    hi_dpi: bool,
    scale_percent: Option<u32>,
) -> (u32, u32, u32, u32, bool) {
    let base_w = width.clamp(800, 3840) & !1;
    let base_h = height.clamp(600, 2160) & !1;
    if let Some(pct) = scale_percent {
        let p = pct.clamp(100, 300);
        let init_w = ((base_w * 100 / p) & !1).clamp(800, 3840);
        let init_h = ((base_h * 100 / p) & !1).clamp(600, 2160);
        (base_w, base_h, init_w, init_h, p > 100)
    } else if hi_dpi && (base_w >= 2000 || base_h >= 1200) {
        // Avoid requesting 2x backing above 4K (e.g. 3840x2160 @ 2x -> 6K VRAM blowup):
        // start at 1920x1080 @ 2x (exact 3840x2160 Retina physical backing).
        let init_w = (base_w / 2) & !1;
        let init_h = (base_h / 2) & !1;
        (base_w, base_h, init_w.max(800), init_h.max(600), true)
    } else {
        (base_w, base_h, base_w, base_h, hi_dpi)
    }
}

fn query_virtual_display_max_bounds(did: u32) -> Option<(u32, u32)> {
    let mut mw = 0u32;
    let mut mh = 0u32;
    let rc = unsafe { kuku_macos_get_virtual_display_max_bounds(did, &mut mw, &mut mh) };
    if rc == 0 && mw >= 800 && mh >= 600 {
        Some((mw, mh))
    } else {
        None
    }
}

pub fn create_virtual_display(
    width: u32,
    height: u32,
    refresh_rate: u32,
    hi_dpi: bool,
    name: Option<&str>,
    scale_percent: Option<u32>,
) -> Result<String, String> {
    let cname = name
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| std::ffi::CString::new(s).ok());
    let name_ptr = cname.as_ref().map_or(ptr::null(), |c| c.as_ptr());
    let (base_w, base_h, init_w, init_h, eff_hi_dpi) =
        compute_virtual_display_initial_dims(width, height, hi_dpi, scale_percent);
    let mut out_did = 0u32;
    let rc = unsafe {
        kuku_macos_create_virtual_display(
            init_w,
            init_h,
            refresh_rate.clamp(30, 144),
            if eff_hi_dpi { 1 } else { 0 },
            name_ptr,
            &mut out_did,
        )
    };
    match rc {
        0 if out_did != 0 => {
            let vbase_lock = MAC_VIRTUAL_BASE_SIZES
                .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
            if let Ok(mut g) = vbase_lock.lock() {
                g.insert(out_did, (base_w, base_h));
            }
            invalidate_monitor_topology_cache();
            let mons = list_monitors();
            if let Some(created_mon) = mons.iter().find(|m| m.native_id == u64::from(out_did)) {
                if let Some(pct) = scale_percent {
                    let _ = set_monitor_display_resolution(
                        created_mon,
                        init_w,
                        init_h,
                        Some(pct > 100),
                        false,
                        Some(pct),
                    );
                    invalidate_monitor_topology_cache();
                } else if hi_dpi {
                    // Explicitly engage the `2x` Retina HiDPI CGDisplayMode immediately on creation
                    // (for 2K `2560x1440` / 4K `3840x2160` requests with HiDPI ON, `1280x720 @ 2x` /
                    // `1920x1080 @ 2x` delivers exact physical Retina pixels instead of 5K/6K).
                    let _ = set_monitor_display_resolution(
                        created_mon,
                        init_w,
                        init_h,
                        Some(true),
                        false,
                        None,
                    );
                    invalidate_monitor_topology_cache();
                }
                return Ok(created_mon.id.clone());
            }
            let found_id = format!("display-{}", mons.len().saturating_sub(1));
            Ok(found_id)
        }
        -1 => Err("VIRTUAL_DISPLAY_OS_UNSUPPORTED: CGVirtualDisplay is unavailable on this macOS version".into()),
        -2 => Err("VIRTUAL_DISPLAY_LIMIT_REACHED: maximum of 4 virtual displays reached".into()),
        _ => Err("VIRTUAL_DISPLAY_CREATE_FAILED: failed to create macOS virtual display".into()),
    }
}

pub fn remove_virtual_display(target_id: &str) -> Result<(), String> {
    let trimmed = target_id.trim();
    if trimmed == super::ALL_MONITORS_TARGET_ID {
        return Err(
            "VIRTUAL_DISPLAY_PHYSICAL_PROTECTED: combined desktop target cannot be removed".into(),
        );
    }
    if trimmed.eq_ignore_ascii_case("all") || trimmed.is_empty() {
        let _ = unsafe { kuku_macos_remove_virtual_display(0) };
        if let Some(lock) = MAC_VIRTUAL_BASE_SIZES.get()
            && let Ok(mut g) = lock.lock()
        {
            g.clear();
        }
        invalidate_monitor_topology_cache();
        return Ok(());
    }
    let mons = list_monitors();
    let target = mons
        .iter()
        .find(|m| m.id == target_id)
        .or_else(|| mons.iter().rev().find(|m| m.is_virtual))
        .ok_or_else(|| "VIRTUAL_DISPLAY_NOT_FOUND: no virtual display found".to_owned())?;
    if !target.is_virtual {
        return Err("VIRTUAL_DISPLAY_PHYSICAL_PROTECTED: physical displays cannot be removed".into());
    }
    let rc = unsafe { kuku_macos_remove_virtual_display(target.native_id as u32) };
    if rc == 0 {
        if let Some(lock) = MAC_VIRTUAL_BASE_SIZES.get()
            && let Ok(mut g) = lock.lock()
        {
            g.remove(&(target.native_id as u32));
        }
        invalidate_monitor_topology_cache();
        Ok(())
    } else {
        Err("VIRTUAL_DISPLAY_REMOVE_FAILED: failed to remove virtual display".into())
    }
}

pub fn query_session_lock_state() -> (bool, bool) {
    let mut logged_in = 1i32;
    let mut locked = 0i32;
    unsafe {
        let _ = kuku_macos_query_session_lock_state(&mut logged_in, &mut locked);
    }
    (logged_in != 0, locked != 0)
}

fn is_macos_lock_or_loginwindow_ready() -> (bool, bool) {
    let (logged_in, locked) = query_session_lock_state();
    let is_loginwindow_agent = std::env::args().any(|a| a == "--loginwindow-agent");
    let eligible = (logged_in && locked) || (!logged_in && is_loginwindow_agent);
    if !eligible {
        return (false, logged_in);
    }
    let mut lw_top = 0i32;
    let mut non_lw_ax = 0i32;
    unsafe {
        let _ = kuku_macos_probe_lockscreen_owner(&mut lw_top, &mut non_lw_ax);
    }
    if non_lw_ax != 0 {
        return (false, logged_in);
    }
    if logged_in && lw_top == 0 {
        return (false, logged_in);
    }
    (true, logged_in)
}

pub(crate) fn unlock_password_field(password: Option<&str>) -> bool {
    let (_, input_granted) = core_capture_input_permissions();
    if !input_granted {
        return false;
    }
    let (ready, logged_in) = is_macos_lock_or_loginwindow_ready();
    if !ready {
        return false;
    }
    let Some(secret) = password else {
        if !cfg!(test) {
            let mut cmd = Command::new("caffeinate");
            cmd.args(["-u", "-t", "5"]);
            spawn_reaped_macos_child(cmd);
        }
        if !is_macos_lock_or_loginwindow_ready().0 {
            return false;
        }
        // Harmless Shift tap wakes the lockscreen password field from screensaver/display sleep.
        unsafe {
            let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE);
            let down = CGEventCreateKeyboardEvent(src, 0x38, true);
            if !down.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, down);
                CFRelease(down.cast());
            }
            let up = CGEventCreateKeyboardEvent(src, 0x38, false);
            if !up.is_null() {
                CGEventPost(K_CG_HID_EVENT_TAP, up);
                CFRelease(up.cast());
            }
            if !src.is_null() {
                CFRelease(src);
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(220));
        return is_macos_lock_or_loginwindow_ready().0;
    };

    if secret.is_empty() || secret.len() > 1024 || secret.chars().any(char::is_control) {
        return false;
    }
    // Defense-in-depth: pre-verify password via `dscl -authonly` when a user session is locked
    // so an incorrect password never posts keystrokes or triggers lockouts.
    if logged_in && !kuku_remote::verify_host_os_password_non_unlocking(None, secret) {
        return false;
    }
    if !is_macos_lock_or_loginwindow_ready().0 {
        return false;
    }

    let mut utf16: Vec<u16> = secret.encode_utf16().collect();
    let ok = unsafe {
        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE);
        for chunk in utf16.chunks(16) {
            let down = CGEventCreateKeyboardEvent(src, 0, true);
            if !down.is_null() {
                CGEventSetFlags(down, 0);
                CGEventSetIntegerValueField(
                    down,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    KUKU_SYNTHETIC_EVENT_MAGIC,
                );
                CGEventKeyboardSetUnicodeString(down, chunk.len(), chunk.as_ptr());
                CGEventPost(K_CG_HID_EVENT_TAP, down);
                CFRelease(down.cast());
            }
            let up = CGEventCreateKeyboardEvent(src, 0, false);
            if !up.is_null() {
                CGEventSetFlags(up, 0);
                CGEventSetIntegerValueField(
                    up,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    KUKU_SYNTHETIC_EVENT_MAGIC,
                );
                CGEventKeyboardSetUnicodeString(up, chunk.len(), chunk.as_ptr());
                CGEventPost(K_CG_HID_EVENT_TAP, up);
                CFRelease(up.cast());
            }
        }
        let still_ready = is_macos_lock_or_loginwindow_ready().0;
        if still_ready {
            let ret_down = CGEventCreateKeyboardEvent(src, 0x24, true);
            if !ret_down.is_null() {
                apply_cg_keyboard_flags(ret_down, 0, false);
                CGEventPost(K_CG_HID_EVENT_TAP, ret_down);
                CFRelease(ret_down.cast());
            }
            let ret_up = CGEventCreateKeyboardEvent(src, 0x24, false);
            if !ret_up.is_null() {
                apply_cg_keyboard_flags(ret_up, 0, false);
                CGEventPost(K_CG_HID_EVENT_TAP, ret_up);
                CFRelease(ret_up.cast());
            }
        }
        if !src.is_null() {
            CFRelease(src);
        }
        still_ready
    };
    for unit in &mut utf16 {
        unsafe { std::ptr::write_volatile(unit, 0) };
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
    ok
}

#[derive(serde::Deserialize)]
struct MacUiTreeJson {
    root_window: String,
    #[serde(default)]
    truncated: bool,
    #[serde(default)]
    nodes: Vec<kuku_proto::UiNodeSummary>,
}

pub fn inspect_ui_tree(
    monitor: &DesktopMonitorInfo,
    max_depth: u8,
    max_nodes: u16,
    clickable_only: bool,
) -> Result<(String, u32, u32, Vec<kuku_proto::UiNodeSummary>, bool), String> {
    let eff_mon = if !cfg!(test) && monitor.id == super::ALL_MONITORS_TARGET_ID {
        super::compute_virtual_desktop_bounds(&list_monitors())
            .unwrap_or_else(|| monitor.clone())
    } else {
        monitor.clone()
    };
    let ptr = unsafe {
        kuku_macos_inspect_ui_tree_json(
            eff_mon.origin_x,
            eff_mon.origin_y,
            eff_mon.width,
            eff_mon.height,
            max_depth.clamp(1, 12),
            max_nodes.clamp(8, 256),
            u8::from(clickable_only),
        )
    };
    if ptr.is_null() {
        return Err("CAPABILITY_UNSUPPORTED: macOS Accessibility permission is not granted for UI tree inspection".into());
    }
    let json_str = unsafe {
        let cstr = std::ffi::CStr::from_ptr(ptr.cast());
        let s = cstr.to_string_lossy().into_owned();
        kuku_macos_free_buffer(ptr);
        s
    };
    let parsed: MacUiTreeJson = serde_json::from_str(&json_str)
        .map_err(|e| format!("failed to parse macOS AX UI tree: {e}"))?;
    Ok((
        parsed.root_window,
        eff_mon.width,
        eff_mon.height,
        parsed.nodes,
        parsed.truncated,
    ))
}

const K_CG_CONFIGURE_FOR_APP_ONLY: u32 = 0;
const K_CG_CONFIGURE_FOR_SESSION: u32 = 1;
const K_CG_CONFIGURE_PERMANENTLY: u32 = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MacDisplayModeSpec {
    width: u32,
    height: u32,
    pixel_width: u32,
    pixel_height: u32,
    refresh_rate_milli: u32,
    io_flags: u32,
}

impl MacDisplayModeSpec {
    #[inline]
    fn is_hidpi(self) -> bool {
        self.pixel_width > self.width || self.pixel_height > self.height
    }
}

#[inline]
fn is_usable_macos_mode_dimensions(sp: &MacDisplayModeSpec) -> bool {
    if sp.is_hidpi() {
        (800..=7680).contains(&sp.width)
            && (450..=4320).contains(&sp.height)
            && sp.pixel_width >= 1600
            && sp.pixel_height >= 900
    } else {
        (800..=7680).contains(&sp.width) && (600..=4320).contains(&sp.height)
    }
}

struct MacSavedDisplayMode {
    mode_ref: usize,
    spec: MacDisplayModeSpec,
}

static MAC_SAVED_MODES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<u32, MacSavedDisplayMode>>,
> = std::sync::OnceLock::new();

static MAC_VIRTUAL_BASE_SIZES: std::sync::OnceLock<
    std::sync::Mutex<std::collections::HashMap<u32, (u32, u32)>>,
> = std::sync::OnceLock::new();

const MAC_SYSTEM_SCALE_STEPS: [u32; 8] = [100, 125, 150, 175, 200, 225, 250, 300];
const K_DISPLAY_MODE_NATIVE_FLAG: u32 = 0x0200_0000;
const K_DISPLAY_MODE_DEFAULT_FLAG: u32 = 0x0000_0004;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MacScaleOption {
    pub percent: u32,
    pub width: u32,
    pub height: u32,
    pub hi_dpi: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MacScaleCatalog {
    pub current_percent: Option<u32>,
    pub recommended_percent: Option<u32>,
    pub options: Vec<MacScaleOption>,
}

fn snap_macos_scale_percent(raw_pct: u32) -> u32 {
    let mut best = raw_pct.clamp(100, 300);
    let mut best_diff = u32::MAX;
    for &step in &MAC_SYSTEM_SCALE_STEPS {
        let diff = step.abs_diff(raw_pct);
        if diff <= 12 && diff < best_diff {
            best_diff = diff;
            best = step;
        }
    }
    best
}

fn compute_macos_scale_catalog(
    cur: MacDisplayModeSpec,
    modes: &[MacDisplayModeSpec],
    is_virtual: bool,
    virtual_base: Option<(u32, u32)>,
    virtual_max_bounds: Option<(u32, u32)>,
) -> MacScaleCatalog {
    if is_virtual {
        let base = virtual_base.unwrap_or_else(|| {
            if cur.is_hidpi() {
                (cur.pixel_width, cur.pixel_height)
            } else {
                (cur.width, cur.height)
            }
        });
        let (max_w, max_h) = virtual_max_bounds.unwrap_or((6144, 3456));
        let mut options: Vec<MacScaleOption> = Vec::new();
        let mut seen: Vec<(u32, u32, bool)> = Vec::new();
        for &pct in &MAC_SYSTEM_SCALE_STEPS {
            let lw = (base.0 * 100 / pct) & !1;
            let lh = (base.1 * 100 / pct) & !1;
            let hi_dpi = pct > 100;
            if lw >= 800
                && lh >= 600
                && (!hi_dpi || (lw * 2 <= max_w && lh * 2 <= max_h))
                && !seen.contains(&(lw, lh, hi_dpi))
            {
                seen.push((lw, lh, hi_dpi));
                options.push(MacScaleOption {
                    percent: pct,
                    width: lw,
                    height: lh,
                    hi_dpi,
                });
            }
        }
        if options.len() < 2 {
            options.clear();
        }
        let recommended_percent = if options.is_empty() {
            None
        } else {
            let target_rec = if base.0 >= 3200 {
                200
            } else if base.0 >= 2200 {
                150
            } else {
                100
            };
            options
                .iter()
                .min_by_key(|o| o.percent.abs_diff(target_rec))
                .map(|o| o.percent)
        };
        let current_percent = options
            .iter()
            .find(|o| o.width == cur.width && o.height == cur.height && o.hi_dpi == cur.is_hidpi())
            .or_else(|| options.iter().find(|o| o.width == cur.width && o.height == cur.height))
            .map(|o| o.percent)
            .or_else(|| {
                if cur.width > 0 {
                    let est = ((u64::from(base.0) * 100 + u64::from(cur.width) / 2)
                        / u64::from(cur.width)) as u32;
                    Some(snap_macos_scale_percent(est))
                } else {
                    None
                }
            });
        return MacScaleCatalog {
            current_percent,
            recommended_percent,
            options,
        };
    }

    // Physical monitor: find native physical pixel dimensions & same-aspect modes
    let ref_dims = modes
        .iter()
        .filter(|m| is_usable_macos_mode_dimensions(m) && (m.io_flags & K_DISPLAY_MODE_NATIVE_FLAG) != 0)
        .max_by_key(|m| u64::from(m.pixel_width) * u64::from(m.pixel_height))
        .map(|m| (m.pixel_width.max(m.width), m.pixel_height.max(m.height)))
        .or_else(|| {
            modes
                .iter()
                .filter(|m| is_usable_macos_mode_dimensions(m) && !m.is_hidpi())
                .max_by_key(|m| u64::from(m.width) * u64::from(m.height))
                .map(|m| (m.width, m.height))
        })
        .or_else(|| {
            modes
                .iter()
                .filter(|m| is_usable_macos_mode_dimensions(m))
                .max_by_key(|m| u64::from(m.pixel_width) * u64::from(m.pixel_height))
                .map(|m| (m.pixel_width.max(m.width), m.pixel_height.max(m.height)))
        });
    let Some((ref_w, ref_h)) = ref_dims else {
        return MacScaleCatalog {
            current_percent: None,
            recommended_percent: None,
            options: Vec::new(),
        };
    };
    if ref_w == 0 || ref_h == 0 {
        return MacScaleCatalog {
            current_percent: None,
            recommended_percent: None,
            options: Vec::new(),
        };
    }
    let ref_aspect = f64::from(ref_w) / f64::from(ref_h);
    let aspect_modes: Vec<&MacDisplayModeSpec> = modes
        .iter()
        .filter(|m| {
            is_usable_macos_mode_dimensions(m)
                && ((f64::from(m.width) / f64::from(m.height)) / ref_aspect)
                    .ln()
                    .abs()
                    <= 0.04
        })
        .collect();
    let has_any_1x = aspect_modes.iter().any(|m| !m.is_hidpi());

    let mut options: Vec<MacScaleOption> = Vec::new();
    let mut seen: Vec<(u32, u32, bool)> = Vec::new();
    for &pct in &MAC_SYSTEM_SCALE_STEPS {
        let want_w = f64::from(ref_w) * 100.0 / f64::from(pct);
        let mut best: Option<&MacDisplayModeSpec> = None;
        let mut best_key: (u32, u8, u64, u32) = (u32::MAX, 0, 0, 0);
        for &m in &aspect_modes {
            if pct == 100 {
                if has_any_1x && m.is_hidpi() {
                    continue;
                }
                let rel_err = (f64::from(m.width) - want_w).abs() / want_w;
                if rel_err > 0.08 {
                    continue;
                }
            } else {
                if !m.is_hidpi() {
                    continue;
                }
                let rel_err = (f64::from(m.width) - want_w).abs() / want_w;
                if rel_err > 0.10 {
                    continue;
                }
            }
            let width_err = (f64::from(m.width) - want_w).abs().round() as u32;
            let pref_dpi = if pct == 100 {
                u8::from(!m.is_hidpi())
            } else {
                u8::from(m.is_hidpi())
            };
            let px_area = u64::from(m.pixel_width) * u64::from(m.pixel_height);
            // Lower `width_err` wins, so negate `width_err` or compare directly:
            if best.is_none()
                || width_err < best_key.0
                || (width_err == best_key.0
                    && (pref_dpi, px_area, m.refresh_rate_milli)
                        > (best_key.1, best_key.2, best_key.3))
            {
                best = Some(m);
                best_key = (width_err, pref_dpi, px_area, m.refresh_rate_milli);
            }
        }
        if let Some(m) = best {
            let tup = (m.width, m.height, m.is_hidpi());
            if !seen.contains(&tup) {
                seen.push(tup);
                options.push(MacScaleOption {
                    percent: pct,
                    width: m.width,
                    height: m.height,
                    hi_dpi: m.is_hidpi(),
                });
            }
        }
    }
    if options.len() < 2 {
        options.clear();
    }
    let recommended_percent = if options.is_empty() {
        None
    } else {
        aspect_modes
            .iter()
            .find(|m| (m.io_flags & K_DISPLAY_MODE_DEFAULT_FLAG) != 0)
            .and_then(|def_m| {
                options
                    .iter()
                    .find(|o| {
                        o.width == def_m.width
                            && o.height == def_m.height
                            && o.hi_dpi == def_m.is_hidpi()
                    })
                    .or_else(|| {
                        options
                            .iter()
                            .find(|o| o.width == def_m.width && o.height == def_m.height)
                    })
                    .map(|o| o.percent)
            })
    };
    let current_percent = options
        .iter()
        .find(|o| o.width == cur.width && o.height == cur.height && o.hi_dpi == cur.is_hidpi())
        .or_else(|| options.iter().find(|o| o.width == cur.width && o.height == cur.height))
        .map(|o| o.percent)
        .or_else(|| {
            if !options.is_empty() && cur.width > 0 {
                let est = ((u64::from(ref_w) * 100 + u64::from(cur.width) / 2)
                    / u64::from(cur.width)) as u32;
                Some(snap_macos_scale_percent(est))
            } else {
                None
            }
        });
    MacScaleCatalog {
        current_percent,
        recommended_percent,
        options,
    }
}

unsafe fn read_cg_mode_spec(mode: *const c_void) -> Option<MacDisplayModeSpec> {
    if mode.is_null() {
        return None;
    }
    let w = unsafe { CGDisplayModeGetWidth(mode) } as u32;
    let h = unsafe { CGDisplayModeGetHeight(mode) } as u32;
    if w == 0 || h == 0 {
        return None;
    }
    let px_w = (unsafe { CGDisplayModeGetPixelWidth(mode) } as u32).max(w);
    let px_h = (unsafe { CGDisplayModeGetPixelHeight(mode) } as u32).max(h);
    let hz = unsafe { CGDisplayModeGetRefreshRate(mode) };
    let refresh_rate_milli = if hz >= 10.0 {
        (hz * 1000.0).round() as u32
    } else {
        60_000
    };
    let io_flags = unsafe { CGDisplayModeGetIOFlags(mode) };
    Some(MacDisplayModeSpec {
        width: w,
        height: h,
        pixel_width: px_w,
        pixel_height: px_h,
        refresh_rate_milli,
        io_flags,
    })
}

/// Selects the best candidate index to restore `saved` cleanly without ever leaving a Retina
/// HiDPI display in blurry `1x` (`pixel_width == width`) low-DPI mode:
/// - Tier 4: Exact logical `width × height` + exact Retina `pixel_width × pixel_height` + exact `io_flags`.
/// - Tier 3: Exact logical `width × height` + exact Retina `pixel_width × pixel_height`.
/// - Tier 2: Exact logical `width × height` + matching `is_hidpi()` scaling class.
/// - Tier 1: Exact logical `width × height` (only when no matching DPI class exists).
fn select_best_restore_mode_index(
    saved: &MacDisplayModeSpec,
    candidates: &[MacDisplayModeSpec],
) -> Option<usize> {
    let mut best_idx: Option<usize> = None;
    let mut best_key: (u8, u64, u64, u32) = (0, 0, 0, 0);

    for (idx, c) in candidates.iter().enumerate() {
        if c.width != saved.width || c.height != saved.height {
            continue;
        }
        let tier: u8 = if c.pixel_width == saved.pixel_width
            && c.pixel_height == saved.pixel_height
            && c.io_flags == saved.io_flags
        {
            4
        } else if c.pixel_width == saved.pixel_width && c.pixel_height == saved.pixel_height {
            3
        } else if c.is_hidpi() == saved.is_hidpi() {
            2
        } else {
            1
        };
        let hz_diff = c.refresh_rate_milli.abs_diff(saved.refresh_rate_milli);
        let hz_closeness = u64::from(u32::MAX - hz_diff);
        let px_area = u64::from(c.pixel_width) * u64::from(c.pixel_height);
        let key = (tier, hz_closeness, px_area, c.refresh_rate_milli);
        if best_idx.is_none() || key > best_key {
            best_idx = Some(idx);
            best_key = key;
        }
    }
    best_idx
}

/// Selects the best candidate index for a requested `(req_w, req_h)` resolution and `hi_dpi_pref`:
/// - `Some(true)`: Strictly requires `2x` Retina HiDPI modes (`pixel_width > width`); never silently
///   falls back to `1x` Low-DPI (`None` when the display exposes zero usable HiDPI modes). When
///   `(req_w, req_h)` only exists as a `1x` pixel mode (`>= 1600×900`, e.g. `1920×1080`, `2560×1440`,
///   `3840×2160`), converts to pixel-equivalent `(req_w / 2, req_h / 2)` `2x` HiDPI while preferring
///   higher-logical-resolution native 2K HiDPI (`1280×720 @ 2560×1440`) if a 2K display was running
///   at non-native `1920×1080` `1x`.
/// - `Some(false)`: Strictly prefers unscaled `1x` Low-DPI modes (`pixel_width == width`), converting
///   `(req_w, req_h)` `2x` modes without a matching `1x` logical mode back to `(req_w * 2, req_h * 2)` `1x`.
/// - `None`: Auto-prefers `2x` Retina HiDPI modes whenever available.
fn select_best_target_mode_index(
    req_w: u32,
    req_h: u32,
    hi_dpi_pref: Option<bool>,
    candidates: &[MacDisplayModeSpec],
) -> Option<usize> {
    let want_hidpi = hi_dpi_pref.unwrap_or(true);
    let strict_mode = hi_dpi_pref.is_some();

    let mut best_exact: Option<(usize, u64)> = None;
    for (idx, c) in candidates.iter().enumerate() {
        if c.width == req_w && c.height == req_h {
            let hidpi_match = if want_hidpi {
                c.is_hidpi()
            } else {
                !c.is_hidpi()
            };
            if strict_mode && !hidpi_match {
                continue;
            }
            let hidpi_bonus: u64 = if hidpi_match {
                20_000_000
            } else if c.is_hidpi() {
                10_000_000
            } else {
                0
            };
            let px_bonus =
                ((u64::from(c.pixel_width) * u64::from(c.pixel_height)) / 1024).min(5_000_000);
            let hz_bonus = u64::from(c.refresh_rate_milli.clamp(30_000, 240_000));
            let score = hidpi_bonus + px_bonus + hz_bonus;
            if best_exact.is_none_or(|(_, b)| score > b) {
                best_exact = Some((idx, score));
            }
        }
    }
    if let Some((idx, _)) = best_exact {
        return Some(idx);
    }

    // RustDesk-style automatic Retina pixel conversion when user explicitly enables HiDPI on a
    // 1x 1080p/2K/4K display (e.g. `1920×1080` -> `960×540 @ 1920×1080`, `2560×1440` -> `1280×720 @ 2560×1440`,
    // `3840×2160` -> `1920×1080 @ 3840×2160`), unless a 2K+ monitor running at non-native `< 2560×1440` 1x
    // offers a higher-logical-resolution HiDPI mode `<= (req_w, req_h)` (e.g. `1280×720 @ 2560×1440`):
    if hi_dpi_pref == Some(true) && req_w >= 1600 && req_h >= 900 {
        let half_w = req_w / 2;
        let half_h = req_h / 2;
        let has_higher_hidpi_le_req = candidates.iter().any(|c| {
            c.is_hidpi()
                && is_usable_macos_mode_dimensions(c)
                && ((half_w + 1)..=req_w).contains(&c.width)
                && ((half_h + 1)..=req_h).contains(&c.height)
        });
        if req_w >= 2560 || req_h >= 1440 || !has_higher_hidpi_le_req {
            let mut best_half_hidpi: Option<(usize, u64)> = None;
            for (idx, c) in candidates.iter().enumerate() {
                if c.is_hidpi()
                    && is_usable_macos_mode_dimensions(c)
                    && ((c.width == half_w && c.height == half_h)
                        || (c.pixel_width == req_w && c.pixel_height == req_h))
                {
                    let px_bonus = ((u64::from(c.pixel_width) * u64::from(c.pixel_height)) / 1024)
                        .min(5_000_000);
                    let hz_bonus = u64::from(c.refresh_rate_milli.clamp(30_000, 240_000));
                    let score = 20_000_000 + px_bonus + hz_bonus;
                    if best_half_hidpi.is_none_or(|(_, b)| score > b) {
                        best_half_hidpi = Some((idx, score));
                    }
                }
            }
            if let Some((idx, _)) = best_half_hidpi {
                return Some(idx);
            }
        }
    }

    // Conversely, when explicitly disabling HiDPI (`Some(false)`) and `(req_w, req_h)` only had a
    // HiDPI mode (or no exact 1x mode, such as `960×540 @ 1920×1080`), convert back to the
    // pixel-equivalent `(req_w * 2, req_h * 2)` native `1x` mode before general `1x` best-fit:
    if hi_dpi_pref == Some(false)
        && let (Some(dbl_w), Some(dbl_h)) = (req_w.checked_mul(2), req_h.checked_mul(2))
    {
        let mut best_double_lodpi: Option<(usize, u64)> = None;
        for (idx, c) in candidates.iter().enumerate() {
            if !c.is_hidpi()
                && is_usable_macos_mode_dimensions(c)
                && c.width == dbl_w
                && c.height == dbl_h
            {
                let px_bonus =
                    ((u64::from(c.pixel_width) * u64::from(c.pixel_height)) / 1024).min(5_000_000);
                let hz_bonus = u64::from(c.refresh_rate_milli.clamp(30_000, 240_000));
                let score = 20_000_000 + px_bonus + hz_bonus;
                if best_double_lodpi.is_none_or(|(_, b)| score > b) {
                    best_double_lodpi = Some((idx, score));
                }
            }
        }
        if let Some((idx, _)) = best_double_lodpi {
            return Some(idx);
        }
    }

    // Best-fit search: strictly forbid `pass == 1` (`1x` fallback) when caller explicitly requested
    // `hi_dpi_pref == Some(true)` so `1x`-only physical monitors report an explicit error instead of
    // silently re-applying `1x`!
    let max_passes: u8 = if hi_dpi_pref == Some(true) { 1 } else { 2 };
    let mut best_fit: Option<(usize, f64)> = None;
    for pass in 0..max_passes {
        for (idx, c) in candidates.iter().enumerate() {
            if !is_usable_macos_mode_dimensions(c) {
                continue;
            }
            if pass == 0 && strict_mode && c.is_hidpi() != want_hidpi {
                continue;
            }
            let hz = (f64::from(c.refresh_rate_milli) / 1000.0).clamp(30.0, 144.0);
            let hidpi_adj = if c.is_hidpi() == want_hidpi {
                0.25
            } else if c.is_hidpi() {
                0.04
            } else {
                0.0
            };
            let pen = super::score_display_mode_fit(req_w, req_h, c.width, c.height)
                - hidpi_adj
                - (hz * 0.0001);
            if best_fit.is_none_or(|(_, b)| pen < b) {
                best_fit = Some((idx, pen));
            }
        }
        if best_fit.is_some() {
            break;
        }
    }
    best_fit.map(|(idx, _)| idx)
}

/// Wrapper around `select_best_target_mode_index` for physical displays that preserves the current
/// refresh rate (within 500 mHz) and prefers `K_DISPLAY_MODE_DEFAULT_FLAG` among equivalent modes
/// to avoid gratuitous DisplayPort link retraining on external USB-C DP monitors.
fn select_best_target_mode_index_preserving_refresh(
    req_w: u32,
    req_h: u32,
    hi_dpi_pref: Option<bool>,
    preferred_refresh_milli: Option<u32>,
    candidates: &[MacDisplayModeSpec],
) -> Option<usize> {
    let base_idx = select_best_target_mode_index(req_w, req_h, hi_dpi_pref, candidates)?;
    let Some(pref_hz) = preferred_refresh_milli else {
        return Some(base_idx);
    };
    let chosen = candidates[base_idx];
    let mut best_idx = base_idx;
    let mut best_rank = (
        chosen.refresh_rate_milli.abs_diff(pref_hz) <= 500,
        (chosen.io_flags & K_DISPLAY_MODE_DEFAULT_FLAG) != 0,
    );
    for (idx, c) in candidates.iter().enumerate() {
        if c.width == chosen.width
            && c.height == chosen.height
            && c.pixel_width == chosen.pixel_width
            && c.pixel_height == chosen.pixel_height
            && c.is_hidpi() == chosen.is_hidpi()
        {
            let rank = (
                c.refresh_rate_milli.abs_diff(pref_hz) <= 500,
                (c.io_flags & K_DISPLAY_MODE_DEFAULT_FLAG) != 0,
            );
            if rank > best_rank {
                best_idx = idx;
                best_rank = rank;
            }
        }
    }
    Some(best_idx)
}

unsafe fn apply_cg_display_mode_with_option(
    did: u32,
    mode_ptr: *const c_void,
    option: u32,
) -> Result<(), i32> {
    if mode_ptr.is_null() {
        return Err(-1);
    }
    let mut cfg: *mut c_void = ptr::null_mut();
    let begin_rc = unsafe { CGBeginDisplayConfiguration(&mut cfg) };
    if begin_rc != 0 || cfg.is_null() {
        return Err(begin_rc);
    }
    let cfg_rc = unsafe { CGConfigureDisplayWithDisplayMode(cfg, did, mode_ptr, ptr::null()) };
    if cfg_rc != 0 {
        let _ = unsafe { CGCancelDisplayConfiguration(cfg) };
        return Err(cfg_rc);
    }
    let done_rc = unsafe { CGCompleteDisplayConfiguration(cfg, option) };
    if done_rc != 0 {
        return Err(done_rc);
    }
    Ok(())
}

unsafe fn apply_cg_display_mode(
    did: u32,
    mode_ptr: *const c_void,
    permanent: bool,
) -> Result<(), i32> {
    if permanent {
        // Commit permanently (`kCGConfigurePermanently = 2`) so the user's chosen display resolution
        // persists across session disconnect and host restarts; fall back to login-session scope (`1`)
        // if permanent WindowServer plist write is restricted.
        if let Ok(()) =
            unsafe { apply_cg_display_mode_with_option(did, mode_ptr, K_CG_CONFIGURE_PERMANENTLY) }
        {
            return Ok(());
        }
        return unsafe {
            apply_cg_display_mode_with_option(did, mode_ptr, K_CG_CONFIGURE_FOR_SESSION)
        };
    }
    // Use `kCGConfigureForAppOnly` (`0`) for temporary/session changes so macOS WindowServer
    // automatically reverts even if the host process is force-killed (`SIGKILL`)!
    unsafe { apply_cg_display_mode_with_option(did, mode_ptr, K_CG_CONFIGURE_FOR_APP_ONLY) }
}

unsafe fn apply_cg_display_mode_for_app(did: u32, mode_ptr: *const c_void) -> Result<(), i32> {
    unsafe { apply_cg_display_mode(did, mode_ptr, false) }
}

unsafe fn verify_display_restored_to_saved(did: u32, saved: &MacDisplayModeSpec) -> bool {
    let cur = unsafe { CGDisplayCopyDisplayMode(did) };
    if cur.is_null() {
        return false;
    }
    let cur_spec = unsafe { read_cg_mode_spec(cur) };
    unsafe { CGDisplayModeRelease(cur) };
    let Some(cs) = cur_spec else {
        return false;
    };
    if cs.width != saved.width || cs.height != saved.height {
        return false;
    }
    if saved.is_hidpi() && (!cs.is_hidpi() || cs.pixel_width < saved.pixel_width) {
        return false;
    }
    true
}

unsafe fn restore_single_macos_display(did: u32, saved: &MacSavedDisplayMode) -> bool {
    let direct_ptr = saved.mode_ref as *const c_void;
    let direct_ok = unsafe { apply_cg_display_mode_for_app(did, direct_ptr).is_ok() }
        && unsafe { verify_display_restored_to_saved(did, &saved.spec) };
    if direct_ok {
        return true;
    }

    // Fallback when a cached `CGDisplayModeRef` handle became stale across sleep/wake/hotplug or
    // failed to engage HiDPI backing: re-enumerate all modes (with duplicate HiDPI modes enabled!)
    // and match exact `pixel_width × pixel_height × width × height × refresh_rate`.
    let arr = unsafe { kuku_macos_copy_all_display_modes(did) };
    if arr.is_null() {
        return false;
    }
    let n = unsafe { CFArrayGetCount(arr) };
    let mut ptrs: Vec<*const c_void> = Vec::new();
    let mut specs: Vec<MacDisplayModeSpec> = Vec::new();
    for i in 0..n {
        let m = unsafe { CFArrayGetValueAtIndex(arr, i) };
        if m.is_null() || !unsafe { CGDisplayModeIsUsableForDesktopGUI(m) } {
            continue;
        }
        if let Some(sp) = unsafe { read_cg_mode_spec(m) } {
            ptrs.push(m);
            specs.push(sp);
        }
    }
    let mut fallback_ok = false;
    if let Some(best_idx) = select_best_restore_mode_index(&saved.spec, &specs) {
        let retained = unsafe { CGDisplayModeRetain(ptrs[best_idx]) };
        unsafe { CFRelease(arr) };
        if !retained.is_null() {
            fallback_ok = unsafe { apply_cg_display_mode_for_app(did, retained).is_ok() }
                && unsafe { verify_display_restored_to_saved(did, &saved.spec) };
            unsafe { CGDisplayModeRelease(retained) };
        }
    } else {
        unsafe { CFRelease(arr) };
    }
    fallback_ok
}

fn merge_virtual_display_preset_modes(
    mode_caps: &mut std::collections::HashMap<(u32, u32), (bool, bool)>,
    max_w: u32,
    max_h: u32,
) {
    const PRESETS: [(u32, u32); 8] = [
        (3840, 2160),
        (2560, 1600),
        (2560, 1440),
        (1920, 1200),
        (1920, 1080),
        (1600, 900),
        (1440, 900),
        (1280, 720),
    ];
    for (pw, ph) in PRESETS {
        if pw <= max_w && ph <= max_h {
            let entry = mode_caps.entry((pw, ph)).or_insert((false, false));
            entry.1 = true;
            if pw.saturating_mul(2) <= max_w && ph.saturating_mul(2) <= max_h {
                entry.0 = true;
            }
        }
    }
}

unsafe fn verify_active_mode_matches(
    did: u32,
    target: &MacDisplayModeSpec,
    strict_hidpi: bool,
) -> Option<MacDisplayModeSpec> {
    // Allow a brief WindowServer commit window for virtual display mode switches.
    for attempt in 0..6 {
        if let Some(actual) = read_live_macos_display_mode(did)
            && actual.width == target.width
            && actual.height == target.height
            && (!strict_hidpi || actual.is_hidpi() == target.is_hidpi())
        {
            return Some(actual);
        }
        if attempt < 5 {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
    None
}

pub fn list_monitor_display_modes(
    monitor: &DesktopMonitorInfo,
) -> Result<kuku_proto::DisplayModesSnapshot, String> {
    if monitor.id == super::ALL_MONITORS_TARGET_ID {
        let vb = super::compute_virtual_desktop_bounds(&list_monitors())
            .unwrap_or_else(|| monitor.clone());
        let cur = (vb.width.max(320), vb.height.max(240));
        return Ok(kuku_proto::DisplayModesSnapshot {
            current: cur,
            original: cur,
            modes: vec![kuku_proto::DisplayResolutionOption {
                width: cur.0,
                height: cur.1,
                is_native: true,
                has_hi_dpi: false,
                has_lo_dpi: true,
            }],
            current_hi_dpi: false,
            supports_hi_dpi: false,
            current_scale_percent: None,
            recommended_scale_percent: None,
            scale_options: Vec::new(),
        });
    }
    let mut did = monitor.native_id as u32;
    let mut is_virtual = monitor.is_virtual || unsafe { kuku_macos_is_virtual_display(did) != 0 };
    if !is_virtual && !cfg!(test) && super::is_headless_virtual_display_enabled() {
        let mut probe = probe_macos_display_health(did);
        if should_wake_before_headless_fallback(probe) {
            unsafe {
                let _ = kuku_macos_wake_display();
            }
            std::thread::sleep(std::time::Duration::from_millis(180));
            probe = probe_macos_display_health(did);
        }
        if is_macos_unusable_for_resolution_control(probe) {
            let _ = ensure_headless_virtual_display_inner(true);
            let auto_did =
                MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
            if auto_did != 0 && unsafe { kuku_macos_is_virtual_display(auto_did) != 0 } {
                did = auto_did;
                is_virtual = true;
            }
        }
    }
    let cur_bounds = unsafe { CGDisplayBounds(did) };
    let mut cur = (
        (cur_bounds.size.width.round().max(320.0)) as u32,
        (cur_bounds.size.height.round().max(240.0)) as u32,
    );
    let mut current_hi_dpi = false;
    let mut cur_spec_opt: Option<MacDisplayModeSpec> = None;
    if let Some(sp) = read_live_macos_display_mode(did) {
        cur = (sp.width, sp.height);
        current_hi_dpi = sp.is_hidpi();
        cur_spec_opt = Some(sp);
    }
    let orig = MAC_SAVED_MODES
        .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
        .lock()
        .ok()
        .and_then(|g| g.get(&did).map(|m| (m.spec.width, m.spec.height)))
        .unwrap_or(cur);

    let mut mode_caps: std::collections::HashMap<(u32, u32), (bool, bool)> =
        std::collections::HashMap::new();
    let mut raw_specs: Vec<MacDisplayModeSpec> = Vec::new();
    let mut any_hi_dpi = false;
    unsafe {
        let arr = kuku_macos_copy_all_display_modes(did);
        if !arr.is_null() {
            let n = CFArrayGetCount(arr);
            for i in 0..n {
                let m = CFArrayGetValueAtIndex(arr, i);
                if m.is_null() || !CGDisplayModeIsUsableForDesktopGUI(m) {
                    continue;
                }
                if let Some(sp) = read_cg_mode_spec(m)
                    && is_usable_macos_mode_dimensions(&sp)
                {
                    raw_specs.push(sp);
                    let entry = mode_caps.entry((sp.width, sp.height)).or_insert((false, false));
                    if sp.is_hidpi() {
                        entry.0 = true;
                        any_hi_dpi = true;
                    } else {
                        entry.1 = true;
                    }
                }
            }
            CFRelease(arr);
        }
    }
    if raw_specs.is_empty() {
        for (_, sp) in enumerate_cgs_display_modes(did) {
            if is_usable_macos_mode_dimensions(&sp) {
                raw_specs.push(sp);
                let entry = mode_caps.entry((sp.width, sp.height)).or_insert((false, false));
                if sp.is_hidpi() {
                    entry.0 = true;
                    any_hi_dpi = true;
                } else {
                    entry.1 = true;
                }
            }
        }
    }
    let virtual_base = MAC_VIRTUAL_BASE_SIZES
        .get()
        .and_then(|lk| lk.lock().ok())
        .and_then(|g| g.get(&did).copied());
    let cur_spec_for_scale = cur_spec_opt.unwrap_or(MacDisplayModeSpec {
        width: cur.0,
        height: cur.1,
        pixel_width: if current_hi_dpi { cur.0 * 2 } else { cur.0 },
        pixel_height: if current_hi_dpi { cur.1 * 2 } else { cur.1 },
        refresh_rate_milli: 60_000,
        io_flags: 0,
    });
    let virtual_max_bounds = if is_virtual {
        query_virtual_display_max_bounds(did)
    } else {
        None
    };
    if is_virtual {
        let (max_w, max_h) = virtual_max_bounds.unwrap_or((3840, 2160));
        merge_virtual_display_preset_modes(&mut mode_caps, max_w, max_h);
    }
    let scale_catalog = compute_macos_scale_catalog(
        cur_spec_for_scale,
        &raw_specs,
        is_virtual,
        virtual_base,
        virtual_max_bounds,
    );
    let scale_options: Vec<u32> = scale_catalog.options.iter().map(|o| o.percent).collect();
    mode_caps
        .entry(orig)
        .or_insert((current_hi_dpi, !current_hi_dpi));
    let cur_entry = mode_caps.entry(cur).or_insert((false, false));
    if current_hi_dpi {
        cur_entry.0 = true;
    } else {
        cur_entry.1 = true;
    }

    let mut unique: Vec<((u32, u32), (bool, bool))> = mode_caps.into_iter().collect();
    unique.sort_by_key(|(dims, _)| std::cmp::Reverse(u64::from(dims.0) * u64::from(dims.1)));
    let modes = unique
        .into_iter()
        .take(40)
        .map(|((w, h), (has_hi_dpi, has_lo_dpi))| kuku_proto::DisplayResolutionOption {
            width: w,
            height: h,
            is_native: (w, h) == orig,
            has_hi_dpi,
            has_lo_dpi,
        })
        .collect();
    Ok(kuku_proto::DisplayModesSnapshot {
        current: cur,
        original: orig,
        modes,
        current_hi_dpi,
        supports_hi_dpi: any_hi_dpi || current_hi_dpi || is_virtual,
        current_scale_percent: scale_catalog.current_percent,
        recommended_scale_percent: scale_catalog.recommended_percent,
        scale_options,
    })
}

pub fn set_monitor_display_resolution(
    monitor: &DesktopMonitorInfo,
    width: u32,
    height: u32,
    hi_dpi: Option<bool>,
    permanent: bool,
    scale_percent: Option<u32>,
) -> Result<kuku_proto::AppliedDisplayResolution, String> {
    if monitor.id == super::ALL_MONITORS_TARGET_ID {
        return Err(
            "COMBINED_DESKTOP_FIXED_TOPOLOGY: display resolution cannot be changed on combined All Displays view"
                .into(),
        );
    }
    let mut did = monitor.native_id as u32;
    let mut is_virtual = monitor.is_virtual || unsafe { kuku_macos_is_virtual_display(did) != 0 };
    let saved_lock =
        MAC_SAVED_MODES.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));

    if (width == 0 || height == 0) && hi_dpi.is_none() && scale_percent.is_none() {
        let saved_opt = saved_lock.lock().ok().and_then(|mut g| g.remove(&did));
        if let Some(saved) = saved_opt {
            unsafe {
                let restored = if permanent {
                    apply_cg_display_mode(did, saved.mode_ref as *const c_void, true).is_ok()
                        && verify_display_restored_to_saved(did, &saved.spec)
                        || restore_single_macos_display(did, &saved)
                } else {
                    restore_single_macos_display(did, &saved)
                };
                if !restored {
                    CGRestorePermanentDisplayConfiguration();
                }
                CGDisplayModeRelease(saved.mode_ref as *const c_void);
                invalidate_monitor_topology_cache();
                kuku_macos_capture_notify_display_resized(did);
            }
            return Ok(kuku_proto::AppliedDisplayResolution {
                logical: (saved.spec.width, saved.spec.height),
                pixel: (saved.spec.pixel_width, saved.spec.pixel_height),
                hi_dpi: saved.spec.is_hidpi(),
                scale_percent: None,
            });
        }
        let b = unsafe { CGDisplayBounds(did) };
        let lw = b.size.width.round() as u32;
        let lh = b.size.height.round() as u32;
        return Ok(kuku_proto::AppliedDisplayResolution {
            logical: (lw, lh),
            pixel: (lw, lh),
            hi_dpi: false,
            scale_percent: None,
        });
    }

    if !is_virtual && !cfg!(test) {
        let mut phys_offline_or_asleep = unsafe {
            CGDisplayIsOnline(did) == 0 || CGDisplayIsActive(did) == 0 || CGDisplayIsAsleep(did) != 0
        };
        let mut probe = probe_macos_display_health(did);
        if should_wake_before_headless_fallback(probe) {
            unsafe {
                let _ = kuku_macos_wake_display();
            }
            std::thread::sleep(std::time::Duration::from_millis(180));
            phys_offline_or_asleep = unsafe {
                CGDisplayIsOnline(did) == 0
                    || CGDisplayIsActive(did) == 0
                    || CGDisplayIsAsleep(did) != 0
            };
            probe = probe_macos_display_health(did);
        }
        if phys_offline_or_asleep || is_macos_unusable_for_resolution_control(probe) {
            if super::is_headless_virtual_display_enabled() {
                let _ = ensure_headless_virtual_display_inner(true);
                let auto_did =
                    MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
                if auto_did != 0 && unsafe { kuku_macos_is_virtual_display(auto_did) != 0 } {
                    did = auto_did;
                    is_virtual = true;
                } else if phys_offline_or_asleep {
                    return Err(
                        "物理显示器处于休眠或离线状态，已跳过分辨率切换以防止 DP 信号异常".into(),
                    );
                }
            } else if phys_offline_or_asleep {
                return Err(
                    "物理显示器处于休眠或离线状态，已跳过分辨率切换以防止 DP 信号异常".into(),
                );
            }
        }
    }

    let cur_bounds = unsafe { CGDisplayBounds(did) };
    let cur_mode_spec = read_live_macos_display_mode(did);
    let mut req_w = if width > 0 {
        width
    } else {
        cur_mode_spec
            .map(|s| s.width)
            .unwrap_or_else(|| (cur_bounds.size.width.round().max(800.0)) as u32)
    };
    let mut req_h = if height > 0 {
        height
    } else {
        cur_mode_spec
            .map(|s| s.height)
            .unwrap_or_else(|| (cur_bounds.size.height.round().max(600.0)) as u32)
    };
    let mut eff_hi_dpi = hi_dpi;
    let virtual_base = MAC_VIRTUAL_BASE_SIZES
        .get()
        .and_then(|lk| lk.lock().ok())
        .and_then(|g| g.get(&did).copied());

    if let Some(req_pct) = scale_percent
        && (width == 0
            || height == 0
            || cur_mode_spec.is_some_and(|c| c.width == width && c.height == height))
    {
        let mut pre_specs: Vec<MacDisplayModeSpec> = Vec::new();
        unsafe {
            let arr = kuku_macos_copy_all_display_modes(did);
            if !arr.is_null() {
                let n = CFArrayGetCount(arr);
                for i in 0..n {
                    let m = CFArrayGetValueAtIndex(arr, i);
                    if m.is_null() || !CGDisplayModeIsUsableForDesktopGUI(m) {
                        continue;
                    }
                    if let Some(sp) = read_cg_mode_spec(m)
                        && is_usable_macos_mode_dimensions(&sp)
                    {
                        pre_specs.push(sp);
                    }
                }
                CFRelease(arr);
            }
        }
        if pre_specs.is_empty() {
            for (_, sp) in enumerate_cgs_display_modes(did) {
                if is_usable_macos_mode_dimensions(&sp) {
                    pre_specs.push(sp);
                }
            }
        }
        let cur_sp = cur_mode_spec.unwrap_or(MacDisplayModeSpec {
            width: req_w,
            height: req_h,
            pixel_width: req_w,
            pixel_height: req_h,
            refresh_rate_milli: 60_000,
            io_flags: 0,
        });
        let virt_bounds = if is_virtual {
            query_virtual_display_max_bounds(did)
        } else {
            None
        };
        let cat = compute_macos_scale_catalog(
            cur_sp,
            &pre_specs,
            is_virtual,
            virtual_base,
            virt_bounds,
        );
        if !is_virtual && cat.options.len() < 2 {
            return Err(
                "DISPLAY_SCALE_UNSUPPORTED: 当前物理显示器不支持 macOS 系统缩放倍率调节".into(),
            );
        }
        if let Some(opt) = cat.options.iter().min_by_key(|o| o.percent.abs_diff(req_pct)) {
            req_w = opt.width;
            req_h = opt.height;
            eff_hi_dpi = Some(opt.hi_dpi);
        } else if is_virtual {
            let base = virtual_base.unwrap_or_else(|| {
                if cur_sp.is_hidpi() {
                    (cur_sp.pixel_width, cur_sp.pixel_height)
                } else {
                    (cur_sp.width, cur_sp.height)
                }
            });
            req_w = ((base.0 * 100 / req_pct.clamp(100, 300)) & !1).clamp(800, 3840);
            req_h = ((base.1 * 100 / req_pct.clamp(100, 300)) & !1).clamp(600, 2160);
            eff_hi_dpi = Some(req_pct > 100);
        } else {
            return Err("DISPLAY_SCALE_UNAVAILABLE: 当前显示器暂不支持该系统缩放倍率".into());
        }
    }

    // Save exact original CGDisplayModeRef + Retina pixel/refresh/flag fingerprint before first
    // temporary switch on physical monitors (`!permanent`). When `permanent` is true, skip recording
    // rollback state and discard any prior temporary rollback entry once applied.
    let mut prefer_hidpi = false;
    let mut newly_inserted_saved = false;
    let mut saved_lodpi_dims: Option<(u32, u32)> = None;
    if !is_virtual
        && let Ok(mut guard) = saved_lock.lock()
    {
        if let Some(existing) = guard.get(&did) {
            prefer_hidpi = existing.spec.is_hidpi();
            if !existing.spec.is_hidpi() {
                saved_lodpi_dims = Some((existing.spec.width, existing.spec.height));
            }
        } else {
            unsafe {
                let cur_mode = CGDisplayCopyDisplayMode(did);
                if !cur_mode.is_null() {
                    if let Some(spec) = read_cg_mode_spec(cur_mode) {
                        prefer_hidpi = spec.is_hidpi();
                        if !spec.is_hidpi() {
                            saved_lodpi_dims = Some((spec.width, spec.height));
                        }
                        if !permanent {
                            guard.insert(
                                did,
                                MacSavedDisplayMode {
                                    mode_ref: cur_mode as usize,
                                    spec,
                                },
                            );
                            newly_inserted_saved = true;
                        } else {
                            CGDisplayModeRelease(cur_mode);
                        }
                    } else {
                        CGDisplayModeRelease(cur_mode);
                    }
                }
            }
        }
    }

    let rollback_newly_saved = || {
        if newly_inserted_saved
            && let Ok(mut guard) = saved_lock.lock()
            && let Some(removed) = guard.remove(&did)
        {
            unsafe {
                CGDisplayModeRelease(removed.mode_ref as *const c_void);
            }
        }
    };

    // If disabling HiDPI (`Some(false)`) at the monitor's current `2x` HiDPI resolution (e.g. user
    // started at `1920×1080 1x` or `2560×1440 1x`, toggled HiDPI ON -> `960×540 @ 1920×1080` or
    // `1280×720 @ 2560×1440`, and now clicks HiDPI OFF passing `(960, 540)` or `(1280, 720)`),
    // restore the saved original `1x` workspace resolution instead of dropping to `1280×720 1x`.
    if eff_hi_dpi == Some(false)
        && scale_percent.is_none()
        && let Some(cur_sp) = cur_mode_spec
        && cur_sp.is_hidpi()
        && req_w == cur_sp.width
        && req_h == cur_sp.height
        && cur_sp.pixel_width == cur_sp.width.saturating_mul(2)
        && cur_sp.pixel_height == cur_sp.height.saturating_mul(2)
        && let Some((saved_w, saved_h)) = saved_lodpi_dims
        && ((saved_w, saved_h) == (cur_sp.pixel_width, cur_sp.pixel_height)
            || (saved_w >= 1600
                && saved_h >= 900
                && ((cur_sp.width + 1)..=cur_sp.pixel_width).contains(&saved_w)
                && ((cur_sp.height + 1)..=cur_sp.pixel_height).contains(&saved_h)))
    {
        req_w = saved_w;
        req_h = saved_h;
    }

    // If this is a live `CGVirtualDisplay`, dynamically update `CGVirtualDisplaySettings` when
    // HiDPI is explicitly toggled OR when a requested resolution (e.g. Fit-to-Window / 4K) is missing
    // from current modes or exceeds the current 2x backing limit.
    let virtual_max_bounds = if is_virtual {
        query_virtual_display_max_bounds(did)
    } else {
        None
    };
    let mut did_settings_update = false;
    if is_virtual {
        let (max_w, max_h) = virtual_max_bounds.unwrap_or((3840, 2160));
        req_w = (req_w & !1).clamp(800, max_w);
        req_h = (req_h & !1).clamp(600, max_h);
        let mut need_settings_update = false;
        let mut fallback_hi = cur_mode_spec.is_some_and(|c| c.is_hidpi());
        let want_hi_opt = eff_hi_dpi.unwrap_or(fallback_hi);
        let mut has_exact_mode_and_dpi = false;
        let mut has_any_hidpi_mode = false;
        let mut saw_any_cg_mode = false;
        unsafe {
            let arr = kuku_macos_copy_all_display_modes(did);
            if !arr.is_null() {
                let n = CFArrayGetCount(arr);
                for i in 0..n {
                    let m = CFArrayGetValueAtIndex(arr, i);
                    if !m.is_null()
                        && CGDisplayModeIsUsableForDesktopGUI(m)
                        && let Some(sp) = read_cg_mode_spec(m)
                    {
                        saw_any_cg_mode = true;
                        if sp.is_hidpi() {
                            has_any_hidpi_mode = true;
                        }
                        if sp.width == req_w
                            && sp.height == req_h
                            && (eff_hi_dpi.is_none() || sp.is_hidpi() == want_hi_opt)
                        {
                            has_exact_mode_and_dpi = true;
                        }
                    }
                }
                CFRelease(arr);
            }
        }
        if !saw_any_cg_mode {
            for (_, sp) in enumerate_cgs_display_modes(did) {
                if sp.is_hidpi() {
                    has_any_hidpi_mode = true;
                }
                if sp.width == req_w
                    && sp.height == req_h
                    && (eff_hi_dpi.is_none() || sp.is_hidpi() == want_hi_opt)
                {
                    has_exact_mode_and_dpi = true;
                }
            }
        }
        let dpi_mismatch = eff_hi_dpi == Some(true) && !has_any_hidpi_mode;
        if !has_exact_mode_and_dpi
            || dpi_mismatch
            || (eff_hi_dpi.is_none()
                && fallback_hi
                && (req_w.saturating_mul(2) > max_w || req_h.saturating_mul(2) > max_h))
        {
            need_settings_update = true;
            fallback_hi =
                fallback_hi && req_w.saturating_mul(2) <= max_w && req_h.saturating_mul(2) <= max_h;
        }
        if need_settings_update {
            let use_hi = eff_hi_dpi.unwrap_or(fallback_hi);
            let upd_rc = unsafe {
                kuku_macos_update_virtual_display_hidpi(
                    did,
                    req_w,
                    req_h,
                    monitor.refresh_rate.clamp(30, 144),
                    i32::from(use_hi),
                )
            };
            did_settings_update = upd_rc == 0;
        }
    }

    let mut chosen_spec: MacDisplayModeSpec;
    let applied_scale_percent: Option<u32>;
    unsafe {
        let arr = kuku_macos_copy_all_display_modes(did);
        let mut mode_ptrs: Vec<*const c_void> = Vec::new();
        let mut mode_cgs_nums: Vec<Option<i32>> = Vec::new();
        let mut mode_specs: Vec<MacDisplayModeSpec> = Vec::new();
        let mut any_hidpi_available = false;
        if !arr.is_null() {
            let n = CFArrayGetCount(arr);
            for i in 0..n {
                let m = CFArrayGetValueAtIndex(arr, i);
                if m.is_null() || !CGDisplayModeIsUsableForDesktopGUI(m) {
                    continue;
                }
                if let Some(sp) = read_cg_mode_spec(m) {
                    if sp.is_hidpi() && is_usable_macos_mode_dimensions(&sp) {
                        any_hidpi_available = true;
                    }
                    mode_ptrs.push(m);
                    mode_cgs_nums.push(None);
                    mode_specs.push(sp);
                }
            }
        }
        if mode_specs.is_empty() {
            for (mode_num, sp) in enumerate_cgs_display_modes(did) {
                if sp.is_hidpi() && is_usable_macos_mode_dimensions(&sp) {
                    any_hidpi_available = true;
                }
                mode_ptrs.push(ptr::null());
                mode_cgs_nums.push(Some(mode_num));
                mode_specs.push(sp);
            }
        }
        if mode_specs.is_empty() {
            if !arr.is_null() {
                CFRelease(arr);
            }
            rollback_newly_saved();
            return Err("无法枚举 macOS 显示器分辨率列表".into());
        }
        let eff_pref = match eff_hi_dpi {
            Some(v) => Some(v),
            None => {
                if prefer_hidpi || any_hidpi_available {
                    None
                } else {
                    Some(false)
                }
            }
        };
        let maybe_best_idx = if !is_virtual {
            let pref_hz = cur_mode_spec.map(|s| s.refresh_rate_milli);
            select_best_target_mode_index_preserving_refresh(
                req_w,
                req_h,
                eff_pref,
                pref_hz,
                &mode_specs,
            )
        } else {
            select_best_target_mode_index(req_w, req_h, eff_pref, &mode_specs)
        };
        let Some(best_idx) = maybe_best_idx else {
            if !arr.is_null() {
                CFRelease(arr);
            }
            rollback_newly_saved();
            if eff_hi_dpi == Some(true) && !any_hidpi_available {
                return Err(
                    "HIDPI_UNSUPPORTED: 当前物理显示器不支持原生 macOS HiDPI 高清缩放模式，可添加虚拟扩展屏开启高清 HiDPI"
                        .into(),
                );
            }
            if eff_hi_dpi == Some(true) {
                return Err(format!(
                    "HIDPI_MODE_UNAVAILABLE: 当前显示器在 {req_w}×{req_h} 下无可用 HiDPI 缩放模式"
                ));
            }
            return Err(format!("当前显示器不支持 {req_w}×{req_h} 分辨率"));
        };
        chosen_spec = mode_specs[best_idx];
        let chosen_cgs_num = mode_cgs_nums[best_idx];
        let retained = if !mode_ptrs[best_idx].is_null() {
            CGDisplayModeRetain(mode_ptrs[best_idx])
        } else {
            ptr::null()
        };
        if !arr.is_null() {
            CFRelease(arr);
        }

        let apply_selected = |option: u32| -> Result<(), i32> {
            if !retained.is_null() {
                apply_cg_display_mode_with_option(did, retained, option)
            } else if let Some(mnum) = chosen_cgs_num {
                let rc = kuku_macos_cgs_set_display_mode(did, mnum, option);
                if rc == 0 { Ok(()) } else { Err(rc) }
            } else {
                Err(-1)
            }
        };

        let mut apply_res = if !retained.is_null() {
            apply_cg_display_mode(did, retained, permanent && !is_virtual)
        } else if permanent && !is_virtual {
            apply_selected(K_CG_CONFIGURE_PERMANENTLY)
                .or_else(|_| apply_selected(K_CG_CONFIGURE_FOR_SESSION))
        } else {
            apply_selected(K_CG_CONFIGURE_FOR_APP_ONLY)
        };
        if is_virtual {
            let strict_hi = eff_hi_dpi.is_some();
            let mut verified = if apply_res.is_ok() {
                verify_active_mode_matches(did, &chosen_spec, strict_hi)
            } else {
                None
            };
            if verified.is_none() {
                let sess_res = apply_selected(K_CG_CONFIGURE_FOR_SESSION);
                if sess_res.is_ok() {
                    apply_res = Ok(());
                    verified = verify_active_mode_matches(did, &chosen_spec, strict_hi);
                }
            }
            if verified.is_none() && !did_settings_update {
                let hz = monitor.refresh_rate.clamp(30, 144);
                let use_hi = i32::from(chosen_spec.is_hidpi());
                if kuku_macos_update_virtual_display_hidpi(
                    did,
                    chosen_spec.width,
                    chosen_spec.height,
                    hz,
                    use_hi,
                ) == 0
                {
                    let arr2 = kuku_macos_copy_all_display_modes(did);
                    let mut ptrs2: Vec<*const c_void> = Vec::new();
                    let mut cgs2: Vec<Option<i32>> = Vec::new();
                    let mut specs2: Vec<MacDisplayModeSpec> = Vec::new();
                    if !arr2.is_null() {
                        let n2 = CFArrayGetCount(arr2);
                        for i in 0..n2 {
                            let m = CFArrayGetValueAtIndex(arr2, i);
                            if m.is_null() || !CGDisplayModeIsUsableForDesktopGUI(m) {
                                continue;
                            }
                            if let Some(sp) = read_cg_mode_spec(m) {
                                ptrs2.push(m);
                                cgs2.push(None);
                                specs2.push(sp);
                            }
                        }
                    }
                    if specs2.is_empty() {
                        for (mode_num, sp) in enumerate_cgs_display_modes(did) {
                            ptrs2.push(ptr::null());
                            cgs2.push(Some(mode_num));
                            specs2.push(sp);
                        }
                    }
                    if let Some(idx2) = select_best_target_mode_index(
                        chosen_spec.width,
                        chosen_spec.height,
                        Some(chosen_spec.is_hidpi()),
                        &specs2,
                    ) {
                        let retry_res = if !ptrs2[idx2].is_null() {
                            let ret2 = CGDisplayModeRetain(ptrs2[idx2]);
                            let r = apply_cg_display_mode_with_option(
                                did,
                                ret2,
                                K_CG_CONFIGURE_FOR_SESSION,
                            );
                            CGDisplayModeRelease(ret2);
                            r
                        } else if let Some(mnum2) = cgs2[idx2] {
                            let rc = kuku_macos_cgs_set_display_mode(
                                did,
                                mnum2,
                                K_CG_CONFIGURE_FOR_SESSION,
                            );
                            if rc == 0 { Ok(()) } else { Err(rc) }
                        } else {
                            Err(-1)
                        };
                        if retry_res.is_ok() {
                            apply_res = Ok(());
                            verified = verify_active_mode_matches(did, &specs2[idx2], strict_hi);
                        }
                    }
                    if !arr2.is_null() {
                        CFRelease(arr2);
                    }
                }
            }
            if verified.is_none() {
                let hz = monitor.refresh_rate.clamp(30, 144);
                let force_w = chosen_spec.width;
                let force_h = chosen_spec.height;
                let force_hi = i32::from(chosen_spec.is_hidpi());
                if kuku_macos_force_virtual_display_mode(did, force_w, force_h, hz, force_hi) == 0
                    && let Some(actual) = read_live_macos_display_mode(did)
                {
                    if actual.width == force_w && actual.height == force_h {
                        apply_res = Ok(());
                    }
                    chosen_spec = actual;
                }
            } else if let Some(actual) = verified {
                chosen_spec = actual;
            }
        }
        if !retained.is_null() {
            CGDisplayModeRelease(retained);
        }
        if let Err(rc) = apply_res {
            if !is_virtual {
                let online = CGDisplayIsOnline(did) != 0;
                kuku_proto::record_diag(
                    kuku_proto::DiagLevel::Warn,
                    "video.display",
                    &format!(
                        "physical display modeset failed (did={did}, req={req_w}x{req_h}, CGError={rc}, online={online})"
                    ),
                );
            }
            rollback_newly_saved();
            return Err(format!("切换分辨率失败 (CGError {rc})"));
        }
        applied_scale_percent = if scale_percent.is_some() {
            compute_macos_scale_catalog(
                chosen_spec,
                &mode_specs,
                is_virtual,
                virtual_base,
                virtual_max_bounds,
            )
            .current_percent
            .or(scale_percent)
        } else {
            None
        };
        if is_virtual && scale_percent.is_none() && width > 0 && height > 0 {
            let vbase_lock = MAC_VIRTUAL_BASE_SIZES
                .get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
            if let Ok(mut g) = vbase_lock.lock() {
                g.insert(
                    did,
                    (
                        chosen_spec.pixel_width.max(chosen_spec.width),
                        chosen_spec.pixel_height.max(chosen_spec.height),
                    ),
                );
            }
        }
        if permanent
            && !is_virtual
            && let Ok(mut guard) = saved_lock.lock()
            && let Some(prev_saved) = guard.remove(&did)
        {
            CGDisplayModeRelease(prev_saved.mode_ref as *const c_void);
        }
        invalidate_monitor_topology_cache();
        kuku_macos_capture_notify_display_resized(did);
    }
    Ok(kuku_proto::AppliedDisplayResolution {
        logical: (chosen_spec.width, chosen_spec.height),
        pixel: (chosen_spec.pixel_width, chosen_spec.pixel_height),
        hi_dpi: chosen_spec.is_hidpi(),
        scale_percent: applied_scale_percent,
    })
}

pub fn restore_all_display_resolutions() {
    let _ = set_host_cursor_hidden("all", false);
    let removed_vd = unsafe { kuku_macos_remove_virtual_display(0) == 0 };
    if removed_vd {
        MAC_AUTO_HEADLESS_DISPLAY_ID.store(0, std::sync::atomic::Ordering::Release);
        if let Some(lock) = MAC_VIRTUAL_BASE_SIZES.get()
            && let Ok(mut g) = lock.lock()
        {
            g.clear();
        }
        invalidate_monitor_topology_cache();
    }
    wake_sleeping_macos_physical_displays_if_any();
    let Some(lock) = MAC_SAVED_MODES.get() else {
        return;
    };
    let drained: Vec<(u32, MacSavedDisplayMode)> = match lock.lock() {
        Ok(mut g) => g.drain().collect(),
        Err(_) => return,
    };
    if drained.is_empty() {
        return;
    }
    unsafe {
        let mut all_verified = true;
        for (did, saved) in &drained {
            if CGDisplayIsOnline(*did) == 0 || CGDisplayIsAsleep(*did) != 0 {
                continue;
            }
            if !restore_single_macos_display(*did, saved) {
                all_verified = false;
            }
        }
        if !all_verified {
            CGRestorePermanentDisplayConfiguration();
        }
        for (_, saved) in drained {
            CGDisplayModeRelease(saved.mode_ref as *const c_void);
        }
        invalidate_monitor_topology_cache();
        kuku_macos_capture_notify_display_resized(0);
    }
}

pub fn init_process_dpi_awareness() {}

extern "C" fn macos_power_will_sleep_cb() {
    #[cfg(feature = "role-agent")]
    crate::agent_host::notify_active_host_power_evict(
        "host_power_suspend",
        "被控端已进入休眠，远程连接已自动断开",
    );
    kuku_remote::cloud::notify_host_power_suspending_and_wait(
        std::time::Duration::from_millis(400),
    );
}

extern "C" fn macos_power_did_wake_cb() {
    kuku_remote::cloud::set_host_power_suspended(false);
}

extern "C" fn macos_power_will_poweroff_cb() {
    #[cfg(feature = "role-agent")]
    if !crate::agent_host::is_host_reboot_in_progress() {
        crate::agent_host::notify_active_host_power_evict(
            "host_power_shutdown",
            "被控端正在关机，远程连接已自动断开",
        );
    }
    kuku_remote::cloud::notify_host_power_suspending_and_wait(
        std::time::Duration::from_millis(400),
    );
}

pub fn sync_host_power_keepawake(listening: bool, active_controllers: usize) {
    MAC_HAS_REMOTE_CONTROLLER.store(active_controllers > 0, std::sync::atomic::Ordering::Release);
    crate::keep_awake::record_host_power_args(listening, active_controllers);
    if cfg!(test) {
        return;
    }
    unsafe {
        kuku_macos_install_power_sleep_observer(
            macos_power_will_sleep_cb,
            macos_power_did_wake_cb,
            macos_power_will_poweroff_cb,
        );
        kuku_macos_install_display_reconfig_observer(macos_display_reconfig_cb);
    }
    if kuku_remote::cloud::is_host_power_suspended() {
        unsafe {
            kuku_macos_sync_power_assertion(0, 0);
        }
        return;
    }
    let effective_listening = listening || crate::keep_awake::is_keep_awake_forced();
    let active_i32 = active_controllers.min(i32::MAX as usize) as i32;
    unsafe {
        kuku_macos_sync_power_assertion(i32::from(effective_listening), active_i32);
    }
}

pub fn sync_controller_app_nap_keepawake(active: bool) {
    if cfg!(test) {
        return;
    }
    unsafe {
        kuku_macos_set_controller_app_nap_disabled(i32::from(active));
    }
}

pub fn activate_app_foreground() {
    if cfg!(test) {
        return;
    }
    unsafe {
        kuku_macos_activate_app();
    }
}

pub fn clear_local_event_suppression() {
    if cfg!(test) {
        return;
    }
    unsafe {
        kuku_macos_clear_local_event_suppression();
    }
}

pub fn start_relative_mouse_monitor(cb: extern "C" fn(f64, f64, u8, u8)) -> bool {
    if cfg!(test) {
        return false;
    }
    unsafe { kuku_macos_start_relative_mouse_monitor(cb) != 0 }
}

pub fn stop_relative_mouse_monitor() {
    if cfg!(test) {
        return;
    }
    unsafe {
        kuku_macos_stop_relative_mouse_monitor();
    }
}

static MONITOR_TOPOLOGY_INVALIDATION_GEN: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(1);

#[derive(Clone, Copy)]
struct MonitorTopologyCacheEntry {
    updated_at: std::time::Instant,
    invalidation_gen: u64,
    epoch_sig: u64,
}

static MONITOR_TOPOLOGY_CACHE: std::sync::OnceLock<
    std::sync::Mutex<Option<MonitorTopologyCacheEntry>>,
> = std::sync::OnceLock::new();

fn invalidate_monitor_topology_cache() {
    MONITOR_TOPOLOGY_INVALIDATION_GEN.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

fn monitor_topology_epoch_with(
    cache: &std::sync::Mutex<Option<MonitorTopologyCacheEntry>>,
    invalidation_gen: &std::sync::atomic::AtomicU64,
    ttl: std::time::Duration,
    compute_sig: impl FnOnce() -> u64,
) -> u64 {
    let gen_before = invalidation_gen.load(std::sync::atomic::Ordering::Acquire);
    if let Ok(g) = cache.lock()
        && let Some(entry) = *g
        && entry.invalidation_gen == gen_before
        && entry.updated_at.elapsed() < ttl
    {
        return entry.epoch_sig;
    }
    let sig = compute_sig();
    if let Ok(mut g) = cache.lock() {
        let should_store = match *g {
            Some(existing) => existing.invalidation_gen <= gen_before,
            None => true,
        };
        if should_store {
            *g = Some(MonitorTopologyCacheEntry {
                updated_at: std::time::Instant::now(),
                invalidation_gen: gen_before,
                epoch_sig: sig,
            });
        }
    }
    sig
}

pub fn monitor_topology_epoch() -> u64 {
    let lk = MONITOR_TOPOLOGY_CACHE.get_or_init(|| std::sync::Mutex::new(None));
    monitor_topology_epoch_with(
        lk,
        &MONITOR_TOPOLOGY_INVALIDATION_GEN,
        std::time::Duration::from_millis(1200),
        || super::hash_monitor_topology(&list_monitors()),
    )
}

static MAC_SINGLE_INSTANCE_LOCK: std::sync::OnceLock<std::sync::Mutex<Option<std::fs::File>>> =
    std::sync::OnceLock::new();

pub fn try_acquire_single_instance_or_signal_existing(
    data_dir: &std::path::Path,
    allow_multi: bool,
) -> bool {
    if allow_multi {
        return true;
    }
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_EX: i32 = 2;
    const LOCK_NB: i32 = 4;

    let _ = std::fs::create_dir_all(data_dir);
    let is_loginwindow = std::env::args().any(|a| a == "--loginwindow-agent");
    let is_autostart = std::env::args().any(|a| a == "--autostart");
    let lock_name = if is_loginwindow {
        "kuku-remote-loginwindow.lock"
    } else {
        "kuku-remote-instance.lock"
    };
    let lock_path = data_dir.join(lock_name);
    let Ok(file) = std::fs::OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&lock_path)
    else {
        return true;
    };
    let is_relaunch = std::env::args()
        .any(|a| a == "--ota-relaunch" || a == "--relaunch-elevated" || a == "--handoff");
    let attempts = if is_relaunch { 40 } else { 1 };
    let mut locked = false;
    for i in 0..attempts {
        if i > 0 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) == 0 } {
            locked = true;
            break;
        }
    }
    if !locked {
        if !is_autostart && !is_loginwindow {
            let _ = std::fs::write(data_dir.join("wake.signal"), b"wake");
        }
        return false;
    }
    let store = MAC_SINGLE_INSTANCE_LOCK.get_or_init(|| std::sync::Mutex::new(None));
    if let Ok(mut g) = store.lock() {
        *g = Some(file);
    }
    true
}

pub fn release_single_instance_mutex() {
    use std::os::fd::AsRawFd;
    unsafe extern "C" {
        fn flock(fd: i32, operation: i32) -> i32;
    }
    const LOCK_UN: i32 = 8;
    if let Some(store) = MAC_SINGLE_INSTANCE_LOCK.get()
        && let Ok(mut g) = store.lock()
            && let Some(file) = g.take() {
                unsafe {
                    let _ = flock(file.as_raw_fd(), LOCK_UN);
                }
            }
}

pub fn has_screen_capture_permission_fast() -> bool {
    unsafe { kuku_macos_preflight_screen_capture() != 0 }
}

pub fn core_capture_input_permissions() -> (bool, bool) {
    (
        has_screen_capture_permission_fast(),
        unsafe { kuku_macos_is_accessibility_trusted() != 0 },
    )
}

struct MacBundleInfo {
    exe_path: String,
    bundle_path: Option<String>,
    translocated: bool,
    in_dmg: bool,
    in_applications: bool,
    outside_applications: bool,
}

fn inspect_macos_bundle_location_from_path(exe: &std::path::Path) -> MacBundleInfo {
    let exe_path = exe.to_string_lossy().into_owned();
    let bundle_path = exe
        .ancestors()
        .find(|p| p.extension().and_then(|e| e.to_str()) == Some("app"))
        .map(|p| p.to_string_lossy().into_owned());
    let check_path = bundle_path.as_deref().unwrap_or(exe_path.as_str());
    let translocated = check_path.contains("/AppTranslocation/");
    let in_dmg = check_path.starts_with("/Volumes/");
    let home_applications_match = std::env::var_os("HOME")
        .map(|h| {
            let mut base = h.to_string_lossy().into_owned();
            if !base.ends_with('/') {
                base.push('/');
            }
            base.push_str("Applications/");
            check_path.starts_with(&base)
        })
        .unwrap_or(false)
        || check_path
            .strip_prefix("/Users/")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(user, tail)| !user.is_empty() && tail.starts_with("Applications/"));
    let in_applications = !translocated
        && !in_dmg
        && (check_path.starts_with("/Applications/") || home_applications_match);
    let outside_applications = !in_applications;
    MacBundleInfo {
        exe_path,
        bundle_path,
        translocated,
        in_dmg,
        in_applications,
        outside_applications,
    }
}

fn inspect_macos_bundle_location() -> MacBundleInfo {
    match std::env::current_exe() {
        Ok(exe) => inspect_macos_bundle_location_from_path(&exe),
        Err(_) => MacBundleInfo {
            exe_path: String::new(),
            bundle_path: None,
            translocated: false,
            in_dmg: false,
            in_applications: false,
            outside_applications: true,
        },
    }
}

fn collect_codesign_summary(target: &str) -> String {
    let mut parts = Vec::new();
    match Command::new("/usr/bin/codesign")
        .args(["-dvvv", target])
        .output()
    {
        Ok(out) => {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let mut authorities = 0usize;
            for line in text.lines() {
                let t = line.trim();
                if t.starts_with("Identifier=")
                    || t.starts_with("CDHash=")
                    || t.starts_with("Signature=")
                {
                    parts.push(t.to_owned());
                } else if t.starts_with("Authority=") && authorities < 2 {
                    authorities += 1;
                    parts.push(t.to_owned());
                }
            }
            if !out.status.success() {
                parts.push(format!("dvvv_exit={}", out.status));
            }
        }
        Err(e) => {
            parts.push(format!("dvvv_err={e}"));
        }
    }
    match Command::new("/usr/bin/codesign")
        .args(["-dr", "-", target])
        .output()
    {
        Ok(out) => {
            let text = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            if let Some(line) = text.lines().find(|l| l.contains("designated =>")) {
                parts.push(line.trim().to_owned());
            } else if !out.status.success() {
                parts.push(format!("dr_exit={}", out.status));
            }
        }
        Err(e) => {
            parts.push(format!("dr_err={e}"));
        }
    }
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join("; ")
    }
}

fn build_macos_permission_hint(
    info: &MacBundleInfo,
    screen_ok: bool,
    input_ok: bool,
) -> Option<String> {
    if screen_ok && input_ok {
        return None;
    }
    let mut parts = Vec::new();
    if info.translocated {
        parts.push("App Translocation detected: move KuKu Remote.app to /Applications and relaunch so macOS TCC permissions persist");
    } else if info.in_dmg {
        parts.push("Running directly from a mounted DMG (/Volumes): move KuKu Remote.app to /Applications and relaunch");
    } else if info.outside_applications {
        parts.push("Running outside /Applications: move KuKu Remote.app to /Applications so macOS TCC permissions remain bound to a stable bundle path");
    }
    if !screen_ok {
        parts.push("grant Screen Recording in System Settings -> Privacy & Security -> Screen Recording");
    }
    if !input_ok {
        parts.push("grant Accessibility in System Settings -> Privacy & Security -> Accessibility");
    }
    Some(parts.join("; "))
}

pub fn log_macos_tcc_boot_diagnostics() {
    if cfg!(test) {
        return;
    }
    static LOGGED: std::sync::Once = std::sync::Once::new();
    LOGGED.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("kuku-macos-tcc-diag".into())
            .spawn(|| {
                let info = inspect_macos_bundle_location();
                let (cg_preflight, ax_trusted) = core_capture_input_permissions();
                let target = info.bundle_path.as_deref().unwrap_or(info.exe_path.as_str());
                let cs_summary = if !target.is_empty() {
                    collect_codesign_summary(target)
                } else {
                    "target=unknown".to_owned()
                };
                let bundle_disp = info.bundle_path.as_deref().unwrap_or("<none>");
                let msg = format!(
                    "exe={} bundle={} translocated={} in_dmg={} in_applications={} cg_preflight={} ax_trusted={} codesign=[{}]",
                    info.exe_path,
                    bundle_disp,
                    info.translocated,
                    info.in_dmg,
                    info.in_applications,
                    cg_preflight,
                    ax_trusted,
                    cs_summary
                );
                kuku_proto::record_diag(kuku_proto::DiagLevel::Info, "macos.tcc", &msg);
                if (info.translocated || info.in_dmg || info.outside_applications)
                    && (!cg_preflight || !ax_trusted)
                {
                    let warn_msg = format!(
                        "TCC grant missing while running from non-standard location (translocated={} in_dmg={} outside_applications={} cg_preflight={} ax_trusted={} bundle={})",
                        info.translocated,
                        info.in_dmg,
                        info.outside_applications,
                        cg_preflight,
                        ax_trusted,
                        bundle_disp
                    );
                    kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "macos.tcc", &warn_msg);
                }
            });
    });
}

pub fn permission_status() -> DesktopPermissionStatus {
    let (screen_capture_granted, input_control_granted) = core_capture_input_permissions();
    let info = inspect_macos_bundle_location();
    let permission_hint =
        build_macos_permission_hint(&info, screen_capture_granted, input_control_granted);
    DesktopPermissionStatus {
        supported: true,
        platform: "macos".into(),
        screen_capture_granted,
        input_control_granted,
        is_elevated: true,
        service_bridge_ready: false,
        firewall_ready: true,
        virtual_display_ready: true,
        session_type: None,
        permission_hint,
        capture_backend: None,
        input_backend: None,
        wayland_restore_token_saved: None,
        portal_session_active: None,
        macos_bundle_path: info.bundle_path,
        macos_app_translocated: info.translocated,
        macos_outside_applications: info.outside_applications,
    }
}

fn resolve_macos_bundle_id() -> String {
    let mut buf = [0u8; 256];
    let n = unsafe {
        kuku_macos_copy_bundle_identifier(
            buf.as_mut_ptr() as *mut std::ffi::c_char,
            buf.len(),
        )
    };
    if n > 0 {
        let len = (n as usize).min(buf.len().saturating_sub(1));
        if let Ok(s) = std::str::from_utf8(&buf[..len]) {
            let trimmed = s.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    if crate::ops::is_lite_edition() {
        "com.kukuvm.remote.lite".to_owned()
    } else {
        "com.kukuvm.remote".to_owned()
    }
}

pub fn reset_macos_tcc_permissions() -> Result<DesktopPermissionStatus, String> {
    let bundle_id = resolve_macos_bundle_id();
    let mut outcomes = Vec::new();
    for service in ["ScreenCapture", "Accessibility"] {
        match Command::new("/usr/bin/tccutil")
            .args(["reset", service, &bundle_id])
            .output()
        {
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let outcome = if out.status.success() {
                    format!("{service}=ok")
                } else {
                    format!("{service}=err({}, {stderr})", out.status)
                };
                outcomes.push(outcome);
            }
            Err(e) => {
                outcomes.push(format!("{service}=spawn_err({e})"));
            }
        }
    }
    kuku_proto::record_diag(
        kuku_proto::DiagLevel::Info,
        "macos.tcc",
        &format!("tccutil reset {bundle_id}: {}", outcomes.join("; ")),
    );

    unsafe { kuku_macos_reset_permission_probe_state() };

    let screen_ok = unsafe { kuku_macos_request_screen_capture() != 0 };
    let ax_ok = unsafe { kuku_macos_prompt_accessibility() != 0 };

    if !screen_ok {
        let mut cmd = Command::new("open");
        cmd.arg("x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture");
        spawn_reaped_macos_child(cmd);
    }
    if !ax_ok {
        let mut cmd = Command::new("open");
        cmd.arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
        spawn_reaped_macos_child(cmd);
    }

    Ok(permission_status())
}

pub fn register_disconnect_hotkey(keycode: u32, mods: u32, cb: extern "C" fn()) -> bool {
    if cfg!(test) {
        return false;
    }
    unsafe { kuku_macos_register_disconnect_hotkey(keycode, mods, cb) == 0 }
}

pub fn unregister_disconnect_hotkey() {
    if cfg!(test) {
        return;
    }
    unsafe { kuku_macos_unregister_disconnect_hotkey() };
}

pub fn request_screen_capture_tcc_once() {
    if cfg!(test) {
        return;
    }
    if unsafe { kuku_macos_probe_screen_capture_live() != 0 } {
        return;
    }
    let _ = unsafe { kuku_macos_request_screen_capture() };
}

fn warn_macos_capture_blocked_throttled(reason: &str) {
    static LAST_WARN_AT: std::sync::OnceLock<std::sync::Mutex<Option<std::time::Instant>>> =
        std::sync::OnceLock::new();
    let mu = LAST_WARN_AT.get_or_init(|| std::sync::Mutex::new(None));
    let should_emit = if let Ok(mut g) = mu.lock() {
        let now = std::time::Instant::now();
        if g.is_none_or(|prev| now.duration_since(prev) >= std::time::Duration::from_secs(30)) {
            *g = Some(now);
            true
        } else {
            false
        }
    } else {
        false
    };
    if should_emit {
        kuku_proto::record_diag(kuku_proto::DiagLevel::Warn, "video.capture", reason);
    }
}

unsafe fn start_macos_capture_checked(
    display_id: u32,
    max_w: u32,
    max_h: u32,
    fps: u32,
    mark_primary: i32,
) -> i32 {
    let rc = unsafe { kuku_macos_capture_start_ex(display_id, max_w, max_h, fps, mark_primary) };
    if rc < 0 {
        if rc == -7 {
            return rc;
        }
        if rc == -4 {
            request_screen_capture_tcc_once();
        }
        warn_macos_capture_blocked_throttled(&format!(
            "macOS screen capture start failed (display_id={display_id}, rc={rc})"
        ));
    }
    rc
}

pub fn request_permission(kind: &str) -> bool {
    match kind {
        "screen" | "capture" => {
            if unsafe { kuku_macos_probe_screen_capture_live() != 0 } {
                return true;
            }
            // Never call `tccutil reset` here: resetting TCC wipes existing user grants!
            let ok = unsafe { kuku_macos_request_screen_capture() != 0 };
            if !ok {
                let mut cmd = Command::new("open");
                cmd.arg(
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
                );
                spawn_reaped_macos_child(cmd);
            }
            ok
        }
        "accessibility" | "input" => {
            if unsafe { kuku_macos_is_accessibility_trusted() != 0 } {
                return true;
            }
            let ok = unsafe { kuku_macos_prompt_accessibility() != 0 };
            if !ok {
                let mut cmd = Command::new("open");
                cmd.arg(
                    "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
                );
                spawn_reaped_macos_child(cmd);
            }
            ok
        }
        "macos_tcc_reset" => reset_macos_tcc_permissions().is_ok(),
        _ => false,
    }
}

const MAC_TARGET_ALL_DISPLAYS: u64 = u64::MAX;
const MAC_ALL_COMP_RING_CAP: usize = 32;
const MAC_ALL_COMP_IDLE_TIMEOUT_MS: u64 = 3_500;
const MAC_MAX_CONCURRENT_DISPLAYS: usize = 4;

static GLOBAL_MAC_ACTIVE_TARGET: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);
static GLOBAL_MAC_TARGET_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

std::thread_local! {
    static TLS_MAC_ACTIVE_TARGET: std::cell::Cell<(u64, u64, u64)> =
        const { std::cell::Cell::new((0, 0, 0)) };
}

fn mac_mono_micros() -> u64 {
    static EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    EPOCH.get_or_init(std::time::Instant::now).elapsed().as_micros() as u64
}

fn set_active_mac_target(target_code: u64) {
    use std::sync::atomic::Ordering;
    let prev = GLOBAL_MAC_ACTIVE_TARGET.swap(target_code, Ordering::AcqRel);
    let ep = if prev != target_code {
        GLOBAL_MAC_TARGET_EPOCH.fetch_add(1, Ordering::AcqRel) + 1
    } else {
        GLOBAL_MAC_TARGET_EPOCH.load(Ordering::Acquire)
    };
    let now_us = mac_mono_micros();
    TLS_MAC_ACTIVE_TARGET.with(|c| c.set((target_code, ep, now_us)));
}

fn current_active_mac_target() -> u64 {
    use std::sync::atomic::Ordering;
    let (tls_target, tls_ep, tls_us) = TLS_MAC_ACTIVE_TARGET.with(|c| c.get());
    let g_ep = GLOBAL_MAC_TARGET_EPOCH.load(Ordering::Acquire);
    let g_target = GLOBAL_MAC_ACTIVE_TARGET.load(Ordering::Acquire);
    if tls_target != 0
        && (tls_ep == g_ep || mac_mono_micros().saturating_sub(tls_us) <= 3_000)
    {
        return tls_target;
    }
    g_target
}

#[derive(Clone)]
struct MacEncodedVideoSlot {
    seq: u32,
    width: u32,
    height: u32,
    is_key: bool,
    is_hevc: bool,
    data: Vec<u8>,
}

struct MacAllCompProtected {
    rgba_frame: Option<(u32, u32, u32, Vec<u8>)>,
    video_ring: std::collections::VecDeque<MacEncodedVideoSlot>,
}

struct MacAllCompShared {
    prefer_h264: std::sync::atomic::AtomicBool,
    prefer_hevc: std::sync::atomic::AtomicBool,
    bitrate_bps: std::sync::atomic::AtomicU32,
    max_short_edge: std::sync::atomic::AtomicU32,
    target_fps: std::sync::atomic::AtomicU32,
    force_keyframe: std::sync::atomic::AtomicBool,
    stop_requested: std::sync::atomic::AtomicBool,
    worker_alive: std::sync::atomic::AtomicBool,
    last_poll_ms: std::sync::atomic::AtomicU64,
    latest_rgba_seq: std::sync::atomic::AtomicU32,
    last_rgba_poll_ms: std::sync::atomic::AtomicU64,
    latest_h264_seq: std::sync::atomic::AtomicU32,
    mu: std::sync::Mutex<MacAllCompProtected>,
    cv: std::sync::Condvar,
}

static MAC_ALL_COMP: std::sync::OnceLock<std::sync::Arc<MacAllCompShared>> =
    std::sync::OnceLock::new();

fn mac_all_comp() -> &'static std::sync::Arc<MacAllCompShared> {
    MAC_ALL_COMP.get_or_init(|| {
        std::sync::Arc::new(MacAllCompShared {
            prefer_h264: std::sync::atomic::AtomicBool::new(true),
            prefer_hevc: std::sync::atomic::AtomicBool::new(false),
            bitrate_bps: std::sync::atomic::AtomicU32::new(24_000_000),
            max_short_edge: std::sync::atomic::AtomicU32::new(0),
            target_fps: std::sync::atomic::AtomicU32::new(60),
            force_keyframe: std::sync::atomic::AtomicBool::new(true),
            stop_requested: std::sync::atomic::AtomicBool::new(false),
            worker_alive: std::sync::atomic::AtomicBool::new(false),
            last_poll_ms: std::sync::atomic::AtomicU64::new(0),
            latest_rgba_seq: std::sync::atomic::AtomicU32::new(0),
            last_rgba_poll_ms: std::sync::atomic::AtomicU64::new(0),
            latest_h264_seq: std::sync::atomic::AtomicU32::new(0),
            mu: std::sync::Mutex::new(MacAllCompProtected {
                rgba_frame: None,
                video_ring: std::collections::VecDeque::with_capacity(MAC_ALL_COMP_RING_CAP),
            }),
            cv: std::sync::Condvar::new(),
        })
    })
}

fn run_mac_all_displays_compositor(shared: std::sync::Arc<MacAllCompShared>) {
    use std::sync::atomic::Ordering;

    struct WorkerAliveGuard<'a>(&'a std::sync::atomic::AtomicBool);
    impl Drop for WorkerAliveGuard<'_> {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }
    let _alive_guard = WorkerAliveGuard(&shared.worker_alive);

    let mut per_display_cache: std::collections::HashMap<u32, (u32, u32, u32, Vec<u8>)> =
        std::collections::HashMap::with_capacity(MAC_MAX_CONCURRENT_DISPLAYS);
    let mut canvas_rgba: Vec<u8> = Vec::new();
    let mut encoder: Option<(bool, kuku_remote::h264_vt::VideoToolboxH264Encoder)> = None;
    let mut last_topo_sig = 0u64;
    let mut last_canvas_dims = (0u32, 0u32);
    let mut last_encode_at = std::time::Instant::now()
        .checked_sub(std::time::Duration::from_secs(5))
        .unwrap_or_else(std::time::Instant::now);

    loop {
        if shared.stop_requested.load(Ordering::Acquire) {
            break;
        }
        let now_ms = now_monotonic_ms();
        let last_poll = shared.last_poll_ms.load(Ordering::Acquire);
        if last_poll > 0 && now_ms.saturating_sub(last_poll) > MAC_ALL_COMP_IDLE_TIMEOUT_MS {
            break;
        }

        let tick_started = std::time::Instant::now();
        let fps = shared.target_fps.load(Ordering::Acquire).clamp(15, 144);
        let mons = list_monitors();
        let active_mons: Vec<DesktopMonitorInfo> = mons
            .into_iter()
            .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID && m.native_id != 0)
            .take(MAC_MAX_CONCURRENT_DISPLAYS)
            .collect();

        let Some(vbounds) = super::compute_virtual_desktop_bounds(&active_mons) else {
            std::thread::sleep(std::time::Duration::from_millis(40));
            continue;
        };

        let topo_sig = super::hash_monitor_topology(&active_mons);
        let mut any_dirty = topo_sig != last_topo_sig;
        last_topo_sig = topo_sig;

        per_display_cache.retain(|did, _| active_mons.iter().any(|m| m.native_id as u32 == *did));

        for m in &active_mons {
            if shared.stop_requested.load(Ordering::Acquire) {
                break;
            }
            let did = m.native_id as u32;
            unsafe {
                if kuku_macos_capture_is_active_for_display(did) == 0 {
                    let _ = start_macos_capture_checked(
                        did,
                        1920,
                        1200,
                        fps,
                        i32::from(m.is_primary),
                    );
                }
            }
            let prev_seq = per_display_cache.get(&did).map_or(0, |e| e.2);
            let mut w = 0u32;
            let mut h = 0u32;
            let mut seq = 0u32;
            let mut ptr_out: *mut u8 = ptr::null_mut();
            let mut len_out: usize = 0;
            let got = unsafe {
                kuku_macos_capture_take_rgba_for_display(
                    did,
                    prev_seq,
                    &mut w,
                    &mut h,
                    &mut seq,
                    &mut ptr_out,
                    &mut len_out,
                )
            };
            if got == 1 && !ptr_out.is_null() && len_out > 0 {
                let data = unsafe { std::slice::from_raw_parts(ptr_out, len_out).to_vec() };
                unsafe { kuku_macos_free_buffer(ptr_out) };
                per_display_cache.insert(did, (w, h, seq, data));
                any_dirty = true;
            }
        }

        let max_short = shared.max_short_edge.load(Ordering::Acquire);
        let (canvas_w, canvas_h) =
            super::compute_all_monitors_canvas_dims(vbounds.width, vbounds.height, max_short);
        if (canvas_w, canvas_h) != last_canvas_dims {
            last_canvas_dims = (canvas_w, canvas_h);
            any_dirty = true;
            shared.force_keyframe.store(true, Ordering::Release);
        }

        let want_h264 = shared.prefer_h264.load(Ordering::Acquire);
        let want_hevc = shared.prefer_hevc.load(Ordering::Acquire);
        if want_h264
            && let Some((cur_want_hevc, _)) = &encoder
            && *cur_want_hevc != want_hevc
        {
            encoder = None;
            any_dirty = true;
            shared.force_keyframe.store(true, Ordering::Release);
        }

        let force_kf = shared.force_keyframe.swap(false, Ordering::AcqRel);
        let keepalive_due =
            shared.latest_h264_seq.load(Ordering::Acquire) == 0
                || last_encode_at.elapsed() >= std::time::Duration::from_millis(1_000);

        if (any_dirty || force_kf || keepalive_due) && !per_display_cache.is_empty() {
            let mut sources = Vec::with_capacity(active_mons.len());
            for m in &active_mons {
                let did = m.native_id as u32;
                if let Some((sw, sh, _, buf)) = per_display_cache.get(&did) {
                    sources.push(super::MonitorRgbaSource {
                        monitor: m,
                        src_w: *sw,
                        src_h: *sh,
                        rgba: buf,
                    });
                }
            }
            if !sources.is_empty()
                && super::composite_monitors_into_rgba_canvas(
                    &vbounds,
                    canvas_w,
                    canvas_h,
                    &sources,
                    &mut canvas_rgba,
                )
            {
                let mut encoded_slot: Option<MacEncodedVideoSlot> = None;
                if want_h264 {
                    let bps = shared
                        .bitrate_bps
                        .load(Ordering::Acquire)
                        .clamp(100_000, 100_000_000);
                    let need_new_enc = match &encoder {
                        None => true,
                        Some((_, enc)) => enc.dimensions() != (canvas_w, canvas_h),
                    };
                    if need_new_enc {
                        encoder = kuku_remote::h264_vt::VideoToolboxH264Encoder::new_with_codec(
                            canvas_w, canvas_h, fps, bps, want_hevc,
                        )
                        .ok()
                        .map(|e| (want_hevc, e));
                    }
                    if let Some((_, enc)) = &mut encoder {
                        enc.set_bitrate(bps);
                        enc.set_fps(fps);
                        let req_kf =
                            force_kf || need_new_enc || shared.latest_h264_seq.load(Ordering::Acquire) == 0;
                        if let Ok((annex_b, is_key, ew, eh)) =
                            enc.encode_rgba(&canvas_rgba, canvas_w, canvas_h, req_kf)
                            && !annex_b.is_empty()
                        {
                            let mut hseq = shared
                                .latest_h264_seq
                                .fetch_add(1, Ordering::AcqRel)
                                .wrapping_add(1);
                            if hseq == 0 {
                                hseq = shared
                                    .latest_h264_seq
                                    .fetch_add(1, Ordering::AcqRel)
                                    .wrapping_add(1);
                            }
                            last_encode_at = std::time::Instant::now();
                            encoded_slot = Some(MacEncodedVideoSlot {
                                seq: hseq,
                                width: ew,
                                height: eh,
                                is_key,
                                is_hevc: enc.is_hevc(),
                                data: annex_b,
                            });
                        }
                    }
                }

                let now_ms = now_monotonic_ms();
                let rgba_poll_ms = shared.last_rgba_poll_ms.load(Ordering::Acquire);
                let need_rgba_store = !want_h264
                    || encoded_slot.is_none()
                    || (rgba_poll_ms > 0 && now_ms.saturating_sub(rgba_poll_ms) <= 1_500);
                let mut next_rgba_seq = 0u32;
                if need_rgba_store
                    && (any_dirty || shared.latest_rgba_seq.load(Ordering::Acquire) == 0)
                {
                    next_rgba_seq = shared
                        .latest_rgba_seq
                        .fetch_add(1, Ordering::AcqRel)
                        .wrapping_add(1);
                    if next_rgba_seq == 0 {
                        next_rgba_seq = shared
                            .latest_rgba_seq
                            .fetch_add(1, Ordering::AcqRel)
                            .wrapping_add(1);
                    }
                }

                if (next_rgba_seq != 0 || encoded_slot.is_some())
                    && let Ok(mut g) = shared.mu.lock()
                {
                    if next_rgba_seq != 0 {
                        g.rgba_frame = Some((canvas_w, canvas_h, next_rgba_seq, canvas_rgba.clone()));
                    }
                    if let Some(slot) = encoded_slot {
                        while g.video_ring.len() >= MAC_ALL_COMP_RING_CAP {
                            g.video_ring.pop_front();
                        }
                        g.video_ring.push_back(slot);
                    }
                    shared.cv.notify_all();
                }
            }
        }

        let frame_budget = std::time::Duration::from_micros((1_000_000 / u64::from(fps)).max(6_500));
        let elapsed = tick_started.elapsed();
        if elapsed < frame_budget
            && let Ok(g) = shared.mu.lock()
        {
            let _ = shared.cv.wait_timeout(g, frame_budget - elapsed);
        }
    }
}

fn ensure_mac_all_displays_compositor_started(fps: u32, check_gen: Option<u64>) -> bool {
    use std::sync::atomic::Ordering;
    let mons = list_monitors();
    let active_mons: Vec<DesktopMonitorInfo> = mons
        .into_iter()
        .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID && m.native_id != 0)
        .take(MAC_MAX_CONCURRENT_DISPLAYS)
        .collect();
    if active_mons.len() < 2 {
        return false;
    }

    let comp_fps = fps.clamp(15, 144);
    let mut started_any = false;
    for m in &active_mons {
        if let Some(generation) = check_gen
            && !is_mac_capture_start_generation_current(generation)
        {
            return false;
        }
        let did = m.native_id as u32;
        let rc = unsafe {
            start_macos_capture_checked(did, 1920, 1200, comp_fps, i32::from(m.is_primary))
        };
        if rc == 0 {
            started_any = true;
        }
    }
    if !started_any {
        return false;
    }
    if let Some(generation) = check_gen
        && !is_mac_capture_start_generation_current(generation)
    {
        return false;
    }

    let shared = mac_all_comp();
    shared.stop_requested.store(false, Ordering::Release);
    shared.target_fps.store(comp_fps, Ordering::Release);
    shared.last_poll_ms.store(now_monotonic_ms(), Ordering::Release);

    if !shared.worker_alive.swap(true, Ordering::AcqRel) {
        let worker_shared = std::sync::Arc::clone(shared);
        if std::thread::Builder::new()
            .name("kuku-mac-all-comp".into())
            .spawn(move || run_mac_all_displays_compositor(worker_shared))
            .is_err()
        {
            shared.worker_alive.store(false, Ordering::Release);
            return false;
        }
    } else {
        shared.cv.notify_all();
    }

    // On cold start (`latest_h264_seq == 0 && latest_rgba_seq == 0`), wait up to 75ms for frame #1
    // so `has_native_h264_ring("desktop-all")` and `take_captured_video(0)` succeed on tick #1.
    if shared.latest_h264_seq.load(Ordering::Acquire) == 0
        && shared.latest_rgba_seq.load(Ordering::Acquire) == 0
        && let Ok(mut g) = shared.mu.lock()
    {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(75);
        while g.video_ring.is_empty() && g.rgba_frame.is_none() {
            let now = std::time::Instant::now();
            if now >= deadline {
                break;
            }
            let Ok((ng, _)) = shared.cv.wait_timeout(g, deadline - now) else {
                break;
            };
            g = ng;
        }
    }
    true
}

fn take_mac_all_comp_video(after_seq: u32) -> Option<(bool, u32, u32, u32, bool, Vec<u8>)> {
    use std::sync::atomic::Ordering;
    let shared = mac_all_comp();
    let now_ms = now_monotonic_ms();
    shared.last_poll_ms.store(now_ms, Ordering::Release);
    shared.last_rgba_poll_ms.store(now_ms, Ordering::Release);
    if !shared.worker_alive.load(Ordering::Acquire) && has_screen_capture_permission_fast() {
        let fps = shared.target_fps.load(Ordering::Acquire).clamp(15, 144);
        let _ = schedule_mac_capture_start(
            MacCaptureStartRequest {
                target: MacCaptureTargetKey::AllDisplays,
                fps,
                force_resync: false,
            },
            None,
        );
    }

    let guard = shared.mu.lock().ok()?;
    if guard.video_ring.is_empty() {
        drop(guard);
        if after_seq == 0 {
            shared.force_keyframe.store(true, Ordering::Release);
            shared.cv.notify_all();
        }
        return None;
    }

    let chosen = if after_seq == 0 {
        guard
            .video_ring
            .iter()
            .rev()
            .find(|s| s.is_key && !s.data.is_empty())
            .cloned()
    } else {
        let gap_detected = guard
            .video_ring
            .front()
            .is_some_and(|oldest| (oldest.seq.wrapping_sub(after_seq) as i32) > 1);
        let newer_idr = guard
            .video_ring
            .iter()
            .rev()
            .find(|s| (s.seq.wrapping_sub(after_seq) as i32) > 0 && s.is_key && !s.data.is_empty())
            .cloned();
        if newer_idr.is_some() {
            newer_idr
        } else if gap_detected {
            drop(guard);
            shared.force_keyframe.store(true, Ordering::Release);
            shared.cv.notify_all();
            return None;
        } else {
            guard
                .video_ring
                .iter()
                .find(|s| (s.seq.wrapping_sub(after_seq) as i32) > 0 && !s.data.is_empty())
                .cloned()
        }
    };
    drop(guard);

    let Some(slot) = chosen else {
        if after_seq == 0 {
            shared.force_keyframe.store(true, Ordering::Release);
            shared.cv.notify_all();
        }
        return None;
    };
    Some((
        slot.is_hevc,
        slot.width,
        slot.height,
        slot.seq,
        slot.is_key,
        slot.data,
    ))
}

fn take_mac_all_comp_rgba(since_seq: u32) -> Option<(u32, u32, u32, Vec<u8>)> {
    use std::sync::atomic::Ordering;
    let shared = mac_all_comp();
    let now_ms = now_monotonic_ms();
    shared.last_poll_ms.store(now_ms, Ordering::Release);
    shared.last_rgba_poll_ms.store(now_ms, Ordering::Release);
    if !shared.worker_alive.load(Ordering::Acquire) && has_screen_capture_permission_fast() {
        let fps = shared.target_fps.load(Ordering::Acquire).clamp(15, 144);
        let _ = schedule_mac_capture_start(
            MacCaptureStartRequest {
                target: MacCaptureTargetKey::AllDisplays,
                fps,
                force_resync: false,
            },
            None,
        );
    }
    let guard = shared.mu.lock().ok()?;
    let (w, h, seq, ref rgba) = *guard.rgba_frame.as_ref()?;
    if seq == 0 || seq == since_seq {
        return None;
    }
    Some((w, h, seq, rgba.clone()))
}

pub(super) fn on_cursor_capture_changed(enabled: bool) {
    unsafe { kuku_macos_set_shows_cursor(enabled) };
    if let Some(shared) = MAC_ALL_COMP.get() {
        shared
            .force_keyframe
            .store(true, std::sync::atomic::Ordering::Release);
        shared.cv.notify_all();
    }
}

const MAC_CAPTURE_START_RETRY_COOLDOWN: std::time::Duration =
    std::time::Duration::from_millis(1_500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacCaptureTargetKey {
    SingleDisplay(u32),
    AllDisplays,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MacCaptureStartRequest {
    target: MacCaptureTargetKey,
    fps: u32,
    force_resync: bool,
}

impl MacCaptureStartRequest {
    fn subsumed_by(&self, existing: &Self) -> bool {
        self.target == existing.target
            && self.fps == existing.fps
            && (!self.force_resync || existing.force_resync)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacCaptureInFlight {
    Stop,
    Start {
        generation: u64,
        req: MacCaptureStartRequest,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacCaptureWorkItem {
    Stop,
    Start {
        generation: u64,
        req: MacCaptureStartRequest,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MacCaptureEnqueueOutcome {
    Coalesced,
    CooldownSuppressed,
    QueuedOnRunningWorker,
    SpawnWorker,
}

#[derive(Default)]
struct MacCaptureStartState {
    in_flight: bool,
    active_op: Option<MacCaptureInFlight>,
    pending_stop: bool,
    pending_start: Option<(u64, MacCaptureStartRequest)>,
    last_error: Option<String>,
    last_failed_at: Option<std::time::Instant>,
    last_failed_target: Option<MacCaptureTargetKey>,
    generation: u64,
}

impl MacCaptureStartState {
    fn next_generation(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1).max(1);
        self.generation
    }

    fn request_start(
        &mut self,
        req: MacCaptureStartRequest,
        now: std::time::Instant,
    ) -> MacCaptureEnqueueOutcome {
        if let Some((_, existing)) = self.pending_start
            && req.subsumed_by(&existing)
        {
            return MacCaptureEnqueueOutcome::Coalesced;
        }
        if !self.pending_stop
            && self.pending_start.is_none()
            && let Some(MacCaptureInFlight::Start { req: existing, .. }) = self.active_op
            && req.subsumed_by(&existing)
        {
            return MacCaptureEnqueueOutcome::Coalesced;
        }
        if !req.force_resync
            && let (Some(failed_at), Some(failed_target)) =
                (self.last_failed_at, self.last_failed_target)
            && failed_target == req.target
            && now.saturating_duration_since(failed_at) < MAC_CAPTURE_START_RETRY_COOLDOWN
        {
            return MacCaptureEnqueueOutcome::CooldownSuppressed;
        }

        let generation = self.next_generation();
        // Preserve any `pending_stop` ahead of this start so stop -> start executes strictly FIFO.
        self.pending_start = Some((generation, req));
        if self.in_flight {
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        } else {
            self.in_flight = true;
            MacCaptureEnqueueOutcome::SpawnWorker
        }
    }

    fn request_stop(&mut self) -> MacCaptureEnqueueOutcome {
        let _ = self.next_generation();
        // Fresh disconnect clears retry cooldown so the next reconnect starts immediately.
        self.last_failed_at = None;
        self.last_failed_target = None;
        self.last_error = None;
        let had_pending_start = self.pending_start.take().is_some();
        if !had_pending_start
            && !self.pending_stop
            && matches!(self.active_op, Some(MacCaptureInFlight::Stop))
        {
            return MacCaptureEnqueueOutcome::Coalesced;
        }
        self.pending_stop = true;
        if self.in_flight {
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        } else {
            self.in_flight = true;
            MacCaptureEnqueueOutcome::SpawnWorker
        }
    }

    fn take_next_work(&mut self) -> Option<MacCaptureWorkItem> {
        if self.pending_stop {
            self.pending_stop = false;
            self.active_op = Some(MacCaptureInFlight::Stop);
            return Some(MacCaptureWorkItem::Stop);
        }
        if let Some((generation, req)) = self.pending_start.take() {
            self.active_op = Some(MacCaptureInFlight::Start { generation, req });
            return Some(MacCaptureWorkItem::Start { generation, req });
        }
        self.active_op = None;
        self.in_flight = false;
        None
    }

    fn is_generation_current(&self, generation: u64) -> bool {
        self.generation == generation && !self.pending_stop && self.pending_start.is_none()
    }

    fn has_pending_or_active_stop(&self) -> bool {
        self.pending_stop || matches!(self.active_op, Some(MacCaptureInFlight::Stop))
    }

    fn finish_start_ok(&mut self, generation: u64) {
        if self.is_generation_current(generation) {
            self.last_error = None;
            self.last_failed_at = None;
            self.last_failed_target = None;
        }
    }

    fn finish_start_err(
        &mut self,
        generation: u64,
        target: MacCaptureTargetKey,
        err: String,
        now: std::time::Instant,
    ) {
        if self.is_generation_current(generation) {
            self.last_error = Some(err);
            self.last_failed_at = Some(now);
            self.last_failed_target = Some(target);
        }
    }
}

fn mac_capture_start_state() -> &'static std::sync::Mutex<MacCaptureStartState> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<MacCaptureStartState>> =
        std::sync::OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new(MacCaptureStartState::default()))
}

fn mac_capture_has_pending_stop() -> bool {
    mac_capture_start_state()
        .lock()
        .map(|s| s.has_pending_or_active_stop())
        .unwrap_or(false)
}

fn is_mac_capture_start_generation_current(generation: u64) -> bool {
    mac_capture_start_state()
        .lock()
        .map(|s| s.is_generation_current(generation))
        .unwrap_or(false)
}

fn spawn_mac_capture_lifecycle_worker() {
    if let Err(err) = std::thread::Builder::new()
        .name("kuku-mac-cap-start".into())
        .spawn(run_mac_capture_lifecycle_worker)
    {
        let mut st = mac_capture_start_state()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        st.in_flight = false;
        st.active_op = None;
        st.pending_stop = false;
        st.pending_start = None;
        st.last_error = Some(format!("failed to spawn macOS capture worker: {err}"));
        if let Some(msg) = st.last_error.as_deref() {
            warn_macos_capture_blocked_throttled(msg);
        }
    }
}

fn schedule_mac_capture_start(
    req: MacCaptureStartRequest,
    active_target_override: Option<u64>,
) -> MacCaptureEnqueueOutcome {
    let outcome = {
        let mut st = mac_capture_start_state()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let outcome = st.request_start(req, std::time::Instant::now());
        if let Some(target_code) = active_target_override
            && !matches!(outcome, MacCaptureEnqueueOutcome::CooldownSuppressed)
        {
            set_active_mac_target(target_code);
        }
        outcome
    };
    if matches!(outcome, MacCaptureEnqueueOutcome::SpawnWorker) {
        spawn_mac_capture_lifecycle_worker();
    }
    outcome
}

fn schedule_mac_capture_stop() {
    let outcome = {
        let mut st = mac_capture_start_state()
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        set_active_mac_target(0);
        st.request_stop()
    };
    if matches!(outcome, MacCaptureEnqueueOutcome::SpawnWorker) {
        spawn_mac_capture_lifecycle_worker();
    }
}

fn run_mac_capture_lifecycle_worker() {
    struct WorkerPanicResetGuard {
        completed: bool,
    }
    impl Drop for WorkerPanicResetGuard {
        fn drop(&mut self) {
            if !self.completed {
                let mut st = mac_capture_start_state()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                st.in_flight = false;
                st.active_op = None;
            }
        }
    }
    let mut guard = WorkerPanicResetGuard { completed: false };

    loop {
        let next = {
            let mut st = mac_capture_start_state()
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let item = st.take_next_work();
            if matches!(item, Some(MacCaptureWorkItem::Stop)) && st.pending_start.is_none() {
                set_active_mac_target(0);
            }
            item
        };
        let Some(work) = next else {
            guard.completed = true;
            return;
        };
        match work {
            MacCaptureWorkItem::Stop => {
                unsafe { kuku_macos_capture_stop() };
            }
            MacCaptureWorkItem::Start { generation, req } => {
                let res = execute_mac_capture_start_off_tokio(generation, req);
                let warn_msg = {
                    let mut st = mac_capture_start_state()
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    match res {
                        Ok(()) => {
                            st.finish_start_ok(generation);
                            None
                        }
                        Err(err) => {
                            st.finish_start_err(
                                generation,
                                req.target,
                                err,
                                std::time::Instant::now(),
                            );
                            st.last_error.clone()
                        }
                    }
                };
                if let Some(msg) = warn_msg {
                    warn_macos_capture_blocked_throttled(&msg);
                }
            }
        }
    }
}

fn execute_mac_capture_start_off_tokio(
    generation: u64,
    req: MacCaptureStartRequest,
) -> Result<(), String> {
    use std::sync::atomic::Ordering;
    if !is_mac_capture_start_generation_current(generation) {
        return Ok(());
    }
    if !has_screen_capture_permission_fast() {
        request_screen_capture_tcc_once();
        return Err("macOS screen capture permission not granted".to_owned());
    }
    unsafe { kuku_macos_set_shows_cursor(super::is_cursor_capture_enabled()) };

    match req.target {
        MacCaptureTargetKey::AllDisplays => {
            let _ = ensure_displays_awake_for_capture(0);
            if !is_mac_capture_start_generation_current(generation) {
                return Ok(());
            }
            if ensure_mac_all_displays_compositor_started(req.fps, Some(generation)) {
                let st = mac_capture_start_state()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if st.is_generation_current(generation) {
                    set_active_mac_target(MAC_TARGET_ALL_DISPLAYS);
                }
                return Ok(());
            }
            if !is_mac_capture_start_generation_current(generation) {
                return Ok(());
            }
            let mons = list_monitors();
            if let Some(first) = mons
                .iter()
                .find(|m| m.id != super::ALL_MONITORS_TARGET_ID && m.native_id != 0)
            {
                let did = ensure_displays_awake_for_capture(first.native_id as u32);
                if did == 0 {
                    return Err("macOS all-displays fallback found no active display".to_owned());
                }
                {
                    let st = mac_capture_start_state()
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if !st.is_generation_current(generation) {
                        return Ok(());
                    }
                    set_active_mac_target(u64::from(did));
                }
                LAST_CAPTURE_SPEC.store(
                    (u64::from(did) << 32) | u64::from(req.fps),
                    Ordering::Release,
                );
                let rc = unsafe { start_macos_capture_checked(did, 1920, 1200, req.fps, 1) };
                if rc == 0 {
                    return Ok(());
                }
                return Err(format!(
                    "macOS all-displays fallback capture start failed (display_id={did}, rc={rc})"
                ));
            }
            Err("macOS all-displays capture start found no available monitors".to_owned())
        }
        MacCaptureTargetKey::SingleDisplay(initial_did) => {
            let did = ensure_displays_awake_for_capture(initial_did);
            if did == 0 {
                return Err("macOS capture start found no active display".to_owned());
            }
            {
                let st = mac_capture_start_state()
                    .lock()
                    .unwrap_or_else(|p| p.into_inner());
                if !st.is_generation_current(generation) {
                    return Ok(());
                }
                set_active_mac_target(u64::from(did));
            }
            LAST_CAPTURE_SPEC.store(
                (u64::from(did) << 32) | u64::from(req.fps),
                Ordering::Release,
            );
            if !req.force_resync && unsafe { kuku_macos_capture_is_active_for_display(did) != 0 } {
                unsafe { kuku_macos_capture_request_h264_keyframe_for_display(did) };
                return Ok(());
            }
            let rc = unsafe { start_macos_capture_checked(did, 1920, 1200, req.fps, 1) };
            if rc == 0 {
                Ok(())
            } else {
                Err(format!(
                    "macOS screen capture start failed (display_id={did}, rc={rc})"
                ))
            }
        }
    }
}

fn ensure_capture_alive_if_permitted() {
    if cfg!(test) {
        return;
    }
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        if mac_all_comp()
            .worker_alive
            .load(std::sync::atomic::Ordering::Acquire)
            && !mac_capture_has_pending_stop()
        {
            return;
        }
        if !has_screen_capture_permission_fast() {
            return;
        }
        unsafe {
            kuku_macos_set_shows_cursor(super::is_cursor_capture_enabled());
        }
        let fps = mac_all_comp()
            .target_fps
            .load(std::sync::atomic::Ordering::Acquire)
            .clamp(15, 144);
        let _ = schedule_mac_capture_start(
            MacCaptureStartRequest {
                target: MacCaptureTargetKey::AllDisplays,
                fps,
                force_resync: false,
            },
            None,
        );
        return;
    }
    unsafe {
        let target_did = active_target as u32;
        if target_did != 0 {
            if (kuku_macos_capture_is_active_for_display(target_did) != 0
                && !mac_capture_has_pending_stop())
                || !has_screen_capture_permission_fast()
            {
                return;
            }
            kuku_macos_set_shows_cursor(super::is_cursor_capture_enabled());
            let packed = LAST_CAPTURE_SPEC.load(std::sync::atomic::Ordering::Acquire);
            let fps = if packed != 0 {
                ((packed & 0xFFFF_FFFF) as u32).clamp(30, 144)
            } else {
                60
            };
            let _ = schedule_mac_capture_start(
                MacCaptureStartRequest {
                    target: MacCaptureTargetKey::SingleDisplay(target_did),
                    fps,
                    force_resync: false,
                },
                None,
            );
            return;
        }
        if (kuku_macos_capture_is_active() != 0 && !mac_capture_has_pending_stop())
            || !has_screen_capture_permission_fast()
        {
            return;
        }
        kuku_macos_set_shows_cursor(super::is_cursor_capture_enabled());
        let packed = LAST_CAPTURE_SPEC.load(std::sync::atomic::Ordering::Acquire);
        let (did, fps) = if packed != 0 {
            let d = (packed >> 32) as u32;
            let f = (packed & 0xFFFF_FFFF) as u32;
            (
                if d != 0 { d } else { CGMainDisplayID() },
                f.clamp(30, 144),
            )
        } else {
            (CGMainDisplayID(), 60)
        };
        if did != 0 {
            let _ = schedule_mac_capture_start(
                MacCaptureStartRequest {
                    target: MacCaptureTargetKey::SingleDisplay(did),
                    fps,
                    force_resync: false,
                },
                None,
            );
        }
    }
}

fn ensure_displays_awake_for_capture(preferred_did: u32) -> u32 {
    let mut ids = [0u32; 16];
    let mut count = 0u32;
    let st = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    let active_probes: Vec<MacDisplayHealthProbe> = if st == 0 && count > 0 {
        ids.iter()
            .take(count as usize)
            .map(|&d| probe_macos_display_health(d))
            .collect()
    } else {
        Vec::new()
    };
    let preferred_unusable = preferred_did != 0
        && active_probes
            .iter()
            .find(|p| p.display_id == preferred_did)
            .is_some_and(|&p| is_macos_unusable_for_resolution_control(p));
    let all_unusable = !active_probes.is_empty()
        && active_probes
            .iter()
            .all(|&p| is_macos_unusable_for_resolution_control(p));
    let needs_wake = st != 0
        || count == 0
        || (preferred_did != 0 && unsafe { CGDisplayIsAsleep(preferred_did) != 0 })
        || preferred_unusable
        || all_unusable;
    if !needs_wake {
        return if preferred_did != 0 {
            preferred_did
        } else {
            let main_id = unsafe { CGMainDisplayID() };
            if main_id != 0 { main_id } else { ids[0] }
        };
    }

    unsafe {
        let _ = kuku_macos_wake_display();
    }
    for iter in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(50));
        if iter == 10 || iter == 20 {
            unsafe {
                let _ = kuku_macos_wake_display();
            }
        }
        count = 0;
        let ast = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
        let target_awake = preferred_did == 0 || unsafe { CGDisplayIsAsleep(preferred_did) == 0 };
        if ast == 0 && count > 0 && target_awake {
            break;
        }
    }
    invalidate_monitor_topology_cache();

    count = 0;
    let final_st = unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) };
    if final_st == 0 && count > 0 {
        let active_slice = &ids[..count as usize];
        let final_probes: Vec<MacDisplayHealthProbe> = active_slice
            .iter()
            .map(|&d| probe_macos_display_health(d))
            .collect();
        let is_usable = |did: u32| -> bool {
            final_probes
                .iter()
                .find(|p| p.display_id == did)
                .is_some_and(|&p| !is_macos_unusable_for_resolution_control(p))
        };
        if preferred_did != 0 && active_slice.contains(&preferred_did) && is_usable(preferred_did) {
            return preferred_did;
        }
        let main_id = unsafe { CGMainDisplayID() };
        if main_id != 0 && active_slice.contains(&main_id) && is_usable(main_id) {
            return main_id;
        }
        if let Some(usable) = final_probes
            .iter()
            .find(|&&p| !is_macos_unusable_for_resolution_control(p))
        {
            return usable.display_id;
        }
    }

    // Fall back to headless virtual display if no usable awake display exists (either 0 active
    // displays, all asleep, or only synthetic single-mode 1920x1080 headless fallback).
    if ensure_headless_virtual_display_inner(true) {
        let auto_did = MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire);
        if auto_did != 0 {
            return auto_did;
        }
        count = 0;
        if unsafe { CGGetActiveDisplayList(ids.len() as u32, ids.as_mut_ptr(), &mut count) } == 0
            && count > 0
        {
            return ids[0];
        }
    }
    if final_st == 0 && count > 0 {
        return ids[0];
    }
    if preferred_did != 0 {
        preferred_did
    } else {
        unsafe { CGMainDisplayID() }
    }
}

pub fn ensure_capture_started(monitor: &DesktopMonitorInfo, fps: u32) -> bool {
    use std::sync::atomic::Ordering;
    if cfg!(test) {
        return false;
    }
    // Keep TCC Screen Recording permission check strictly synchronous so missing-permission errors
    // surface immediately without spawning background work.
    if !has_screen_capture_permission_fast() {
        request_screen_capture_tcc_once();
        return false;
    }
    unsafe { kuku_macos_set_shows_cursor(super::is_cursor_capture_enabled()) };
    let desired_fps = fps.max(monitor.refresh_rate.clamp(30, 144)).clamp(30, 144);
    if monitor.id == super::ALL_MONITORS_TARGET_ID {
        if current_active_mac_target() == MAC_TARGET_ALL_DISPLAYS
            && mac_all_comp().worker_alive.load(Ordering::Acquire)
            && !mac_capture_has_pending_stop()
        {
            let shared = mac_all_comp();
            shared.target_fps.store(desired_fps, Ordering::Release);
            shared.cv.notify_all();
            return true;
        }
        let outcome = schedule_mac_capture_start(
            MacCaptureStartRequest {
                target: MacCaptureTargetKey::AllDisplays,
                fps: desired_fps,
                force_resync: false,
            },
            Some(MAC_TARGET_ALL_DISPLAYS),
        );
        return !matches!(outcome, MacCaptureEnqueueOutcome::CooldownSuppressed);
    }

    let initial_did = if monitor.native_id != 0 {
        monitor.native_id as u32
    } else {
        unsafe { CGMainDisplayID() }
    };
    if initial_did == 0 {
        return false;
    }
    let (eff_w, eff_h) = monitor.effective_pixel_resolution();
    let packed_dims = (u64::from(eff_w) << 32) | u64::from(eff_h);
    let prev_dims = LAST_CAPTURE_DIMS.load(Ordering::Acquire);
    let prev_dims_did = LAST_CAPTURE_DIMS_DID.load(Ordering::Acquire);
    let dims_changed =
        prev_dims != 0 && prev_dims_did == initial_did && prev_dims != packed_dims;

    let already_active = unsafe { kuku_macos_capture_is_active_for_display(initial_did) != 0 };
    if already_active && !dims_changed && !mac_capture_has_pending_stop() {
        let switched_display = current_active_mac_target() != u64::from(initial_did);
        set_active_mac_target(u64::from(initial_did));
        LAST_CAPTURE_SPEC.store(
            (u64::from(initial_did) << 32) | u64::from(desired_fps),
            Ordering::Release,
        );
        LAST_CAPTURE_DIMS.store(packed_dims, Ordering::Release);
        LAST_CAPTURE_DIMS_DID.store(initial_did, Ordering::Release);
        if switched_display {
            unsafe { kuku_macos_capture_request_h264_keyframe_for_display(initial_did) };
        }
        return true;
    }

    LAST_CAPTURE_SPEC.store(
        (u64::from(initial_did) << 32) | u64::from(desired_fps),
        Ordering::Release,
    );
    LAST_CAPTURE_DIMS.store(packed_dims, Ordering::Release);
    LAST_CAPTURE_DIMS_DID.store(initial_did, Ordering::Release);
    let outcome = schedule_mac_capture_start(
        MacCaptureStartRequest {
            target: MacCaptureTargetKey::SingleDisplay(initial_did),
            fps: desired_fps,
            force_resync: already_active && dims_changed,
        },
        Some(u64::from(initial_did)),
    );
    !matches!(outcome, MacCaptureEnqueueOutcome::CooldownSuppressed)
}

pub fn stop_capture() {
    use std::sync::atomic::Ordering;
    LAST_CAPTURE_DIMS.store(0, Ordering::Release);
    LAST_CAPTURE_DIMS_DID.store(0, Ordering::Release);
    if let Some(shared) = MAC_ALL_COMP.get() {
        shared.stop_requested.store(true, Ordering::Release);
        shared.latest_rgba_seq.store(0, Ordering::Release);
        shared.latest_h264_seq.store(0, Ordering::Release);
        if let Ok(mut g) = shared.mu.lock() {
            g.rgba_frame = None;
            g.video_ring.clear();
        }
        shared.cv.notify_all();
    }
    if let Some(audio_lock) = MAC_AUDIO_STATE.get()
        && let Ok(mut st) = audio_lock.lock()
    {
        st.ring.clear();
        st.last_raw_seq = 0;
        st.last_push_ms = 0;
        st.diag.logged_first_sample = false;
        st.diag.last_stage = 0;
        st.diag.last_poll_ms = 0;
    }
    if cfg!(test) {
        set_active_mac_target(0);
        return;
    }
    schedule_mac_capture_stop();
}

pub fn take_user_stopped_capture() -> bool {
    unsafe { kuku_macos_capture_take_user_stopped() != 0 }
}

pub fn has_any_active_capture_stream() -> bool {
    unsafe { kuku_macos_capture_has_any_stream() != 0 }
}

pub fn set_h264_mode(enabled: bool) {
    use std::sync::atomic::Ordering;
    let shared = mac_all_comp();
    let prev = shared.prefer_h264.swap(enabled, Ordering::AcqRel);
    if prev != enabled {
        shared.force_keyframe.store(true, Ordering::Release);
        if !enabled {
            shared.latest_h264_seq.store(0, Ordering::Release);
            if let Ok(mut g) = shared.mu.lock() {
                g.video_ring.clear();
            }
        }
        shared.cv.notify_all();
    }
    unsafe { kuku_macos_capture_set_h264_mode(i32::from(enabled)) };
}

pub fn set_hevc_mode(enabled: bool) {
    use std::sync::atomic::Ordering;
    let shared = mac_all_comp();
    let prev = shared.prefer_hevc.swap(enabled, Ordering::AcqRel);
    if prev != enabled {
        shared.force_keyframe.store(true, Ordering::Release);
        shared.latest_h264_seq.store(0, Ordering::Release);
        if let Ok(mut g) = shared.mu.lock() {
            g.video_ring.clear();
        }
        shared.cv.notify_all();
    }
    unsafe { kuku_macos_capture_set_hevc_mode(i32::from(enabled)) };
}

pub fn set_h264_bitrate(bitrate_bps: u32) {
    mac_all_comp().bitrate_bps.store(
        bitrate_bps.clamp(100_000, 100_000_000),
        std::sync::atomic::Ordering::Release,
    );
    unsafe { kuku_macos_capture_set_h264_bitrate(bitrate_bps) };
}

pub fn set_h264_quality_bounds(ratio: f32, qp_min: u8, qp_max: u8) {
    unsafe { kuku_macos_capture_set_quality_bounds(ratio, qp_min, qp_max) };
}

pub fn set_max_height(max_h: u32) {
    use std::sync::atomic::Ordering;
    let norm = if max_h > 0 && max_h < 720 { 720 } else { max_h };
    let shared = mac_all_comp();
    if shared.max_short_edge.swap(norm, Ordering::AcqRel) != norm {
        shared.force_keyframe.store(true, Ordering::Release);
        shared.cv.notify_all();
    }
    unsafe { kuku_macos_capture_set_max_height(max_h) };
}

pub fn set_capture_fps(fps: u32) {
    let shared = mac_all_comp();
    shared
        .target_fps
        .store(fps.clamp(15, 144), std::sync::atomic::Ordering::Release);
    shared.cv.notify_all();
    unsafe { kuku_macos_capture_set_fps(fps) };
}

pub fn request_h264_keyframe() {
    ensure_capture_alive_if_permitted();
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        let shared = mac_all_comp();
        shared
            .force_keyframe
            .store(true, std::sync::atomic::Ordering::Release);
        shared.cv.notify_all();
        return;
    }
    let did = active_target as u32;
    if did != 0 {
        unsafe { kuku_macos_capture_request_h264_keyframe_for_display(did) };
    } else {
        unsafe { kuku_macos_capture_request_h264_keyframe() };
    }
}

pub fn wake_capture(wake_fps: u32) {
    if let Some(shared) = MAC_ALL_COMP.get() {
        let cur = shared.target_fps.load(std::sync::atomic::Ordering::Acquire);
        let next = wake_fps.clamp(15, 144);
        if next > cur {
            shared
                .target_fps
                .store(next, std::sync::atomic::Ordering::Release);
        }
        shared.cv.notify_all();
    }
    unsafe { kuku_macos_capture_wake(wake_fps) };
}

#[allow(clippy::type_complexity)]
pub fn take_captured_video_with_dirty(
    after_seq: u32,
) -> Option<(bool, u32, u32, u32, bool, Vec<u8>, Option<(u8, Vec<u8>)>)> {
    ensure_capture_alive_if_permitted();
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        return take_mac_all_comp_video(after_seq)
            .map(|(hevc, w, h, seq, key, data)| (hevc, w, h, seq, key, data, None));
    }
    let did = active_target as u32;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut seq = 0u32;
    let mut is_key = 0u8;
    let mut is_hevc = 0u8;
    let mut len_out: usize = 0;
    let mut dirty_cols = 0u8;
    let mut dirty_buf = [0u8; 1024];
    let mut dirty_len = 0usize;
    let mut data: Vec<u8> = Vec::with_capacity(64 * 1024);
    let mut rc = unsafe {
        kuku_macos_capture_take_video_into_for_display(
            did,
            after_seq,
            data.as_mut_ptr(),
            data.capacity(),
            &mut w,
            &mut h,
            &mut seq,
            &mut is_key,
            &mut is_hevc,
            &mut len_out,
            &mut dirty_cols,
            dirty_buf.as_mut_ptr(),
            dirty_buf.len(),
            &mut dirty_len,
        )
    };
    if rc == 2 && len_out > 0 && len_out <= 32 * 1024 * 1024 {
        data.reserve(len_out);
        rc = unsafe {
            kuku_macos_capture_take_video_into_for_display(
                did,
                after_seq,
                data.as_mut_ptr(),
                data.capacity(),
                &mut w,
                &mut h,
                &mut seq,
                &mut is_key,
                &mut is_hevc,
                &mut len_out,
                &mut dirty_cols,
                dirty_buf.as_mut_ptr(),
                dirty_buf.len(),
                &mut dirty_len,
            )
        };
    }
    if rc != 1 || len_out == 0 || len_out > data.capacity() {
        return None;
    }
    unsafe { data.set_len(len_out) };
    let dirty_opt = if dirty_cols > 0 && dirty_len > 0 && dirty_len <= dirty_buf.len() {
        Some((dirty_cols, dirty_buf[..dirty_len].to_vec()))
    } else {
        None
    };
    Some((is_hevc != 0, w, h, seq, is_key != 0, data, dirty_opt))
}

pub fn take_captured_video(after_seq: u32) -> Option<(bool, u32, u32, u32, bool, Vec<u8>)> {
    take_captured_video_with_dirty(after_seq)
        .map(|(hevc, w, h, seq, key, data, _)| (hevc, w, h, seq, key, data))
}

#[derive(Default)]
struct MacAudioDiagTracker {
    last_poll_ms: u64,
    last_drop_log_ms: u64,
    last_stage: u32,
    last_code: i32,
    last_domain: String,
    last_route_rebinds: u32,
    last_stall_rebinds: u32,
    last_early_drops: u64,
    logged_first_sample: bool,
    initialized: bool,
}

fn mac_audio_stage_label(stage: u32) -> &'static str {
    match stage {
        0 => "idle",
        1 => "starting",
        2 => "started",
        3 => "streaming",
        4 => "error",
        5 => "tcc_denied",
        6 => "user_stopped",
        7 => "route_rebind",
        8 => "stall_rebind",
        9 => "preflight_blocked",
        10 => "reaped_idle",
        _ => "unknown",
    }
}

fn mac_audio_drop_reason_label(reason: u32) -> &'static str {
    match reason {
        0 => "none",
        1 => "no_format",
        2 => "bad_asbd",
        3 => "zero_frames",
        4 => "bad_bits",
        5 => "size_query",
        6 => "alloc",
        7 => "get_abl",
        8 => "zero_stride",
        9 => "zero_total_frames",
        10 => "invalid_sample_buffer",
        11 => "inactive_stream",
        _ => "unknown",
    }
}

fn mac_audio_diag_domain_str(domain: &[u8; 64]) -> String {
    let len = domain.iter().position(|&b| b == 0).unwrap_or(domain.len());
    String::from_utf8_lossy(&domain[..len]).into_owned()
}

fn poll_and_record_mac_audio_diag(tracker: &mut MacAudioDiagTracker, now_ms: u64) {
    if cfg!(test) {
        return;
    }
    if tracker.initialized && now_ms.saturating_sub(tracker.last_poll_ms) < 250 {
        return;
    }
    tracker.last_poll_ms = now_ms;
    let mut diag = MacAudioDiagSnapshot::default();
    unsafe { kuku_macos_capture_get_audio_diag(&mut diag) };
    let domain = mac_audio_diag_domain_str(&diag.domain);
    let stage_name = mac_audio_stage_label(diag.stage);

    if diag.route_rebinds > tracker.last_route_rebinds {
        tracker.last_route_rebinds = diag.route_rebinds;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "audio.macos",
            &format!(
                "default output device route changed; rebinding dedicated SCStream audio (route_rebinds={} display={} callbacks_rx={} frames_pushed={})",
                diag.route_rebinds, diag.bound_display_id, diag.callbacks_rx, diag.frames_pushed
            ),
        );
    }

    if diag.stall_rebinds > tracker.last_stall_rebinds {
        tracker.last_stall_rebinds = diag.stall_rebinds;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "audio.macos",
            &format!(
                "0 audio callbacks >3s while polled; triggered stall rebind (stall_rebinds={} display={} callbacks_rx={} early_drops={})",
                diag.stall_rebinds, diag.bound_display_id, diag.callbacks_rx, diag.early_drops
            ),
        );
    }

    if !tracker.logged_first_sample && diag.frames_pushed > 0 {
        tracker.logged_first_sample = true;
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Info,
            "audio.macos",
            &format!(
                "system audio streaming active (rate={}Hz ch={} bits={} flags=0x{:x} callbacks_rx={} frames_pushed={} early_drops={} display={})",
                diag.sample_rate,
                diag.channels,
                diag.bits,
                diag.flags,
                diag.callbacks_rx,
                diag.frames_pushed,
                diag.early_drops,
                diag.bound_display_id
            ),
        );
    }

    let state_changed = !tracker.initialized
        || diag.stage != tracker.last_stage
        || diag.code != tracker.last_code
        || domain != tracker.last_domain;
    if state_changed {
        let is_warn = matches!(diag.stage, 4 | 5 | 6 | 9);
        let should_log = is_warn
            || matches!(diag.stage, 2 | 3 | 10)
            || (tracker.initialized && diag.stage == 0 && tracker.last_stage != 0);
        if should_log {
            let level = if is_warn {
                kuku_proto::DiagLevel::Warn
            } else {
                kuku_proto::DiagLevel::Info
            };
            let dom_display = if domain.is_empty() {
                "-"
            } else {
                domain.as_str()
            };
            kuku_proto::record_diag(
                level,
                "audio.macos",
                &format!(
                    "stage={stage_name} domain={dom_display} code={} display={} callbacks_rx={} frames_pushed={} early_drops={} rate={} ch={} bits={} flags=0x{:x}",
                    diag.code,
                    diag.bound_display_id,
                    diag.callbacks_rx,
                    diag.frames_pushed,
                    diag.early_drops,
                    diag.sample_rate,
                    diag.channels,
                    diag.bits,
                    diag.flags
                ),
            );
        }
        tracker.last_stage = diag.stage;
        tracker.last_code = diag.code;
        tracker.last_domain = domain;
    }

    if diag.early_drops > tracker.last_early_drops
        && now_ms.saturating_sub(tracker.last_drop_log_ms) >= 5_000
    {
        let delta = diag.early_drops.saturating_sub(tracker.last_early_drops);
        tracker.last_early_drops = diag.early_drops;
        tracker.last_drop_log_ms = now_ms;
        let drop_reason = mac_audio_drop_reason_label(diag.last_drop_reason);
        kuku_proto::record_diag(
            kuku_proto::DiagLevel::Warn,
            "audio.macos",
            &format!(
                "early audio drops detected (+{delta}, total={}, callbacks_rx={}, frames_pushed={}, rate={}Hz, ch={}, bits={}, flags=0x{:x}, last_drop_reason={drop_reason}, last_drop_status={})",
                diag.early_drops,
                diag.callbacks_rx,
                diag.frames_pushed,
                diag.sample_rate,
                diag.channels,
                diag.bits,
                diag.flags,
                diag.last_drop_status
            ),
        );
    }

    tracker.initialized = true;
}

struct MacEncodedAudioState {
    last_raw_seq: u32,
    last_push_ms: u64,
    encoder: kuku_proto::ImaAdpcmStereoEncoder,
    ring: std::collections::VecDeque<(u32, std::sync::Arc<Vec<u8>>)>,
    diag: MacAudioDiagTracker,
}

static MAC_AUDIO_STATE: std::sync::OnceLock<std::sync::Mutex<MacEncodedAudioState>> =
    std::sync::OnceLock::new();

pub fn take_captured_audio(after_seq: u32) -> Option<(u32, std::sync::Arc<Vec<u8>>)> {
    let lock = MAC_AUDIO_STATE.get_or_init(|| {
        std::sync::Mutex::new(MacEncodedAudioState {
            last_raw_seq: 0,
            last_push_ms: 0,
            encoder: kuku_proto::ImaAdpcmStereoEncoder::new(24_000),
            ring: std::collections::VecDeque::with_capacity(32),
            diag: MacAudioDiagTracker::default(),
        })
    });
    let mut st = lock.lock().ok()?;
    let now_ms = now_monotonic_ms();
    let mut pcm = [0i16; 960];
    for _ in 0..8 {
        let mut raw_seq = 0u32;
        let ok = unsafe {
            kuku_macos_capture_take_audio_pcm24k(
                st.last_raw_seq,
                &mut raw_seq,
                pcm.as_mut_ptr(),
            )
        };
        if ok != 1 || raw_seq == 0 {
            break;
        }
        st.last_raw_seq = raw_seq;
        if let Some(pkt) = st.encoder.encode_frame(&pcm) {
            let enc_seq = u32::from_le_bytes([pkt[8], pkt[9], pkt[10], pkt[11]]);
            st.last_push_ms = now_ms;
            while st.ring.len() >= 28 {
                st.ring.pop_front();
            }
            st.ring.push_back((enc_seq, std::sync::Arc::new(pkt)));
        }
    }
    poll_and_record_mac_audio_diag(&mut st.diag, now_ms);
    if st.ring.is_empty() {
        return None;
    }
    if after_seq == 0 {
        if st.last_push_ms > 0 && now_ms.saturating_sub(st.last_push_ms) > 500 {
            st.ring.clear();
            return None;
        }
        return st.ring.back().cloned();
    }
    st.ring
        .iter()
        .find(|(s, _)| s.wrapping_sub(after_seq) < 0x8000_0000 && *s != after_seq)
        .cloned()
}

pub fn take_captured_h264(after_seq: u32) -> Option<(u32, u32, u32, bool, Vec<u8>)> {
    take_captured_video(after_seq).map(|(_, w, h, seq, is_key, data)| (w, h, seq, is_key, data))
}

pub fn latest_capture_seq() -> u32 {
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        let shared = mac_all_comp();
        shared
            .last_poll_ms
            .store(now_monotonic_ms(), std::sync::atomic::Ordering::Release);
        return shared
            .latest_rgba_seq
            .load(std::sync::atomic::Ordering::Acquire);
    }
    unsafe { kuku_macos_capture_latest_seq_for_display(active_target as u32) }
}

pub fn latest_h264_seq() -> u32 {
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        let shared = mac_all_comp();
        shared
            .last_poll_ms
            .store(now_monotonic_ms(), std::sync::atomic::Ordering::Release);
        return shared
            .latest_h264_seq
            .load(std::sync::atomic::Ordering::Acquire);
    }
    unsafe { kuku_macos_capture_latest_h264_seq_for_display(active_target as u32) }
}

pub fn take_captured_rgba(since_seq: u32) -> Option<(u32, u32, u32, Vec<u8>)> {
    ensure_capture_alive_if_permitted();
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        return take_mac_all_comp_rgba(since_seq);
    }
    let did = active_target as u32;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut seq = 0u32;
    let mut ptr_out: *mut u8 = ptr::null_mut();
    let mut len_out: usize = 0;
    let ok = unsafe {
        kuku_macos_capture_take_rgba_for_display(
            did,
            since_seq,
            &mut w,
            &mut h,
            &mut seq,
            &mut ptr_out,
            &mut len_out,
        )
    };
    if ok != 1 || ptr_out.is_null() || len_out == 0 {
        return None;
    }
    let data = unsafe { std::slice::from_raw_parts(ptr_out, len_out).to_vec() };
    unsafe { kuku_macos_free_buffer(ptr_out) };
    Some((w, h, seq, data))
}

/// One-shot lazy RGBA peek for KuKu-GFX idle sharpening on macOS without extending
/// `_rgbaSubscriberUntilNs` (so 60–144Hz motion frames remain zero-copy VideoToolbox).
pub fn peek_lazy_idle_rgba(since_h264_seq: u32) -> Option<(u32, u32, u32, Vec<u8>)> {
    ensure_capture_alive_if_permitted();
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        return take_mac_all_comp_rgba(since_h264_seq);
    }
    let did = active_target as u32;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut seq = 0u32;
    let mut ptr_out: *mut u8 = ptr::null_mut();
    let mut len_out: usize = 0;
    let ok = unsafe {
        kuku_macos_capture_peek_lazy_rgba_for_display(
            did,
            since_h264_seq,
            &mut w,
            &mut h,
            &mut seq,
            &mut ptr_out,
            &mut len_out,
        )
    };
    if ok != 1 || ptr_out.is_null() || len_out == 0 {
        return None;
    }
    let data = unsafe { std::slice::from_raw_parts(ptr_out, len_out).to_vec() };
    unsafe { kuku_macos_free_buffer(ptr_out) };
    Some((w, h, seq, data))
}

/// Zero-`malloc` one-shot lazy RGBA peek writing directly into `dst` (resized once if needed).
/// NEVER extends `_rgbaSubscriberUntilNs`, so 60–144Hz motion stays 100% zero-copy VideoToolbox.
pub fn peek_lazy_idle_rgba_into(
    since_h264_seq: u32,
    dst: &mut Vec<u8>,
) -> Option<(u32, u32, u32)> {
    ensure_capture_alive_if_permitted();
    let active_target = current_active_mac_target();
    if active_target == MAC_TARGET_ALL_DISPLAYS {
        let (w, h, seq, data) = take_mac_all_comp_rgba(since_h264_seq)?;
        *dst = data;
        return Some((w, h, seq));
    }
    let did = active_target as u32;
    let mut w = 0u32;
    let mut h = 0u32;
    let mut seq = 0u32;
    let mut needed: usize = 0;
    for _ in 0..2 {
        let rc = unsafe {
            kuku_macos_capture_copy_lazy_rgba_into_for_display(
                did,
                since_h264_seq,
                &mut w,
                &mut h,
                &mut seq,
                if dst.capacity() > 0 {
                    dst.as_mut_ptr()
                } else {
                    ptr::null_mut()
                },
                dst.capacity(),
                &mut needed,
            )
        };
        if rc == 1 {
            if needed == 0 || needed > dst.capacity() {
                return None;
            }
            unsafe { dst.set_len(needed) };
            return Some((w, h, seq));
        } else if rc == 2 && needed > 0 {
            dst.clear();
            dst.reserve(needed);
        } else {
            return None;
        }
    }
    None
}

fn now_monotonic_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Maps KRP `WHEEL_PHASE_*` & `WHEEL_MOMENTUM_*` nibbles from `WheelScroll::phase_flags` into
/// Quartz `(CGScrollPhase, CGMomentumScrollPhase)` values for `kCGScrollWheelEventScrollPhase (99)`
/// and `kCGScrollWheelEventMomentumPhase (123)`.
fn decode_macos_cg_wheel_phases(phase_flags: u8) -> (i64, i64) {
    let (sp, mp) = kuku_proto::unpack_wheel_phase_flags(phase_flags);
    let cg_scroll_phase = match sp {
        kuku_proto::WHEEL_PHASE_BEGAN => 1,
        kuku_proto::WHEEL_PHASE_CHANGED => 2,
        kuku_proto::WHEEL_PHASE_ENDED => 4,
        kuku_proto::WHEEL_PHASE_CANCELLED => 8,
        kuku_proto::WHEEL_PHASE_MAY_BEGIN => 128,
        _ => 0,
    };
    let cg_momentum_phase = match mp {
        kuku_proto::WHEEL_MOMENTUM_BEGIN => 1,
        kuku_proto::WHEEL_MOMENTUM_CONTINUE => 2,
        kuku_proto::WHEEL_MOMENTUM_END => 3,
        _ => 0,
    };
    (cg_scroll_phase, cg_momentum_phase)
}

/// Returns the CoreGraphics event tap for synthetic remote scroll wheel events.
/// Uses `kCGSessionEventTap` (1) instead of `kCGHIDEventTap` (0) so HID-level scroll
/// smoothers/interceptors (`Mos`, `LinearMouse`, `SmoothScroll`) do not intercept and
/// swallow already-quantized remote scroll events.
const fn macos_scroll_wheel_event_tap() -> u32 {
    K_CG_SESSION_EVENT_TAP
}

/// Computes a non-zero signed line delta for `kCGScrollWheelEventDeltaAxis1/2` when posting
/// non-continuous (`is_continuous == false`) scroll events:
/// - `K_CG_SCROLL_UNIT_LINE`: `raw_delta` is already expressed in lines.
/// - `K_CG_SCROLL_UNIT_PIXEL`: CoreGraphics truncates `raw_delta / 10` toward zero, which turns
///   micro-deltas (`|raw_delta| < 10`, e.g. Mos/SmoothScroll or small unphased deltas) into `0`.
///   Round `raw_delta / 10.0` and clamp any non-zero input to at least `±1`.
fn compute_macos_discrete_scroll_line_delta(unit: u32, raw_delta: i32) -> i64 {
    if raw_delta == 0 {
        return 0;
    }
    if unit == K_CG_SCROLL_UNIT_LINE {
        return i64::from(raw_delta);
    }
    let lines = (f64::from(raw_delta) / 10.0).round() as i64;
    if lines != 0 {
        lines
    } else if raw_delta > 0 {
        1
    } else {
        -1
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct MacosWheelParams {
    unit: u32,
    wy: i32,
    wx: i32,
    is_continuous: bool,
    point_dy: i32,
    point_dx: i32,
    fixed_dy: f64,
    fixed_dx: f64,
}

/// Converts KRP wheel scroll deltas into Quartz `CGEventCreateScrollWheelEvent2` parameters:
/// - `line_units = true`: discrete notched mouse wheel (`kCGScrollEventUnitLine`, `is_continuous = false`),
///   preserving small fractional notches (`|d| >= 0.05` -> `±1` line) without rounding to `0`.
/// - `line_units = false && has_phase = true`: phased macOS trackpad / 2-finger gesture
///   (`kCGScrollEventUnitPixel`, `is_continuous = true`), preserving integer `PointDeltaAxis1/2`
///   (`>= ±1` when `|d| >= 0.05`) and fractional `FixedPtDeltaAxis1/2 = d / 10.0` so gentle `< 0.5px`
///   trackpad glides never stall at `0` (CoreGraphics `PointDeltaAxis1/2` are integer fields).
/// - `line_units = false && has_phase = false`: unphased PC/WebView2 mouse wheel or Windows Precision
///   Touchpad (`phase_flags == 0`), mapped onto discrete `kCGScrollEventUnitPixel` with
///   `is_continuous = false` (`hasPreciseScrollingDeltas = NO`) and scaled (`0.32x` tenth-lines) so
///   AppKit/WebKit/Chromium/games never drop continuous events that lack `Began`/`Ended` phases.
/// - When `has_phase_boundary` is `true` (`Began` / `Ended` / `Cancelled` / `MayBegin` / `MomentumEnd`),
///   zero-delta `(0.0, 0.0)` phase packets are preserved so Safari/Finder/NSScrollView finish swipe-back,
///   rubber-band, and page-snap animations cleanly.
fn quantize_macos_scroll_wheel_with_phase(
    line_units: bool,
    dx: f32,
    dy: f32,
    has_phase: bool,
) -> Option<MacosWheelParams> {
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    if dx.abs() < 0.005 && dy.abs() < 0.005 {
        if has_phase && !line_units {
            return Some(MacosWheelParams {
                unit: K_CG_SCROLL_UNIT_PIXEL,
                wy: 0,
                wx: 0,
                is_continuous: true,
                point_dy: 0,
                point_dx: 0,
                fixed_dy: 0.0,
                fixed_dx: 0.0,
            });
        }
        return None;
    }
    let quantize_nonzero = |v: f64, min_abs: f64, clamp_abs: f64| -> i32 {
        if v.abs() < min_abs {
            0
        } else {
            let r = v.round().clamp(-clamp_abs, clamp_abs) as i32;
            if r != 0 {
                r
            } else if v > 0.0 {
                1
            } else {
                -1
            }
        }
    };
    if line_units {
        let wy = quantize_nonzero(f64::from(dy), 0.05, 120.0);
        let wx = quantize_nonzero(f64::from(dx), 0.05, 120.0);
        if wy == 0 && wx == 0 {
            return None;
        }
        Some(MacosWheelParams {
            unit: K_CG_SCROLL_UNIT_LINE,
            wy,
            wx,
            is_continuous: false,
            point_dy: wy,
            point_dx: wx,
            fixed_dy: f64::from(wy),
            fixed_dx: f64::from(wx),
        })
    } else if has_phase {
        let py = f64::from(dy).clamp(-2400.0, 2400.0);
        let px = f64::from(dx).clamp(-2400.0, 2400.0);
        let wy = quantize_nonzero(py, 0.05, 2400.0);
        let wx = quantize_nonzero(px, 0.05, 2400.0);
        Some(MacosWheelParams {
            unit: K_CG_SCROLL_UNIT_PIXEL,
            wy,
            wx,
            is_continuous: true,
            point_dy: wy,
            point_dx: wx,
            fixed_dy: py / 10.0,
            fixed_dx: px / 10.0,
        })
    } else {
        // Unphased desktop mouse wheel / Precision Touchpad (`phase_flags == 0`):
        // scale pixel deltas into discrete `is_continuous = false` macOS tenth-line units (`~3.7`
        // lines per standard `115px` Windows wheel tick) while keeping `FixedPtDeltaAxis1/2` smooth.
        const UNPHASED_PIXEL_TO_TENTH_LINES: f64 = 0.32;
        let py = f64::from(dy).clamp(-2400.0, 2400.0);
        let px = f64::from(dx).clamp(-2400.0, 2400.0);
        let scaled_py = py * UNPHASED_PIXEL_TO_TENTH_LINES;
        let scaled_px = px * UNPHASED_PIXEL_TO_TENTH_LINES;
        let wy = if py.abs() < 0.05 {
            0
        } else {
            quantize_nonzero(scaled_py, 0.0, 768.0)
        };
        let wx = if px.abs() < 0.05 {
            0
        } else {
            quantize_nonzero(scaled_px, 0.0, 768.0)
        };
        if wy == 0 && wx == 0 {
            return None;
        }
        Some(MacosWheelParams {
            unit: K_CG_SCROLL_UNIT_PIXEL,
            wy,
            wx,
            is_continuous: false,
            point_dy: wy,
            point_dx: wx,
            fixed_dy: scaled_py / 10.0,
            fixed_dx: scaled_px / 10.0,
        })
    }
}

/// Runs `build_event` with a persistent `kCGEventSourceStatePrivate` source (and 0s local suppression
/// interval) so WindowServer sees consistent mouse button and scroll state across `DOWN -> DRAGGED -> UP`.
unsafe fn with_private_cg_event_source<R>(build_event: impl FnOnce(*mut c_void) -> R) -> R {
    static SOURCE: std::sync::OnceLock<std::sync::Mutex<usize>> = std::sync::OnceLock::new();
    let lock = SOURCE.get_or_init(|| {
        let ptr = unsafe { CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE) };
        if !ptr.is_null() {
            unsafe {
                CGEventSourceSetLocalEventsSuppressionInterval(ptr, 0.0);
            }
        }
        std::sync::Mutex::new(ptr as usize)
    });
    match lock.lock() {
        Ok(guard) => build_event(*guard as *mut c_void),
        Err(_) => build_event(ptr::null_mut()),
    }
}

fn next_other_mouse_event_number(ev_type: u32, button: u32) -> i64 {
    static NEXT_NUM: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(1);
    static ACTIVE_NUMS: std::sync::OnceLock<std::sync::Mutex<[i64; 32]>> =
        std::sync::OnceLock::new();
    let idx = (button as usize).min(31);
    let table = ACTIVE_NUMS.get_or_init(|| std::sync::Mutex::new([0; 32]));
    let Ok(mut guard) = table.lock() else {
        return 1;
    };
    if ev_type == K_CG_EVENT_OTHER_MOUSE_DOWN {
        let n = NEXT_NUM.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        guard[idx] = n;
        n
    } else {
        let existing = guard[idx];
        if existing > 0 { existing } else { 1 }
    }
}

#[inline]
unsafe fn apply_cg_keyboard_flags(ev: *mut c_void, explicit_mod_flags: u64, fn_globe_held: bool) {
    let intrinsic = unsafe { CGEventGetFlags(ev.cast()) } & !K_CG_EXPLICIT_MODIFIER_CLEAR_MASK;
    let fn_bit = if fn_globe_held {
        K_CG_EVENT_FLAG_SECONDARY_FN
    } else {
        0
    };
    unsafe {
        CGEventSetFlags(ev, intrinsic | explicit_mod_flags | fn_bit);
        CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, KUKU_SYNTHETIC_EVENT_MAGIC);
    }
}

fn post_mouse_event_with_flags(
    ev_type: u32,
    pt: CGPoint,
    button: u32,
    click_state: Option<i64>,
    rel_delta: Option<(i64, i64)>,
    cg_flags: u64,
) {
    if cfg!(test) {
        return;
    }
    unsafe {
        let ev = with_private_cg_event_source(|src| CGEventCreateMouseEvent(src, ev_type, pt, button));
        if !ev.is_null() {
            CGEventSetIntegerValueField(ev, K_CG_EVENT_SOURCE_USER_DATA, KUKU_SYNTHETIC_EVENT_MAGIC);
            if matches!(
                ev_type,
                K_CG_EVENT_OTHER_MOUSE_DOWN
                    | K_CG_EVENT_OTHER_MOUSE_UP
                    | K_CG_EVENT_OTHER_MOUSE_DRAGGED
            ) {
                CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_BUTTON_NUMBER, i64::from(button));
                CGEventSetIntegerValueField(
                    ev,
                    K_CG_MOUSE_EVENT_NUMBER,
                    next_other_mouse_event_number(ev_type, button),
                );
            }
            if let Some(cs) = click_state {
                CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_CLICK_STATE, cs);
            }
            if let Some((dx, dy)) = rel_delta {
                CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_DELTA_X, dx);
                CGEventSetIntegerValueField(ev, K_CG_MOUSE_EVENT_DELTA_Y, dy);
            }
            CGEventSetFlags(ev, cg_flags);
            CGEventPost(K_CG_HID_EVENT_TAP, ev);
            CFRelease(ev.cast());
        }
    }
}

/// Resolves live global Quartz point bounds `(origin_x, origin_y, width, height)` for `monitor`,
/// preserving negative `origin_x` / `origin_y` when an external display is arranged to the left
/// of or above the primary display in macOS System Settings -> Displays.
fn resolve_live_monitor_bounds_f64(monitor: &DesktopMonitorInfo) -> (f64, f64, f64, f64) {
    if !cfg!(test) {
        if monitor.id == super::ALL_MONITORS_TARGET_ID {
            if let Some(vb) = super::compute_virtual_desktop_bounds(&list_monitors()) {
                return (
                    f64::from(vb.origin_x),
                    f64::from(vb.origin_y),
                    f64::from(vb.width.max(1)),
                    f64::from(vb.height.max(1)),
                );
            }
        } else if monitor.native_id != 0 {
            let b = unsafe { CGDisplayBounds(monitor.native_id as u32) };
            if b.size.width >= 64.0
                && b.size.height >= 64.0
                && b.origin.x.is_finite()
                && b.origin.y.is_finite()
            {
                return (b.origin.x, b.origin.y, b.size.width, b.size.height);
            }
        }
    }
    (
        f64::from(monitor.origin_x),
        f64::from(monitor.origin_y),
        f64::from(monitor.width.max(1)),
        f64::from(monitor.height.max(1)),
    )
}

/// Maps absolute (`0..=65535`) or relative (`dx, dy`) KRP pointer coordinates onto global Quartz
/// display space `[origin_x, origin_x + width - 1] × [origin_y, origin_y + height - 1]` with zero
/// clamping to `>= 0.0` so monitors arranged left of or above `CGMainDisplayID()` are pixel-exact.
#[allow(clippy::too_many_arguments)]
fn compute_macos_pointer_target(
    origin_x: f64,
    origin_y: f64,
    width: f64,
    height: f64,
    relative: bool,
    x_or_dx: i32,
    y_or_dy: i32,
    state: &mut DesktopInputState,
    live_cursor: Option<(f64, f64)>,
) -> (f64, f64) {
    let span_x = (width - 1.0).max(0.0);
    let span_y = (height - 1.0).max(0.0);
    let max_x = origin_x + span_x;
    let max_y = origin_y + span_y;

    let (gx, gy) = if relative {
        let out_of_target_bounds = !state.seeded_abs
            || state.last_abs_x < origin_x
            || state.last_abs_x > max_x
            || state.last_abs_y < origin_y
            || state.last_abs_y > max_y;
        if out_of_target_bounds {
            if let Some((cx, cy)) = live_cursor
                && cx >= origin_x
                && cx <= max_x
                && cy >= origin_y
                && cy <= max_y
            {
                state.last_abs_x = cx;
                state.last_abs_y = cy;
            } else {
                state.last_abs_x = (origin_x + width * 0.5).clamp(origin_x, max_x);
                state.last_abs_y = (origin_y + height * 0.5).clamp(origin_y, max_y);
            }
            state.seeded_abs = true;
        }
        (
            (state.last_abs_x + f64::from(x_or_dx)).clamp(origin_x, max_x),
            (state.last_abs_y + f64::from(y_or_dy)).clamp(origin_y, max_y),
        )
    } else {
        let nx = f64::from(x_or_dx.clamp(0, 65_535)) / 65_535.0;
        let ny = f64::from(y_or_dy.clamp(0, 65_535)) / 65_535.0;
        (origin_x + nx * span_x, origin_y + ny * span_y)
    };
    state.last_abs_x = gx;
    state.last_abs_y = gy;
    state.seeded_abs = true;
    (gx, gy)
}

fn post_mouse_event_ex(
    ev_type: u32,
    pt: CGPoint,
    button: u32,
    click_state: Option<i64>,
    rel_delta: Option<(i64, i64)>,
) {
    post_mouse_event_with_flags(ev_type, pt, button, click_state, rel_delta, 0);
}

fn modifiers_to_cg_flags(modifiers: u8) -> u64 {
    let mut f = 0u64;
    if (modifiers & 0x01) != 0 {
        f |= K_CG_EVENT_FLAG_CONTROL | K_CG_NX_DEVICE_LCTRL;
    }
    if (modifiers & 0x10) != 0 {
        f |= K_CG_EVENT_FLAG_CONTROL | K_CG_NX_DEVICE_RCTRL;
    }
    if (modifiers & 0x02) != 0 {
        f |= K_CG_EVENT_FLAG_SHIFT | K_CG_NX_DEVICE_LSHIFT;
    }
    if (modifiers & 0x20) != 0 {
        f |= K_CG_EVENT_FLAG_SHIFT | K_CG_NX_DEVICE_RSHIFT;
    }
    if (modifiers & 0x04) != 0 {
        f |= K_CG_EVENT_FLAG_ALTERNATE | K_CG_NX_DEVICE_LALT;
    }
    if (modifiers & 0x40) != 0 {
        f |= K_CG_EVENT_FLAG_ALTERNATE | K_CG_NX_DEVICE_RALT;
    }
    if (modifiers & 0x08) != 0 {
        f |= K_CG_EVENT_FLAG_COMMAND | K_CG_NX_DEVICE_LCMD;
    }
    if (modifiers & 0x80) != 0 {
        f |= K_CG_EVENT_FLAG_COMMAND | K_CG_NX_DEVICE_RCMD;
    }
    f
}

fn current_quartz_cursor_pos() -> Option<(f64, f64)> {
    unsafe {
        let ev = CGEventCreate(ptr::null());
        if ev.is_null() {
            return None;
        }
        let pt = CGEventGetLocation(ev);
        CFRelease(ev.cast());
        Some((pt.x, pt.y))
    }
}

/// Unconditionally releases all held macOS modifier keys (`Cmd`, `Shift`, `Option`, `Control`)
/// and clears global HID modifier flags (`kCGEventFlagsChanged` = `0`; `docs/11` §8.4).
pub fn release_all_modifiers() {
    if cfg!(test) {
        return;
    }
    unsafe {
        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE);
        for kc in [55u16, 54, 56, 60, 58, 61, 59, 62, 63] {
            let ev = CGEventCreateKeyboardEvent(src, kc, false);
            if !ev.is_null() {
                CGEventSetType(ev, K_CG_EVENT_FLAGS_CHANGED);
                CGEventSetFlags(ev, 0);
                CGEventSetIntegerValueField(
                    ev,
                    K_CG_EVENT_SOURCE_USER_DATA,
                    KUKU_SYNTHETIC_EVENT_MAGIC,
                );
                CGEventPost(K_CG_HID_EVENT_TAP, ev);
                CFRelease(ev.cast());
            }
        }
        let flags_ev = CGEventCreateKeyboardEvent(src, 55, false);
        if !flags_ev.is_null() {
            CGEventSetType(flags_ev, K_CG_EVENT_FLAGS_CHANGED);
            CGEventSetFlags(flags_ev, 0);
            CGEventSetIntegerValueField(
                flags_ev,
                K_CG_EVENT_SOURCE_USER_DATA,
                KUKU_SYNTHETIC_EVENT_MAGIC,
            );
            CGEventPost(K_CG_HID_EVENT_TAP, flags_ev);
            CFRelease(flags_ev.cast());
        }
        if !src.is_null() {
            CFRelease(src);
        }
    }
}

/// Computes the integer `CGEvent` mouse delta `(K_CG_MOUSE_EVENT_DELTA_X, K_CG_MOUSE_EVENT_DELTA_Y)`
/// for both relative and absolute pointer packets so macOS WindowServer reliably clears
/// `[NSCursor setHiddenUntilMouseMoves:YES]` and updates hover cursor shapes in Controller Cursor mode.
fn compute_macos_mouse_event_delta(
    relative: bool,
    raw_xy: (i32, i32),
    prev_abs: Option<(f64, f64)>,
    target_pt: (f64, f64),
) -> Option<(i64, i64)> {
    if relative {
        Some((i64::from(raw_xy.0), i64::from(raw_xy.1)))
    } else {
        let (dx, dy) = if let Some((prev_x, prev_y)) = prev_abs {
            (
                (target_pt.0 - prev_x).round() as i64,
                (target_pt.1 - prev_y).round() as i64,
            )
        } else {
            (1, 0)
        };
        if dx != 0 || dy != 0 {
            Some((dx, dy))
        } else {
            None
        }
    }
}

fn resolve_macos_cursor_point(
    monitor: &DesktopMonitorInfo,
    state: &DesktopInputState,
) -> (f64, f64) {
    if state.seeded_abs {
        (state.last_abs_x, state.last_abs_y)
    } else if !cfg!(test)
        && let Some(cur) = current_quartz_cursor_pos()
    {
        cur
    } else {
        let (ox, oy, mw, mh) = resolve_live_monitor_bounds_f64(monitor);
        (ox + mw * 0.5, oy + mh * 0.5)
    }
}

/// Posts a zero-displacement `kCGEventMouseMoved` with non-zero `K_CG_MOUSE_EVENT_DELTA_X = 1`
/// at the exact current Quartz cursor position so macOS WindowServer immediately clears
/// `[NSCursor setHiddenUntilMouseMoves:YES]` after synthetic keystrokes in Locked Mouse mode
/// (`showsCursor = YES`) without moving the cursor by even a single pixel.
fn unobscure_cursor_after_keystroke_if_captured(
    monitor: &DesktopMonitorInfo,
    state: &DesktopInputState,
) {
    if cfg!(test) || !super::is_cursor_capture_enabled() || state.last_buttons != 0 {
        return;
    }
    let (px, py) = resolve_macos_cursor_point(monitor, state);
    post_mouse_event_with_flags(
        K_CG_EVENT_MOUSE_MOVED,
        CGPoint { x: px, y: py },
        K_CG_MOUSE_BUTTON_LEFT,
        None,
        Some((1, 0)),
        modifiers_to_cg_flags(state.held_modifier_mask),
    );
}

pub fn clear_host_guard_dodge_state() {
    if !cfg!(test) {
        unsafe {
            kuku_macos_clear_host_guard_dodge_state();
        }
    }
}

pub fn dispatch_input(
    monitor: &DesktopMonitorInfo,
    state: &mut DesktopInputState,
    packet: &KrpInputPacket,
) -> Result<(), String> {
    if !cfg!(test) && unsafe { kuku_macos_is_accessibility_trusted() } == 0 {
        static LAST_MAC_AX_DIAG_MS: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let now_ms = now_monotonic_ms();
        let prev = LAST_MAC_AX_DIAG_MS.load(std::sync::atomic::Ordering::Relaxed);
        if now_ms.saturating_sub(prev) >= 5_000
            && LAST_MAC_AX_DIAG_MS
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
                "host.input",
                "macOS Accessibility permission not granted (AXIsProcessTrusted=false); remote mouse/keyboard events will be ignored by macOS until granted",
            );
        }
        let should_reject = !matches!(
            packet,
            KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0,
                ..
            } | KrpInputPacket::ReleaseAll
                | KrpInputPacket::TargetBind { .. }
        );
        if should_reject {
            return Err(
                "macOS Accessibility permission not granted — please re-authorize KuKu Remote in System Settings -> Privacy & Security -> Accessibility"
                    .to_owned(),
            );
        }
    }
    match packet {
        KrpInputPacket::PointerMouse {
            relative,
            buttons,
            x_or_dx,
            y_or_dy,
        } => {
            if *relative && *x_or_dx == 0 && *y_or_dy == 0 && state.last_buttons == *buttons {
                return Ok(());
            }
            let (ox, oy, mw, mh) = resolve_live_monitor_bounds_f64(monitor);
            let now_ms = now_monotonic_ms();
            let live_cur = if *relative && !cfg!(test) {
                current_quartz_cursor_pos()
            } else {
                None
            };
            if *relative
                && let Some((cx, cy)) = live_cur
                && (!state.seeded_abs || now_ms.saturating_sub(state.last_rel_move_ms) > 120)
            {
                state.last_abs_x = cx;
                state.last_abs_y = cy;
                state.seeded_abs = true;
            }
            let prev_abs = state.seeded_abs.then_some((state.last_abs_x, state.last_abs_y));
            let (gx, gy) = compute_macos_pointer_target(
                ox,
                oy,
                mw,
                mh,
                *relative,
                *x_or_dx,
                *y_or_dy,
                state,
                live_cur,
            );
            if *relative && (*x_or_dx != 0 || *y_or_dy != 0) {
                state.last_rel_move_ms = now_ms;
            }
            if !cfg!(test) {
                unsafe {
                    kuku_macos_dodge_host_guard_for_remote_point(gx, gy);
                }
            }
            let pt = CGPoint { x: gx, y: gy };
            let prev = state.last_buttons;
            let cur = *buttons;
            let changed = prev ^ cur;

            let rel_delta =
                compute_macos_mouse_event_delta(*relative, (*x_or_dx, *y_or_dy), prev_abs, (gx, gy));
            let cg_flags = modifiers_to_cg_flags(state.held_modifier_mask);

            if (changed & 0x01) != 0 {
                if !cfg!(test) {
                    unsafe {
                        kuku_macos_notify_left_button_state(i32::from((cur & 0x01) != 0));
                    }
                }
                if (cur & 0x01) != 0 {
                    let now_ms = now_monotonic_ms();
                    let dist = (gx - state.last_left_down_x).hypot(gy - state.last_left_down_y);
                    if state.last_left_down_ms > 0
                        && now_ms.saturating_sub(state.last_left_down_ms) <= 460
                        && dist <= 8.0
                    {
                        state.left_click_count = (state.left_click_count + 1).min(3);
                    } else {
                        state.left_click_count = 1;
                    }
                    state.last_left_down_ms = now_ms;
                    state.last_left_down_x = gx;
                    state.last_left_down_y = gy;
                    post_mouse_event_with_flags(
                        K_CG_EVENT_LEFT_MOUSE_DOWN,
                        pt,
                        K_CG_MOUSE_BUTTON_LEFT,
                        Some(state.left_click_count),
                        rel_delta,
                        cg_flags,
                    );
                } else {
                    let cs = state.left_click_count.max(1);
                    post_mouse_event_with_flags(
                        K_CG_EVENT_LEFT_MOUSE_UP,
                        pt,
                        K_CG_MOUSE_BUTTON_LEFT,
                        Some(cs),
                        rel_delta,
                        cg_flags,
                    );
                }
            }
            if (changed & 0x02) != 0 {
                let ev = if (cur & 0x02) != 0 {
                    K_CG_EVENT_RIGHT_MOUSE_DOWN
                } else {
                    K_CG_EVENT_RIGHT_MOUSE_UP
                };
                post_mouse_event_with_flags(ev, pt, K_CG_MOUSE_BUTTON_RIGHT, Some(1), rel_delta, cg_flags);
            }
            if (changed & 0x04) != 0 {
                let ev = if (cur & 0x04) != 0 {
                    K_CG_EVENT_OTHER_MOUSE_DOWN
                } else {
                    K_CG_EVENT_OTHER_MOUSE_UP
                };
                post_mouse_event_with_flags(ev, pt, K_CG_MOUSE_BUTTON_CENTER, Some(1), rel_delta, cg_flags);
            }
            if (changed & 0x08) != 0 {
                let ev = if (cur & 0x08) != 0 {
                    K_CG_EVENT_OTHER_MOUSE_DOWN
                } else {
                    K_CG_EVENT_OTHER_MOUSE_UP
                };
                post_mouse_event_with_flags(ev, pt, K_CG_MOUSE_BUTTON_X1, Some(1), rel_delta, cg_flags);
            }
            if (changed & 0x10) != 0 {
                let ev = if (cur & 0x10) != 0 {
                    K_CG_EVENT_OTHER_MOUSE_DOWN
                } else {
                    K_CG_EVENT_OTHER_MOUSE_UP
                };
                post_mouse_event_with_flags(ev, pt, K_CG_MOUSE_BUTTON_X2, Some(1), rel_delta, cg_flags);
            }
            if changed == 0 {
                if (cur & 0x01) != 0 {
                    post_mouse_event_with_flags(
                        K_CG_EVENT_LEFT_MOUSE_DRAGGED,
                        pt,
                        K_CG_MOUSE_BUTTON_LEFT,
                        Some(state.left_click_count.max(1)),
                        rel_delta,
                        cg_flags,
                    );
                } else if (cur & 0x02) != 0 {
                    post_mouse_event_with_flags(
                        K_CG_EVENT_RIGHT_MOUSE_DRAGGED,
                        pt,
                        K_CG_MOUSE_BUTTON_RIGHT,
                        None,
                        rel_delta,
                        cg_flags,
                    );
                } else if (cur & 0x04) != 0 {
                    post_mouse_event_with_flags(
                        K_CG_EVENT_OTHER_MOUSE_DRAGGED,
                        pt,
                        K_CG_MOUSE_BUTTON_CENTER,
                        None,
                        rel_delta,
                        cg_flags,
                    );
                } else if (cur & 0x08) != 0 {
                    post_mouse_event_with_flags(
                        K_CG_EVENT_OTHER_MOUSE_DRAGGED,
                        pt,
                        K_CG_MOUSE_BUTTON_X1,
                        None,
                        rel_delta,
                        cg_flags,
                    );
                } else if (cur & 0x10) != 0 {
                    post_mouse_event_with_flags(
                        K_CG_EVENT_OTHER_MOUSE_DRAGGED,
                        pt,
                        K_CG_MOUSE_BUTTON_X2,
                        None,
                        rel_delta,
                        cg_flags,
                    );
                } else {
                    post_mouse_event_with_flags(
                        K_CG_EVENT_MOUSE_MOVED,
                        pt,
                        K_CG_MOUSE_BUTTON_LEFT,
                        None,
                        rel_delta,
                        cg_flags,
                    );
                }
            }
            state.last_buttons = cur;
        }
        KrpInputPacket::Multitouch { normalized, slots } => {
            // Mobile phone controlling a macOS desktop: map active primary finger to Left Mouse,
            // while ignoring idle `(0, 0)` touch-release sweeps so the Mac's physical mouse is never reset.
            if let Some(synthetic) =
                super::translate_desktop_multitouch_packet(monitor, state, *normalized, slots)
            {
                return dispatch_input(monitor, state, &synthetic);
            }
        }
        KrpInputPacket::WheelScroll {
            line_units,
            dx,
            dy,
            phase_flags,
        } => {
            let (cg_scroll_phase, cg_momentum_phase) = decode_macos_cg_wheel_phases(*phase_flags);
            let has_phase = cg_scroll_phase != 0 || cg_momentum_phase != 0;
            if let Some(params) =
                quantize_macos_scroll_wheel_with_phase(*line_units, *dx, *dy, has_phase)
                && !cfg!(test)
            {
                let (gx, gy) = resolve_macos_cursor_point(monitor, state);
                let flags = modifiers_to_cg_flags(state.held_modifier_mask);
                unsafe {
                    kuku_macos_dodge_host_guard_for_remote_point(gx, gy);
                    let ev = with_private_cg_event_source(|src| {
                        CGEventCreateScrollWheelEvent2(
                            src,
                            params.unit,
                            2,
                            params.wy,
                            params.wx,
                            0,
                        )
                    });
                    if !ev.is_null() {
                        CGEventSetLocation(ev, CGPoint { x: gx, y: gy });
                        CGEventSetIntegerValueField(
                            ev,
                            K_CG_EVENT_SOURCE_USER_DATA,
                            KUKU_SYNTHETIC_EVENT_MAGIC,
                        );
                        CGEventSetIntegerValueField(
                            ev,
                            K_CG_SCROLL_WHEEL_EVENT_IS_CONTINUOUS,
                            i64::from(params.is_continuous),
                        );
                        if params.is_continuous {
                            CGEventSetIntegerValueField(
                                ev,
                                K_CG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_1,
                                i64::from(params.point_dy),
                            );
                            CGEventSetIntegerValueField(
                                ev,
                                K_CG_SCROLL_WHEEL_EVENT_POINT_DELTA_AXIS_2,
                                i64::from(params.point_dx),
                            );
                            CGEventSetDoubleValueField(
                                ev,
                                K_CG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS_1,
                                params.fixed_dy,
                            );
                            CGEventSetDoubleValueField(
                                ev,
                                K_CG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS_2,
                                params.fixed_dx,
                            );
                        } else {
                            if params.unit == K_CG_SCROLL_UNIT_PIXEL {
                                CGEventSetDoubleValueField(
                                    ev,
                                    K_CG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS_1,
                                    params.fixed_dy,
                                );
                                CGEventSetDoubleValueField(
                                    ev,
                                    K_CG_SCROLL_WHEEL_EVENT_FIXED_PT_DELTA_AXIS_2,
                                    params.fixed_dx,
                                );
                            }
                            let line_dy =
                                compute_macos_discrete_scroll_line_delta(params.unit, params.wy);
                            let line_dx =
                                compute_macos_discrete_scroll_line_delta(params.unit, params.wx);
                            if line_dy != 0 {
                                CGEventSetIntegerValueField(
                                    ev,
                                    K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_1,
                                    line_dy,
                                );
                            }
                            if line_dx != 0 {
                                CGEventSetIntegerValueField(
                                    ev,
                                    K_CG_SCROLL_WHEEL_EVENT_DELTA_AXIS_2,
                                    line_dx,
                                );
                            }
                        }
                        if cg_scroll_phase != 0 {
                            CGEventSetIntegerValueField(
                                ev,
                                K_CG_SCROLL_WHEEL_EVENT_SCROLL_PHASE,
                                cg_scroll_phase,
                            );
                        }
                        if cg_momentum_phase != 0 || cg_scroll_phase != 0 {
                            CGEventSetIntegerValueField(
                                ev,
                                K_CG_SCROLL_WHEEL_EVENT_MOMENTUM_PHASE,
                                cg_momentum_phase,
                            );
                        }
                        CGEventSetFlags(ev, flags);
                        CGEventPost(macos_scroll_wheel_event_tap(), ev);
                        CFRelease(ev.cast());
                    }
                }
            }
        }
        KrpInputPacket::TrackpadGesture {
            kind,
            phase,
            value,
            aux_value,
        } => {
            use kuku_proto::TrackpadGestureKind;
            match kind {
                TrackpadGestureKind::Magnify
                | TrackpadGestureKind::Rotate
                | TrackpadGestureKind::SmartMagnify
                | TrackpadGestureKind::SwipeNav => {
                    if !cfg!(test) {
                        let (gx, gy) = resolve_macos_cursor_point(monitor, state);
                        let cg_flags = modifiers_to_cg_flags(state.held_modifier_mask);
                        unsafe {
                            kuku_macos_dodge_host_guard_for_remote_point(gx, gy);
                            kuku_macos_post_trackpad_gesture(
                                *kind as u8,
                                *phase as u8,
                                *value,
                                *aux_value,
                                gx,
                                gy,
                                cg_flags,
                            );
                        }
                    }
                }
                TrackpadGestureKind::MissionControl => {
                    if !cfg!(test) {
                        unsafe {
                            let _ = kuku_macos_trigger_dock_action(1);
                        }
                    }
                }
                TrackpadGestureKind::AppExpose => {
                    if !cfg!(test) {
                        unsafe {
                            let _ = kuku_macos_trigger_dock_action(3);
                        }
                    }
                }
                TrackpadGestureKind::Launchpad => {
                    if !cfg!(test) {
                        unsafe {
                            let _ = kuku_macos_trigger_dock_action(4);
                        }
                    }
                }
                TrackpadGestureKind::ShowDesktop => {
                    if !cfg!(test) {
                        unsafe {
                            let _ = kuku_macos_trigger_dock_action(2);
                        }
                    }
                }
                TrackpadGestureKind::SwitchSpace => {
                    if *value < -0.05 {
                        tap_macos_combo(0x7B, K_CG_EVENT_FLAG_CONTROL | K_CG_NX_DEVICE_LCTRL);
                    } else if *value > 0.05 {
                        tap_macos_combo(0x7C, K_CG_EVENT_FLAG_CONTROL | K_CG_NX_DEVICE_LCTRL);
                    }
                }
                TrackpadGestureKind::LookupQuickLook => {
                    tap_macos_combo(0x02, K_CG_EVENT_FLAG_COMMAND | K_CG_EVENT_FLAG_CONTROL);
                }
            }
        }
        KrpInputPacket::HidKey {
            usb_hid_usage,
            pressed,
            modifiers,
            ..
        } => {
            if let Some(nx_media) = super::macos_media_nx_keytype(*usb_hid_usage) {
                if !cfg!(test) {
                    unsafe {
                        kuku_macos_post_media_key(nx_media, i32::from(*pressed));
                    }
                }
                return Ok(());
            }
            if *usb_hid_usage == 0xEE {
                // Apple Magic Keyboard `Fn / Globe` (`kVK_Function = 0x3F`): emits `kCGEventFlagsChanged`
                // with `kCGEventFlagMaskSecondaryFn` so `Globe+E` (Emoji), `Globe+F` (Fullscreen),
                // `Globe+C` (Control Center), and single-tap Globe IME switch work natively!
                state.fn_globe_held = *pressed;
                if !cfg!(test) {
                    let flags = modifiers_to_cg_flags(*modifiers | state.held_modifier_mask)
                        | if *pressed {
                            K_CG_EVENT_FLAG_SECONDARY_FN
                        } else {
                            0
                        };
                    unsafe {
                        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE);
                        let ev = CGEventCreateKeyboardEvent(src, 0x3F, *pressed);
                        if !ev.is_null() {
                            CGEventSetType(ev, K_CG_EVENT_FLAGS_CHANGED);
                            CGEventSetFlags(ev, flags);
                            CGEventSetIntegerValueField(
                                ev,
                                K_CG_EVENT_SOURCE_USER_DATA,
                                KUKU_SYNTHETIC_EVENT_MAGIC,
                            );
                            CGEventPost(K_CG_HID_EVENT_TAP, ev);
                            CFRelease(ev.cast());
                        }
                        if !src.is_null() {
                            CFRelease(src);
                        }
                    }
                }
                return Ok(());
            }
            let (stale_mods, effective_mods) = super::reconcile_held_modifier_mask(
                &mut state.held_modifier_mask,
                *usb_hid_usage,
                *pressed,
                *modifiers,
            );
            let is_modifier_usage = (0xE0..=0xE7).contains(usb_hid_usage);
            if let Some(kc) = hid_usage_to_macos_keycode(*usb_hid_usage) {
                let flags = modifiers_to_cg_flags(effective_mods);
                if !cfg!(test) {
                    unsafe {
                        // `kCGEventSourceStatePrivate = -1` isolates synthetic keystrokes from
                        // stale host HID modifier state across WindowServer/AppKit/Electron, while
                        // `apply_cg_keyboard_flags` strips leaked lower-16-bit `NX_DEVICE*` bits
                        // and preserves intrinsic Arrow/F-key SecondaryFn/NumericPad flags.
                        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE);
                        for stale_hid in &stale_mods {
                            if let Some(stale_kc) = hid_usage_to_macos_keycode(*stale_hid) {
                                let rel = CGEventCreateKeyboardEvent(src, stale_kc, false);
                                if !rel.is_null() {
                                    CGEventSetType(rel, K_CG_EVENT_FLAGS_CHANGED);
                                    apply_cg_keyboard_flags(rel, flags, state.fn_globe_held);
                                    CGEventPost(K_CG_HID_EVENT_TAP, rel);
                                    CFRelease(rel.cast());
                                }
                            }
                        }
                        let ev = CGEventCreateKeyboardEvent(src, kc, *pressed);
                        if !ev.is_null() {
                            if is_modifier_usage {
                                CGEventSetType(ev, K_CG_EVENT_FLAGS_CHANGED);
                            }
                            apply_cg_keyboard_flags(ev, flags, state.fn_globe_held);
                            CGEventPost(K_CG_HID_EVENT_TAP, ev);
                            CFRelease(ev.cast());
                        }
                        if !src.is_null() {
                            CFRelease(src);
                        }
                    }
                }
                unobscure_cursor_after_keystroke_if_captured(monitor, state);
            }
        }
        KrpInputPacket::TextCommit(text) => {
            unsafe {
                let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE);
                let mut utf16_run: Vec<u16> = Vec::new();
                let flush_run = |buf: &mut Vec<u16>| {
                    if buf.is_empty() {
                        return;
                    }
                    for chunk in buf.chunks(16) {
                        let down = CGEventCreateKeyboardEvent(src, 0, true);
                        if !down.is_null() {
                            CGEventSetFlags(down, 0);
                            CGEventSetIntegerValueField(
                                down,
                                K_CG_EVENT_SOURCE_USER_DATA,
                                KUKU_SYNTHETIC_EVENT_MAGIC,
                            );
                            CGEventKeyboardSetUnicodeString(down, chunk.len(), chunk.as_ptr());
                            CGEventPost(K_CG_HID_EVENT_TAP, down);
                            CFRelease(down.cast());
                        }
                        let up = CGEventCreateKeyboardEvent(src, 0, false);
                        if !up.is_null() {
                            CGEventSetFlags(up, 0);
                            CGEventSetIntegerValueField(
                                up,
                                K_CG_EVENT_SOURCE_USER_DATA,
                                KUKU_SYNTHETIC_EVENT_MAGIC,
                            );
                            CGEventKeyboardSetUnicodeString(up, chunk.len(), chunk.as_ptr());
                            CGEventPost(K_CG_HID_EVENT_TAP, up);
                            CFRelease(up.cast());
                        }
                    }
                    buf.clear();
                };
                let tap_key = |keycode: u16| {
                    let down = CGEventCreateKeyboardEvent(src, keycode, true);
                    if !down.is_null() {
                        apply_cg_keyboard_flags(down, 0, false);
                        CGEventPost(K_CG_HID_EVENT_TAP, down);
                        CFRelease(down.cast());
                    }
                    let up = CGEventCreateKeyboardEvent(src, keycode, false);
                    if !up.is_null() {
                        apply_cg_keyboard_flags(up, 0, false);
                        CGEventPost(K_CG_HID_EVENT_TAP, up);
                        CFRelease(up.cast());
                    }
                };
                let mut chars = text.chars().peekable();
                while let Some(ch) = chars.next() {
                    match ch {
                        '\r' => {
                            if chars.peek() == Some(&'\n') {
                                let _ = chars.next();
                            }
                            flush_run(&mut utf16_run);
                            tap_key(0x24); // Return
                        }
                        '\n' => {
                            flush_run(&mut utf16_run);
                            tap_key(0x24); // Return
                        }
                        '\t' => {
                            flush_run(&mut utf16_run);
                            tap_key(0x30); // Tab
                        }
                        '\x08' | '\x7f' => {
                            flush_run(&mut utf16_run);
                            tap_key(0x33); // Backspace
                        }
                        _ => {
                            let mut tmp = [0u16; 2];
                            utf16_run.extend_from_slice(ch.encode_utf16(&mut tmp));
                        }
                    }
                }
                flush_run(&mut utf16_run);
                if !src.is_null() {
                    CFRelease(src);
                }
            }
            if !text.is_empty() {
                unobscure_cursor_after_keystroke_if_captured(monitor, state);
            }
        }
        KrpInputPacket::NavAction(code) => match code {
            NavActionCode::LockScreen => {
                lock_macos_screen_immediate();
            }
            NavActionCode::WakeScreen => {
                let mut cmd = Command::new("caffeinate");
                cmd.args(["-u", "-t", "2"]);
                spawn_reaped_macos_child(cmd);
            }
            NavActionCode::Back => {
                // Escape key
                let _ = dispatch_input(
                    monitor,
                    state,
                    &KrpInputPacket::HidKey {
                        usb_hid_usage: 0x29,
                        pressed: true,
                        modifiers: 0,
                        lock_flags: 0,
                    },
                );
                let _ = dispatch_input(
                    monitor,
                    state,
                    &KrpInputPacket::HidKey {
                        usb_hid_usage: 0x29,
                        pressed: false,
                        modifiers: 0,
                        lock_flags: 0,
                    },
                );
            }
            NavActionCode::VolumeUp if !cfg!(test) => unsafe {
                kuku_macos_post_media_key(0, 1);
                kuku_macos_post_media_key(0, 0);
            },
            NavActionCode::VolumeDown if !cfg!(test) => unsafe {
                kuku_macos_post_media_key(1, 1);
                kuku_macos_post_media_key(1, 0);
            },
            _ => {}
        },
        KrpInputPacket::Gamepad { .. } => {}
        KrpInputPacket::ReleaseAll => {
            release_all_modifiers();
            state.held_modifier_mask = 0;
            state.fn_globe_held = false;
            state.pinch_zoom_accum = 0.0;
            state.multitouch_down = false;
            let held_btns = state.last_buttons;
            state.last_buttons = 0;
            if held_btns != 0 && !cfg!(test) {
                let (rx, ry) = resolve_macos_cursor_point(monitor, state);
                let pt = CGPoint { x: rx, y: ry };
                if (held_btns & 0x01) != 0 {
                    post_mouse_event_ex(
                        K_CG_EVENT_LEFT_MOUSE_UP,
                        pt,
                        K_CG_MOUSE_BUTTON_LEFT,
                        Some(1),
                        None,
                    );
                }
                if (held_btns & 0x02) != 0 {
                    post_mouse_event_ex(
                        K_CG_EVENT_RIGHT_MOUSE_UP,
                        pt,
                        K_CG_MOUSE_BUTTON_RIGHT,
                        Some(1),
                        None,
                    );
                }
                if (held_btns & 0x04) != 0 {
                    post_mouse_event_ex(
                        K_CG_EVENT_OTHER_MOUSE_UP,
                        pt,
                        K_CG_MOUSE_BUTTON_CENTER,
                        Some(1),
                        None,
                    );
                }
                if (held_btns & 0x08) != 0 {
                    post_mouse_event_ex(
                        K_CG_EVENT_OTHER_MOUSE_UP,
                        pt,
                        K_CG_MOUSE_BUTTON_X1,
                        Some(1),
                        None,
                    );
                }
                if (held_btns & 0x10) != 0 {
                    post_mouse_event_ex(
                        K_CG_EVENT_OTHER_MOUSE_UP,
                        pt,
                        K_CG_MOUSE_BUTTON_X2,
                        Some(1),
                        None,
                    );
                }
            }
        }
        KrpInputPacket::TargetBind { .. } => {}
    }
    Ok(())
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn get_clipboard() -> Result<String, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_get();
    }
    const MAX_CLIPBOARD_BYTES: usize = 4 * 1024 * 1024;
    let mut child = Command::new("pbpaste")
        .env("LANG", "en_US.UTF-8")
        .env("LC_CTYPE", "UTF-8")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("pbpaste failed: {e}"))?;
    let mut buf = Vec::new();
    if let Some(stdout) = child.stdout.take()
        && let Err(e) = stdout
            .take((MAX_CLIPBOARD_BYTES + 1) as u64)
            .read_to_end(&mut buf)
    {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("pbpaste stdout read failed: {e}"));
    }
    if buf.len() > MAX_CLIPBOARD_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        buf.truncate(MAX_CLIPBOARD_BYTES);
        let text = match std::str::from_utf8(&buf) {
            Ok(s) => s.to_owned(),
            Err(e) if e.error_len().is_none() => {
                String::from_utf8_lossy(&buf[..e.valid_up_to()]).into_owned()
            }
            Err(_) => String::from_utf8_lossy(&buf).into_owned(),
        };
        if super::looks_like_binary_png_text(&text) {
            return Ok(String::new());
        }
        return Ok(text);
    }
    let status = child
        .wait()
        .map_err(|e| format!("pbpaste wait failed: {e}"))?;
    if !status.success() {
        return Err(format!("pbpaste exited with status {status}"));
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    if super::looks_like_binary_png_text(&text) {
        return Ok(String::new());
    }
    Ok(text)
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn set_clipboard(text: &str) -> Result<(), String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set(text);
    }
    let mut child = Command::new("pbcopy")
        .env("LANG", "en_US.UTF-8")
        .env("LC_CTYPE", "UTF-8")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("pbcopy failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take()
        && let Err(e) = stdin.write_all(text.as_bytes())
    {
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("pbcopy stdin write failed: {e}"));
    }
    let status = child
        .wait()
        .map_err(|e| format!("pbcopy wait failed: {e}"))?;
    if !status.success() {
        return Err(format!("pbcopy exited with status {status}"));
    }
    let seq = poll_clipboard_seq_probe();
    super::stamp_clipboard_write_seq(seq, super::now_clipboard_epoch_ms());
    Ok(())
}

pub fn poll_clipboard_seq_probe() -> u64 {
    if cfg!(test) {
        return 0;
    }
    unsafe { kuku_macos_clipboard_change_count() }
}

pub fn supports_host_cursor_cloak() -> bool {
    true
}

pub fn is_virtual_display_ready() -> bool {
    true
}

pub fn virtual_display_host_status() -> super::VirtualDisplayHostStatus {
    let mons = list_monitors();
    let phys_cnt = mons
        .iter()
        .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID && !m.is_virtual && m.native_id != 0)
        .count() as u32;
    let virt_cnt = mons
        .iter()
        .filter(|m| m.id != super::ALL_MONITORS_TARGET_ID && m.is_virtual)
        .count() as u32;
    let auto_active =
        MAC_AUTO_HEADLESS_DISPLAY_ID.load(std::sync::atomic::Ordering::Acquire) != 0
            && virt_cnt > 0;
    super::VirtualDisplayHostStatus {
        supported: true,
        platform: "macos".to_owned(),
        driver_installed: true,
        driver_active: true,
        driver_name: "macOS CGVirtualDisplay".to_owned(),
        os_compatible: true,
        os_build: 0,
        iddcx_present: true,
        preferred_gpu: "Apple Metal / CoreGraphics".to_owned(),
        physical_display_count: phys_cnt,
        virtual_display_count: virt_cnt,
        basic_display_only: false,
        headless_takeover_active: auto_active,
        headless_auto_enabled: super::is_headless_virtual_display_enabled(),
        can_silent_install: true,
        status_code: "ready".to_owned(),
        detail: format!("CGVirtualDisplay ready · {phys_cnt} physical / {virt_cnt} virtual"),
    }
}

pub fn prepare_virtual_display_driver(
    activate_now: bool,
) -> Result<super::VirtualDisplayHostStatus, String> {
    prepare_virtual_display_driver_with_preset(activate_now, None, None, None)
}

pub fn prepare_virtual_display_driver_with_preset(
    activate_now: bool,
    width: Option<u32>,
    height: Option<u32>,
    hi_dpi: Option<bool>,
) -> Result<super::VirtualDisplayHostStatus, String> {
    if activate_now {
        let w = width.unwrap_or(1920).clamp(800, 3840);
        let h = height.unwrap_or(1080).clamp(600, 2160);
        let hd = hi_dpi.unwrap_or(false);
        let _ = create_virtual_display(w, h, 60, hd, Some("KuKu Virtual Display"), None)?;
    } else {
        let _ = ensure_headless_virtual_display_if_needed();
    }
    Ok(virtual_display_host_status())
}

pub fn startup_recover_host_cursor_cloak() {
    if cfg!(test) {
        return;
    }
    unsafe {
        let _ = kuku_macos_set_host_cursor_hidden(0);
    }
}

pub fn set_host_cursor_hidden(_target_id: &str, hidden: bool) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    let rc = unsafe { kuku_macos_set_host_cursor_hidden(i32::from(hidden)) };
    if rc == 0 {
        Ok(())
    } else {
        Err(format!("MACOS_CURSOR_CLOAK_FAILED: CoreGraphics error {rc}"))
    }
}

#[derive(serde::Deserialize)]
struct MacClipboardBundleJson {
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    paths: Vec<String>,
    #[serde(default)]
    has_files: bool,
    #[serde(default)]
    text: String,
    #[serde(default)]
    image_png_base64: String,
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn read_local_clipboard_bundle_ex(
    include_files: bool,
) -> Result<super::LocalClipboardBundle, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_get_bundle_ex(include_files);
    }
    let ptr = unsafe { kuku_macos_read_clipboard_bundle_json(i32::from(include_files)) };
    if ptr.is_null() {
        return Err("MACOS_CLIPBOARD_READ_FAILED: NSPasteboard returned null".into());
    }
    let json_str = unsafe {
        let cstr = std::ffi::CStr::from_ptr(ptr.cast());
        let s = cstr.to_string_lossy().into_owned();
        kuku_macos_free_buffer(ptr);
        s
    };
    let parsed: MacClipboardBundleJson = serde_json::from_str(&json_str)
        .map_err(|e| format!("MACOS_CLIPBOARD_PARSE_FAILED: {e}"))?;
    let updated_at_ms = super::observe_clipboard_seq(parsed.seq);
    let age_ms = super::clipboard_age_ms(updated_at_ms);
    let files = if include_files {
        super::build_clipboard_file_entries(&parsed.paths, 64)
    } else {
        Vec::new()
    };
    if !files.is_empty() || (!include_files && parsed.has_files) {
        return Ok(super::LocalClipboardBundle {
            kind: "files".into(),
            text: String::new(),
            files,
            seq: parsed.seq,
            updated_at_ms,
            age_ms,
            image_png_base64: None,
            image_sha256: None,
        });
    }
    if !parsed.text.is_empty() && !super::looks_like_binary_png_text(&parsed.text) {
        return Ok(super::LocalClipboardBundle {
            kind: "text".into(),
            text: parsed.text,
            files: Vec::new(),
            seq: parsed.seq,
            updated_at_ms,
            age_ms,
            image_png_base64: None,
            image_sha256: None,
        });
    }
    if !parsed.image_png_base64.is_empty()
        && parsed.image_png_base64.len() <= 24 * 1024 * 1024
        && let Some(raw_png_bytes) = kuku_remote::base64_decode(&parsed.image_png_base64)
        && let Some(png_bytes) = super::fit_clipboard_png_bytes(raw_png_bytes)
        && super::is_valid_png_bytes(&png_bytes)
    {
        let image_png_base64 =
            if parsed.image_png_base64.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BASE64_LEN
                && png_bytes.len() <= kuku_proto::MAX_CLIPBOARD_IMAGE_PNG_BYTES
            {
                parsed.image_png_base64
            } else {
                kuku_remote::base64_encode(&png_bytes)
            };
        return Ok(super::LocalClipboardBundle {
            kind: "image".into(),
            text: String::new(),
            files: Vec::new(),
            seq: parsed.seq,
            updated_at_ms,
            age_ms,
            image_png_base64: Some(image_png_base64),
            image_sha256: Some(super::sha256_hex_bytes(&png_bytes)),
        });
    }
    Ok(super::LocalClipboardBundle {
        kind: "empty".into(),
        text: String::new(),
        files: Vec::new(),
        seq: parsed.seq,
        updated_at_ms,
        age_ms,
        image_png_base64: None,
        image_sha256: None,
    })
}

pub fn read_local_clipboard_bundle() -> Result<super::LocalClipboardBundle, String> {
    read_local_clipboard_bundle_ex(crate::is_clipboard_file_sync_enabled())
}

pub fn open_files_and_folders_privacy_settings() -> Result<bool, String> {
    Ok(unsafe { kuku_macos_open_files_and_folders_privacy_settings() != 0 })
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn write_local_clipboard_files(paths: &[String]) -> Result<u64, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set_files(paths);
    }
    let entries = super::build_clipboard_file_entries(paths, 64);
    if entries.is_empty() {
        return Err("NO_VALID_CLIPBOARD_FILES: no existing local paths to stage".into());
    }
    let mut cstrings = Vec::with_capacity(entries.len());
    for entry in &entries {
        if let Ok(cs) = std::ffi::CString::new(entry.local_path.as_str()) {
            cstrings.push(cs);
        }
    }
    if cstrings.is_empty() {
        return Err("NO_VALID_CLIPBOARD_FILES: paths contain invalid NUL bytes".into());
    }
    let ptrs: Vec<*const std::ffi::c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
    let mut seq = 0u64;
    let rc = unsafe { kuku_macos_write_clipboard_files(ptrs.as_ptr(), ptrs.len(), &mut seq) };
    match rc {
        0 => {
            super::stamp_clipboard_write_seq(seq, super::now_clipboard_epoch_ms());
            Ok(seq)
        }
        -2 => Err("NO_VALID_CLIPBOARD_FILES: no existing local paths to stage".into()),
        other => Err(format!("MACOS_CLIPBOARD_WRITE_FAILED: NSPasteboard error {other}")),
    }
}

#[cfg_attr(test, allow(unreachable_code))]
pub fn write_local_clipboard_image(png_bytes: &[u8]) -> Result<u64, String> {
    #[cfg(test)]
    {
        return super::test_clipboard_set_image(png_bytes);
    }
    if !super::is_valid_png_bytes(png_bytes) {
        return Err("INVALID_CLIPBOARD_PNG: invalid PNG header or exceeds max size".into());
    }
    let mut seq = 0u64;
    let rc = unsafe { kuku_macos_write_clipboard_image(png_bytes.as_ptr(), png_bytes.len(), &mut seq) };
    match rc {
        0 => {
            super::stamp_clipboard_write_seq(seq, super::now_clipboard_epoch_ms());
            Ok(seq)
        }
        other => Err(format!("MACOS_CLIPBOARD_IMAGE_WRITE_FAILED: NSPasteboard error {other}")),
    }
}

#[derive(serde::Deserialize)]
struct MacActiveDragJson {
    #[serde(default)]
    seq: u64,
    #[serde(default)]
    paths: Vec<String>,
}

#[derive(serde::Deserialize)]
struct MacResolvedDropJson {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    dir: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    prefer_paste: bool,
    #[serde(default)]
    win_x: i32,
    #[serde(default)]
    win_y: i32,
}

fn query_finder_window_target_dir_bounded(win_x: i32, win_y: i32) -> Option<String> {
    if cfg!(test) {
        return None;
    }
    let script = format!(
        r#"tell application "Finder"
if (count of Finder windows) is 0 then return ""
repeat with w in Finder windows
    try
        set b to bounds of w
        set dx to ((item 1 of b) - {win_x})
        if dx < 0 then set dx to -dx
        set dy to ((item 2 of b) - {win_y})
        if dy < 0 then set dy to -dy
        if dx < 28 and dy < 64 then
            return POSIX path of (target of w as alias)
        end if
    end try
end repeat
try
    return POSIX path of (target of Finder window 1 as alias)
end try
return ""
end tell"#
    );
    let mut child = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(&script)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(280);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let out = child.wait_with_output().ok()?;
                let path_str = String::from_utf8_lossy(&out.stdout).trim().to_owned();
                if !path_str.is_empty() && std::path::Path::new(&path_str).is_dir() {
                    return Some(path_str);
                }
                return None;
            }
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(std::time::Duration::from_millis(12));
            }
            Err(_) => return None,
        }
    }
}

pub fn resolve_drop_target_at(
    monitor: &DesktopMonitorInfo,
    norm_x: u16,
    norm_y: u16,
) -> super::LocalDropTargetHint {
    let (ox, oy, mw, mh) = resolve_live_monitor_bounds_f64(monitor);
    let qx = ox + (f64::from(norm_x) / 65_535.0) * (mw - 1.0).max(0.0);
    let qy = oy + (f64::from(norm_y) / 65_535.0) * (mh - 1.0).max(0.0);
    if cfg!(test) {
        return super::LocalDropTargetHint {
            target_kind: "desktop".into(),
            target_dir: Some("@desktop".into()),
            display_label: "Desktop".into(),
            prefer_clipboard_paste: false,
        };
    }
    let ptr = unsafe { kuku_macos_resolve_drop_target_json(qx, qy) };
    if ptr.is_null() {
        return super::LocalDropTargetHint {
            target_kind: "fallback".into(),
            target_dir: None,
            display_label: String::new(),
            prefer_clipboard_paste: false,
        };
    }
    let json_str = unsafe {
        let cstr = std::ffi::CStr::from_ptr(ptr.cast());
        let s = cstr.to_string_lossy().into_owned();
        kuku_macos_free_buffer(ptr);
        s
    };
    let Ok(parsed) = serde_json::from_str::<MacResolvedDropJson>(&json_str) else {
        return super::LocalDropTargetHint {
            target_kind: "fallback".into(),
            target_dir: None,
            display_label: String::new(),
            prefer_clipboard_paste: false,
        };
    };

    if parsed.kind == "desktop" && !parsed.dir.is_empty() && std::path::Path::new(&parsed.dir).is_dir()
    {
        return super::LocalDropTargetHint {
            target_kind: "desktop".into(),
            target_dir: Some(parsed.dir),
            display_label: "Desktop".into(),
            prefer_clipboard_paste: false,
        };
    }
    if parsed.kind == "finder" {
        if let Some(finder_dir) = query_finder_window_target_dir_bounded(parsed.win_x, parsed.win_y)
        {
            let trimmed = finder_dir.trim_end_matches('/');
            let label = std::path::Path::new(if trimmed.is_empty() { "/" } else { trimmed })
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("Finder")
                .to_owned();
            return super::LocalDropTargetHint {
                target_kind: "finder".into(),
                target_dir: Some(if trimmed.is_empty() {
                    "/".to_owned()
                } else {
                    trimmed.to_owned()
                }),
                display_label: label,
                prefer_clipboard_paste: false,
            };
        }
        // Automation TCC not granted or virtual Finder window (e.g. Recents/AirDrop):
        // stage onto NSPasteboard + focus/paste directly into Finder!
        return super::LocalDropTargetHint {
            target_kind: "finder".into(),
            target_dir: None,
            display_label: "Finder".into(),
            prefer_clipboard_paste: true,
        };
    }
    super::LocalDropTargetHint {
        target_kind: if parsed.kind.is_empty() {
            "app_window".into()
        } else {
            parsed.kind
        },
        target_dir: None,
        display_label: parsed.label,
        prefer_clipboard_paste: parsed.prefer_paste,
    }
}

pub fn inspect_active_file_drag() -> super::LocalClipboardBundle {
    if cfg!(test) {
        return super::LocalClipboardBundle {
            kind: "empty".into(),
            ..Default::default()
        };
    }
    let ptr = unsafe { kuku_macos_read_active_drag_bundle_json() };
    if ptr.is_null() {
        return super::LocalClipboardBundle {
            kind: "empty".into(),
            ..Default::default()
        };
    }
    let json_str = unsafe {
        let cstr = std::ffi::CStr::from_ptr(ptr.cast());
        let s = cstr.to_string_lossy().into_owned();
        kuku_macos_free_buffer(ptr);
        s
    };
    let Ok(parsed) = serde_json::from_str::<MacActiveDragJson>(&json_str) else {
        return super::LocalClipboardBundle {
            kind: "empty".into(),
            ..Default::default()
        };
    };
    let files = super::build_clipboard_file_entries(&parsed.paths, 64);
    if files.is_empty() {
        return super::LocalClipboardBundle {
            kind: "empty".into(),
            seq: parsed.seq,
            ..Default::default()
        };
    }
    super::LocalClipboardBundle {
        kind: "files".into(),
        files,
        seq: parsed.seq,
        ..Default::default()
    }
}

pub fn start_native_outbound_file_drag(
    ns_window_ptr: usize,
    paths: &[String],
) -> Result<bool, String> {
    if cfg!(test) || ns_window_ptr == 0 {
        return Ok(false);
    }
    let entries = super::build_clipboard_file_entries(paths, 64);
    if entries.is_empty() {
        return Err("NO_VALID_DRAG_FILES: no existing local files to drag".into());
    }
    let mut cstrings = Vec::with_capacity(entries.len());
    for entry in &entries {
        if let Ok(cs) = std::ffi::CString::new(entry.local_path.as_str()) {
            cstrings.push(cs);
        }
    }
    if cstrings.is_empty() {
        return Ok(false);
    }
    let ptrs: Vec<*const std::ffi::c_char> = cstrings.iter().map(|c| c.as_ptr()).collect();
    let rc = unsafe {
        kuku_macos_start_outbound_file_drag(
            ns_window_ptr as *mut c_void,
            ptrs.as_ptr(),
            ptrs.len(),
        )
    };
    if rc == 0 {
        Ok(true)
    } else {
        Err(format!("MACOS_OUTBOUND_DRAG_FAILED: rc={rc}"))
    }
}

pub fn current_cursor_shape() -> CursorShapeSync {
    if super::is_cursor_capture_enabled() {
        return CursorShapeSync {
            shape: CursorShapeKind::EmbeddedInVideo,
            visible: true,
            hot_x: 0,
            hot_y: 0,
        };
    }
    let mut raw_kind = 0u8;
    let mut hot_x = 0u16;
    let mut hot_y = 0u16;
    let mut mask_u8 = [0u8; 32 * 32];
    let mut mask_hx = 0i32;
    let mut mask_hy = 0i32;
    let rc = unsafe {
        kuku_macos_query_cursor_state(
            &mut raw_kind,
            &mut hot_x,
            &mut hot_y,
            mask_u8.as_mut_ptr(),
            &mut mask_hx,
            &mut mask_hy,
        )
    };
    let shape = if rc == 2 {
        let mut vis = [false; 32 * 32];
        for (dst, &src) in vis.iter_mut().zip(mask_u8.iter()) {
            *dst = src != 0;
        }
        let classified = super::classify_custom_cursor_mask(32, 32, mask_hx, mask_hy, &vis);
        unsafe {
            kuku_macos_cache_custom_cursor_kind(classified as u8);
        }
        classified
    } else {
        CursorShapeKind::from_u8(raw_kind).unwrap_or(CursorShapeKind::Default)
    };
    CursorShapeSync {
        shape,
        visible: shape != CursorShapeKind::Hidden,
        hot_x,
        hot_y,
    }
}

fn tap_macos_combo_with_up_flags(keycode: u16, down_flags: u64, up_flags: u64) {
    if cfg!(test) {
        return;
    }
    unsafe {
        let src = CGEventSourceCreate(K_CG_EVENT_SOURCE_PRIVATE);
        let down = CGEventCreateKeyboardEvent(src, keycode, true);
        if !down.is_null() {
            apply_cg_keyboard_flags(down, down_flags, false);
            CGEventPost(K_CG_HID_EVENT_TAP, down);
            CFRelease(down.cast());
        }
        let up = CGEventCreateKeyboardEvent(src, keycode, false);
        if !up.is_null() {
            apply_cg_keyboard_flags(up, up_flags, false);
            CGEventPost(K_CG_HID_EVENT_TAP, up);
            CFRelease(up.cast());
        }
        if !src.is_null() {
            CFRelease(src);
        }
    }
}

fn tap_macos_combo(keycode: u16, flags: u64) {
    tap_macos_combo_with_up_flags(keycode, flags, flags);
}

/// Immediately locks the macOS interactive login session via `login.framework`'s
/// `SACLockScreenImmediate` (which locks regardless of screen-saver password delay), falling back
/// to `Ctrl+Cmd+Q` (`0x0C`) if the private framework symbol is unavailable.
fn lock_macos_screen_immediate() {
    if cfg!(test) {
        return;
    }
    type SacLockFn = unsafe extern "C" fn();
    static SAC_LOCK_FN: std::sync::OnceLock<Option<SacLockFn>> = std::sync::OnceLock::new();
    let lock_fn_opt = *SAC_LOCK_FN.get_or_init(|| unsafe {
        let handle = dlopen(
            c"/System/Library/PrivateFrameworks/login.framework/Versions/A/login".as_ptr(),
            RTLD_LAZY,
        );
        if handle.is_null() {
            return None;
        }
        let sym = dlsym(handle, c"SACLockScreenImmediate".as_ptr());
        if sym.is_null() {
            None
        } else {
            Some(std::mem::transmute::<*mut c_void, SacLockFn>(sym))
        }
    });
    if let Some(sac_lock) = lock_fn_opt {
        unsafe {
            sac_lock();
        }
    } else {
        tap_macos_combo(0x0C, K_CG_EVENT_FLAG_COMMAND | K_CG_EVENT_FLAG_CONTROL);
    }
}

pub fn send_key_combo(combo: &str) -> Result<String, String> {
    use kuku_proto::ParsedKeyAction;

    let parsed = kuku_proto::parse_key_chord(combo, &[])
        .map_err(|e| format!("INVALID_ARGUMENT: {e}"))?;
    match parsed {
        ParsedKeyAction::SystemMacro(macro_name) => match macro_name {
            "lock_screen" => {
                lock_macos_screen_immediate();
                Ok("locked macOS screen".into())
            }
            "wake_screen" => {
                if !cfg!(test) {
                    let mut cmd = Command::new("caffeinate");
                    cmd.args(["-u", "-t", "2"]);
                    spawn_reaped_macos_child(cmd);
                }
                Ok("woke macOS display".into())
            }
            "host_mute_on" => {
                if !cfg!(test) {
                    let mut cmd = Command::new("osascript");
                    cmd.args(["-e", "set volume with output muted"]);
                    spawn_reaped_macos_child(cmd);
                }
                Ok("muted macOS host output".into())
            }
            "host_mute_off" => {
                if !cfg!(test) {
                    let mut cmd = Command::new("osascript");
                    cmd.args(["-e", "set volume without output muted"]);
                    spawn_reaped_macos_child(cmd);
                }
                Ok("unmuted macOS host output".into())
            }
            "screenshot" => {
                tap_macos_combo(0x14, K_CG_EVENT_FLAG_COMMAND | K_CG_EVENT_FLAG_SHIFT);
                Ok("captured macOS screenshot".into())
            }
            "start_menu" => {
                tap_macos_combo(0x31, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+Space (Spotlight)".into())
            }
            "mission_control" => {
                if !cfg!(test) {
                    unsafe {
                        let _ = kuku_macos_trigger_dock_action(1);
                    }
                }
                Ok("triggered macOS Mission Control".into())
            }
            "app_expose" => {
                if !cfg!(test) {
                    unsafe {
                        let _ = kuku_macos_trigger_dock_action(3);
                    }
                }
                Ok("triggered macOS App Expose".into())
            }
            "launchpad" => {
                if !cfg!(test) {
                    unsafe {
                        let _ = kuku_macos_trigger_dock_action(4);
                    }
                }
                Ok("triggered macOS Launchpad".into())
            }
            "space_left" => {
                tap_macos_combo(0x7B, K_CG_EVENT_FLAG_CONTROL | K_CG_NX_DEVICE_LCTRL);
                Ok("switched to previous macOS Space".into())
            }
            "space_right" => {
                tap_macos_combo(0x7C, K_CG_EVENT_FLAG_CONTROL | K_CG_NX_DEVICE_LCTRL);
                Ok("switched to next macOS Space".into())
            }
            "input_source_switch" => {
                tap_macos_combo(0x31, K_CG_EVENT_FLAG_CONTROL);
                Ok("sent Ctrl+Space (macOS Input Source switch)".into())
            }
            "emoji_picker" => {
                tap_macos_combo(0x31, K_CG_EVENT_FLAG_COMMAND | K_CG_EVENT_FLAG_CONTROL);
                Ok("sent Ctrl+Cmd+Space (macOS Emoji picker)".into())
            }
            "lookup_quicklook" => {
                tap_macos_combo(0x02, K_CG_EVENT_FLAG_COMMAND | K_CG_EVENT_FLAG_CONTROL);
                Ok("sent Ctrl+Cmd+D (macOS Look Up)".into())
            }
            "show_desktop" => {
                if !cfg!(test) {
                    unsafe {
                        let _ = kuku_macos_trigger_dock_action(2);
                    }
                }
                Ok("triggered macOS Show Desktop".into())
            }
            "task_manager" | "ctrl_alt_del" => {
                tap_macos_combo(0x35, K_CG_EVENT_FLAG_COMMAND | K_CG_EVENT_FLAG_ALTERNATE);
                Ok("sent Force Quit (Cmd+Option+Esc)".into())
            }
            "copy" => {
                tap_macos_combo(0x08, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+C".into())
            }
            "cut" => {
                tap_macos_combo(0x07, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+X".into())
            }
            "paste" => {
                tap_macos_combo(0x09, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+V".into())
            }
            "select_all" => {
                tap_macos_combo(0x00, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+A".into())
            }
            "undo" => {
                tap_macos_combo(0x06, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+Z".into())
            }
            "redo" => {
                tap_macos_combo(0x06, K_CG_EVENT_FLAG_COMMAND | K_CG_EVENT_FLAG_SHIFT);
                Ok("sent Cmd+Shift+Z".into())
            }
            "save" => {
                tap_macos_combo(0x01, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+S".into())
            }
            "find" => {
                tap_macos_combo(0x03, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+F".into())
            }
            "close_window" => {
                tap_macos_combo(0x0D, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+W".into())
            }
            "minimize_window" => {
                tap_macos_combo(0x2E, K_CG_EVENT_FLAG_COMMAND);
                Ok("sent Cmd+M".into())
            }
            "notifications" => {
                if !cfg!(test) {
                    let mut cmd = Command::new("open");
                    cmd.arg("/System/Library/CoreServices/NotificationCenter.app");
                    spawn_reaped_macos_child(cmd);
                }
                Ok("opened macOS Notification Center".into())
            }
            "release_all_modifiers" => {
                release_all_modifiers();
                Ok("released all macOS modifiers".into())
            }
            "hibernate" => Err(
                "CAPABILITY_UNSUPPORTED: macOS manages unified sleep/safe-sleep automatically; use action='sleep'"
                    .into(),
            ),
            "sleep" => {
                sync_host_power_keepawake(false, 0);
                if !cfg!(test) {
                    let _ = std::thread::Builder::new()
                        .name("kuku-mac-sleep".into())
                        .spawn(|| {
                            std::thread::sleep(std::time::Duration::from_millis(800));
                            #[cfg(feature = "role-agent")]
                            crate::agent_host::notify_active_host_power_evict(
                                "host_power_suspend",
                                "被控端已进入休眠，远程连接已自动断开",
                            );
                            kuku_remote::cloud::notify_host_power_suspending_and_wait(
                                std::time::Duration::from_millis(400),
                            );
                            let ok = Command::new("pmset")
                                .arg("sleepnow")
                                .status()
                                .is_ok_and(|s| s.success());
                            if !ok {
                                kuku_remote::cloud::set_host_power_suspended(false);
                            }
                        });
                }
                Ok("scheduled macOS system sleep (800ms flush delay)".into())
            }
            other => Err(format!(
                "CAPABILITY_UNSUPPORTED: system macro '{other}' is unavailable on macOS"
            )),
        },
        ParsedKeyAction::HidChord {
            modifiers,
            usb_hid_usage,
            canonical,
        } => {
            if let Some(nx_media) = super::macos_media_nx_keytype(usb_hid_usage) {
                if !cfg!(test) {
                    unsafe {
                        kuku_macos_post_media_key(nx_media, 1);
                        kuku_macos_post_media_key(nx_media, 0);
                    }
                }
                return Ok(format!("sent {canonical}"));
            }
            let Some(kc) = super::hid_usage_to_macos_keycode(usb_hid_usage) else {
                return Err(format!(
                    "INVALID_ARGUMENT: key '{canonical}' (HID 0x{usb_hid_usage:02X}) has no macOS CGKeyCode mapping"
                ));
            };
            if (0xE0..=0xE7).contains(&usb_hid_usage) {
                let self_bit = 1u8 << (usb_hid_usage - 0xE0);
                let down_flags = modifiers_to_cg_flags(modifiers | self_bit);
                let up_flags = modifiers_to_cg_flags(modifiers & !self_bit);
                tap_macos_combo_with_up_flags(kc, down_flags, up_flags);
            } else {
                tap_macos_combo(kc, modifiers_to_cg_flags(modifiers));
            }
            Ok(format!("sent {canonical}"))
        }
    }
}

pub fn set_privacy_blackout(enabled: bool) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    unsafe {
        kuku_macos_set_privacy_blackout(if enabled { 1 } else { 0 });
    }
    Ok(())
}

#[unsafe(no_mangle)]
pub extern "C" fn kuku_macos_on_blackout_emergency_exit() {
    super::force_clear_all_cursor_cloak();
}

#[cfg(test)]
mod macos_host_tests {
    use super::*;

    #[test]
    fn macos_scroll_quantizer_distinguishes_line_wheel_and_subpixel_trackpad_deltas() {
        assert!(quantize_macos_scroll_wheel_with_phase(false, 0.0, 0.0, false).is_none());
        assert!(quantize_macos_scroll_wheel_with_phase(true, 0.01, -0.01, false).is_none());

        // Phased gentle trackpad glide (`dy = -0.35` px) must keep `is_continuous = true`,
        // preserve non-zero integer `point_dy = -1` (so CoreGraphics doesn't truncate to 0),
        // and carry exact `fixed_dy = -0.035`.
        let tp = quantize_macos_scroll_wheel_with_phase(false, 0.0, -0.35, true)
            .expect("sub-pixel phased trackpad glide");
        assert_eq!(tp.unit, K_CG_SCROLL_UNIT_PIXEL);
        assert_eq!((tp.wy, tp.wx), (-1, 0));
        assert_eq!((tp.point_dy, tp.point_dx), (-1, 0));
        assert!(tp.is_continuous);
        assert!((tp.fixed_dy + 0.035).abs() < 1e-6);
        assert!(tp.fixed_dx.abs() < 1e-6);

        // Unphased PC/Windows mouse wheel (`phase_flags = 0`, `dy = -115.0` px) must emit
        // discrete `is_continuous = false` so macOS AppKit/WebKit/games do not drop it.
        let pc_wheel = quantize_macos_scroll_wheel_with_phase(false, 0.0, -115.0, false)
            .expect("unphased PC mouse wheel");
        assert_eq!(pc_wheel.unit, K_CG_SCROLL_UNIT_PIXEL);
        assert!(!pc_wheel.is_continuous);
        assert_eq!((pc_wheel.wy, pc_wheel.wx), (-37, 0));
        assert!((pc_wheel.fixed_dy + 3.68).abs() < 1e-5);

        // Unphased small Windows Precision Touchpad delta (`dy = -4.6` px) must remain non-zero.
        let pc_ptp = quantize_macos_scroll_wheel_with_phase(false, 0.0, -4.6, false)
            .expect("unphased small precision touchpad delta");
        assert_eq!(pc_ptp.unit, K_CG_SCROLL_UNIT_PIXEL);
        assert!(!pc_ptp.is_continuous);
        assert_eq!((pc_ptp.wy, pc_ptp.wx), (-1, 0));
        assert!((pc_ptp.fixed_dy + 0.1472).abs() < 1e-5);

        // Discrete mouse wheel notch (`line_units = true`, `dy = -2.5` lines) must set `is_continuous = false`
        let line = quantize_macos_scroll_wheel_with_phase(true, 0.4, -2.5, false)
            .expect("discrete wheel notch");
        assert_eq!(line.unit, K_CG_SCROLL_UNIT_LINE);
        assert_eq!((line.wy, line.wx), (-3, 1));
        assert!(!line.is_continuous);
    }

    #[test]
    fn macos_scroll_uses_session_tap_and_nonzero_discrete_line_deltas() {
        // Remote scroll events must target kCGSessionEventTap (1) to bypass HID-level smoothers
        // like Mos / LinearMouse / SmoothScroll that otherwise swallow synthetic wheel events.
        assert_eq!(macos_scroll_wheel_event_tap(), K_CG_SESSION_EVENT_TAP);
        assert_eq!(macos_scroll_wheel_event_tap(), 1);

        // Zero stays zero.
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, 0),
            0
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_LINE, 0),
            0
        );

        // Mos/SmoothScroll micro-deltas (`|wy| < 10` in pixel units) must never collapse to 0.
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, -1),
            -1
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, -5),
            -1
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, -9),
            -1
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, 1),
            1
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, 4),
            1
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, -37),
            -4
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_PIXEL, 25),
            3
        );

        // Line-unit deltas pass through unchanged.
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_LINE, -3),
            -3
        );
        assert_eq!(
            compute_macos_discrete_scroll_line_delta(K_CG_SCROLL_UNIT_LINE, 2),
            2
        );
    }

    #[test]
    fn macos_cursor_shape_query_and_scroll_dispatch_succeed_cleanly() {
        let sync = current_cursor_shape();
        if sync.shape == CursorShapeKind::Hidden {
            assert!(!sync.visible);
        } else {
            assert!(sync.visible);
        }

        let mon = DesktopMonitorInfo {
            id: "display-0".into(),
            name: "Display 1".into(),
            width: 1920,
            height: 1200,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 120,
            is_primary: true,
            is_virtual: false,
            native_id: 1,
        };
        let mut st = DesktopInputState::default();
        // Unseeded cursor falls back to monitor center `(960.0, 600.0)`
        assert_eq!(resolve_macos_cursor_point(&mon, &st), (960.0, 600.0));
        assert!(
            dispatch_input(
                &mon,
                &mut st,
                &KrpInputPacket::WheelScroll {
                    line_units: false,
                    dx: 1.25,
                    dy: -18.5,
                    phase_flags: kuku_proto::pack_wheel_phase_flags(
                        kuku_proto::WHEEL_PHASE_CHANGED,
                        kuku_proto::WHEEL_MOMENTUM_NONE,
                    ),
                }
            )
            .is_ok()
        );
        // Zero-delta phase-end packet MUST preserve continuous pixel scroll parameters (`(0, 0)`)
        let end = quantize_macos_scroll_wheel_with_phase(false, 0.0, 0.0, true)
            .expect("zero-delta phase-end boundary");
        assert_eq!(end.unit, K_CG_SCROLL_UNIT_PIXEL);
        assert_eq!((end.wy, end.wx), (0, 0));
        assert!(end.is_continuous);
        assert_eq!((end.fixed_dy, end.fixed_dx), (0.0, 0.0));
        assert_eq!(
            decode_macos_cg_wheel_phases(kuku_proto::pack_wheel_phase_flags(
                kuku_proto::WHEEL_PHASE_ENDED,
                kuku_proto::WHEEL_MOMENTUM_BEGIN,
            )),
            (4, 1)
        );
        assert!(
            dispatch_input(
                &mon,
                &mut st,
                &KrpInputPacket::WheelScroll {
                    line_units: true,
                    dx: 0.0,
                    dy: 3.0,
                    phase_flags: 0,
                }
            )
            .is_ok()
        );
        // Middle mouse button (`0x04`) down -> drag -> up + ReleaseAll state transitions
        dispatch_input(
            &mon,
            &mut st,
            &KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x04,
                x_or_dx: 32_768,
                y_or_dy: 32_768,
            },
        )
        .unwrap();
        assert_eq!(st.last_buttons, 0x04);
        assert!(st.seeded_abs);
        let (cx, cy) = resolve_macos_cursor_point(&mon, &st);
        assert!((cx - st.last_abs_x).abs() < 1e-6 && (cy - st.last_abs_y).abs() < 1e-6);
        dispatch_input(
            &mon,
            &mut st,
            &KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x04,
                x_or_dx: 33_000,
                y_or_dy: 33_000,
            },
        )
        .unwrap();
        assert_eq!(st.last_buttons, 0x04);
        dispatch_input(
            &mon,
            &mut st,
            &KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x00,
                x_or_dx: 33_000,
                y_or_dy: 33_000,
            },
        )
        .unwrap();
        assert_eq!(st.last_buttons, 0x00);
        assert!(
            dispatch_input(
                &mon,
                &mut st,
                &KrpInputPacket::TrackpadGesture {
                    kind: kuku_proto::TrackpadGestureKind::Magnify,
                    phase: kuku_proto::TrackpadGesturePhase::Changed,
                    value: 0.06,
                    aux_value: 0.0,
                }
            )
            .is_ok()
        );
        assert!(
            dispatch_input(
                &mon,
                &mut st,
                &KrpInputPacket::TrackpadGesture {
                    kind: kuku_proto::TrackpadGestureKind::SwitchSpace,
                    phase: kuku_proto::TrackpadGesturePhase::None,
                    value: -1.0,
                    aux_value: 0.0,
                }
            )
            .is_ok()
        );
    }

    #[test]
    fn macos_pointer_dispatch_preserves_negative_origin_secondary_monitors_abs_and_rel() {
        // Secondary external monitor arranged to the LEFT of and ABOVE Primary Display `(0, 0)`
        let neg_mon = DesktopMonitorInfo {
            id: "display-1".into(),
            name: "Display 2 (Left-Top)".into(),
            width: 2560,
            height: 1440,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: -2560,
            origin_y: -1440,
            refresh_rate: 120,
            is_primary: false,
            is_virtual: false,
            native_id: 2,
        };
        let mut st = DesktopInputState::default();

        // 1. Absolute top-left `(0, 0)` -> exact `(-2560.0, -1440.0)` with zero `>= 0.0` clamping
        dispatch_input(
            &neg_mon,
            &mut st,
            &KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0,
                x_or_dx: 0,
                y_or_dy: 0,
            },
        )
        .unwrap();
        assert_eq!((st.last_abs_x.round() as i32, st.last_abs_y.round() as i32), (-2560, -1440));

        // 2. Absolute bottom-right `(65535, 65535)` -> exact `(-1.0, -1.0)` adjacent to primary `(0, 0)`
        dispatch_input(
            &neg_mon,
            &mut st,
            &KrpInputPacket::PointerMouse {
                relative: false,
                buttons: 0x01,
                x_or_dx: 65_535,
                y_or_dy: 65_535,
            },
        )
        .unwrap();
        assert_eq!((st.last_abs_x.round() as i32, st.last_abs_y.round() as i32), (-1, -1));
        assert_eq!(st.left_click_count, 1);

        // 3. Relative trackpad seeding when switching from Primary `(800, 500)` to negative monitor:
        // must re-seed at negative monitor's center `(-1280, -720)` instead of snapping to `(-1, -1)`!
        let mut rel_st = DesktopInputState {
            seeded_abs: true,
            last_abs_x: 800.0,
            last_abs_y: 500.0,
            ..DesktopInputState::default()
        };
        let (rx, ry) = compute_macos_pointer_target(
            -2560.0,
            -1440.0,
            2560.0,
            1440.0,
            true,
            -20,
            15,
            &mut rel_st,
            Some((800.0, 500.0)),
        );
        assert_eq!((rx.round() as i32, ry.round() as i32), (-1280 - 20, -720 + 15));

        // 4. Relative motion stays bounded within `[-2560..-1, -1440..-1]` without clamping to `0`
        let (bx, by) = compute_macos_pointer_target(
            -2560.0,
            -1440.0,
            2560.0,
            1440.0,
            true,
            -5000,
            5000,
            &mut rel_st,
            None,
        );
        assert_eq!((bx.round() as i32, by.round() as i32), (-2560, -1));
    }

    #[test]
    fn macos_abs_pointer_delta_clears_hidden_until_mouse_moves_and_tracks_motion() {
        let mut st = DesktopInputState::default();
        assert!(!st.seeded_abs);

        // First unseeded absolute event emits `(1, 0)` so WindowServer clears `setHiddenUntilMouseMoves`
        let prev0 = st.seeded_abs.then_some((st.last_abs_x, st.last_abs_y));
        let (gx0, gy0) =
            compute_macos_pointer_target(0.0, 0.0, 1920.0, 1080.0, false, 32_768, 32_768, &mut st, None);
        assert_eq!(
            compute_macos_mouse_event_delta(false, (32_768, 32_768), prev0, (gx0, gy0)),
            Some((1, 0))
        );

        // Subsequent stationary click at the exact same target emits `None` (`dx == 0 && dy == 0`)
        let prev1 = st.seeded_abs.then_some((st.last_abs_x, st.last_abs_y));
        let (gx1, gy1) =
            compute_macos_pointer_target(0.0, 0.0, 1920.0, 1080.0, false, 32_768, 32_768, &mut st, None);
        assert_eq!(
            compute_macos_mouse_event_delta(false, (32_768, 32_768), prev1, (gx1, gy1)),
            None
        );

        // Moving to bottom-right `(65535, 65535)` -> `(1919, 1079)` emits exact integer delta
        let prev2 = st.seeded_abs.then_some((st.last_abs_x, st.last_abs_y));
        let (gx2, gy2) =
            compute_macos_pointer_target(0.0, 0.0, 1920.0, 1080.0, false, 65_535, 65_535, &mut st, None);
        let (px2, py2) = prev2.expect("seeded");
        let expected_dx = (gx2 - px2).round() as i64;
        let expected_dy = (gy2 - py2).round() as i64;
        assert!(expected_dx > 0 && expected_dy > 0);
        assert_eq!(
            compute_macos_mouse_event_delta(false, (65_535, 65_535), prev2, (gx2, gy2)),
            Some((expected_dx, expected_dy))
        );

        // Relative mode always preserves explicit `(dx, dy)`
        assert_eq!(
            compute_macos_mouse_event_delta(true, (-7, 13), Some((gx2, gy2)), (gx2 - 7.0, gy2 + 13.0)),
            Some((-7, 13))
        );
    }

    #[test]
    fn macos_hidpi_mode_selection_and_restore_never_downgrade_retina_to_1x() {
        let saved_retina = MacDisplayModeSpec {
            width: 1512,
            height: 982,
            pixel_width: 3024,
            pixel_height: 1964,
            refresh_rate_milli: 120_000,
            io_flags: 0x07,
        };
        let candidates = [
            // Blurry 1x mode with identical logical width x height
            MacDisplayModeSpec {
                width: 1512,
                height: 982,
                pixel_width: 1512,
                pixel_height: 982,
                refresh_rate_milli: 120_000,
                io_flags: 0x07,
            },
            // 60Hz 2x HiDPI mode
            MacDisplayModeSpec {
                width: 1512,
                height: 982,
                pixel_width: 3024,
                pixel_height: 1964,
                refresh_rate_milli: 60_000,
                io_flags: 0x07,
            },
            // Exact 120Hz ProMotion 2x HiDPI mode
            saved_retina,
            // 1280x720 1x vs 2x HiDPI
            MacDisplayModeSpec {
                width: 1280,
                height: 720,
                pixel_width: 1280,
                pixel_height: 720,
                refresh_rate_milli: 120_000,
                io_flags: 0x07,
            },
            MacDisplayModeSpec {
                width: 1280,
                height: 720,
                pixel_width: 2560,
                pixel_height: 1440,
                refresh_rate_milli: 120_000,
                io_flags: 0x07,
            },
        ];

        assert_eq!(select_best_restore_mode_index(&saved_retina, &candidates), Some(2));
        assert_eq!(
            select_best_target_mode_index(1280, 720, Some(true), &candidates),
            Some(4)
        );
        assert_eq!(
            select_best_target_mode_index(1280, 720, Some(false), &candidates),
            Some(3)
        );
        assert_eq!(
            select_best_target_mode_index(1280, 720, None, &candidates),
            Some(4)
        );
        // RustDesk-style 1x high-res -> 2x Retina pixel-equivalent conversion (`2560x1440` 1x -> `1280x720` @ 2560x1440 HiDPI)
        assert_eq!(
            select_best_target_mode_index(2560, 1440, Some(true), &candidates),
            Some(4)
        );

        // Live display mode enumeration smoke check (read-only)
        let mons = list_monitors();
        assert!(!mons.is_empty());
        let snap = list_monitor_display_modes(&mons[0]).expect("enumerate macOS modes");
        assert!(!snap.modes.is_empty());
    }

    #[test]
    fn macos_1080p_and_2k_hidpi_conversion_and_strict_1x_only_rejection() {
        // Dimension usability gate: admits 1080p 2x (`960x540 @ 1920x1080`), 21:9 FHD 2x
        // (`1280x540 @ 2560x1080`), `800x450 @ 1600x900`, and 5K 1x (`5120x2880`), while
        // excluding sub-HD tiny modes and `< 800x600` 1x modes.
        let fhd_hidpi = MacDisplayModeSpec {
            width: 960,
            height: 540,
            pixel_width: 1920,
            pixel_height: 1080,
            refresh_rate_milli: 60_000,
            io_flags: 0x07,
        };
        let uw_fhd_hidpi = MacDisplayModeSpec {
            width: 1280,
            height: 540,
            pixel_width: 2560,
            pixel_height: 1080,
            refresh_rate_milli: 60_000,
            io_flags: 0x07,
        };
        let fhd_lodpi = MacDisplayModeSpec {
            width: 1920,
            height: 1080,
            pixel_width: 1920,
            pixel_height: 1080,
            refresh_rate_milli: 60_000,
            io_flags: 0x07,
        };
        let sub_600_lodpi = MacDisplayModeSpec {
            width: 960,
            height: 540,
            pixel_width: 960,
            pixel_height: 540,
            refresh_rate_milli: 60_000,
            io_flags: 0x07,
        };
        let tiny_hidpi = MacDisplayModeSpec {
            width: 640,
            height: 360,
            pixel_width: 1280,
            pixel_height: 720,
            refresh_rate_milli: 60_000,
            io_flags: 0x07,
        };
        assert!(is_usable_macos_mode_dimensions(&fhd_hidpi));
        assert!(is_usable_macos_mode_dimensions(&uw_fhd_hidpi));
        assert!(is_usable_macos_mode_dimensions(&fhd_lodpi));
        assert!(!is_usable_macos_mode_dimensions(&sub_600_lodpi));
        assert!(!is_usable_macos_mode_dimensions(&tiny_hidpi));

        // Test 1: Physical 1920x1080 monitor WITH `960x540 @ 1920x1080` 2x HiDPI mode:
        // `(1920, 1080, Some(true))` converts to `960x540 @ 1920x1080` (`is_hidpi() == true`),
        // and reverse `(960, 540, Some(false))` converts back to `1920x1080 @ 1x`.
        let fhd_with_hidpi_modes = [
            fhd_lodpi,
            MacDisplayModeSpec {
                width: 1600,
                height: 900,
                pixel_width: 1600,
                pixel_height: 900,
                refresh_rate_milli: 60_000,
                io_flags: 0x07,
            },
            fhd_hidpi,
        ];
        let picked_fhd_hi =
            select_best_target_mode_index(1920, 1080, Some(true), &fhd_with_hidpi_modes)
                .expect("1080p 2x HiDPI mode");
        assert_eq!(picked_fhd_hi, 2);
        assert!(fhd_with_hidpi_modes[picked_fhd_hi].is_hidpi());
        assert_eq!(
            (
                fhd_with_hidpi_modes[picked_fhd_hi].width,
                fhd_with_hidpi_modes[picked_fhd_hi].height,
            ),
            (960, 540)
        );
        assert_eq!(
            select_best_target_mode_index(960, 540, Some(false), &fhd_with_hidpi_modes),
            Some(0)
        );

        // Test 2: Physical 2560x1440 2K monitor running at `1920x1080 @ 1x`:
        // Both `(1920, 1080, Some(true))` and `(2560, 1440, Some(true))` select native-2K
        // `1280x720 @ 2560x1440 2x` instead of dropping to `960x540 @ 1920x1080 2x`.
        let qhd_modes = [
            MacDisplayModeSpec {
                width: 2560,
                height: 1440,
                pixel_width: 2560,
                pixel_height: 1440,
                refresh_rate_milli: 60_000,
                io_flags: 0x07,
            },
            fhd_lodpi,
            MacDisplayModeSpec {
                width: 1280,
                height: 720,
                pixel_width: 2560,
                pixel_height: 1440,
                refresh_rate_milli: 60_000,
                io_flags: 0x07,
            },
            fhd_hidpi,
        ];
        assert_eq!(
            select_best_target_mode_index(1920, 1080, Some(true), &qhd_modes),
            Some(2)
        );
        assert_eq!(
            select_best_target_mode_index(2560, 1440, Some(true), &qhd_modes),
            Some(2)
        );
        assert_eq!(
            select_best_target_mode_index(1280, 720, Some(false), &qhd_modes),
            Some(0)
        );

        // Test 3: Strict `1920x1080` `1x`-only monitor (ZERO HiDPI modes):
        // `(1920, 1080, Some(true))` MUST return `None` (never silently fall back to `1x`),
        // while `None` and `Some(false)` still select `1920x1080 @ 1x`.
        let strict_1x_only_modes = [
            fhd_lodpi,
            MacDisplayModeSpec {
                width: 1280,
                height: 720,
                pixel_width: 1280,
                pixel_height: 720,
                refresh_rate_milli: 60_000,
                io_flags: 0x07,
            },
        ];
        assert_eq!(
            select_best_target_mode_index(1920, 1080, Some(true), &strict_1x_only_modes),
            None
        );
        assert_eq!(
            select_best_target_mode_index(1920, 1080, None, &strict_1x_only_modes),
            Some(0)
        );
        assert_eq!(
            select_best_target_mode_index(1920, 1080, Some(false), &strict_1x_only_modes),
            Some(0)
        );
    }

    #[test]
    fn macos_send_key_combo_executes_chords_macros_and_prefixes_invalid_argument() {
        assert_eq!(send_key_combo("enter").unwrap(), "sent enter");
        assert_eq!(send_key_combo("Escape").unwrap(), "sent escape");
        assert_eq!(send_key_combo("ctrl_m").unwrap(), "sent ctrl+m");
        assert_eq!(
            send_key_combo("Control+Shift+I").unwrap(),
            "sent ctrl+shift+i"
        );
        assert_eq!(send_key_combo("F13").unwrap(), "sent f13");
        assert_eq!(send_key_combo("copy").unwrap(), "sent Cmd+C");
        assert_eq!(send_key_combo("redo").unwrap(), "sent Cmd+Shift+Z");
        assert!(send_key_combo("task_view").unwrap().contains("Mission Control"));
        assert!(send_key_combo("app_expose").unwrap().contains("App Expose"));
        assert!(send_key_combo("launchpad").unwrap().contains("Launchpad"));
        assert!(send_key_combo("space_left").unwrap().contains("Space"));
        assert!(send_key_combo("space_right").unwrap().contains("Space"));
        assert!(send_key_combo("MediaPlayPause").is_ok());
        assert!(send_key_combo("lock_screen").is_ok());
        assert!(send_key_combo("sleep").is_ok());

        let hib_err = send_key_combo("hibernate").unwrap_err();
        assert!(hib_err.starts_with("CAPABILITY_UNSUPPORTED:"));

        let bad_err = send_key_combo("bogus_nonexistent_chord").unwrap_err();
        assert!(bad_err.starts_with("INVALID_ARGUMENT:"));
    }

    #[test]
    fn macos_modifier_flags_and_dispatch_heal_stale_option_on_plain_f() {
        assert_eq!(modifiers_to_cg_flags(0), 0);
        assert_eq!(
            modifiers_to_cg_flags(0x04),
            K_CG_EVENT_FLAG_ALTERNATE | K_CG_NX_DEVICE_LALT
        );
        assert_eq!(
            modifiers_to_cg_flags(0x40),
            K_CG_EVENT_FLAG_ALTERNATE | K_CG_NX_DEVICE_RALT
        );
        assert_ne!(K_CG_EXPLICIT_MODIFIER_CLEAR_MASK & K_CG_NX_DEVICE_LALT, 0);
        assert_ne!(K_CG_EXPLICIT_MODIFIER_CLEAR_MASK & K_CG_NX_DEVICE_RALT, 0);

        let mon = DesktopMonitorInfo {
            id: "display-0".into(),
            name: "Main".into(),
            width: 1920,
            height: 1080,
            pixel_width: 0,
            pixel_height: 0,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: true,
            is_virtual: false,
            native_id: 1,
        };
        let mut st = DesktopInputState::default();
        // Press AltLeft -> held_modifier_mask becomes 0x04
        dispatch_input(
            &mon,
            &mut st,
            &KrpInputPacket::HidKey {
                usb_hid_usage: 0xE2,
                pressed: true,
                modifiers: 0x04,
                lock_flags: 0,
            },
        )
        .unwrap();
        assert_eq!(st.held_modifier_mask, 0x04);

        // Even if AltLeft keyup was lost on the wire, a plain `KeyF` (`modifiers = 0`) MUST
        // clear stale AltLeft from `held_modifier_mask` immediately instead of latching Option+F!
        dispatch_input(
            &mon,
            &mut st,
            &KrpInputPacket::HidKey {
                usb_hid_usage: 0x09,
                pressed: true,
                modifiers: 0x00,
                lock_flags: 0,
            },
        )
        .unwrap();
        assert_eq!(st.held_modifier_mask, 0x00);
    }

    #[test]
    fn macos_scale_catalog_covers_retina_4k_lodpi_and_virtual_displays() {
        let mk = |w: u32, h: u32, px_w: u32, px_h: u32, io_flags: u32| MacDisplayModeSpec {
            width: w,
            height: h,
            pixel_width: px_w,
            pixel_height: px_h,
            refresh_rate_milli: 60_000,
            io_flags,
        };

        // 1. MacBook Air 15" Retina (`2880x1864` native physical panel)
        let mba_modes = vec![
            mk(2880, 1864, 2880, 1864, K_DISPLAY_MODE_NATIVE_FLAG),
            mk(2048, 1326, 4096, 2652, 0),
            mk(1710, 1107, 3420, 2214, K_DISPLAY_MODE_DEFAULT_FLAG),
            mk(1440, 932, 2880, 1864, 0),
            mk(1280, 828, 2560, 1656, 0),
            mk(1024, 663, 2048, 1326, 0),
        ];
        let mba_cat = compute_macos_scale_catalog(mba_modes[2], &mba_modes, false, None, None);
        assert_eq!(mba_cat.recommended_percent, Some(175));
        assert_eq!(mba_cat.current_percent, Some(175));
        let mba_pcts: Vec<u32> = mba_cat.options.iter().map(|o| o.percent).collect();
        assert!(mba_pcts.contains(&100));
        assert!(mba_pcts.contains(&150));
        assert!(mba_pcts.contains(&175));
        assert!(mba_pcts.contains(&200));

        // 2. 4K Retina external display (`3840x2160` native)
        let uhd_modes = vec![
            mk(3840, 2160, 3840, 2160, K_DISPLAY_MODE_NATIVE_FLAG),
            mk(3008, 1692, 6016, 3384, 0),
            mk(2560, 1440, 5120, 2880, 0),
            mk(1920, 1080, 3840, 2160, K_DISPLAY_MODE_DEFAULT_FLAG),
            mk(1504, 846, 3008, 1692, 0),
        ];
        let uhd_cat = compute_macos_scale_catalog(uhd_modes[3], &uhd_modes, false, None, None);
        assert_eq!(uhd_cat.recommended_percent, Some(200));
        assert_eq!(uhd_cat.current_percent, Some(200));
        assert_eq!(
            uhd_cat.options.iter().map(|o| o.percent).collect::<Vec<_>>(),
            vec![100, 125, 150, 200, 250]
        );

        // 3. 1x non-Retina 1080p physical monitor -> zero HiDPI options -> empty catalog
        let lodpi_modes = vec![
            mk(1920, 1080, 1920, 1080, K_DISPLAY_MODE_NATIVE_FLAG | K_DISPLAY_MODE_DEFAULT_FLAG),
            mk(1600, 900, 1600, 900, 0),
            mk(1280, 720, 1280, 720, 0),
        ];
        let lodpi_cat = compute_macos_scale_catalog(lodpi_modes[0], &lodpi_modes, false, None, None);
        assert!(lodpi_cat.options.is_empty());

        // 4. Virtual display (`2560x1440` base) -> 100%, 125%, 150% (rec), 175%, 200%, 225%
        let virt_cur = mk(1706, 960, 3412, 1920, 0);
        let virt_cat = compute_macos_scale_catalog(virt_cur, &[], true, Some((2560, 1440)), None);
        assert_eq!(virt_cat.recommended_percent, Some(150));
        assert_eq!(virt_cat.current_percent, Some(150));
        assert_eq!(
            virt_cat.options.iter().map(|o| o.percent).collect::<Vec<_>>(),
            vec![100, 125, 150, 175, 200, 225]
        );

        // 5. 4K-bounded virtual display (`3840x2160` maxBounds) excludes HiDPI steps needing >4K backing
        let virt_4k_cur = mk(1920, 1080, 3840, 2160, 0);
        let virt_4k_cat = compute_macos_scale_catalog(
            virt_4k_cur,
            &[],
            true,
            Some((3840, 2160)),
            Some((3840, 2160)),
        );
        assert_eq!(virt_4k_cat.recommended_percent, Some(200));
        assert_eq!(virt_4k_cat.current_percent, Some(200));
        assert_eq!(
            virt_4k_cat.options.iter().map(|o| o.percent).collect::<Vec<_>>(),
            vec![100, 200, 225, 250, 300]
        );

        // 6. Initial dims avoid 6K VRAM blowup for 4K HiDPI requests
        assert_eq!(
            compute_virtual_display_initial_dims(3840, 2160, true, None),
            (3840, 2160, 1920, 1080, true)
        );
        assert_eq!(
            compute_virtual_display_initial_dims(3840, 2160, false, None),
            (3840, 2160, 3840, 2160, false)
        );
    }

    #[test]
    fn macos_headless_fallback_detection_distinguishes_monitor_off_from_real_displays() {
        let real_ext = MacDisplayHealthProbe {
            display_id: 2,
            is_kuku_virtual: false,
            is_builtin: false,
            is_asleep: false,
            vendor_id: 0x4d79,
            screen_mm_w: 602,
            screen_mm_h: 330,
            cur_width: 2560,
            cur_height: 1440,
            cur_is_hidpi: false,
            usable_unique_res_count: 15,
        };
        assert!(!is_macos_synthetic_headless_fallback(real_ext));
        assert!(!should_spawn_macos_headless_display(&[real_ext], false));

        // Built-in MacBook display even with 1 mode is never treated as a synthetic headless fallback.
        let builtin_single = MacDisplayHealthProbe {
            display_id: 1,
            is_kuku_virtual: false,
            is_builtin: true,
            is_asleep: false,
            vendor_id: K_MAC_VENDOR_APPLE,
            screen_mm_w: 300,
            screen_mm_h: 200,
            cur_width: 1920,
            cur_height: 1080,
            cur_is_hidpi: false,
            usable_unique_res_count: 1,
        };
        assert!(!is_macos_synthetic_headless_fallback(builtin_single));
        assert!(!should_spawn_macos_headless_display(
            &[builtin_single],
            false
        ));

        // KuKu virtual display even with 1 mode is never a fallback and prevents duplicate spawning.
        let kuku_virt = MacDisplayHealthProbe {
            display_id: 99,
            is_kuku_virtual: true,
            is_builtin: false,
            is_asleep: false,
            vendor_id: 0x4b55,
            screen_mm_w: 600,
            screen_mm_h: 338,
            cur_width: 1920,
            cur_height: 1080,
            cur_is_hidpi: false,
            usable_unique_res_count: 1,
        };
        assert!(!is_macos_synthetic_headless_fallback(kuku_virt));
        assert!(!should_spawn_macos_headless_display(&[kuku_virt], true));

        // Apple Silicon headless 1920x1080 single-mode fallback (unknown vendor or cached vendor).
        let fallback_unkn = MacDisplayHealthProbe {
            display_id: 3,
            is_kuku_virtual: false,
            is_builtin: false,
            is_asleep: false,
            vendor_id: K_MAC_VENDOR_UNKNOWN,
            screen_mm_w: 0,
            screen_mm_h: 0,
            cur_width: 1920,
            cur_height: 1080,
            cur_is_hidpi: false,
            usable_unique_res_count: 1,
        };
        let fallback_cached_vendor = MacDisplayHealthProbe {
            vendor_id: 0x4d79,
            screen_mm_w: 600,
            screen_mm_h: 338,
            ..fallback_unkn
        };
        assert!(is_macos_synthetic_headless_fallback(fallback_unkn));
        assert!(is_macos_synthetic_headless_fallback(fallback_cached_vendor));
        assert!(should_spawn_macos_headless_display(&[fallback_unkn], false));
        assert!(should_spawn_macos_headless_display(
            &[fallback_cached_vendor],
            false
        ));

        // Powered-off monitor with zero usable modes.
        let zero_modes = MacDisplayHealthProbe {
            display_id: 4,
            is_kuku_virtual: false,
            is_builtin: false,
            is_asleep: false,
            vendor_id: 0x4d79,
            screen_mm_w: 602,
            screen_mm_h: 330,
            cur_width: 2560,
            cur_height: 1440,
            cur_is_hidpi: false,
            usable_unique_res_count: 0,
        };
        assert!(is_macos_synthetic_headless_fallback(zero_modes));
        assert!(should_spawn_macos_headless_display(&[zero_modes], false));

        // Asleep multi-mode physical monitor or asleep BetterDisplay virtual display: wake first
        // before spawning a duplicate headless display, unlike dead synthetic headless fallback.
        let asleep_real = MacDisplayHealthProbe {
            is_asleep: true,
            ..real_ext
        };
        let asleep_fallback = MacDisplayHealthProbe {
            is_asleep: true,
            ..fallback_unkn
        };
        assert!(!is_macos_synthetic_headless_fallback(asleep_real));
        assert!(should_wake_before_headless_fallback(asleep_real));
        assert!(!should_wake_before_headless_fallback(real_ext));
        assert!(!should_wake_before_headless_fallback(fallback_unkn));
        assert!(!should_wake_before_headless_fallback(asleep_fallback));
        assert!(!should_wake_before_headless_fallback(kuku_virt));
        assert!(!should_wake_before_headless_fallback(builtin_single));
        assert!(!should_spawn_macos_headless_display(&[asleep_real], false));
        assert!(should_spawn_macos_headless_display(&[asleep_real], true));
        assert!(should_spawn_macos_headless_display(&[], false));
    }

    #[test]
    fn macos_headless_takeover_filter_hides_dead_fallback_but_keeps_real_awake_monitor() {
        let fallback_1920 = MacDisplayHealthProbe {
            display_id: 3,
            is_kuku_virtual: false,
            is_builtin: false,
            is_asleep: false,
            vendor_id: K_MAC_VENDOR_UNKNOWN,
            screen_mm_w: 0,
            screen_mm_h: 0,
            cur_width: 1920,
            cur_height: 1080,
            cur_is_hidpi: false,
            usable_unique_res_count: 1,
        };
        let real_awake_2k = MacDisplayHealthProbe {
            display_id: 2,
            is_kuku_virtual: false,
            is_builtin: false,
            is_asleep: false,
            vendor_id: 0x4d79,
            screen_mm_w: 602,
            screen_mm_h: 330,
            cur_width: 2560,
            cur_height: 1440,
            cur_is_hidpi: false,
            usable_unique_res_count: 15,
        };
        let auto_headless = MacDisplayHealthProbe {
            display_id: 99,
            is_kuku_virtual: true,
            is_builtin: false,
            is_asleep: false,
            vendor_id: 0x4b55,
            screen_mm_w: 600,
            screen_mm_h: 338,
            cur_width: 1920,
            cur_height: 1080,
            cur_is_hidpi: false,
            usable_unique_res_count: 8,
        };

        assert_eq!(
            filter_displays_during_headless_takeover(&[fallback_1920, auto_headless], 99),
            vec![99]
        );
        assert_eq!(
            filter_displays_during_headless_takeover(&[real_awake_2k, auto_headless], 99),
            vec![2, 99]
        );
        assert_eq!(
            filter_displays_during_headless_takeover(&[fallback_1920], 0),
            vec![3]
        );
    }

    #[test]
    fn macos_auto_headless_reclaims_on_physical_return_and_skips_idle_spawn() {
        let kuku_virt = MacDisplayHealthProbe {
            display_id: 116,
            is_kuku_virtual: true,
            is_builtin: false,
            is_asleep: false,
            vendor_id: 0x4b55,
            screen_mm_w: 600,
            screen_mm_h: 338,
            cur_width: 1920,
            cur_height: 1080,
            cur_is_hidpi: false,
            usable_unique_res_count: 8,
        };
        let fallback_unkn = MacDisplayHealthProbe {
            display_id: 115,
            is_kuku_virtual: false,
            is_builtin: false,
            is_asleep: false,
            vendor_id: K_MAC_VENDOR_UNKNOWN,
            screen_mm_w: 0,
            screen_mm_h: 0,
            cur_width: 1920,
            cur_height: 1080,
            cur_is_hidpi: false,
            usable_unique_res_count: 1,
        };
        let real_asleep = MacDisplayHealthProbe {
            display_id: 2,
            is_kuku_virtual: false,
            is_builtin: false,
            is_asleep: true,
            vendor_id: 0x4d79,
            screen_mm_w: 602,
            screen_mm_h: 330,
            cur_width: 2560,
            cur_height: 1440,
            cur_is_hidpi: false,
            usable_unique_res_count: 112,
        };
        let real_awake = MacDisplayHealthProbe {
            is_asleep: false,
            ..real_asleep
        };

        assert!(!should_reclaim_macos_auto_headless_display(
            &[real_awake, kuku_virt],
            0
        ));
        assert!(!should_reclaim_macos_auto_headless_display(
            &[kuku_virt, fallback_unkn],
            116
        ));
        assert!(!should_reclaim_macos_auto_headless_display(
            &[kuku_virt, real_asleep],
            116
        ));
        assert!(should_reclaim_macos_auto_headless_display(
            &[real_awake, kuku_virt],
            116
        ));

        // Idle monitor-off on a Mac that previously had a real physical monitor must NOT churn
        // virtual displays with no controller attached; headless Macs and active sessions still spawn.
        assert!(should_skip_idle_headless_spawn_on_mac(true, false, false));
        assert!(!should_skip_idle_headless_spawn_on_mac(false, false, false));
        assert!(!should_skip_idle_headless_spawn_on_mac(true, true, false));
        assert!(!should_skip_idle_headless_spawn_on_mac(true, false, true));
    }

    #[test]
    fn macos_physical_mode_selection_preserves_current_refresh_and_default_flag() {
        let modes = [
            MacDisplayModeSpec {
                width: 1920,
                height: 1080,
                pixel_width: 1920,
                pixel_height: 1080,
                refresh_rate_milli: 165_000,
                io_flags: 0x0000_0003,
            },
            MacDisplayModeSpec {
                width: 1920,
                height: 1080,
                pixel_width: 1920,
                pixel_height: 1080,
                refresh_rate_milli: 120_000,
                io_flags: 0x0000_0003,
            },
            MacDisplayModeSpec {
                width: 1920,
                height: 1080,
                pixel_width: 1920,
                pixel_height: 1080,
                refresh_rate_milli: 120_000,
                io_flags: 0x0000_0003 | K_DISPLAY_MODE_DEFAULT_FLAG,
            },
        ];
        assert_eq!(
            select_best_target_mode_index_preserving_refresh(
                1920,
                1080,
                Some(false),
                Some(120_000),
                &modes
            ),
            Some(2)
        );
        assert_eq!(
            select_best_target_mode_index_preserving_refresh(
                1920,
                1080,
                Some(false),
                Some(165_000),
                &modes
            ),
            Some(0)
        );
    }

    #[test]
    fn macos_virtual_display_preset_merge_exposes_full_catalog_within_max_bounds() {
        let mut caps_4k = std::collections::HashMap::new();
        caps_4k.insert((1920, 1080), (false, true));
        merge_virtual_display_preset_modes(&mut caps_4k, 3840, 2160);
        assert_eq!(caps_4k.get(&(3840, 2160)), Some(&(false, true)));
        assert_eq!(caps_4k.get(&(2560, 1440)), Some(&(false, true)));
        assert_eq!(caps_4k.get(&(1920, 1080)), Some(&(true, true)));
        assert_eq!(caps_4k.get(&(1600, 900)), Some(&(true, true)));
        assert_eq!(caps_4k.get(&(1440, 900)), Some(&(true, true)));
        assert_eq!(caps_4k.get(&(1280, 720)), Some(&(true, true)));

        let mut caps_2k = std::collections::HashMap::new();
        caps_2k.insert((1920, 1080), (false, true));
        merge_virtual_display_preset_modes(&mut caps_2k, 2560, 1440);
        assert!(!caps_2k.contains_key(&(3840, 2160)));
        assert!(!caps_2k.contains_key(&(2560, 1600)));
        assert_eq!(caps_2k.get(&(2560, 1440)), Some(&(false, true)));
        assert_eq!(caps_2k.get(&(1280, 720)), Some(&(true, true)));
    }

    #[test]
    fn macos_audio_planar_f32_sbuf_pushes_frame_without_early_drop() {
        let mut pushed = 0u32;
        let mut drops = 0u32;
        let mut status = -1i32;
        let rc = unsafe {
            kuku_macos_selftest_audio_planar_f32_decode(&mut pushed, &mut drops, &mut status)
        };
        assert_eq!(rc, 0, "selftest audio CMSampleBuffer construction failed");
        assert_eq!(pushed, 1, "expected 1 encoded 24kHz audio frame pushed");
        assert_eq!(drops, 0, "expected 0 early audio drops (last_status={status})");
        assert_eq!(status, 0);
    }

    #[test]
    fn macos_clipboard_bundle_json_serializes_valid_boolean_and_deserializes() {
        for include_files in [0i32, 1i32] {
            let ptr = unsafe { kuku_macos_read_clipboard_bundle_json(include_files) };
            assert!(
                !ptr.is_null(),
                "kuku_macos_read_clipboard_bundle_json({include_files}) returned null"
            );
            let s = unsafe {
                let cstr = std::ffi::CStr::from_ptr(ptr.cast());
                let owned = cstr.to_string_lossy().into_owned();
                kuku_macos_free_buffer(ptr);
                owned
            };
            let val: serde_json::Value = serde_json::from_str(&s)
                .unwrap_or_else(|e| panic!("invalid JSON from ObjC clipboard helper: {e}: {s}"));
            assert!(
                val.get("has_files").and_then(|v| v.as_bool()).is_some(),
                "has_files must serialize as a JSON boolean (true/false), not an integer: {s}"
            );
            let parsed: Result<MacClipboardBundleJson, _> = serde_json::from_str(&s);
            assert!(
                parsed.is_ok(),
                "MacClipboardBundleJson failed to deserialize ({include_files}): {:?}; payload={s}",
                parsed.err()
            );
        }
    }

    #[test]
    fn macos_clipboard_concurrent_reads_are_thread_safe() {
        let handles: Vec<_> = (0..8)
            .map(|_| {
                std::thread::spawn(|| {
                    for _ in 0..40 {
                        let _cc = unsafe { kuku_macos_clipboard_change_count() };
                        let ptr = unsafe { kuku_macos_read_clipboard_bundle_json(0) };
                        if !ptr.is_null() {
                            let s = unsafe {
                                let cstr = std::ffi::CStr::from_ptr(ptr.cast());
                                let owned = cstr.to_str().map(str::to_owned);
                                kuku_macos_free_buffer(ptr);
                                owned
                            }
                            .expect("clipboard bundle JSON must be valid UTF-8");
                            assert!(
                                s.starts_with('{') && s.ends_with('}'),
                                "unexpected clipboard JSON payload: {s}"
                            );
                            serde_json::from_str::<MacClipboardBundleJson>(&s).unwrap_or_else(
                                |e| panic!("MacClipboardBundleJson parse failed: {e}; payload={s}"),
                            );
                        }
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().expect("clipboard worker thread panicked");
        }
    }

    #[test]
    fn resolve_macos_monitor_pixel_dims_handles_hidpi_1x_fallback_and_clamp() {
        let mode = |w: u32, h: u32, pw: u32, ph: u32| {
            Some(MacDisplayModeSpec {
                width: w,
                height: h,
                pixel_width: pw,
                pixel_height: ph,
                refresh_rate_milli: 60_000,
                io_flags: 0,
            })
        };

        // 4K Retina (1920x1080 logical -> 3840x2160 pixel)
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1920, 1080, mode(1920, 1080, 3840, 2160)),
            (3840, 2160)
        );
        // MBP 14" (1512x982 logical -> 3024x1964 pixel)
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1512, 982, mode(1512, 982, 3024, 1964)),
            (3024, 1964)
        );
        // 1x non-HiDPI (1920x1080 -> 1920x1080)
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1920, 1080, mode(1920, 1080, 1920, 1080)),
            (1920, 1080)
        );
        // None fallback -> logical dims
        assert_eq!(resolve_macos_monitor_pixel_dims(1920, 1080, None), (1920, 1080));
        // Smaller than logical fallback -> logical dims
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1920, 1080, mode(1920, 1080, 1280, 720)),
            (1920, 1080)
        );
        // Out-of-range clamp (> 16_384) -> logical dims
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1920, 1080, mode(1920, 1080, 16_385, 2160)),
            (1920, 1080)
        );
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1920, 1080, mode(1920, 1080, 3840, 16_385)),
            (1920, 1080)
        );
        // 90°-rotated 4K Retina (logical=1080x1920, mode=1920x1080, px=3840x2160 -> 2160x3840)
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1080, 1920, mode(1920, 1080, 3840, 2160)),
            (2160, 3840)
        );
        // 90°-rotated ultrawide (logical=1080x2560, mode=2560x1080, px=5120x2160 -> 2160x5120)
        assert_eq!(
            resolve_macos_monitor_pixel_dims(1080, 2560, mode(2560, 1080, 5120, 2160)),
            (2160, 5120)
        );
    }

    #[test]
    fn hash_monitor_topology_detects_hidpi_change_while_virtual_bounds_stay_logical() {
        let m1_1x = DesktopMonitorInfo {
            id: "display-0".into(),
            name: "Display 1 (Primary)".into(),
            width: 1920,
            height: 1080,
            pixel_width: 1920,
            pixel_height: 1080,
            origin_x: 0,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: true,
            is_virtual: false,
            native_id: 1,
        };
        let m1_2x = DesktopMonitorInfo {
            pixel_width: 3840,
            pixel_height: 2160,
            ..m1_1x.clone()
        };
        let m2 = DesktopMonitorInfo {
            id: "display-1".into(),
            name: "Display 2".into(),
            width: 1440,
            height: 900,
            pixel_width: 2880,
            pixel_height: 1800,
            origin_x: 1920,
            origin_y: 0,
            refresh_rate: 60,
            is_primary: false,
            is_virtual: false,
            native_id: 2,
        };

        assert_ne!(
            super::hash_monitor_topology(std::slice::from_ref(&m1_1x)),
            super::hash_monitor_topology(std::slice::from_ref(&m1_2x))
        );
        assert_eq!(m1_1x.effective_pixel_resolution(), (1920, 1080));
        assert_eq!(m1_2x.effective_pixel_resolution(), (3840, 2160));

        let bounds = super::compute_virtual_desktop_bounds(&[m1_2x, m2])
            .expect("2 monitors produce virtual bounds");
        assert_eq!((bounds.width, bounds.height), (3360, 1080));
        assert_eq!((bounds.pixel_width, bounds.pixel_height), (0, 0));
    }

    #[test]
    fn monitor_topology_epoch_never_deadlocks_under_ab_ba_lock_order() {
        use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};

        let cache = Arc::new(Mutex::new(None));
        let inv_gen = Arc::new(AtomicU64::new(1));
        let secondary = Arc::new(Mutex::new(10u64));
        let done = Arc::new(AtomicBool::new(false));

        let cache_a = Arc::clone(&cache);
        let inv_a = Arc::clone(&inv_gen);
        let sec_a = Arc::clone(&secondary);
        let done_a = Arc::clone(&done);
        let th_a = std::thread::spawn(move || {
            for _ in 0..200 {
                let _ = monitor_topology_epoch_with(
                    &cache_a,
                    &inv_a,
                    Duration::from_millis(1),
                    || *sec_a.lock().unwrap(),
                );
                std::thread::yield_now();
            }
            done_a.store(true, Ordering::Release);
        });

        let inv_b = Arc::clone(&inv_gen);
        let sec_b = Arc::clone(&secondary);
        let th_b = std::thread::spawn(move || {
            for i in 1..=200u64 {
                let mut g = sec_b.lock().unwrap();
                *g = 10 + i;
                inv_b.fetch_add(1, Ordering::AcqRel);
                drop(g);
                std::thread::yield_now();
            }
        });

        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !done.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(5));
        }
        th_a.join().expect("thread A should not panic or deadlock");
        th_b.join().expect("thread B should not panic or deadlock");
        assert!(done.load(Ordering::Acquire), "thread A must complete without deadlocking");

        let final_epoch = monitor_topology_epoch_with(
            &cache,
            &inv_gen,
            Duration::from_secs(60),
            || *secondary.lock().unwrap(),
        );
        assert_eq!(final_epoch, 210);
    }

    #[test]
    fn monitor_topology_epoch_preserves_invalidation_during_compute() {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::Mutex;
        use std::time::Duration;

        let cache = Mutex::new(None);
        let inv_gen = AtomicU64::new(1);
        let calls = AtomicU64::new(0);

        let first = monitor_topology_epoch_with(&cache, &inv_gen, Duration::from_secs(60), || {
            calls.fetch_add(1, Ordering::Relaxed);
            // Simulate a concurrent display reconfig invalidation while compute_sig runs.
            inv_gen.fetch_add(1, Ordering::AcqRel);
            100
        });
        assert_eq!(first, 100);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Next call must notice invalidation_gen mismatch and recompute instead of serving 100.
        let second = monitor_topology_epoch_with(&cache, &inv_gen, Duration::from_secs(60), || {
            calls.fetch_add(1, Ordering::Relaxed);
            200
        });
        assert_eq!(second, 200);
        assert_eq!(calls.load(Ordering::Relaxed), 2);

        // Subsequent call within TTL and same invalidation_gen hits cache.
        let third = monitor_topology_epoch_with(&cache, &inv_gen, Duration::from_secs(60), || {
            calls.fetch_add(1, Ordering::Relaxed);
            300
        });
        assert_eq!(third, 200);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn mac_capture_start_state_coalesces_serializes_stop_start_and_cancels_stale_generations() {
        use std::time::{Duration, Instant};

        let t0 = Instant::now();
        let req_d1 = MacCaptureStartRequest {
            target: MacCaptureTargetKey::SingleDisplay(1),
            fps: 60,
            force_resync: false,
        };
        let req_d2 = MacCaptureStartRequest {
            target: MacCaptureTargetKey::SingleDisplay(2),
            fps: 60,
            force_resync: false,
        };
        let req_d1_resync = MacCaptureStartRequest {
            target: MacCaptureTargetKey::SingleDisplay(1),
            fps: 60,
            force_resync: true,
        };

        // 1. Rapid stop -> start(d1) -> start(d2) -> stop before worker picks up work:
        //    Only a single Stop runs; neither d1 nor d2 starts.
        let mut st = MacCaptureStartState::default();
        assert_eq!(st.request_stop(), MacCaptureEnqueueOutcome::SpawnWorker);
        assert_eq!(
            st.request_start(req_d1, t0),
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        );
        assert_eq!(
            st.request_start(req_d2, t0),
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        );
        assert_eq!(
            st.request_stop(),
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        );
        assert_eq!(st.take_next_work(), Some(MacCaptureWorkItem::Stop));
        assert_eq!(st.take_next_work(), None);
        assert!(!st.in_flight);

        // 2. Strict FIFO: stop -> start(d1) -> start(d1) (coalesced) -> start(d2) (supersedes d1):
        //    Worker executes Stop first, then ONLY Start(d2).
        assert_eq!(st.request_stop(), MacCaptureEnqueueOutcome::SpawnWorker);
        assert_eq!(st.take_next_work(), Some(MacCaptureWorkItem::Stop));
        // Duplicate stop while Stop is already running with no pending start coalesces.
        assert_eq!(st.request_stop(), MacCaptureEnqueueOutcome::Coalesced);
        assert_eq!(
            st.request_start(req_d1, t0),
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        );
        assert_eq!(
            st.request_start(req_d1, t0),
            MacCaptureEnqueueOutcome::Coalesced
        );
        assert_eq!(
            st.request_start(req_d2, t0),
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        );
        let gen_d2 = match st.take_next_work() {
            Some(MacCaptureWorkItem::Start { generation, req }) => {
                assert_eq!(req, req_d2);
                generation
            }
            other => panic!("expected Start(d2), got {other:?}"),
        };
        assert!(st.is_generation_current(gen_d2));

        // Polling the same in-flight start coalesces without bumping generation.
        assert_eq!(
            st.request_start(req_d2, t0),
            MacCaptureEnqueueOutcome::Coalesced
        );
        assert!(st.is_generation_current(gen_d2));

        // 3. Disconnect while Start(d2) is in flight invalidates gen_d2 and queues Stop;
        //    reconnecting to d2 right away queues Start(d2) strictly AFTER that Stop.
        assert_eq!(
            st.request_stop(),
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        );
        assert!(!st.is_generation_current(gen_d2));
        // A stale failure from gen_d2 must NOT poison retry cooldown after stop().
        st.finish_start_err(gen_d2, req_d2.target, "cancelled".into(), t0);
        assert!(st.last_error.is_none());

        assert_eq!(
            st.request_start(req_d2, t0),
            MacCaptureEnqueueOutcome::QueuedOnRunningWorker
        );
        assert_eq!(st.take_next_work(), Some(MacCaptureWorkItem::Stop));
        let gen_d2_reconnected = match st.take_next_work() {
            Some(MacCaptureWorkItem::Start { generation, req }) => {
                assert_eq!(req, req_d2);
                assert_ne!(generation, gen_d2);
                generation
            }
            other => panic!("expected reconnected Start(d2), got {other:?}"),
        };
        st.finish_start_ok(gen_d2_reconnected);
        assert_eq!(st.take_next_work(), None);
        assert!(!st.in_flight);

        // 4. Transient failure enforces 1.5s retry cooldown on the same target,
        //    allows immediate switch to another target or force_resync, and clears after cooldown
        //    or stop().
        assert_eq!(
            st.request_start(req_d1, t0),
            MacCaptureEnqueueOutcome::SpawnWorker
        );
        let gen_fail = match st.take_next_work() {
            Some(MacCaptureWorkItem::Start { generation, .. }) => generation,
            other => panic!("expected Start(d1), got {other:?}"),
        };
        st.finish_start_err(gen_fail, req_d1.target, "rc=-2".into(), t0);
        assert_eq!(st.take_next_work(), None);
        assert_eq!(st.last_error.as_deref(), Some("rc=-2"));

        assert_eq!(
            st.request_start(req_d1, t0 + Duration::from_millis(500)),
            MacCaptureEnqueueOutcome::CooldownSuppressed
        );
        assert!(!st.in_flight);

        // Explicit force_resync bypasses cooldown.
        assert_eq!(
            st.request_start(req_d1_resync, t0 + Duration::from_millis(500)),
            MacCaptureEnqueueOutcome::SpawnWorker
        );
        let gen_resync = match st.take_next_work() {
            Some(MacCaptureWorkItem::Start { generation, req }) => {
                assert!(req.force_resync);
                generation
            }
            other => panic!("expected Start(d1_resync), got {other:?}"),
        };
        st.finish_start_err(
            gen_resync,
            req_d1.target,
            "rc=-5".into(),
            t0 + Duration::from_millis(500),
        );
        assert_eq!(st.take_next_work(), None);

        // Switching to a different display bypasses d1's cooldown immediately.
        assert_eq!(
            st.request_start(req_d2, t0 + Duration::from_millis(700)),
            MacCaptureEnqueueOutcome::SpawnWorker
        );
        let gen_d2_ok = match st.take_next_work() {
            Some(MacCaptureWorkItem::Start { generation, .. }) => generation,
            other => panic!("expected Start(d2), got {other:?}"),
        };
        st.finish_start_ok(gen_d2_ok);
        assert_eq!(st.take_next_work(), None);
        assert!(st.last_error.is_none());

        // After full cooldown expires, d1 retries cleanly.
        assert_eq!(
            st.request_start(req_d1, t0 + Duration::from_millis(2_100)),
            MacCaptureEnqueueOutcome::SpawnWorker
        );
        assert!(matches!(
            st.take_next_work(),
            Some(MacCaptureWorkItem::Start { req, .. }) if req == req_d1
        ));
        assert_eq!(st.take_next_work(), None);
    }
}
